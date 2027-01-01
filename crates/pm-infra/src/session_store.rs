//! 세션 기록, 등록 기록, 편지함 (ADR-0116).
//!
//! 세션 행은 대여 기록의 `sessions` 칸이고 `pool_store::edit_records` 로만 고친다. 편지는 그 몸통 안에서 `post` 로만 적는다. 편지함에
//! 먼저 덧붙이고 그 다음에 기록을 쓰므로, 기록 쓰기가 실패하면 아무도 가리키지 않는 줄이 남을 뿐 번호가 겹치지 않는다.

use crate::clock::{now_local, Clock};
use crate::env::Env;
use crate::fs::{append_atomic, is_absent, read_bytes, read_text, when_free, write_atomic, write_atomic_shared, FsError};
use crate::paths::{display, home_at, mail_file, pm_home_declaration, resolve_lenient, session_claim_file, session_file, session_fill_file, session_notes_file, session_seen_file, PathError};
use crate::session_harness::{STOP_FILE, TURN_FILE};
use crate::pool_store::{edit_records, read_records, with_lease_lock, Records};
use crate::task_store::check_task_name;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::session_rules::{named_in, notice_cleared_by_mail, parse_session_name, project_wide_name, session_label, Mail, MailKind};
use pm_core::worktree_records::{SessionRow, Work};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::ffi::OsStr;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// 등록을 지운다. 고치던 파일의 표시도 지우고 변경은 슬롯에 남는다.
pub fn drop_row(records: &mut Records, id: u64) {
    records.sessions.retain(|row| row.id != id);
    for lease in &mut records.leases {
        lease.editing.retain(|(_, by)| *by != id);
    }
    records.clear_home_marks(id);
}

/// 끝난 세션의 상태 파일을 지운다. 턴의 기록(`.log`)은 남긴다. 앞 대화의 찬 정도는 다시 물을 때 보므로 남긴다.
pub fn remove_session_files(home: &Home, row: &SessionRow) -> Result<(), PmError> {
    let mut files: Vec<PathBuf> = [TURN_FILE, STOP_FILE].map(|tail| session_file(home, row.id, tail)).to_vec();
    if !row.session.is_empty() && !row.is_previous() {
        files.extend([session_notes_file, session_seen_file, session_fill_file].map(|file| file(home, &row.session)));
    }
    for file in files {
        match std::fs::remove_file(&file) {
            Err(error) if !is_absent(&error) => return Err(EngineError::from(FsError::io(error, &file)).into()),
            _ => {}
        }
    }
    Ok(())
}

/// 도구 명령의 환경에 하네스가 두는 세션 번호 — (하네스, 변수).
pub const HARNESS_SESSION_ENV: [(&str, &str); 4] = [
    ("claude", "CLAUDE_CODE_SESSION_ID"),
    ("codex", "CODEX_THREAD_ID"),
    ("opencode", "OPENCODE_SESSION_ID"),
    ("agy", "ANTIGRAVITY_ROOT_CONVERSATION_ID"),
];
/// agy 가 도구 명령에 주는 변수의 앞부분. 대화 번호와 창의 주소, 접속 열쇠다.
const AGY_ENV_PREFIX: &str = "ANTIGRAVITY_";

pub(crate) fn is_agy_env(name: &OsStr) -> bool {
    name.as_encoded_bytes().get(..AGY_ENV_PREFIX.len()).is_some_and(|head| head.eq_ignore_ascii_case(AGY_ENV_PREFIX.as_bytes()))
}

/// 그 세션의 도구 명령만 받아야 하는 변수인가. 오래 사는 프로세스와 출력을 기록에 남기는 명령에는 주지 않는다.
pub fn is_tool_env(name: &OsStr) -> bool {
    is_agy_env(name) || HARNESS_SESSION_ENV.iter().any(|(_, own)| name.eq_ignore_ascii_case(own))
}

/// 세션 명령과 훅이 기록을 쓰는 홈 — `root` 가 다른 PM 홈의 작업 폴더면 그 PM 홈, 아니면 `root`. 슬롯에 `.project_manager` 가 있는
/// 저장소에서도 PM 홈의 기록을 쓴다.
pub fn session_home(root: &Path) -> Result<Home, PmError> {
    let owner = match pm_home_declaration(root) {
        Ok(owner) => owner,
        // `.git` 이 PM 홈을 가리키지 않거나 읽을 수 없는 저장소는 자기가 홈이다.
        Err(PathError::PmHome(_)) => None,
        Err(PathError::Engine(error)) => return Err(error.into()),
    };
    match owner {
        Some(owner) if owner != resolve_lenient(root)? => Ok(home_at(&owner, None, None)?),
        _ => Ok(home_at(root, None, None)?),
    }
}

/// 이 프로세스의 환경에 든 하네스 세션 번호들.
pub fn sessions_in_env(env: &Env) -> Result<Vec<(&'static str, String)>, EngineError> {
    let mut found = Vec::new();
    for (harness, name) in HARNESS_SESSION_ENV {
        if let Some(value) = env.get(name)?.filter(|value| !value.is_empty()) {
            found.push((harness, value.to_string()));
        }
    }
    Ok(found)
}

/// 이 명령을 부른 등록된 세션. 등록하지 않았으면 None, 환경의 번호 둘이 서로 다른 행을 가리키면 거절이다.
pub fn caller(home: &Home, env: &Env) -> Result<Option<SessionRow>, PmError> {
    let numbers = sessions_in_env(env)?;
    if numbers.is_empty() {
        return Ok(None);
    }
    let records = read_records(home).map_err(EngineError::from)?;
    let mut found: Option<&SessionRow> = None;
    for row in numbers.iter().filter_map(|(_, session)| records.by_session(session)) {
        match found {
            Some(other) if other.id != row.id => {
                return Err(PmError::Reject(format!(
                    "멈춤: 이 명령의 환경에 등록된 세션 둘의 번호가 있다 ({}, {}). 한 세션의 도구 명령에서 다시 부른다",
                    session_label(&other.task, &other.name),
                    session_label(&row.task, &row.name)
                )));
            }
            _ => found = Some(row),
        }
    }
    Ok(found.cloned())
}

// ── 등록 기록 (7.1절) ─────────────────────────────────────────────────────

/// 검사 훅이 등록 명령을 보고 남기는 기록. 등록하는 프로세스가 가져간다. 훅이 돌지 않는 세션에는 이 기록이 없다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionClaim {
    pub task: String,
    pub name: String,
    pub harness: String,
    pub session: String,
    /// 훅 입력의 권한 방식.
    pub permission: Option<String>,
    /// 기록을 남긴 훅이 보는 홈.
    pub hook_home: String,
}

/// 파일 이름이 되는 두 값을 확인한다. task 는 프로젝트의 세션에서만 빈 글이다.
fn check_claim_names(task: &str, name: &str) -> Result<(), PmError> {
    if !(task.is_empty() && project_wide_name(name)) {
        check_task_name(task)?;
    }
    parse_session_name(name).map(|_| ()).map_err(|detail| EngineError::new("값 오류", detail).into())
}

fn malformed_claim(path: &Path, reason: &str) -> EngineError {
    EngineError::new("값 오류", format!("등록 기록 형식이 틀렸다: {}. {reason}", display(path)))
}

/// 등록 기록을 대여 기록 잠금 안에서 쓴다(검사 훅만 부른다).
pub fn record_claim(home: &Home, claim: &SessionClaim) -> Result<(), PmError> {
    check_claim_names(&claim.task, &claim.name)?;
    if claim.session.is_empty() {
        return Err(EngineError::new("값 오류", format!("{} 등록 기록에 쓸 세션 번호가 비어 있다", session_label(&claim.task, &claim.name))).into());
    }
    let path = session_claim_file(home, &claim.task, &claim.name);
    let text = |value: &str| JValue::Str(value.to_string());
    let row = JValue::Obj(vec![
        ("task".into(), text(&claim.task)),
        ("name".into(), text(&claim.name)),
        ("harness".into(), text(&claim.harness)),
        ("session".into(), text(&claim.session)),
        ("permission".into(), claim.permission.as_deref().map_or(JValue::Null, text)),
        ("hook_home".into(), text(&claim.hook_home)),
    ]);
    let line = dumps(&row, JsonLayout::OneLine) + "\n";
    with_lease_lock(home, || {
        let parent = path.parent().expect("등록 기록은 폴더 안에 있다");
        std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
        Ok(write_atomic(&path, line.as_bytes()).map_err(EngineError::from)?)
    })
}

/// 등록 기록 한 파일을 엄격히 읽는다. 없으면 None. 깨진 기록은 건드리지 않고 엔진 오류다.
fn read_claim(path: &Path, task: &str, name: &str) -> Result<Option<SessionClaim>, EngineError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(FsError::Decode(_)) => return Err(malformed_claim(path, "UTF-8 이 아니다")),
        Err(error) => return Err(error.into()),
    };
    let row = loads(&text).map_err(|error| malformed_claim(path, &format!("JSON 이 아니다 ({})", error.message)))?;
    let field = |key: &str| {
        row.get(key).and_then(JValue::as_str).map(str::to_string).ok_or_else(|| malformed_claim(path, &format!("{key} 칸이 글이 아니다")))
    };
    let claim = SessionClaim {
        task: field("task")?,
        name: field("name")?,
        harness: field("harness")?,
        session: field("session")?,
        permission: match row.get("permission") {
            Some(JValue::Null) => None,
            _ => Some(field("permission")?),
        },
        hook_home: field("hook_home")?,
    };
    if claim.task != task || claim.name != name {
        return Err(malformed_claim(path, &format!("task, name 칸이 {task}, {name} 이 아니다")));
    }
    if claim.session.is_empty() {
        return Err(malformed_claim(path, "session 칸이 비었다"));
    }
    Ok(Some(claim))
}

/// 등록 기록을 읽고 지운다. 없으면 None 이다.
pub fn take_claim(home: &Home, task: &str, name: &str) -> Result<Option<SessionClaim>, PmError> {
    check_claim_names(task, name)?;
    let path = session_claim_file(home, task, name);
    with_lease_lock(home, || {
        let Some(claim) = read_claim(&path, task, name)? else { return Ok(None) };
        std::fs::remove_file(&path).map_err(|error| EngineError::from(FsError::io(error, &path)))?;
        Ok(Some(claim))
    })
}

// ── 편지함 (4.3절) ────────────────────────────────────────────────────────

/// 새 편지. `from` 이 None 이면 엔진이 보낸 것이다.
pub struct NewMail<'a> {
    pub kind: MailKind,
    pub from: Option<&'a SessionRow>,
    pub to: u64,
    pub tickets: Vec<String>,
    pub rounds: Vec<String>,
    pub text: String,
}

/// 편지 하나를 편지함에 덧붙이고 받는 행의 `mail_to` 를 올린다. `edit_records` 의 몸통에서만 부른다. 번호는 편지함의 마지막 줄과 모든
/// 행의 `mail_to` 보다 하나 크다. 엔진이 아닌 쪽의 편지는 받는 세션의 되묻기 표시를 지운다.
pub fn post(home: &Home, clock: &dyn Clock, records: &mut Records, mail: NewMail) -> Result<Mail, PmError> {
    let mut last = records.sessions.iter().map(|row| row.mail_to).max().unwrap_or(0);
    visit_from_end(home, |line| {
        last = last.max(line.n);
        false
    })?;
    let to = records
        .by_id_mut(mail.to)
        .ok_or_else(|| EngineError::new("값 오류", format!("편지를 받을 세션 {} 이 기록에 없다", mail.to)))?;
    let written = Mail {
        n: last + 1,
        at: now_local(clock)?,
        kind: mail.kind,
        from: mail.from.map(|row| row.id),
        to: mail.to,
        // 받는 쪽과 task 가 다르면 보낸 task 도 적는다. 받는 쪽이 그 이름으로 답한다. 프로젝트의 세션은 어느 task 에서나 같은 이름이다.
        from_name: mail.from.map(|row| if row.task == to.task || row.project_wide() { row.name.clone() } else { named_in(&row.name, &row.task) }).unwrap_or_default(),
        to_name: to.name.clone(),
        session: mail.from.map(|row| row.session.clone()).filter(|session| !session.is_empty()),
        tickets: mail.tickets,
        rounds: mail.rounds,
        text: mail.text,
    };
    let path = mail_file(home);
    append_atomic(&path, &(written.to_line() + "\n")).map_err(EngineError::from)?;
    to.mail_to = written.n;
    if mail.from.is_some() {
        for work in to.work.iter_mut().filter(|work| work.notice.as_deref().is_some_and(notice_cleared_by_mail)) {
            work.notice = None;
        }
    }
    Ok(written)
}

/// 끝에서부터 읽는 조각의 처음 크기.
const FIRST_WINDOW: u64 = 64 * 1024;

/// 편지함을 마지막 줄부터 앞으로 읽는다. `visit` 가 거짓이면 멈춘다. 읽을 수 없는 줄은 파일 이름을 적은 엔진 오류다.
fn visit_from_end(home: &Home, mut visit: impl FnMut(Mail) -> bool) -> Result<(), EngineError> {
    let path = mail_file(home);
    let failed = |error| EngineError::from(FsError::io(error, &path));
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if is_absent(&error) => return Ok(()),
        Err(error) => return Err(failed(error)),
    };
    // 덧붙이는 중인 파일이라 끝은 처음 본 길이로 고정한다.
    let mut end = file.metadata().map_err(failed)?.len();
    let mut window = FIRST_WINDOW;
    while end > 0 {
        let start = end.saturating_sub(window);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(start)).map_err(failed)?;
        Read::by_ref(&mut file).take(end - start).read_to_end(&mut bytes).map_err(failed)?;
        // 조각이 줄 가운데서 시작하면 첫 줄바꿈 뒤부터가 온전한 줄이다.
        let whole = if start == 0 { Some(0) } else { bytes.iter().position(|byte| *byte == b'\n').map(|at| at + 1) };
        let Some(whole) = whole.filter(|at| *at < bytes.len()) else {
            window = window.saturating_mul(2);
            continue;
        };
        let bad = |reason: String| EngineError::new("형식 오류", format!("편지함을 읽을 수 없다: {}. {reason}", display(&path)));
        let text = std::str::from_utf8(&bytes[whole..]).map_err(|_| bad("UTF-8 이 아니다".into()))?;
        for line in text.lines().rev().filter(|line| !line.trim().is_empty()) {
            if !visit(Mail::from_line(line).map_err(bad)?) {
                return Ok(());
            }
        }
        end = start + whole as u64;
        window = FIRST_WINDOW;
    }
    Ok(())
}

/// 세션 `to` 에 온 편지 가운데 번호가 `after` 보다 큰 것, 번호 차례.
pub fn mails_after(home: &Home, to: u64, after: u64) -> Result<Vec<Mail>, PmError> {
    let mut found = Vec::new();
    visit_from_end(home, |mail| {
        if mail.n <= after {
            return false;
        }
        if mail.to == to {
            found.push(mail);
        }
        true
    })?;
    found.reverse();
    Ok(found)
}

/// 이 티켓들의 배운 점을 맡긴 편지마다의 (티켓, 받은 세션의 이름). 라운드가 없는 맡김은 문서의 일뿐이다.
pub fn lessons_handed(home: &Home, tickets: &[String]) -> Result<Vec<(String, String)>, PmError> {
    let mut found = Vec::new();
    visit_from_end(home, |mail| {
        if mail.kind == MailKind::Assign && mail.rounds.is_empty() {
            found.extend(mail.tickets.iter().filter(|ticket| tickets.contains(ticket)).map(|ticket| (ticket.clone(), mail.to_name.clone())));
        }
        true
    })?;
    Ok(found)
}

/// 번호로 찾은 편지.
pub fn mail(home: &Home, n: u64) -> Result<Option<Mail>, PmError> {
    let mut found = None;
    visit_from_end(home, |mail| {
        let more = mail.n > n;
        if mail.n == n {
            found = Some(mail);
        }
        more
    })?;
    Ok(found)
}

/// 세션 `id` 가 `up_to` 까지 읽었다고 적는다. 온 편지보다 앞서가지 않고 뒤로 가지 않는다.
pub fn mark_read(home: &Home, id: u64, up_to: u64) -> Result<(), PmError> {
    edit_records(home, |records| {
        if let Some(row) = records.by_id_mut(id) {
            row.read_to = row.read_to.max(up_to.min(row.mail_to));
        }
        Ok(())
    })
}

// ── 마지막 움직임 ─────────────────────────────────────────────────────────

/// 하네스의 `ctx` 훅이 도구를 부를 때마다 고쳐 쓰는 값. 파일 시각이 마지막 움직임이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// 대화가 찬 정도. 모르면 None.
    pub pct: Option<i64>,
    pub model: Option<String>,
    pub permission: Option<String>,
    pub at: std::time::SystemTime,
}

/// 이 세션이 방금 움직였다고 적는다.
pub fn write_seen(home: &Home, session: &str, pct: Option<i64>, model: Option<&str>, permission: Option<&str>) -> Result<(), EngineError> {
    let text = |value: Option<&str>| value.map_or(JValue::Null, |value| JValue::Str(value.to_string()));
    let row = JValue::Obj(vec![
        ("pct".into(), pct.map_or(JValue::Null, |pct| JValue::Int(pct.into()))),
        ("model".into(), text(model)),
        ("permission".into(), text(permission)),
    ]);
    Ok(write_atomic_shared(&session_seen_file(home, session), dumps(&row, JsonLayout::OneLine).as_bytes())?)
}

/// 마지막 움직임. 아직 도구를 부르지 않은 세션이면 None 이다.
pub fn read_seen(home: &Home, session: &str) -> Result<Option<Seen>, EngineError> {
    if session.is_empty() {
        return Ok(None);
    }
    let path = session_seen_file(home, session);
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let at = when_free(|| std::fs::metadata(&path)?.modified()).map_err(|error| FsError::io(error, &path))?;
    let row = loads(&text).map_err(|error| EngineError::new("형식 오류", format!("{} 를 읽을 수 없다: {}", display(&path), error.message)))?;
    let field = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
    let pct = row.get("pct").and_then(JValue::as_int).and_then(|pct| i64::try_from(pct).ok());
    Ok(Some(Seen { pct, model: field("model"), permission: field("permission"), at }))
}

/// 마지막 움직임이 얼마나 지났는지.
pub fn moved_text(at: std::time::SystemTime) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    // PC 의 시계가 뒤로 갔으면 방금이다.
    match at.elapsed().unwrap_or_default().as_secs() {
        seconds if seconds < MINUTE => "방금".into(),
        seconds if seconds < HOUR => format!("{}분 전", seconds / MINUTE),
        seconds if seconds < DAY => format!("{}시간 전", seconds / HOUR),
        seconds => format!("{}일 전", seconds / DAY),
    }
}

// ── 나누기와 넘기기 (ADR-0117) ────────────────────────────────────────────

/// 이 task 에서 비어 있는 `<이름>#<번호>`(2부터). 다른 세션의 지난 이름도 건너뛴다.
pub fn fork_name(records: &Records, task: &str, base: &str) -> String {
    (2_u64..).map(|number| format!("{base}#{number}")).find(|name| !records.sessions.iter().any(|row| row.task == task && (row.name == *name || row.formerly.contains(name)))).expect("비어 있는 번호")
}

/// 옮긴 일의 원래 줄과 표시를 바꾼 파일.
#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    pub from: u64,
    pub work: Work,
    pub files: Vec<String>,
    /// 함께 옮긴 PM 홈 문서.
    pub docs: Vec<String>,
}

/// 티켓의 열린 일 한 줄(라운드, 커밋, 허락 포함)과 그 슬롯에서 `from` 의 표시를 `to` 로 옮긴다. PM 홈 문서의 표시는 `from` 에 다른 일이
/// 없을 때만 옮긴다. 있으면 `from` 이 그 일을 낼 때 함께 낸다. 일이 이미 없거나 그 슬롯의 일이 하나가
/// 아니면 까닭이고 아무것도 바꾸지 않는다.
pub fn move_work(records: &mut Records, from: u64, to: u64, ticket: &str) -> Result<Moved, String> {
    if records.by_id(to).is_none() {
        return Err(format!("등록 번호 {to} 의 세션이 없다"));
    }
    let row = records.by_id_mut(from).ok_or_else(|| format!("등록 번호 {from} 의 세션이 없어졌다"))?;
    let Some(at) = row.work.iter().position(|work| work.ticket.as_deref() == Some(ticket)) else {
        return Err(format!("{} 가 {ticket} 의 일을 이미 냈거나 지웠다", row.name));
    };
    if row.work.iter().filter(|work| work.slot == row.work[at].slot).count() != 1 {
        return Err(format!("{} 가 같은 슬롯에서 맡은 일이 하나가 아니다", row.name));
    }
    let work = row.work.remove(at);
    let last = row.work.is_empty();
    let files = remark(records, &work, from, Some(to));
    let mut docs = Vec::new();
    for (path, holder) in records.home_editing.iter_mut().filter(|(_, holder)| last && *holder == from) {
        *holder = to;
        docs.push(path.clone());
    }
    records.by_id_mut(to).expect("앞에서 본 행").work.push(work.clone());
    Ok(Moved { from, work, files, docs })
}

/// 옮긴 것을 원래대로 되돌린다. 앞 세션의 행이 그 사이 없어졌으면 일과 표시를 지운다.
pub fn give_back(records: &mut Records, to: u64, moved: Moved) {
    if let Some(row) = records.by_id_mut(to) {
        row.work.retain(|work| work.ticket != moved.work.ticket);
    }
    let kept = records.by_id(moved.from).is_some();
    remark(records, &moved.work, to, kept.then_some(moved.from));
    records.home_editing.retain_mut(|(path, holder)| {
        if *holder != to || !moved.docs.contains(path) {
            return true;
        }
        *holder = moved.from;
        kept
    });
    if let Some(row) = records.by_id_mut(moved.from) {
        row.work.push(moved.work);
    }
}

/// 그 일의 슬롯에서 `from` 의 표시를 `to` 의 것으로 바꾼다. `to` 가 없으면 지운다. 바꾼 파일들이다.
fn remark(records: &mut Records, work: &Work, from: u64, to: Option<u64>) -> Vec<String> {
    let mut files = Vec::new();
    for lease in records.leases.iter_mut().filter(|lease| Some(&lease.slot) == work.slot.as_ref()) {
        lease.editing.retain_mut(|(path, id)| {
            if *id != from {
                return true;
            }
            files.push(path.clone());
            to.inspect(|to| *id = *to).is_some()
        });
    }
    files
}

#[cfg(test)]
pub(crate) mod testclaim {
    use super::SessionClaim;

    /// `pm bootstrap` 앞에 검사 훅이 남기는 기록.
    pub(crate) fn pm_claim(task: &str, session: &str) -> SessionClaim {
        SessionClaim {
            task: task.into(),
            name: "pm".into(),
            harness: "claude".into(),
            session: session.into(),
            permission: None,
            hook_home: String::new(),
        }
    }

    /// 대여 기록 `sessions` 의 `pm` 행 하나(JSON 글).
    pub(crate) fn pm_row(id: u64, task: &str, session: &str) -> String {
        use pm_core::worktree_records::{OpenedBy, SessionRow};
        let row = SessionRow { id, session: session.into(), ..SessionRow::new(task, "pm", "claude", OpenedBy::User, "t".into()) };
        pm_pycompat::pyjson::dumps(&row.to_row(), pm_pycompat::pyjson::JsonLayout::OneLine)
    }

    /// (task, 연 하네스 세션) 들의 대여 기록 칸 둘(`"tasks": […], "sessions": […]`, 바깥 괄호 없음).
    pub(crate) fn open_tasks(tasks: &[(&str, &str)]) -> String {
        let names: Vec<String> = tasks.iter().map(|(task, _)| format!(r#"{{"name": {}}}"#, pm_pycompat::pyjson::dumps_str(task))).collect();
        let rows: Vec<String> = tasks.iter().zip(1..).map(|((task, session), id)| pm_row(id, task, session)).collect();
        format!(r#""tasks": [{}], "sessions": [{}]"#, names.join(", "), rows.join(", "))
    }
}

/// 상태줄이 본 찬 정도를 적는다. 상태줄은 초마다 여러 번 불리므로 같은 값이면 쓰지 않는다.
pub fn write_fill(home: &Home, session: &str, pct: i64) -> Result<(), EngineError> {
    let path = session_fill_file(home, session);
    let text = format!("{pct}\n");
    if matches!(read_bytes(&path), Ok(bytes) if bytes == text.as_bytes()) {
        return Ok(());
    }
    Ok(write_atomic_shared(&path, text.as_bytes())?)
}

/// 상태줄이 적은 찬 정도. 적은 적이 없으면 None 이다.
pub fn read_fill(home: &Home, session: &str) -> Result<Option<i64>, EngineError> {
    let path = session_fill_file(home, session);
    let text = match read_text(&path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    text.trim().parse().map(Some).map_err(|_| EngineError::new("형식 오류", format!("{} 가 정수가 아니다", display(&path))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    fn home() -> (TempDir, Home) {
        let folder = TempDir::new();
        let home = home_at(folder.path(), None, None).unwrap();
        (folder, home)
    }

    fn claim(session: &str) -> SessionClaim {
        SessionClaim {
            task: "t1".into(),
            name: "developer".into(),
            harness: "claude".into(),
            session: session.into(),
            permission: Some("auto".into()),
            hook_home: "/홈".into(),
        }
    }

    /// 나중 기록이 앞 것을 대신하고, 가져가면 없어진다. 이름이 다르면 다른 기록이다.
    #[test]
    fn claims_are_taken_once() {
        let (_folder, home) = home();
        record_claim(&home, &claim("a")).unwrap();
        record_claim(&home, &claim("세션-b")).unwrap();
        assert_eq!(take_claim(&home, "t1", "pm").unwrap(), None);
        assert_eq!(take_claim(&home, "t1", "developer").unwrap(), Some(claim("세션-b")));
        assert_eq!(take_claim(&home, "t1", "developer").unwrap(), None);
    }

    /// 깨진 기록은 지우지 않고 파일 이름을 적은 엔진 오류다. 파일 이름이 될 수 없는 값은 아무것도 쓰지 않는다.
    #[test]
    fn broken_claims_stay_and_bad_names_write_nothing() {
        let (_folder, home) = home();
        let path = session_claim_file(&home, "t1", "developer");
        record_claim(&home, &claim("a")).unwrap();
        let good = std::fs::read_to_string(&path).unwrap();
        for broken in ["", "[]", "{}", &good.replace("\"t1\"", "\"t2\""), &good.replace("\"a\"", "\"\""), &good.replace("\"a\"", "1")] {
            std::fs::write(&path, broken).unwrap();
            let PmError::Engine(error) = take_claim(&home, "t1", "developer").unwrap_err() else { panic!("{broken}") };
            assert!(error.detail.contains("t1@developer.json"), "{}", error.detail);
            assert!(path.exists(), "{broken}");
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        for bad in [SessionClaim { session: String::new(), ..claim("a") }, SessionClaim { task: "../evil".into(), ..claim("a") }, SessionClaim { name: "../x".into(), ..claim("a") }] {
            assert!(record_claim(&home, &bad).is_err(), "{bad:?}");
        }
        assert!(!path.parent().unwrap().exists());
        // 프로젝트의 세션에는 task 가 없다. 다른 이름은 task 없이 남기지 않는다.
        let reviewer = SessionClaim { task: String::new(), name: "code-reviewer".into(), ..claim("r") };
        assert!(record_claim(&home, &SessionClaim { task: String::new(), ..claim("a") }).is_err());
        record_claim(&home, &reviewer).unwrap();
        assert_eq!(take_claim(&home, "", "code-reviewer").unwrap(), Some(reviewer));
    }
}

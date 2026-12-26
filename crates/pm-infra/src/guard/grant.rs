//! 사용자 1회 허용 (Python `app/hooks.py` 의 `_git_grant_argv`·`_git_grant_record`·`_git_grant_path`·`_use_git_grant`·
//! `_finish_git_guard_judgment`, `cli/hooks.py` 의 `record_git_grants`).
//!
//! 허용 줄(`git 허용: <명령>`)은 사용자 프롬프트 훅만 기록한다. 기록은 (세션, 실행 폴더, argv) 의 sha256 이름 파일이고, 같은
//! 세션·폴더·argv 의 ask-user 거부 한 번을 통과시킨다. 잠금은 없다: 동시 쓰기는 원자 교체가, 같은 기록의 동시 소비는 이름
//! 바꾸기가 하나만 이기게 한다. 만료·정리는 없다.
//!
//! Claude 의 입력 훅은 사람이 적지 않은 글(다른 세션의 메시지, 예약 작업, 이어 하기로 넣은 글)에서도 돌고 훅의 입력에는 출처가 없다. 그래서 훅이 돈
//! 때의 대화 기록의 자리를 함께 적고, 허용을 쓰는 순간 그 뒤에 적힌 줄의 출처를 본다. Codex 는 턴을 시작한
//! 것이 그 기록에 먼저 적히므로 입력 훅에서 바로 본다. OpenCode 와 agy 는 출처를 알 값이 없다.

use super::{Guard, GuardSite};
use crate::ctx::Ctx;
use crate::fs::{atomic_replace, is_absent, listed_names, read_text, when_free, FsError};
use crate::hook_readers::{transcript_length, typed_by_a_person};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::git_policy::{grant_lines, guard_stop_reason, GrantShapeError, GuardCase, Judgment, Verdict, ASK_USER_LINE, GRANT_DIR_NAME, GRANT_HEAD};
use pm_core::worktree_records::SessionRow;
use pm_core::home::Home;
use pm_core::sha256::sha256_hex;
use pm_core::shell_policy::split_command_argv;
use pm_core::shell_render::shlex_join;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

/// 허용 명령 원문에 둘 수 없는 글자 — 셸 연산자·리다이렉션·확장(변수·명령 치환·glob·틸드·중괄호 펼침)·주석(Python
/// `_GIT_GRANT_UNSAFE_TEXT`, `\s` 는 Python str 공백 집합).
static GRANT_UNSAFE_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    let space = r"[\t\n\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}]";
    let space_or_marks = r"[\t\n\x0B\x0C\r\x1C-\x20\x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}=:]";
    Regex::new(&format!(r"[;&|<>()$`*?\[\r\n]|(?:^|{space_or_marks})~|\{{[^}}]*(?:,|\.\.)[^}}]*\}}|(?:^|{space})#")).expect("상수 정규식")
});

const SESSION_REQUIRED: &str = "세션 id 가 없어 허용을 세션에 묶을 수 없다";
const EMPTY_GRANT: &str = "허용할 명령 원문이 비어 있다";
const LOCAL_DIRNAME: [&str; 2] = [".project_manager", ".local"];
const GRANT_SUFFIX: &str = "json";
const FORGED_NOTE: &str = "같은 명령의 허용 기록이 사용자 프롬프트 훅이 쓴 형식과 달라 폐기했다.";
/// 임시·차지 파일 이름의 차례 번호(같은 프로세스 안 겹침 방지).
static NAME_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 허용 기록 실패 — `Rejected` 는 Python `ValueError`(형식·빈 세션) 글, `Engine` 은 처리하지 못하는 실패.
#[derive(Debug)]
pub enum GrantError {
    Rejected(String),
    Engine(EngineError),
}

impl From<EngineError> for GrantError {
    fn from(error: EngineError) -> Self {
        GrantError::Engine(error)
    }
}

/// 허용 기록 하나를 쓴 결과. `Used` 말고는 허용이 아니고, `Absent` 말고는 기록이 지워졌다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantUse {
    Used,
    Absent,
    /// 입력 훅이 쓴 꼴이 아니다.
    Forged,
    /// 사용자가 입력창에 적었는지 확인하지 못했다. 그 까닭이다.
    Unproven(String),
}

/// 사람의 글을 대화 기록으로 확인하는 하네스.
const CLAUDE: &str = "claude";
pub const NOT_TYPED: &str = "그 글은 사용자가 입력창에 적은 것이 아니다";
pub const NOT_FOUND: &str = "대화 기록에서 그 줄을 찾지 못했다";
pub const TYPE_IN_TERMINAL: &str = "사용자가 적은 줄인지 확인할 수 없어 허용을 기록하지 않았다. 사용자가 터미널에서 그 명령을 직접 돌린다";

/// `_git_grant_argv(text)` — 허용 명령 원문(앞뒤 공백 뗌)을 argv 로. 비었거나 위험 글자가 있거나 나누지 못하면 형식 오류.
fn grant_argv(text: &str) -> Result<Vec<String>, GrantShapeError> {
    let command = py_strip(text);
    if command.is_empty() {
        return Err(GrantShapeError(EMPTY_GRANT.into()));
    }
    if let Some(unsafe_text) = GRANT_UNSAFE_TEXT.find(command) {
        return Err(GrantShapeError(format!(
            "`{command}`: 셸 연산자·확장 문자(`{}`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다",
            py_strip(unsafe_text.as_str())
        )));
    }
    split_command_argv(command).map_err(|error| GrantShapeError(format!("`{command}`: 명령을 argv 로 나눌 수 없다({error})")))
}

/// 허용 기록. `said_at` 은 Claude 의 (대화 기록의 경로, 훅이 돈 때의 길이)다.
fn grant_record(harness: &str, session: &str, cwd: &Path, argv: &[String], said_at: Option<(&str, u64)>) -> JValue {
    let mut pairs = vec![
        ("harness".to_string(), JValue::Str(harness.into())),
        ("session".into(), JValue::Str(session.into())),
        ("cwd".into(), JValue::Str(display(cwd))),
        ("argv".into(), JValue::Arr(argv.iter().map(|word| JValue::Str(word.clone())).collect())),
    ];
    if let Some((transcript, from)) = said_at {
        pairs.push(("transcript".into(), JValue::Str(transcript.into())));
        pairs.push(("from".into(), JValue::Int(from.into())));
    }
    JValue::Obj(pairs)
}

/// 차지한 기록의 내용이 이 (세션, 폴더, 낱말들)의 허용인가.
fn proven(stored: &JValue, session: &str, cwd: &Path, argv: &[String]) -> GrantUse {
    let text = |key: &str| stored.get(key).and_then(JValue::as_str);
    let Some(harness) = text("harness") else { return GrantUse::Forged };
    let from = stored.get("from").and_then(JValue::as_int).and_then(|from| u64::try_from(from).ok());
    let said_at = text("transcript").zip(from);
    if (harness == CLAUDE) != said_at.is_some() || !python_equal(stored, &grant_record(harness, session, cwd, argv, said_at)) {
        return GrantUse::Forged;
    }
    let Some((transcript, from)) = said_at else { return GrantUse::Used };
    let holds = |prompt: &str| grant_lines(prompt).iter().any(|line| grant_argv(line).is_ok_and(|words| words == argv));
    match typed_by_a_person(Path::new(transcript), from, holds) {
        Ok(Some(true)) => GrantUse::Used,
        Ok(Some(false)) => GrantUse::Unproven(NOT_TYPED.into()),
        Ok(None) => GrantUse::Unproven(NOT_FOUND.into()),
        Err(error) => GrantUse::Unproven(format!("대화 기록을 읽지 못했다({})", error.detail)),
    }
}

/// `_git_grant_path(root, record)` — `<홈>/.project_manager/.local/<허용 기록 폴더>/<sha256([세션, cwd, argv])>.json`.
fn grant_path(root: &Path, session: &str, cwd: &Path, argv: &[String]) -> PathBuf {
    let key = JValue::Arr(vec![
        JValue::Str(session.into()),
        JValue::Str(display(cwd)),
        JValue::Arr(argv.iter().map(|word| JValue::Str(word.clone())).collect()),
    ]);
    let digest = sha256_hex(dumps(&key, JsonLayout::OneLine).as_bytes());
    root.join(LOCAL_DIRNAME[0]).join(LOCAL_DIRNAME[1]).join(GRANT_DIR_NAME).join(format!("{digest}.{GRANT_SUFFIX}"))
}

/// 같은 폴더의 `<이름>.<표지>-<pid>-<번호>`.
fn sibling_name(path: &Path, marker: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    let sequence = NAME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{marker}-{}-{stamp}{sequence}", std::process::id()))
}

/// Python 사전 같음 — 객체는 키 차례와 상관없이(겹친 키는 마지막 값) 견준다.
fn python_equal(left: &JValue, right: &JValue) -> bool {
    fn last_values(pairs: &[(String, JValue)]) -> Vec<(&str, &JValue)> {
        let mut map: std::collections::BTreeMap<&str, &JValue> = std::collections::BTreeMap::new();
        for (key, value) in pairs {
            map.insert(key.as_str(), value);
        }
        map.into_iter().collect()
    }
    match (left, right) {
        (JValue::Obj(a), JValue::Obj(b)) => {
            let (a, b) = (last_values(a), last_values(b));
            a.len() == b.len() && a.iter().zip(&b).all(|((ka, va), (kb, vb))| ka == kb && python_equal(va, vb))
        }
        (JValue::Arr(a), JValue::Arr(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| python_equal(x, y)),
        _ => left == right,
    }
}

impl Guard<'_> {
    /// `record_git_grants(home, session, cwd, prompt)` — 사용자 프롬프트의 허용 줄마다 기록 하나를 쓴다. 한 줄이라도 형식이 틀리면
    /// 아무것도 쓰지 않는다. 돌려주는 값은 줄마다 `shlex.join(argv)`.
    fn record_grants(&self, prompt: &str, transcript: Option<&Path>) -> Result<Vec<String>, GrantError> {
        let session = self.site.session;
        if session.is_empty() {
            return Err(GrantError::Rejected(SESSION_REQUIRED.into()));
        }
        let mut argvs = Vec::new();
        for line in grant_lines(prompt) {
            argvs.push(grant_argv(&line).map_err(|error| GrantError::Rejected(error.0))?);
        }
        if argvs.is_empty() {
            return Ok(Vec::new());
        }
        let said_at = match (self.site.harness == CLAUDE, transcript) {
            (false, _) => None,
            (true, None) => return Err(GrantError::Rejected(format!("훅의 입력에 대화 기록의 경로가 없다. {TYPE_IN_TERMINAL}"))),
            (true, Some(path)) => match transcript_length(path) {
                Ok(length) => Some((display(path), length)),
                Err(error) => return Err(GrantError::Rejected(format!("대화 기록을 읽지 못했다({}). {TYPE_IN_TERMINAL}", error.detail))),
            },
        };
        let said_at = said_at.as_ref().map(|(path, from)| (path.as_str(), *from));
        for argv in &argvs {
            let path = grant_path(&self.ctx.home.root, session, &self.directory, argv);
            let parent = path.parent().expect("허용 기록은 폴더 안에 있다");
            std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
            let temporary = sibling_name(&path, "tmp");
            let text = dumps(&grant_record(self.site.harness, session, &self.directory, argv, said_at), JsonLayout::OneLine) + "\n";
            std::fs::write(&temporary, text.as_bytes()).map_err(|error| EngineError::from(FsError::io(error, &temporary)))?;
            atomic_replace(&temporary, &path).map_err(EngineError::from)?;
        }
        Ok(argvs.iter().map(|argv| shlex_join(&argv.iter().map(String::as_str).collect::<Vec<_>>())).collect())
    }

    /// `_use_git_grant` — 정확히 같은 (세션, 폴더, argv) 허용 기록을 이름 바꾸기로 먼저 차지해 지운다. 차지한 내용이 기록 꼴과
    /// 다르면(위조·손상) 지우고 위조로 본다. 차지·읽기·지우기의 OS 실패는 그 글로 돌려준다(부르는 쪽이 거부를 유지한다).
    fn use_grant(&self, command: &str) -> Result<GrantUse, FsError> {
        // 한 명령 단독 꼴이 아닌 호출에는 허용 기록이 있을 수 없다.
        let Ok(argv) = grant_argv(command) else { return Ok(GrantUse::Absent) };
        claim_grant(&self.ctx.home.root, self.site.session, &self.directory, &argv)
    }

    /// 거절들을 한 글로 잇는다. 거절이 모두 사용자의 허용으로 풀 수 있는 것이면 1회 허용을 먼저 쓴다. 허용 기록을 확인하지 못하면 거부를 유지한다.
    pub(crate) fn finish_judgment(&self, denies: Vec<Judgment>, command: &str, row: Option<&SessionRow>) -> Judgment {
        let mut notes: Vec<String> = Vec::new();
        if denies.iter().all(|item| matches!(item.case, Some(GuardCase::AskUser | GuardCase::HandGit))) && !self.site.session.is_empty() {
            match self.use_grant(command) {
                Ok(GrantUse::Used) => {
                    return super::warns(format!(
                        "사용자 1회 허용으로 실행한다 — 허용 기록을 썼으므로 이 명령을 다시 실행하려면 새 허용이 필요하다: `{}`",
                        py_strip(command)
                    ));
                }
                Ok(GrantUse::Forged) => notes.push(FORGED_NOTE.into()),
                Ok(GrantUse::Unproven(why)) => notes.push(format!("허용 기록을 쓰지 않았다. {why}. 허용하면 사용자가 터미널에서 직접 실행한다.")),
                Ok(GrantUse::Absent) => {}
                Err(error) => notes.push(format!("허용 기록을 확인하지 못해 거부를 유지한다({error}).")),
            }
        }
        // 할 일이 명령으로 나온 거절은 그 글 그대로, 나머지는 멈춤 지시와 함께다.
        let (told, stopped): (Vec<Judgment>, Vec<Judgment>) = denies.into_iter().partition(|item| matches!(item.case, None | Some(GuardCase::HandGit | GuardCase::Ask)));
        let by_hand = told.iter().any(|item| item.case == Some(GuardCase::HandGit));
        let mut lines: Vec<String> = Vec::new();
        for line in told.iter().flat_map(|item| item.reason.lines()) {
            if !lines.iter().any(|seen| seen == line) {
                lines.push(line.to_string());
            }
        }
        if by_hand {
            lines.push(self.other_meaning(row));
            lines.append(&mut notes);
        }
        if !stopped.is_empty() {
            let cases: Vec<GuardCase> = stopped.iter().filter_map(|item| item.case).map(|case| case.for_thread(self.site.main_thread)).collect();
            let mut details: Vec<&str> = Vec::new();
            for item in &stopped {
                if !details.contains(&item.reason.as_str()) {
                    details.push(&item.reason);
                }
            }
            lines.push(guard_stop_reason(&cases, &details.join(" | "), &notes));
        }
        let case = told.iter().chain(&stopped).find_map(|item| item.case);
        Judgment { verdict: Verdict::Deny, case, reason: lines.join("\n") }
    }

    /// 보인 명령으로 되지 않는 일일 때 할 일.
    fn other_meaning(&self, row: Option<&SessionRow>) -> String {
        if !self.site.main_thread {
            return "이 거부를 그대로 맡긴 세션에 돌려준다.".to_string();
        }
        match row.filter(|row| !row.is_pm()) {
            Some(_) => "다른 뜻이면 PM 에게 넘긴다: pm session send pm '<부탁>'".to_string(),
            None => format!("다른 뜻이면 {ASK_USER_LINE}"),
        }
    }
}

/// 허용 기록 파일을 이름 바꾸기로 차지해 읽고 지운다. 함께 부르면 지운 쪽 하나만 내용을 얻고, 나머지는 None 이다. 내용이 JSON 이 아니면 `Null` 이다.
/// Windows 에서는 이미 열어 둔 파일의 이름을 다른 쪽이 또 바꿀 수 있어, 이름 바꾸기, 읽기, 지우기의 어느 자리에서나 질 수 있다. `between` 은 그 사이에
/// 남이 한 일을 시험이 끼워 넣는 자리다.
fn claim(path: &Path, between: &dyn Fn(&Path)) -> Result<Option<JValue>, FsError> {
    let claimed = sibling_name(path, "claimed");
    match when_free(|| std::fs::rename(path, &claimed)) {
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(FsError::Io { error, path: Some(display(path)), path2: Some(display(&claimed)) }),
        Ok(()) => between(&claimed),
    }
    let stored = match read_text(&claimed) {
        Ok(text) => loads(&text).unwrap_or(JValue::Null),
        Err(FsError::Decode(_)) => JValue::Null,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    between(&claimed);
    match when_free(|| std::fs::remove_file(&claimed)) {
        Ok(()) => Ok(Some(stored)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(FsError::io(error, &claimed)),
    }
}

/// (세션, 폴더, 낱말들)의 허용 기록을 차지해 지우고, 사용자가 적은 것인지 확인한다. 확인하지 못해도 기록은 지워진다.
fn claim_grant(root: &Path, session: &str, cwd: &Path, argv: &[String]) -> Result<GrantUse, FsError> {
    let stored = claim(&grant_path(root, session, cwd, argv), &|_| ())?;
    Ok(stored.map_or(GrantUse::Absent, |stored| proven(&stored, session, cwd, argv)))
}

/// `pm` 이 스스로 쓰는 1회 허용. 이 세션들이 받은 기록 가운데 낱말들이 같은 것을 차지해 지운다. 실행 폴더는 보지 않는다. 같은 줄을 여러 폴더에서
/// 적었으면 모두 지운다(다시 하려면 다시 적는다). 하나라도 통하면 `Used` 다. 파일 이름이 내용의 (세션, 폴더, 낱말들)과 맞지 않으면 쓰지 않는다.
pub fn take_grant(home: &Home, sessions: &[String], argv: &[String]) -> Result<GrantUse, EngineError> {
    let folder = home.root.join(LOCAL_DIRNAME[0]).join(LOCAL_DIRNAME[1]).join(GRANT_DIR_NAME);
    let words = JValue::Arr(argv.iter().map(|word| JValue::Str(word.clone())).collect());
    let mut result = GrantUse::Absent;
    for name in listed_names(&folder)? {
        let path = folder.join(&name);
        // 다른 `pm` 이 그 사이에 쓴 기록은 없는 것이다.
        let text = match read_text(&path) {
            Ok(text) => text,
            Err(FsError::Decode(_)) => continue,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        let Ok(stored) = loads(&text) else { continue };
        let field = |key: &str| stored.get(key).and_then(JValue::as_str);
        let (Some(session), Some(cwd)) = (field("session"), field("cwd")) else { continue };
        let cwd = Path::new(cwd);
        if sessions.iter().any(|own| own == session) && stored.get("argv") == Some(&words) && grant_path(&home.root, session, cwd, argv) == path {
            let found = claim_grant(&home.root, session, cwd, argv)?;
            if result != GrantUse::Used && found != GrantUse::Absent {
                result = found;
            }
        }
    }
    Ok(result)
}

/// 사용자가 입력창에 적을 한 줄(표시 포함). 허용 줄로 적을 수 없는 글자가 들었으면 그 까닭이다.
pub fn grant_text(argv: &[String]) -> Result<String, String> {
    let command = shlex_join(&argv.iter().map(String::as_str).collect::<Vec<_>>());
    match grant_argv(&command) {
        Ok(read) if read == argv => Ok(format!("{GRANT_HEAD} {command}")),
        Ok(_) => Err(format!("`{command}`: 허용 줄로 적으면 다른 명령으로 읽힌다")),
        Err(error) => Err(error.0),
    }
}

/// 사용자 프롬프트 훅의 허용 기록(`record_git_grants`). `site.cwd` 는 그 프롬프트의 실행 폴더다.
/// `transcript` 는 그 대화의 기록이고 Claude 에서는 꼭 있어야 한다.
pub fn record_git_grants(ctx: &Ctx, site: &GuardSite, prompt: &str, transcript: Option<&Path>) -> Result<Vec<String>, GrantError> {
    Guard::new(ctx, site)?.record_grants(prompt, transcript)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 차지한 뒤 어느 자리에서 지든 오류가 아니라 없음이고, 이름을 다시 바꿔 간 쪽 하나만 내용을 얻는다. Windows 에서 나는 차례를 정해 놓고 본다.
    #[test]
    fn a_lost_claim_is_absent() {
        let folder = std::env::temp_dir().join(format!("pm-grant-claim-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("one.json");
        for losing_step in [1, 2] {
            for taken_by_another in [true, false] {
                std::fs::write(&path, "[1]").unwrap();
                let (step, other) = (std::cell::Cell::new(0), std::cell::RefCell::new(None));
                let lost = claim(&path, &|claimed| {
                    step.set(step.get() + 1);
                    if step.get() == losing_step {
                        if taken_by_another {
                            *other.borrow_mut() = claim(claimed, &|_| ()).unwrap();
                        } else {
                            std::fs::remove_file(claimed).unwrap();
                        }
                    }
                });
                assert_eq!(lost.unwrap(), None, "{losing_step}");
                assert_eq!(other.into_inner().is_some(), taken_by_another);
                assert_eq!(claim(&path, &|_| ()).unwrap(), None, "처음부터 없음");
            }
        }
        std::fs::write(&path, "{").unwrap();
        assert_eq!(claim(&path, &|_| ()).unwrap(), Some(JValue::Null));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// 허용 줄 형식 — Python `_git_grant_argv` 의 거절 글 넷과 받는 꼴(리비전 표기 `HEAD~1`·`stash@{0}`).
    #[test]
    fn grant_argv_follows_python_shapes() {
        let rejected = |text: &str| grant_argv(text).unwrap_err().0;
        assert_eq!(rejected("  "), EMPTY_GRANT);
        assert_eq!(
            rejected("git branch -D a && git branch -D b"),
            "`git branch -D a && git branch -D b`: 셸 연산자·확장 문자(`&`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다"
        );
        assert_eq!(rejected("rm -rf ~/work"), "`rm -rf ~/work`: 셸 연산자·확장 문자(`~`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git x a=~b"), "`git x a=~b`: 셸 연산자·확장 문자(`=~`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D {a,b}"), "`git branch -D {a,b}`: 셸 연산자·확장 문자(`{a,b}`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D x # 주석"), "`git branch -D x # 주석`: 셸 연산자·확장 문자(`#`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다");
        assert_eq!(rejected("git branch -D 'unterminated"), "`git branch -D 'unterminated`: 명령을 argv 로 나눌 수 없다(No closing quotation)");
        assert_eq!(grant_argv("git reset --hard HEAD~1").unwrap(), ["git", "reset", "--hard", "HEAD~1"]);
        assert_eq!(grant_argv(" git stash drop stash@{0} ").unwrap(), ["git", "stash", "drop", "stash@{0}"]);
        assert_eq!(grant_argv("git branch -D 'main'").unwrap(), ["git", "branch", "-D", "main"]);
    }

    /// 기록 이름은 `json.dumps([세션, cwd, argv], ensure_ascii=False)` 의 sha256, 내용은 harness, session, cwd, argv, Claude 면 transcript, from 의 한 줄.
    #[test]
    fn grant_record_bytes_and_name_follow_python() {
        let argv: Vec<String> = ["git", "branch", "-D", "한글"].iter().map(|word| word.to_string()).collect();
        let path = grant_path(Path::new("/h"), "S", Path::new("/h/work/code_1"), &argv);
        let key = r#"["S", "/h/work/code_1", ["git", "branch", "-D", "한글"]]"#;
        assert_eq!(path, Path::new("/h/.project_manager/.local").join(GRANT_DIR_NAME).join(format!("{}.json", sha256_hex(key.as_bytes()))));
        assert_eq!(
            dumps(&grant_record("claude", "S", Path::new("/h/work/code_1"), &argv, Some(("/t.jsonl", 7))), JsonLayout::OneLine),
            r#"{"harness": "claude", "session": "S", "cwd": "/h/work/code_1", "argv": ["git", "branch", "-D", "한글"], "transcript": "/t.jsonl", "from": 7}"#
        );
    }

    /// 저장된 기록 같음은 Python 사전 같음 — 키 차례 무관, 겹친 키는 마지막 값, 남는 키·다른 형은 다름.
    #[test]
    fn stored_grant_comparison_is_python_dict_equality() {
        let record = grant_record("agy", "S", Path::new("/c"), &["git".to_string()], None);
        let same = |text: &str| python_equal(&loads(text).unwrap(), &record);
        assert!(same(r#"{"argv": ["git"], "cwd": "/c", "session": "S", "harness": "agy"}"#));
        assert!(same(r#"{"session": "X", "cwd": "/c", "argv": ["git"], "session": "S", "harness": "agy"}"#));
        assert!(!same(r#"{"harness": "agy", "session": "S", "cwd": "/c", "argv": ["git"], "x": 1}"#));
        assert!(!same(r#"{"harness": "agy", "session": "S", "cwd": "/c", "argv": "git"}"#));
        assert!(!same(r#"{"harness": "agy", "session": "S", "cwd": "/h", "argv": ["git"]}"#));
    }
}

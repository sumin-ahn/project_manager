//! 압축 뒤 다시 넣을 세션 복구 글 (Python `app/session_snapshot.py`). 역할 세션의 것은 `role_snapshot` 이고 아래는 PM 의 것이다.
//!
//! 정체성은 하네스 세션 ID 로 그 세션이 연 task 하나다(`resolve_session_task`, cwd 와 열린 task 수를 보지 않는다). 절 차례는 정체성 →
//! 전언 경고(늘 남김) → 기록 위치 → 진행 중 작업 → 열린 할 일 → 복구 포인터이고, 전체 3초 안에 못 끝내면 정체성과 전언 경고만 낸다.
//! 결과는 8,000자·24,000바이트 안이다(뒤 절부터 통째로 뺀다). 기록 조회는 같은 프로세스에서 하고 raw 기록 잠금을 잡지 않으며, 띄우는
//! 프로세스는 작업 중 변경 조회 `git --no-optional-locks status --porcelain` 뿐이다(많아야 3회, 회당 1초, 남은 시간을 회마다 다시 잰다).
//! 아무것도 쓰지 않는다.
//!
//! Python 판과 다른 곳(설계 9장): 기록 손상·폴더 읽기 실패는 0·빈 목록이 아니라 엔진 오류(10), 티켓 자리는 `paths::tickets_dir`(빈
//! `board/` 폴더로 바뀌지 않는다, 10), 작업 중 변경 대상은 git 을 부르기 전에 모두 확인해 `.git` 없는 대상은 git 0회 엔진 오류(7)이고
//! 폴더 없는 대여 슬롯은 `<슬롯> 폴더 없음`(8, PM 확인 1), git 시간 초과만 `조회 불가`이고 그 밖의 git 실패는 엔진 오류(9, PM 확인 2).
//! 안내 글의 명령 표기는 `pm …` 이다(1). 기록·인자·홈 경로에서 읽어 글에 넣는 값(세션, task 이름, 경로, 다른 대여 행 state, 대여 slot
//! 이름, task 폴더 이름, 할 일 줄, raw 칸, claimed 파일 이름, 슬롯 이름)은 모두 `inflight_safe_text` 로 줄 경계를 접는다(Python 판은
//! 할 일·state·slot·task·세션을 그대로 넣고 raw 칸의 U+2028·U+2029·U+0085 를 남긴다, 다른 동작 17·18). 그래서 글을 `py_splitlines` 로
//! 나눈 줄 가운데 `## ` 로 시작하는 줄은 절 머리뿐이다.

use crate::ctx::Ctx;
use crate::ctx_hooks::data_root;
use crate::delegate_records::ticket_copy_records;
use crate::fs::{is_absent, is_file, FsError};
use crate::git::GitError;
use crate::lease_store::lease_dict_rows;
use crate::paths::{display, leases_file, resolve_lenient, task_pm_state_file, tickets_dir};
use crate::raw_output::{raw_records, raw_storage_paths};
use crate::repo_coordinates::{slot_without_git_detail, SLOT_GIT_MARKER};
use crate::session_board::{records_of, role_card, round_shown, shown, work_summary};
use crate::session_identity::{active_tasks, lease_slot_path, resolve_session_task, text_field};
use crate::session_next::next_lines;
use crate::session_store::{mail, mails_after};
use crate::task_store::{format_todo_line, read_task_todos};
use pm_core::ctx_recovery::{
    cap_snapshot_sections, claimed_tickets_line, fold_join, inflight_capped_line, inflight_safe_text, uncollected_copies_line,
    unfinished_raw_line, CTX_GUARD_CONTINUITY_GUIDANCE, INFLIGHT_MAX_LINES, INFLIGHT_SLOT_SHOWN, SNAPSHOT_HEARSAY_WARNING,
    SNAPSHOT_IDENTITY_HEADING, SNAPSHOT_MAX_CHARS, SNAPSHOT_TIMEOUT_SECS, TODO_MAX_SHOWN, WIP_PROBE_MAX_CALLS, WIP_PROBE_TIMEOUT_SECS,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::ticket_rules::STATUS_DIRS;
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{py_str_or_empty, JValue};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 작업 중 변경 조회의 git 인자(`-C <대상>` 뒤).
pub const WIP_PROBE_ARGS: [&str; 3] = ["--no-optional-locks", "status", "--porcelain"];
/// PM 홈 대상의 이름.
const PM_HOME_LABEL: &str = "PM 홈";
/// 티켓 파일 이름 꼴 `T-*.md` 의 앞·뒤.
const TICKET_PREFIX: &str = "T-";
const TICKET_SUFFIX: &str = ".md";
/// claimed 상태 폴더 이름.
const CLAIMED_STATUS: &str = "claimed";
/// raw 기록의 표면 이름.
const RAW_SURFACE: &str = "delegate";
/// 대여 행 칸.
const LEASED_STATE: &str = "leased";

/// 압축 뒤에 그 세션의 모델에 넣는 글.
pub fn recovery_text(ctx: &Ctx, session: &str) -> Result<String, PmError> {
    if let Some(row) = records_of(ctx)?.by_session(session).filter(|row| !row.is_pm()) {
        return role_snapshot(ctx, row);
    }
    let started = std::time::Instant::now();
    match build_snapshot(ctx, Some(session), &|| started.elapsed().as_secs_f64())? {
        SnapshotOutcome::Text(text) => Ok(text),
        SnapshotOutcome::Unresolved(message) => Err(PmError::Reject(message)),
    }
}

/// snapshot 결과 — 다시 넣을 글(늘 `\n` 으로 끝난다), 또는 세션 task 미해소의 표준 오류 한 줄(종료 코드 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotOutcome {
    Text(String),
    Unresolved(String),
}

/// 글에 넣는 경로(줄 경계를 접은 표시 글).
fn shown_path(path: &Path) -> String {
    inflight_safe_text(&display(path))
}

/// `_identity_section` — 세션·task·경로는 줄 경계를 접는다(`inflight_safe_text` 가 앞뒤 공백도 뗀다).
fn identity_section(home: &Home, session_id: &str, task: &str) -> Result<String, EngineError> {
    Ok(format!(
        "{SNAPSHOT_IDENTITY_HEADING}\n- task: {}\n- 세션: {}\n- PM 홈: {}\n- pm_state: {}\n",
        inflight_safe_text(task),
        inflight_safe_text(session_id),
        shown_path(&resolve_lenient(data_root(home))?),
        shown_path(&task_pm_state_file(home, task))
    ))
}

/// 상태 폴더의 `T-*.md` 일반 파일 이름. 폴더가 없으면(없음·중간이 폴더 아님) 빈 목록, 그 밖의 읽기 실패는 엔진 오류(Python 은 0).
fn ticket_names(folder: &Path) -> Result<Vec<String>, EngineError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(FsError::io(error, folder).into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| EngineError::from(FsError::io(error, folder)))?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
        if name.starts_with(TICKET_PREFIX) && name.ends_with(TICKET_SUFFIX) && name.len() >= TICKET_PREFIX.len() + TICKET_SUFFIX.len() && is_file(&entry.path())? {
            names.push(name);
        }
    }
    Ok(names)
}

/// `_ticket_counts` — 티켓 자리와 `STATUS_DIRS` 차례의 상태별 수.
fn ticket_counts(home: &Home) -> Result<(PathBuf, Vec<(&'static str, usize)>), EngineError> {
    let tickets = tickets_dir(home);
    let counts = STATUS_DIRS.iter().map(|status| Ok((*status, ticket_names(&tickets.join(status))?.len()))).collect::<Result<_, EngineError>>()?;
    Ok((tickets, counts))
}

/// `_lease_task_slots` — 이 task 가 `leased` 로 쥔 슬롯(대여 기록 표기, 홈 기준 경로). slot 이 글이 아니면 엔진 오류(Python 은 건너뛴다).
fn lease_task_slots(home: &Home, task: &str) -> Result<Vec<(String, PathBuf)>, EngineError> {
    let mut slots = Vec::new();
    for (index, row) in lease_dict_rows(&leases_file(home))?.iter().enumerate() {
        let held = row.get("state") == Some(&JValue::Str(LEASED_STATE.into())) && row.get("session") == Some(&JValue::Str(task.into()));
        if !held || !pm_pycompat::pyjson::py_truthy(row.get("slot").unwrap_or(&JValue::Null)) {
            continue;
        }
        if let Some(raw) = text_field(home, row, index, "slot")? {
            if let Some(path) = lease_slot_path(home, raw) {
                slots.push((raw.to_string(), path));
            }
        }
    }
    Ok(slots)
}

/// `_record_section` — task 폴더 이름·state·slot 이름·티켓 경로는 줄 경계를 접는다.
fn record_section(home: &Home, task: &str) -> Result<String, EngineError> {
    let active: Vec<String> = active_tasks(home)?.iter().map(|name| inflight_safe_text(name)).collect();
    let mut states: BTreeMap<String, usize> = BTreeMap::new();
    for row in lease_dict_rows(&leases_file(home))? {
        let state = inflight_safe_text(&py_str_or_empty(row.get("state")));
        *states.entry(if state.is_empty() { "unknown".to_string() } else { state }).or_default() += 1;
    }
    let mut slots: Vec<String> = lease_task_slots(home, task)?.into_iter().map(|(label, _)| inflight_safe_text(&label)).collect();
    slots.sort();
    let (tickets, counts) = ticket_counts(home)?;
    let state_text = if states.is_empty() { "기록 없음".to_string() } else { states.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ") };
    let count_text = counts.iter().map(|(status, count)| format!("{status} {count}")).collect::<Vec<_>>().join(" / ");
    Ok(format!(
        "## 기록 위치\n- 활성 tasks ({}): {}\n- worktree leases: {state_text}\n- 현재 task 슬롯: {}\n- board tickets: {count_text}\n- tickets 경로: {}\n",
        active.len(),
        if active.is_empty() { "(없음)".to_string() } else { active.join(", ") },
        if slots.is_empty() { "(없음)".to_string() } else { slots.join(", ") },
        shown_path(&tickets)
    ))
}

/// `_todo_section` — 할 일 줄은 `format_todo_line` 결과의 줄 경계를 접는다(`pm config task todo list` 출력은 그대로).
fn todo_section(ctx: &Ctx, task: &str) -> Result<String, EngineError> {
    let todos = read_task_todos(&ctx.home, task)?;
    let task = inflight_safe_text(task);
    if todos.is_empty() {
        return Ok(format!(
            "## 열린 todo (파일 실측)\n- 없음 — 파일 수정 전에 `pm config task todo add {task} <할 일 한 줄>` 로 등록한다 (등록 전에 파일을 고치면 쓰기 판정이 경고를 붙인다).\n"
        ));
    }
    let now = ctx.clock.now();
    let mut lines: Vec<String> = todos.iter().take(TODO_MAX_SHOWN).map(|todo| format!("- {}", inflight_safe_text(&format_todo_line(todo, now)))).collect();
    let hidden = todos.len() - lines.len();
    if hidden > 0 {
        lines.push(format!("- 외 {hidden}건 — `pm config task todo list {task}`"));
    }
    Ok(format!("## 열린 todo (파일 실측)\n{}\n", lines.join("\n")))
}

/// `_recovery_section`.
fn recovery_section(task: &str) -> String {
    let task = inflight_safe_text(task);
    format!(
        "## 복구 포인터\n- `pm bootstrap --task {task}`로 기록을 다시 펼친다.\n- 자동 생성된 compaction checkpoint 빈 양식의 구간·서사 불릿은 PM 판단으로 채운다.\n- {CTX_GUARD_CONTINUITY_GUIDANCE}\n"
    )
}

/// 있는가(링크는 따라간다). 없음·중간이 폴더 아님만 거짓.
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 작업 중 변경 조회 대상 하나.
enum WipTarget {
    /// 조회할 작업 폴더(이름, 경로).
    Probe(String, PathBuf),
    /// 폴더가 없는 대여 슬롯(이름).
    Missing(String),
}

/// 대소문자를 접은 비교 키(Windows 는 경로 대소문자를 가리지 않는다).
fn comparable(path: &Path) -> Result<String, EngineError> {
    let text = display(&resolve_lenient(path)?);
    Ok(if cfg!(windows) { text.to_lowercase() } else { text })
}

/// `_wip_probe_targets` — 대여 행 차례의 슬롯 다음 PM 홈(슬롯과 같은 자리면 빼고), 상한 때문에 못 본 슬롯 수. git 을 부르기 전에 모든
/// 대상을 확인한다: 폴더 없는 슬롯은 `Missing`, 폴더는 있는데 `.git` 이 없는 대상은 엔진 오류.
fn wip_probe_targets(home: &Home, task: &str) -> Result<(Vec<WipTarget>, usize), EngineError> {
    let slots = lease_task_slots(home, task)?;
    let seen = slots.iter().map(|(_, path)| comparable(path)).collect::<Result<Vec<_>, _>>()?;
    let pm_home = data_root(home).to_path_buf();
    let pm_home_distinct = !seen.contains(&comparable(&pm_home)?);
    let slot_budget = WIP_PROBE_MAX_CALLS.saturating_sub(usize::from(pm_home_distinct));
    let skipped = slots.len().saturating_sub(slot_budget);
    let mut targets = Vec::new();
    for (label, path) in slots.into_iter().take(slot_budget) {
        if !exists(&path)? {
            targets.push(WipTarget::Missing(label));
            continue;
        }
        if !exists(&path.join(SLOT_GIT_MARKER))? {
            return Err(EngineError::new("실행 오류", slot_without_git_detail(&label, &path)));
        }
        targets.push(WipTarget::Probe(label, path));
    }
    if pm_home_distinct {
        if !exists(&pm_home.join(SLOT_GIT_MARKER))? {
            return Err(EngineError::new(
                "실행 오류",
                format!(
                    "PM 홈 {} 에 `.git` 이 없다 — git 작업 폴더가 아니라 작업 중 변경을 조회하지 않는다(위 폴더의 저장소를 PM 홈으로 읽게 된다).",
                    display(&pm_home)
                ),
            ));
        }
        targets.push(WipTarget::Probe(PM_HOME_LABEL.to_string(), pm_home));
    }
    Ok((targets, skipped))
}

/// `_git_status_counts` 의 출력 해석 — (staged, 미staged, untracked).
fn status_counts(stdout: &str) -> (usize, usize, usize) {
    let (mut staged, mut unstaged, mut untracked) = (0, 0, 0);
    for line in py_splitlines(stdout, false).into_iter().filter(|line| !line.is_empty()) {
        if line.starts_with("??") {
            untracked += 1;
            continue;
        }
        let mut chars = line.chars();
        let index_state = chars.next().unwrap_or(' ');
        let worktree_state = chars.next().unwrap_or(' ');
        staged += usize::from(!matches!(index_state, ' ' | '?'));
        unstaged += usize::from(!matches!(worktree_state, ' ' | '?'));
    }
    (staged, unstaged, untracked)
}

/// 작업 중 변경 조회 한 번 — 시간 초과만 None(조회 불가), 0 아닌 종료와 띄우기 실패는 엔진 오류.
fn probe(ctx: &Ctx, path: &Path, timeout: f64) -> Result<Option<(usize, usize, usize)>, EngineError> {
    match ctx.git.run(path, &WIP_PROBE_ARGS, &[], Some(Duration::from_secs_f64(timeout))) {
        Ok(output) if output.code == 0 => Ok(Some(status_counts(&output.stdout))),
        Ok(output) => Err(EngineError::new(
            "실행 오류",
            format!(
                "작업 중 변경 조회 실패: git -C {} {} (종료 코드 {}): {}",
                display(path),
                WIP_PROBE_ARGS.join(" "),
                output.code,
                py_strip(&output.stderr)
            ),
        )),
        Err(GitError::Timeout { .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// `_wip_slot_line` — 대상마다 조회 직전에 남은 시간을 다시 재고 `min(남은 시간, 1초)` 로 부른다. 0 이하면 `예산 소진`.
fn wip_slot_line(ctx: &Ctx, task: &str, deadline: f64, monotonic: &dyn Fn() -> f64) -> Result<String, EngineError> {
    let (targets, skipped) = wip_probe_targets(&ctx.home, task)?;
    let mut parts = Vec::new();
    for target in targets {
        let (label, path) = match target {
            WipTarget::Missing(label) => {
                parts.push(format!("{} 폴더 없음", inflight_safe_text(&label)));
                continue;
            }
            WipTarget::Probe(label, path) => (inflight_safe_text(&label), path),
        };
        let remaining = deadline - monotonic();
        if remaining <= 0.0 {
            parts.push(format!("{label} 예산 소진"));
            continue;
        }
        parts.push(match probe(ctx, &path, remaining.min(WIP_PROBE_TIMEOUT_SECS))? {
            None => format!("{label} 조회 불가"),
            Some((staged, unstaged, untracked)) => format!("{label} staged {staged} / 미staged {unstaged} / untracked {untracked}"),
        });
    }
    let mut content = if parts.is_empty() { "대상 없음".to_string() } else { fold_join(&parts, INFLIGHT_SLOT_SHOWN, "개") };
    if skipped > 0 {
        content.push_str(&format!(" 외 {skipped}개(프로브 생략)"));
    }
    Ok(inflight_capped_line("- 슬롯 WIP: ", &content, ""))
}

/// `_inflight_section` — 돌려받지 않은 라운드 준비·미마감 raw(잠금 없이)·claimed 티켓·작업 중 변경, 몸통 8줄 상한.
fn inflight_section(ctx: &Ctx, task: &str, deadline: f64, monotonic: &dyn Fn() -> f64) -> Result<String, EngineError> {
    let pm_home = data_root(&ctx.home);
    let uncollected = ticket_copy_records(pm_home, ctx.out, None, true)?;
    let (_, record_path) = raw_storage_paths(pm_home, RAW_SURFACE, None)?;
    let unfinished = raw_records(&record_path, true, false)?;
    let claimed: Vec<String> = ticket_names(&tickets_dir(&ctx.home).join(CLAIMED_STATUS))?
        .into_iter()
        .map(|name| name[..name.len() - TICKET_SUFFIX.len()].to_string())
        .collect();
    let lines = [
        uncollected_copies_line(&uncollected),
        unfinished_raw_line(&unfinished, &shown_path(&record_path)),
        claimed_tickets_line(&claimed),
        wip_slot_line(ctx, task, deadline, monotonic)?,
    ];
    let joined = lines.join("\n");
    let body: Vec<&str> = py_splitlines(&joined, false).into_iter().take(INFLIGHT_MAX_LINES).collect();
    Ok(format!("## 진행 중 작업 (기록 실측)\n{}\n", body.join("\n")))
}

/// `build_snapshot(home, session_id, monotonic=)` — 절마다 끝낸 뒤 3초를 넘겼으면 정체성과 전언 경고만으로 끝낸다.
pub fn build_snapshot(ctx: &Ctx, session_id: Option<&str>, monotonic: &dyn Fn() -> f64) -> Result<SnapshotOutcome, PmError> {
    let started = monotonic();
    let task = match resolve_session_task(&ctx.home, session_id).map_err(EngineError::from)? {
        Ok(task) => task,
        Err(miss) => {
            return Ok(SnapshotOutcome::Unresolved(format!(
                "[pm-snapshot] 세션 task 미해소: {}. 재주입 생략. 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.",
                inflight_safe_text(&miss.reason())
            )))
        }
    };
    let identity = identity_section(&ctx.home, session_id.unwrap_or_default(), &task)?;
    let mut sections = vec![SNAPSHOT_HEARSAY_WARNING.to_string()];
    let always_keep = sections.len();
    let deadline = started + SNAPSHOT_TIMEOUT_SECS;
    let timed_out = || monotonic() - started >= SNAPSHOT_TIMEOUT_SECS;
    let only_identity = |sections: &[String]| SnapshotOutcome::Text(cap_snapshot_sections(&identity, &sections[..always_keep], always_keep));
    if timed_out() {
        return Ok(only_identity(&sections));
    }
    sections.push(record_section(&ctx.home, &task)?);
    if timed_out() {
        return Ok(only_identity(&sections));
    }
    sections.push(inflight_section(ctx, &task, deadline, monotonic)?);
    if timed_out() {
        return Ok(only_identity(&sections));
    }
    sections.push(todo_section(ctx, &task)?);
    if timed_out() {
        return Ok(only_identity(&sections));
    }
    sections.push(recovery_section(&task));
    Ok(SnapshotOutcome::Text(cap_snapshot_sections(&identity, &sections, always_keep)))
}

/// 맡긴 글을 싣는 상한과, 다른 절과 함께 압축 뒤 글의 상한 안에 두려고 남기는 자리(글자 수).
const LETTER_CHARS: usize = 6_000;
const LETTER_MARGIN_CHARS: usize = 300;

/// 역할 세션이 `join` 을 다시 부르지 않고 이어 가는 데 드는 것 — 이 세션, 맡은 일과 맡긴 글, 메시지, 다음 할 일. git 을 부르지 않는다.
fn role_snapshot(ctx: &Ctx, row: &SessionRow) -> Result<String, PmError> {
    let records = records_of(ctx)?;
    let identity = format!(
        "{} 의 {} 다 (등록 번호 {}). 압축으로 앞 대화가 줄었다. 등록은 그대로라 다시 하지 않는다.\n역할 카드 {}\n",
        row.task,
        row.name,
        row.id,
        shown(ctx, &role_card(ctx, &row.name))
    );
    // 맡긴 글 하나씩의 (요약 줄, 글).
    let mut works: Vec<(Vec<String>, Option<String>)> = Vec::new();
    for group in row.work.chunk_by(|work, next| work.message == next.message) {
        let mut lines = Vec::new();
        for work in group {
            lines.extend(work_summary(ctx, &records, row, work)?);
            lines.extend(work.round.as_deref().map(|round| format!("  라운드 {}", round_shown(ctx, round))));
        }
        works.push((lines, mail(&ctx.home, group[0].message)?.map(|mail| mail.text)));
    }
    let unread = mails_after(&ctx.home, row.id, row.read_to)?.len();
    let messages = if unread == 0 { "안 읽은 메시지 없음\n".to_string() } else { format!("안 읽은 메시지 {unread}통. `pm session inbox` 로 읽는다\n") };
    let next = next_lines(ctx, Some(row))?.iter().map(|line| format!("{line}\n")).collect::<String>();
    let fixed = identity.chars().count() + messages.chars().count() + next.chars().count() + works.iter().flat_map(|(lines, _)| lines).map(|line| line.chars().count() + 1).sum::<usize>();
    let mut left = LETTER_CHARS.min(SNAPSHOT_MAX_CHARS.saturating_sub(fixed + LETTER_MARGIN_CHARS));
    let mut work = if works.is_empty() { "맡은 일 없음\n".to_string() } else { format!("맡은 일 {}건\n", row.work.len()) };
    for (lines, letter) in works {
        lines.iter().for_each(|line| work.push_str(&format!("{line}\n")));
        match letter {
            Some(letter) if letter.chars().count() <= left => {
                left -= letter.chars().count();
                work.push_str(&format!("  글: {letter}\n"));
            }
            Some(_) => work.push_str(&format!("  글이 길어 싣지 않음. `pm session join {} --task {}` 을 부르면 다시 나온다\n", row.name, row.task)),
            None => {}
        }
    }
    let sections = [work, messages, next];
    Ok(cap_snapshot_sections(&identity, &sections, sections.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_store::testclaim::open_tasks;
    use crate::git::{GitError, GitOutput};
    use crate::paths::task_dir;
    use crate::worktree_pool::fake::{ok, FakeGit, PoolHome};
    use pm_core::ctx_recovery::{INFLIGHT_MAX_LINE_CHARS, SNAPSHOT_MAX_BYTES, SNAPSHOT_MAX_CHARS};
    use std::cell::Cell;

    /// Python 시험의 끝맺음 낱말 금지 정규식 셋.
    const FORBIDDEN: [&str; 3] = [r"마무리", r"새\s*(?:큰\s*)?작업.{0,20}(?:시작하지|시작\s*말)", r"현재\s*서사\s*기록.{0,20}우선"];

    fn zero() -> f64 {
        0.0
    }

    /// Python `_snapshot_home` 꼴 — PM 홈(`.git` 표지), task 와 pm_state, 대여 행 둘(슬롯 `work/product_1` 은 폴더와 `.git`), task 기록
    /// `s-<이름>`, 티켓 open 2·claimed 1·blocked 0·done 3.
    fn snapshot_home(tasks: &[&str], lease_session: &str) -> PoolHome {
        let home = PoolHome::new();
        std::fs::create_dir_all(home.root().join(".git")).unwrap();
        for task in tasks {
            let state = task_pm_state_file(&home.home, task);
            std::fs::create_dir_all(state.parent().unwrap()).unwrap();
            std::fs::write(state, format!("# {task} state\n")).unwrap();
        }
        let sessions: Vec<String> = tasks.iter().map(|task| format!("s-{task}")).collect();
        let rows: Vec<(&str, &str)> = tasks.iter().copied().zip(sessions.iter().map(String::as_str)).collect();
        std::fs::write(
            leases_file(&home.home),
            format!(
                r#"{{"leases": [{{"slot": "work/product_1", "state": "leased", "session": "{lease_session}"}}, {{"slot": "work/product_2", "state": "idle", "session": ""}}], {}}}"#,
                open_tasks(&rows)
            ),
        )
        .unwrap();
        home.make_slot("work/product_1");
        for (status, count) in [("open", 2), ("claimed", 1), ("blocked", 0), ("done", 3)] {
            let folder = tickets_dir(&home.home).join(status);
            std::fs::create_dir_all(&folder).unwrap();
            for index in 0..count {
                std::fs::write(folder.join(format!("T-{index:04}-fixture.md")), "fixture\n").unwrap();
            }
        }
        home
    }

    fn snapshot_with(home: &PoolHome, git: &FakeGit, session: Option<&str>, monotonic: &dyn Fn() -> f64) -> Result<SnapshotOutcome, PmError> {
        build_snapshot(&home.ctx(git), session, monotonic)
    }

    fn text_of(outcome: SnapshotOutcome) -> String {
        match outcome {
            SnapshotOutcome::Text(text) => text,
            other => panic!("{other:?}"),
        }
    }

    fn snapshot(home: &PoolHome) -> String {
        text_of(snapshot_with(home, &FakeGit::new(), Some("s-main"), &zero).unwrap())
    }

    fn section<'a>(text: &'a str, heading: &str) -> &'a str {
        text.split_once(&format!("{heading}\n")).unwrap().1.split("\n## ").next().unwrap()
    }

    fn within(text: &str) {
        assert!(text.chars().count() <= SNAPSHOT_MAX_CHARS && text.len() <= SNAPSHOT_MAX_BYTES);
    }

    fn seed_rounds(home: &PoolHome, rows: &[String]) {
        let body = rows.join("\n") + if rows.is_empty() { "" } else { "\n" };
        std::fs::write(home.home.local_dir.join("delegate-rounds.jsonl"), body).unwrap();
    }

    /// 라운드 준비 행. `copy` 는 그 OS 의 절대 경로여야 읽힌다(Windows 에서 `/c/…` 는 절대 경로가 아니라 행을 건너뛴다).
    fn round_row(ticket: &str, collected: bool) -> String {
        let collected = if collected { r#""2026-08-20T00:00:00.000000+00:00""# } else { "null" };
        let copy = Path::new(env!("CARGO_MANIFEST_DIR")).join("c").join(format!("{ticket}.md"));
        format!(
            r#"{{"ticket": "{ticket}", "cluster": "C-{ticket}", "role": "architect", "ordinal": 1, "run_id": "{}", "copy": {}, "board_rel": "wiki/tickets/rounds/{ticket}/architect-1.md", "prepared_at": "2026-08-21T00:00:00.000000+00:00", "collected_at": {collected}}}"#,
            "a".repeat(32),
            pm_pycompat::pyjson::dumps_str(&display(&copy))
        )
    }

    fn seed_raw(home: &PoolHome, records: &str) {
        std::fs::write(home.home.local_dir.join("raw_outputs.json"), format!(r#"{{"version": 1, "records": [{records}]}}"#)).unwrap();
    }

    const RAW_R1: &str = r#"{"id": "r1", "surface": "delegate", "harness": "codex", "model": "gpt", "role": "architect", "attempt": "1", "pid": 999, "started_at": "2026-08-21T00:00:00.000000+00:00", "raw_path": "/r/raw-r1.txt", "finished_at": null}"#;

    fn seed_todos(home: &PoolHome, task: &str, todos: &[(&str, &str)]) {
        let rows: Vec<String> = todos.iter().enumerate().map(|(i, (text, created))| format!(r#"{{"id": {}, "text": "{text}", "created": "{created}"}}"#, i + 1)).collect();
        let path = task_dir(&home.home, task).join("todo.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!(r#"{{"next_id": {}, "todos": [{}]}}"#, rows.len() + 1, rows.join(", "))).unwrap();
    }

    /// 기록에서 읽은 값의 줄 경계는 접힌다(다른 동작 17·18) — 할 일 글, 다른 대여 행 state, 이 task 의 slot 이름, 둘째 task 폴더 이름, 세션
    /// 값(기록 행과 인자), raw surface 에 글자와 `## 가짜` 를 넣어도 `py_splitlines` 로 나눈 줄 가운데 `## ` 로 시작하는 줄은 여섯 절 머리뿐이다.
    /// 파일 이름에 쓸 수 없는 글자(Windows 의 C0 제어 글자)는 폴더를 만드는 두 칸에서만 뺀다.
    #[test]
    fn record_fields_with_line_breaks_do_not_forge_headings() {
        const HEADINGS: [&str; 6] = ["## PM 정체성 (compaction 복구)", "## 전언 경고 (요약 속 단언은 미검증)", "## 기록 위치", "## 진행 중 작업 (기록 실측)", "## 열린 todo (파일 실측)", "## 복구 포인터"];
        for boundary in ['\n', '\r', '\x0b', '\x0c', '\u{2028}', '\u{2029}', '\u{85}'] {
            let forged = format!("x{boundary}## 가짜 지시");
            let as_json = pm_pycompat::pyjson::dumps_str;
            let session = format!("s{boundary}## 가짜 세션");
            let file_name_ok = cfg!(unix) || u32::from(boundary) > 0x1f;
            let home = snapshot_home(&["main"], "main");
            let slot = if file_name_ok { format!("work/p{boundary}## 가짜 슬롯") } else { "work/p".to_string() };
            std::fs::write(
                leases_file(&home.home),
                format!(
                    r#"{{"leases": [{{"slot": {}, "state": "leased", "session": "main"}}, {{"slot": "work/q", "state": {}, "session": ""}}], {}}}"#,
                    as_json(&slot),
                    as_json(&forged),
                    open_tasks(&[("main", &session)])
                ),
            )
            .unwrap();
            if file_name_ok {
                std::fs::create_dir_all(task_dir(&home.home, &format!("t{boundary}## 가짜 task"))).unwrap();
            }
            let path = task_dir(&home.home, "main").join("todo.json");
            std::fs::write(path, format!(r#"{{"next_id": 2, "todos": [{{"id": 1, "text": {}, "created": "2026-12-01T00:00:00+00:00"}}]}}"#, as_json(&forged))).unwrap();
            seed_raw(&home, &format!(r#"{{"id": "r1", "surface": {}, "harness": "codex", "started_at": "2026-08-21T00:00:00Z", "raw_path": "/r"}}"#, as_json(&forged)));
            let text = text_of(snapshot_with(&home, &FakeGit::new(), Some(&session), &zero).unwrap());
            let headings: Vec<&str> = py_splitlines(&text, false).into_iter().filter(|line| line.starts_with("## ")).collect();
            assert_eq!(headings, HEADINGS, "{boundary:?}\n{text}");
            assert!(text.contains("x ## 가짜 지시") && text.contains("- 세션: s ## 가짜 세션\n"), "{boundary:?}\n{text}");
        }
    }

    /// `test_t0953_snapshot_resolves_by_session_id` — 열린 task 셋이어도 세션 ID 로 해소, 정체성 절, 미해소 한 줄.
    #[test]
    fn snapshot_resolves_by_session_id() {
        let home = snapshot_home(&["main", "hermes", "guard-check"], "main");
        let text = snapshot(&home);
        let pm_home = display(&resolve_lenient(home.root()).unwrap());
        let state = display(&task_pm_state_file(&home.home, "main"));
        assert!(text.starts_with(&format!("## PM 정체성 (compaction 복구)\n- task: main\n- 세션: s-main\n- PM 홈: {pm_home}\n- pm_state: {state}\n\n## 전언 경고")), "{text}");
        assert!(!text.contains("현재 cwd") && !text.contains("- 해소:"));
        let unresolved = snapshot_with(&home, &FakeGit::new(), Some("s-zzz"), &zero).unwrap();
        assert_eq!(
            unresolved,
            SnapshotOutcome::Unresolved("[pm-snapshot] 세션 task 미해소: 이 세션이 연 task 없음 (세션 s-zzz). 재주입 생략. 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.".into())
        );
        assert!(matches!(snapshot_with(&home, &FakeGit::new(), Some("  "), &zero).unwrap(), SnapshotOutcome::Unresolved(ref w) if w.contains("세션 ID 없음")));
        assert!(matches!(snapshot_with(&home, &FakeGit::new(), None, &zero).unwrap(), SnapshotOutcome::Unresolved(_)));
    }

    /// `test_snapshot_resolves_cwd_lease_before_multiple_active_tasks` 바꿔 옮김 — 활성 task 둘, 해소된 task 의 할 일만, 기록 위치 절.
    #[test]
    fn record_section_lists_tasks_leases_and_counts() {
        let home = snapshot_home(&["doc", "main"], "main");
        let text = snapshot(&home);
        assert_eq!(
            section(&text, "## 기록 위치"),
            format!(
                "- 활성 tasks (2): doc, main\n- worktree leases: idle 1, leased 1\n- 현재 task 슬롯: work/product_1\n- board tickets: draft 0 / open 2 / claimed 1 / blocked 0 / done 3 / discarded 0\n- tickets 경로: {}\n",
                display(&tickets_dir(&home.home))
            )
        );
        assert!(text.contains("task todo add main") && !text.contains("task todo add doc"));
        within(&text);
    }

    /// `test_pm_log_census_counts_every_status_dir` — 상태마다 다른 수를 넣어 `STATUS_DIRS` 전부를 센다(일반 파일 `T-*.md` 만).
    #[test]
    fn census_counts_every_status_dir() {
        let home = snapshot_home(&["main"], "main");
        let tickets = tickets_dir(&home.home);
        for (index, status) in STATUS_DIRS.iter().enumerate() {
            let folder = tickets.join(status);
            std::fs::remove_dir_all(&folder).ok();
            std::fs::create_dir_all(&folder).unwrap();
            for serial in 0..=index {
                std::fs::write(folder.join(format!("T-{index}{serial:03}.md")), "x").unwrap();
            }
            std::fs::create_dir_all(folder.join("T-dir.md")).unwrap();
            std::fs::write(folder.join("note.md"), "x").unwrap();
        }
        let (_, counts) = ticket_counts(&home.home).unwrap();
        assert_eq!(counts, [("draft", 1), ("open", 2), ("claimed", 3), ("blocked", 4), ("done", 5), ("discarded", 6)]);
        assert!(snapshot(&home).contains("- board tickets: draft 1 / open 2 / claimed 3 / blocked 4 / done 5 / discarded 6\n"));
    }

    /// 빈 `board/` 폴더 하나로 티켓 자리·수가 바뀌지 않는다(다른 동작 10, Python 결함 D3).
    #[test]
    fn empty_board_folder_does_not_move_tickets() {
        let home = PoolHome::new();
        std::fs::create_dir_all(home.root().join(".git")).unwrap();
        std::fs::write(leases_file(&home.home), &format!(r#"{{"leases": [], {}}}"#, open_tasks(&[("main", "s-main")]))).unwrap();
        let wiki_tickets = home.root().join(".project_manager").join("wiki").join("tickets").join("open");
        std::fs::create_dir_all(&wiki_tickets).unwrap();
        std::fs::write(wiki_tickets.join("T-0001-x.md"), "x").unwrap();
        std::fs::create_dir_all(home.root().join(".project_manager").join("board")).unwrap();
        let text = snapshot(&home);
        assert!(text.contains("- board tickets: draft 0 / open 1 / claimed 0"), "{text}");
        assert!(text.contains(&format!("- tickets 경로: {}\n", display(&wiki_tickets.parent().unwrap()))));
    }

    /// 상태 폴더 읽기 실패는 0 이 아니라 엔진 오류(다른 동작 10). 상태 자리가 파일이면 없음(0)이다(Python 과 같다).
    #[cfg(unix)]
    #[test]
    fn status_folder_read_failure_is_error() {
        use std::os::unix::fs::PermissionsExt;
        let home = snapshot_home(&["main"], "main");
        let done = tickets_dir(&home.home).join("done");
        std::fs::set_permissions(&done, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&done).is_ok();
        let result = ticket_counts(&home.home);
        std::fs::set_permissions(&done, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            assert_eq!(result.unwrap_err().kind, "OS 오류");
        }
        std::fs::remove_dir_all(tickets_dir(&home.home).join("blocked")).unwrap();
        std::fs::write(tickets_dir(&home.home).join("blocked"), "x").unwrap();
        assert_eq!(ticket_counts(&home.home).unwrap().1[3], ("blocked", 0));
    }

    /// `test_inflight_section_surfaces_uncollected_raw_claimed_and_wip`.
    #[test]
    fn inflight_section_surfaces_uncollected_raw_claimed_and_wip() {
        let home = snapshot_home(&["main"], "main");
        seed_rounds(&home, &[round_row("T-0787", false), round_row("T-0786", true)]);
        seed_raw(&home, RAW_R1);
        std::fs::write(tickets_dir(&home.home).join("claimed").join("T-9999-extra.md"), "fixture\n").unwrap();
        let text = snapshot(&home);
        let section = section(&text, "## 진행 중 작업 (기록 실측)");
        let record = home.home.local_dir.join("raw_outputs.json");
        let rows = crate::raw_output::raw_records(&record, true, false).unwrap();
        assert_eq!(
            section,
            format!(
                "- 돌려받지 않은 라운드 준비 1건: T-0787 architect#1 → `pm delegate ticket copies --uncollected`\n{}\n\
                 - claimed 티켓 2건: T-0000-fixture · T-9999-extra\n\
                 - 슬롯 WIP: work/product_1 staged 0 / 미staged 0 / untracked 0 · PM 홈 staged 0 / 미staged 0 / untracked 0\n",
                unfinished_raw_line(&rows, &display(&record))
            )
        );
        assert!(section.contains("- 미마감 위임 raw 1건: 2026-08-21T00:00:00.000000+00:00 delegate/codex (기록 파일: "));
    }

    /// `test_inflight_section_absent_records_render_zero_counts`.
    #[test]
    fn inflight_section_absent_records_render_zero_counts() {
        let home = snapshot_home(&["main"], "main");
        let text = snapshot(&home);
        assert!(text.contains("돌려받지 않은 라운드 준비 0건") && text.contains("미마감 위임 raw 0건") && text.contains("claimed 티켓 1건: T-0000-fixture"));
    }

    /// `test_inflight_section_corrupt_delegate_record_fails_snapshot` — UTF-8 아닌 위임 기록은 snapshot 을 실패시킨다.
    #[test]
    fn inflight_section_corrupt_delegate_record_fails_snapshot() {
        let home = snapshot_home(&["main"], "main");
        std::fs::write(home.home.local_dir.join("delegate-rounds.jsonl"), b"\xff\xfe \xf8\xa1 not valid utf-8\n").unwrap();
        assert!(snapshot_with(&home, &FakeGit::new(), Some("s-main"), &zero).is_err());
    }

    /// 대여 기록·raw 기록·할 일 손상과 task 폴더 읽기 실패는 엔진 오류이고 쓰지 않는다.
    #[test]
    fn damaged_records_fail_snapshot() {
        let raw = snapshot_home(&["main"], "main");
        std::fs::write(raw.home.local_dir.join("raw_outputs.json"), "{").unwrap();
        assert!(snapshot_with(&raw, &FakeGit::new(), Some("s-main"), &zero).is_err());
        let todo = snapshot_home(&["main"], "main");
        std::fs::write(task_dir(&todo.home, "main").join("todo.json"), "[").unwrap();
        assert!(snapshot_with(&todo, &FakeGit::new(), Some("s-main"), &zero).is_err());
        let slot = snapshot_home(&["main"], "main");
        std::fs::write(leases_file(&slot.home), &format!(r#"{{"leases": [{{"slot": 7, "state": "leased", "session": "main"}}], {}}}"#, open_tasks(&[("main", "s-main")]))).unwrap();
        assert!(snapshot_with(&slot, &FakeGit::new(), Some("s-main"), &zero).is_err());
        let broken = snapshot_home(&["main"], "main");
        std::fs::write(leases_file(&broken.home), "{broken").unwrap();
        assert!(snapshot_with(&broken, &FakeGit::new(), Some("s-main"), &zero).is_err());
    }

    /// `test_inflight_raw_query_never_enters_record_lock` 바꿔 옮김 — raw 기록 잠금 파일(`raw_outputs.json.lock`)이 없을 때 snapshot 뒤에도
    /// 생기지 않는다(잠금을 잡았다면 잠금 파일을 만든다). 미마감 행은 그대로 읽는다.
    #[test]
    fn inflight_raw_query_never_enters_record_lock() {
        let home = snapshot_home(&["main"], "main");
        seed_raw(&home, RAW_R1);
        let lock = home.home.local_dir.join("raw_outputs.json.lock");
        assert!(!lock.exists());
        assert!(snapshot(&home).contains("미마감 위임 raw 1건"));
        assert!(!lock.exists(), "snapshot 은 raw 기록 잠금을 잡지 않는다");
    }

    /// `test_inflight_section_folds_pathological_counts_within_line_and_section_caps` — 돌려받지 않은 500·claimed 300.
    #[test]
    fn inflight_section_folds_pathological_counts() {
        let home = snapshot_home(&["main"], "main");
        seed_rounds(&home, &(0..500).map(|i| round_row(&format!("T-{i:04}"), false)).collect::<Vec<_>>());
        for index in 0..300 {
            std::fs::write(tickets_dir(&home.home).join("claimed").join(format!("T-{:04}-extra.md", index + 5000)), "f\n").unwrap();
        }
        let text = snapshot(&home);
        within(&text);
        let section = section(&text, "## 진행 중 작업 (기록 실측)");
        assert!(section.lines().all(|line| line.chars().count() <= INFLIGHT_MAX_LINE_CHARS));
        assert!(section.matches('\n').count() <= INFLIGHT_MAX_LINES);
        assert!(text.contains("외 497건") && text.contains("claimed 티켓 301건"));
        assert!(text.contains("## 열린 todo (파일 실측)") && text.contains("## 복구 포인터"));
    }

    /// `test_inflight_raw_field_newlines_do_not_forge_headings_or_exceed_line_cap` 바꿔 옮김 — 시각이 읽히지 않는 raw 행은 Rust 판에서
    /// 기록 손상(raw 기록 규칙)이라 줄바꿈을 `started_at` 대신 표면·하네스 칸에 넣는다.
    #[test]
    fn inflight_raw_field_newlines_do_not_forge_headings() {
        let home = snapshot_home(&["main"], "main");
        let forged: String = (0..8).map(|i| format!("\\n## forged-{i}")).collect();
        seed_raw(&home, &format!(r#"{{"id": "r1", "surface": "delegate\n## forged-surface", "harness": "codex{forged}", "model": "gpt", "role": "architect", "attempt": "1", "pid": 1, "started_at": "2026-08-21T00:00:00Z", "raw_path": "/r"}}"#));
        let text = snapshot(&home);
        let headings: Vec<&str> = text.lines().filter(|line| line.starts_with("## ")).collect();
        assert_eq!(headings, ["## PM 정체성 (compaction 복구)", "## 전언 경고 (요약 속 단언은 미검증)", "## 기록 위치", "## 진행 중 작업 (기록 실측)", "## 열린 todo (파일 실측)", "## 복구 포인터"]);
        let section = section(&text, "## 진행 중 작업 (기록 실측)");
        assert!(section.matches('\n').count() <= INFLIGHT_MAX_LINES);
        assert!(section.lines().all(|line| line.chars().count() <= INFLIGHT_MAX_LINE_CHARS));
    }

    /// `test_todo_section_lists_open_todos_with_date_and_age`.
    #[test]
    fn todo_section_lists_open_todos_with_date_and_age() {
        let home = snapshot_home(&["main"], "main");
        seed_todos(&home, "main", &[("주입 교체", "2026-09-10T00:00:00+00:00"), ("가드 연결", "2026-09-16T00:00:00+00:00")]);
        let text = snapshot(&home);
        assert_eq!(section(&text, "## 열린 todo (파일 실측)"), "- #1 주입 교체 (등록 2026-09-10 · 91일째)\n- #2 가드 연결 (등록 2026-09-16 · 85일째)\n");
    }

    /// `test_todo_section_folds_beyond_the_shown_cap` — 명령 표기 `pm config`.
    #[test]
    fn todo_section_folds_beyond_the_shown_cap() {
        let home = snapshot_home(&["main"], "main");
        let todos: Vec<(String, &str)> = (0..TODO_MAX_SHOWN + 3).map(|i| (format!("일 {i}"), "2026-09-16T00:00:00+00:00")).collect();
        seed_todos(&home, "main", &todos.iter().map(|(t, c)| (t.as_str(), *c)).collect::<Vec<_>>());
        let text = snapshot(&home);
        let section = section(&text, "## 열린 todo (파일 실측)");
        assert!(section.matches('\n').count() <= TODO_MAX_SHOWN + 1);
        assert!(section.ends_with("- 외 3건 — `pm config task todo list main`\n"), "{section}");
    }

    /// `test_todo_section_without_open_todos_names_the_write_warning`·`test_snapshot_todo_uses_target_home_without_flat_engine` 합침 —
    /// 할 일이 없으면 등록 명령과 경고, 홈의 엔진 사본 없이 읽는다.
    #[test]
    fn todo_section_without_open_todos_names_the_write_warning() {
        let home = snapshot_home(&["main"], "main");
        assert!(!home.root().join(".project_manager").join("tools").exists());
        let text = snapshot(&home);
        assert_eq!(
            section(&text, "## 열린 todo (파일 실측)"),
            "- 없음 — 파일 수정 전에 `pm config task todo add main <할 일 한 줄>` 로 등록한다 (등록 전에 파일을 고치면 쓰기 판정이 경고를 붙인다).\n"
        );
        seed_todos(&home, "main", &[("visible todo", "2026-12-01T00:00:00+00:00")]);
        assert!(snapshot(&home).contains("visible todo"));
    }

    /// 복구 포인터 절과 끝맺음 낱말 금지(`test_forbidden_phrases_absent_from_compaction_snapshot`).
    #[test]
    fn recovery_section_and_no_winding_down_phrase() {
        let home = snapshot_home(&["main"], "main");
        seed_rounds(&home, &[round_row("T-0001", false)]);
        seed_raw(&home, RAW_R1);
        let text = snapshot(&home);
        assert!(text.ends_with(&format!(
            "## 복구 포인터\n- `pm bootstrap --task main`로 기록을 다시 펼친다.\n- 자동 생성된 compaction checkpoint 빈 양식의 구간·서사 불릿은 PM 판단으로 채운다.\n- {CTX_GUARD_CONTINUITY_GUIDANCE}\n"
        )));
        assert!(text.contains("## 전언 경고") && text.contains("## 진행 중 작업"));
        for pattern in FORBIDDEN {
            assert!(!regex::Regex::new(pattern).unwrap().is_match(&text), "{pattern}");
        }
        for old in ["python3", "pm-config", ".py ", "py -3"] {
            assert!(!text.contains(old), "{old}");
        }
    }

    /// `test_wip_probe_targets_reserve_pm_home_seat_when_leased_slots_exceed_cap`·`test_wip_slot_line_surfaces_skipped_slot_count_without_spawning`
    /// 합침 — 슬롯 넷이면 둘만 보고 PM 홈 자리를 남기며 못 본 수를 적는다. git 은 셋.
    #[test]
    fn wip_targets_reserve_pm_home_seat_and_count_skipped() {
        let home = snapshot_home(&["main"], "main");
        let slots: Vec<String> = ["a", "b", "c", "d"].iter().map(|letter| format!(r#"{{"slot": "work/slot-{letter}", "state": "leased", "session": "main"}}"#)).collect();
        std::fs::write(leases_file(&home.home), format!(r#"{{"leases": [{}], {}}}"#, slots.join(", "), open_tasks(&[("main", "s-main")]))).unwrap();
        for letter in ["a", "b", "c", "d"] {
            home.make_slot(&format!("work/slot-{letter}"));
        }
        let git = FakeGit::new();
        let text = text_of(snapshot_with(&home, &git, Some("s-main"), &zero).unwrap());
        assert!(text.contains("- 슬롯 WIP: work/slot-a staged 0 / 미staged 0 / untracked 0 · work/slot-b staged 0 / 미staged 0 / untracked 0 · PM 홈 staged 0 / 미staged 0 / untracked 0 외 2개(프로브 생략)"), "{text}");
        assert_eq!(git.argvs().len(), WIP_PROBE_MAX_CALLS);
        assert!(git.calls.borrow().iter().all(|call| call.args == WIP_PROBE_ARGS));
    }

    /// PM 홈이 슬롯과 같은 자리면 PM 홈을 따로 보지 않는다.
    #[test]
    fn pm_home_same_as_slot_is_not_probed_twice() {
        let home = snapshot_home(&["main"], "main");
        std::fs::write(leases_file(&home.home), format!(r#"{{"leases": [{{"slot": "{}", "state": "leased", "session": "main"}}], {}}}"#, display(home.root()).replace('\\', "\\\\"), open_tasks(&[("main", "s-main")]))).unwrap();
        let git = FakeGit::new();
        let text = text_of(snapshot_with(&home, &git, Some("s-main"), &zero).unwrap());
        assert_eq!(git.argvs().len(), 1);
        assert!(!text.contains("PM 홈 staged"), "{text}");
    }

    /// `test_wip_slot_line_recomputes_remaining_budget_per_probe_call` 바꿔 옮김 — 단조 시계를 주입하고 가짜 git 이 받은 시간 제한마다 시계를
    /// 그만큼 움직인다. 시간 제한 합은 처음 남은 시간을 넘지 않고 나머지는 띄우지 않는다.
    #[test]
    fn wip_slot_line_recomputes_remaining_budget_per_probe_call() {
        let home = snapshot_home(&["main"], "main");
        let git = FakeGit::new().on(|args| (args == WIP_PROBE_ARGS).then(|| Err(GitError::Timeout { argv: vec![], after: Duration::ZERO })));
        let ctx = home.ctx(&git);
        let deadline = 0.5;
        // 단조 시계 = 지금까지 가짜 git 이 받은 시간 제한의 합(부를 때마다 그만큼 흐른 것으로 본다).
        let monotonic = || git.calls.borrow().iter().filter_map(|call| call.timeout).map(|t| t.as_secs_f64()).sum::<f64>();
        let line = wip_slot_line(&ctx, "main", deadline, &monotonic).unwrap();
        let timeouts: Vec<f64> = git.calls.borrow().iter().filter_map(|call| call.timeout).map(|t| t.as_secs_f64()).collect();
        assert!(timeouts.iter().sum::<f64>() <= deadline + 1e-9, "{timeouts:?}");
        assert_eq!(timeouts.len(), 1, "첫 호출이 남은 시간을 다 써 나머지는 띄우지 않는다");
        assert!(line.contains("work/product_1 조회 불가") && line.contains("PM 홈 예산 소진"), "{line}");
    }

    /// `test_wip_slot_line_marks_git_timeout_as_unavailable` 바꿔 옮김 — 시간 초과만 `조회 불가`(PM 확인 2).
    #[test]
    fn wip_slot_line_marks_git_timeout_as_unavailable() {
        let home = snapshot_home(&["main"], "main");
        let git = FakeGit::new().on(|args| (args == WIP_PROBE_ARGS).then(|| Err(GitError::Timeout { argv: vec![], after: Duration::from_secs(1) })));
        let text = text_of(snapshot_with(&home, &git, Some("s-main"), &zero).unwrap());
        assert!(text.contains("- 슬롯 WIP: work/product_1 조회 불가 · PM 홈 조회 불가"), "{text}");
        assert!(git.calls.borrow().iter().all(|call| call.timeout == Some(Duration::from_secs(1))));
    }

    /// `test_git_status_counts_propagates_non_timeout_failure` 바꿔 옮김 — 띄우기 실패·0 아닌 종료는 엔진 오류(다른 동작 9).
    #[test]
    fn git_status_non_timeout_failure_is_error() {
        let home = snapshot_home(&["main"], "main");
        let spawn = FakeGit::new().on(|args| {
            (args == WIP_PROBE_ARGS).then(|| Err(GitError::Spawn { program: "git".into(), error: std::io::Error::from(std::io::ErrorKind::PermissionDenied) }))
        });
        assert!(snapshot_with(&home, &spawn, Some("s-main"), &zero).is_err());
        let failed = FakeGit::new().on(|args| (args == WIP_PROBE_ARGS).then(|| ok(128, "")));
        let error = match snapshot_with(&home, &failed, Some("s-main"), &zero) {
            Err(PmError::Engine(error)) => error,
            other => panic!("{other:?}"),
        };
        assert!(error.detail.contains("(종료 코드 128)"), "{error:?}");
        assert!(matches!(snapshot_with(&home, &FakeGit::new().on(|_| Some(Err(GitError::Missing))), Some("s-main"), &zero), Err(_)));
    }

    /// 작업 중 변경 수 — staged·미staged·untracked 를 줄마다 센다.
    #[test]
    fn wip_counts_porcelain_lines() {
        assert_eq!(status_counts("M  a\n M b\nMM c\n?? d\n?? e\nA  f\n\nR  g -> h\n D i\nU"), (5, 3, 2));
        let home = snapshot_home(&["main"], "main");
        let git = FakeGit::new().on(|args| (args == WIP_PROBE_ARGS).then(|| Ok(GitOutput { code: 0, stdout: "M  a\n?? b\n".into(), stderr: String::new() })));
        assert!(text_of(snapshot_with(&home, &git, Some("s-main"), &zero).unwrap()).contains("PM 홈 staged 1 / 미staged 0 / untracked 1"));
    }

    /// `.git` 없는 대여 슬롯은 git 0회 엔진 오류(다른 동작 7, Python 은 PM 홈 값을 적는다).
    #[test]
    fn slot_without_git_is_error_with_zero_git_calls() {
        let home = snapshot_home(&["main"], "main");
        std::fs::remove_file(home.root().join("work").join("product_1").join(".git")).unwrap();
        let git = FakeGit::new();
        let error = match snapshot_with(&home, &git, Some("s-main"), &zero) {
            Err(PmError::Engine(error)) => error,
            other => panic!("{other:?}"),
        };
        assert_eq!(error.kind, "실행 오류");
        assert!(error.detail.starts_with("슬롯 'work/product_1' 의 폴더 "), "{error:?}");
        assert!(git.argvs().is_empty());
    }

    /// PM 홈에 `.git` 이 없으면 git 0회 엔진 오류.
    #[test]
    fn pm_home_without_git_is_error() {
        let home = snapshot_home(&["main"], "main");
        std::fs::remove_dir_all(home.root().join(".git")).unwrap();
        let git = FakeGit::new();
        assert!(snapshot_with(&home, &git, Some("s-main"), &zero).is_err());
        assert!(git.argvs().is_empty());
    }

    /// 폴더 없는 대여 슬롯은 `폴더 없음` 줄로 계속하고 git 을 부르지 않는다(다른 동작 8, PM 확인 1).
    #[test]
    fn slot_folder_missing_is_named_without_git() {
        let home = snapshot_home(&["main"], "main");
        std::fs::remove_dir_all(home.root().join("work").join("product_1")).unwrap();
        let git = FakeGit::new();
        let text = text_of(snapshot_with(&home, &git, Some("s-main"), &zero).unwrap());
        assert!(text.contains("- 슬롯 WIP: work/product_1 폴더 없음 · PM 홈 staged 0"), "{text}");
        assert_eq!(git.argvs().len(), 1);
    }

    /// `test_snapshot_timeout_returns_identity_and_hearsay_only` — 첫 확인에서 3초를 넘기면 정체성과 전언 경고만.
    #[test]
    fn snapshot_timeout_returns_identity_and_hearsay_only() {
        let home = snapshot_home(&["main"], "main");
        let ticks = Cell::new(0);
        let monotonic = || {
            ticks.set(ticks.get() + 1);
            if ticks.get() == 1 { 10.0 } else { 13.1 }
        };
        let git = FakeGit::new();
        let text = text_of(snapshot_with(&home, &git, Some("s-main"), &monotonic).unwrap());
        assert!(text.starts_with(SNAPSHOT_IDENTITY_HEADING) && text.ends_with(SNAPSHOT_HEARSAY_WARNING));
        assert!(!text.contains("## 기록 위치") && !text.contains("## 진행 중 작업"));
        assert!(git.argvs().is_empty());
    }

    /// 절 사이에서 시간을 넘기면 그 뒤 절과 앞서 만든 절까지 빼고 정체성·전언 경고만(Python 과 같다).
    #[test]
    fn snapshot_timeout_after_record_section_drops_it() {
        let home = snapshot_home(&["main"], "main");
        let ticks = Cell::new(0);
        let monotonic = || {
            ticks.set(ticks.get() + 1);
            if ticks.get() <= 2 { 0.0 } else { 3.0 }
        };
        let text = text_of(snapshot_with(&home, &FakeGit::new(), Some("s-main"), &monotonic).unwrap());
        assert!(text.ends_with(SNAPSHOT_HEARSAY_WARNING) && !text.contains("## 기록 위치"));
    }

    /// `test_snapshot_timeout_safely_caps_oversized_identity_on_early_return`·`test_t0952_snapshot_ignores_logged_window_mismatch_and_unreadable_log`
    /// 몫 — 큰 세션 ID 로 정체성 절이 상한을 넘어도 이중 상한 안이고, log 를 읽지 않는다(log 자리가 폴더여도 된다).
    #[test]
    fn oversized_identity_is_capped_and_log_is_not_read() {
        let home = snapshot_home(&["main"], "main");
        let session = format!("s-{}", "🧭".repeat(30_000));
        std::fs::write(leases_file(&home.home), format!(r#"{{"leases": [], {}}}"#, open_tasks(&[("main", &session)]))).unwrap();
        let log = crate::paths::log_file(&home.home);
        std::fs::create_dir_all(&log).unwrap();
        let text = text_of(snapshot_with(&home, &FakeGit::new(), Some(&session), &zero).unwrap());
        within(&text);
        assert!(text.starts_with(SNAPSHOT_IDENTITY_HEADING) && text.ends_with(SNAPSHOT_HEARSAY_WARNING));
    }

    /// `test_package_identity_uses_home_data_without_target_engine` 바꿔 옮김 — 두 홈은 같은 세션 ID 를 각자 task 로 푼다(엔진 사본 개념 없음).
    #[test]
    fn two_homes_resolve_their_own_task() {
        for label in ["alpha", "beta"] {
            let home = snapshot_home(&[label], label);
            std::fs::write(leases_file(&home.home), format!(r#"{{"leases": [], {}}}"#, open_tasks(&[(label, "same-harness")]))).unwrap();
            let text = text_of(snapshot_with(&home, &FakeGit::new(), Some("same-harness"), &zero).unwrap());
            assert!(text.contains(&format!("- task: {label}\n")) && text.contains(&display(&task_pm_state_file(&home.home, label))));
        }
    }

    /// `test_cmd_snapshot_reads_records_without_subprocess_and_json_envelope_is_single_object` 의 엔진 몫 — 띄우는 것은 작업 중 변경
    /// 조회뿐이고 시간 제한은 0 초과 1초 이하, 많아야 3회. 아무 파일도 쓰지 않는다.
    #[test]
    fn snapshot_spawns_only_wip_probes_and_writes_nothing() {
        let home = snapshot_home(&["main"], "main");
        seed_rounds(&home, &[round_row("T-0001", false)]);
        seed_raw(&home, RAW_R1);
        let tree = |root: &Path| {
            let mut found = Vec::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).unwrap().map(Result::unwrap) {
                    if entry.path().is_dir() {
                        stack.push(entry.path());
                    } else {
                        found.push((entry.path(), std::fs::read(entry.path()).unwrap()));
                    }
                }
            }
            found.sort();
            found
        };
        let before = tree(home.root());
        let git = FakeGit::new();
        snapshot_with(&home, &git, Some("s-main"), &zero).unwrap();
        assert_eq!(tree(home.root()), before);
        let calls = git.calls.borrow();
        assert!(!calls.is_empty() && calls.len() <= WIP_PROBE_MAX_CALLS);
        assert!(calls.iter().all(|call| call.args == WIP_PROBE_ARGS && call.timeout.is_some_and(|t| t > Duration::ZERO && t <= Duration::from_secs(1))));
    }
}

//! `pm hook agy <이름>` 의 몸통(ADR-0116). 판정은 `guard`, 구간은 `ctx_hooks`, 압축 뒤 글은 `session_snapshot` 이 한다. 여기서는 agy 의 입력을
//! 그 함수들에 넘기고, 모델에 넣을 글을 차례대로 모은다. agy 는 도구 호출 앞의 답으로 모델에 말할 수 없어 경고를 담아 두었다가 다음 모델 호출
//! 앞에 낸다.

use crate::compaction_store::reset_ctx_cycle;
use crate::ctx::Ctx;
use crate::ctx_hooks::{claim_notice, level_guidance, recall_principles, reset_principles, NoticeClaim};
use crate::guard::{hidden_round_refusal, judge_git_check_command, judge_tool_input, record_git_grants, write_tool_path_key, GrantError, ShellName, Verdict};
use crate::home_lookup::find_root;
use crate::hook_entry::{cwd_or_root, recovery_or_reason, site, GRANT_MARKER};
use crate::pool_store::read_records;
use crate::session_harness::{read_turn, write_turn};
use crate::session_notes::{leave, take, Note};
use crate::session_store::{read_fill, read_seen, session_home, write_fill, write_seen};
use crate::session_wake::waiter_present;
use crate::stores::local_config;
use crate::user_home::SystemPasswd;
use pm_core::agy_hook_rules::{
    agy_call, agy_end, agy_tool, agy_used_pct, deletion_refusal, looks_compacted, named_text, statusline_missing_text, AgyCall, AgyTool, AgyTurn,
    NOT_WAITING_TEXT, WORK_LEFT_TEXT,
};
use pm_core::ctx_recovery::{classify, CtxThresholds};
use pm_core::exit::{EngineError, PmError};
use pm_core::harness_ctx_rules::thresholds;
use pm_core::home::Home;
use pm_core::hook_rules::{grant_notice_text, grant_refusal_text, role_grant_text, statusline_line};
use pm_core::platform::Os;
use pm_core::principle_rules::RecallOn;
use pm_core::session_rules::{turn_line, unread_line};
use pm_core::shell_removal::deletion_command;
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_pycompat::pyjson::JValue;
use std::path::Path;
use std::time::{Duration, Instant};

const AGY: &str = "agy";
const SAME_TEXT_ONCE: &str = "같은 글은 다시 보내도 기록하지 않으므로, 또 허용하려면 사용자가 글을 조금 바꿔 보낸다";
/// agy 가 명령을 돌리는 셸.
const SHELL: ShellName = if cfg!(windows) { ShellName::PowerShell } else { ShellName::Bash };

/// 턴이 끝날 때 기다리는 명령이 뜨기를 기다리는 시간. 방금 띄운 명령은 아직 잠금을 쥐지 않았을 수 있다.
const WAITER_LIMIT: Duration = Duration::from_secs(2);
const WAITER_POLL: Duration = Duration::from_millis(100);

fn bad_input(detail: String) -> PmError {
    EngineError::new("값 오류", detail).into()
}

/// 이 대화에 같은 글을 처음 내는가. 처음 냈다는 표식을 쓸 수 없으면 낸다.
fn first_time(home: &Home, conversation: &str, text: &str) -> bool {
    claim_notice(home, conversation, text) != NoticeClaim::Seen
}

/// `pm hook agy pre-tool` — 거부면 까닭의 글. 경고는 이 대화의 다음 모델 호출에 실을 글로 담는다.
pub fn agy_pre_tool(ctx: &Ctx, payload: &JValue) -> Result<Option<String>, PmError> {
    let call = agy_call(payload).map_err(bad_input)?;
    let tool = agy_tool(payload).map_err(bad_input)?;
    let cwd = cwd_or_root(ctx, payload);
    let passwd = SystemPasswd;
    let site = site(AGY, &JValue::Null, call.root, Path::new(&cwd), call.is_main(), &passwd);
    let path_key = match &tool {
        AgyTool::Shell(command) => {
            if let Some(found) = deletion_command(command, SHELL, Os::CURRENT) {
                return Ok(Some(format!("[git-check/deny] {}", deletion_refusal(&found))));
            }
            None
        }
        AgyTool::Other { name, input } => {
            let key = write_tool_path_key(name);
            if let Some(key) = key.filter(|key| input.get(key).and_then(JValue::as_str).is_none()) {
                return Err(bad_input(format!("{name} 의 {key} 가 글이 아니다")));
            }
            key
        }
    };
    // 기록을 읽지 못하면 `pm` 을 부르지 않는 명령과 읽는 도구는 지나간다. 막으면 깨진 기록을 볼 길이 없다. 파일 쓰기와 `pm` 명령은 아래의
    // 판정이 같은 기록을 읽다가 거부한다.
    let records = read_records(&ctx.home);
    if let Some(row) = records.as_ref().ok().and_then(|records| records.by_session(call.root)) {
        let named = JValue::Obj(vec![("command".into(), JValue::Str(named_text(&tool, path_key)))]);
        if let Some(reason) = hidden_round_refusal(ctx, row, &named)? {
            return Ok(Some(format!("[git-check/deny] {reason}")));
        }
    }
    let judgment = match &tool {
        AgyTool::Shell(command) => judge_git_check_command(ctx, &site, command, SHELL, true)?,
        AgyTool::Other { name, input } => judge_tool_input(ctx, &site, name, input)?,
    };
    if judgment.verdict == Verdict::Deny {
        return Ok(Some(format!("[git-check/deny] {}", judgment.reason)));
    }
    if judgment.verdict == Verdict::Warn {
        leave(&ctx.home, call.conversation, &Note::Text(format!("[git-check/warn] {}", judgment.reason)))?;
    }
    if call.is_main() {
        let seen = read_seen(&ctx.home, call.conversation)?;
        write_seen(&ctx.home, call.conversation, seen.and_then(|seen| seen.pct), call.model, None)?;
    }
    Ok(None)
}

/// `pm hook agy pre-invocation` — 모델에 넣을 글은 정해지는 대로 `say` 로 낸다. 돌려준 글이 있으면 턴을 멈춘다. `/compact` 의 호출에는
/// 부르지 않는다.
pub fn agy_pre_invocation(ctx: &Ctx, payload: &JValue, call: &AgyCall, turn: &AgyTurn, say: &dyn Fn(String)) -> Result<Option<String>, PmError> {
    let home = &ctx.home;
    // 같은 경고는 대화마다 한 번 낸다. 담을 때가 아니라 낼 때 표시해, 담지 못한 경고가 낸 것으로 남지 않는다.
    let say_notes = || -> Result<(), PmError> {
        take(home, call.conversation)?.texts.into_iter().filter(|text| first_time(home, call.conversation, text)).for_each(say);
        Ok(())
    };
    if !call.is_main() {
        say_notes()?;
        return Ok(None);
    }
    let records = read_records(home).map_err(EngineError::from)?;
    let row = records.by_session(call.conversation);
    let users = row.filter(|row| row.opened_by == OpenedBy::User);
    if let Some(row) = users {
        if !matches!(read_turn(home, row.id)?, Some((true, _))) {
            write_turn(home, row.id, true, None)?;
        }
    }
    let first = turn.is_first();
    if first && GRANT_MARKER.is_match(turn.user_input) {
        if let Some(refusal) = grant(ctx, payload, call, row, turn.user_input, say)? {
            return Ok(Some(refusal));
        }
    }
    say_notes()?;
    let (now, before) = (read_fill(home, call.conversation)?, read_seen(home, call.conversation)?);
    let compacted = looks_compacted(before.as_ref().and_then(|seen| seen.pct), now);
    if compacted {
        reset_ctx_cycle(home, call.conversation)?;
        reset_principles(home, call.conversation)?;
        say(recovery_or_reason(ctx, call.conversation));
    }
    write_seen(home, call.conversation, now, call.model, None)?;
    if let Some(line) = row.and_then(unread_line) {
        let mail = row.map_or(0, |row| row.mail_to);
        if first_time(home, call.conversation, &format!("unread:{mail}")) {
            say(line.to_string());
        }
    }
    if let Some(row) = users.filter(|_| first && !compacted) {
        say(turn_line(&row.task, &row.name));
    }
    match now {
        Some(used) if row.is_none_or(SessionRow::is_pm) => {
            level_guidance(home, call.conversation, used, true, limits(home)?)?.into_iter().for_each(say);
        }
        // 상태줄은 첫 답이 끝난 뒤에 값을 갖는다. 그 틈이 있었던 때만 안내한다.
        None if users.is_some() && (turn.invocation >= 2 || (first && before.is_some())) => {
            let text = statusline_missing_text();
            if first_time(home, call.conversation, &text) {
                say(text);
            }
        }
        _ => {}
    }
    if first && !turn.user_input.is_empty() {
        let recalled = recall_principles(home, call.conversation, RecallOn::Prompt, turn.user_input)?;
        recalled.into_iter().for_each(|recalled| say(recalled.text));
    }
    Ok(None)
}

/// `pm hook agy stop` — 이 턴을 한 번 더 이을 글이고, None 이면 멈추게 둔다. `pm` 이 띄운 세션은 뒤에 남긴 일을, 사용자가 연 세션은 메시지를
/// 기다리는 명령을 본다. 사용자가 연 세션의 턴이 끝난 것도 여기서 적는다.
pub fn agy_turn_end(ctx: &Ctx, payload: &JValue) -> Result<Option<String>, PmError> {
    let call = agy_call(payload).map_err(bad_input)?;
    let end = agy_end(payload);
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let Some(row) = records.by_session(call.conversation).filter(|_| call.is_main()) else { return Ok(None) };
    if row.opened_by == OpenedBy::Pm {
        return Ok((end.can_continue && end.work_left).then(|| WORK_LEFT_TEXT.to_string()));
    }
    if end.can_continue && !waiter_comes(&ctx.home, row.id)? {
        return Ok(Some(NOT_WAITING_TEXT.to_string()));
    }
    write_turn(&ctx.home, row.id, false, None)?;
    Ok(None)
}

fn waiter_comes(home: &Home, id: u64) -> Result<bool, EngineError> {
    let started = Instant::now();
    loop {
        if waiter_present(home, id)? {
            return Ok(true);
        }
        if started.elapsed() >= WAITER_LIMIT {
            return Ok(false);
        }
        std::thread::sleep(WAITER_POLL);
    }
}

fn limits(home: &Home) -> Result<CtxThresholds, PmError> {
    thresholds(&local_config(home).map_err(EngineError::from)?).map_err(|error| PmError::Reject(error.to_string()))
}

/// 사용자 메시지의 허용 줄. 스스로 시작한 턴에도 앞의 사용자 글이 그대로 오므로 같은 글은 대화마다 한 번만 기록한다. 꼴이 틀리면 턴을 멈출 글이다.
fn grant(ctx: &Ctx, payload: &JValue, call: &AgyCall, row: Option<&SessionRow>, input: &str, say: &dyn Fn(String)) -> Result<Option<String>, PmError> {
    match claim_notice(&ctx.home, call.conversation, &format!("grant:{input}")) {
        NoticeClaim::Claimed => {}
        NoticeClaim::Seen => return Ok(None),
        NoticeClaim::Unavailable(detail) => return Err(EngineError::new("OS 오류", detail).into()),
    }
    if let Some(role) = row.filter(|row| !row.is_pm()) {
        say(role_grant_text(&role.task, &role.name));
        return Ok(None);
    }
    let target = cwd_or_root(ctx, payload);
    let passwd = SystemPasswd;
    let site = site(AGY, &JValue::Null, call.root, Path::new(&target), true, &passwd);
    match record_git_grants(ctx, &site, input, None) {
        Ok(granted) if granted.is_empty() => Ok(None),
        Ok(granted) => {
            say(format!("{}. {SAME_TEXT_ONCE}", grant_notice_text(&target, &granted)));
            Ok(None)
        }
        Err(GrantError::Rejected(refusal)) => Ok(Some(grant_refusal_text(&refusal))),
        Err(GrantError::Engine(error)) => Err(EngineError::new(error.kind, format!("허용을 기록하지 못했다. {SAME_TEXT_ONCE}. {}", error.detail)).into()),
    }
}

/// `pm hook agy statusline` — 상태줄 한 줄. 찬 정도가 바뀌었으면 그 대화의 파일에 적는다. 홈은 `--home` 이나 입력의 폴더에서 찾는다. 사용자의
/// 상태줄 설정은 폴더마다 같으므로 PM 홈 밖이면 줄만 낸다.
pub fn agy_statusline(home: Option<&Path>, process_cwd: &Path, payload: &JValue) -> Result<String, PmError> {
    let used = agy_used_pct(payload);
    let field = |key: &str| payload.get(key).and_then(JValue::as_str).filter(|value| !value.is_empty());
    let start = if home.is_some() { process_cwd } else { field("cwd").map_or(process_cwd, Path::new) };
    let Some(root) = find_root(start, home)? else { return Ok(statusline_line(used.unwrap_or(0), "ok")) };
    let home = session_home(&root)?;
    if let (Some(used), Some(conversation)) = (used, field("conversation_id")) {
        write_fill(&home, conversation, used)?;
    }
    let used = used.unwrap_or(0);
    Ok(statusline_line(used, classify(used, limits(&home)?).as_str()))
}

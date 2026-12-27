//! 맞춤 갈래 명령의 자동 맞추기 (T-1181 S3절) — 맞춘 판 기록이 이 pm 보다 옛 판인 홈에서 본 명령 전에 프로젝트 파일을 이 pm 으로 맞춘다.
//!
//! 맞추기는 모으는 출력기(`Out::capture`)로 돌아 표준 출력에 한 바이트도 쓰지 않는다(본 명령의 기계 출력을 지킨다). 성공이면 모은 줄
//! 가운데 표준 오류 줄과 백업 줄·사용자가 볼 줄·요약 줄·하네스 줄만 표준 오류에 낸다. 실패면 모은 줄을 모두 표준 오류에 내고 멈춤 줄과 1, 엔진 오류는
//! 그대로 올린다. Ctrl+C 면 모은 줄을 낸 뒤 130. 끝나지 않으면 본 명령을 돌지 않는다.

use pm_core::engine_pin::EngineIdentity;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::install_rules::ADD_HARNESS_ADAPTER;
use pm_core::update_rules::backup_line;
use pm_infra::bridge::remove_entry_stubs as remove_stub_files;
use pm_infra::clock::Clock;
use pm_infra::ctx::Ctx;
use pm_infra::engine_files_push::Pushed;
use pm_infra::engine_update::{sync_for_command, CommandSync};
use pm_infra::env::Env;
use pm_infra::git::{CachingGit, GitRunner};
use pm_infra::out::{Captured, Out};
use pm_infra::paths::home_at;
use pm_infra::process::InterruptGuard;
use pm_infra::update::UpdateOutcome;
use std::path::Path;

/// 하네스 줄에 싣는 경로 수.
const HARNESS_PATHS_SHOWN: usize = 3;
/// 기록 파일(바뀐 파일 수에 더한다).
const RECORD_FILES: usize = 1;
/// 출하본 맞추기가 거절 없이 성공이 아닌 끝(`Exit::Rejected`)으로 멈췄을 때의 까닭.
const SHIPPED_SYNC_STOPPED: &str = "출하 파일 맞추기가 멈췄다";
/// 거절 글의 머리.
const REFUSAL_HEAD: &str = "[중단] ";

/// 안내 글의 판 — 판이 다르면 판, 같고 커밋만 다르면 짧은 정체(`v1.10.0 (0123456789ab)`).
fn shown_versions(from: &EngineIdentity, to: &EngineIdentity) -> (String, String) {
    if from.version == to.version {
        (from.short(), to.short())
    } else {
        (from.version.clone(), to.version.clone())
    }
}

/// 요약 줄 — 바뀐 파일 수는 맞추기가 쓴 파일(같은 바이트로 다시 쓴 파일 포함)에 기록 파일을 더한 값이다.
/// `note` 는 올리지 않고 커밋까지만 했을 때의 까닭이다.
pub(crate) fn summary_line(from: &EngineIdentity, to: &EngineIdentity, changed: usize, note: &str) -> String {
    let (from, to) = shown_versions(from, to);
    format!("[맞춤] 이 프로젝트 파일을 pm {from} → {to} 으로 맞췄다 (바뀐 파일 {}개){note}", changed + RECORD_FILES)
}

/// 하네스 줄 — 바뀐 파일 가운데 어댑터 자리(폴더 아래나 그 파일)가 있을 때만.
pub(crate) fn harness_line(changed: &[String]) -> Option<String> {
    let under_adapter = |rel: &str| ADD_HARNESS_ADAPTER.iter().flat_map(|(_, dirs, _)| dirs.iter()).any(|dir| rel == *dir || rel.starts_with(&format!("{dir}/")));
    let paths: Vec<&str> = changed.iter().map(String::as_str).filter(|rel| under_adapter(rel)).collect();
    if paths.is_empty() {
        return None;
    }
    let shown = paths.iter().take(HARNESS_PATHS_SHOWN).copied().collect::<Vec<_>>().join(", ");
    let more = paths.len().saturating_sub(HARNESS_PATHS_SHOWN);
    let rest = if more > 0 { format!(" 외 {more}개") } else { String::new() };
    Some(format!("[맞춤] 하네스 설정이 바뀌었다 ({shown}{rest}). 하네스 세션을 다시 시작한다 (Codex 는 /hooks 에서 다시 신뢰)"))
}

/// 맞추기 실패 줄.
pub(crate) fn failed_line(running: &EngineIdentity, reason: &str) -> String {
    format!("{REFUSAL_HEAD}프로젝트 파일을 pm {} 으로 맞추지 못했다: {reason}. 고친 뒤 다시 실행한다", running.version)
}

/// 모은 줄을 쓴 차례대로 표준 오류에(표준 출력 줄 포함).
fn replay_all(out: &Out, captured: &Captured) {
    captured.lines().iter().for_each(|(_, line)| out.err_line(line));
}

/// 성공한 맞추기의 줄 — 모은 줄 가운데 표준 오류 줄, 백업 줄, 사용자가 볼 줄, 요약, 하네스 줄(모두 표준 오류).
fn report_success(out: &Out, captured: &Captured, from: &EngineIdentity, running: &EngineIdentity, outcome: &UpdateOutcome, pushed: &Pushed) {
    captured.lines().iter().filter(|(stderr, _)| *stderr).for_each(|(_, line)| out.err_line(line));
    outcome.backups.iter().for_each(|(rel, target)| out.err_line(&backup_line(rel, target)));
    outcome.notices.iter().for_each(|line| out.err_line(line));
    out.err_line(&summary_line(from, running, outcome.changed.len(), pushed.as_deref().unwrap_or_default()));
    if let Err(why) = pushed {
        out.err_line(&format!("[맞춤] 맞춘 파일을 올리지 못했다. 파일은 그대로 있고 pm update 가 올린다: {why}"));
    }
    if let Some(line) = harness_line(&outcome.changed) {
        out.err_line(&line);
    }
}

/// 자동 맞추기 — 끝나면 None(본 명령을 돈다), 멈추면 그 종료 코드. `pinned` 는 기록을 보는 홈이다.
pub(crate) fn run(pinned: &Path, cwd: &Path, env: &Env, out: &Out, clock: &dyn Clock, runner: &dyn GitRunner, running: &EngineIdentity) -> Result<Option<Exit>, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let (captured_out, captured) = Out::capture();
    let git = CachingGit::new(runner);
    let ctx = Ctx { home: home_at(pinned, None, None)?, cwd, env, git: &git, out: &captured_out, clock };
    let result = sync_for_command(&ctx, running, &guard);
    captured_out.finish()?;
    if guard.interrupted() {
        replay_all(out, &captured);
        match result {
            Err(PmError::Reject(text)) => out.err_line(&text),
            Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| out.err_line(line)),
            Ok(_) => {}
        }
        return Ok(Some(Exit::Interrupted));
    }
    match result {
        Ok(None) => {
            replay_all(out, &captured);
            Ok(Some(Exit::Interrupted))
        }
        Ok(Some(CommandSync::AlreadySame)) => {
            replay_all(out, &captured);
            Ok(None)
        }
        Ok(Some(CommandSync::Synced { from, outcome, pushed })) => match outcome.exit {
            Exit::Success => {
                report_success(out, &captured, &from, running, &outcome, &pushed);
                Ok(None)
            }
            Exit::Interrupted => {
                replay_all(out, &captured);
                Ok(Some(Exit::Interrupted))
            }
            _ => {
                replay_all(out, &captured);
                out.err_line(&failed_line(running, SHIPPED_SYNC_STOPPED));
                Ok(Some(Exit::Rejected))
            }
        },
        Err(PmError::Reject(text)) => {
            replay_all(out, &captured);
            let reason = text.strip_prefix(REFUSAL_HEAD).unwrap_or(&text);
            out.err_line(&failed_line(running, reason));
            Ok(Some(Exit::Rejected))
        }
        Err(error @ PmError::Engine(_)) => {
            replay_all(out, &captured);
            Err(error)
        }
    }
}

/// 다리가 비워 둔 진입 스크립트 지우기(맞춤 갈래, 기록이 같거나 자동 맞추기가 끝난 뒤 본 명령 앞) — 지웠으면 표준 오류에 한 줄(표준 출력
/// 0바이트), 지울 것이 없으면 조용히 본 명령으로. 잠금을 기다리다 Ctrl+C 면 130. v2.1.0 에서 다리와 함께 지운다.
pub(crate) fn remove_entry_stubs(pinned: &Path, cwd: &Path, env: &Env, out: &Out, clock: &dyn Clock, runner: &dyn GitRunner) -> Result<Option<Exit>, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let git = CachingGit::new(runner);
    let ctx = Ctx { home: home_at(pinned, None, None)?, cwd, env, git: &git, out, clock };
    let Some((removed, pushed)) = remove_stub_files(&ctx, &guard)? else { return Ok(Some(Exit::Interrupted)) };
    if !removed.is_empty() {
        out.err_line(&format!("[맞춤] 다리가 비워 둔 진입 스크립트를 지웠다: {}", removed.join(", ")));
    }
    if let Err(why) = pushed {
        out.err_line(&format!("[맞춤] 그 지움을 올리지 못했다. pm update 가 올린다: {why}"));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(version: &str, commit: char) -> EngineIdentity {
        EngineIdentity { version: version.into(), commit: commit.to_string().repeat(40) }
    }

    /// 요약·하네스·실패 줄 바이트 — 판이 같고 커밋만 다르면 짧은 정체, 바뀐 파일 수에 기록 1, 하네스 경로는 셋까지와 나머지 수.
    #[test]
    fn sync_lines() {
        assert_eq!(
            summary_line(&identity("v2.0.0", 'a'), &identity("v2.1.0", 'b'), 11, ""),
            "[맞춤] 이 프로젝트 파일을 pm v2.0.0 → v2.1.0 으로 맞췄다 (바뀐 파일 12개)"
        );
        assert_eq!(
            summary_line(&identity("v1.10.0", 'a'), &identity("v1.10.0", 'b'), 0, " (원격이 없어 커밋까지)"),
            "[맞춤] 이 프로젝트 파일을 pm v1.10.0 (aaaaaaaaaaaa) → v1.10.0 (bbbbbbbbbbbb) 으로 맞췄다 (바뀐 파일 1개) (원격이 없어 커밋까지)"
        );
        let changed = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect::<Vec<_>>();
        assert_eq!(harness_line(&changed(&["CLAUDE.md", ".project_manager/wiki/pm_role.md", ".claudex/a"])), None);
        assert!(harness_line(&changed(&[".agents/hooks.json"])).unwrap().contains("(.agents/hooks.json). 하네스 세션을 다시 시작한다"));
        assert_eq!(harness_line(&changed(&[".agents/hooks.json.bak", ".agents/x"])), None);
        assert_eq!(
            harness_line(&changed(&[".claude/settings.json", "CLAUDE.md"])).unwrap(),
            "[맞춤] 하네스 설정이 바뀌었다 (.claude/settings.json). 하네스 세션을 다시 시작한다 (Codex 는 /hooks 에서 다시 신뢰)"
        );
        assert_eq!(
            harness_line(&changed(&[".codex/hooks.json", ".agents/skills/a/SKILL.md", ".opencode/x", ".claude/skills/d/SKILL.md", ".claude/skills/e/SKILL.md"])).unwrap(),
            "[맞춤] 하네스 설정이 바뀌었다 (.codex/hooks.json, .agents/skills/a/SKILL.md, .opencode/x 외 2개). 하네스 세션을 다시 시작한다 (Codex 는 /hooks 에서 다시 신뢰)"
        );
        assert_eq!(
            failed_line(&identity("v2.1.0", 'a'), "출하 파일 맞추기가 멈췄다"),
            "[중단] 프로젝트 파일을 pm v2.1.0 으로 맞추지 못했다: 출하 파일 맞추기가 멈췄다. 고친 뒤 다시 실행한다"
        );
    }
}

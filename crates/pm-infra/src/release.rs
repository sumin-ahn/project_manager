//! 릴리즈 라이브 시험 판정 (Python `app/release.py`).
//!
//! 남은 must-fix 표시(`release-must-fix`)과 거절, 라운드 기록 자리, 저장 증거와 지금 선언의 다시 확인을 맡는다. 표시는 잠금 안에서
//! `<표시>.tmp` 에 쓰고 바꿔 끼운다(실패하면 임시 파일을 남기지 않는다, D8). core 기록은 기록 자리의 `regression.json` 하나다(D9).

use crate::clock::now_utc;
use crate::ctx::Ctx;
use crate::fs::{is_absent, is_dir, write_atomic, write_json_atomic, FsError};
use crate::git::git_head_at;
use crate::paths::display;
use crate::regression::{
    applied_command, core_record_problem, fresh_head_at, platform_test_commands_at, read_core_record, slot_check_error, tree_verification,
    PlatformConfigError, TreeVerificationError,
};
use crate::regression_store::{regression_flag_for, resolve_live_test_flag, resolve_regression_flag, LiveTestMode};
use crate::review_rounds::REVIEW_ROUNDS_RECORD_NAME;
use crate::stores::{local_config, ConfError};
use crate::worktree_pool::slot_worktree_at;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::regression_rules::{platform_record_problem, Fields};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

/// 릴리즈 라이브 시험 명령의 설정 키(실행 홈 local.conf).
pub const LIVE_TEST_COMMAND_KEY: &str = "qa.live.cmd";
/// 명령을 정하지 않았을 때의 글.
pub const LIVE_TEST_COMMAND_UNSET: &str = "live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`). 실행·기록하지 않는다. 정하는 명령: `pm-config apply --set \"qa.live.cmd=<명령>\"`.";
/// 남은 must-fix 로 거절한 fail 기록의 사유.
pub const LIVE_TEST_MUST_FIX_REASON: &str = "unresolved-must-fix";
/// 보호 훅이 셸만으로 읽는 남은 must-fix 표시(한 줄 `clear` 또는 `blocked`).
pub const RELEASE_MUST_FIX_MARKER_NAME: &str = "release-must-fix";
pub const RELEASE_MUST_FIX_CLEAR: &str = "clear";
pub const RELEASE_MUST_FIX_BLOCKED: &str = "blocked";
/// 라운드 기록 잠금 파일 이름(라운드 기록 옆).
const ROUNDS_LOCK_NAME: &str = "review_rounds.lock";
/// 단일 core 기록 이름.
const CORE_RECORD_NAME: &str = "regression.json";

/// `_MUST_FIX_BLOCK_GUIDANCE` — 건수, 사유 줄, 해결 명령, 라운드 기록 경로.
pub fn must_fix_block_guidance(problems: &[String], record_path: &Path) -> String {
    format!(
        "live-test: fail — 미해소로 남은 must-fix {}건 (릴리즈 차단 · 우회 플래그 없음).\n{}\n  해결 방법 — 현재 티켓 fix의 기계 확인 증거로 리뷰 집계 티켓마다 처분을 선언하세요:\n    python3 .project_manager/tools/additional_reviewer.py --resolve-review <T-NNNN> --pm-verified\n  라운드 기록: {}",
        problems.len(),
        problems.join("\n"),
        display(record_path)
    )
}

/// `live_test_command(home)` — 실행 홈 local.conf 의 릴리즈 라이브 시험 명령(없거나 빈 값이면 None).
pub fn live_test_command(home: &Home) -> Result<Option<String>, ConfError> {
    let values = local_config(home)?;
    let value = values.iter().rev().find(|(key, _)| key == LIVE_TEST_COMMAND_KEY).map(|(_, value)| py_strip(value).to_string());
    Ok(value.filter(|value| !value.is_empty()))
}

fn sibling(flag: &Path, name: &str) -> PathBuf {
    flag.parent().map_or_else(|| PathBuf::from(name), |parent| parent.join(name))
}

/// `_release_rounds_records(flag)` — 라이브 시험 기록과 같은 `.local` 의 리뷰 라운드 기록.
pub fn release_rounds_records(flag: &Path) -> PathBuf {
    sibling(flag, REVIEW_ROUNDS_RECORD_NAME)
}

/// `_release_must_fix_marker(flag)`.
pub fn release_must_fix_marker(flag: &Path) -> PathBuf {
    sibling(flag, RELEASE_MUST_FIX_MARKER_NAME)
}

/// `_release_rounds_lock(record_path)` — 라운드 기록 옆 `review_rounds.lock`(실행 홈 기준이 아니라 기록 자리 기준).
pub fn release_rounds_lock(record_path: &Path) -> PathBuf {
    record_path.with_file_name(ROUNDS_LOCK_NAME)
}

/// `_write_release_must_fix_marker(flag, problems)` — 표시를 `clear\n`·`blocked\n` 한 줄로 바꿔 끼운다. 라운드 기록 잠금을 쥔 쪽이
/// 부른다. 폴더가 없으면 만든다.
pub fn write_release_must_fix_marker(flag: &Path, blocked: bool) -> Result<PathBuf, FsError> {
    let marker = release_must_fix_marker(flag);
    if let Some(parent) = marker.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let state = if blocked { RELEASE_MUST_FIX_BLOCKED } else { RELEASE_MUST_FIX_CLEAR };
    write_atomic(&marker, format!("{state}\n").as_bytes())?;
    Ok(marker)
}

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

/// 기록 폴더를 만든다(Python `flag.parent.mkdir(parents=True, exist_ok=True)`).
pub fn ensure_record_folder(flag: &Path) -> Result<(), FsError> {
    match flag.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        Some(parent) => std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent)),
        None => Ok(()),
    }
}

/// `_refuse_release_for_must_fix(flag, cwd, problems)` — fail 기록(`rc: null`, 사유 `unresolved-must-fix`)을 쓰고 안내를 낸다(rc 1).
pub fn refuse_release_for_must_fix(ctx: &Ctx, flag: &Path, cwd: &Path, problems: &[String]) -> Result<Exit, PmError> {
    ensure_record_folder(flag).map_err(EngineError::from)?;
    let record = JValue::Obj(vec![
        ("head".into(), text(&git_head_at(ctx.git, cwd).map_err(EngineError::from)?)),
        ("status".into(), text("fail")),
        ("rc".into(), JValue::Null),
        ("ts".into(), text(&now_utc(ctx.clock))),
        ("reason".into(), text(LIVE_TEST_MUST_FIX_REASON)),
    ]);
    write_json_atomic(flag, &record).map_err(EngineError::from)?;
    ctx.out.err_line(&must_fix_block_guidance(problems, &release_rounds_records(flag)));
    Ok(Exit::Rejected)
}

/// `_release_platform_commands(home, cwd)` — 그 트리에 선언 파일이 없으면(없음·중간이 폴더 아님) 빈 목록, 있으면 읽어 확인한다.
pub fn release_platform_commands(cwd: &Path) -> Result<Result<Vec<(String, String)>, PlatformConfigError>, EngineError> {
    let conf = cwd.join(".project_manager").join("local.conf");
    match std::fs::symlink_metadata(&conf) {
        Ok(_) => Ok(platform_test_commands_at(cwd)),
        Err(error) if is_absent(&error) => Ok(Ok(Vec::new())),
        Err(error) => Err(FsError::io(error, &conf).into()),
    }
}

/// `_release_core_context` 의 결과 — core 기록, 플랫폼 선언을 읽은 대상 저장소, 선언, 문제 글.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreContext {
    pub core: Option<Vec<(String, JValue)>>,
    pub target_repo: String,
    pub commands: Vec<(String, String)>,
    pub problem: Option<String>,
}

/// `_release_core_context(home, flag, cwd)` — 기록 자리의 core 기록과 그 대상 저장소(`conf_anchor`, core 가 없으면 cwd, 거기에도
/// 선언이 없으면 기록 자리의 홈 뿌리)의 플랫폼 선언. core 기록의 손상·옛 형식은 엔진 오류다(D2·D3).
pub fn release_core_context(ctx: &Ctx, flag: &Path, cwd: &str) -> Result<CoreContext, EngineError> {
    let local = flag.parent().unwrap_or(Path::new(""));
    let core_flag = local.join(CORE_RECORD_NAME);
    let core = read_core_record(&core_flag, false)?;
    let found = |core, target_repo: &str, commands, problem: Option<&str>| CoreContext {
        core,
        target_repo: target_repo.to_string(),
        commands,
        problem: problem.map(str::to_string),
    };
    let copied_flag = regression_flag_for(&ctx.home, None, Some(&ctx.home.local_dir), None);
    if core.is_none() && copied_flag != core_flag && read_core_record(&copied_flag, false)?.is_some() {
        return Ok(found(None, cwd, Vec::new(), Some("core 증거가 호출 사본에만 있어 engine-root 좌표와 불일치")));
    }
    let mut target_repo = cwd.to_string();
    if let Some(core) = &core {
        let anchor = core.iter().find(|(key, _)| key == "conf_anchor").map(|(_, value)| value);
        let valid = match anchor {
            Some(JValue::Str(anchor)) if Path::new(anchor).is_absolute() => is_dir(Path::new(anchor)).map_err(EngineError::from)?,
            _ => false,
        };
        if !valid {
            return Ok(found(Some(core.clone()), cwd, Vec::new(), Some("core conf_anchor invalid")));
        }
        target_repo = anchor.and_then(JValue::as_str).unwrap_or_default().to_string();
        slot_worktree_at(Path::new(&target_repo)).map_err(slot_check_error)?;
    }
    let mut commands = match release_platform_commands(Path::new(&target_repo))? {
        Ok(commands) => commands,
        Err(error) => return Ok(found(core, &target_repo, Vec::new(), Some(&format!("platform 설정 오류: {error}")))),
    };
    if core.is_none() && commands.is_empty() {
        target_repo = display(local.parent().and_then(Path::parent).unwrap_or(Path::new("")));
        commands = match release_platform_commands(Path::new(&target_repo))? {
            Ok(commands) => commands,
            Err(error) => return Ok(found(core, &target_repo, Vec::new(), Some(&format!("platform 설정 오류: {error}")))),
        };
    }
    Ok(found(core, &target_repo, commands, None))
}

/// `_release_core_problem(home, core, target_repo, head)` — core 기록이 그 트리의 지금 검증 명령으로 HEAD `head` 에서 잰 green 인가.
pub fn release_core_problem(ctx: &Ctx, core: &Fields, target_repo: &str, head: &str) -> Result<Option<String>, EngineError> {
    let judged = match tree_verification(ctx, Path::new(target_repo)) {
        Ok(judged) => judged,
        Err(TreeVerificationError::Target(error)) => return Ok(Some(format!("core 검증 값 해소 실패: {error}"))),
        Err(TreeVerificationError::Notation(error)) => return Ok(Some(format!("core 검증 값 해소 실패: {error}"))),
        Err(TreeVerificationError::Pm(PmError::Engine(error))) => return Err(error),
        Err(TreeVerificationError::Pm(PmError::Reject(text))) => return Err(EngineError::new("RuntimeError", text)),
    };
    let Some(command) = applied_command(judged.resolved.as_ref()) else { return Ok(Some("core command evidence missing".into())) };
    core_record_problem(ctx, core, target_repo, head, command)
}

fn field<'a>(data: &'a Fields, key: &str) -> Option<&'a JValue> {
    data.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

/// `_release_evidence_problem(home, data, flag, rev)` — 저장 스냅숏과 지금 좌표·core·선언·명령을 다시 확인한다(자식은 돌리지 않는다).
pub fn release_evidence_problem(ctx: &Ctx, data: &Fields, flag: &Path, rev: &str) -> Result<Option<String>, EngineError> {
    let (target_repo, cwd) = (field(data, "conf_anchor"), field(data, "cwd"));
    for path in [target_repo, cwd] {
        let Some(JValue::Str(path)) = path else { return Ok(Some("release coordinates invalid".into())) };
        let path = Path::new(path);
        if !path.is_absolute() || !is_dir(path).map_err(EngineError::from)? {
            return Ok(Some("release coordinates invalid".into()));
        }
        slot_worktree_at(path).map_err(slot_check_error)?;
        if fresh_head_at(ctx.git, path)? != rev {
            return Ok(Some("release head drift".into()));
        }
    }
    let target_repo = target_repo.and_then(JValue::as_str).unwrap_or_default();
    let cwd = cwd.and_then(JValue::as_str).unwrap_or_default();
    let (resolved, mode) = resolve_live_test_flag(&ctx.home, ctx.git, Path::new(cwd))?;
    let (core_resolved, core_mode) = resolve_regression_flag(&ctx.home, ctx.git, Path::new(target_repo))?;
    if mode == LiveTestMode::Broken || core_mode == LiveTestMode::Broken || resolved != flag || core_resolved.parent() != flag.parent() {
        return Ok(Some("release evidence coordinates mismatch".into()));
    }
    let context = release_core_context(ctx, flag, cwd)?;
    if let Some(problem) = context.problem {
        return Ok(Some(problem));
    }
    let Some(core) = context.core.filter(|_| context.target_repo == target_repo && !context.commands.is_empty()) else {
        return Ok(Some("release declaration/core missing".into()));
    };
    if let Some(problem) = release_core_problem(ctx, &core, target_repo, rev)? {
        return Ok(Some(problem));
    }
    for key in ["command", "conf_anchor", "session"] {
        if field(data, key) != field(&core, key) {
            return Ok(Some(format!("core snapshot {key} mismatch")));
        }
    }
    let normalized: Vec<(String, JValue)> =
        data.iter().filter(|(key, _)| key != "command" && key != "cwd").cloned().collect();
    Ok(platform_record_problem(&normalized, target_repo, rev, &context.commands))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 표시는 끝 줄바꿈이 있는 한 줄이고, 잠금 안 고정 임시 이름(`<표시>.tmp`)이라 쓰고 나면 남지 않는다.
    #[test]
    fn marker_is_one_line_with_newline() {
        let dir = TempDir::new();
        let flag = dir.path().join("nested/.local/live-test.json");
        let marker = write_release_must_fix_marker(&flag, true).unwrap();
        assert_eq!(marker, dir.path().join("nested/.local/release-must-fix"));
        assert_eq!(std::fs::read(&marker).unwrap(), b"blocked\n");
        write_release_must_fix_marker(&flag, false).unwrap();
        assert_eq!(std::fs::read(&marker).unwrap(), b"clear\n");
        let names: Vec<String> =
            std::fs::read_dir(marker.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["release-must-fix"]);
    }

    /// D8 — 표시 교체가 실패해도(자리에 폴더) 임시 파일이 남지 않는다.
    #[test]
    fn marker_write_leaves_no_temp_on_failure() {
        let dir = TempDir::new();
        let flag = dir.path().join(".local/live-test.json");
        std::fs::create_dir_all(dir.path().join(".local/release-must-fix/inner")).unwrap();
        assert!(write_release_must_fix_marker(&flag, true).is_err());
        assert!(!dir.path().join(".local/release-must-fix.tmp").exists());
    }

    /// 라운드 기록·잠금·표시는 기록 자리(flag) 옆이다(engine-root 모드에서 실행 홈 `.local` 과 다를 수 있다).
    #[test]
    fn record_locations_follow_the_flag() {
        let flag = Path::new("/engine/.project_manager/.local/live-test.json");
        let record = release_rounds_records(flag);
        assert_eq!(record, Path::new("/engine/.project_manager/.local/review_rounds.json"));
        assert_eq!(release_rounds_lock(&record), Path::new("/engine/.project_manager/.local/review_rounds.lock"));
        assert_eq!(release_must_fix_marker(flag), Path::new("/engine/.project_manager/.local/release-must-fix"));
    }

    #[test]
    fn guidance_lists_problems_and_record_path() {
        let text = must_fix_block_guidance(&["  · T-1: a".to_string(), "  · T-2: b".to_string()], Path::new("/x/review_rounds.json"));
        assert!(text.starts_with("live-test: fail — 미해소로 남은 must-fix 2건 (릴리즈 차단 · 우회 플래그 없음).\n  · T-1: a\n  · T-2: b\n"));
        assert!(text.ends_with("  라운드 기록: /x/review_rounds.json"));
    }
}

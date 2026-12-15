//! 추가 리뷰 원문과 전달 파일 (Python `infra/reviewer_raw.py`): raw 자리 예약, opencode 전달 파일 준비·정리, 스폰 전 중단 마감.
//!
//! raw 자리는 띄우기 전에 배타 생성(Unix 0600)으로 먼저 차지한다. opencode 전달은 R4-06 함수(`save_opencode_transport_prompt`·
//! `assert_opencode_transport_path`·`cleanup_attempt_transport`)를 그대로 쓰고 소유자 전용 접근을 실제로 건다. 정리하지 못한 전달 파일은
//! 경고(R4-06 함수가 쓴다)와 함께 잔재 사유로 돌려준다(D15, Python 은 경고 뒤 성공).

use crate::clock::{now_local_compact, Clock};
use crate::ctx::Ctx;
use crate::fs::FsError;
use crate::harness::delegate_temp::{
    assert_opencode_transport_path, cleanup_attempt_transport, save_opencode_transport_prompt, TransportError, TransportPrompt,
    OPENCODE_TRANSPORT_IGNORE,
};
use crate::harness::delegate_transport::utf8_path;
use crate::out::Out;
use crate::raw_output::{finish_raw_record, raw_storage_paths, write_reserved_raw, RawFinish};
use crate::reviewer_target::{review_raw_content, ReviewerTarget};
use pm_core::exit::EngineError;
use pm_core::reviewer_result::REVIEWER_PROMPT_FILE_PLACEHOLDER;
use std::path::{Path, PathBuf};

/// 스폰 전 중단으로 마감하는 기록 행의 rc(리뷰를 받지 못한 실패).
pub const PRE_SPAWN_ABORT_RC: i32 = 1;
/// raw 원문 폴더 이름(`.project_manager/.local/review`).
const REVIEW_SURFACE: &str = "review";
/// raw 파일 이름 접두.
const RAW_FILE_PREFIX: &str = "additional_reviewer_";
/// raw 파일 권한(Unix).
#[cfg(unix)]
const RAW_FILE_MODE: u32 = 0o600;

/// `_raw_storage(home, output_dir)` — (raw 폴더, 기록 파일). 기준은 해소한 소유 PM 홈이다.
pub fn review_raw_storage(pm_home: &Path, output_dir: Option<&Path>) -> Result<(PathBuf, PathBuf), EngineError> {
    raw_storage_paths(pm_home, REVIEW_SURFACE, output_dir)
}

/// `_reserve_output(home, reviewer, output_dir)` — `additional_reviewer_<이름>_<현지 YYYYmmdd_HHMMSS>_<pid>_<uuid4 hex>.txt` 를 배타 생성으로
/// 먼저 차지한다(폴더는 만든다).
pub fn reserve_review_raw(pm_home: &Path, reviewer: &str, output_dir: Option<&Path>, clock: &dyn Clock) -> Result<PathBuf, EngineError> {
    let (base_dir, _record_path) = review_raw_storage(pm_home, output_dir)?;
    std::fs::create_dir_all(&base_dir).map_err(|error| FsError::io(error, &base_dir))?;
    let stamp = now_local_compact(clock)?;
    let dest = base_dir.join(format!("{RAW_FILE_PREFIX}{reviewer}_{stamp}_{}_{}.txt", std::process::id(), crate::random::uuid4_hex()?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, RAW_FILE_MODE);
    options.open(&dest).map_err(|error| FsError::io(error, &dest))?;
    Ok(dest)
}

/// raw 를 감사 머리와 함께 쓴다(줄 끝 번역 없음).
pub(crate) fn write_review_raw(
    raw_path: &Path,
    content: &str,
    local_conf_path: Option<&Path>,
    resolved_profile: Option<&str>,
    target: &ReviewerTarget,
) -> Result<(), EngineError> {
    Ok(write_reserved_raw(raw_path, &review_raw_content(content, local_conf_path, resolved_profile, target))?)
}

/// 하네스에 넘길 argv·표준 입력과 opencode 전달 파일(정리할 몫).
#[derive(Debug)]
pub struct ReviewTransport {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
    prompt: Option<TransportPrompt>,
}

fn transport_error(error: TransportError) -> EngineError {
    match error {
        TransportError::Exists(error, path) => FsError::io(error, &path).into(),
        TransportError::Delegate(error) => error.into(),
        TransportError::Write(error) => error.into(),
        TransportError::Engine(error) => error,
    }
}

/// opencode 전달 파일의 확인과 소유자 전용 접근(만든 뒤 argv 조립 직전).
fn bind_opencode_prompt(ctx: &Ctx, target: &ReviewerTarget, prompt: &TransportPrompt) -> Result<Vec<String>, EngineError> {
    assert_opencode_transport_path(&prompt.sandbox, &prompt.path)?;
    let attempt_dir = prompt.path.parent().unwrap_or(&prompt.sandbox).to_path_buf();
    for artifact in [attempt_dir.clone(), prompt.path.clone(), attempt_dir.join(OPENCODE_TRANSPORT_IGNORE)] {
        if crate::board_git::path_exists(&artifact)? {
            crate::fs::restrict_to_owner(&artifact, ctx.env)??;
        }
    }
    Ok(target.argv(utf8_path(&prompt.path)?)?)
}

/// `_structured_transport` 의 준비 몫 — codex·claude 는 표준 입력, opencode 는 작업 폴더 안 전달 파일(`--file`)과 빈 표준 입력. 준비가
/// 실패하면 만든 것을 정리한 뒤 실패를 돌려준다.
pub fn prepare_transport(ctx: &Ctx, target: &ReviewerTarget, prompt: &str, cwd: &Path) -> Result<ReviewTransport, EngineError> {
    if target.harness != "opencode" {
        return Ok(ReviewTransport { argv: target.argv(REVIEWER_PROMPT_FILE_PLACEHOLDER)?, stdin: Some(prompt.to_string()), prompt: None });
    }
    let saved = save_opencode_transport_prompt(ctx, cwd, prompt).map_err(transport_error)?;
    match bind_opencode_prompt(ctx, target, &saved) {
        Ok(argv) => Ok(ReviewTransport { argv, stdin: Some(String::new()), prompt: Some(saved) }),
        Err(error) => {
            cleanup_attempt_transport(Some(saved), None, ctx.out);
            Err(error)
        }
    }
}

/// 전달 파일을 정리한다(어떻게 끝났든 부른다). 정리하지 못한 파일이 남으면 그 사유를 돌려준다(경고는 정리 함수가 이미 썼다, D15).
pub fn finish_transport(transport: ReviewTransport, out: &Out) -> Option<String> {
    let prompt = transport.prompt?;
    let attempt_dir = prompt.path.parent().unwrap_or(&prompt.sandbox).to_path_buf();
    let watched = [prompt.path.clone(), attempt_dir.join(OPENCODE_TRANSPORT_IGNORE)];
    cleanup_attempt_transport(Some(prompt), None, out);
    let left: Vec<String> = watched
        .iter()
        .filter_map(|path| match std::fs::symlink_metadata(path) {
            Ok(_) => Some(crate::paths::display(path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(format!("{} ({})", crate::paths::display(path), FsError::io(error, path))),
        })
        .collect();
    (!left.is_empty()).then(|| format!("opencode 전달 파일 정리 실패 — 잔존 경로: {}", left.join(", ")))
}

/// 스폰 전 중단 마감에 쓰는 값.
pub(crate) struct PreSpawnAbort<'a> {
    pub record_path: &'a Path,
    pub record_id: Option<&'a str>,
    pub raw_path: &'a Path,
    pub elapsed: f64,
    pub local_conf_path: Option<&'a Path>,
    pub resolved_profile: Option<&'a str>,
    pub target: &'a ReviewerTarget,
}

/// `_abort_pre_spawn_raw` — 띄우기 전에 끊긴 실행의 raw 자리와 미마감 행을 닫는다. 행이 없으면 먼저 차지한 raw 파일만 지운다(지우지
/// 못하면 경고만). 행이 있으면 raw 에 중단 사유를 쓰고 rc 1 로 마감한다. 그 쓰기·마감 실패는 돌려준다.
pub(crate) fn abort_pre_spawn(ctx: &Ctx, abort: &PreSpawnAbort, reason: &str) -> Result<(), EngineError> {
    let Some(record_id) = abort.record_id else {
        if let Err(error) = std::fs::remove_file(abort.raw_path) {
            let error = FsError::io(error, abort.raw_path);
            ctx.out.err_line(&format!(
                "경고: 스폰 전 중단에서 먼저 차지한 raw 자리 정리 실패 ({}: {error}) — 빈 파일이 남았습니다: {}",
                error.type_name(),
                crate::paths::display(abort.raw_path)
            ));
        }
        return Ok(());
    };
    write_review_raw(
        abort.raw_path,
        &format!("[스폰 전 중단 — 자식 프로세스 시작 없음(호출 0·과금 0): {reason}]"),
        abort.local_conf_path,
        abort.resolved_profile,
        abort.target,
    )?;
    let finish = RawFinish { rc: PRE_SPAWN_ABORT_RC, elapsed_sec: abort.elapsed, silence_sec: None, finish_note: None, extra: &[] };
    Ok(finish_raw_record(abort.record_path, record_id, &finish, ctx.clock)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::ScriptedGit;
    use crate::harness::delegate_fixture::Fixture;
    use crate::raw_output::{raw_records, start_raw_record, RawStart};
    use crate::reviewer_target::resolve_reviewer_target;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::reviewer_result::{ADDITIONAL_REVIEWER_HARNESS_KEY, ADDITIONAL_REVIEWER_MODEL_KEY};
    use pm_pycompat::pyjson::JValue;

    fn target(harness: &str) -> ReviewerTarget {
        resolve_reviewer_target(&[(ADDITIONAL_REVIEWER_HARNESS_KEY.to_string(), harness.to_string()), (ADDITIONAL_REVIEWER_MODEL_KEY.to_string(), "m".to_string())]).unwrap()
    }

    /// raw 자리 — 이름 꼴(현지 시각·pid·uuid), 배타 생성, 0600, 기본 자리는 PM 홈 `.local/review`.
    #[test]
    fn reserved_raw_name_mode_and_place() {
        let fixture = Fixture::new();
        let raw = reserve_review_raw(fixture.root(), "codex", None, &FIXED_CLOCK).unwrap();
        assert_eq!(raw.parent().unwrap(), fixture.root().join(".project_manager/.local/review"));
        let name = raw.file_name().unwrap().to_string_lossy().into_owned();
        let pattern = regex::Regex::new(&format!(r"^additional_reviewer_codex_\d{{8}}_\d{{6}}_{}_[0-9a-f]{{32}}\.txt$", std::process::id())).unwrap();
        assert!(pattern.is_match(&name), "{name}");
        assert_eq!(std::fs::metadata(&raw).unwrap().len(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&raw).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let second = reserve_review_raw(fixture.root(), "codex", None, &FIXED_CLOCK).unwrap();
        assert_ne!(raw, second);
        let output = fixture.dir.path().join("out");
        assert_eq!(review_raw_storage(fixture.root(), Some(&output)).unwrap(), (output.clone(), output.join("raw_outputs.json")));
    }

    /// Python `test_marker_less_anchor_refuses_before_any_spawn_and_refunds`(바꿔 옮김) — `.project_manager` 없는 홈은 raw 자리를 정하지
    /// 못해 엔진 오류(띄우기 전)이고 아무것도 만들지 않는다.
    #[test]
    fn marker_less_home_cannot_reserve_raw() {
        let fixture = Fixture::new();
        let bare = fixture.dir.path().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        let error = reserve_review_raw(&bare, "codex", None, &FIXED_CLOCK).unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert!(error.detail.starts_with("raw 저장 위치를 해소하지 못했습니다"), "{}", error.detail);
        assert_eq!(std::fs::read_dir(&bare).unwrap().count(), 0);
    }

    /// Python `test_stdin_harnesses_prepare_no_prompt_file`(2) — codex·claude 는 표준 입력이고 전달 파일이 없다.
    #[test]
    fn stdin_harnesses_prepare_no_prompt_file() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        for harness in ["codex", "claude"] {
            let transport = prepare_transport(&fixture.ctx(&git), &target(harness), "프롬프트", fixture.root()).unwrap();
            assert!(!transport.argv.iter().any(|token| token == "--file"));
            assert_eq!(transport.stdin.as_deref(), Some("프롬프트"));
            assert_eq!(finish_transport(transport, &fixture.out), None);
        }
    }

    /// Python `test_opencode_transport_restriction_goes_through_the_platform_function`(바꿔 옮김: 실제 권한) — 전달 폴더·파일·`.gitignore`
    /// 는 소유자 전용이고 `--file` 은 그 파일이다. 정리 뒤 아무것도 남지 않는다.
    #[test]
    fn opencode_transport_is_private_and_removed() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let cwd = fixture.dir.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let transport = prepare_transport(&fixture.ctx(&git), &target("opencode"), "본문", &cwd).unwrap();
        let file = PathBuf::from(&transport.argv[transport.argv.iter().position(|token| token == "--file").unwrap() + 1]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "본문");
        assert_eq!(transport.stdin.as_deref(), Some(""));
        assert!(file.starts_with(cwd.join(".project_manager/.local/delegate")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(file.parent().unwrap()), 0o700);
            assert_eq!(mode(&file.parent().unwrap().join(".gitignore")), 0o600);
        }
        assert_eq!(finish_transport(transport, &fixture.out), None);
        assert!(!cwd.join(".project_manager").exists());
    }

    /// Python `test_opencode_post_create_containment_failure_cleans_transport`(바꿔 옮김: 실제 링크) — 작업 폴더 밖으로 풀리는 전달 자리는
    /// 거절하고 만든 것을 남기지 않는다.
    #[cfg(unix)]
    #[test]
    fn opencode_containment_failure_cleans_transport() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let cwd = fixture.dir.path().join("repo");
        let outside = fixture.dir.path().join("outside");
        std::fs::create_dir_all(cwd.join(".project_manager")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, cwd.join(".project_manager/.local")).unwrap();
        let error = prepare_transport(&fixture.ctx(&git), &target("opencode"), "본문", &cwd).unwrap_err();
        assert_eq!(error.kind, "DelegateError");
        assert!(error.detail.starts_with("opencode 전달 프롬프트가 작업 폴더 sandbox 밖입니다"), "{}", error.detail);
        assert_eq!(walk(&outside), Vec::<String>::new(), "밖 폴더에 아무것도 만들지 않는다");
    }

    #[cfg(unix)]
    fn walk(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            found.push(crate::paths::display(&path));
            if path.is_dir() {
                found.extend(walk(&path));
            }
        }
        found
    }

    /// D15: 지우지 못한 전달 파일은 경고와 함께 잔재 사유로 돌아온다(성공으로 두지 않는다).
    #[cfg(unix)]
    #[test]
    fn transport_residue_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let cwd = fixture.dir.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let transport = prepare_transport(&fixture.ctx(&git), &target("opencode"), "본문", &cwd).unwrap();
        let file = PathBuf::from(&transport.argv[transport.argv.iter().position(|token| token == "--file").unwrap() + 1]);
        let attempt = file.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&attempt, std::fs::Permissions::from_mode(0o500)).unwrap();
        let probe = attempt.join("probe");
        if std::fs::write(&probe, "").is_ok() {
            // 권한이 지우기를 막지 못하는 환경(root) — 이 시험이 볼 것이 없다.
            std::fs::set_permissions(&attempt, std::fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let residue = finish_transport(transport, &fixture.out);
        std::fs::set_permissions(&attempt, std::fs::Permissions::from_mode(0o700)).unwrap();
        let residue = residue.expect("잔재 사유");
        assert!(residue.starts_with("opencode 전달 파일 정리 실패 — 잔존 경로: ") && residue.contains("prompt.md"), "{residue}");
        assert!(fixture.stderr().contains("경고: opencode 합성 프롬프트 삭제 실패"), "{}", fixture.stderr());
    }

    /// 스폰 전 중단 마감 — 행이 있으면 중단 글과 rc 1, 없으면 raw 자리만 지운다.
    #[test]
    fn pre_spawn_abort_closes_or_removes() {
        let fixture = Fixture::new();
        let git = ScriptedGit::new();
        let ctx = fixture.ctx(&git);
        let resolved = target("codex");
        let raw = reserve_review_raw(fixture.root(), "codex", None, &FIXED_CLOCK).unwrap();
        let (_, record_path) = review_raw_storage(fixture.root(), None).unwrap();
        let start = RawStart { surface: "additional-reviewer", harness: "codex", model: "m", role: "code-reviewer", raw_path: &raw, attempt: "primary", extra: &[] };
        let id = start_raw_record(&record_path, &start, &FIXED_CLOCK).unwrap();
        let abort = PreSpawnAbort { record_path: &record_path, record_id: Some(&id), raw_path: &raw, elapsed: 0.5, local_conf_path: None, resolved_profile: None, target: &resolved };
        abort_pre_spawn(&ctx, &abort, "KeyboardInterrupt: ").unwrap();
        let text = std::fs::read_to_string(&raw).unwrap();
        assert!(text.ends_with("\n\n[스폰 전 중단 — 자식 프로세스 시작 없음(호출 0·과금 0): KeyboardInterrupt: ]"), "{text}");
        let rows = raw_records(&record_path, false, true).unwrap();
        assert_eq!(rows[0].get("rc").and_then(JValue::as_int), Some(1));
        let orphan = reserve_review_raw(fixture.root(), "codex", None, &FIXED_CLOCK).unwrap();
        let abort = PreSpawnAbort { record_id: None, raw_path: &orphan, ..abort };
        abort_pre_spawn(&ctx, &abort, "x").unwrap();
        assert!(!orphan.exists());
        abort_pre_spawn(&ctx, &abort, "x").unwrap();
        let not_found_head = if cfg!(windows) { "[WinError 2]" } else { "[Errno 2]" };
        assert!(fixture.stderr().contains(&format!("경고: 스폰 전 중단에서 먼저 차지한 raw 자리 정리 실패 (FileNotFoundError: {not_found_head}")), "{}", fixture.stderr());
    }
}

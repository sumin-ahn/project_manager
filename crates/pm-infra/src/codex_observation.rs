//! Codex 위임 관측 로그 읽기 (Python `infra/codex_observation.scan_codex_observation_misses` 의 파일 몫). 짝 맞추기는
//! `pm_core::codex_observation` 이다.
//!
//! 돌린 파일(`codex-observations.*.jsonl`, 수정 시각과 이름 순서) 다음 본 파일을 읽는다. 잠금 파일이 있을 때만 잠그고 읽는다
//! (읽기 명령이 잠금 파일을 만들지 않는다). UTF-8 이 아닌 파일은 건너뛰고, 없음 밖의 OS 실패는 엔진 오류다. Python 이 읽는 줄을
//! Rust 가 읽지 못하면(겹침 상한 초과, 짝 없는 대리 코드) 파일과 줄 번호를 담은 엔진 오류다(다른 동작 14).
//!
//! 쓰기(R7-03, Python `_append_codex_observation`·`_prune_codex_observation_logs`): 잠금 안에서 본 파일이 한도를 넘게 되면 먼저
//! `codex-observations.<ns>.<pid>.jsonl` 로 돌리고, 줄 하나를 한 번에 덧붙인 뒤 자기 꼴의 돌린 파일과 본 파일이 4개·합 1 MiB 를 넘지
//! 않게 오래된 돌린 파일을 지운다. 세고 지우는 것은 이 폴더 바로 아래의 자기 이름 꼴(`codex-observations.<숫자>.<숫자>.jsonl`) 항목뿐이고
//! 링크를 따라가지 않는다(링크면 그 링크만 지운다). 본 파일은 지우지 않는다. 실패는 관측 폴더 읽기(목록, 이름이 UTF-8 아님, 수정 시각·
//! 크기)와 쓰기(폴더, 잠금, 돌리기, 덧붙이기, 지우기)의 실패이고 판정을 바꾸지 않는다(부르는 쪽이 경고로 보인다).

use crate::clock::{now_utc, Clock};
use crate::fnmatch::glob_names;
use crate::fs::{append_atomic_mode, atomic_replace, exclusive_file_lock, is_absent, is_dir, is_file, read_text, FsError};
use crate::paths::display;
use pm_core::codex_observation::{observation_line, observation_misses, ObservedEvent, UnreadableLine, SEGMENT_MAX_BYTES, SEGMENT_MAX_FILES};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::hook_envelope::ObservationFailure;
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{JValue, JsonErrorKind};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 본 관측 파일 이름.
pub const OBSERVATION_FILE_NAME: &str = "codex-observations.jsonl";
/// 관측 폴더 이름(`home.local_dir` 아래).
pub const OBSERVATION_DIR_NAME: &str = "delegate-channel";
/// 돌린 파일 이름의 앞과 끝(`codex-observations.<ns>.<pid>.jsonl`).
const ROTATED_STEM: &str = "codex-observations";
const ROTATED_SUFFIX: &str = ".jsonl";
/// 돌린 관측 파일 이름 패턴(`{stem}.*{suffix}`).
const ROTATED_PATTERN: &str = "codex-observations.*.jsonl";
const LOCK_SUFFIX: &str = ".lock";
/// 관측 잠금 파일과 본 파일의 모드(Python `mode=0o600`).
pub(crate) const LOCK_MODE: u32 = 0o600;

/// 수정 시각(나노초). 없으면 0.
fn mtime_ns(path: &Path) -> Result<i128, EngineError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_absent(&error) => return Ok(0),
        Err(error) => return Err(FsError::io(error, path).into()),
    };
    let modified = metadata.modified().map_err(|error| EngineError::from(FsError::io(error, path)))?;
    Ok(match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    })
}

/// 읽을 파일 차례 — 돌린 파일을 (수정 시각, 이름) 순서로, 본 파일이 파일이면 끝에.
pub(crate) fn audit_paths(target: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let parent = target.parent().expect("관측 파일은 폴더 아래에 있다");
    let mut rotated = Vec::new();
    for name in glob_names(parent, ROTATED_PATTERN)? {
        let path = parent.join(&name);
        if path != target {
            rotated.push((mtime_ns(&path)?, name, path));
        }
    }
    rotated.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut paths: Vec<PathBuf> = rotated.into_iter().map(|(_, _, path)| path).collect();
    if is_file(target)? {
        paths.push(target.to_path_buf());
    }
    Ok(paths)
}

/// 읽은 파일마다 (경로, 줄 목록). 폴더·없음·UTF-8 아님은 건너뛴다.
fn read_lines(paths: &[PathBuf]) -> Result<Vec<(PathBuf, Vec<String>)>, EngineError> {
    let mut files = Vec::new();
    for path in paths {
        if is_dir(path)? {
            continue;
        }
        match read_text(path) {
            Ok(text) => files.push((path.clone(), py_splitlines(&text, false).into_iter().map(str::to_string).collect())),
            Err(FsError::Decode(_)) => {}
            Err(FsError::Io { error, .. }) if is_absent(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(files)
}

/// 읽은 파일들의 짝 없는 줄. Rust 판만 읽지 못하는 줄은 엔진 오류(겹침 초과는 `RecursionError`, 위임 라운드 기록 읽기와 같은 꼴).
fn misses_in(files: Vec<(PathBuf, Vec<String>)>) -> Result<Vec<JValue>, EngineError> {
    let (paths, lines): (Vec<PathBuf>, Vec<Vec<String>>) = files.into_iter().unzip();
    observation_misses(&lines).map_err(|UnreadableLine { file, line, error }| {
        EngineError::new(
            if error.kind == JsonErrorKind::TooDeep { "RecursionError" } else { "Codex 관측 기록" },
            format!("Codex 관측 기록을 읽지 못했다: {}: line={line}: {}", display(&paths[file]), error.message),
        )
    })
}

/// 관측 폴더(`<home.local_dir>/delegate-channel`). 쓰는 쪽과 읽는 쪽(lint)이 이 함수 하나를 쓴다.
pub fn observation_dir(home: &Home) -> PathBuf {
    home.local_dir.join(OBSERVATION_DIR_NAME)
}

fn lock_path(target: &Path) -> PathBuf {
    target.with_file_name(format!("{OBSERVATION_FILE_NAME}{LOCK_SUFFIX}"))
}

/// 관측 잠금(0600) 안에서 `body` 를 돌린다 — 다리가 관측 파일의 줄을 지울 때 쓴다.
pub(crate) fn with_observation_lock<T>(target: &Path, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
    exclusive_file_lock(&lock_path(target), LOCK_MODE, body)
}

/// 관측 잠금 안에서 관측 파일 하나를 원자 교체로 쓴다(새 파일 권한 0600, 임시 자리 `<파일>.tmp`).
pub(crate) fn replace_observation_file(path: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let mut temp = path.as_os_str().to_os_string();
    temp.push(".tmp");
    crate::fs::replace_via_temp(path, Path::new(&temp), bytes, LOCK_MODE)
}

fn failure_of(error: EngineError) -> ObservationFailure {
    ObservationFailure { kind: error.kind, detail: error.detail }
}

/// 관측 줄 하나를 덧붙인다(`_append_codex_observation`). 차례: 관측 폴더 만들기 → 잠금(0600) → 본 파일 크기(없으면 0) → 크기가 0 이
/// 아니고 크기 + 줄 바이트가 한도보다 크면 본 파일을 돌린다 → 덧붙이기(새 파일 0600) → 줄이기 → 잠금 풀기. 돌아오는 실패는 관측
/// 폴더 읽기와 쓰기의 실패(예외 이름과 글: OS 오류 종류, 패턴에 맞는 이름이 UTF-8 이 아니면 `UnicodeDecodeError`)다. 줄이기 목록 읽기의
/// 실패는 줄을 덧붙인 뒤라 줄은 남는다.
pub fn append_codex_observation(home: &Home, payload: &JValue, event: &ObservedEvent, clock: &dyn Clock) -> Result<(), ObservationFailure> {
    let dir = observation_dir(home);
    std::fs::create_dir_all(&dir).map_err(|error| failure_of(FsError::io(error, &dir).into()))?;
    let target = dir.join(OBSERVATION_FILE_NAME);
    let line = observation_line(&now_utc(clock), event, payload);
    let written = exclusive_file_lock(&lock_path(&target), LOCK_MODE, || -> Result<(), PmError> {
        let current = match std::fs::metadata(&target) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(EngineError::from(FsError::io(error, &target)).into()),
        };
        if current != 0 && current + line.len() as u64 > SEGMENT_MAX_BYTES {
            let rotated = dir.join(format!("{ROTATED_STEM}.{}.{}{ROTATED_SUFFIX}", system_time_ns(), std::process::id()));
            atomic_replace(&target, &rotated).map_err(EngineError::from)?;
        }
        append_atomic_mode(&target, &line, LOCK_MODE).map_err(EngineError::from)?;
        Ok(prune_observation_logs(&target)?)
    });
    match written {
        Ok(()) => Ok(()),
        Err(PmError::Engine(error)) => Err(failure_of(error)),
        // 몸통과 잠금은 엔진 오류만 만든다. 거절 글이 오면 그 글을 그대로 보인다(설계 9장).
        Err(PmError::Reject(message)) => Err(ObservationFailure { kind: "OSError".into(), detail: message }),
    }
}

/// Python `time.time_ns()` — 시스템 시계의 1970 년 뒤 나노초(앞이면 음수).
fn system_time_ns() -> i128 {
    match std::time::SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    }
}

/// 이 쓰기가 만든 꼴의 돌린 파일 이름인가(`codex-observations.<숫자>.<숫자>.jsonl`).
fn is_rotated_name(name: &str) -> bool {
    let Some(middle) = name.strip_prefix(ROTATED_STEM).and_then(|rest| rest.strip_prefix('.')).and_then(|rest| rest.strip_suffix(ROTATED_SUFFIX)) else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    matches!(middle.split_once('.'), Some((ns, pid)) if digits(ns.strip_prefix('-').unwrap_or(ns)) && digits(pid))
}

/// 남기는 파일 크기 합(링크는 그 대상의 크기, Python `stat`). 크기를 읽을 파일이 없어졌으면 0 이다.
fn total_size(paths: &[PathBuf]) -> Result<u64, EngineError> {
    let mut total = 0u64;
    for path in paths {
        match std::fs::metadata(path) {
            Ok(metadata) => total += metadata.len(),
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(FsError::io(error, path).into()),
        }
    }
    Ok(total)
}

/// `_prune_codex_observation_logs` — 자기 꼴의 돌린 파일과 본 파일의 수가 4 이하이고 크기 합이 1 MiB 이하가 될 때까지 가장 오래된
/// 자기 꼴의 돌린 파일을 지운다. 본 파일과 자기 꼴이 아닌 이름은 세지도 지우지도 않는다(다른 동작 D6). 지울 것이 없으면 끝, 지울
/// 파일이 이미 없어졌으면 다시 센다. 목록 읽기(`audit_paths`)는 읽는 쪽과 같아 패턴에 맞는 이름을 모두 읽으므로 그 실패도 돌아온다.
fn prune_observation_logs(target: &Path) -> Result<(), EngineError> {
    let segment_total = SEGMENT_MAX_BYTES * SEGMENT_MAX_FILES as u64;
    loop {
        // 세는 것과 지우는 것이 같다: 자기 꼴의 돌린 파일과 본 파일만 센다(지우지 않는 이름이 한도를 차지하지 않는다).
        let paths: Vec<PathBuf> = audit_paths(target)?
            .into_iter()
            .filter(|path| path.as_path() == target || path.file_name().and_then(|name| name.to_str()).is_some_and(is_rotated_name))
            .collect();
        if paths.len() <= SEGMENT_MAX_FILES && total_size(&paths)? <= segment_total {
            return Ok(());
        }
        let oldest = paths.iter().find(|path| path.as_path() != target);
        let Some(oldest) = oldest else { return Ok(()) };
        match std::fs::remove_file(oldest) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(FsError::io(error, oldest).into()),
        }
    }
}

/// `scan_codex_observation_misses(home, state_dir=…)` — `state_dir` 의 관측 로그에서 짝 없는 `SubagentStart` 줄.
pub fn scan_codex_observation_misses(state_dir: &Path) -> Result<Vec<JValue>, PmError> {
    let target = state_dir.join(OBSERVATION_FILE_NAME);
    let lock = state_dir.join(format!("{OBSERVATION_FILE_NAME}{LOCK_SUFFIX}"));
    let scan = || -> Result<Vec<JValue>, PmError> { Ok(misses_in(read_lines(&audit_paths(&target)?)?)?) };
    if !is_file(&lock).map_err(EngineError::from)? {
        return scan();
    }
    exclusive_file_lock(&lock, LOCK_MODE, scan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{FixedUtcClock, UtcInstant};
    use crate::tempdir::TempDir;
    use pm_pycompat::pyjson::loads;

    /// 2026-12-11T05:06:07+00:00.
    const FIXED: UtcInstant = UtcInstant { secs: 1_796_965_567, micros: 0 };
    const SPAWN: &str = r#"{"session_id":"s1","turn_id":"t1","tool_input":{"agent_type":"developer"}}"#;
    const START: &str = r#"{"session_id":"s1","turn_id":"t2","agent_id":"a1"}"#;

    fn home_of(root: &Path) -> Home {
        let pm = root.join(".project_manager");
        Home { root: root.to_path_buf(), board_root: pm.join("board"), local_dir: pm.join(".local"), local_conf: pm.join("local.conf") }
    }

    fn write(home: &Home, payload: &str, event: &ObservedEvent) -> Result<(), ObservationFailure> {
        append_codex_observation(home, &loads(payload).unwrap(), event, &FixedUtcClock(FIXED))
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn rotated(dir: &Path, stamp: u32, bytes: usize) -> PathBuf {
        let path = dir.join(format!("codex-observations.{stamp}.1.jsonl"));
        std::fs::write(&path, "x".repeat(bytes)).unwrap();
        let at = UNIX_EPOCH + std::time::Duration::from_secs(u64::from(stamp));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        path
    }

    fn line_bytes(payload: &str, event: &ObservedEvent) -> usize {
        observation_line(&now_utc(&FixedUtcClock(FIXED)), event, &loads(payload).unwrap()).len()
    }

    /// 관측 폴더를 만들고 잠금 파일과 본 파일(Unix 0600)에 줄 하나를 쓴다. 시각은 시계의 UTC 초.
    #[test]
    fn writes_one_line_under_the_lock() {
        let root = TempDir::new();
        let home = home_of(root.path());
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        let dir = observation_dir(&home);
        assert_eq!(dir, root.path().join(".project_manager").join(".local").join("delegate-channel"));
        assert_eq!(names(&dir), ["codex-observations.jsonl", "codex-observations.jsonl.lock"]);
        let text = std::fs::read_to_string(dir.join(OBSERVATION_FILE_NAME)).unwrap();
        assert!(text.starts_with(r#"{"recorded_at":"2026-12-11T05:06:07+00:00","hook_event_name":"SubagentStart","status":"observed""#), "{text}");
        assert!(text.ends_with("\"session_id\":\"s1\",\"turn_id\":\"t2\",\"agent_id\":\"a1\",\"role\":\"\"}\n"), "{text}");
        assert_eq!(text.matches('\n').count(), 1);
        #[cfg(unix)]
        for name in [OBSERVATION_FILE_NAME, "codex-observations.jsonl.lock"] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777, 0o600, "{name}");
        }
    }

    /// 돌리기 경계: 덧붙인 뒤 정확히 262,144바이트면 돌리지 않고, 1바이트 넘으면 본 파일을 `<ns>.<pid>` 이름으로 돌린 뒤 새로 쓴다.
    #[test]
    fn rotates_only_past_the_segment_bound() {
        let event = ObservedEvent::SubagentStart;
        let line = line_bytes(START, &event);
        for (extra, rotates) in [(0usize, false), (1, true)] {
            let root = TempDir::new();
            let home = home_of(root.path());
            let dir = observation_dir(&home);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(OBSERVATION_FILE_NAME), "x".repeat(SEGMENT_MAX_BYTES as usize - line + extra)).unwrap();
            write(&home, START, &event).unwrap();
            let listed = names(&dir);
            let main = std::fs::metadata(dir.join(OBSERVATION_FILE_NAME)).unwrap().len() as usize;
            if rotates {
                assert_eq!(listed.len(), 3, "{listed:?}");
                let moved = listed.iter().find(|name| is_rotated_name(name)).unwrap();
                assert!(moved.ends_with(&format!(".{}.jsonl", std::process::id())), "{moved}");
                assert_eq!(main, line);
            } else {
                assert_eq!(listed.len(), 2, "{listed:?}");
                assert_eq!(main, SEGMENT_MAX_BYTES as usize);
            }
        }
    }

    /// 줄이기(파일 수): 돌린 5개 + 본 파일이면 가장 오래된 돌린 파일부터 지워 4개를 남기고 본 파일은 남는다.
    #[test]
    fn prunes_oldest_rotated_by_count() {
        let root = TempDir::new();
        let home = home_of(root.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        for stamp in [5, 1, 4, 2, 3] {
            rotated(&dir, stamp, 996);
        }
        std::fs::write(dir.join(OBSERVATION_FILE_NAME), "x".repeat(996)).unwrap();
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        assert_eq!(
            names(&dir),
            ["codex-observations.3.1.jsonl", "codex-observations.4.1.jsonl", "codex-observations.5.1.jsonl", "codex-observations.jsonl", "codex-observations.jsonl.lock"]
        );
    }

    /// 줄이기(크기 합): 파일 수가 3 이어도 합이 1,048,576 을 넘으면 오래된 돌린 파일을 지운다.
    #[test]
    fn prunes_oldest_rotated_by_total_size() {
        let root = TempDir::new();
        let home = home_of(root.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        rotated(&dir, 1, 599_924);
        rotated(&dir, 2, 599_924);
        std::fs::write(dir.join(OBSERVATION_FILE_NAME), "x".repeat(996)).unwrap();
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        assert_eq!(names(&dir), ["codex-observations.2.1.jsonl", "codex-observations.jsonl", "codex-observations.jsonl.lock"]);
    }

    /// 줄이기는 자기 꼴의 돌린 파일만 지운다: 패턴에는 맞지만 자기 꼴이 아닌 이름, 다른 이름, 잠금 파일, 본 파일은 남는다. 자기 꼴
    /// 이름의 링크는 링크만 지우고 대상은 남는다(Unix).
    #[test]
    fn prune_leaves_neighbours() {
        let root = TempDir::new();
        let home = home_of(root.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        let manual = dir.join("codex-observations.manual.jsonl");
        std::fs::write(&manual, "keep").unwrap();
        std::fs::File::options().write(true).open(&manual).unwrap().set_modified(UNIX_EPOCH).unwrap();
        std::fs::write(dir.join("notes.txt"), "keep").unwrap();
        std::fs::write(dir.join("codex-observations.1.1.jsonl.bak"), "keep").unwrap();
        for stamp in 2..=7 {
            rotated(&dir, stamp, 10);
        }
        let outside = root.path().join("outside.jsonl");
        std::fs::write(&outside, "keep").unwrap();
        // 링크 크기·시각은 대상의 것(Python `stat`)이라 대상을 가장 오래된 자기 꼴 자리로 둔다.
        std::fs::File::options().write(true).open(&outside).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1)).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dir.join("codex-observations.1.9.jsonl")).unwrap();
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        let listed = names(&dir);
        for kept in ["codex-observations.manual.jsonl", "notes.txt", "codex-observations.1.1.jsonl.bak", "codex-observations.jsonl", "codex-observations.jsonl.lock"] {
            assert!(listed.iter().any(|name| name == kept), "{kept} 가 지워졌다: {listed:?}");
        }
        // 남은 관측 목록: 세지 않는 manual 하나 + 자기 꼴 돌린 파일 셋 + 본 파일 = 5(센 것은 4).
        assert_eq!(audit_paths(&dir.join(OBSERVATION_FILE_NAME)).unwrap().len(), SEGMENT_MAX_FILES + 1, "{listed:?}");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        #[cfg(unix)]
        assert!(!listed.iter().any(|name| name == "codex-observations.1.9.jsonl"), "링크는 지워진다(대상은 남음): {listed:?}");

        // 자기 꼴의 돌린 파일이 없으면 파일 수가 한도를 넘어도 아무것도 지우지 않는다(본 파일 포함).
        let only_foreign = TempDir::new();
        let home = home_of(only_foreign.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        for index in 0..5 {
            std::fs::write(dir.join(format!("codex-observations.manual-{index}.jsonl")), "keep").unwrap();
        }
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        assert_eq!(names(&dir).len(), 7, "{:?}", names(&dir));
        assert_eq!(std::fs::read_to_string(dir.join(OBSERVATION_FILE_NAME)).unwrap().matches('\n').count(), 1);

        // 자기 꼴이 아닌 이름은 세지도 않는다(F-001): 그런 이름 셋, 자기 꼴 돌린 파일 둘, 본 파일이 있는 홈에서 쓰기 한 번 뒤
        // 자기 꼴 돌린 파일 둘이 그대로 남는다.
        let mixed = TempDir::new();
        let home = home_of(mixed.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["codex-observations.manual.jsonl", "codex-observations.123.jsonl", "codex-observations.1.2.3.jsonl"] {
            std::fs::write(dir.join(name), "keep").unwrap();
        }
        let own = [rotated(&dir, 20, 10), rotated(&dir, 21, 10)];
        std::fs::write(dir.join(OBSERVATION_FILE_NAME), "x\n").unwrap();
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        for path in &own {
            assert!(path.is_file(), "자기 꼴 돌린 파일이 지워졌다: {:?}", names(&dir));
        }
        assert_eq!(names(&dir).len(), 7, "{:?}", names(&dir));
    }

    /// 관측 폴더 자리가 파일이면 폴더 만들기의 OS 실패(`FileExistsError`, 그 경로)이고 잠금 파일을 만들지 않는다. 본 파일 자리가 폴더면
    /// 덧붙이기 실패다.
    #[test]
    fn folder_failures_are_returned_not_swallowed() {
        let root = TempDir::new();
        let home = home_of(root.path());
        let dir = observation_dir(&home);
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::fs::write(&dir, "not a dir").unwrap();
        let failure = write(&home, START, &ObservedEvent::SubagentStart).unwrap_err();
        #[cfg(unix)]
        assert_eq!(failure.kind, "FileExistsError");
        assert!(failure.detail.ends_with(&pm_pycompat::pyfmt::py_repr_str(&display(&dir))), "{failure:?}");
        assert_eq!(std::fs::read_to_string(&dir).unwrap(), "not a dir");
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir_all(dir.join(OBSERVATION_FILE_NAME)).unwrap();
        let failure = write(&home, START, &ObservedEvent::SubagentStart).unwrap_err();
        #[cfg(target_os = "linux")]
        assert_eq!(failure.kind, "IsADirectoryError", "{failure:?}");
        assert!(failure.detail.contains(OBSERVATION_FILE_NAME), "{failure:?}");
        assert!(dir.join("codex-observations.jsonl.lock").is_file());
    }

    /// 줄이기에서 지울 차례의 돌린 자리가 폴더면 줄은 이미 붙고 지우기의 OS 실패가 돌아온다(옛 파일도 남는다).
    #[test]
    fn prune_failure_keeps_the_written_line() {
        let root = TempDir::new();
        let home = home_of(root.path());
        let dir = observation_dir(&home);
        // 폴더(지금 시각)가 가장 오래되게 돌린 파일 셋의 시각을 뒤로 둔다(폴더 시각을 바꾸는 OS 호출을 쓰지 않는다).
        std::fs::create_dir_all(dir.join("codex-observations.0.0.jsonl")).unwrap();
        for stamp in 4_000_000_001..=4_000_000_003 {
            rotated(&dir, stamp, 10);
        }
        std::fs::write(dir.join(OBSERVATION_FILE_NAME), "").unwrap();
        let failure = write(&home, START, &ObservedEvent::SubagentStart).unwrap_err();
        #[cfg(target_os = "linux")]
        assert_eq!((failure.kind.as_str(), failure.detail.starts_with("[Errno 21] Is a directory: ")), ("IsADirectoryError", true), "{failure:?}");
        assert!(failure.detail.contains("codex-observations.0.0.jsonl"), "{failure:?}");
        assert_eq!(names(&dir).len(), 6);
        assert_eq!(std::fs::read_to_string(dir.join(OBSERVATION_FILE_NAME)).unwrap().matches('\n').count(), 1);
    }

    /// 쓰는 쪽의 줄을 R2-12 읽기가 짝짓는다: 허용된 spawn + 시작은 놓친 줄 0, 시작만은 1, 거부된 spawn + 시작은 1. 읽기는 줄을
    /// 지우거나 표시하지 않아 두 번 읽어도 같다(`test_append_only_scan_finds_miss_and_is_idempotent_without_consumption` 바꿔 옮김).
    #[test]
    fn written_lines_pair_in_the_lint_scan() {
        for (spawn, misses) in [(Some("allow"), 0), (None, 1), (Some("deny"), 1)] {
            let root = TempDir::new();
            let home = home_of(root.path());
            if let Some(verdict) = spawn {
                write(&home, SPAWN, &ObservedEvent::PreToolUse { verdict, reason: "r" }).unwrap();
            }
            write(&home, START, &ObservedEvent::SubagentStart).unwrap();
            let first = scan_codex_observation_misses(&observation_dir(&home)).unwrap();
            assert_eq!(first.len(), misses, "{spawn:?}");
            assert_eq!(scan_codex_observation_misses(&observation_dir(&home)).unwrap(), first);
        }
    }

    /// 돌리기 뒤에도 짝이 맞는다(`test_matching_events_survive_rotation_without_false_positive` 바꿔 옮김: 한도 상수를 바꾸는 대신 본
    /// 파일을 262,000바이트로 채운다). 허용된 spawn 줄은 돌린 파일에, 시작 줄은 새 본 파일에 있다.
    #[test]
    fn pairing_survives_rotation() {
        let root = TempDir::new();
        let home = home_of(root.path());
        write(&home, SPAWN, &ObservedEvent::PreToolUse { verdict: "allow", reason: "r" }).unwrap();
        let target = observation_dir(&home).join(OBSERVATION_FILE_NAME);
        let size = std::fs::metadata(&target).unwrap().len() as usize;
        append_atomic_mode(&target, &format!("{}\n", "x".repeat(262_000 - size - 1)), LOCK_MODE).unwrap();
        assert_eq!(std::fs::metadata(&target).unwrap().len(), 262_000);
        write(&home, START, &ObservedEvent::SubagentStart).unwrap();
        let listed = names(&observation_dir(&home));
        assert_eq!(listed.iter().filter(|name| is_rotated_name(name)).count(), 1, "{listed:?}");
        assert_eq!(scan_codex_observation_misses(&observation_dir(&home)).unwrap().len(), 0);
    }

    /// 관측 폴더 목록을 읽지 못하면(패턴에 맞는 이름이 UTF-8 아님, 자기를 가리키는 링크) 줄은 덧붙인 뒤 경고 실패로 돌아온다
    /// (F-002, 다른 동작 D7·D8. Python 판은 두 입력에서 조용하다).
    #[cfg(target_os = "linux")]
    #[test]
    fn listing_failures_are_warnings() {
        use std::os::unix::ffi::OsStrExt;
        let cases: [(&str, fn(&Path)); 2] = [
            ("UnicodeDecodeError", |dir| std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"codex-observations.\xff.jsonl")), "x").unwrap()),
            ("OSError", |dir| std::os::unix::fs::symlink("codex-observations.1.1.jsonl", dir.join("codex-observations.1.1.jsonl")).unwrap()),
        ];
        for (kind, plant) in cases {
            let root = TempDir::new();
            let home = home_of(root.path());
            let dir = observation_dir(&home);
            std::fs::create_dir_all(&dir).unwrap();
            plant(&dir);
            let failure = write(&home, START, &ObservedEvent::SubagentStart).unwrap_err();
            assert_eq!(failure.kind, kind, "{failure:?}");
            assert_eq!(std::fs::read_to_string(dir.join(OBSERVATION_FILE_NAME)).unwrap().matches('\n').count(), 1, "{kind}");
        }
    }
}

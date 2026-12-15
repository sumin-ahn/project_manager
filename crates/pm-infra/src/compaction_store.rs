//! ctx 구간 표식과 압축 경계 표식·대기 경계 기록 (Python `infra/compaction_store.py`).
//!
//! 모든 파일은 데이터 홈 `.local/ctx-stop/` 아래다. 구간 표식(`<세션 키>.warn|warn2|final`)과 판정 쪽 경계 표식
//! (`<세션 키>.compact-<경계 키>`)은 `create_new` 로 먼저 차지한다 — 이미 있는 파일만 "이미 차지" 이고 그 밖의 OS 오류는 엔진 오류다.
//! checkpoint 쪽 경계 표식(`compact-checkpoint.<범위 키>.<경계 키>`)은 열기의 `AlreadyExists` 만 중복이고 폴더 만들기를 포함한 그
//! 밖의 실패는 `Failed`(원인)다(Python 은 자리가 파일이면 중복으로 읽어 기록을 버린다, 설계 결함 D1). 경계 ID 없는 pre 는 대기 경계
//! 기록(`compact-boundary.<범위 키>.<ID 키>`)을 남기고 post 가 이름 차례로 하나 소비한다. 대기 기록의 쓰기·목록·읽기·지우기 실패는
//! checkpoint 를 막지 않고 경고 한 줄씩을 남긴다(Python 은 조용히 넘긴다, K5·U6 가정).

use crate::clock::{utc_compact_micros, Clock};
use crate::fs::{read_text, FsError};
use crate::random::uuid4_hex;
use pm_core::ctx_recovery::{safe_marker_key, safe_session_id};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_strip;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 표식 폴더 이름(`.local` 아래).
pub const CTX_MARKER_DIR: &str = "ctx-stop";
/// 판정 쪽 경계 표식 종류의 앞머리.
pub const CTX_COMPACTION_MARKER_PREFIX: &str = "compact-";
/// checkpoint 쪽 경계 표식 이름 앞머리.
const CHECKPOINT_MARKER_PREFIX: &str = "compact-checkpoint";
/// 대기 경계 기록 이름 앞머리.
const BOUNDARY_STATE_PREFIX: &str = "compact-boundary";
/// 명시 경계가 비었을 때의 키(이 갈래는 부르는 쪽이 막아 닿지 않지만 경로 함수는 값을 낸다).
const UNKNOWN_BOUNDARY_KEY: &str = "unknown-boundary";
/// 대기 경계 ID 의 앞머리.
pub const IMPLICIT_BOUNDARY_PREFIX: &str = "implicit-";
/// 표식 파일 권한(unix, umask 적용).
#[cfg(unix)]
const MARKER_FILE_MODE: u32 = 0o600;

/// 구간 표식 셋.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelMarker {
    Warn,
    Warn2,
    Final,
}

impl LevelMarker {
    pub const ALL: [LevelMarker; 3] = [LevelMarker::Warn, LevelMarker::Warn2, LevelMarker::Final];

    pub fn as_str(self) -> &'static str {
        match self {
            LevelMarker::Warn => "warn",
            LevelMarker::Warn2 => "warn2",
            LevelMarker::Final => "final",
        }
    }
}

/// 세션 표식 — 구간 셋 또는 판정 쪽 압축 경계(받은 경계 값).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtxMarker {
    Level(LevelMarker),
    Compaction(String),
}

impl CtxMarker {
    /// 파일 이름 접미(`warn` 등, `compact-<경계 키>`).
    fn suffix(&self) -> String {
        match self {
            CtxMarker::Level(level) => level.as_str().to_string(),
            CtxMarker::Compaction(boundary) => format!("{CTX_COMPACTION_MARKER_PREFIX}{}", safe_marker_key(boundary)),
        }
    }
}

/// 압축 hook 의 phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionPhase {
    Pre,
    Post,
}

impl CompactionPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            CompactionPhase::Pre => "pre",
            CompactionPhase::Post => "post",
        }
    }
}

/// checkpoint 쪽 경계 표식 차지 결과. `Failed` 는 표식을 쓸 수 없다는 뜻이고 원인 글을 담는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompactionClaim {
    Claimed,
    Duplicate,
    Failed(String),
}

fn marker_dir(home: &Home) -> PathBuf {
    home.local_dir.join(CTX_MARKER_DIR)
}

/// `ctx_marker_path(home, session, kind)` — `.local/ctx-stop/<세션 키>.<종류>`.
pub fn ctx_marker_path(home: &Home, session: &str, marker: &CtxMarker) -> PathBuf {
    marker_dir(home).join(format!("{}.{}", safe_session_id(session), marker.suffix()))
}

/// 표식 파일을 새로 만든다(있으면 `AlreadyExists`).
fn create_marker(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, MARKER_FILE_MODE);
    options.open(path)
}

/// 부모 폴더 만들기(있으면 그대로).
fn ensure_parent(path: &Path) -> Result<(), FsError> {
    let parent = path.parent().expect("표식은 폴더 아래에 있다");
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))
}

/// `claim_ctx_marker` — 처음 차지하면 참, 이미 있으면 거짓. 폴더 만들기와 그 밖의 열기 실패는 엔진 오류.
pub fn claim_ctx_marker(home: &Home, session: &str, marker: &CtxMarker) -> Result<bool, EngineError> {
    let path = ctx_marker_path(home, session, marker);
    ensure_parent(&path)?;
    match create_marker(&path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(FsError::io(error, &path).into()),
    }
}

/// 있으면 지우고 없으면 그대로(Python `unlink(missing_ok=True)`: 없음만 넘긴다).
pub(crate) fn remove_if_present(path: &Path) -> Result<(), FsError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// `reset_ctx_cycle` — 구간 표식 셋을 지워 다음 상승 사이클을 연다. 지우기 실패는 엔진 오류.
pub fn reset_ctx_cycle(home: &Home, session: &str) -> Result<(), EngineError> {
    for level in LevelMarker::ALL {
        remove_if_present(&ctx_marker_path(home, session, &CtxMarker::Level(level)))?;
    }
    Ok(())
}

/// `_compaction_scope_key(task, session_id)` — 세션 ID(앞뒤 공백을 떼고 비지 않으면)의 경계 키, 아니면 `task-<task 키>`.
pub fn compaction_scope_key(task: &str, session_id: Option<&str>) -> String {
    match session_id.map(py_strip).filter(|session| !session.is_empty()) {
        Some(session) => safe_marker_key(session),
        None => format!("task-{}", safe_marker_key(task)),
    }
}

/// `_compaction_marker_path(home, task, session_id, boundary_id)` — `.local/ctx-stop/compact-checkpoint.<범위 키>.<경계 키>`.
pub fn compaction_marker_path(home: &Home, task: &str, session_id: Option<&str>, boundary_id: &str) -> PathBuf {
    let boundary = py_strip(boundary_id);
    let boundary = if boundary.is_empty() { UNKNOWN_BOUNDARY_KEY.to_string() } else { safe_marker_key(boundary) };
    marker_dir(home).join(format!("{CHECKPOINT_MARKER_PREFIX}.{}.{boundary}", compaction_scope_key(task, session_id)))
}

/// `claim_compaction_checkpoint(marker, phase=)` — 열기의 `AlreadyExists` 만 중복. 내용 쓰기 실패는 차지한 채 경고를 더한다.
pub fn claim_compaction_checkpoint(marker: &Path, phase: &str, warnings: &mut Vec<String>) -> CompactionClaim {
    if let Err(error) = ensure_parent(marker) {
        return CompactionClaim::Failed(error.to_string());
    }
    let mut file = match create_marker(marker) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return CompactionClaim::Duplicate,
        Err(error) => return CompactionClaim::Failed(FsError::io(error, marker).to_string()),
    };
    if let Err(error) = file.write_all(format!("compaction checkpoint claimed\nphase={phase}\n").as_bytes()) {
        warnings.push(format!("[pm-checkpoint] dedup 기록 내용 쓰기 실패 ({}) — 경계는 차지했습니다.", FsError::io(error, marker)));
    }
    CompactionClaim::Claimed
}

/// `_new_implicit_boundary_id` — `implicit-<UTC YYYYMMDDTHHMMSS.ffffff>Z-<uuid4 hex>`(archive·재시작 뒤에도 다시 쓰이지 않는다).
pub fn new_implicit_boundary_id(clock: &dyn Clock) -> Result<String, EngineError> {
    Ok(format!("{IMPLICIT_BOUNDARY_PREFIX}{}Z-{}", utc_compact_micros(clock.now()), uuid4_hex()?))
}

/// 대기 경계 기록 이름 앞머리(`compact-boundary.<범위 키>`).
fn boundary_state_prefix(task: &str, session_id: Option<&str>) -> String {
    format!("{BOUNDARY_STATE_PREFIX}.{}", compaction_scope_key(task, session_id))
}

/// `_write_implicit_boundary_state` — 경계마다 새 파일(`<앞머리>.<ID 키>`)에 `ID\n`. 내용 쓰기가 실패하면 그 파일을 지운다.
fn write_pending(home: &Home, prefix: &str, boundary_id: &str) -> Result<PathBuf, FsError> {
    let path = marker_dir(home).join(format!("{prefix}.{}", safe_marker_key(boundary_id)));
    ensure_parent(&path)?;
    let mut file = create_marker(&path).map_err(|error| FsError::io(error, &path))?;
    if let Err(error) = file.write_all(format!("{boundary_id}\n").as_bytes()) {
        drop(file);
        let written = FsError::io(error, &path);
        return Err(match remove_if_present(&path) {
            Ok(()) => written,
            Err(cleanup) => FsError::TempLeft { error: Box::new(written), temp: crate::paths::display(&path), cleanup: Box::new(cleanup) },
        });
    }
    Ok(path)
}

/// `_read_implicit_boundary_state` — 이 범위의 대기 기록 가운데 이름 차례로 첫 `implicit-` 내용. 읽지 못한 기록은 경고 뒤 건너뛴다.
fn read_pending(home: &Home, prefix: &str, warnings: &mut Vec<String>) -> Option<(String, PathBuf)> {
    let dir = marker_dir(home);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            warnings.push(format!("[pm-checkpoint] 압축 경계 대기 기록 읽기 실패 ({}) — 새 경계로 기록합니다.", FsError::io(error, &dir)));
            return None;
        }
    };
    let wanted = format!("{prefix}.");
    let mut names = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                if let Some(name) = entry.file_name().to_str().filter(|name| name.starts_with(&wanted)) {
                    names.push(name.to_string());
                }
            }
            Err(error) => {
                warnings.push(format!("[pm-checkpoint] 압축 경계 대기 기록 읽기 실패 ({}) — 새 경계로 기록합니다.", FsError::io(error, &dir)));
                return None;
            }
        }
    }
    names.sort();
    for name in names {
        let path = dir.join(&name);
        match read_text(&path) {
            Ok(text) => {
                let boundary = py_strip(&text);
                if boundary.starts_with(IMPLICIT_BOUNDARY_PREFIX) {
                    return Some((boundary.to_string(), path));
                }
            }
            Err(error) => warnings.push(format!("[pm-checkpoint] 압축 경계 대기 기록 건너뜀: {} ({error})", crate::paths::display(&path))),
        }
    }
    None
}

/// `_clear_implicit_boundary_state` — 대기 기록이 같은 ID 를 가리킬 때만 지운다. 읽기·지우기 실패는 경고(다음 post 가 옛 경계를
/// 다시 소비할 수 있음을 드러낸다, Python 결함 D6).
pub fn clear_implicit_boundary(pending: &Path, boundary_id: &str, warnings: &mut Vec<String>) {
    let result = read_text(pending).and_then(|text| if py_strip(&text) == boundary_id { remove_if_present(pending) } else { Ok(()) });
    if let Err(error) = result {
        warnings.push(format!("[pm-checkpoint] 압축 경계 대기 기록 지우기 실패: {} ({error})", crate::paths::display(pending)));
    }
}

/// `_resolve_compaction_boundary` — (경계 ID, phase 글, 대기 기록). 명시 경계(앞뒤 공백 뗌)가 먼저이고 phase 가 없으면
/// `unspecified`. 명시 경계도 phase 도 없으면 None. pre 는 새 ID 와 대기 기록, post 는 대기 경계(없으면 새 ID).
pub fn resolve_compaction_boundary(
    home: &Home,
    task: &str,
    session_id: Option<&str>,
    boundary_id: Option<&str>,
    phase: Option<CompactionPhase>,
    new_id: &dyn Fn() -> Result<String, EngineError>,
    warnings: &mut Vec<String>,
) -> Result<Option<(String, String, Option<PathBuf>)>, EngineError> {
    if let Some(explicit) = boundary_id.map(py_strip).filter(|boundary| !boundary.is_empty()) {
        let phase = phase.map_or("unspecified", CompactionPhase::as_str);
        return Ok(Some((explicit.to_string(), phase.to_string(), None)));
    }
    let Some(phase) = phase else { return Ok(None) };
    let prefix = boundary_state_prefix(task, session_id);
    if phase == CompactionPhase::Pre {
        let boundary = new_id()?;
        let pending = match write_pending(home, &prefix, &boundary) {
            Ok(path) => Some(path),
            Err(error) => {
                warnings.push(format!("[pm-checkpoint] 압축 경계 대기 기록 쓰기 실패 ({error}) — 짝이 되는 post 는 새 경계로 기록됩니다."));
                None
            }
        };
        return Ok(Some((boundary, phase.as_str().to_string(), pending)));
    }
    Ok(Some(match read_pending(home, &prefix, warnings) {
        Some((boundary, path)) => (boundary, phase.as_str().to_string(), Some(path)),
        None => (new_id()?, phase.as_str().to_string(), None),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::UtcInstant;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use std::cell::Cell;
    use std::sync::{Arc, Barrier};

    fn home(d: &TempDir) -> Home {
        home_at(d.path(), None, None).unwrap()
    }

    fn names(home: &Home) -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(marker_dir(home)) {
            Ok(entries) => entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    }

    /// 차례대로 `implicit-…-<n>` 을 내는 ID 함수.
    fn counter_ids() -> impl Fn() -> Result<String, EngineError> {
        let next = Cell::new(0);
        move || {
            next.set(next.get() + 1);
            Ok(format!("implicit-20261210T200000.00000{}Z-{:032x}", next.get(), next.get()))
        }
    }

    fn block_marker_dir(home: &Home) {
        std::fs::create_dir_all(&home.local_dir).unwrap();
        std::fs::write(marker_dir(home), "marker 디렉토리 자리를 파일이 점유\n").unwrap();
    }

    /// 표식 이름은 세션·경계의 안전 키다.
    #[test]
    fn ctx_marker_paths_use_safe_keys() {
        let d = TempDir::new();
        let h = home(&d);
        let name = |session: &str, marker: CtxMarker| ctx_marker_path(&h, session, &marker).file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name("s-1", CtxMarker::Level(LevelMarker::Warn2)), "s-1.warn2");
        assert_eq!(name("", CtxMarker::Level(LevelMarker::Final)), "unknown.final");
        assert_eq!(name("../../x", CtxMarker::Compaction("../x y".into())), "x.compact-xy");
        assert_eq!(ctx_marker_path(&h, "s", &CtxMarker::Level(LevelMarker::Warn)).parent().unwrap(), h.local_dir.join("ctx-stop"));
    }

    /// 처음만 참, 다음은 거짓. 표식은 빈 파일이다.
    #[test]
    fn claim_ctx_marker_first_then_already() {
        let d = TempDir::new();
        let h = home(&d);
        let warn = CtxMarker::Level(LevelMarker::Warn);
        assert!(claim_ctx_marker(&h, "s-1", &warn).unwrap());
        assert!(!claim_ctx_marker(&h, "s-1", &warn).unwrap());
        assert!(claim_ctx_marker(&h, "s-2", &warn).unwrap());
        assert_eq!(std::fs::read(ctx_marker_path(&h, "s-1", &warn)).unwrap(), b"");
    }

    /// 표식 폴더 자리가 파일이면 이미 차지한 것이 아니라 엔진 오류다.
    #[test]
    fn claim_ctx_marker_folder_failure_is_error() {
        let d = TempDir::new();
        let h = home(&d);
        block_marker_dir(&h);
        let error = claim_ctx_marker(&h, "s-1", &CtxMarker::Level(LevelMarker::Warn)).unwrap_err();
        assert_eq!(error.kind, "FileExistsError", "{error:?}");
    }

    /// 사이클 다시 열기 — 구간 셋만 지우고 경계 표식은 두며 없는 표식은 넘긴다.
    #[test]
    fn reset_ctx_cycle_removes_three_levels_only() {
        let d = TempDir::new();
        let h = home(&d);
        for marker in [CtxMarker::Level(LevelMarker::Warn), CtxMarker::Level(LevelMarker::Final), CtxMarker::Compaction("b".into())] {
            claim_ctx_marker(&h, "s-1", &marker).unwrap();
        }
        claim_ctx_marker(&h, "s-2", &CtxMarker::Level(LevelMarker::Warn)).unwrap();
        reset_ctx_cycle(&h, "s-1").unwrap();
        assert_eq!(names(&h), ["s-1.compact-b", "s-2.warn"]);
        reset_ctx_cycle(&h, "never").unwrap();
    }

    /// 지우지 못하는 구간 표식(자리가 폴더)은 엔진 오류다.
    #[test]
    fn reset_ctx_cycle_failure_is_error() {
        let d = TempDir::new();
        let h = home(&d);
        std::fs::create_dir_all(ctx_marker_path(&h, "s-1", &CtxMarker::Level(LevelMarker::Warn2))).unwrap();
        assert!(reset_ctx_cycle(&h, "s-1").is_err());
    }

    /// `test_compaction_checkpoint_claim_is_boundary_scoped_and_atomic` — 이름, 차지·중복, 내용 바이트.
    #[test]
    fn compaction_checkpoint_claim_is_boundary_scoped_and_atomic() {
        let d = TempDir::new();
        let h = home(&d);
        let mut warnings = Vec::new();
        let marker = compaction_marker_path(&h, "main", Some("session/unsafe"), "boundary/7");
        assert_eq!(marker.file_name().unwrap(), "compact-checkpoint.sessionunsafe.boundary7");
        assert_eq!(claim_compaction_checkpoint(&marker, "pre", &mut warnings), CompactionClaim::Claimed);
        assert_eq!(claim_compaction_checkpoint(&marker, "post", &mut warnings), CompactionClaim::Duplicate);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "compaction checkpoint claimed\nphase=pre\n");
        let next = compaction_marker_path(&h, "main", Some("session/unsafe"), "boundary/8");
        assert_eq!(claim_compaction_checkpoint(&next, "pre", &mut warnings), CompactionClaim::Claimed);
        let fallback = compaction_marker_path(&h, "main", Some("   "), " boundary/7 ");
        assert_eq!(fallback.file_name().unwrap(), "compact-checkpoint.task-main.boundary7");
        assert_eq!(compaction_marker_path(&h, "m", None, " ").file_name().unwrap(), "compact-checkpoint.task-m.unknown-boundary");
        assert!(warnings.is_empty());
    }

    /// `test_compaction_checkpoint_parallel_claim_has_one_winner`.
    #[test]
    fn compaction_checkpoint_parallel_claim_has_one_winner() {
        let d = TempDir::new();
        let marker = compaction_marker_path(&home(&d), "main", Some("session-1"), "boundary-1");
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (marker, barrier) = (marker.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    claim_compaction_checkpoint(&marker, "pre", &mut Vec::new())
                })
            })
            .collect();
        let mut results: Vec<CompactionClaim> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        results.sort_by_key(|claim| *claim == CompactionClaim::Claimed);
        assert_eq!(results, [CompactionClaim::Duplicate, CompactionClaim::Claimed]);
    }

    /// 경합 — 두 스레드가 같은 구간 표식을 차지하면 하나만 이긴다.
    #[test]
    fn ctx_level_marker_parallel_claim_has_one_winner() {
        let d = TempDir::new();
        let h = Arc::new(home(&d));
        let barrier = Arc::new(Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (h, barrier) = (h.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    claim_ctx_marker(&h, "s-1", &CtxMarker::Level(LevelMarker::Final)).unwrap()
                })
            })
            .collect();
        let wins = threads.into_iter().map(|t| t.join().unwrap()).filter(|won| *won).count();
        assert_eq!(wins, 1);
    }

    /// `test_compaction_checkpoint_claim_io_failure_is_not_duplicate` 바꿔 옮김 — 주입 대신 `ctx-stop` 자리를 파일로. 중복이 아니라
    /// `Failed`(원인)이고 아무것도 쓰지 않는다(D1 을 고침).
    #[test]
    fn compaction_checkpoint_claim_io_failure_is_not_duplicate() {
        let d = TempDir::new();
        let h = home(&d);
        block_marker_dir(&h);
        let marker = compaction_marker_path(&h, "main", Some("s"), "b");
        match claim_compaction_checkpoint(&marker, "pre", &mut Vec::new()) {
            CompactionClaim::Failed(cause) => assert!(cause.contains("ctx-stop"), "{cause}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read_to_string(marker_dir(&h)).unwrap(), "marker 디렉토리 자리를 파일이 점유\n");
    }

    /// 대기 경계 ID — UTC 마이크로초(현지 오프셋과 무관)와 uuid4 hex 32자.
    #[test]
    fn implicit_boundary_id_uses_utc_micros() {
        struct Offset(i32);
        impl Clock for Offset {
            fn now(&self) -> UtcInstant {
                UtcInstant { secs: 1_796_932_800, micros: 42 }
            }
            fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
                Ok(self.0)
            }
        }
        let pattern = regex::Regex::new(r"^implicit-20261210T200000\.000042Z-[0-9a-f]{32}$").unwrap();
        let first = new_implicit_boundary_id(&Offset(14 * 3600)).unwrap();
        let second = new_implicit_boundary_id(&Offset(-11 * 3600)).unwrap();
        assert!(pattern.is_match(&first) && pattern.is_match(&second), "{first} {second}");
        assert_ne!(first, second);
    }

    /// 명시 경계는 앞뒤 공백을 떼고 phase 가 없으면 `unspecified`. 공백뿐이고 phase 도 없으면 None, 무엇도 쓰지 않는다.
    #[test]
    fn resolve_explicit_boundary_and_none() {
        let d = TempDir::new();
        let h = home(&d);
        let ids = counter_ids();
        let mut warnings = Vec::new();
        let explicit = resolve_compaction_boundary(&h, "t1", Some("s"), Some(" 4b1c "), None, &ids, &mut warnings).unwrap();
        assert_eq!(explicit, Some(("4b1c".to_string(), "unspecified".to_string(), None)));
        let post = resolve_compaction_boundary(&h, "t1", Some("s"), Some("o-1"), Some(CompactionPhase::Post), &ids, &mut warnings).unwrap();
        assert_eq!(post.unwrap().1, "post");
        assert_eq!(resolve_compaction_boundary(&h, "t1", Some("s"), Some("  "), None, &ids, &mut warnings).unwrap(), None);
        assert!(names(&h).is_empty() && warnings.is_empty());
    }

    /// pre·pre·post·post — 대기 경계 둘을 이름 차례로 하나씩 소비하고, 대기 없는 post 는 새 경계다.
    #[test]
    fn pre_writes_pending_and_post_consumes_in_name_order() {
        let d = TempDir::new();
        let h = home(&d);
        let ids = counter_ids();
        let mut warnings = Vec::new();
        let mut resolve = |phase| resolve_compaction_boundary(&h, "main", None, None, Some(phase), &ids, &mut warnings).unwrap().unwrap();
        let (first, _, first_path) = resolve(CompactionPhase::Pre);
        let (second, _, _) = resolve(CompactionPhase::Pre);
        assert_eq!(std::fs::read_to_string(first_path.as_ref().unwrap()).unwrap(), format!("{first}\n"));
        let (consumed, phase, pending) = resolve(CompactionPhase::Post);
        assert_eq!((consumed.as_str(), phase.as_str()), (first.as_str(), "post"));
        clear_implicit_boundary(pending.as_ref().unwrap(), &consumed, &mut Vec::new());
        let (consumed_second, _, pending_second) = resolve(CompactionPhase::Post);
        assert_eq!(consumed_second, second);
        clear_implicit_boundary(pending_second.as_ref().unwrap(), &consumed_second, &mut Vec::new());
        let (fresh, _, none) = resolve(CompactionPhase::Post);
        assert!(none.is_none() && fresh != first && fresh != second);
        assert!(names(&h).is_empty(), "{:?}", names(&h));
        assert!(warnings.is_empty());
    }

    /// 대기 기록 쓰기 실패는 경고 한 줄 뒤 대기 기록 없이 pre 를 계속한다.
    #[test]
    fn pending_write_failure_warns() {
        let d = TempDir::new();
        let h = home(&d);
        block_marker_dir(&h);
        let mut warnings = Vec::new();
        let resolved = resolve_compaction_boundary(&h, "main", Some("s"), None, Some(CompactionPhase::Pre), &counter_ids(), &mut warnings).unwrap().unwrap();
        assert_eq!(resolved.2, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("[pm-checkpoint] 압축 경계 대기 기록 쓰기 실패 (") && warnings[0].ends_with(") — 짝이 되는 post 는 새 경계로 기록됩니다."), "{warnings:?}");
    }

    /// 읽지 못한 대기 기록(UTF-8 아님, 폴더)은 경고 뒤 건너뛰고 다음 이름의 `implicit-` 를 소비한다. `implicit-` 아닌 내용은 조용히 넘긴다.
    #[test]
    fn pending_read_failures_warn_and_skip() {
        let d = TempDir::new();
        let h = home(&d);
        let dir = marker_dir(&h);
        std::fs::create_dir_all(dir.join("compact-boundary.s.a-dir")).unwrap();
        std::fs::write(dir.join("compact-boundary.s.b-bad"), b"\xffimplicit-x\n").unwrap();
        std::fs::write(dir.join("compact-boundary.s.c-other"), "explicit-y\n").unwrap();
        std::fs::write(dir.join("compact-boundary.s.d-good"), "implicit-z\n").unwrap();
        std::fs::write(dir.join("compact-boundary.sx.a"), "implicit-other-scope\n").unwrap();
        let mut warnings = Vec::new();
        let (boundary, _, pending) =
            resolve_compaction_boundary(&h, "main", Some(" s "), None, Some(CompactionPhase::Post), &counter_ids(), &mut warnings).unwrap().unwrap();
        assert_eq!((boundary.as_str(), pending.unwrap()), ("implicit-z", dir.join("compact-boundary.s.d-good")));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].starts_with("[pm-checkpoint] 압축 경계 대기 기록 건너뜀: ") && warnings[0].contains("a-dir"));
        assert!(warnings[1].contains("b-bad") && warnings[1].contains("'utf-8' codec can't decode"));
    }

    /// 지우기 — 같은 ID 일 때만. 지우지 못하면(자리가 폴더) 경고.
    #[test]
    fn clear_implicit_boundary_only_matching_id() {
        let d = TempDir::new();
        let h = home(&d);
        let dir = marker_dir(&h);
        std::fs::create_dir_all(&dir).unwrap();
        let pending = dir.join("compact-boundary.s.x");
        std::fs::write(&pending, "implicit-a\n").unwrap();
        let mut warnings = Vec::new();
        clear_implicit_boundary(&pending, "implicit-b", &mut warnings);
        assert!(pending.exists() && warnings.is_empty());
        clear_implicit_boundary(&pending, "implicit-a", &mut warnings);
        assert!(!pending.exists() && warnings.is_empty());
        std::fs::create_dir_all(&pending).unwrap();
        clear_implicit_boundary(&pending, "implicit-a", &mut warnings);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("[pm-checkpoint] 압축 경계 대기 기록 지우기 실패: "), "{warnings:?}");
    }
}

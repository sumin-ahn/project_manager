//! ctx 구간 표식과 압축 경계 표식 (Python `infra/compaction_store.py`).
//!
//! 모든 파일은 데이터 홈 `.local/ctx-stop/` 아래다. 구간 표식(`<세션 키>.warn|warn2|final`)과 판정 쪽 경계 표식
//! (`<세션 키>.compact-<경계 키>`)은 `create_new` 로 먼저 차지한다 — 이미 있는 파일만 "이미 차지" 이고 그 밖의 OS 오류는 엔진 오류다.

use crate::fs::FsError;
use pm_core::ctx_recovery::{safe_marker_key, safe_session_id};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use std::path::{Path, PathBuf};

/// 표식 폴더 이름(`.local` 아래).
pub const CTX_MARKER_DIR: &str = "ctx-stop";
/// 판정 쪽 경계 표식 종류의 앞머리.
pub const CTX_COMPACTION_MARKER_PREFIX: &str = "compact-";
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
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
        assert_eq!(error.kind, "OS 오류", "{error:?}");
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
}

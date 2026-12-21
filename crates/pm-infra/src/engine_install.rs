//! `pm import` 의 맞춘 판 기록 (R6-07 설계 10장, T-1181 S5절 차례 17).
//!
//! - 자리 확인(`plan_engine`)은 쓰기 전에 한다: 기록과 그 원자 쓰기 임시 자리가 링크·폴더·일반 파일 아님이면 거절. 그래서 링크를 따라
//!   홈 밖에 쓰는 길이 없다.
//! - 쓰기(`apply_engine`)는 기록 하나다: 판·커밋은 이 pm, 받는 곳은 있던 값(꼴이 맞는 기록이 있으면) 또는 기본 받는 곳.

use crate::engine_pin_store::write_pin;
use crate::fs::FsError;
use crate::install_files::{atomic_temp_place, dest_leaf_kind, DestError, DestRoot, LeafKind};
use pm_core::engine_pin::{parse_pin, EngineIdentity, EnginePin, ENGINE_PIN_RELPATH};
use pm_core::exit::PmError;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use std::path::{Path, PathBuf};

/// 홈 뿌리 아래 상대 경로의 절대 경로(마디마다 붙인다).
pub fn home_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

/// 쓰기 전 자리 확인 — 기록은 없거나 일반 파일, 원자 쓰기 임시 자리도 같다. 중간 성분의 링크는 `dest_leaf_kind` 가 거절한다.
fn refuse_unsafe_record_place(root: &DestRoot) -> Result<(), DestError> {
    match dest_leaf_kind(root, ENGINE_PIN_RELPATH)? {
        None | Some(LeafKind::Regular) => {}
        Some(_) => return Err(DestError::Unsafe(format!("맞춘 판 기록 자리가 안전하지 않습니다(링크·폴더·일반 파일 아님): {ENGINE_PIN_RELPATH}"))),
    }
    atomic_temp_place(root, ENGINE_PIN_RELPATH)?;
    Ok(())
}

/// `pm import` 의 기록 계획 — 남길 받는 곳.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnginePlan {
    pub release: String,
}

/// 계획(쓰기 전): 자리 확인. 받는 곳은 꼴이 맞는 기록이 이미 있으면 그 값(다시 설치가 거울 주소를 지우지 않게), 아니면 기본 받는 곳.
pub fn plan_engine(root: &DestRoot) -> Result<EnginePlan, DestError> {
    refuse_unsafe_record_place(root)?;
    let path = home_path(root.path(), ENGINE_PIN_RELPATH);
    let kept = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).ok().and_then(|text| parse_pin(&text).ok()).map(|pin| pin.release),
        Err(error) if crate::fs::is_absent(&error) => None,
        Err(error) => return Err(DestError::Fs(FsError::io(error, &path))),
    };
    Ok(EnginePlan { release: kept.unwrap_or_else(|| DEFAULT_RELEASE_BASE.to_string()) })
}

/// 쓰기: 기록(판·커밋 = 이 pm, 받는 곳 = 계획).
pub fn apply_engine(root: &DestRoot, plan: &EnginePlan, running: &EngineIdentity) -> Result<(), PmError> {
    refuse_unsafe_record_place(root).map_err(|error| PmError::Engine(error.into()))?;
    write_pin(root, &EnginePin { version: running.version.clone(), commit: running.commit.clone(), release: plan.release.clone() })
}

#[cfg(all(test, unix))] // 시험이 Unix 전용(링크 자리)이라 Windows 에서 쓰이지 않는다.
mod tests {
    use super::*;

    /// 기록 줄 셋을 쓰고 다시 설치는 받는 곳을 남긴다. 링크 자리는 쓰기 전에 거절되고 밖은 그대로다. 홈에 `bin/` 을 만들지 않는다.
    #[test]
    fn record_place_and_link_refusals() {
        let dir = crate::tempdir::TempDir::new();
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let pinned = DestRoot::pin(&root).unwrap();
        let identity = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let plan = plan_engine(&pinned).unwrap();
        assert_eq!(plan.release, DEFAULT_RELEASE_BASE);
        apply_engine(&pinned, &plan, &identity).unwrap();
        let pin = std::fs::read_to_string(root.join(".project_manager/engine.pin")).unwrap();
        assert_eq!(pin, format!("version=v2.0.0\ncommit={}\nrelease={DEFAULT_RELEASE_BASE}\n", "a".repeat(40)));
        assert!(!root.join(".project_manager/bin").exists());
        std::fs::write(root.join(".project_manager/engine.pin"), pin.replace(DEFAULT_RELEASE_BASE, "file:///mirror")).unwrap();
        assert_eq!(plan_engine(&pinned).unwrap().release, "file:///mirror");

        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"keep").unwrap();
        let place = root.join(".project_manager/engine.pin");
        std::fs::remove_file(&place).unwrap();
        std::os::unix::fs::symlink(&outside, &place).unwrap();
        assert!(matches!(plan_engine(&pinned), Err(DestError::Unsafe(_))));
        assert!(apply_engine(&pinned, &EnginePlan { release: String::new() }, &identity).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    }
}

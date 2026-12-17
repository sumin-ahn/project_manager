//! 실행 파일 자리(`.project_manager/bin/pm`, Windows `pm.exe`)와 판 고정 자리의 확인·쓰기 (R6-07 설계 8.6절·10장, K5).
//!
//! - 자리 확인(`refuse_unsafe_engine_places`)은 쓰기 전에 한다: `bin` 폴더·실행 파일·확인 전 파일·판 고정과 그 임시 자리가 링크·폴더·
//!   일반 파일 아님이면 거절. 그래서 링크를 따라 홈 밖에 쓰는 길이 없다.
//! - 확인 전 파일은 `bin/pm.new`(Windows `pm.new.exe`) 이름으로만 있다. 확인을 마친 파일만 `place_staged` 로 실행 파일 자리에 들어간다.
//! - `pm import` 의 차례 17(`plan_engine`·`apply_engine`): 지금 실행 파일의 바이트를 실행 파일 자리에 두고 판 고정을 쓴다.

use crate::engine_pin_store::write_pin;
use crate::fs::FsError;
use crate::install_files::{atomic_temp_place, create_new_nofollow, dest_leaf_kind, ensure_dest_dir, remove_dest_file, DestError, DestRoot, LeafKind};
use crate::out::Out;
use pm_core::engine_pin::{binary_name, parse_pin, staged_binary_name, EngineIdentity, EnginePin, BIN_DIR_RELPATH, ENGINE_PIN_RELPATH};
use pm_core::exit::{EngineError, PmError};
use pm_core::platform::Os;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use std::path::{Path, PathBuf};

/// 실행 파일 권한(Unix, umask 가 깎는다).
const BINARY_MODE: u32 = 0o755;
/// 지난 교체가 남긴 옛 실행 파일 이름(Windows, `pm.old-<pid>-<난수>.exe`)의 앞뒤.
const OLD_BINARY_PREFIX: &str = "pm.old-";
const OLD_BINARY_SUFFIX: &str = ".exe";
/// Windows 오류 번호 — 공유 위반, 접근 거부(지난 옛 실행 파일이 아직 돌고 있을 때).
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_ACCESS_DENIED: i32 = 5;

/// 홈 상대 경로 `bin/<이름>`.
pub fn bin_rel(name: &str) -> String {
    format!("{BIN_DIR_RELPATH}/{name}")
}

/// 홈 뿌리 아래 상대 경로의 절대 경로(마디마다 붙인다).
pub fn home_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

fn unsafe_place(rel: &str) -> DestError {
    DestError::Unsafe(format!("실행 파일·판 고정 자리가 안전하지 않습니다(링크·폴더·일반 파일 아님): {rel}"))
}

/// 쓰기 전 자리 확인 — `bin` 은 없거나 폴더, 실행 파일·확인 전 파일·판 고정은 없거나 일반 파일, 판 고정 임시 자리도 같다. 중간 성분의
/// 링크는 `dest_leaf_kind` 가 거절한다.
pub fn refuse_unsafe_engine_places(root: &DestRoot, os: Os) -> Result<(), DestError> {
    match dest_leaf_kind(root, BIN_DIR_RELPATH)? {
        None | Some(LeafKind::Directory) => {}
        Some(_) => return Err(unsafe_place(BIN_DIR_RELPATH)),
    }
    for rel in [bin_rel(binary_name(os)), bin_rel(staged_binary_name(os)), ENGINE_PIN_RELPATH.to_string()] {
        match dest_leaf_kind(root, &rel)? {
            None | Some(LeafKind::Regular) => {}
            Some(_) => return Err(unsafe_place(&rel)),
        }
    }
    atomic_temp_place(root, ENGINE_PIN_RELPATH)?;
    Ok(())
}

/// `bin/` 을 만들고 확인 전 자리(`pm.new`)를 비운다(지난 실패가 남긴 파일). 확인 전 자리의 절대 경로를 돌려준다.
pub fn prepare_staged(root: &DestRoot, os: Os) -> Result<PathBuf, PmError> {
    let staged = bin_rel(staged_binary_name(os));
    ensure_dest_dir(root, BIN_DIR_RELPATH).map_err(dest_engine)?;
    if dest_leaf_kind(root, &staged).map_err(dest_engine)? == Some(LeafKind::Regular) {
        remove_dest_file(root, &staged).map_err(dest_engine)?;
    }
    Ok(home_path(root.path(), &staged))
}

/// 확인 전 자리에 `source` 의 바이트를 쓴다(새로 만들고 실행 권한). 실패하면 만든 파일을 지운다.
pub fn stage_copy(root: &DestRoot, os: Os, source: &Path) -> Result<PathBuf, PmError> {
    let staged_path = prepare_staged(root, os)?;
    let staged = bin_rel(staged_binary_name(os));
    let Some(mut file) = create_new_nofollow(root.path(), Path::new(&staged), BINARY_MODE, false).map_err(dest_engine)? else {
        return Err(dest_engine(DestError::Unsafe(format!("확인 전 실행 파일 자리를 비운 뒤 다른 파일이 생겼습니다: {staged}"))));
    };
    let copied = std::fs::File::open(source)
        .map_err(|error| FsError::io(error, source))
        .and_then(|mut reader| std::io::copy(&mut reader, &mut file).map_err(|error| FsError::io(error, &staged_path)));
    drop(file);
    if let Err(error) = copied {
        discard(&staged_path);
        return Err(PmError::Engine(error.into()));
    }
    Ok(staged_path)
}

/// 확인 전 파일 지우기 — 실패를 낼 자리가 없는 정리(이미 오류로 끝나는 길)라 결과를 보지 않는다. 없으면 할 일이 없다.
pub fn discard(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn dest_engine(error: DestError) -> PmError {
    PmError::Engine(error.into())
}

/// 자리 바꾸기 연산 — 실제 파일 시스템과 시험의 가짜가 같은 차례를 쓴다(Windows 갈래를 Linux 에서 시험한다).
pub trait PlaceOps {
    fn exists(&self, path: &Path) -> std::io::Result<bool>;
    /// 있는 대상을 덮지 않는 이름 바꾸기.
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// 원자 교체(`fs::atomic_replace`).
    fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError>;
}

/// 실제 파일 시스템.
pub struct RealPlaceOps;

impl PlaceOps for RealPlaceOps {
    fn exists(&self, path: &Path) -> std::io::Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if crate::fs::is_absent(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    #[cfg(windows)]
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        crate::fs::rename_no_replace(from, to)
    }

    /// Unix: 새 이름으로 링크를 걸고(있으면 실패) 옛 이름을 지운다.
    #[cfg(not(windows))]
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }

    fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        crate::fs::atomic_replace(from, to)
    }
}

/// 교체 실패.
#[derive(Debug)]
pub enum ReplaceError {
    /// 실행 파일 자리는 그대로다(옛 파일을 옮기지 못했거나, 옮긴 뒤 되돌렸다).
    Kept(String),
    /// 되돌리기도 실패했다 — 실행 파일 자리가 비었고 옛 파일이 `aside` 에 있다.
    Broken { error: String, restore: String, aside: String },
}

/// 확인을 마친 파일(`bin/pm.new`)을 실행 파일 자리로 옮긴다. Unix 는 원자 교체 한 번이다(도는 옛 프로세스는 옛 inode 로 끝난다).
/// Windows 는 도는 `pm.exe` 를 제자리에서 바꿀 수 없어 옛 파일을 `pm.old-<pid>-<난수>.exe` 로 옮긴 뒤 바꾸고, 두 번째가 실패하면 첫
/// 번째를 되돌린다.
pub fn place_staged(ops: &dyn PlaceOps, os: Os, bin_dir: &Path, aside_tag: &str) -> Result<(), ReplaceError> {
    let staged = bin_dir.join(staged_binary_name(os));
    let target = bin_dir.join(binary_name(os));
    if os == Os::Other {
        return ops.replace(&staged, &target).map_err(|error| ReplaceError::Kept(error.to_string()));
    }
    let aside = bin_dir.join(format!("{OLD_BINARY_PREFIX}{aside_tag}{OLD_BINARY_SUFFIX}"));
    let moved = match ops.exists(&target) {
        Ok(true) => {
            ops.rename_no_replace(&target, &aside).map_err(|error| ReplaceError::Kept(error.to_string()))?;
            true
        }
        Ok(false) => false,
        Err(error) => return Err(ReplaceError::Kept(error.to_string())),
    };
    let Err(error) = ops.replace(&staged, &target) else { return Ok(()) };
    if !moved {
        return Err(ReplaceError::Kept(error.to_string()));
    }
    match ops.rename_no_replace(&aside, &target) {
        Ok(()) => Err(ReplaceError::Kept(error.to_string())),
        Err(restore) => Err(ReplaceError::Broken { error: error.to_string(), restore: restore.to_string(), aside: crate::paths::display(&aside) }),
    }
}

/// 지난 교체가 남긴 옛 실행 파일(`pm.old-*.exe`)의 이름.
pub fn old_binary_names(names: &[String]) -> Vec<&String> {
    names.iter().filter(|name| name.starts_with(OLD_BINARY_PREFIX) && name.ends_with(OLD_BINARY_SUFFIX)).collect()
}

/// 옛 실행 파일 지우기 실패를 안내 줄로 넘기는가 — Windows 의 공유 위반·접근 거부(아직 도는 옛 프로세스)만. 지우기는 요청한 일이 아니고
/// 다음 갱신이 다시 지운다.
pub fn old_binary_still_in_use(os: Os, raw_os_error: Option<i32>) -> bool {
    os == Os::Windows && matches!(raw_os_error, Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED))
}

/// 지난 옛 실행 파일들을 지운다(Windows 만 남긴다). 아직 쓰이는 파일은 안내 줄 하나 뒤 남기고, 그 밖 오류는 엔진 오류.
pub fn remove_old_binaries(bin_dir: &Path, os: Os, out: &Out) -> Result<(), PmError> {
    let names = match crate::fs::listed_names(bin_dir) {
        Ok(names) => names,
        Err(FsError::Io { error, .. }) if crate::fs::is_absent(&error) => return Ok(()),
        Err(error) => return Err(PmError::Engine(error.into())),
    };
    for name in old_binary_names(&names) {
        let path = bin_dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if old_binary_still_in_use(os, error.raw_os_error()) => {
                out.line(&format!("  (지난 교체의 {name} 은 아직 쓰이고 있어 다음 갱신 때 지운다)"));
            }
            Err(error) => return Err(PmError::Engine(FsError::io(error, &path).into())),
        }
    }
    Ok(())
}

/// `pm import` 의 실행 파일·판 고정 계획 — 쓰기 전 자리 확인과 남길 받는 곳.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnginePlan {
    pub release: String,
}

/// 계획(쓰기 전): 자리 확인. 받는 곳은 꼴이 맞는 판 고정이 이미 있으면 그 값(다시 설치가 거울 주소를 지우지 않게), 아니면 기본 받는 곳.
pub fn plan_engine(root: &DestRoot) -> Result<EnginePlan, DestError> {
    refuse_unsafe_engine_places(root, Os::CURRENT)?;
    let path = home_path(root.path(), ENGINE_PIN_RELPATH);
    let kept = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).ok().and_then(|text| parse_pin(&text).ok()).map(|pin| pin.release),
        Err(error) if crate::fs::is_absent(&error) => None,
        Err(error) => return Err(DestError::Fs(FsError::io(error, &path))),
    };
    Ok(EnginePlan { release: kept.unwrap_or_else(|| DEFAULT_RELEASE_BASE.to_string()) })
}

/// 쓰기: 지금 실행 파일(`exe`)의 바이트를 실행 파일 자리에 두고, 판 고정(판·커밋 = 지금 정체, 받는 곳 = 계획, `shipped` = 지금 커밋)을 쓴다.
pub fn apply_engine(root: &DestRoot, plan: &EnginePlan, running: &EngineIdentity, exe: &Path) -> Result<(), PmError> {
    refuse_unsafe_engine_places(root, Os::CURRENT).map_err(dest_engine)?;
    let staged = stage_copy(root, Os::CURRENT, exe)?;
    let bin_dir = home_path(root.path(), BIN_DIR_RELPATH);
    let tag = format!("{}-{}", std::process::id(), crate::random::uuid4_hex()?);
    if let Err(error) = place_staged(&RealPlaceOps, Os::CURRENT, &bin_dir, &tag) {
        discard(&staged);
        return Err(PmError::Engine(EngineError::new("OSError", replace_error_text(&error))));
    }
    let pin = EnginePin { version: running.version.clone(), commit: running.commit.clone(), release: plan.release.clone(), shipped: running.commit.clone() };
    write_pin(root, &pin)
}

/// 교체 실패 글(엔진 오류 detail).
pub fn replace_error_text(error: &ReplaceError) -> String {
    match error {
        ReplaceError::Kept(text) => format!("실행 파일을 바꾸지 못했다: {text}"),
        ReplaceError::Broken { error, restore, aside } => format!(
            "실행 파일을 바꾸지 못했고 옛 파일을 되돌리지도 못했다: {error} / 되돌리기: {restore} — 실행 파일 자리가 비었고 옛 파일은 {aside} 에 있다. pm-config.cmd status 로 고정 판을 다시 받는다"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// 기록하는 가짜 연산 — `fail_replace` 면 교체가, `fail_restore` 면 되돌리기(두 번째 이름 바꾸기)가 실패한다.
    struct FakeOps {
        present: bool,
        fail_replace: bool,
        fail_restore: bool,
        calls: RefCell<Vec<String>>,
    }

    impl PlaceOps for FakeOps {
        fn exists(&self, _path: &Path) -> std::io::Result<bool> {
            Ok(self.present)
        }
        fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("rename {} {}", name(from), name(to)));
            if self.fail_restore && name(from).starts_with(OLD_BINARY_PREFIX) {
                return Err(std::io::Error::other("restore failed"));
            }
            Ok(())
        }
        fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError> {
            let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("replace {} {}", name(from), name(to)));
            if self.fail_replace {
                return Err(FsError::io(std::io::Error::other("replace failed"), to));
            }
            Ok(())
        }
    }

    fn fake(present: bool, fail_replace: bool, fail_restore: bool) -> FakeOps {
        FakeOps { present, fail_replace, fail_restore, calls: RefCell::new(Vec::new()) }
    }

    /// Windows 차례(옛 파일 옆으로 → 교체 → 실패면 되돌리기)와 Unix 의 교체 한 번, 옛 파일 이름 고르기와 사용 중 판정.
    #[test]
    fn place_staged_orders_and_rolls_back() {
        let bin = Path::new("/h/.project_manager/bin");
        let ops = fake(true, false, false);
        place_staged(&ops, Os::Windows, bin, "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["rename pm.exe pm.old-7-x.exe", "replace pm.new.exe pm.exe"]);

        let ops = fake(true, true, false);
        assert!(matches!(place_staged(&ops, Os::Windows, bin, "7-x"), Err(ReplaceError::Kept(_))));
        assert_eq!(*ops.calls.borrow(), ["rename pm.exe pm.old-7-x.exe", "replace pm.new.exe pm.exe", "rename pm.old-7-x.exe pm.exe"]);

        let ops = fake(true, true, true);
        let Err(ReplaceError::Broken { aside, .. }) = place_staged(&ops, Os::Windows, bin, "7-x") else { panic!("되돌리기 실패가 아니다") };
        assert!(aside.ends_with("pm.old-7-x.exe"));

        let ops = fake(false, false, false);
        place_staged(&ops, Os::Windows, bin, "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["replace pm.new.exe pm.exe"]);

        // Unix 는 제자리 쓰기 없이 이름 바꾸기 한 번.
        let ops = fake(true, true, false);
        assert!(matches!(place_staged(&ops, Os::Other, bin, "7-x"), Err(ReplaceError::Kept(_))));
        assert_eq!(*ops.calls.borrow(), ["replace pm.new pm"]);

        let names: Vec<String> = ["pm.exe", "pm.old-1-a.exe", "pm.old-2.exe", "pm.old-3", "xpm.old-4.exe"].iter().map(|s| s.to_string()).collect();
        assert_eq!(old_binary_names(&names), ["pm.old-1-a.exe", "pm.old-2.exe"]);
        assert!(old_binary_still_in_use(Os::Windows, Some(32)) && old_binary_still_in_use(Os::Windows, Some(5)));
        assert!(!old_binary_still_in_use(Os::Windows, Some(2)) && !old_binary_still_in_use(Os::Other, Some(32)));
    }

    /// 실제 파일: 확인 전 파일이 실행 파일 자리로 들어가고, 링크·폴더 자리는 쓰기 전에 거절된다.
    #[cfg(unix)]
    #[test]
    fn real_places_and_link_refusals() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::tempdir::TempDir::new();
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let source = dir.path().join("source-pm");
        std::fs::write(&source, b"binary-bytes").unwrap();
        let pinned = DestRoot::pin(&root).unwrap();
        let identity = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let plan = plan_engine(&pinned).unwrap();
        assert_eq!(plan.release, DEFAULT_RELEASE_BASE);
        apply_engine(&pinned, &plan, &identity, &source).unwrap();
        let placed = root.join(".project_manager/bin/pm");
        assert_eq!(std::fs::read(&placed).unwrap(), b"binary-bytes");
        assert_ne!(std::fs::metadata(&placed).unwrap().permissions().mode() & 0o111, 0);
        assert!(!root.join(".project_manager/bin/pm.new").exists());
        let pin = std::fs::read_to_string(root.join(".project_manager/engine.pin")).unwrap();
        assert_eq!(pin, format!("version=v2.0.0\ncommit={0}\nrelease={DEFAULT_RELEASE_BASE}\nshipped={0}\n", "a".repeat(40)));
        // 다시 설치는 판 고정의 받는 곳을 남긴다.
        std::fs::write(root.join(".project_manager/engine.pin"), pin.replace(DEFAULT_RELEASE_BASE, "file:///mirror")).unwrap();
        assert_eq!(plan_engine(&pinned).unwrap().release, "file:///mirror");

        // 링크 자리: 실행 파일, bin 폴더, 판 고정 — 거절, 밖은 그대로.
        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"keep").unwrap();
        for rel in [".project_manager/bin/pm", ".project_manager/engine.pin"] {
            let place = root.join(rel);
            let saved = std::fs::read(&place).unwrap();
            std::fs::remove_file(&place).unwrap();
            std::os::unix::fs::symlink(&outside, &place).unwrap();
            assert!(matches!(plan_engine(&pinned), Err(DestError::Unsafe(_))), "{rel}");
            assert!(apply_engine(&pinned, &EnginePlan { release: String::new() }, &identity, &source).is_err(), "{rel}");
            assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
            std::fs::remove_file(&place).unwrap();
            std::fs::write(&place, saved).unwrap();
        }
        let bin = root.join(".project_manager/bin");
        std::fs::rename(&bin, dir.path().join("bin-real")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("bin-real"), &bin).unwrap();
        assert!(plan_engine(&pinned).is_err());
        assert!(apply_engine(&pinned, &plan, &identity, &source).is_err());
        assert_eq!(std::fs::read(dir.path().join("bin-real/pm")).unwrap(), b"binary-bytes");
    }
}

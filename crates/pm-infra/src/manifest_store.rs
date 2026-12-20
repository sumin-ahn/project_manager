//! engine.manifest 읽기와 항목별 출하 파일 목록 (Python `infra/manifest_store.py` 가운데 문서 검사가 쓰는 부분).
//!
//! 출하 목록은 항목마다 `ls-files` 를 부르지 않고 볼 항목 전부를 조건으로 한 번에 받아(`ShippingListing`, 추적분 1번과
//! 추적분·미추적분 1번) 항목별로 나눈다. 나눈 뒤의 안내 줄(빈 결과 경고, 미추적 수, check-ignore, 출하 0건 오류)은 Python
//! 차례대로 낸다(T-1111 동작 규칙 10). git 저장소가 아니면 `RepoFilesGitError` 로 끝난다(파일 시스템 순회로 대신하지 않음).

use crate::fs::{read_text, FsError};
use crate::git::{run_captured, GitRunner};
use crate::out::Out;
use crate::paths::display;
use crate::repo_files::{list_repo_owned_entries_many, warn_empty_tracked_subtree, RepoFileMode, RepoOwnedEntry, REPO_FILES_GIT};
use pm_core::exit::EngineError;
use pm_core::manifest_rules::{
    dest_relpath_for, empty_shipping_inventory_text, manifest_owner_index, parse_manifest_text, remap_to_dest, source_root_rel,
    ManifestEntry, SKIPPED_SHIPPING_ENTRY_WARNING,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const SYMLINK_INDEX_MODE: &str = "120000";
const GITLINK_INDEX_MODE: &str = "160000";
const REGULAR_INDEX_MODES: [&str; 2] = ["100644", "100755"];
/// `_shippable_tracked_entries` 의 제외 사유(경고 차례).
const SKIP_DELETED: &str = "working tree에서 삭제됨";
const SKIP_SYMLINK: &str = "symlink(링크 의미를 byte-copy 출하하지 않음)";
const SKIP_DIRECTORY: &str = "디렉토리/gitlink(파일 byte-copy 대상 아님)";
const SKIP_IRREGULAR: &str = "일반 파일이 아닌 엔트리";

/// `read_manifest(path)` — 주석·빈 줄을 빼고 엔진 패키지 행을 맨 앞으로(그 밖은 파일 차례). 읽기 실패는 그대로 오류다.
pub fn read_manifest(path: &Path) -> Result<Vec<ManifestEntry>, FsError> {
    Ok(parse_manifest_text(&read_text(path)?))
}

/// 출하 목록 실패 — 사용자 값 문제는 coverage finding 글(`engine.manifest 읽기 실패: …` 의 `…`), 그 밖은 엔진 오류.
#[derive(Debug)]
pub enum ShippingError {
    Finding(String),
    Engine(EngineError),
}

impl From<EngineError> for ShippingError {
    fn from(error: EngineError) -> Self {
        ShippingError::Engine(error)
    }
}

impl From<FsError> for ShippingError {
    fn from(error: FsError) -> Self {
        ShippingError::Engine(error.into())
    }
}

/// `manifest_entry_shipping_inventory` 의 결과 — (기록 경로, 원본 절대 경로)들, 원본 없음, `@target-owned`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shipping {
    pub files: Vec<(String, PathBuf)>,
    pub missing: bool,
    pub target_owned: bool,
}

/// 합집합 열거의 결과 — subtree(읽기 경로)마다 추적분과 추적분·미추적분 목록.
#[derive(Debug, Default)]
pub struct ShippingListing {
    tracked: HashMap<String, Vec<RepoOwnedEntry>>,
    owned: HashMap<String, Vec<RepoOwnedEntry>>,
}

impl ShippingListing {
    /// `subtrees` 를 두 번의 `ls-files` 로 받는다(빈 목록이면 git 을 부르지 않는다).
    pub fn enumerate(git: &dyn GitRunner, root: &Path, subtrees: &[String]) -> Result<ShippingListing, EngineError> {
        let mut unique: Vec<String> = Vec::new();
        for subtree in subtrees {
            if !unique.contains(subtree) {
                unique.push(subtree.clone());
            }
        }
        if unique.is_empty() {
            return Ok(ShippingListing::default());
        }
        let tracked = list_repo_owned_entries_many(git, root, &unique, RepoFileMode::TrackedOnly)?;
        let owned = list_repo_owned_entries_many(git, root, &unique, RepoFileMode::Owned)?;
        Ok(ShippingListing {
            tracked: unique.iter().cloned().zip(tracked).collect(),
            owned: unique.into_iter().zip(owned).collect(),
        })
    }

    fn get(&self, subtree: &str) -> (&[RepoOwnedEntry], &[RepoOwnedEntry]) {
        let tracked = self.tracked.get(subtree).expect("합집합 열거에 넣은 subtree");
        let owned = self.owned.get(subtree).expect("합집합 열거에 넣은 subtree");
        (tracked, owned)
    }
}

/// 경로 하나의 lstat. 없음은 None, 그 밖의 OS 오류는 엔진 오류.
fn lstat(path: &Path) -> Result<Option<std::fs::Metadata>, FsError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FsError::io(error, path)),
    }
}

/// `_is_shippable_regular_file(root, relative, index_mode=)` — 없음은 거짓, 그 밖의 OS 오류는 엔진 오류(T-1111 실패 자리 24).
fn is_shippable_regular_file(root: &Path, relative: &str, index_mode: Option<&str>) -> Result<bool, FsError> {
    if index_mode.is_some_and(|mode| !REGULAR_INDEX_MODES.contains(&mode)) {
        return Ok(false);
    }
    Ok(lstat(&root.join(relative))?.is_some_and(|metadata| metadata.file_type().is_file()))
}

fn warn(out: &Out, text: &str) {
    out.err_line(&format!("{SKIPPED_SHIPPING_ENTRY_WARNING}: {text}"));
}

/// `_shippable_tracked_entries(root, entries)` — 일반 파일만 남기고 제외 사유마다 경고 한 줄.
fn shippable_tracked_entries(root: &Path, entries: &[RepoOwnedEntry], out: &Out) -> Result<Vec<(String, PathBuf)>, FsError> {
    let mut accepted = Vec::new();
    let mut skipped: [(&str, Vec<String>); 4] =
        [(SKIP_DELETED, Vec::new()), (SKIP_SYMLINK, Vec::new()), (SKIP_DIRECTORY, Vec::new()), (SKIP_IRREGULAR, Vec::new())];
    for entry in entries {
        let source = root.join(&entry.path);
        match entry.index_mode.as_deref() {
            Some(SYMLINK_INDEX_MODE) => {
                skipped[1].1.push(entry.path.clone());
                continue;
            }
            Some(GITLINK_INDEX_MODE) => {
                skipped[2].1.push(entry.path.clone());
                continue;
            }
            Some(mode) if !REGULAR_INDEX_MODES.contains(&mode) => {
                skipped[3].1.push(format!("{} (git index mode {mode})", entry.path));
                continue;
            }
            _ => {}
        }
        let Some(metadata) = lstat(&source)? else {
            skipped[0].1.push(entry.path.clone());
            continue;
        };
        let kind = metadata.file_type();
        if kind.is_file() {
            accepted.push((entry.path.clone(), source));
        } else if kind.is_symlink() {
            skipped[1].1.push(entry.path.clone());
        } else if kind.is_dir() {
            skipped[2].1.push(entry.path.clone());
        } else {
            skipped[3].1.push(entry.path.clone());
        }
    }
    for (reason, paths) in skipped {
        if !paths.is_empty() {
            warn(out, &format!("pm-update 출하 tracked 엔트리 {}건 제외 — {reason}: {}", paths.len(), paths.join(", ")));
        }
    }
    Ok(accepted)
}

/// `_shipping_inventory(root, rel)` — 합집합 열거에서 그 항목 몫을 꺼내 안내 줄을 내고, 추적분이 0건이면 출하 0건 오류다.
fn shipping_inventory(git: &dyn GitRunner, root: &Path, rel: &str, listed: &ShippingListing, out: &Out)
    -> Result<Vec<RepoOwnedEntry>, ShippingError> {
    let (tracked, owned) = listed.get(rel);
    if tracked.is_empty() {
        warn_empty_tracked_subtree(root, rel, out)?;
    }
    let mut untracked = 0usize;
    for entry in owned {
        if !tracked.iter().any(|known| known.path == entry.path) && is_shippable_regular_file(root, &entry.path, None)? {
            untracked += 1;
        }
    }
    if untracked > 0 {
        out.err_line(&format!("pm-update: untracked {untracked}건 제외 — git add 후 전파됨 (subtree={rel})"));
    }
    if tracked.is_empty() && crate::fs::is_file(&root.join(rel))? {
        let (ignored_rc, _) = run_captured(git, root, &["check-ignore", "--quiet", "--", rel], &REPO_FILES_GIT)
            .map_err(EngineError::from)?;
        if ignored_rc == 0 {
            out.err_line(&format!(
                "pm-update: manifest 선언 단일 파일이 source에서 gitignore되어 출하되지 않음: {rel} — ignore 규칙을 제거하고 git add 하라"
            ));
        }
    }
    if tracked.is_empty() {
        return Err(ShippingError::Finding(empty_shipping_inventory_text(&display(root), rel, false)));
    }
    Ok(tracked.to_vec())
}

/// `_iter_files` 가 git 으로 열거하는 경로인가(링크가 아니고 폴더나 파일). 링크면 None 이 아니라 거짓이고 경고는 차례에 낸다.
pub fn listed_by_git(root: &Path, rel: &str) -> Result<bool, FsError> {
    let path = root.join(rel);
    Ok(match lstat(&path)? {
        None => false,
        Some(metadata) if metadata.file_type().is_symlink() => false,
        Some(_) => crate::fs::is_dir(&path)? || crate::fs::is_file(&path)?,
    })
}

/// `_iter_files(root, rel)` — (repo 기준 relpath, 원본 경로)들.
fn iter_files(git: &dyn GitRunner, root: &Path, rel: &str, listed: &ShippingListing, out: &Out)
    -> Result<Vec<(String, PathBuf)>, ShippingError> {
    let src = root.join(rel);
    if lstat(&src)?.is_some_and(|metadata| metadata.file_type().is_symlink()) {
        warn(out, &format!("pm-update 출하 manifest 엔트리 제외 — symlink 의미를 byte-copy 출하하지 않음: {rel}"));
        return Ok(Vec::new());
    }
    if crate::fs::is_dir(&src)? || crate::fs::is_file(&src)? {
        let tracked = shipping_inventory(git, root, rel, listed, out)?;
        return Ok(shippable_tracked_entries(root, &tracked, out)?);
    }
    Ok(Vec::new())
}

/// `_is_board_separated(dest_root)` — `<dest>/.project_manager/board/tickets` 가 폴더인가.
pub fn is_board_separated(dest_root: &Path) -> Result<bool, FsError> {
    crate::fs::is_dir(&dest_root.join(".project_manager").join("board").join("tickets"))
}

/// `manifest_entry_shipping_inventory(source_root, manifest, entry_index, dest_root)` — 항목 하나의 출하 목록. git 열거는
/// `listed`(합집합 열거)에서 꺼낸다.
pub fn manifest_entry_shipping_inventory(
    git: &dyn GitRunner,
    out: &Out,
    source_root: &Path,
    manifest: &[ManifestEntry],
    index: usize,
    dest_root: &Path,
    listed: &ShippingListing,
) -> Result<Shipping, ShippingError> {
    let entry = &manifest[index];
    let source_rel = source_root_rel(entry);
    let target_owned = entry.target_owned;
    if !strict_exists(&source_root.join(source_rel))? {
        return Ok(Shipping { files: Vec::new(), missing: true, target_owned });
    }
    let board_separated = is_board_separated(dest_root)?;
    let mut files = Vec::new();
    for (shipped, source) in iter_files(git, source_root, source_rel, listed, out)? {
        let shipped = remap_to_dest(&shipped, source_rel, &entry.path);
        let shipped = dest_relpath_for(&shipped, board_separated);
        if manifest_owner_index(manifest, &shipped, board_separated) != Some(index) {
            continue;
        }
        files.push((shipped, source));
    }
    Ok(Shipping { files, missing: false, target_owned })
}

/// 엄격한 `Path.exists()`(링크를 따라간다) — 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
pub fn strict_exists(path: &Path) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if crate::fs::is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freshness_lint::testkit::Kit;
    use crate::git::scripted::{ok, ScriptedGit};
    use pm_pycompat::pyfmt::py_strip;

    /// board 를 나눈 홈은 `.project_manager/board/tickets` 폴더가 있는 홈이다. 폴더가 없거나 `board/` 만 있으면 나누지 않은 홈이다(Python
    /// `test_is_board_separated_false_when_no_board_dir`, `test_is_board_separated_true_when_board_tickets_dir`,
    /// `test_is_board_separated_ignores_bare_board_without_tickets`).
    #[test]
    fn is_board_separated_needs_the_tickets_folder() {
        let dir = crate::tempdir::TempDir::new();
        let root = dir.path();
        assert!(!is_board_separated(root).unwrap());
        std::fs::create_dir_all(root.join(".project_manager").join("board")).unwrap();
        assert!(!is_board_separated(root).unwrap());
        std::fs::create_dir_all(root.join(".project_manager").join("board").join("tickets")).unwrap();
        assert!(is_board_separated(root).unwrap());
    }

    /// Python `_iter_files(root, rel)`: git 이 열거하는 항목이면 합집합 열거를 먼저 받는다(부르는 쪽 `engine_tool_paths` 와 같은 차례).
    fn files(kit: &Kit, git: &dyn GitRunner, root: &Path, rel: &str) -> Result<Vec<String>, ShippingError> {
        let listed = if listed_by_git(root, rel).unwrap() {
            ShippingListing::enumerate(git, root, &[rel.to_string()]).unwrap()
        } else {
            ShippingListing::default()
        };
        Ok(iter_files(git, root, rel, &listed, &kit.out)?.into_iter().map(|(relative, _)| relative).collect())
    }

    fn real(kit: &Kit, rel: &str) -> Result<Vec<String>, ShippingError> {
        let git = kit.git();
        files(kit, &git, kit.root(), rel)
    }

    fn finding(result: Result<Vec<String>, ShippingError>) -> String {
        match result {
            Err(ShippingError::Finding(text)) => text,
            other => panic!("출하 0건 finding 이 아님: {other:?}"),
        }
    }

    /// Python `test_pm_update.py::test_shipping_inventory_guard_covers_both_silent_repo_files_shapes` — git 저장소 원본에서 출하 항목
    /// 자리가 빈 폴더이거나 아예 없으면 둘 다 그 항목의 출하 목록 판정이 출하 0건 finding 으로 멈추고, 경고 줄 없이 그 판정 하나로
    /// 끝난다(Python 시험처럼 항목 몫 판정 `shipping_inventory` 를 바로 부른다).
    #[test]
    fn empty_or_absent_subtree_is_an_empty_inventory_finding() {
        for empty_dir in [true, false] {
            let kit = Kit::new();
            if empty_dir {
                std::fs::create_dir_all(kit.root().join("ship")).unwrap();
            }
            let git = kit.git();
            let listed = ShippingListing::enumerate(&git, kit.root(), &["ship".to_string()]).unwrap();
            let text = match shipping_inventory(&git, kit.root(), "ship", &listed, &kit.out) {
                Err(ShippingError::Finding(text)) => text,
                other => panic!("{empty_dir}: 출하 0건 finding 이 아님: {other:?}"),
            };
            assert!(text.contains("pm-update 출하 인벤토리가 0건임") && text.contains("subtree='ship'"), "{empty_dir}: {text}");
            assert_eq!(kit.stderr(), "", "{empty_dir}");
        }
    }

    #[test]
    fn pm_update_directory_shipping_uses_tracked_only() {
        let kit = Kit::new();
        kit.write("engine/tracked.py", "tracked\n");
        kit.write("engine/machine.local", "local\n");
        kit.sh(kit.root(), &["add", "engine/tracked.py"]);
        assert_eq!(real(&kit, "engine").unwrap(), ["engine/tracked.py"]);
    }

    #[test]
    fn pm_update_nested_checkout_keeps_git_ignore_guarantee() {
        let kit = Kit::new();
        kit.write(".gitignore", "vendor/framework/engine/machine.local\n");
        kit.write("vendor/framework/engine/tracked.py", "tracked\n");
        kit.write("vendor/framework/engine/machine.local", "machine\n");
        kit.sh(kit.root(), &["add", ".gitignore", "vendor/framework/engine/tracked.py"]);
        let git = kit.git();
        let framework = kit.root().join("vendor/framework");
        assert_eq!(files(&kit, &git, &framework, "engine").unwrap(), ["engine/tracked.py"]);
    }

    /// 바꿔 옮김: git 이 저장소 아님(rc 128)을 내면 파일 순회로 대신하지 않고 `RepoFilesGitError` 엔진 오류다.
    #[test]
    fn pm_update_non_git_directory_rc128_warns_and_falls_back() {
        let kit = Kit::bare();
        kit.write("source/ship/fallback.txt", "fallback\n");
        let source = kit.root().join("source");
        let git = ScriptedGit::new()
            .answer(&["ls-files", "-z", "--stage", "--cached", "--", ":(literal)ship"], || ok(128, "", "fatal: not a git repository"));
        let error = ShippingListing::enumerate(&git, &source, &["ship".to_string()]).unwrap_err();
        assert_eq!(error.kind, "RepoFilesGitError");
        assert!(error.detail.contains("tracked_only") && error.detail.contains("rc=128"), "{error:?}");
    }

    #[test]
    fn pm_update_skips_deleted_tracked_entry_loudly() {
        let kit = Kit::new();
        let deleted = kit.write("ship/deleted.txt", "tracked\n");
        kit.write("ship/keep.txt", "keep\n");
        kit.sh(kit.root(), &["add", "ship/deleted.txt"]);
        std::fs::remove_file(deleted).unwrap();
        assert_eq!(real(&kit, "ship").unwrap(), Vec::<String>::new());
        let stderr = kit.stderr();
        assert!(stderr.contains("working tree에서 삭제됨") && stderr.contains("ship/deleted.txt"), "{stderr}");
    }

    #[test]
    fn pm_update_skips_nonregular_index_mode_without_symlink_permission() {
        for (mode, fragment) in [("120000", "symlink"), ("160000", "gitlink")] {
            let kit = Kit::new();
            let rel = format!("ship/mode-{mode}");
            kit.write(&rel, "materialized as a regular file\n");
            let blob = py_strip(&kit.sh(kit.root(), &["hash-object", "-w", &rel])).to_string();
            kit.sh(kit.root(), &["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{rel}")]);
            assert!(std::fs::symlink_metadata(kit.root().join(&rel)).unwrap().file_type().is_file());
            assert_eq!(real(&kit, "ship").unwrap(), Vec::<String>::new(), "{mode}");
            assert!(kit.stderr().contains(fragment), "{mode}: {}", kit.stderr());
        }
    }

    #[cfg(unix)]
    #[test]
    fn pm_update_skips_tracked_directory_symlink_loudly() {
        let kit = Kit::new();
        let outside = kit.dir.path().join("outside");
        crate::freshness_lint::testkit::write_file(&outside.join("payload.txt"), "outside\n");
        std::fs::create_dir_all(kit.root().join("ship")).unwrap();
        std::os::unix::fs::symlink(&outside, kit.root().join("ship/directory-link")).unwrap();
        kit.sh(kit.root(), &["add", "ship/directory-link"]);
        assert_eq!(real(&kit, "ship").unwrap(), Vec::<String>::new());
        let stderr = kit.stderr();
        assert!(stderr.contains("symlink") && stderr.contains("ship/directory-link"), "{stderr}");
    }

    #[cfg(unix)]
    #[test]
    fn pm_update_skips_manifest_entry_that_is_itself_symlink() {
        let kit = Kit::new();
        let target = kit.write("target.txt", "payload\n");
        std::os::unix::fs::symlink(target, kit.root().join("manifest-link.txt")).unwrap();
        assert_eq!(files(&kit, &ScriptedGit::new(), kit.root(), "manifest-link.txt").unwrap(), Vec::<String>::new());
        let stderr = kit.stderr();
        assert!(stderr.contains("manifest 엔트리 제외") && stderr.contains("manifest-link.txt"), "{stderr}");
    }

    #[test]
    fn pm_update_reports_untracked_exclusion_count() {
        let kit = Kit::new();
        kit.write("ship/tracked.txt", "tracked\n");
        kit.write("ship/untracked.txt", "local\n");
        kit.sh(kit.root(), &["add", "ship/tracked.txt"]);
        assert_eq!(real(&kit, "ship").unwrap(), ["ship/tracked.txt"]);
        assert!(kit.stderr().contains("pm-update: untracked 1건 제외 — git add 후 전파됨"), "{}", kit.stderr());
    }

    #[test]
    fn pm_update_untracked_single_file_manifest_entry_is_not_shipped() {
        let kit = Kit::new();
        kit.write("ship/single.txt", "machine\n");
        let text = finding(real(&kit, "ship/single.txt"));
        assert!(text.contains("pm-update 출하 인벤토리가 0건임") && text.contains("subtree='ship/single.txt'"), "{text}");
        assert!(kit.stderr().contains("pm-update: untracked 1건 제외 — git add 후 전파됨"));
    }

    #[test]
    fn pm_update_ignored_single_file_manifest_entry_is_not_shipped_loudly() {
        let kit = Kit::new();
        kit.write(".gitignore", "ship/machine.local\n");
        kit.write("ship/machine.local", "machine\n");
        kit.sh(kit.root(), &["add", ".gitignore"]);
        let text = finding(real(&kit, "ship/machine.local"));
        assert!(text.contains("pm-update 출하 인벤토리가 0건임") && text.contains("subtree='ship/machine.local'"), "{text}");
        assert!(kit.stderr().contains("manifest 선언 단일 파일이 source에서 gitignore되어 출하되지 않음: ship/machine.local"));
    }

    #[cfg(unix)]
    #[test]
    fn pm_update_untracked_count_excludes_unshippable_symlink() {
        let kit = Kit::new();
        let outside = crate::freshness_lint::testkit::write_file(&kit.dir.path().join("outside.txt"), "outside\n");
        kit.write("ship/tracked.txt", "tracked\n");
        kit.write("ship/regular.txt", "regular\n");
        std::os::unix::fs::symlink(outside, kit.root().join("ship/untracked-link")).unwrap();
        kit.sh(kit.root(), &["add", "ship/tracked.txt"]);
        assert_eq!(real(&kit, "ship").unwrap(), ["ship/tracked.txt"]);
        assert!(kit.stderr().contains("pm-update: untracked 1건 제외 — git add 후 전파됨"), "{}", kit.stderr());
    }

    /// 열거에 없는 경로(manifest 항목이 가리키는 원본이 없음)는 git 을 부르지 않고 빈 목록이다.
    #[test]
    fn missing_entry_is_empty_without_git() {
        let kit = Kit::bare();
        assert_eq!(files(&kit, &ScriptedGit::new(), kit.root(), "nowhere").unwrap(), Vec::<String>::new());
    }
}

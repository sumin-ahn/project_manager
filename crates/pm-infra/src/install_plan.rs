//! 설치 복사 계획 (Python `app/install_plan.py`). 계획은 홈에 쓰지 않는다(백업 폴더 `.gitignore` 도). 출하 파일은 실행 파일 안
//! 바이트다(사용자 결정 U1 권고안 A 가정).
//!
//! 막는 자리(조상 링크·조상 파일, 출하 파일 자리의 링크·폴더·일반 파일 아님, 백업 자리 조상)는 모두 계획에서 거절한다(첫 쓰기
//! 전). 출하 파일 자리의 링크는 Python 판이 링크 자체를 백업하고 바꾸던 것을 거절로 바꾼 것이다(K2).

use crate::install_files::{check_ancestor_safe, place_kind, refuse_unwritable_place, CopyAction, DestError, DestRoot, LeafKind};
use crate::out::Out;
use crate::shipped::{self, ShippedError, ShippedFile};
use pm_core::install_rules::{is_render_managed, shared_path_source, Weight, SHARED_ADAPTER_PATHS};
use pm_core::manifest_rules::{path_owned_by, MergedManifest};
use pm_core::shipped_rules::{TEMPLATES_DIR, TEMPLATE_MANIFEST_REL};
use std::collections::{BTreeMap, BTreeSet};

/// 판 하나의 출하 파일(판 이름, (대상 상대 경로, 출하 파일)들, 열거 차례).
pub type TreeFiles = (&'static str, Vec<(String, ShippedFile)>);

/// 계획의 선택 — 백업 뿌리(홈 상대, `None` 이면 백업 없음), git 안전 집합, 그대로 두는 경로, 범위 거르개.
pub struct PlanOptions<'a> {
    pub backup_root_rel: Option<&'a str>,
    pub git_safe: &'a BTreeSet<String>,
    pub skip_existing: &'a BTreeSet<String>,
    pub include: Option<&'a dyn Fn(&str) -> bool>,
}

/// 깔 판들(등록 차례)의 출하 파일 — `_iter_source_files(template_root, weight)` 를 판마다. 함께 읽는 자리(`SHARED_ADAPTER_PATHS`)의 파일은
/// 깔린 뒤의 하네스 전체(`harnesses`)로 정한 원본 하네스 판의 것이다.
pub fn tree_files(trees: &[&'static str], harnesses: &[&str], weight: Weight) -> Result<Vec<TreeFiles>, ShippedError> {
    let mut found = Vec::new();
    for tree in trees {
        let mut files = shipped::template_files(tree, weight)?;
        for (path, _) in SHARED_ADAPTER_PATHS {
            let Some(source) = shared_path_source(path, harnesses) else { continue };
            let originals: BTreeMap<String, ShippedFile> = shipped::template_files(shipped::template_dirs(&[source])?[0], weight)?.into_iter().collect();
            for (rel, file) in files.iter_mut().filter(|(rel, _)| path_owned_by(rel, &[path])) {
                *file = originals.get(rel).copied().unwrap_or(*file);
            }
        }
        found.push((*tree, files));
    }
    Ok(found)
}

/// 고른 판 manifest 들의 항목 경로 합집합(`\` 를 `/` 로) — 재설치가 덮는 파일의 소유 판정.
pub fn owned_manifest_paths(trees: &[&str]) -> Result<BTreeSet<String>, ShippedError> {
    let mut owned = BTreeSet::new();
    for tree in trees {
        owned.extend(shipped::template_manifest(tree)?.into_iter().map(|entry| entry.path.replace('\\', "/")));
    }
    Ok(owned)
}

fn included(options_include: Option<&dyn Fn(&str) -> bool>, rel: &str) -> bool {
    options_include.is_none_or(|include| include(rel))
}

/// `plan_copy` — 판마다(등록 차례) 파일마다(열거 차례) 복사 액션을 만든다. 앞 판에 같은 경로가 있으면 바이트가 같거나 판
/// manifest 면 조용히, 다르면 경고 한 줄 뒤 건너뛴다.
pub fn plan_copy(root: &DestRoot, trees: &[TreeFiles], options: &PlanOptions, out: &Out) -> Result<Vec<CopyAction>, DestError> {
    plan_copy_at(root.path(), trees, options, out)
}

/// `plan_copy` 를 고정한 뿌리 없이 경로로 — 아직 만들지 않은 `--new` 대상(R6-05, 계획은 대상 폴더를 만들지 않는다). 자리 판정은
/// 경로 기준(`place_kind`·`check_ancestor_safe`)이라 없는 대상은 모두 새 파일이다. 쓰기는 대상을 만든 뒤 고정한 뿌리로 한다.
pub fn plan_copy_at(root_path: &std::path::Path, trees: &[TreeFiles], options: &PlanOptions, out: &Out) -> Result<Vec<CopyAction>, DestError> {
    let mut seen: BTreeMap<String, (ShippedFile, &'static str)> = BTreeMap::new();
    let mut checked = BTreeSet::new();
    let mut actions = Vec::new();
    for (tree, files) in trees {
        for (rel, file) in files {
            let source = *file;
            if !included(options.include, rel) {
                continue;
            }
            if let Some((previous, previous_tree)) = seen.get(rel) {
                if previous.bytes != source.bytes && rel != TEMPLATE_MANIFEST_REL {
                    out.err_line(&format!(
                        "경고: 선택 트리 중복 relpath 내용 불일치 — '{rel}' 는 registry 정규 순서상 첫 트리 '{previous_tree}' 것을 우선함. 후순위 트리: '{tree}'."
                    ));
                }
                continue;
            }
            seen.insert(rel.clone(), (source, tree));
            let kind = place_kind(root_path, rel)?;
            if options.skip_existing.contains(rel) && kind.is_some() {
                continue;
            }
            check_ancestor_safe(root_path, rel, &mut checked)?;
            refuse_unwritable_place(root_path, rel, kind)?;
            let existed = kind == Some(LeafKind::Regular);
            let mut backup_rel = None;
            let mut git_safe_skip = false;
            if let (Some(backup_root), true) = (options.backup_root_rel, existed) {
                if options.git_safe.contains(rel) {
                    git_safe_skip = true;
                } else {
                    let backup = format!("{backup_root}/{rel}");
                    check_ancestor_safe(root_path, &backup, &mut checked)?;
                    backup_rel = Some(backup);
                }
            }
            actions.push(CopyAction { rel: rel.clone(), tree, source, backup_rel, existed, git_safe_skip });
        }
    }
    Ok(actions)
}

/// 출하 파일 키의 판 이름(`templates/<판>/…`).
fn key_tree(key: &'static str) -> &'static str {
    key.strip_prefix(TEMPLATES_DIR).and_then(|rest| rest.strip_prefix('/')).and_then(|rest| rest.split('/').next()).unwrap_or(key)
}

/// `instance_owned_existing` — 재설치가 그대로 두는 기존 파일(판 manifest 가 소유하지 않는 출하 파일 가운데 대상에 무엇이든
/// 있는 것)과, 그 가운데 이전 설치가 깐 것이 아니고 링크이거나 출하본과 다른 것 → 그 출하본의 판 이름.
/// 파일마다 자리를 보기 전에 조상을 보아 조상 링크·조상 파일은 `plan_copy` 와 같은 조상 충돌로 거절한다(읽기는 성분마다 링크를
/// 따라가지 않으므로 조상 링크 너머를 읽지 않는다).
pub fn instance_owned_existing(
    root: &DestRoot,
    trees: &[TreeFiles],
    owned: &BTreeSet<String>,
    include: Option<&dyn Fn(&str) -> bool>,
    laid: &BTreeSet<String>,
) -> Result<(BTreeSet<String>, BTreeMap<String, &'static str>), DestError> {
    let mut kept = BTreeSet::new();
    let mut lacking = BTreeMap::new();
    let mut checked = BTreeSet::new();
    for (_, files) in trees {
        for (rel, file) in files {
            if kept.contains(rel) || !included(include, rel) || is_render_managed(rel, owned) {
                continue;
            }
            check_ancestor_safe(root.path(), rel, &mut checked)?;
            let Some(kind) = place_kind(root.path(), rel)? else { continue };
            kept.insert(rel.clone());
            if laid.contains(rel) {
                continue;
            }
            let differs = match kind {
                LeafKind::Regular => crate::install_files::read_dest_bytes(root, rel)? != file.bytes,
                LeafKind::Link | LeafKind::Directory | LeafKind::Other => true,
            };
            if differs {
                lacking.insert(rel.clone(), key_tree(file.key));
            }
        }
    }
    Ok((kept, lacking))
}

/// `describe_kept` — 그대로 두는 기존 파일의 계획 줄.
pub fn describe_kept(rel: &str) -> String {
    format!("  [keep] {rel}")
}

/// `_prepare_selected_manifest_union` — 판이 둘 이상이면 manifest 합집합(복사 전에 실패를 본다), 하나면 None.
pub fn prepare_selected_manifest_union(trees: &[&str]) -> Result<Option<MergedManifest>, ShippedError> {
    if trees.len() < 2 {
        return Ok(None);
    }
    shipped::merge_template_manifests(trees).map(Some)
}

/// `_warn_selected_manifest_union_conflicts` — 합집합의 표시·`@source` 충돌만 표준 오류 한 줄로.
pub fn warn_selected_manifest_union_conflicts(merged: Option<&MergedManifest>, out: &Out) {
    let Some(merged) = merged.filter(|merged| !merged.conflicts.is_empty()) else { return };
    out.err_line(&format!(
        "경고: 선택 manifest 중복 경로의 marker/@source 불일치 — registry 정규 순서상 첫 하네스별 판을 우선함 ({}건): {}",
        merged.conflicts.len(),
        merged.conflicts.join(", ")
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::Memory;
    use crate::install_files::shown_path;
    use crate::out::{Encoding, Sink};
    use crate::tempdir::TempDir;
    use pm_core::install_rules::{is_notation_fallback_scope, INSTANCE_SHARED_WIKI_PREFIX};
    use pm_core::render_rules::SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR;
    use pm_core::shipped_rules::template_dirs as registered_template_dirs;

    fn shipped(key: &'static str, bytes: &'static [u8]) -> ShippedFile {
        ShippedFile { key, bytes, sha256: "", executable: false }
    }

    /// 표준 출력은 버리고 표준 오류를 받는 출력기.
    fn captured() -> (Out, Memory) {
        let memory = Memory::default();
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
        (Out::new(sink(Box::new(std::io::sink())), sink(Box::new(memory.clone()))), memory)
    }

    fn home(d: &TempDir) -> std::path::PathBuf {
        let home = d.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[cfg(unix)]
    fn snapshot(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(folder) = stack.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let metadata = std::fs::symlink_metadata(&path).unwrap();
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                if metadata.is_dir() {
                    stack.push(path);
                    out.push((rel, Vec::new()));
                } else if metadata.is_file() {
                    out.push((rel, std::fs::read(&path).unwrap()));
                } else {
                    out.push((rel, b"<link>".to_vec()));
                }
            }
        }
        out.sort();
        out
    }

    fn options<'a>(backup: Option<&'a str>, git_safe: &'a BTreeSet<String>, skip: &'a BTreeSet<String>) -> PlanOptions<'a> {
        PlanOptions { backup_root_rel: backup, git_safe, skip_existing: skip, include: None }
    }

    const BACKUP_ROOT: &str = ".pm_import_backups/2026-12-10";

    /// 거절 다섯(파일 자리 폴더, 조상 링크, 조상 파일, 백업 자리 조상 파일, 출하 파일 자리 링크)은 홈 트리를 바꾸지 않고 백업 폴더
    /// 무시 파일도 쓰지 않는다(설계 표 5.6, Python `test_symlink_conflict_always_backed_up_even_if_tracked` 를 거절로 바꿔 옮김).
    #[cfg(unix)]
    #[test]
    fn plan_refusals_leave_the_tree_untouched() {
        let d = TempDir::new();
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let empty = BTreeSet::new();
        let cases: [(&str, &str, &str); 5] = [
            ("file-vs-dir", "wiki/a.md", "FileVsDirConflict"),
            ("ancestor-link", "wiki/a.md", "AncestorConflict"),
            ("ancestor-file", "wiki/a.md", "AncestorConflict"),
            ("backup-ancestor", "b.md", "AncestorConflict"),
            ("dest-link", "b.md", "UnsafeDestPathError"),
        ];
        for (name, rel, kind) in cases {
            let home = d.path().join(name);
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("b.md"), "user\n").unwrap();
            match name {
                "file-vs-dir" => std::fs::create_dir_all(home.join("wiki/a.md")).unwrap(),
                "ancestor-link" => std::os::unix::fs::symlink(&outside, home.join("wiki")).unwrap(),
                "ancestor-file" => std::fs::write(home.join("wiki"), "x").unwrap(),
                "backup-ancestor" => std::fs::write(home.join(".pm_import_backups"), "x").unwrap(),
                _ => {
                    std::fs::remove_file(home.join("b.md")).unwrap();
                    std::os::unix::fs::symlink(outside.join("b.md"), home.join("b.md")).unwrap();
                }
            }
            let before = snapshot(&home);
            let root = DestRoot::pin(&home).unwrap();
            let trees = vec![("claude_code", vec![(rel.to_string(), shipped("templates/claude_code/x", b"shipped\n"))])];
            let (out, err) = captured();
            let error = plan_copy(&root, &trees, &options(Some(BACKUP_ROOT), &empty, &empty), &out).unwrap_err();
            assert_eq!(error.type_name(), kind, "{name}: {error}");
            assert_eq!(snapshot(&home), before, "{name}");
            assert!(err.text().is_empty(), "{name}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{name}");
        }
    }

    /// git 안전 파일은 백업 없이, 바뀐·추적 안 된 파일은 백업 자리를 받는다. 새 파일은 백업이 없다(Python
    /// `test_git_safe_tracked_clean_skips_backup`, `test_git_dirty_file_gets_central_backup`). 계획 줄은 순번 자리와 lite 이름을 보인다.
    #[test]
    fn plan_backs_up_only_files_git_cannot_restore() {
        let d = TempDir::new();
        let home = home(&d);
        std::fs::write(home.join("safe.md"), "s").unwrap();
        std::fs::write(home.join("dirty.md"), "d").unwrap();
        std::fs::create_dir_all(home.join(".pm_import_backups/2026-12-10")).unwrap();
        std::fs::write(home.join(".pm_import_backups/2026-12-10/dirty.md"), "older").unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let git_safe: BTreeSet<String> = ["safe.md".to_string()].into();
        let empty = BTreeSet::new();
        let trees = vec![(
            "claude_code",
            vec![
                ("safe.md".to_string(), shipped("templates/claude_code/safe.md", b"new")),
                ("dirty.md".to_string(), shipped("templates/claude_code/dirty.md", b"new")),
                ("CLAUDE.md".to_string(), shipped("templates/claude_code/CLAUDE.lite.md", b"lite")),
            ],
        )];
        let (out, _) = captured();
        let plan = plan_copy(&root, &trees, &options(Some(BACKUP_ROOT), &git_safe, &empty), &out).unwrap();
        assert_eq!(plan.len(), 3);
        assert!(plan[0].existed && plan[0].git_safe_skip && plan[0].backup_rel.is_none());
        assert_eq!(plan[1].backup_rel.as_deref(), Some(".pm_import_backups/2026-12-10/dirty.md"));
        assert!(!plan[2].existed && plan[2].backup_rel.is_none());
        let lines: Vec<String> = plan.iter().map(|action| action.describe(&home).unwrap()).collect();
        assert_eq!(lines[0], format!("  [copy · git-safe] {}", shown_path(&home, "safe.md")));
        assert_eq!(lines[1], format!("  [backup+copy] {}  (→ .pm_import_backups/2026-12-10/dirty.md.1)", shown_path(&home, "dirty.md")));
        assert_eq!(lines[2], format!("  [copy] {}  (CLAUDE.lite.md → CLAUDE.md, lite)", shown_path(&home, "CLAUDE.md")));
        let (out, _) = captured();
        let fresh = plan_copy(&root, &trees, &options(None, &empty, &empty), &out).unwrap();
        assert!(fresh.iter().all(|action| action.backup_rel.is_none() && !action.git_safe_skip));
    }

    /// 앞 판과 같은 경로는 바이트가 같거나 판 manifest 면 조용히, 다르면 경고 한 줄 뒤 앞 판 것을 쓴다. 겹치지 않는 manifest 합집합은
    /// 경고가 없다(Python `test_selected_manifest_union_disjoint_paths_are_warning_silent`). 그대로 두는 경로는 계획에 없다.
    #[test]
    fn duplicate_paths_warn_only_when_bytes_differ() {
        let d = TempDir::new();
        let home = home(&d);
        std::fs::write(home.join("kept.md"), "mine").unwrap();
        let root = DestRoot::pin(&home).unwrap();
        let first = vec![
            ("same.md".to_string(), shipped("templates/opencode/same.md", b"x")),
            ("diff.md".to_string(), shipped("templates/opencode/diff.md", b"a")),
            (TEMPLATE_MANIFEST_REL.to_string(), shipped("templates/opencode/m", b"m1")),
            ("kept.md".to_string(), shipped("templates/opencode/kept.md", b"k")),
        ];
        let second = vec![
            ("same.md".to_string(), shipped("templates/codex/same.md", b"x")),
            ("diff.md".to_string(), shipped("templates/codex/diff.md", b"b")),
            (TEMPLATE_MANIFEST_REL.to_string(), shipped("templates/codex/m", b"m2")),
        ];
        let trees = vec![("opencode", first), ("codex", second)];
        let empty = BTreeSet::new();
        let skip: BTreeSet<String> = ["kept.md".to_string()].into();
        let (out, err) = captured();
        let plan = plan_copy(&root, &trees, &options(Some(BACKUP_ROOT), &empty, &skip), &out).unwrap();
        assert_eq!(plan.iter().map(|action| (action.rel.as_str(), action.tree)).collect::<Vec<_>>(), [
            ("same.md", "opencode"),
            ("diff.md", "opencode"),
            (TEMPLATE_MANIFEST_REL, "opencode")
        ]);
        assert_eq!(
            err.text(),
            "경고: 선택 트리 중복 relpath 내용 불일치 — 'diff.md' 는 registry 정규 순서상 첫 트리 'opencode' 것을 우선함. 후순위 트리: 'codex'.\n"
        );
        let (out, err) = captured();
        let merged = prepare_selected_manifest_union(&["opencode", "codex"]).unwrap();
        warn_selected_manifest_union_conflicts(merged.as_ref(), &out);
        warn_selected_manifest_union_conflicts(None, &out);
        assert_eq!(err.text(), "");
        assert!(prepare_selected_manifest_union(&["codex"]).unwrap().is_none());
        let conflicting = MergedManifest { entries: Vec::new(), text: String::new(), conflicts: vec!["a".into(), "b".into()] };
        warn_selected_manifest_union_conflicts(Some(&conflicting), &out);
        assert_eq!(err.text(), "경고: 선택 manifest 중복 경로의 marker/@source 불일치 — registry 정규 순서상 첫 하네스별 판을 우선함 (2건): a, b\n");
    }

    /// 재설치가 그대로 두는 파일과 출하본이 없는 파일(링크·다른 바이트), 이전 설치가 깐 것은 뺀다. manifest 가 소유한
    /// 경로는 그대로 두지 않는다.
    #[cfg(unix)]
    #[test]
    fn instance_owned_existing_keeps_unowned_and_reports_differing() {
        let d = TempDir::new();
        let home = home(&d);
        for (rel, text) in [("same.md", "s"), ("diff.md", "mine"), ("laid.md", "filled"), ("owned/a.md", "o")] {
            std::fs::create_dir_all(home.join(rel).parent().unwrap()).unwrap();
            std::fs::write(home.join(rel), text).unwrap();
        }
        std::os::unix::fs::symlink(d.path().join("nowhere"), home.join("link.md")).unwrap();
        std::fs::create_dir(home.join("dir.md")).unwrap();
        let files = vec![
            ("same.md".to_string(), shipped("templates/claude_code/same.md", b"s")),
            ("diff.md".to_string(), shipped("templates/claude_code/diff.md", b"shipped")),
            ("laid.md".to_string(), shipped("templates/claude_code/laid.md", b"t")),
            ("owned/a.md".to_string(), shipped("templates/claude_code/owned/a.md", b"z")),
            ("link.md".to_string(), shipped("templates/claude_code/link.md", b"l")),
            ("dir.md".to_string(), shipped("templates/claude_code/dir.md", b"d")),
            ("absent.md".to_string(), shipped("templates/claude_code/absent.md", b"a")),
        ];
        let owned: BTreeSet<String> = ["owned".to_string()].into();
        let laid: BTreeSet<String> = ["laid.md".to_string()].into();
        let root = DestRoot::pin(&home).unwrap();
        let (kept, lacking) = instance_owned_existing(&root, &[("claude_code", files)], &owned, None, &laid).unwrap();
        assert_eq!(kept, ["same.md", "diff.md", "laid.md", "link.md", "dir.md"].map(String::from).into());
        assert_eq!(lacking, [("diff.md", "claude_code"), ("dir.md", "claude_code"), ("link.md", "claude_code")].map(|(r, t)| (r.to_string(), t)).into());
        assert_eq!(describe_kept("CLAUDE.md"), "  [keep] CLAUDE.md");
    }

    /// 중간 폴더가 홈 밖 폴더 링크이고 그 안에 manifest 가 소유하지 않는 출하 파일이 있어도 `plan_copy` 와 같은 조상 충돌로 거절하고
    /// 밖 폴더를 바꾸지 않는다(리뷰 F-001). 조상 파일도 같다.
    #[cfg(unix)]
    #[test]
    fn instance_owned_existing_refuses_a_link_ancestor_like_plan_copy() {
        let d = TempDir::new();
        let home = home(&d);
        let outside = d.path().join("outside");
        std::fs::create_dir_all(outside.join("wiki")).unwrap();
        std::fs::write(outside.join("wiki/status.md"), "밖\n").unwrap();
        std::fs::create_dir_all(home.join(".project_manager")).unwrap();
        std::os::unix::fs::symlink(outside.join("wiki"), home.join(".project_manager/wiki")).unwrap();
        std::fs::write(home.join(".claude"), "x").unwrap();
        let files = vec![(".project_manager/wiki/status.md".to_string(), shipped("templates/claude_code/.project_manager/wiki/status.md", b"s"))];
        let root = DestRoot::pin(&home).unwrap();
        let empty = BTreeSet::new();
        let error = instance_owned_existing(&root, &[("claude_code", files)], &empty, None, &empty).unwrap_err();
        assert_eq!(error.type_name(), "AncestorConflict", "{error}");
        assert!(error.to_string().starts_with("dst 조상 경로가 symlink 입니다: "), "{error}");
        assert_eq!(std::fs::read(outside.join("wiki/status.md")).unwrap(), "밖\n".as_bytes());
        assert_eq!(std::fs::read_dir(outside.join("wiki")).unwrap().count(), 1);
        let files = vec![(".claude/a.md".to_string(), shipped("templates/claude_code/.claude/a.md", b"a"))];
        let error = instance_owned_existing(&root, &[("claude_code", files)], &empty, None, &empty).unwrap_err();
        assert_eq!(error.type_name(), "AncestorConflict", "{error}");
        assert!(error.to_string().starts_with("dst 조상 경로에 디렉토리가 아닌 파일이 있습니다: "), "{error}");
    }

    /// 함께 읽는 자리의 파일은 깔린 하네스로 정한 원본 하네스 판의 것이다(lite 변종이 없으면 full 원본). 독자가 하나면 자기 판 것이다.
    #[test]
    fn shared_places_come_from_the_source_harness() {
        for weight in [Weight::Full, Weight::Lite] {
            let of = |trees: &[&'static str], harnesses: &[&str], rel: &str| -> Vec<&'static str> {
                tree_files(trees, harnesses, weight).unwrap().iter().filter_map(|(_, files)| files.iter().find(|(known, _)| known == rel)).map(|(_, file)| file.key).collect()
            };
            let skill = ".agents/skills/pm-qa/SKILL.md";
            assert_eq!(of(&["opencode", "codex"], &["opencode", "codex"], "AGENTS.md"), ["templates/codex/AGENTS.md"; 2], "{weight:?}");
            assert_eq!(of(&["codex", "agy"], &["codex", "agy"], "AGENTS.md"), ["templates/codex/AGENTS.md"; 2], "{weight:?}");
            assert_eq!(of(&["codex", "agy"], &["codex", "agy"], skill), ["templates/codex/.agents/skills/pm-qa/SKILL.md"; 2], "{weight:?}");
            assert_eq!(of(&["agy"], &["codex", "agy"], skill), ["templates/codex/.agents/skills/pm-qa/SKILL.md"], "이미 깔린 하네스도 본다");
            assert_eq!(of(&["agy"], &["opencode", "agy"], skill), ["templates/agy/.agents/skills/pm-qa/SKILL.md"], "{weight:?}");
            assert_eq!(of(&["agy"], &["claude", "agy"], "AGENTS.md"), ["templates/agy/AGENTS.md"], "{weight:?}");
        }
    }

    /// 설치 기록은 어느 판 manifest 도 소유하지 않는다 — 갱신이 덮지 않는다(Python `test_receipt_is_outside_the_engine_manifest`).
    #[test]
    fn receipt_is_outside_every_template_manifest() {
        let owned = owned_manifest_paths(&registered_template_dirs()).unwrap();
        assert!(!owned.is_empty());
        assert!(!is_render_managed(crate::install_receipt::INSTALL_RECEIPT_RELPATH, &owned));
    }

    /// 판의 manifest 미소유 출하 wiki 기록은 모두 표기 대체 범위 안이다(Python
    /// `test_every_record_entry_is_inside_the_notation_fallback_scope`). 스킬 진입 표기가 든 출하 wiki 는 manifest 나 대체 범위로 그려지고
    /// wiki README 는 manifest 다. 어댑터 설정·뿌리 문서는 대체 범위가 아니다(Python `test_every_shipped_wiki_with_skill_entry_has_render_channel`).
    #[test]
    fn shipped_wiki_has_a_notation_channel() {
        for dir in registered_template_dirs() {
            let owned = owned_manifest_paths(&[dir]).unwrap();
            let channel = |rel: &str| {
                if is_render_managed(rel, &owned) {
                    Some("manifest")
                } else if is_notation_fallback_scope(rel) {
                    Some("install-fallback")
                } else {
                    None
                }
            };
            let wiki: Vec<(String, ShippedFile)> =
                shipped::template_files(dir, Weight::Full).unwrap().into_iter().filter(|(rel, _)| rel.starts_with(INSTANCE_SHARED_WIKI_PREFIX)).collect();
            assert!(!wiki.is_empty(), "{dir}");
            for (rel, _) in &wiki {
                assert!(channel(rel).is_some(), "{dir}: {rel}");
            }
            let prefix = SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR.iter().find(|(name, _)| *name == dir).unwrap().1;
            if prefix != "/" {
                let with_entries = wiki.iter().filter(|(_, file)| file.text().is_ok_and(|text| text.contains("/pm-"))).count();
                assert!(with_entries > 0, "{dir} wiki 에 볼 스킬 진입이 없다");
            }
            assert_eq!(channel(".project_manager/wiki/README.md"), Some("manifest"), "{dir}");
            assert_ne!(channel(".codex/hooks.json"), Some("install-fallback"));
            assert_ne!(channel("AGENTS.md"), Some("install-fallback"));
            assert_ne!(channel("CLAUDE.md"), Some("install-fallback"));
        }
    }
}

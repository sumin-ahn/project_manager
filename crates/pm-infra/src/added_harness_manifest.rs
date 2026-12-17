//! add-harness 의 홈 engine.manifest 추가 하네스 구획 맞추기 (Python `app/add_harness._added_harness_line_key`,
//! `_added_harness_render_sync_plan`, `_append_added_harness_render_to_manifest`, `infra/install_source._dest_manifest_core_paths`, R6-05).
//!
//! 읽기·쓰기는 R6-02 의 링크를 거절하는 대상 열기다. 쓰기는 그 manifest 의 지배 줄 끝을 지킨다(CRLF 체크아웃을 LF 로 뒤집지 않는다).
//! 홈 manifest 가 없으면 엔진 오류다(Python 은 빈 집합으로 보고 등재를 건너뛴 뒤 경고한다, 설계 8.1 의 14). 자리가 링크·폴더이거나
//! 조상이 링크면 쓰기 전 거절이다.

use crate::install_files::{dest_leaf_kind, read_dest_text, read_text_preserving_newline, write_text_preserving_newline, DestError, DestRoot, LeafKind};
use crate::install_files::shown_path;
use pm_core::exit::EngineError;
use pm_core::manifest_rules::{
    core_manifest_paths, extract_added_harness_block, parse_manifest_text, path_owned_by, strip_added_harness_block, ADDED_HARNESS_MANIFEST_BEGIN,
    ADDED_HARNESS_MANIFEST_END, MANIFEST_SELF_REL,
};
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use std::collections::BTreeSet;

/// 이 하네스 구획 맞추기 계획 — 새로 오를 줄, 빠질 경로(정렬), 새 구획 글(구획이 비면 None), 바뀌는가(경로나 표시가 다르다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedHarnessSync {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub new_block: Option<String>,
    pub changed: bool,
}

/// 줄의 첫 낱말(경로).
fn first_word(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or("")
}

/// `_added_harness_line_key` — (경로, 표시 집합). 공백·표시 차례에 매이지 않는다.
fn line_key(line: &str) -> (String, BTreeSet<String>) {
    let mut words = line.split_whitespace();
    let path = words.next().unwrap_or("").to_string();
    (path, words.map(str::to_string).collect())
}

/// 홈 manifest 자리의 거절 글 — 링크·폴더·일반 파일 아님, 조상 링크면 Python 글(쓰기 전). 없거나 일반 파일이면 None.
pub fn manifest_place_refusal(root: &DestRoot) -> Result<Option<String>, EngineError> {
    let unsafe_text = || {
        format!(
            "add-harness 거부: engine.manifest 경로가 안전하지 않습니다 ({}) — symlink·조상 symlink·repo 밖. 링크를 직접 옮기거나 제거한 뒤 다시 시도하세요(비파괴 — 외부 파일을 건드리지 않습니다).",
            shown_path(root.path(), MANIFEST_SELF_REL)
        )
    };
    match dest_leaf_kind(root, MANIFEST_SELF_REL) {
        Ok(None | Some(LeafKind::Regular)) => Ok(None),
        Ok(Some(_)) | Err(DestError::Unsafe(_)) => Ok(Some(unsafe_text())),
        Err(error) => Err(error.into()),
    }
}

/// `_dest_manifest_core_paths` — 홈 manifest 의 core(추가 하네스 구획 밖) 경로. 없으면 엔진 오류.
pub fn dest_manifest_core_paths(root: &DestRoot) -> Result<BTreeSet<String>, EngineError> {
    Ok(core_manifest_paths(&read_dest_text(root, MANIFEST_SELF_REL)?))
}

/// `_added_harness_render_sync_plan` — 이 하네스 몫(어댑터 폴더 아래이거나 `wanted` 경로가 소유) 줄만 지금 목표로 바꾸고, 다른 하네스
/// 줄은 그대로 둔다. 목표는 `wanted` 가운데 홈 core 가 소유하지 않는 것이다.
pub fn added_harness_sync_plan(root: &DestRoot, wanted: &[String], adapter_dirs: &[&str]) -> Result<AddedHarnessSync, EngineError> {
    let text = read_dest_text(root, MANIFEST_SELF_REL)?;
    let block = extract_added_harness_block(&text).unwrap_or_default();
    let existing: Vec<&str> = py_splitlines(&block, false)
        .into_iter()
        .map(str::trim_end)
        .filter(|line| !py_strip(line).is_empty() && !py_strip(line).starts_with('#'))
        .collect();
    let variant_paths: Vec<&str> = wanted.iter().map(|line| first_word(line)).collect();
    let this_namespace = |path: &str| {
        path_owned_by(path, &variant_paths)
            || adapter_dirs.iter().any(|dir| {
                let dir = dir.trim_end_matches('/');
                path == dir || path.starts_with(&format!("{dir}/"))
            })
    };
    let core = core_manifest_paths(&text);
    let core_owned: Vec<&str> = core.iter().map(String::as_str).collect();
    let mut target: Vec<String> = wanted.iter().filter(|line| !path_owned_by(first_word(line), &core_owned)).cloned().collect();
    target.sort();
    let target_paths: BTreeSet<&str> = target.iter().map(|line| first_word(line)).collect();
    let (existing_this, other): (Vec<&str>, Vec<&str>) = existing.iter().partition(|line| this_namespace(first_word(line)));
    let existing_paths: BTreeSet<&str> = existing_this.iter().map(|line| first_word(line)).collect();
    let added: Vec<String> = target.iter().filter(|line| !existing_paths.contains(first_word(line))).cloned().collect();
    let removed: Vec<String> = existing_paths.difference(&target_paths).map(|path| path.to_string()).collect();
    let mut merged: Vec<String> = other.iter().map(|line| line.to_string()).chain(target.iter().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
    merged.sort_by(|left, right| first_word(left).cmp(first_word(right)));
    let new_block =
        (!merged.is_empty()).then(|| format!("{ADDED_HARNESS_MANIFEST_BEGIN}\n{}\n{ADDED_HARNESS_MANIFEST_END}", merged.join("\n")));
    let keys = |lines: &mut dyn Iterator<Item = &str>| lines.map(line_key).collect::<BTreeSet<_>>();
    let changed = keys(&mut existing_this.iter().copied()) != keys(&mut target.iter().map(String::as_str));
    Ok(AddedHarnessSync { added, removed, new_block, changed })
}

/// `_append_added_harness_render_to_manifest` 의 쓰기 — 바뀌지 않으면 아무것도 쓰지 않는다. 구획을 떼고 새 구획을 붙여 그 manifest 의 줄 끝으로
/// 쓴 뒤 다시 읽어 새로 오른 경로가 모두 있는지 본다(없으면 `RuntimeError` 엔진 오류).
pub fn write_added_harness_block(root: &DestRoot, sync: &AddedHarnessSync) -> Result<(), EngineError> {
    if !sync.changed {
        return Ok(());
    }
    let (text, newline) = read_text_preserving_newline(root, MANIFEST_SELF_REL)?;
    let mut stripped = strip_added_harness_block(&text);
    let body = match &sync.new_block {
        Some(block) => {
            if !stripped.is_empty() && !stripped.ends_with('\n') {
                stripped.push('\n');
            }
            format!("{stripped}\n{block}\n")
        }
        None => stripped,
    };
    write_text_preserving_newline(root, MANIFEST_SELF_REL, &body, newline)?;
    let after: BTreeSet<String> = parse_manifest_text(&read_dest_text(root, MANIFEST_SELF_REL)?).into_iter().map(|entry| entry.path.replace('\\', "/")).collect();
    let missing: Vec<&str> = sync.added.iter().map(|line| first_word(line)).filter(|path| !after.contains(*path)).collect();
    if !missing.is_empty() {
        return Err(EngineError::new("RuntimeError", format!("add-harness: 추가 하네스 절 등재가 read_manifest 왕복에 미반영: {missing:?}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const CORE: &str = ".project_manager/engine.manifest\n.claude/agents    @render\nCLAUDE.md\n";

    fn home(manifest: &[u8]) -> (TempDir, DestRoot) {
        let dir = TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager")).unwrap();
        std::fs::write(dir.path().join(".project_manager").join("engine.manifest"), manifest).unwrap();
        let root = DestRoot::pin(dir.path()).unwrap();
        (dir, root)
    }

    fn manifest(dir: &TempDir) -> String {
        std::fs::read_to_string(dir.path().join(".project_manager").join("engine.manifest")).unwrap()
    }

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|line| line.to_string()).collect()
    }

    /// AT-006: 첫 등재 → 같은 목표로 다시는 바뀌지 않음 → 다른 하네스 줄은 남기고 이 하네스의 폐기 경로만 뺌 → 표시만 바뀐 줄도 바뀜.
    /// 홈 core 가 소유한 경로는 목표에서 빠진다(Python `test_add_harness_engine_row_sync_is_idempotent_and_prunes_stale`,
    /// `test_add_harness_two_added_harnesses_share_single_header`, `test_add_harness_subtracts_core_owned_ancestor_paths`).
    #[test]
    fn sync_adds_prunes_keeps_other_harness_and_subtracts_core() {
        let (dir, root) = home(CORE.as_bytes());
        let codex = lines(&[".codex/agents    @render @target-owned", ".claude/agents/x.md    @render @target-owned", ".codex/pm_orch_codex.py    @target-owned"]);
        let first = added_harness_sync_plan(&root, &codex, &[".codex", ".agents"]).unwrap();
        assert!(first.changed);
        assert_eq!(first.added, lines(&[".codex/agents    @render @target-owned", ".codex/pm_orch_codex.py    @target-owned"]), "core 가 소유한 .claude/agents 아래는 빠진다");
        write_added_harness_block(&root, &first).unwrap();
        let written = manifest(&dir);
        assert!(written.starts_with(CORE) && written.ends_with(&format!("\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.codex/agents    @render @target-owned\n.codex/pm_orch_codex.py    @target-owned\n{ADDED_HARNESS_MANIFEST_END}\n")), "{written}");
        let again = added_harness_sync_plan(&root, &codex, &[".codex", ".agents"]).unwrap();
        assert_eq!((again.changed, again.added.len(), again.removed.len()), (false, 0, 0));

        let opencode = lines(&[".opencode/agents    @render @target-owned"]);
        let other = added_harness_sync_plan(&root, &opencode, &[".opencode"]).unwrap();
        write_added_harness_block(&root, &other).unwrap();
        let shrunk = lines(&[".codex/agents    @render @target-owned"]);
        let pruned = added_harness_sync_plan(&root, &shrunk, &[".codex", ".agents"]).unwrap();
        assert_eq!(pruned.removed, [".codex/pm_orch_codex.py"]);
        write_added_harness_block(&root, &pruned).unwrap();
        let text = manifest(&dir);
        assert_eq!(text.matches(ADDED_HARNESS_MANIFEST_BEGIN).count(), 1, "구획 머리는 하나");
        assert!(text.contains(".opencode/agents    @render @target-owned\n") && !text.contains("pm_orch_codex"), "{text}");

        let marked = lines(&[".codex/agents @target-owned @render"]);
        assert!(!added_harness_sync_plan(&root, &marked, &[".codex"]).unwrap().changed, "표시 차례만 다르면 같다");
        let remarked = lines(&[".codex/agents    @render"]);
        assert!(added_harness_sync_plan(&root, &remarked, &[".codex"]).unwrap().changed, "표시가 다르면 바뀐다");
        let emptied = added_harness_sync_plan(&root, &[], &[".codex", ".agents", ".opencode"]).unwrap();
        write_added_harness_block(&root, &emptied).unwrap();
        assert_eq!(manifest(&dir), CORE, "구획이 비면 그 앞 빈 줄과 함께 뗀다");
    }

    /// CRLF manifest 는 CRLF 로 쓰고 core 줄 바이트를 바꾸지 않는다(Python `test_add_harness_preserves_crlf_manifest_notation`).
    #[test]
    fn crlf_manifest_keeps_its_line_ending() {
        let crlf = CORE.replace('\n', "\r\n");
        let (dir, root) = home(crlf.as_bytes());
        let sync = added_harness_sync_plan(&root, &lines(&[".codex/agents    @render @target-owned"]), &[".codex"]).unwrap();
        write_added_harness_block(&root, &sync).unwrap();
        let bytes = std::fs::read(dir.path().join(".project_manager").join("engine.manifest")).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with(&crlf), "{text:?}");
        assert!(!text.replace("\r\n", "").contains('\n'), "LF 만 남은 줄이 없다: {text:?}");
    }

    /// 홈 manifest 가 없으면 엔진 오류이고, 링크·조상 링크·폴더 자리는 거절 글이다(쓰기 전).
    #[test]
    fn missing_or_unsafe_manifest_is_refused() {
        let dir = TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager")).unwrap();
        let root = DestRoot::pin(dir.path()).unwrap();
        assert_eq!(manifest_place_refusal(&root).unwrap(), None);
        assert_eq!(dest_manifest_core_paths(&root).unwrap_err().kind, "FileNotFoundError");
        std::fs::create_dir(dir.path().join(".project_manager").join("engine.manifest")).unwrap();
        assert!(manifest_place_refusal(&root).unwrap().unwrap().starts_with("add-harness 거부: engine.manifest 경로가 안전하지 않습니다 ("));
        #[cfg(unix)]
        {
            let (link_dir, link_root) = home(CORE.as_bytes());
            let outside = link_dir.path().join("outside.manifest");
            std::fs::write(&outside, CORE).unwrap();
            let place = link_dir.path().join(".project_manager").join("engine.manifest");
            std::fs::remove_file(&place).unwrap();
            std::os::unix::fs::symlink(&outside, &place).unwrap();
            assert!(manifest_place_refusal(&link_root).unwrap().is_some());
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), CORE);
        }
    }
}

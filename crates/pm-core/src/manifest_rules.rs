//! engine.manifest 문법 (Python `domain/manifest_rules.py`, `infra/manifest_store.py` 의 글 단위 부분): 한 줄 읽기와 행 끝
//! 표지, 글 전체 읽기, 줄 만들기, 판 manifest 합치기, 호출 표기 판 표, 추가 하네스 구획, core 경로와 소유 판정, 읽기 경로와 기록
//! 경로의 바꿈, board 분리 자리 바꿈과 가장 구체적인 항목, 출하 인벤토리 0건 오류 글. 파일 IO 가 없다.

use crate::install_rules::in_adapter_namespace;
use crate::platform::Os;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_splitlines, py_strip};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// `@render`·`@target-owned`·`@source=` 표지.
pub const RENDER_TAG: &str = "@render";
pub const TARGET_OWNED_TAG: &str = "@target-owned";
pub const SOURCE_TAG_PREFIX: &str = "@source=";
/// 엔진 구현 패키지 폴더 행(`read_manifest` 가 맨 앞으로 옮긴다).
pub const ENGINE_PACKAGE_REL: &str = ".project_manager/tools/pm_engine";
/// board 가 분리된 대상에서 옮기는 티켓 본문 템플릿 자리(`_TEMPLATE_REL` → `_BOARD_TEMPLATE_REL`).
pub const TEMPLATE_REL: &str = ".project_manager/wiki/tickets/_template.md";
pub const BOARD_TEMPLATE_REL: &str = ".project_manager/board/tickets/_template.md";
/// 경고 이름(Python `SkippedRepoShippingEntryWarning`)과 오류 이름(`EmptyShippingInventoryError`).
pub const SKIPPED_SHIPPING_ENTRY_WARNING: &str = "SkippedRepoShippingEntryWarning";
pub const EMPTY_SHIPPING_INVENTORY_ERROR: &str = "EmptyShippingInventoryError";
/// manifest 자기 행(`_MANIFEST_SELF_REL`).
pub const MANIFEST_SELF_REL: &str = ".project_manager/engine.manifest";
/// 추가 하네스 구획의 시작·끝 표시 — 채택자 manifest 에 적힌 바이트 그대로다(한 글자도 바꾸지 않는다).
pub const ADDED_HARNESS_MANIFEST_BEGIN: &str = "# >>> pm add-harness @render (local·pm_update-preserved) >>>";
pub const ADDED_HARNESS_MANIFEST_END: &str = "# <<< pm add-harness @render (local) <<<";
/// 합친 manifest 의 생성 절 머리(`<판>` 자리).
const MERGED_SECTION_HEAD: (&str, &str) = ("# ── 선택한 하네스별 판 합집합: ", " (pm_import/pm_update 생성) ──");
/// 줄 만들기의 경로·표지 사이(`"    ".join`).
const ENTRY_LINE_JOINER: &str = "    ";

/// manifest 한 경로와 행 끝 표지(`ManifestEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub path: String,
    pub render: bool,
    pub target_owned: bool,
    pub source_rel: Option<String>,
}

/// `_parse_manifest_line(line)` — 주석·빈 줄은 None. 행 끝의 표지(여럿·순서 무관)를 떼고 남은 낱말을 공백 하나로 잇는다.
pub fn parse_manifest_line(line: &str) -> Option<ManifestEntry> {
    let line = py_strip(line);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut parts: Vec<&str> = line.split(py_isspace).filter(|part| !part.is_empty()).collect();
    let (mut render, mut target_owned, mut source_rel) = (false, false, None);
    while let Some(last) = parts.last().copied() {
        if last == RENDER_TAG {
            render = true;
        } else if last == TARGET_OWNED_TAG {
            target_owned = true;
        } else if let Some(value) = last.strip_prefix(SOURCE_TAG_PREFIX) {
            source_rel = (!value.is_empty()).then(|| value.to_string());
        } else {
            break;
        }
        parts.pop();
    }
    if parts.is_empty() {
        return None;
    }
    Some(ManifestEntry { path: parts.join(" "), render, target_owned, source_rel })
}

/// `read_manifest` 의 해석 — 줄마다 `parse_manifest_line`, 엔진 패키지 행을 맨 앞으로(그 밖은 글 차례, 안정 정렬).
pub fn parse_manifest_text(text: &str) -> Vec<ManifestEntry> {
    let mut entries: Vec<ManifestEntry> = py_splitlines(text, false).into_iter().filter_map(parse_manifest_line).collect();
    entries.sort_by_key(|entry| entry.path != ENGINE_PACKAGE_REL);
    entries
}

/// `_manifest_entry_line(entry)` — 경로와 표지(`@render`, `@target-owned`, `@source=…` 차례)를 공백 넷으로 잇는다.
pub fn manifest_entry_line(entry: &ManifestEntry) -> String {
    let mut parts = vec![entry.path.clone()];
    if entry.render {
        parts.push(RENDER_TAG.to_string());
    }
    if entry.target_owned {
        parts.push(TARGET_OWNED_TAG.to_string());
    }
    if let Some(source) = &entry.source_rel {
        parts.push(format!("{SOURCE_TAG_PREFIX}{source}"));
    }
    parts.join(ENTRY_LINE_JOINER)
}

/// `_manifest_marker_key(entry)` — 표지 셋의 비교 키.
pub fn manifest_marker_key(entry: &ManifestEntry) -> (bool, bool, Option<&str>) {
    (entry.render, entry.target_owned, entry.source_rel.as_deref())
}

/// 판 manifest 합친 결과(`merge_manifest_sources` 의 `entries`·`text`·`conflicts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedManifest {
    pub entries: Vec<ManifestEntry>,
    pub text: String,
    pub conflicts: Vec<String>,
}

/// 합칠 manifest 가 없다(Python `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeManifestError {
    Empty,
}

impl MergeManifestError {
    pub const TYPE_NAME: &'static str = "ValueError";
}

impl fmt::Display for MergeManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MergeManifestError::Empty => write!(f, "합칠 engine.manifest가 없습니다."),
        }
    }
}

/// `merge_manifest_sources` 의 글 단위 — (판 이름, manifest 글)을 고른 차례로 받아 경로가 처음 나온 선언을 고른다. 첫 판의 글은
/// 그대로 두고 뒤 판에서 새로 나온 경로만 판마다 생성 절로 붙인다(판이 하나면 원문 그대로). 같은 경로의 표지가 다르면 충돌이다
/// (manifest 자기 행은 `@source` 차이만 받는다). 충돌 목록은 정렬하고 겹침을 뺀다.
pub fn merge_manifest_texts(manifests: &[(&str, &str)]) -> Result<MergedManifest, MergeManifestError> {
    let Some((_, first_text)) = manifests.first() else {
        return Err(MergeManifestError::Empty);
    };
    let mut entries: Vec<ManifestEntry> = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut additions: Vec<(&str, Vec<usize>)> = Vec::new();
    let mut conflicts: BTreeSet<String> = BTreeSet::new();
    for (index, (variant, text)) in manifests.iter().enumerate() {
        let mut added_here = Vec::new();
        for entry in parse_manifest_text(text) {
            let key = entry.path.replace('\\', "/");
            if let Some(first) = seen.get(&key) {
                let (first_markers, next_markers) = (manifest_marker_key(&entries[*first]), manifest_marker_key(&entry));
                let self_row_source_only = key == MANIFEST_SELF_REL && first_markers.0 == next_markers.0 && first_markers.1 == next_markers.1;
                if first_markers != next_markers && !self_row_source_only {
                    conflicts.insert(key);
                }
                continue;
            }
            seen.insert(key, entries.len());
            if index > 0 {
                added_here.push(entries.len());
            }
            entries.push(entry);
        }
        if index > 0 && !added_here.is_empty() {
            additions.push((variant, added_here));
        }
    }
    let text = if manifests.len() == 1 {
        first_text.to_string()
    } else {
        let mut chunks = vec![first_text.trim_end_matches('\n').to_string()];
        for (variant, added) in &additions {
            chunks.push(String::new());
            chunks.push(format!("{}{variant}{}", MERGED_SECTION_HEAD.0, MERGED_SECTION_HEAD.1));
            chunks.extend(added.iter().map(|index| manifest_entry_line(&entries[*index])));
        }
        chunks.join("\n") + "\n"
    };
    Ok(MergedManifest { entries, text, conflicts: conflicts.into_iter().collect() })
}

/// `_entry_notation_templates_from_manifests` 의 표 — 항목 경로(`\` 를 `/` 로)마다 그 경로를 선언한 판 이름(선언 차례, 겹침 없음).
pub fn notation_template_map(manifests: &[(&str, &[ManifestEntry])]) -> BTreeMap<String, Vec<String>> {
    let mut contexts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (template_dir, entries) in manifests {
        for entry in *entries {
            let variants = contexts.entry(entry.path.replace('\\', "/")).or_default();
            if !variants.iter().any(|known| known == template_dir) {
                variants.push(template_dir.to_string());
            }
        }
    }
    contexts
}

/// 추가 하네스 구획의 (시작 줄, 끝 줄) 번호 — 현재 표시만 읽는다. 시작 표시가 여럿이면 마지막 것이 끝 표시 앞의 시작이다.
fn added_harness_block_bounds(lines: &[&str]) -> Option<(usize, usize)> {
    let mut begin = None;
    for (index, line) in lines.iter().enumerate() {
        let stripped = py_strip(line);
        if stripped == ADDED_HARNESS_MANIFEST_BEGIN {
            begin = Some(index);
        } else if stripped == ADDED_HARNESS_MANIFEST_END {
            if let Some(begin) = begin {
                return Some((begin, index));
            }
        }
    }
    None
}

/// `_extract_added_harness_manifest_block(text)` — 추가 하네스 구획(표시 줄 포함)을 `\n` 으로 이은 글. 없으면 None.
pub fn extract_added_harness_block(text: &str) -> Option<String> {
    let lines = py_splitlines(text, false);
    let (begin, end) = added_harness_block_bounds(&lines)?;
    Some(lines[begin..=end].join("\n"))
}

/// `_strip_added_harness_manifest_block(text)` — 구획과 그 앞 빈 줄들을 지운다. 구획이 없으면 원문 그대로.
pub fn strip_added_harness_block(text: &str) -> String {
    let lines = py_splitlines(text, false);
    let Some((begin, end)) = added_harness_block_bounds(&lines) else {
        return text.to_string();
    };
    let mut low = begin;
    while low > 0 && py_strip(lines[low - 1]).is_empty() {
        low -= 1;
    }
    let kept = lines[..low].iter().chain(&lines[end + 1..]).copied().collect::<Vec<_>>().join("\n");
    if !kept.is_empty() && !kept.ends_with('\n') {
        kept + "\n"
    } else {
        kept
    }
}

/// `_core_manifest_paths(text)` — 추가 하네스 구획을 뺀 항목 경로 집합(`\` 를 `/` 로). 줄 해석은 `parse_manifest_line` 하나다
/// (Python 은 줄의 첫 낱말을 읽는다. 공백 든 경로와 표지만 있는 줄에서 갈린다, 설계 D8).
pub fn core_manifest_paths(text: &str) -> BTreeSet<String> {
    py_splitlines(&strip_added_harness_block(text), false)
        .into_iter()
        .filter_map(parse_manifest_line)
        .map(|entry| entry.path.replace('\\', "/"))
        .collect()
}

/// `_added_harness_manifest_lines(template_root, adapter_dirs, root_doc, dest_owned)` — 추가 하네스 판 manifest 항목에서 구획 후보
/// 줄을 만든다(R6-01 이 넘김). `@render` 항목은 모두, 그 밖은 `in_adapter_namespace` 를 지나는 것만 `@target-owned` 를 붙여 낸다.
/// 경로(줄의 첫 낱말) 차례다.
pub fn added_harness_manifest_lines(entries: &[ManifestEntry], adapter_dirs: &[&str], root_doc: &str, dest_owned: &BTreeSet<String>) -> Vec<String> {
    let render_paths: BTreeSet<String> = entries.iter().filter(|entry| entry.render).map(|entry| entry.path.replace('\\', "/")).collect();
    let mut lines: Vec<String> = entries
        .iter()
        .filter(|entry| entry.render || in_adapter_namespace(&entry.path.replace('\\', "/"), adapter_dirs, root_doc, dest_owned, &render_paths))
        .map(|entry| manifest_entry_line(&ManifestEntry { path: entry.path.clone(), render: entry.render, target_owned: true, source_rel: entry.source_rel.clone() }))
        .collect();
    lines.sort_by(|left, right| first_word(left).cmp(first_word(right)));
    lines
}

/// 줄의 첫 낱말(Python `line.split()[0]`).
fn first_word(line: &str) -> &str {
    line.split(py_isspace).find(|part| !part.is_empty()).unwrap_or("")
}

/// `_path_owned_by(path, owners)` — 경로가 소유 경로 하나와 같거나 그 아래인가.
pub fn path_owned_by(path: &str, owners: &[&str]) -> bool {
    let path = path.replace('\\', "/");
    owners.iter().any(|owner| {
        let owner = owner.replace('\\', "/");
        path == owner || path.starts_with(&format!("{}/", owner.trim_end_matches('/')))
    })
}

/// `_dest_relpath_for(rel, dest_root)` — board 가 분리된 대상이면 티켓 본문 템플릿 자리를 board 아래로 옮긴다(분리 여부는 부르는
/// 쪽이 한 번 정한다). 그 밖은 입력 그대로.
pub fn dest_relpath_for(rel: &str, board_separated: bool) -> String {
    if board_separated && rel.replace('\\', "/") == TEMPLATE_REL {
        BOARD_TEMPLATE_REL.to_string()
    } else {
        rel.to_string()
    }
}

/// pathlib `Path(text).parts` 의 수(빈 마디·`.` 마디 제외). Windows 는 `\` 도 구분자다.
fn path_part_count(text: &str) -> usize {
    let separators: &[char] = if Os::CURRENT == Os::Windows { &['/', '\\'] } else { &['/'] };
    text.split(separators).filter(|part| !part.is_empty() && *part != ".").count()
}

/// `_manifest_owner_index(manifest, rel, dest_root)` — `rel` 을 공급할 가장 구체적인 항목(깊이가 같으면 뒤 항목).
pub fn manifest_owner_index(manifest: &[ManifestEntry], rel: &str, board_separated: bool) -> Option<usize> {
    let rel_norm = rel.replace('\\', "/");
    let rel_norm = rel_norm.trim_matches('/');
    manifest
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            let dest = dest_relpath_for(&candidate.path, board_separated).replace('\\', "/");
            let dest = dest.trim_matches('/');
            (rel_norm == dest || rel_norm.starts_with(&format!("{dest}/"))).then(|| (path_part_count(dest), index))
        })
        .max()
        .map(|(_, index)| index)
}

/// `_source_root_rel(entry)` — `@source=` 값이 있으면 그 값, 없으면 manifest 경로.
pub fn source_root_rel(entry: &ManifestEntry) -> &str {
    entry.source_rel.as_deref().unwrap_or(&entry.path)
}

/// `_remap_to_dest(rel, source_rel, manifest_path)` — 읽기 경로 아래 relpath 를 manifest(기록) 경로 아래로 옮긴다.
pub fn remap_to_dest(rel: &str, source_rel: &str, manifest_path: &str) -> String {
    if source_rel == manifest_path {
        return rel.to_string();
    }
    let rel_norm = rel.replace('\\', "/");
    let source_norm = source_rel.replace('\\', "/");
    if rel_norm == source_norm {
        return manifest_path.to_string();
    }
    match rel_norm.strip_prefix(&format!("{source_norm}/")) {
        Some(rest) => format!("{manifest_path}/{rest}"),
        None => rel.to_string(),
    }
}

/// `EmptyShippingInventoryError(checkout, subtree, filesystem_fallback=)` 의 글. `checkout` 은 `str(Path)` 표시다.
pub fn empty_shipping_inventory_text(checkout: &str, subtree: &str, filesystem_fallback: bool) -> String {
    let diagnosis = if filesystem_fallback {
        "filesystem 으로 수준을 낮춘 상태이므로 소스 디렉토리가 비었는지와 checkout 루트가 올바른지 확인하라"
    } else {
        "checkout 루트가 올바른지와 git index에 이 경로가 등재됐는지 확인하라"
    };
    format!("pm-update 출하 인벤토리가 0건임 (checkout={checkout}, subtree={}); {diagnosis}", py_repr_str(subtree))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 추가 하네스 구획 후보: `@render` 선언 전부(이름 공간 밖 포함)와 이름 공간 안 엔진 행에 `@target-owned` 를 붙이고, 이름 공간 밖 엔진 행과
    /// 홈이 이미 가진 행은 빼며, 첫 낱말 차례다(Python `test_added_harness_manifest_lines_emits_all_variant_render`).
    #[test]
    fn added_harness_lines_emit_every_render_and_namespace_rows() {
        let entries = parse_manifest_text(
            ".fourth    @render\n.fourth/agents    @render\n.other    @render\n.fourth/plain.txt    @source=templates/fourth/.fourth/plain.txt\n.project_manager/tools/board.py\n",
        );
        let lines = added_harness_manifest_lines(&entries, &[".fourth"], "FOURTH.md", &BTreeSet::new());
        let by_path: Vec<(&str, &str)> = lines.iter().map(|line| (first_word(line), line.as_str())).collect();
        assert_eq!(by_path.iter().map(|(path, _)| *path).collect::<Vec<_>>(), [".fourth", ".fourth/agents", ".fourth/plain.txt", ".other"]);
        let other = by_path[3].1;
        assert!(other.contains("@render") && other.contains("@target-owned"), "{other}");
        let engine = by_path[2].1;
        assert!(!engine.contains("@render") && engine.contains("@target-owned") && engine.contains("@source=templates/fourth/.fourth/plain.txt"), "{engine}");
        let owned: BTreeSet<String> = [".fourth/plain.txt".to_string()].into();
        let lines = added_harness_manifest_lines(&entries, &[".fourth"], "FOURTH.md", &owned);
        assert!(lines.iter().all(|line| first_word(line) != ".fourth/plain.txt"), "{lines:?}");
    }

    #[test]
    fn markers_and_remap() {
        let entry = parse_manifest_line("  .opencode/agents  @render @source=templates/x  ").unwrap();
        assert_eq!(entry.path, ".opencode/agents");
        assert!(entry.render && !entry.target_owned);
        assert_eq!(source_root_rel(&entry), "templates/x");
        assert_eq!(parse_manifest_line("# c"), None);
        assert_eq!(parse_manifest_line("@render"), None);
        assert_eq!(parse_manifest_line("a  b @source=").unwrap(), ManifestEntry {
            path: "a b".into(), render: false, target_owned: false, source_rel: None,
        });
        assert_eq!(remap_to_dest("templates/x/a.md", "templates/x", ".opencode/agents"), ".opencode/agents/a.md");
        assert_eq!(remap_to_dest("other", "templates/x", ".opencode/agents"), "other");
    }

    fn entry(path: &str) -> ManifestEntry {
        ManifestEntry { path: path.into(), render: false, target_owned: false, source_rel: None }
    }

    /// core 경로는 줄 해석과 같은 규칙(설계 D8), board 분리 홈은 티켓 양식 자리를 옮기고, 깊이가 같은 두 항목은 뒤 항목이 소유한다.
    #[test]
    fn core_paths_dest_remap_and_owner() {
        let core = core_manifest_paths("a b @render\n@render\nc\\d\n# x\n\n# >>> pm add-harness @render (local·pm_update-preserved) >>>\nz\n# <<< pm add-harness @render (local) <<<\n");
        assert_eq!(core.into_iter().collect::<Vec<_>>(), ["a b", "c/d"]);
        assert_eq!(dest_relpath_for(TEMPLATE_REL, true), BOARD_TEMPLATE_REL);
        assert_eq!(dest_relpath_for(TEMPLATE_REL, false), TEMPLATE_REL);
        let manifest = [entry(".claude"), entry(".claude/skills"), entry(".claude/skills/"), entry(".project_manager/wiki/tickets/_template.md")];
        assert_eq!(manifest_owner_index(&manifest, ".claude/skills/x/SKILL.md", false), Some(2));
        assert_eq!(manifest_owner_index(&manifest, ".claude/agents/a.md", false), Some(0));
        assert_eq!(manifest_owner_index(&manifest, BOARD_TEMPLATE_REL, true), Some(3));
        assert_eq!(manifest_owner_index(&manifest, BOARD_TEMPLATE_REL, false), None);
        assert!(path_owned_by(".opencode/agents/x", &[".opencode/"]) && !path_owned_by(".opencodex", &[".opencode"]));
    }
}

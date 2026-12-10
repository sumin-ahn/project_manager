//! engine.manifest 문법 (Python `domain/manifest_rules.py` 가운데 문서 검사가 쓰는 부분): 한 줄 읽기와 행 끝 표지, 읽기
//! 경로와 기록 경로의 바꿈, 출하 인벤토리 0건 오류 글. 설치·갱신이 쓰는 나머지는 6단계 몫이다.

use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};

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
}

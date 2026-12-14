//! 설치 규칙 (Python `domain/install_rules.py` 의 어댑터 등록부와 폴더 목록, 하네스 표·고르기, 설치 무게와 lite 고르기,
//! 자유서술 토큰, 인스턴스 소유 파일 선언, `infra/install_source.py` 의 `_full_relpath_for_lite`·`_iter_source_files` 고르기).
//!
//! Python 은 등록부 값의 모양을 실행 때 확인한다. Rust 등록부는 형이 정해진 상수라 그 확인이 없다. 옛 하네스 별칭
//! (`LEGACY_HARNESS_ALIASES`, 빈 표)과 그 갈래는 옮기지 않는다(제거 기준 C1).

use pm_pycompat::pyfmt::py_strip;
use std::fmt;

/// `ADD_HARNESS_ADAPTER` — (하네스, 어댑터 폴더, 뿌리 문서). 등록 순서 그대로.
pub const ADD_HARNESS_ADAPTER: [(&str, &[&str], &str); 3] = [
    ("claude", &[".claude"], "CLAUDE.md"),
    ("opencode", &[".opencode"], "AGENTS.md"),
    ("codex", &[".codex", ".agents"], "AGENTS.md"),
];

/// `HARNESS_TEMPLATE_DIRS` — 하네스 → `templates/` 아래 판 폴더 이름들(Python 표 차례).
pub const HARNESS_TEMPLATE_DIRS: [(&str, &[&str]); 3] =
    [("claude", &["claude_code"]), ("opencode", &["opencode"]), ("codex", &["codex"])];

/// `REGISTERED_HARNESSES` — 등록 하네스(표 차례).
pub const REGISTERED_HARNESSES: [&str; 3] = ["claude", "opencode", "codex"];

/// `HARNESS_ALL` — 등록 하네스 전부를 고르는 낱말.
pub const HARNESS_ALL: &str = "all";

/// `LITE_SUFFIX` — `X.lite.md` 는 진입 `X.md` 의 lite 변종이다.
pub const LITE_SUFFIX: &str = ".lite.md";

/// `FREE_FORM_TOKENS` — 채우기 단계가 채우는 자유서술 자리 표시(중괄호 포함).
pub const FREE_FORM_TOKENS: [&str; 3] = ["{{PROJECT_CONSTRAINTS}}", "{{PROTECTED_PATHS}}", "{{USER_GATE_ITEMS}}"];

/// `INSTANCE_OWNED_ADAPTER_FILES` — 하네스 → 채택자 소유로 출하하는 판 기준 경로(하네스별 판 manifest 에 등재하지 않는다).
/// 경로는 이름 차례다(Python frozenset 을 `sorted()` 로 보이는 차례).
pub const INSTANCE_OWNED_ADAPTER_FILES: [(&str, &[&str]); 3] = [
    ("claude", &[".claude/settings.json", "CLAUDE.md"]),
    ("opencode", &[".opencode/opencode.jsonc", "AGENTS.md"]),
    ("codex", &[".codex/config.toml", ".codex/hooks.json", "AGENTS.md"]),
];

/// 설치 무게(`WEIGHT_CHOICES` 의 `full`·`lite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Full,
    Lite,
}

impl Weight {
    /// `--weight` 값 글.
    pub fn name(self) -> &'static str {
        match self {
            Weight::Full => "full",
            Weight::Lite => "lite",
        }
    }
}

/// `parse_harness_selection` 의 거절(Python `ValueError`). 글은 Python 과 같다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessSelectionError {
    /// 쉼표로 나눈 항목 가운데 빈 것이 있다.
    EmptyItem,
    /// 등록 표와 `all` 밖의 이름(이름 차례, 겹침 없음).
    Unknown(Vec<String>),
}

impl HarnessSelectionError {
    pub const TYPE_NAME: &'static str = "ValueError";
}

impl fmt::Display for HarnessSelectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HarnessSelectionError::EmptyItem => write!(f, "--harness 선택에 빈 항목이 있습니다 — 예: claude,codex 또는 all"),
            HarnessSelectionError::Unknown(names) => write!(
                f,
                "미지원 harness: {} — 지원: {}; 조합은 콤마 구분, 전체는 all",
                names.join(", "),
                REGISTERED_HARNESSES.join(", ")
            ),
        }
    }
}

/// `adapter_directories()` — 어댑터 폴더를 등록 순서로, 겹침은 처음 것만.
pub fn adapter_directories() -> Vec<&'static str> {
    let mut directories: Vec<&'static str> = Vec::new();
    for (_, adapter_dirs, _) in ADD_HARNESS_ADAPTER {
        for directory in adapter_dirs {
            if !directories.contains(directory) {
                directories.push(directory);
            }
        }
    }
    directories
}

/// `parse_harness_selection(value)` — 쉼표로 나눠 앞뒤 공백을 떼고, `all` 은 등록 표 전부로 펼쳐 등록 표 차례의 겹치지 않는
/// 하네스 목록을 낸다(입력 차례는 결과에 영향이 없다). 빈 항목이나 모르는 이름은 거절이다.
pub fn parse_harness_selection(value: &str) -> Result<Vec<&'static str>, HarnessSelectionError> {
    let tokens: Vec<&str> = value.split(',').map(py_strip).collect();
    if tokens.iter().any(|token| token.is_empty()) {
        return Err(HarnessSelectionError::EmptyItem);
    }
    let mut unknown: Vec<String> = tokens
        .iter()
        .filter(|token| **token != HARNESS_ALL && !REGISTERED_HARNESSES.contains(token))
        .map(|token| token.to_string())
        .collect();
    unknown.sort();
    unknown.dedup();
    if !unknown.is_empty() {
        return Err(HarnessSelectionError::Unknown(unknown));
    }
    let all = tokens.contains(&HARNESS_ALL);
    Ok(REGISTERED_HARNESSES.into_iter().filter(|harness| all || tokens.contains(harness)).collect())
}

/// 경로의 마지막 마디.
fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// `_full_relpath_for_lite(rel)` — `X.lite.md` 를 같은 폴더의 `X.md` 로.
fn full_relpath_for_lite(rel: &str) -> String {
    let name = file_name(rel);
    let parent = &rel[..rel.len() - name.len()];
    format!("{parent}{}.md", &name[..name.len() - LITE_SUFFIX.len()])
}

/// `_iter_source_files` 의 무게 고르기 — 판 기준 경로 목록(입력 차례)에서 (내는 자리, 원래 경로)를 낸다. `Full` 은 `*.lite.md`
/// 를 빼고, `Lite` 는 `X.lite.md` 를 `X.md` 자리에 내고 그 자리의 원래 `X.md` 를 뺀다.
pub fn lite_selection<'k>(rels: &[&'k str], weight: Weight) -> Vec<(String, &'k str)> {
    let is_lite = |rel: &str| file_name(rel).ends_with(LITE_SUFFIX);
    match weight {
        Weight::Full => rels.iter().filter(|rel| !is_lite(rel)).map(|rel| (rel.to_string(), *rel)).collect(),
        Weight::Lite => {
            let overridden: Vec<String> = rels.iter().filter(|rel| is_lite(rel)).map(|rel| full_relpath_for_lite(rel)).collect();
            rels.iter()
                .filter_map(|rel| {
                    if is_lite(rel) {
                        Some((full_relpath_for_lite(rel), *rel))
                    } else if overridden.iter().any(|full| full == rel) {
                        None
                    } else {
                        Some((rel.to_string(), *rel))
                    }
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_directories_keep_registry_order_without_duplicates() {
        assert_eq!(adapter_directories(), [".claude", ".opencode", ".codex", ".agents"]);
    }

    /// `all` 은 입력 차례와 무관하게 등록 표 차례로 펼친다(Python `test_all_is_derived_from_registry_and_auto_includes_fourth_harness`
    /// 의 차례 부분). 등록 하네스 목록·판 표·소유 표가 같은 하네스 집합을 같은 차례로 가진다.
    #[test]
    fn all_is_registry_order() {
        assert_eq!(parse_harness_selection("all").unwrap(), REGISTERED_HARNESSES);
        assert_eq!(parse_harness_selection("codex, all,claude").unwrap(), REGISTERED_HARNESSES);
        assert_eq!(parse_harness_selection("codex,claude").unwrap(), ["claude", "codex"]);
        let names = |table: &[(&'static str, &[&str])]| table.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        assert_eq!(names(&HARNESS_TEMPLATE_DIRS), REGISTERED_HARNESSES);
        assert_eq!(names(&INSTANCE_OWNED_ADAPTER_FILES), REGISTERED_HARNESSES);
        assert_eq!(ADD_HARNESS_ADAPTER.map(|(name, _, _)| name), REGISTERED_HARNESSES);
    }

    /// lite 고르기는 `X.md`·`X.lite.md` 를 함께 내지 않고 원래 lite 이름을 남기지 않는다.
    #[test]
    fn lite_selection_replaces_entry_documents() {
        let rels = ["CLAUDE.md", "CLAUDE.lite.md", "a/AGENTS.lite.md", "a/b.md", ".lite.md"];
        let full: Vec<String> = lite_selection(&rels, Weight::Full).into_iter().map(|(dest, _)| dest).collect();
        assert_eq!(full, ["CLAUDE.md", "a/b.md"]);
        let lite = lite_selection(&rels, Weight::Lite);
        assert_eq!(
            lite,
            [
                ("CLAUDE.md".to_string(), "CLAUDE.lite.md"),
                ("a/AGENTS.md".to_string(), "a/AGENTS.lite.md"),
                ("a/b.md".to_string(), "a/b.md"),
                (".md".to_string(), ".lite.md"),
            ]
        );
    }
}

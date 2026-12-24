//! 설치 규칙 (Python `domain/install_rules.py` 의 어댑터 등록부와 폴더 목록, 하네스 표·고르기, 설치 무게와 lite 고르기,
//! 자유서술 토큰, 인스턴스 소유 파일 선언, `infra/install_source.py` 의 `_full_relpath_for_lite`·`_iter_source_files` 고르기).
//! R6-02 몫: 백업 폴더·인스턴스 wiki 상수, 중립 진입 문서 그룹, manifest 소유 판정, `git status` 바뀐 경로 읽기, 카드
//! 다시 열기 알림(Python `install_files`·`install_git`·`agent_cards` 의 순수 함수).
//!
//! Python 은 등록부 값의 모양을 실행 때 확인한다. Rust 등록부는 형이 정해진 상수라 그 확인이 없다. 옛 하네스 별칭
//! (`LEGACY_HARNESS_ALIASES`, 빈 표)과 그 갈래는 옮기지 않는다(제거 기준 C1).

use crate::render_rules::CARD_HARNESS_BY_ADAPTER_DIR;
use pm_pycompat::pyfmt::py_strip;
use std::collections::BTreeSet;
use std::fmt;

/// `ADD_HARNESS_ADAPTER` — (하네스, 어댑터 폴더, 뿌리 문서). 등록 순서 그대로.
pub const ADD_HARNESS_ADAPTER: [(&str, &[&str], &str); 4] = [
    ("claude", &[".claude"], "CLAUDE.md"),
    ("opencode", &[".opencode"], "AGENTS.md"),
    ("codex", &[".codex", ".agents/skills"], "AGENTS.md"),
    ("agy", &[".agents/skills", ".agents/hooks.json"], "AGENTS.md"),
];

/// `HARNESS_TEMPLATE_DIRS` — 하네스 → `templates/` 아래 판 폴더 이름들(Python 표 차례).
pub const HARNESS_TEMPLATE_DIRS: [(&str, &[&str]); 4] =
    [("claude", &["claude_code"]), ("opencode", &["opencode"]), ("codex", &["codex"]), ("agy", &["agy"])];

/// `REGISTERED_HARNESSES` — 등록 하네스(표 차례).
pub const REGISTERED_HARNESSES: [&str; 4] = ["claude", "opencode", "codex", "agy"];

/// `HARNESS_ALL` — 등록 하네스 전부를 고르는 낱말.
pub const HARNESS_ALL: &str = "all";

/// `LITE_SUFFIX` — `X.lite.md` 는 진입 `X.md` 의 lite 변종이다.
pub const LITE_SUFFIX: &str = ".lite.md";

/// `FREE_FORM_TOKENS` — 채우기 단계가 채우는 자유서술 자리 표시(중괄호 포함).
pub const FREE_FORM_TOKENS: [&str; 3] = ["{{PROJECT_CONSTRAINTS}}", "{{PROTECTED_PATHS}}", "{{USER_GATE_ITEMS}}"];

/// `INSTANCE_OWNED_ADAPTER_FILES` — 하네스 → 채택자 소유로 출하하는 판 기준 경로(하네스별 판 manifest 에 등재하지 않는다).
/// 경로는 이름 차례다(Python frozenset 을 `sorted()` 로 보이는 차례).
pub const INSTANCE_OWNED_ADAPTER_FILES: [(&str, &[&str]); 4] = [
    ("claude", &[".claude/settings.json", "CLAUDE.md"]),
    ("opencode", &[".opencode/opencode.jsonc", "AGENTS.md"]),
    ("codex", &[".codex/config.toml", ".codex/hooks.json", "AGENTS.md"]),
    ("agy", &[".agents/hooks.json", "AGENTS.md"]),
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
    pub const TYPE_NAME: &'static str = "값 오류";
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

// ── 설치 파일 쓰기의 규칙 (R6-02, Python `domain/install_rules.py`·`infra/install_files.py`·`infra/install_git.py`·
// `app/agent_cards.py` 의 순수 부분) ──

/// `BACKUP_DIR_NAME` — 설치가 덮기 전 사본을 모으는 홈 뿌리 폴더(`<이름>/<날짜>/<상대 경로>`).
pub const BACKUP_DIR_NAME: &str = ".pm_import_backups";
/// `INSTANCE_SHARED_WIKI_PREFIX` — 설치 하네스 전원이 같은 물리 문서를 읽는 범위(인스턴스 wiki).
pub const INSTANCE_SHARED_WIKI_PREFIX: &str = ".project_manager/wiki/";
/// 둘 이상의 하네스가 함께 읽는 출하 자리와 독자. 독자 차례가 원본을 고르는 차례다.
pub const SHARED_ADAPTER_PATHS: [(&str, &[&str]); 2] = [("AGENTS.md", &["codex", "opencode", "agy"]), (".agents/skills", &["codex", "agy"])];
/// 카드를 쓴 실행의 다시 열기 알림(`SESSION_REOPEN_NOTICE`). 이 문장은 여기 한 곳에서만 나온다.
pub const SESSION_REOPEN_NOTICE: &str = "Claude·Codex 세션은 새로 열면 새 카드를 쓴다.";
/// 열린 세션이 시작 때 읽은 카드로 위임하는 하네스(`_REOPEN_HARNESSES`).
const REOPEN_HARNESSES: [&str; 2] = ["claude", "codex"];
/// 카드 폴더 이름과 카드 경로의 성분 수(`<어댑터>/agents/<파일>`).
const CARD_FOLDER: &str = "agents";
const CARD_PATH_PARTS: usize = 3;

/// 경로가 공유 자리이거나 그 아래면 그 자리의 독자(원본을 고르는 차례). 공유 자리 밖이면 비어 있다.
pub fn shared_path_readers(rel: &str) -> &'static [&'static str] {
    SHARED_ADAPTER_PATHS.iter().find(|(path, _)| rel == *path || rel.starts_with(&format!("{path}/"))).map_or(&[], |(_, readers)| *readers)
}

/// 고른 하네스 가운데 그 자리의 독자가 둘 이상이면 차례의 첫 독자(원본 하네스), 하나 이하면 None.
pub fn shared_path_source(rel: &str, harnesses: &[&str]) -> Option<&'static str> {
    let chosen: Vec<&'static str> = shared_path_readers(rel).iter().copied().filter(|reader| harnesses.contains(reader)).collect();
    (chosen.len() > 1).then(|| chosen[0])
}

/// `_is_render_managed(rel, managed)` — 경로가 manifest 경로와 같거나(파일) 그 폴더 아래인가.
pub fn is_render_managed(rel: &str, managed: &BTreeSet<String>) -> bool {
    managed.iter().any(|path| rel == path || rel.starts_with(&format!("{}/", path.trim_end_matches('/'))))
}

/// `_in_adapter_namespace(rel, adapter_dirs, root_doc, owned_paths, added_harness_render_paths)` — 추가 하네스의 복사 범위인가. 범위는
/// (어댑터 폴더 아래, 뿌리 문서, 그 판의 `@render` 선언 아래) 가운데 하나이고, 홈이 이미 소유한 경로 아래는 뺀다(R6-01 이 넘김).
pub fn in_adapter_namespace(rel: &str, adapter_dirs: &[&str], root_doc: &str, owned_paths: &BTreeSet<String>, render_paths: &BTreeSet<String>) -> bool {
    let in_scope = rel == root_doc
        || adapter_dirs.iter().any(|dir| rel == *dir || rel.starts_with(&format!("{dir}/")))
        || is_render_managed(rel, render_paths);
    in_scope && !is_render_managed(rel, owned_paths)
}

/// `_is_notation_fallback_scope(rel)` — manifest 소유자가 없을 때 설치 하네스 전체 표기를 써도 되는 경로(인스턴스 wiki 아래).
pub fn is_notation_fallback_scope(rel: &str) -> bool {
    rel.starts_with(INSTANCE_SHARED_WIKI_PREFIX)
}

/// `_parse_status_dirty(porcelain_z)` — `git status --porcelain -z` 의 바뀐·추적 안 된 경로 집합. 항목은 두 글자 상태, 공백,
/// 경로이고 이름 바꾸기·복사(`R`·`C` 로 시작)는 다음 칸(옛 경로)을 건너뛴다.
pub fn parse_status_dirty(porcelain_z: &str) -> BTreeSet<String> {
    let mut dirty = BTreeSet::new();
    let parts: Vec<&str> = porcelain_z.split('\0').collect();
    let mut index = 0;
    while index < parts.len() {
        let entry = parts[index];
        if entry.is_empty() {
            index += 1;
            continue;
        }
        let path: String = entry.chars().skip(3).collect();
        if !path.is_empty() {
            dirty.insert(path);
        }
        index += if entry.starts_with(['R', 'C']) { 2 } else { 1 };
    }
    dirty
}

/// Python `PurePosixPath(rel).parts` — 겹친 `/`·`.` 성분을 버리고, 절대 경로면 첫 성분이 `/` 다.
fn posix_parts(rel: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = Vec::new();
    if rel.starts_with('/') {
        parts.push("/");
    }
    parts.extend(rel.split('/').filter(|part| !part.is_empty() && *part != "."));
    parts
}

/// `session_reopen_notice(relpaths)` — 쓴 경로 가운데 Claude·Codex 카드(`<어댑터>/agents/<파일>`, 점으로 시작하는 파일은 카드가
/// 아니다)가 하나라도 있으면 다시 열기 알림.
pub fn session_reopen_notice<S: AsRef<str>>(relpaths: &[S]) -> Option<&'static str> {
    relpaths.iter().any(|relpath| {
        let parts = posix_parts(relpath.as_ref());
        parts.len() == CARD_PATH_PARTS
            && parts[1] == CARD_FOLDER
            && !parts[2].starts_with('.')
            && CARD_HARNESS_BY_ADAPTER_DIR.iter().any(|(dir, harness)| *dir == parts[0] && REOPEN_HARNESSES.contains(harness))
    })
    .then_some(SESSION_REOPEN_NOTICE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 공유 자리의 원본은 고른 독자가 둘 이상일 때 차례(codex, opencode, agy)의 첫 하네스다. 독자 표는 등록부에서 그 자리를 어댑터 자리나
    /// 뿌리 문서로 가진 하네스와 같다(하네스를 더하고 독자 표를 빠뜨리면 걸린다).
    #[test]
    fn shared_path_source_follows_the_reader_order() {
        for (harnesses, agents_md, skills) in [
            (&["claude"][..], None, None),
            (&["codex"], None, None),
            (&["opencode"], None, None),
            (&["agy"], None, None),
            (&["opencode", "codex"], Some("codex"), None),
            (&["codex", "agy"], Some("codex"), Some("codex")),
            (&["opencode", "agy"], Some("opencode"), None),
            (&["claude", "opencode", "codex", "agy"], Some("codex"), Some("codex")),
        ] {
            assert_eq!(shared_path_source("AGENTS.md", harnesses), agents_md, "{harnesses:?}");
            assert_eq!(shared_path_source(".agents/skills/pm-qa/SKILL.md", harnesses), skills, "{harnesses:?}");
            assert_eq!(shared_path_source(".agents/skillsX/a", harnesses), None);
            assert_eq!(shared_path_source(".codex/config.toml", harnesses), None);
        }
        for (path, readers) in SHARED_ADAPTER_PATHS {
            let mut registered: Vec<&str> =
                ADD_HARNESS_ADAPTER.iter().filter(|(_, dirs, root_doc)| dirs.contains(&path) || *root_doc == path).map(|(name, _, _)| *name).collect();
            let mut readers = readers.to_vec();
            registered.sort_unstable();
            readers.sort_unstable();
            assert_eq!(readers, registered, "{path}");
        }
    }

    /// manifest 소유 판정은 파일 정확 일치와 폴더 접두(경계 지킴)다.
    #[test]
    fn render_managed_matches_files_and_folders_on_boundaries() {
        let managed: BTreeSet<String> = [".claude/skills/".to_string(), "CLAUDE.md".to_string()].into();
        assert!(is_render_managed(".claude/skills/x/SKILL.md", &managed));
        assert!(is_render_managed("CLAUDE.md", &managed));
        assert!(!is_render_managed(".claude/skillsX/a", &managed));
        assert!(!is_render_managed("CLAUDE.md.bak", &managed));
        assert!(is_notation_fallback_scope(".project_manager/wiki/status.md"));
        assert!(!is_notation_fallback_scope(".project_manager/tools/x.py"));
    }

    /// 이름 바꾸기 항목의 옛 경로를 바뀐 파일로 세지 않는다(Python `test_parse_status_dirty_handles_rename_old_path`).
    #[test]
    fn status_dirty_skips_the_old_path_of_renames() {
        let dirty = parse_status_dirty("R  new.md\0old.md\0 M a.txt\0?? b/\0\0");
        assert_eq!(dirty, ["a.txt", "b/", "new.md"].map(String::from).into());
        assert!(parse_status_dirty("").is_empty());
    }

    /// 다시 열기 알림은 Claude·Codex 카드 폴더의 점으로 시작하지 않는 파일에만(Python
    /// `test_reopen_notice_ignores_the_card_folder_ignore_file`).
    #[test]
    fn reopen_notice_only_for_claude_and_codex_cards() {
        assert_eq!(session_reopen_notice(&[".claude/agents/developer.md"]), Some(SESSION_REOPEN_NOTICE));
        assert_eq!(session_reopen_notice(&[".codex/agents/pm.toml"]), Some(SESSION_REOPEN_NOTICE));
        assert_eq!(session_reopen_notice(&[".claude/agents/.gitignore"]), None);
        assert_eq!(session_reopen_notice(&[".opencode/agents/pm.md"]), None);
        assert_eq!(session_reopen_notice(&[".claude/agents/sub/x.md", "x/agents/y.md"]), None);
        assert_eq!(session_reopen_notice::<&str>(&[]), None);
    }

    #[test]
    fn adapter_directories_keep_registry_order_without_duplicates() {
        assert_eq!(adapter_directories(), [".claude", ".opencode", ".codex", ".agents/skills", ".agents/hooks.json"]);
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

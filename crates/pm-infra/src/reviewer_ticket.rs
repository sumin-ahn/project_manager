//! 추가 리뷰어 티켓 읽기 (Python `infra/round_store.py` 의 R4-03 넘김 10정의와 `pm_paths._scope_from_initial_pm_home`): 티켓 파일 찾기,
//! touches·본문·머리말 읽기, 선별 본문 머리, 범위 원천 판정.
//!
//! 티켓 찾기는 상태 폴더 전체(초안 폴더 빼기)에서 머리말 id 가 정확히 같은 파일만 본다. 슬러그 없는 이름(`T-NNNN.md`)의 대체 조회는
//! 옮기지 않았다(D14, P5. board 는 `T-NNNN-<슬러그>.md` 만 만든다). 대상 거절(`TargetRepoResolutionError`)은 안쪽 값이고, 파일 읽기의
//! OS·디코드 실패와 YAML 머리말 해석 실패는 엔진 오류다(D18).

use crate::fs::read_text;
use crate::paths::{display, tickets_dir, TargetRepoResolutionError};
use crate::ticket_store::{canonical_ticket_id, load_ticket, sorted_glob};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::markdown_text::without_bom;
use pm_core::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 머리말 여는 줄과 닫는 줄.
const FRONTMATTER_OPEN: &str = "---\n";
const FRONTMATTER_CLOSE: &str = "\n---\n";
/// 머리말 값이 없을 때의 선별 머리 표시.
const UNKNOWN_VALUE: &str = "(미상)";
/// touches 값에서 떼는 따옴표.
const QUOTES: [char; 2] = ['"', '\''];

type Lookup<T> = Result<Result<T, TargetRepoResolutionError>, EngineError>;

fn refused(text: String) -> TargetRepoResolutionError {
    TargetRepoResolutionError(text)
}

fn unsafe_id_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\\/*?\[\]]").expect("상수 정규식"))
}

/// `_find_ticket_file(home, ticket_id)` — board 상태 폴더(초안 폴더 빼기)에서 머리말 id 가 정확히 같은 티켓 파일. 이름 꼴이 안전하지
/// 않거나 못 찾으면 거절이다.
pub fn find_ticket_file(home: &Home, ticket_id: &str) -> Lookup<PathBuf> {
    if ticket_id.is_empty() || unsafe_id_pattern().is_match(ticket_id) {
        return Ok(Err(refused(format!("ticket id 형식이 안전하지 않습니다: {}", py_repr_str(ticket_id)))));
    }
    let tickets = tickets_dir(home);
    for status in STATUS_DIRS {
        for path in sorted_glob(&tickets.join(status), &format!("{ticket_id}-*.md"))? {
            if canonical_ticket_id(&path)?.as_deref() == Some(ticket_id) {
                return Ok(Ok(path));
            }
        }
    }
    Ok(Err(refused(format!("ticket {ticket_id} 을 해소된 board에서 찾지 못했습니다: {}", display(&tickets)))))
}

/// `parse_ticket_touches(home, ticket_id)` — (touches, 그 티켓 파일). 본문 준비가 같은 파일을 다시 쓴다.
pub fn parse_ticket_touches(home: &Home, ticket_id: &str) -> Lookup<(Vec<String>, PathBuf)> {
    let path = match find_ticket_file(home, ticket_id)? {
        Ok(path) => path,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(parse_touches_from_file(&path)?.map(|touches| (touches, path)))
}

/// `_split_ticket_frontmatter(text, source=)` — (머리말 원문, 본문). 맨 앞 BOM 은 떼고 판정한다. 여는 줄이 있는데 닫는 줄이 없으면
/// 거절이다.
pub fn split_ticket_frontmatter<'t>(text: &'t str, source: &Path) -> Result<(Option<&'t str>, &'t str), TargetRepoResolutionError> {
    let text = without_bom(text);
    let Some(after_open) = text.strip_prefix(FRONTMATTER_OPEN) else { return Ok((None, text)) };
    match after_open.find(FRONTMATTER_CLOSE) {
        Some(end) => Ok((Some(&after_open[..end]), &after_open[end + FRONTMATTER_CLOSE.len()..])),
        None => Err(refused(format!("ticket frontmatter가 닫히지 않았습니다: {}", display(source)))),
    }
}

/// `_load_ticket_text_and_body(path)` — (전문, 머리말을 뗀 본문). 전문은 범용 개행으로 읽은 그대로다(BOM 포함).
pub fn load_ticket_text_and_body(path: &Path) -> Lookup<(String, String)> {
    let raw = read_text(path).map_err(EngineError::from)?;
    let body = match split_ticket_frontmatter(&raw, path) {
        Ok((_, body)) => body.to_string(),
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(Ok((raw, body)))
}

struct TouchesPatterns {
    key: Regex,
    empty_inline: Regex,
    inline: Regex,
    block: Regex,
    key_prefix: Regex,
    item: Regex,
}

fn touches_patterns() -> &'static TouchesPatterns {
    static PATTERNS: OnceLock<TouchesPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| TouchesPatterns {
        key: Regex::new(r"^touches\s*:").expect("상수 정규식"),
        empty_inline: Regex::new(r"^touches\s*:\s*\[\s*\]\s*$").expect("상수 정규식"),
        inline: Regex::new(r"^touches\s*:\s*\[(.+)\]").expect("상수 정규식"),
        block: Regex::new(r"^touches\s*:\s*$").expect("상수 정규식"),
        key_prefix: Regex::new(r"^touches\s*:\s*").expect("상수 정규식"),
        item: Regex::new(r"^\s*-\s+(.+)$").expect("상수 정규식"),
    })
}

/// Python `s.strip().strip("\"'")`.
fn unquoted(value: &str) -> &str {
    py_strip(value).trim_matches(QUOTES)
}

/// 머리말 원문에서 touches 를 읽는다(인라인 목록, 빈 목록, 블록 목록, 스칼라 하나).
fn touches_of(frontmatter: &str) -> Vec<String> {
    let patterns = touches_patterns();
    let mut touches: Vec<String> = Vec::new();
    let mut in_touches = false;
    for line in py_splitlines(frontmatter, false) {
        if patterns.key.is_match(line) {
            in_touches = false;
            if patterns.empty_inline.is_match(line) {
                touches.clear();
            } else if let Some(inline) = patterns.inline.captures(line) {
                touches = inline[1].split(',').map(unquoted).filter(|item| !item.is_empty()).map(str::to_string).collect();
            } else if patterns.block.is_match(line) {
                in_touches = true;
            } else {
                let rest = patterns.key_prefix.replace(line, "");
                let value = unquoted(&rest);
                if !value.is_empty() {
                    touches = vec![value.to_string()];
                }
            }
        } else if in_touches {
            if let Some(item) = patterns.item.captures(line) {
                touches.push(unquoted(&item[1]).to_string());
            } else if line.chars().next().is_some_and(|first| !first.is_whitespace()) {
                in_touches = false;
            }
        }
    }
    touches
}

/// `_parse_touches_from_file(path)` — 티켓 머리말의 touches(머리말이 없으면 빈 목록).
pub fn parse_touches_from_file(path: &Path) -> Lookup<Vec<String>> {
    let text = read_text(path).map_err(EngineError::from)?;
    Ok(split_ticket_frontmatter(&text, path).map(|(frontmatter, _)| frontmatter.map(touches_of).unwrap_or_default()))
}

/// `_parse_frontmatter_scalar(path, key)` — board 와 같은 YAML 로 읽은 머리말의 글 값(앞뒤 공백을 걷고 비면 None, 글이 아니면 None).
fn frontmatter_scalar(path: &Path, key: &str) -> Result<Option<String>, EngineError> {
    let (frontmatter, _) = load_ticket(path).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
    let value = match &frontmatter {
        Value::Map(_) => frontmatter.get(key),
        _ => None,
    };
    Ok(match value {
        Some(Value::Str(text)) => Some(py_strip(text)).filter(|text| !text.is_empty()).map(str::to_string),
        _ => None,
    })
}

/// `_ticket_body_selection_header(path, ticket_id)` — 선별 본문 앞 머리(`id=… · title=… · touches=[…] · estimate=…`). title·estimate 는
/// board 와 같은 YAML 값이다.
pub fn ticket_body_selection_header(path: &Path, ticket_id: &str) -> Lookup<String> {
    let title = frontmatter_scalar(path, "title")?;
    let touches = match parse_touches_from_file(path)? {
        Ok(touches) => touches,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let estimate = frontmatter_scalar(path, "estimate")?;
    Ok(Ok(format!(
        "id={ticket_id} · title={} · touches=[{}] · estimate={}",
        title.as_deref().unwrap_or(UNKNOWN_VALUE),
        touches.join(", "),
        estimate.as_deref().unwrap_or(UNKNOWN_VALUE)
    )))
}

/// `_scope_from_initial_pm_home(ticket_selected=, explicit_paths=)` — 이번 검토 범위를 최초 PM 홈 설정에서 얻었는가(소유 PM 홈 대조
/// 대상).
pub fn scope_from_initial_pm_home(ticket_selected: bool, explicit_paths: bool) -> bool {
    !ticket_selected && !explicit_paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::Fixture;
    use crate::paths::home_at;

    /// board 상태 폴더가 있는 시험 홈.
    struct Board {
        fixture: Fixture,
    }

    impl Board {
        fn new() -> Board {
            let fixture = Fixture::new();
            for status in STATUS_DIRS.iter() {
                std::fs::create_dir_all(fixture.root().join(".project_manager/board/tickets").join(status)).unwrap();
            }
            Board { fixture }
        }

        fn home(&self) -> Home {
            home_at(self.fixture.root(), None, None).unwrap()
        }

        fn put(&self, status: &str, name: &str, text: &str) -> PathBuf {
            let path = self.fixture.root().join(".project_manager/board/tickets").join(status).join(name);
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    fn ticket(id: &str, extra: &str) -> String {
        format!("---\nid: {id}\ntitle: 제목\n{extra}---\n# {id}\n본문\n")
    }

    /// Python `test_ticket_body_real_board_lookup_is_exact_across_status_dirs` — 앞이 같은 다른 id 를 고르지 않고, 상태 폴더마다 찾는다.
    #[test]
    fn ticket_body_real_board_lookup_is_exact_across_status_dirs() {
        let board = Board::new();
        board.put("open", "T-0001-001-a.md", &ticket("T-0001-001", ""));
        let exact = board.put("done", "T-0001-b.md", &ticket("T-0001", ""));
        assert_eq!(find_ticket_file(&board.home(), "T-0001").unwrap().unwrap(), exact);
        let draft = board.put("draft", "T-0008-d.md", &ticket("T-0008", ""));
        assert_eq!(find_ticket_file(&board.home(), "T-0008").unwrap().unwrap(), draft);
        let refusal = find_ticket_file(&board.home(), "T-0009").unwrap().unwrap_err().0;
        assert!(refusal.starts_with("ticket T-0009 을 해소된 board에서 찾지 못했습니다: "), "{refusal}");
    }

    /// Python `test_additional_reviewer_resolves_ticket_in_every_status_dir`.
    #[test]
    fn additional_reviewer_resolves_ticket_in_every_status_dir() {
        let board = Board::new();
        for (index, status) in STATUS_DIRS.iter().enumerate() {
            let id = format!("T-010{index}");
            let path = board.put(status, &format!("{id}-x.md"), &ticket(&id, "touches: [src/]\n"));
            assert_eq!(parse_ticket_touches(&board.home(), &id).unwrap().unwrap(), (vec!["src/".to_string()], path));
        }
    }

    /// D14 — 슬러그 없는 이름(`T-NNNN.md`)은 찾지 않는다. 안전하지 않은 이름은 거절이다.
    #[test]
    fn slugless_name_is_not_a_fallback_and_unsafe_ids_are_refused() {
        let board = Board::new();
        board.put("open", "T-0007.md", &ticket("T-0007", ""));
        assert!(find_ticket_file(&board.home(), "T-0007").unwrap().is_err());
        for bad in ["", "T-1/2", "T-*", "T-[1]", "a\\b", "T-?"] {
            let refusal = find_ticket_file(&board.home(), bad).unwrap().unwrap_err().0;
            assert_eq!(refusal, format!("ticket id 형식이 안전하지 않습니다: {}", py_repr_str(bad)));
        }
    }

    /// Python `test_unterminated_frontmatter_fails_loud_for_body_and_touches`.
    #[test]
    fn unterminated_frontmatter_fails_loud_for_body_and_touches() {
        let board = Board::new();
        let path = board.put("open", "T-0002-x.md", "---\nid: T-0002\ntouches: [a]\n# 본문\n");
        let expected = format!("ticket frontmatter가 닫히지 않았습니다: {}", display(&path));
        assert_eq!(load_ticket_text_and_body(&path).unwrap().unwrap_err().0, expected);
        assert_eq!(parse_touches_from_file(&path).unwrap().unwrap_err().0, expected);
    }

    /// Python `test_external_parse_touches_legacy_reads_wiki` — board 폴더가 없으면 wiki 아래 tickets 를 읽는다.
    #[test]
    fn external_parse_touches_legacy_reads_wiki() {
        let fixture = Fixture::new();
        let dir = fixture.root().join(".project_manager/wiki/tickets/open");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("T-0003-w.md"), ticket("T-0003", "touches:\n  - legacy/a.py\n")).unwrap();
        let home = home_at(fixture.root(), None, None).unwrap();
        assert_eq!(parse_ticket_touches(&home, "T-0003").unwrap().unwrap().0, ["legacy/a.py"]);
    }

    /// Python `test_external_parse_touches_reads_board_not_stale_wiki`.
    #[test]
    fn external_parse_touches_reads_board_not_stale_wiki() {
        let board = Board::new();
        board.put("open", "T-0004-b.md", &ticket("T-0004", "touches: [board/x.py]\n"));
        let wiki = board.fixture.root().join(".project_manager/wiki/tickets/open");
        std::fs::create_dir_all(&wiki).unwrap();
        std::fs::write(wiki.join("T-0004-w.md"), ticket("T-0004", "touches: [stale/x.py]\n")).unwrap();
        assert_eq!(parse_ticket_touches(&board.home(), "T-0004").unwrap().unwrap().0, ["board/x.py"]);
    }

    /// touches 꼴 — 인라인(따옴표), 빈 인라인, 블록 목록(들여쓰지 않은 다음 키에서 끝), 스칼라 하나, 머리말 없음.
    #[test]
    fn touches_shapes() {
        let read = |front: &str| touches_of(front);
        assert_eq!(read("touches: [\"a.py\", 'b/', , c]"), ["a.py", "b/", "c"]);
        assert_eq!(read("touches: [a]\ntouches: []"), Vec::<String>::new());
        assert_eq!(read("touches:\n  - x\n  - \"y z\"\n\n  # 주석\nother: 1\n  - not"), ["x", "y z"]);
        assert_eq!(read("touches: 'single/path'"), ["single/path"]);
        assert_eq!(read("touches:   "), Vec::<String>::new());
        let board = Board::new();
        let bare = board.put("open", "T-0005-x.md", "# 머리말 없음\n");
        assert_eq!(parse_touches_from_file(&bare).unwrap().unwrap(), Vec::<String>::new());
    }

    /// Python `test_bom_ticket_touches_read_like_plain_ticket` — 맨 앞 BOM 은 떼고 판정한다(전문은 그대로).
    #[test]
    fn bom_ticket_touches_read_like_plain_ticket() {
        let board = Board::new();
        let path = board.put("open", "T-0006-x.md", &format!("\u{feff}{}", ticket("T-0006", "touches: [src/a.py]\n")));
        assert_eq!(parse_touches_from_file(&path).unwrap().unwrap(), ["src/a.py"]);
        let (raw, body) = load_ticket_text_and_body(&path).unwrap().unwrap();
        assert!(raw.starts_with('\u{feff}'));
        assert_eq!(body, "# T-0006\n본문\n");
    }

    /// Python `test_estimate_is_read_as_yaml_not_as_a_regex_tail`(7) — estimate·title 은 YAML 값이다(주석 꼬리, 따옴표, 글 아닌 값).
    #[test]
    fn estimate_is_read_as_yaml_not_as_a_regex_tail() {
        let board = Board::new();
        for (index, (line, expected)) in [
            ("estimate: small # reviewed", "small"),
            ("estimate: \"large\"", "large"),
            ("estimate: '  medium  '", "medium"),
            ("estimate: 3", "(미상)"),
            ("estimate: [a, b]", "(미상)"),
            ("estimate: ''", "(미상)"),
            ("estimate:", "(미상)"),
        ]
        .iter()
        .enumerate()
        {
            let id = format!("T-02{index:02}");
            let path = board.put("open", &format!("{id}-e.md"), &format!("---\nid: {id}\ntitle: 제목 # 꼬리\ntouches: [a, b]\n{line}\n---\n본문\n"));
            let header = ticket_body_selection_header(&path, &id).unwrap().unwrap();
            assert_eq!(header, format!("id={id} · title=제목 · touches=[a, b] · estimate={expected}"), "{line}");
        }
    }

    /// 머리말 YAML 이 깨졌으면 선별 머리 읽기는 엔진 오류다(Python traceback).
    #[test]
    fn broken_yaml_frontmatter_is_an_engine_error_for_the_header() {
        let board = Board::new();
        let path = board.put("open", "T-0300-y.md", "---\nid: T-0300\ntitle: [닫히지 않음\n---\n본문\n");
        assert!(ticket_body_selection_header(&path, "T-0300").is_err());
    }

    #[test]
    fn scope_comes_from_the_initial_pm_home_only_without_selectors() {
        assert!(scope_from_initial_pm_home(false, false));
        assert!(!scope_from_initial_pm_home(true, false));
        assert!(!scope_from_initial_pm_home(false, true));
    }
}

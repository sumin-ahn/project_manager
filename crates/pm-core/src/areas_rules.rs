//! areas.md 표 문법 (Python `domain/areas_rules.py` 일부).

use regex::Regex;
use std::sync::OnceLock;

pub const AREAS_COLUMNS: [&str; 11] = ["repo", "prefix", "git", "verify", "owner", "base", "protected", "area_owner", "ci", "ask", "release"];

fn sep_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\|[\s:|-]+\|?$").unwrap())
}

/// `_split_areas_row` — 표 행이 아니면 None.
pub fn split_areas_row(line: &str) -> Option<Vec<String>> {
    let s = pm_pycompat::pyfmt::py_strip(line);
    if !s.starts_with('|') || sep_re().is_match(s) {
        return None;
    }
    let inner = s.trim_matches('|');
    Some(inner.split('|').map(|c| pm_pycompat::pyfmt::py_strip(c).to_string()).collect())
}

/// `_areas_row_dict` — 데이터 행 → (칼럼명, 값) 목록.
pub fn areas_row_dict(header: &[String], cells: &[String]) -> Vec<(String, String)> {
    if cells.len() > header.len() {
        return cells
            .iter()
            .enumerate()
            .map(|(i, c)| (AREAS_COLUMNS.get(i).map(|s| s.to_string()).unwrap_or(format!("col{i}")), c.clone()))
            .collect();
    }
    // dict 컴프리헨션: 같은 칼럼명이 두 번이면 첫 자리에 뒤 값이 남는다.
    let mut row: Vec<(String, String)> = Vec::new();
    for (i, h) in header.iter().enumerate() {
        let value = cells.get(i).cloned().unwrap_or_default();
        match row.iter_mut().find(|(k, _)| k == h) {
            Some(slot) => slot.1 = value,
            None => row.push((h.clone(), value)),
        }
    }
    row
}

/// `_parse_areas` 의 글 처리 — (헤더, 행 목록).
pub fn parse_areas_text(text: &str) -> (Vec<String>, Vec<Vec<(String, String)>>) {
    let mut header: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for line in pm_pycompat::pyfmt::py_splitlines(text, false) {
        let Some(cells) = split_areas_row(line) else { continue };
        if header.is_empty() {
            header = cells.iter().map(|c| c.to_lowercase()).collect();
            continue;
        }
        rows.push(areas_row_dict(&header, &cells));
    }
    (header, rows)
}

pub fn row_get<'a>(row: &'a [(String, String)], key: &str) -> Option<&'a str> {
    row.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// `registered_repos` 의 행 부분 — `repo` 칸이 빈 글이 아닌 값의 집합.
pub fn registered_repos(rows: &[Vec<(String, String)>]) -> std::collections::BTreeSet<String> {
    rows.iter().filter_map(|row| row_get(row, "repo").filter(|r| !r.is_empty()).map(str::to_string)).collect()
}

/// `_areas_row_for_prefix` 의 행 부분 — `prefix` 칸이 `prefix` 와 같은 첫 행.
pub fn row_for_prefix<'a>(rows: &'a [Vec<(String, String)>], prefix: &str) -> Option<&'a Vec<(String, String)>> {
    rows.iter().find(|row| row_get(row, "prefix") == Some(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_table() {
        let text = "# Area\n\n| repo | prefix | area_owner |\n|---|---|---|\n| pm |  | me@x |\n| a | b | c | d |\n";
        let (header, rows) = parse_areas_text(text);
        assert_eq!(header, vec!["repo", "prefix", "area_owner"]);
        assert_eq!(row_get(&rows[0], "area_owner"), Some("me@x"));
        assert_eq!(row_get(&rows[0], "prefix"), Some(""));
        // 헤더보다 넓은 행은 canonical 순서로 읽는다.
        assert_eq!(row_get(&rows[1], "git"), Some("c"));
        // 같은 칸 이름은 Python dict 처럼 첫 자리에 뒤 값 하나다.
        let (_, dup) = parse_areas_text("| repo | repo | prefix |\n|---|---|---|\n| x | y | P |\n");
        assert_eq!(dup[0], vec![("repo".to_string(), "y".to_string()), ("prefix".to_string(), "P".to_string())]);
    }
}

// ── 보호 목록·칸 고치기·새 파일 글·좌표 판정 (Python `areas_rules.py`·`areas_store.py` 의 글 처리, 3단계 R3-01) ──

/// 보호 브랜치 기본값 — `protected` 칸이 비었거나 행이 없을 때.
pub const DEFAULT_PROTECTED: [&str; 3] = ["main", "master", "develop"];
/// 칸을 비우면 기본값으로 돌아간다는 글자 그대로의 값(`_PROTECTED_DEFAULT_LITERAL`).
pub const PROTECTED_DEFAULT_LITERAL: &str = "default";
/// areas.md 칸에 그대로 들어가면 표가 깨지는 글자.
pub const AREAS_CELL_BREAKERS: [char; 3] = ['|', '\n', '\r'];
/// 사용자 정보(`@` 앞)가 비밀일 수 있는 origin 주소 형식.
pub const ORIGIN_SCHEMES_WITH_SECRET_USERINFO: [&str; 2] = ["http", "https"];
/// `git symbolic-ref HEAD` 의 브랜치 접두.
pub const SYMREF_BRANCH_PREFIX: &str = "refs/heads/";
/// `_SELF_COORDINATES_UNKNOWN` — 첫 init 이 자기 행의 git·base 를 구하지 못했을 때(표준 오류). Rust 판은 "git 저장소 최상위가
/// 아니거나" 사유를 뺀다(그 갈래는 `HomeGitError` 로 거절한다, R3-06 설계 D6).
pub const SELF_COORDINATES_UNKNOWN: &str = "  ⚠ 자기 행의 git·base 를 기록하지 못했다 (HEAD 가 브랜치를 가리키지 않거나 origin 주소에 \
자격증명이 들어 있다). areas.md 의 그 행 `git`·`base` 칸을 채운 뒤 `pm config worktree add` 를 실행하라.";
/// 칸 고치기가 쓰는 칸 구분과 보호 목록 구분.
const CELL_SEPARATOR: &str = " | ";
const PROTECTED_SEPARATOR: char = ',';

/// `_validate_repo_name(name)` — `^[A-Za-z0-9][A-Za-z0-9_-]*$` 를 글 전체에 맞춘다(Python `fullmatch`, ASCII 만). 폴더 탈출·
/// 경로 구분자·공백·`.`·앞 `-`·빈 이름·끝 줄바꿈을 막는다.
pub fn validate_repo_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `_validate_protected_tokens(value)` — 브랜치 목록 또는 거절 사유 글. 형식만 본다(브랜치 실재는 보지 않는다).
pub fn validate_protected_tokens(value: &str) -> Result<Vec<String>, String> {
    use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};
    if py_strip(value).is_empty() {
        return Err(format!(
            "빈 보호목록은 지정할 수 없다 — 보호는 안전 기본값이 있어야 한다(\"보호 없음\"은 표현 불가). 기본값(main/master/develop)으로 되돌리려면 `{PROTECTED_DEFAULT_LITERAL}` 리터럴을 쓰라."
        ));
    }
    let mut tokens = Vec::new();
    for raw in value.split(PROTECTED_SEPARATOR) {
        let token = py_strip(raw);
        if token.is_empty() {
            return Err(format!(
                "보호목록 {} 에 빈 토큰이 있다(선/후행 쉼표·연속 쉼표) — `main,develop` 처럼 쉼표로만 구분하라.",
                py_repr_str(value)
            ));
        }
        if token.chars().any(py_isspace) {
            return Err(format!("보호 브랜치 {} 에 공백이 있다 — areas.md 는 공백-구분 표라 줄이 깨진다.", py_repr_str(token)));
        }
        if token.contains('|') {
            return Err(format!(
                "보호 브랜치 {} 에 `|` 가 있다 — markdown 표 구분자라 areas.md 줄이 깨진다.",
                py_repr_str(token)
            ));
        }
        tokens.push(token.to_string());
    }
    Ok(tokens)
}

/// 칸 고치기의 표 판정 거절. Display 는 Python `str(exc)` 와 같다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AreasCellError {
    /// 칸 이름이 정식 열이 아니다(ValueError). 칸 이름을 싣는다.
    UnknownColumn(String),
    /// 값에 파이프 문자·줄바꿈이 있다(ValueError). 값을 싣는다.
    BadValue(String),
    RepoNotFound { repo: String },
    DuplicateRepo { repo: String, count: usize },
    HeaderNotCanonical,
}

impl AreasCellError {
    pub fn type_name(&self) -> &'static str {
        match self {
            AreasCellError::UnknownColumn(_) | AreasCellError::BadValue(_) => "값 오류",
            AreasCellError::RepoNotFound { .. } => "AreasRepoNotFound",
            AreasCellError::DuplicateRepo { .. } => "AreasDuplicateRepo",
            AreasCellError::HeaderNotCanonical => "AreasHeaderNotCanonical",
        }
    }
}

impl std::fmt::Display for AreasCellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use pm_pycompat::pyfmt::py_repr_str;
        let columns = AREAS_COLUMNS.join(", ");
        match self {
            AreasCellError::UnknownColumn(column) => {
                write!(f, "알 수 없는 areas.md 칼럼 {} — 허용: {columns}", py_repr_str(column))
            }
            AreasCellError::BadValue(value) => {
                write!(f, "areas.md 셀 값에 `|`/개행을 쓸 수 없다(표 corruption): {}", py_repr_str(value))
            }
            AreasCellError::RepoNotFound { repo } => write!(f, "areas.md 에 repo {} 행이 없다", py_repr_str(repo)),
            AreasCellError::DuplicateRepo { repo, count } => {
                write!(f, "areas.md 에 repo {} 행이 {count}개 있다(중복)", py_repr_str(repo))
            }
            AreasCellError::HeaderNotCanonical => write!(
                f,
                "areas.md 머리가 정식 열 순서({columns})가 아니다. areas.md 는 바꾸지 않았다. 머리와 구분선을 다음 두 줄로 고친 뒤 다시 부른다.\n{}\n{}",
                areas_header_line(),
                areas_separator_line()
            ),
        }
    }
}

impl From<AreasCellError> for crate::exit::EngineError {
    fn from(error: AreasCellError) -> Self {
        crate::exit::EngineError::new(error.type_name(), error.to_string())
    }
}

/// `_areas_header_line` — 정식 머리 행(줄바꿈 없음).
pub fn areas_header_line() -> String {
    format!("| {} |", AREAS_COLUMNS.join(CELL_SEPARATOR))
}

/// `_areas_separator_line` — 정식 구분선(칸 수만큼 `---`, 줄바꿈 없음).
pub fn areas_separator_line() -> String {
    format!("|{}|", vec!["---"; AREAS_COLUMNS.len()].join("|"))
}

/// `_areas_new_file_text` — 새 areas.md 의 글(제목·설명 줄·정식 머리·구분선, LF).
pub fn areas_new_file_text() -> String {
    format!(
        "# Area Registry\n\n> per-repo 레지스트리: repo → prefix → git → verify → owner → base → protected → area_owner → ci → ask → release. 멀티-PM ID 네임스페이스 + worktree base 브랜치 + 보호 브랜치 + user 소유 + 검증 방법의 단일 진실. append-only (`merge=union`).\n> `pm board init` / `pm config repo add` 가 등록. prefix 유일성 = race-free ID 의 전제.\n\n{}\n{}\n",
        areas_header_line(),
        areas_separator_line()
    )
}

/// 정식이 아닌 머리와 구분선을 정식의 두 줄로 바꾼 글. 이미 정식이면 None 이다. 다른 줄은 바이트 그대로다. 칸이 모자란 행은 읽을 때 빈 칸이다.
/// 옛 머리의 칸이 정식 열의 앞부분이 아니면 행의 칸이 어긋나므로 `HeaderNotCanonical` 이다.
pub fn with_canonical_header(text: &str) -> Result<Option<String>, AreasCellError> {
    let lines = pm_pycompat::pyfmt::py_splitlines(text, true);
    let Some((at, cells)) = lines.iter().enumerate().find_map(|(at, line)| split_areas_row(line).map(|cells| (at, cells))) else { return Ok(None) };
    if cells.len() >= AREAS_COLUMNS.len() && cells.iter().zip(AREAS_COLUMNS).all(|(cell, name)| cell.to_lowercase() == name) {
        return Ok(None);
    }
    if !(cells.len() < AREAS_COLUMNS.len() && cells.iter().zip(AREAS_COLUMNS).all(|(cell, name)| cell.to_lowercase() == name)) {
        return Err(AreasCellError::HeaderNotCanonical);
    }
    let separator = lines.get(at + 1).is_some_and(|line| sep_re().is_match(pm_pycompat::pyfmt::py_strip(line)));
    let mut out = String::with_capacity(text.len() + 64);
    for (index, line) in lines.iter().enumerate() {
        let ending = crate::conf_schema::line_ending(line);
        match index {
            index if index == at => out.push_str(&format!("{}{ending}", areas_header_line())),
            index if separator && index == at + 1 => out.push_str(&format!("{}{ending}", areas_separator_line())),
            _ => out.push_str(line),
        }
    }
    Ok(Some(out))
}

/// `_areas_column_index` — 정식 머리에서 `column` 칸 번호. 머리가 정식 열로 시작하지 않으면 `HeaderNotCanonical`.
/// 머리에 없는 칸 이름은 `UnknownColumn` 이다(Python 은 `list.index` 의 ValueError, 칸 고치기는 그 전에 칸 이름을 거절한다).
pub fn areas_column_index(header_cells: &[String], column: &str) -> Result<usize, AreasCellError> {
    let canonical = header_cells.len() >= AREAS_COLUMNS.len()
        && header_cells.iter().zip(AREAS_COLUMNS).all(|(cell, name)| cell == name);
    if !canonical {
        return Err(AreasCellError::HeaderNotCanonical);
    }
    header_cells.iter().position(|cell| cell == column).ok_or_else(|| AreasCellError::UnknownColumn(column.to_string()))
}

/// `_areas_set_cell_text(text, repo, column, value)` — (새 글, 옛 값). 대상 행만 `| 칸 | … |` 로 다시 짓고(빈 칸은 공백 둘,
/// 모자란 칸은 빈 칸으로 채움) 원래 줄 끝을 둔다(Python 판은 `\r\n`·`\n` 밖의 줄 끝을 버린다, D12). 다른 줄은 바이트 그대로다.
pub fn areas_set_cell_text(text: &str, repo: &str, column: &str, value: &str) -> Result<(String, String), AreasCellError> {
    let mut header: Option<(Vec<String>, usize)> = None;
    let mut matches = 0;
    let mut old_value = String::new();
    let mut out = String::with_capacity(text.len());
    for line in pm_pycompat::pyfmt::py_splitlines(text, true) {
        let ending = crate::conf_schema::line_ending(line);
        let body = &line[..line.len() - ending.len()];
        let Some(mut cells) = split_areas_row(body) else {
            out.push_str(line);
            continue;
        };
        let Some((header_cells, column_index)) = &header else {
            let header_cells: Vec<String> = cells.iter().map(|cell| cell.to_lowercase()).collect();
            let column_index = areas_column_index(&header_cells, column)?;
            header = Some((header_cells, column_index));
            out.push_str(line);
            continue;
        };
        if row_get(&areas_row_dict(header_cells, &cells), "repo") != Some(repo) {
            out.push_str(line);
            continue;
        }
        matches += 1;
        if matches == 1 {
            old_value = cells.get(*column_index).cloned().unwrap_or_default();
        }
        if cells.len() <= *column_index {
            cells.resize(*column_index + 1, String::new());
        }
        cells[*column_index] = value.to_string();
        out.push_str(&format!("| {} |{ending}", cells.join(CELL_SEPARATOR)));
    }
    match matches {
        0 => Err(AreasCellError::RepoNotFound { repo: repo.to_string() }),
        1 => Ok((out, old_value)),
        count => Err(AreasCellError::DuplicateRepo { repo: repo.to_string(), count }),
    }
}

/// `repo` 칸이 `repo` 와 같은 첫 행(`_repo_protected`·`_repo_base`·`_repo_verify` 의 공통 규칙).
pub fn row_for_repo<'a>(rows: &'a [Vec<(String, String)>], repo: &str) -> Option<&'a Vec<(String, String)>> {
    rows.iter().find(|row| row_get(row, "repo") == Some(repo))
}

/// `_repo_protected` 의 해석 — 행 없음·칸 없음·빈 값·빈 토큰뿐이면 `DEFAULT_PROTECTED`.
pub fn protected_branches(row: Option<&Vec<(String, String)>>) -> Vec<String> {
    let raw = row.and_then(|row| row_get(row, "protected")).unwrap_or("");
    let branches: Vec<String> = raw
        .split(PROTECTED_SEPARATOR)
        .map(pm_pycompat::pyfmt::py_strip)
        .filter(|branch| !branch.is_empty())
        .map(str::to_string)
        .collect();
    if branches.is_empty() { DEFAULT_PROTECTED.iter().map(|name| name.to_string()).collect() } else { branches }
}

/// `urlsplit` 이 앞에서 떼는 글자(`_WHATWG_C0_CONTROL_OR_SPACE`, U+0000~U+0020)와 모두 지우는 글자.
fn is_c0_control_or_space(c: char) -> bool {
    c <= ' '
}
const UNSAFE_URL_CHARS: [char; 3] = ['\t', '\r', '\n'];
/// `urlsplit` 의 scheme 글자(`scheme_chars`) 가운데 글자·숫자 밖의 것.
const SCHEME_EXTRA_CHARS: [char; 3] = ['+', '-', '.'];
const NETLOC_PREFIX: &str = "//";
const NETLOC_DELIMITERS: [char; 3] = ['/', '?', '#'];

/// `urlsplit(url)` 의 scheme 이 http·https 이고 netloc 에 `@` 가 있는가. Python 3.12 `urlsplit` 의 앞 네 단계(앞 제어 글자·공백
/// 떼기, 탭·CR·LF 지우기, scheme 가르기, netloc 가르기)를 그대로 한다. IPv6 괄호 검사와 NFKC 검사는 하지 않는다(Python 은
/// 그 꼴에서 ValueError, D15).
pub fn origin_has_secret_userinfo(url: &str) -> bool {
    let cleaned: String = url.trim_start_matches(is_c0_control_or_space).chars().filter(|c| !UNSAFE_URL_CHARS.contains(c)).collect();
    let mut rest = cleaned.as_str();
    let mut scheme = String::new();
    if let Some(colon) = rest.find(':') {
        let head = &rest[..colon];
        let starts_with_letter = head.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if starts_with_letter && head.chars().all(|c| c.is_ascii_alphanumeric() || SCHEME_EXTRA_CHARS.contains(&c)) {
            scheme = head.to_ascii_lowercase();
            rest = &rest[colon + 1..];
        }
    }
    let netloc = match rest.strip_prefix(NETLOC_PREFIX) {
        Some(after) => &after[..after.find(NETLOC_DELIMITERS).unwrap_or(after.len())],
        None => "",
    };
    ORIGIN_SCHEMES_WITH_SECRET_USERINFO.contains(&scheme.as_str()) && netloc.contains('@')
}

/// 첫 표 행을 머리로 보고 `prefix` 칸마다 `new` 를 불러, 값을 주면 그 칸을 바꾼다. 바꾼 행은 `| 칸 | … |` 로 다시 쓰고 그 밖의 줄은 그대로
/// 둔다. 바꾼 행이 있으면 줄을 `\n` 으로 다시 잇고(원래 끝 줄바꿈이 있으면 붙인다) 없으면 글 그대로다. 입력은 줄바꿈을 `\n` 으로 번역해 읽은
/// 글이다. 돌려주는 수는 바꾼 행 수다.
pub fn replace_prefix_cells(text: &str, new: impl Fn(&str) -> Option<String>) -> (String, usize) {
    let mut header_seen = false;
    let mut prefix_index: Option<usize> = None;
    let mut changed = 0;
    let mut out: Vec<String> = Vec::new();
    for line in pm_pycompat::pyfmt::py_splitlines(text, false) {
        let Some(mut cells) = split_areas_row(line) else {
            out.push(line.to_string());
            continue;
        };
        if !header_seen {
            header_seen = true;
            prefix_index = cells.iter().position(|cell| cell.to_lowercase() == "prefix");
            out.push(line.to_string());
            continue;
        }
        match prefix_index.and_then(|index| cells.get_mut(index)).and_then(|cell| Some((new(cell)?, cell))) {
            Some((new, cell)) => {
                *cell = new;
                changed += 1;
                out.push(format!("| {} |", cells.join(" | ")));
            }
            None => out.push(line.to_string()),
        }
    }
    if changed == 0 {
        return (text.to_string(), 0);
    }
    let ending = if text.ends_with('\n') { "\n" } else { "" };
    (format!("{}{ending}", out.join("\n")), changed)
}

#[cfg(test)]
mod write_tests {
    use super::*;

    /// 옛 여덟 칸 머리는 두 줄만 바뀌고 행과 줄 끝은 그대로다. 이미 정식이면 손대지 않고, 다른 표는 거절한다.
    #[test]
    fn old_headers_become_canonical() {
        let old = "# 표\r\n\r\n| Repo | prefix | git | verify | owner | base | protected | area_owner |\r\n|---|---|---|---|---|---|---|---|\r\n| a |  | u |  | me | main |  | me |\r\n";
        let new = with_canonical_header(old).unwrap().unwrap();
        assert_eq!(new, format!("# 표\r\n\r\n{}\r\n{}\r\n| a |  | u |  | me | main |  | me |\r\n", areas_header_line(), areas_separator_line()));
        let (_, rows) = parse_areas_text(&new);
        assert_eq!((row_get(&rows[0], "area_owner"), row_get(&rows[0], "ci")), (Some("me"), Some("")));
        assert_eq!(with_canonical_header(&new), Ok(None));
        assert_eq!(with_canonical_header("표 없음\n"), Ok(None));
        assert_eq!(with_canonical_header("| repo | git |\n|---|---|\n"), Err(AreasCellError::HeaderNotCanonical));
        let error = areas_set_cell_text(old, "a", "ci", "x").unwrap_err().to_string();
        assert!(error.contains(&areas_header_line()) && error.contains(&areas_separator_line()) && !error.contains("pm config update"), "{error}");
        assert_eq!(areas_set_cell_text(&new, "a", "ci", "x").unwrap().0.lines().last(), Some("| a |  | u |  | me | main |  | me | x |"));
    }

    /// D12 줄 끝, 보호 목록의 Python 공백 판정, D15 입력이 멈추지 않음을 한 번에 본다(계약 시험 한 행).
    #[test]
    fn cell_rewrite_line_endings_protected_whitespace_and_origin_judgement() {
        let head = format!("{}\n{}\n", areas_header_line(), areas_separator_line());
        // D12: 대상 행의 원래 줄 끝을 둔다(Python 판은 다음 행을 붙인다).
        for ending in ["\r", "\x0b"] {
            let text = format!("{head}| a | A |  |  | me |  |  |  |{ending}| b | B |  |  | me |  |  |  |\n");
            let (new_text, old) = areas_set_cell_text(&text, "a", "base", "main").unwrap();
            assert_eq!(old, "");
            assert_eq!(
                new_text,
                format!("{head}| a | A |  |  | me | main |  |  |{ending}| b | B |  |  | me |  |  |  |\n"),
                "{ending:?}"
            );
        }
        // Python `str.isspace` 는 U+001C·U+3000 을 공백으로 본다(Rust `char::is_whitespace` 는 U+001C 를 보지 않는다).
        for token in ["ma\u{1c}in", "ma\u{3000}in"] {
            let reason = validate_protected_tokens(token).unwrap_err();
            assert!(reason.contains("에 공백이 있다"), "{token:?}: {reason}");
        }
        assert_eq!(validate_protected_tokens(" main , release ").unwrap(), ["main", "release"]);
        // D15: Python 은 ValueError 로 멈추는 주소도 판정한다.
        assert!(!origin_has_secret_userinfo("https://[::1/x"));
        assert!(origin_has_secret_userinfo("https://u@[::1/x"));
        assert!(!origin_has_secret_userinfo("https://h\u{2100}x/y"));
        assert!(origin_has_secret_userinfo(" \tHT\ttps://u:p@h/x"));
        assert!(!origin_has_secret_userinfo("ssh://git@h/x") && !origin_has_secret_userinfo("git@h:me/x.git"));
        assert!(!origin_has_secret_userinfo("https://h/x@y"));
        assert_eq!(
            areas_set_cell_text("| repo | prefix |\n| a | A |\n", "a", "base", "x").unwrap_err(),
            AreasCellError::HeaderNotCanonical
        );
        assert_eq!(protected_branches(None), DEFAULT_PROTECTED);
    }

    /// `test_validate_repo_name_helper` — 허용 패턴과 위반 표(끝 줄바꿈 포함).
    #[test]
    fn validate_repo_name_matches_the_whole_text() {
        for ok in ["billing", "web_api", "svc-1", "A", "9", "a1_b-2"] {
            assert!(validate_repo_name(ok), "{ok:?}");
        }
        for bad in ["../x", "a/b", "a b", "", "-x", ".", "..", "a.b", "a\tb", "a\nb", "_x", "billing\n", "x\n", "한글", "ａ"] {
            assert!(!validate_repo_name(bad), "{bad:?}");
        }
    }
}

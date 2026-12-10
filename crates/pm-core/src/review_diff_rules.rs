//! Git diff 블록의 판정 경로 (Python `domain/review_diff_rules.py`).
//!
//! 메타데이터(`--- `·`+++ `·rename·copy)를 먼저 보고, 없으면 구조가 분명한 `diff --git` 머리(공백 없는 두 마디나 C-quote 두
//! 마디)를 쓴다. 공백 경로 머리는 나누지 않는다. C-quote 는 8진 escape 를 바이트로 모은 뒤 UTF-8 로 엄격하게 푼다.
//! 풀지 못한 표기는 오류가 아니라 "경로 미확정"(None)이다(부르는 쪽이 판정 불가 줄로 알린다).

use pm_pycompat::pyfmt::{py_isspace, py_strip};

const DIFF_HEADER_PREFIX: &str = "diff --git ";
const DEV_NULL: &str = "/dev/null";
const HUNK_PREFIX: &str = "@@";
const BINARY_PATCH_PREFIX: &str = "GIT binary patch";
const OLD_SIDE_MARKER: &str = "--- ";
const NEW_SIDE_MARKER: &str = "+++ ";
const OLD_SIDE_PREFIX: &str = "a";
const NEW_SIDE_PREFIX: &str = "b";
const RENAME_FROM: &str = "rename from ";
const COPY_FROM: &str = "copy from ";
const RENAME_TO: &str = "rename to ";
const COPY_TO: &str = "copy to ";
/// 8진 escape 의 자리 수.
const OCTAL_ESCAPE_DIGITS: usize = 3;

/// 한쪽 메타데이터가 가리키는 경로 상태 (Python 의 표지 객체 셋과 글).
#[derive(Clone, Debug, PartialEq, Eq)]
enum MetaPath {
    Path(String),
    DevNull,
    Invalid,
    Missing,
}

/// 이름 있는 escape 7개(`\a \b \t \n \v \f \r`).
fn named_escape(escaped: char) -> Option<u8> {
    Some(match escaped {
        'a' => 0x07,
        'b' => 0x08,
        't' => 0x09,
        'n' => 0x0a,
        'v' => 0x0b,
        'f' => 0x0c,
        'r' => 0x0d,
        _ => return None,
    })
}

/// `_quoted_git_path_atom` + `_git_c_unquote` — `"` 로 시작하는 글의 첫 C-quote 마디를 풀고 (경로, 나머지) 를 돌려준다.
///
/// Python 은 닫는 따옴표를 먼저 찾고(escape 는 두 글자씩 건너뜀) 그 마디를 다시 푼다. 두 걸음의 마디 경계는 escape 를 끝까지
/// 읽는 한 걸음과 같다(8진 escape 의 뒤 두 글자는 따옴표도 역슬래시도 아니다). 닫히지 않음, 모르는 escape, 3자리가 아닌 8진,
/// 255 를 넘는 8진, UTF-8 이 아닌 바이트는 모두 None 이다.
fn quoted_atom(value: &str) -> Option<(String, &str)> {
    let mut chars = value.strip_prefix('"')?.char_indices();
    let base = 1;
    let mut decoded: Vec<u8> = Vec::new();
    while let Some((offset, c)) = chars.next() {
        match c {
            '"' => {
                let rest = &value[base + offset + 1..];
                return String::from_utf8(decoded).ok().map(|path| (path, rest));
            }
            '\\' => {
                let (_, escaped) = chars.next()?;
                if escaped == '"' || escaped == '\\' {
                    decoded.push(escaped as u8);
                } else if let Some(byte) = named_escape(escaped) {
                    decoded.push(byte);
                } else if escaped.is_digit(8) {
                    let mut number = escaped.to_digit(8)? as u16;
                    for _ in 1..OCTAL_ESCAPE_DIGITS {
                        let (_, digit) = chars.next()?;
                        number = number * 8 + digit.to_digit(8)? as u16;
                    }
                    decoded.push(u8::try_from(number).ok()?);
                } else {
                    return None;
                }
            }
            other => {
                let mut buffer = [0u8; 4];
                decoded.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    None
}

/// `_diff_header_paths` — 구조가 분명한 `diff --git` 머리의 (old, new) 경로. 공백은 Python `isspace`.
fn diff_header_paths(line: &str) -> Option<(String, String)> {
    let value = line.get(DIFF_HEADER_PREFIX.len()..)?.trim_end_matches(['\r', '\n']);
    let mut rest = value;
    let mut atoms: Vec<String> = Vec::with_capacity(2);
    for _ in 0..2 {
        rest = rest.trim_start_matches(py_isspace);
        if rest.is_empty() {
            return None;
        }
        if rest.starts_with('"') {
            let (atom, remainder) = quoted_atom(rest)?;
            atoms.push(atom);
            rest = remainder;
        } else {
            let end = rest.find(py_isspace).unwrap_or(rest.len());
            atoms.push(rest[..end].to_string());
            rest = &rest[end..];
        }
    }
    if !py_strip(rest).is_empty() {
        return None;
    }
    let old = atoms[0].strip_prefix("a/")?.to_string();
    let new = atoms[1].strip_prefix("b/")?.to_string();
    Some((old, new))
}

/// `_metadata_git_path` — 메타데이터 한 줄의 경로. `side_prefix` 가 있으면 `<접두>/` 를 떼고, `tab_suffix` 면 탭 뒤를 버린다.
fn metadata_git_path(line: &str, marker: &str, side_prefix: Option<&str>, tab_suffix: bool) -> MetaPath {
    let value = line[marker.len()..].trim_end_matches(['\r', '\n']);
    let path = if value.starts_with('"') {
        match quoted_atom(value) {
            Some((path, remainder)) if remainder.is_empty() || (tab_suffix && remainder.starts_with('\t')) => path,
            _ => return MetaPath::Invalid,
        }
    } else if tab_suffix {
        value.split('\t').next().unwrap_or_default().to_string()
    } else {
        value.to_string()
    };
    if path == DEV_NULL {
        return MetaPath::DevNull;
    }
    let path = match side_prefix {
        Some(side) => match path.strip_prefix(side).and_then(|rest| rest.strip_prefix('/')) {
            Some(rest) => rest.to_string(),
            None => return MetaPath::Invalid,
        },
        None => path,
    };
    if path.is_empty() { MetaPath::Invalid } else { MetaPath::Path(path) }
}

/// `_unique_metadata_path` — 한쪽 메타데이터가 가리키는 단 하나의 경로 또는 `/dev/null`.
fn unique_metadata_path(values: &[MetaPath]) -> MetaPath {
    if values.contains(&MetaPath::Invalid) {
        return MetaPath::Invalid;
    }
    let mut paths: Vec<&str> = Vec::new();
    for value in values {
        if let MetaPath::Path(path) = value {
            if !paths.contains(&path.as_str()) {
                paths.push(path);
            }
        }
    }
    let has_dev_null = values.contains(&MetaPath::DevNull);
    match (paths.as_slice(), has_dev_null) {
        ([path], false) => MetaPath::Path(path.to_string()),
        ([], true) => MetaPath::DevNull,
        ([], false) => MetaPath::Missing,
        _ => MetaPath::Invalid,
    }
}

/// `_diff_block_path(block)` — diff 블록(줄 끝 포함 줄 목록)의 판정 경로. 목적지를 먼저, 목적지가 `/dev/null` 이거나 없으면
/// 출발지. 정하지 못하면 None.
pub fn diff_block_path<S: AsRef<str>>(block: &[S]) -> Option<String> {
    let (head, body) = block.split_first()?;
    let head = head.as_ref();
    if !head.starts_with(DIFF_HEADER_PREFIX) {
        return None;
    }
    let mut old_values: Vec<MetaPath> = Vec::new();
    let mut new_values: Vec<MetaPath> = Vec::new();
    for line in body {
        let line = line.as_ref();
        if line.starts_with(HUNK_PREFIX) || line.starts_with(BINARY_PATCH_PREFIX) {
            break;
        }
        if line.starts_with(OLD_SIDE_MARKER) {
            old_values.push(metadata_git_path(line, OLD_SIDE_MARKER, Some(OLD_SIDE_PREFIX), true));
        } else if line.starts_with(NEW_SIDE_MARKER) {
            new_values.push(metadata_git_path(line, NEW_SIDE_MARKER, Some(NEW_SIDE_PREFIX), true));
        } else if let Some(marker) = [RENAME_FROM, COPY_FROM].into_iter().find(|marker| line.starts_with(marker)) {
            old_values.push(metadata_git_path(line, marker, None, false));
        } else if let Some(marker) = [RENAME_TO, COPY_TO].into_iter().find(|marker| line.starts_with(marker)) {
            new_values.push(metadata_git_path(line, marker, None, false));
        }
    }
    let header_paths = diff_header_paths(head);
    if let Some((old, new)) = header_paths {
        if old_values.is_empty() {
            old_values.push(MetaPath::Path(old));
        }
        if new_values.is_empty() {
            new_values.push(MetaPath::Path(new));
        }
    }
    match (unique_metadata_path(&old_values), unique_metadata_path(&new_values)) {
        (MetaPath::Invalid, _) | (_, MetaPath::Invalid) => None,
        (_, MetaPath::Path(new)) => Some(new),
        (MetaPath::Path(old), MetaPath::DevNull | MetaPath::Missing) => Some(old),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Python `test_additional_reviewer_payload_surface.py::test_git_c_unquote_reassembles_octal_bytes_before_utf8_decode`.
    #[test]
    fn quoted_header_reassembles_octal_utf8_bytes() {
        let block = ["diff --git \"a/\\355\\225\\234.py\" \"b/\\355\\225\\234.py\"\n"];
        assert_eq!(diff_block_path(&block).as_deref(), Some("한.py"));
        assert_eq!(diff_block_path(&["diff --git \"a/\\303\" \"b/\\303\"\n"]), None);
        assert_eq!(diff_block_path(&["diff --git \"a/\\777\" b/x\n"]), None);
    }

    #[test]
    fn header_whitespace_follows_python_isspace() {
        // U+001F 는 Python `isspace` 공백이라 머리 끝에서 떨어진다(Rust 표준 공백 판정과 갈리는 자리).
        assert_eq!(diff_block_path(&["diff --git a/x b/x\u{1f}\n"]).as_deref(), Some("x"));
        assert_eq!(diff_block_path(&["diff --git \u{1f}a/x\u{1f}b/x\n"]).as_deref(), Some("x"));
        assert_eq!(diff_block_path(&["diff --git\u{3000}a/x b/x\n"]), None);
        assert_eq!(diff_block_path(&["diff --git a/x y b/x y\n"]), None);
        let empty: [&str; 0] = [];
        assert_eq!(diff_block_path(&empty), None);
    }
}

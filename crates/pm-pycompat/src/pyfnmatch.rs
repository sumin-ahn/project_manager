//! Python `fnmatch.translate` — 셸 패턴을 정규식으로 (`^(?s:…)$` 꼴, Rust `regex` 용).
//!
//! 문자 클래스 `[...]` 는 범위·부정(`!`)까지만 옮겼다(파이썬의 `-` 조각 처리·집합 연산 이스케이프는 없다).
//! `fnmatchcase` 는 정규식 없이 직접 대조한다(집합은 Python 3.12 `fnmatch._translate` 규칙을 다 옮겼다).

/// 패턴 한 마디.
#[derive(Debug, PartialEq)]
enum Item {
    /// `*` (겹친 `*` 는 하나).
    Star,
    /// `?`, 또는 `!` 만 남은 집합.
    Any,
    Literal(char),
    /// 빈 집합(뒤집힌 범위를 지운 결과) — 아무 글자에도 맞지 않는다.
    Never,
    Set { negate: bool, literal: Vec<char>, ranges: Vec<(char, char)> },
}

/// `[` 뒤(`start`)부터 닫는 `]` 의 자리. 없으면 None(그 `[` 는 글자다).
fn set_end(chars: &[char], start: usize) -> Option<usize> {
    let mut j = start;
    if chars.get(j) == Some(&'!') {
        j += 1;
    }
    if chars.get(j) == Some(&']') {
        j += 1;
    }
    while j < chars.len() && chars[j] != ']' {
        j += 1;
    }
    (j < chars.len()).then_some(j)
}

/// `[start..end)` 집합 몸을 Python `_translate` 처럼 `-` 조각으로 나누고 뒤집힌 범위를 지운다.
fn set_chunks(chars: &[char], start: usize, end: usize) -> Vec<Vec<char>> {
    let body = &chars[start..end];
    if !body.contains(&'-') {
        return vec![body.to_vec()];
    }
    let mut chunks: Vec<Vec<char>> = Vec::new();
    let mut piece_start = start;
    let mut k = if chars.get(start) == Some(&'!') { start + 2 } else { start + 1 };
    while let Some(found) = (k..end).find(|index| chars[*index] == '-') {
        chunks.push(chars[piece_start..found].to_vec());
        piece_start = found + 1;
        k = found + 3;
    }
    let last = chars[piece_start.min(end)..end].to_vec();
    if last.is_empty() {
        if let Some(previous) = chunks.last_mut() {
            previous.push('-');
        }
    } else {
        chunks.push(last);
    }
    let mut k = chunks.len();
    while k > 1 {
        k -= 1;
        let (before, after) = (chunks[k - 1].last().copied(), chunks[k].first().copied());
        if let (Some(before), Some(after)) = (before, after) {
            if before > after {
                let tail: Vec<char> = chunks[k].iter().skip(1).copied().collect();
                chunks[k - 1].pop();
                chunks[k - 1].extend(tail);
                chunks.remove(k);
            }
        }
    }
    chunks
}

fn compile(pattern: &str) -> Vec<Item> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut items = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                if items.last() != Some(&Item::Star) {
                    items.push(Item::Star);
                }
            }
            '?' => items.push(Item::Any),
            '[' => {
                let Some(end) = set_end(&chars, i) else {
                    items.push(Item::Literal('['));
                    continue;
                };
                let chunks = set_chunks(&chars, i, end);
                i = end + 1;
                let joined: Vec<char> = chunks.join(&'-');
                if joined.is_empty() {
                    items.push(Item::Never);
                } else if joined == ['!'] {
                    items.push(Item::Any);
                } else {
                    let negate = chunks.first().and_then(|chunk| chunk.first()) == Some(&'!');
                    let literal: Vec<char> = chunks.concat().into_iter().skip(usize::from(negate)).collect();
                    let ranges = chunks.windows(2).filter_map(|pair| Some((*pair[0].last()?, *pair[1].first()?))).collect();
                    items.push(Item::Set { negate, literal, ranges });
                }
            }
            other => items.push(Item::Literal(other)),
        }
    }
    items
}

fn item_matches(item: &Item, c: char) -> bool {
    match item {
        Item::Star | Item::Any => true,
        Item::Literal(expected) => *expected == c,
        Item::Never => false,
        Item::Set { negate, literal, ranges } => {
            (literal.contains(&c) || ranges.iter().any(|(low, high)| *low <= c && c <= *high)) != *negate
        }
    }
}

/// Python `fnmatch.fnmatchcase(name, pattern)` — 대소문자를 접지 않는 셸 패턴 대조(`*`·`?`·`[…]` 는 `/` 도 넘는다).
/// `*` 되짚기 자리 하나만 기억하므로 시간은 패턴 길이 × 이름 길이에 비례한다.
pub fn fnmatchcase(name: &str, pattern: &str) -> bool {
    let items = compile(pattern);
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut s) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while s < name.len() {
        match items.get(p) {
            Some(Item::Star) => {
                star = Some((p, s));
                p += 1;
            }
            Some(item) if item_matches(item, name[s]) => {
                p += 1;
                s += 1;
            }
            _ => match star {
                Some((star_p, star_s)) => {
                    star = Some((star_p, star_s + 1));
                    p = star_p + 1;
                    s = star_s + 1;
                }
                None => return false,
            },
        }
    }
    while items.get(p) == Some(&Item::Star) {
        p += 1;
    }
    p == items.len()
}

pub fn translate(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("^(?s:");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while i < chars.len() && chars[i] == '*' {
                    i += 1;
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if j < chars.len() && chars[j] == '!' {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ']' {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let stuff: String = chars[i..j].iter().collect();
                    i = j + 1;
                    let stuff = stuff.replace('\\', "\\\\");
                    if stuff.is_empty() {
                        out.push_str("[^\\s\\S]");
                    } else if stuff == "!" {
                        out.push('.');
                    } else if let Some(rest) = stuff.strip_prefix('!') {
                        out.push_str(&format!("[^{}]", rest.replace('[', "\\[")));
                    } else {
                        out.push_str(&format!("[{}]", stuff.replace('[', "\\[").replace('^', "\\^")));
                    }
                }
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push_str(")$");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_like_fnmatch() {
        let m = |p: &str, s: &str| regex::Regex::new(&translate(p)).unwrap().is_match(s);
        assert!(m("T-*.md", "T-0001-x.md"));
        assert!(!m("T-*.md", "T-0001-x.mdx"));
        assert!(m("T-0001-*.md", "T-0001-.md"));
        assert!(m("T-?1-*.md", "T-01-a.md"));
        assert!(m("T-[0-9]1-*.md", "T-01-a.md"));
        assert!(!m("T-[!0-9]1-*.md", "T-01-a.md"));
        assert!(m("a.b", "a.b") && !m("a.b", "axb"));
        // 출하 glob 꼴: `*`·`**` 는 `/` 도 넘는다, 문자 클래스가 안 닫히면 글자 `[`, 줄바꿈도 맞는다(`(?s:`).
        assert!(m("templates/**", "templates/a/b.md") && !m("templates/**", "templates"));
        assert!(m("**/CLAUDE.md", "templates/x/CLAUDE.md") && !m("**/CLAUDE.md", "CLAUDE.md"));
        assert!(m(".project_manager/tools/*", ".project_manager/tools/a/b.py"));
        assert!(m("pm-*.sh", "pm-x.sh") && !m("pm-*.sh", "xpm-x.sh"));
        assert!(m("a[b", "a[b") && !m("a[b", "ab"));
        assert!(m("a*", "a\nb"));
        assert_eq!(translate("a.b*"), "^(?s:a\\.b.*)$");
    }

    /// 기대값은 CPython 3.12 `fnmatch.fnmatchcase` 실측(설계 16장의 패턴 20개). 넓은 대조는 `shell_parity` 의 `fnmatchcase` 묶음.
    #[test]
    fn fnmatchcase_follows_python_sets() {
        let cases: [(&str, &str, bool); 30] = [
            ("[z-a]", "z", false),
            ("[z-a]", "-", false),
            ("[!z-a]", "q", true),
            ("[!]", "[!]", true),
            ("[!]", "x", false),
            ("[]]git", "]git", true),
            ("[]]git", "git", false),
            ("[a-]", "-", true),
            ("[a-]", "a", true),
            ("[a-]", "b", false),
            ("[--]", "-", true),
            ("[--]", "a", false),
            ("*[!", "x[!", true),
            ("*[!", "x", false),
            ("[!a]", "b", true),
            ("[!a]", "a", false),
            ("[^a]", "^", true),
            ("[a-c-e]", "d", false),
            ("[a-c-e]", "-", true),
            ("[a-cz-a]", "c", true),
            ("*.git", "x.git", true),
            ("*.REPOS", "x.repos", false),
            ("x/*", "x/a/b", true),
            ("a?c", "a\nc", true),
            ("[\\]", "\\", true),
            ("[&&]", "&", true),
            ("*a*a*a", "aaaa", true),
            ("*a*b", "aaaa", false),
            ("", "", true),
            ("[", "[", true),
        ];
        for (pattern, name, expected) in cases {
            assert_eq!(fnmatchcase(name, pattern), expected, "{pattern:?} {name:?}");
        }
    }
}

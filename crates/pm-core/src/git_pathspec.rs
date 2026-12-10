//! git 경로 조건(pathspec)을 메모리에서 잎 경로에 맞춘다 — git 2.43 `pathspec.c`(정규화), `tree-walk.c`
//! (`match_entry`, `match_dir_prefix`), `wildmatch.c`(`WM_PATHNAME`) 의 뜻이다(T-1111 "경로 조건 맞추기").
//!
//! 조건은 두 가지다. `GlobSpec` 은 covers 글롭이 만든 `:(glob)` 조건이고(이스케이프된 `?[]\`, `*`, 경계 `**` 만 있다),
//! `LiteralSpec` 은 마법 없는 글자 그대로 조건이다. 잎은 저장소 뿌리 기준 바이트열(파일, 심볼릭 링크, gitlink)이다.
//! 구분자는 모든 OS 에서 `/` 하나이고 대소문자를 가린다.

use crate::doc_pages::covers_glob_pathspec;

const GLOB_MAGIC: &str = ":(glob)";
const SEPARATOR: u8 = b'/';
const ESCAPE: u8 = b'\\';
const STAR: u8 = b'*';
/// 와일드카드 앞부분을 끊는 바이트(git `GLOB_SPECIAL`: `*`, `?`, `[`, `\`).
const GLOB_SPECIAL: [u8; 4] = [b'*', b'?', b'[', b'\\'];

/// 정규화(`path.c` `normalize_path_copy_len` 의 상대 경로 갈래) — 앞 `/` 를 버리고 `.`·`./` 마디를 버리며 `/` 묶음은 하나로,
/// `..` 는 앞 마디 하나를 지운다. 뿌리 위로 가면 None(git 은 종료 코드 128). 끝 `/` 는 남긴다.
fn normalize(source: &[u8]) -> Option<Vec<u8>> {
    let mut dst: Vec<u8> = Vec::with_capacity(source.len());
    let mut i = 0usize;
    let n = source.len();
    let skip_separators = |i: &mut usize| {
        while *i < n && source[*i] == SEPARATOR {
            *i += 1;
        }
    };
    skip_separators(&mut i);
    loop {
        if source.get(i) == Some(&b'.') {
            match source.get(i + 1) {
                None => {
                    i += 1;
                }
                Some(&SEPARATOR) => {
                    i += 2;
                    skip_separators(&mut i);
                    continue;
                }
                Some(&b'.') if matches!(source.get(i + 2), None | Some(&SEPARATOR)) => {
                    i += if source.get(i + 2).is_some() { 3 } else { 2 };
                    skip_separators(&mut i);
                    // 앞 마디 하나를 지운다: 끝 `/` 를 떼고 그 앞 마디를 뗀다.
                    if dst.pop().is_none() || dst.is_empty() {
                        return None;
                    }
                    while dst.last().is_some_and(|byte| *byte != SEPARATOR) {
                        dst.pop();
                    }
                    continue;
                }
                Some(_) => {}
            }
        }
        while i < n && source[i] != SEPARATOR {
            dst.push(source[i]);
            i += 1;
        }
        if i < n {
            dst.push(SEPARATOR);
            skip_separators(&mut i);
            continue;
        }
        break;
    }
    Some(dst)
}

/// 글자 그대로 규칙 — 잎이 조건과 같거나, 조건이 폴더 접두이거나, 끝 `/` 조건이 같은 이름의 gitlink 다.
fn literal_match(spec: &[u8], leaf: &[u8], gitlink: bool) -> bool {
    if spec.is_empty() || leaf == spec {
        return true;
    }
    if leaf.starts_with(spec) && (spec.last() == Some(&SEPARATOR) || leaf.get(spec.len()) == Some(&SEPARATOR)) {
        return true;
    }
    spec.last() == Some(&SEPARATOR) && gitlink && leaf == &spec[..spec.len() - 1]
}

/// 와일드카드 부분의 조각.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// 바이트 하나 그대로.
    Byte(u8),
    /// `*` — `/` 아닌 바이트 0개 이상.
    Star,
    /// 경계 `**/` — `/` 로 끝나는 바이트열 0개 또는 1개(마디 0개 이상).
    Segments,
    /// 조건 끝의 경계 `**` — 아무 바이트 0개 이상.
    Rest,
}

/// 와일드카드 부분(`rest`)을 조각으로. `before` 는 `rest` 바로 앞 바이트(조건 처음이면 None)다.
fn pieces(rest: &[u8], before: Option<u8>) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let n = rest.len();
    while i < n {
        match rest[i] {
            ESCAPE => {
                if let Some(byte) = rest.get(i + 1) {
                    out.push(Piece::Byte(*byte));
                }
                i += 2;
            }
            STAR => {
                let mut j = i;
                while j < n && rest[j] == STAR {
                    j += 1;
                }
                let previous = if i == 0 { before } else { Some(rest[i - 1]) };
                let left = previous.is_none() || previous == Some(SEPARATOR);
                let right = j == n || rest[j] == SEPARATOR;
                if j - i >= 2 && left && right {
                    if j == n {
                        out.push(Piece::Rest);
                        i = j;
                    } else {
                        out.push(Piece::Segments);
                        i = j + 1;
                    }
                } else {
                    out.push(Piece::Star);
                    i = j;
                }
            }
            byte => {
                out.push(Piece::Byte(byte));
                i += 1;
            }
        }
    }
    out
}

/// 조각들이 `text` 전체를 맞추는가(되짚는 표 — 조각 수 × 글 길이).
fn pieces_match(pieces: &[Piece], text: &[u8]) -> bool {
    // reach[j] = 지금까지의 조각으로 text[..j] 를 맞출 수 있는가.
    let mut reach = vec![false; text.len() + 1];
    reach[0] = true;
    for piece in pieces {
        let mut next = vec![false; text.len() + 1];
        for start in 0..=text.len() {
            if !reach[start] {
                continue;
            }
            match piece {
                Piece::Byte(byte) => {
                    if text.get(start) == Some(byte) {
                        next[start + 1] = true;
                    }
                }
                Piece::Star => {
                    next[start] = true;
                    let mut end = start;
                    while end < text.len() && text[end] != SEPARATOR {
                        end += 1;
                        next[end] = true;
                    }
                }
                Piece::Segments => {
                    next[start] = true;
                    for end in start..text.len() {
                        if text[end] == SEPARATOR {
                            next[end + 1] = true;
                        }
                    }
                }
                Piece::Rest => {
                    for slot in next.iter_mut().skip(start) {
                        *slot = true;
                    }
                }
            }
        }
        reach = next;
    }
    reach[text.len()]
}

/// covers 글롭 하나로 만든 `:(glob)` 조건(하위 폴더 접두를 붙여 정규화한 꼴).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobSpec {
    normalized: Vec<u8>,
    /// 처음 와일드카드 바이트 앞까지의 길이(`simple_length`).
    simple: usize,
    /// 와일드카드 부분의 조각(와일드카드가 없으면 비어 있다).
    wildcard: Vec<Piece>,
}

impl GlobSpec {
    /// `covers_glob_pathspec(glob)` 의 몸에 `rev-parse --show-prefix` 값(`prefix`, 빈 글이거나 `/` 로 끝남)을 붙여 정규화한다.
    /// None 은 빈 글롭·지원 밖 꼴(그리고 정규화가 뿌리 위로 가는 경우, 지원 꼴에서는 생기지 않는다)이다.
    pub fn from_covers(glob: &str, prefix: &str) -> Option<GlobSpec> {
        let pathspec = covers_glob_pathspec(glob)?;
        let body = pathspec.strip_prefix(GLOB_MAGIC).expect("covers_glob_pathspec 은 :(glob) 을 붙인다");
        let normalized = normalize(format!("{prefix}{body}").as_bytes())?;
        // 접두(`--show-prefix`)는 글자 그대로다(git 의 `nowildcard_len` 은 접두 길이 이상). 와일드카드는 그 뒤에서만 찾는다.
        let literal_prefix = normalized.iter().zip(prefix.as_bytes()).take_while(|(a, b)| a == b).count();
        let simple = normalized[literal_prefix..]
            .iter()
            .position(|byte| GLOB_SPECIAL.contains(byte))
            .map_or(normalized.len(), |offset| literal_prefix + offset);
        let wildcard = if simple < normalized.len() {
            pieces(&normalized[simple..], simple.checked_sub(1).map(|index| normalized[index]))
        } else {
            Vec::new()
        };
        Some(GlobSpec { normalized, simple, wildcard })
    }

    /// 잎 하나를 맞추는가.
    pub fn matches(&self, leaf: &[u8], gitlink: bool) -> bool {
        if literal_match(&self.normalized, leaf, gitlink) {
            return true;
        }
        if self.simple == self.normalized.len() {
            return false;
        }
        leaf.len() >= self.simple
            && leaf[..self.simple] == self.normalized[..self.simple]
            && pieces_match(&self.wildcard, &leaf[self.simple..])
    }
}

/// 마법 없는 글자 그대로 조건(`.project_manager/tools`, 합집합 열거의 `:(literal)…`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralSpec {
    normalized: Vec<u8>,
}

impl LiteralSpec {
    /// 접두를 붙여 정규화한다. None 은 정규화가 기준 폴더 위로 가는 경우와 `/` 로 시작하는 절대 경로다(git 은 절대 경로를
    /// 작업 트리 뿌리에 견주어 풀고 밖이면 거절한다 — 뿌리를 모르는 이 규칙은 그 판정을 git 에 맡긴다).
    pub fn new(text: &str, prefix: &str) -> Option<LiteralSpec> {
        if text.starts_with(SEPARATOR as char) {
            return None;
        }
        normalize(format!("{prefix}{text}").as_bytes()).map(|normalized| LiteralSpec { normalized })
    }

    pub fn matches(&self, leaf: &[u8], gitlink: bool) -> bool {
        literal_match(&self.normalized, leaf, gitlink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_follows_git_path_rules() {
        let cases: [(&str, Option<&str>); 12] = [
            ("a/b", Some("a/b")),
            ("/a//b/", Some("a/b/")),
            ("./a/./b", Some("a/b")),
            ("a/.", Some("a/")),
            ("a/..", Some("")),
            ("a/../b", Some("b")),
            ("..", None),
            ("a/../..", None),
            ("sub/../../x", None),
            (".", Some("")),
            ("", Some("")),
            ("a/.b/..c", Some("a/.b/..c")),
        ];
        for (source, want) in cases {
            assert_eq!(normalize(source.as_bytes()).as_deref(), want.map(str::as_bytes), "{source:?}");
        }
    }

    #[test]
    fn glob_rules_and_literal_fallback() {
        let spec = |glob: &str| GlobSpec::from_covers(glob, "").unwrap();
        assert!(spec("src/*.py").matches(b"src/a.py", false));
        assert!(!spec("src/*.py").matches(b"src/x/a.py", false));
        assert!(spec("src/**").matches(b"src/x/a.py", false));
        assert!(!spec("src/**").matches(b"src", false));
        assert!(spec("**/z.py").matches(b"z.py", false));
        assert!(spec("a/**/z.py").matches(b"a/z.py", false));
        assert!(spec("src").matches(b"src/deep/x", false));
        assert!(spec("sub/").matches(b"sub", true));
        assert!(!spec("sub/").matches(b"sub", false));
        assert!(spec("a[b]?.py").matches(b"a[b]?.py", false));
        assert!(!spec("a[b]?.py").matches(b"ab1.py", false));
        assert!(spec("**").matches(b"anything/at/all", false));
        assert_eq!(GlobSpec::from_covers("**.py", ""), None);
        assert_eq!(GlobSpec::from_covers("  ", ""), None);
        assert!(GlobSpec::from_covers("x.py", "sub/").unwrap().matches(b"sub/x.py", false));
        assert!(LiteralSpec::new(".project_manager/tools", "").unwrap().matches(b".project_manager/tools/a.py", false));
        assert!(!LiteralSpec::new(".project_manager/tools", "").unwrap().matches(b".project_manager/toolsx", false));
        assert_eq!(LiteralSpec::new("../x", ""), None);
        assert!(LiteralSpec::new(".", "").unwrap().matches(b"any", false));
    }

    /// 접두(`--show-prefix`) 안의 `*`·역사선·`?`·대괄호는 글자 그대로다: 하위 폴더 홈 `a*b/` 의 조건은 이웃 `aXb/` 를 맞추지
    /// 않는다. 기대값은 같은 꼴의 저장소에서 git 2.43 `ls-files -- :(glob)…`·`:(literal)…` 로 잰 답이고, 실제 git 과 맞대는
    /// 시험은 `doc_git_equivalence::glob_character_prefix_home_answers_like_git`(Unix)다(T-1111 수정 F-002).
    #[test]
    fn prefix_with_glob_characters_is_literal() {
        let folders = ["a*b", "aXb", r"a\b", "ab", "a?c", "aZc", "a[x]", "ax"];
        let leaves: Vec<String> =
            folders.iter().flat_map(|folder| [format!("{folder}/src/x.py"), format!("{folder}/src/n/y.py")]).collect();
        for home in ["a*b", r"a\b", "a?c", "a[x]"] {
            let prefix = format!("{home}/");
            let own = |names: &[&str]| -> Vec<String> { names.iter().map(|name| format!("{home}/{name}")).collect() };
            let cases: [(&str, Vec<String>); 4] = [
                ("src/x.py", own(&["src/x.py"])),
                ("src/*.py", own(&["src/x.py"])),
                ("src/**", own(&["src/x.py", "src/n/y.py"])),
                ("src", own(&["src/x.py", "src/n/y.py"])),
            ];
            for (glob, want) in cases {
                let spec = GlobSpec::from_covers(glob, &prefix).unwrap();
                let got: Vec<String> = leaves.iter().filter(|leaf| spec.matches(leaf.as_bytes(), false)).cloned().collect();
                assert_eq!(got, want, "홈 {home} 조건 {glob}");
            }
            // 끝 사선 조건과 글자 그대로 조건도 접두 폴더만.
            let slash = GlobSpec::from_covers("src/", &prefix).unwrap();
            let literal = LiteralSpec::new("src", &prefix).unwrap();
            for leaf in &leaves {
                let inside = leaf.starts_with(&format!("{home}/src/"));
                assert_eq!(slash.matches(leaf.as_bytes(), false), inside, "홈 {home} src/ {leaf}");
                assert_eq!(literal.matches(leaf.as_bytes(), false), inside, "홈 {home} literal src {leaf}");
            }
        }
        // 접두가 없으면 그대로 와일드카드다.
        assert!(GlobSpec::from_covers("a*b/src/x.py", "").unwrap().matches(b"aXb/src/x.py", false));
    }
}

//! git 기본 이력 단순화(history simplification)를 메모리에서 같게 돈다 (git 2.43 `revision.c`: `limit_list`,
//! `process_parents`, `try_to_simplify_commit`, `mark_parents_uninteresting`, `still_interesting`).
//!
//! 입력은 일괄 조회 출력(`log -m --raw`, 형식 `BATCH_LOG_FORMAT`)을 이어 받은 커밋 그래프와 부모별 바뀐 잎 경로(와 그 경로가
//! 어느 쪽에서든 gitlink 였는가)다. `--name-only` 가 아니라 `--raw` 인 까닭은 끝 `/` 조건이 gitlink 바뀜을 맞추기 때문이다
//! (`tree-walk.c` `match_entry`: `sub/` 는 gitlink `sub` 를 맞추고 일반 파일 `sub` 는 맞추지 않는다).
//! 질문 둘을 푼다: `limited_nonempty` 는 `git log <bottom>..<head> -- <조건>` 이 커밋을 하나라도 내는가, `first_shown` 은
//! `git log -1 --format=%cI -- <조건>`(범위 없음)이 내는 커밋이다. 아직 받지 않은 커밋이 필요하면 `WalkError::Need` 로
//! 알리고 부르는 쪽이 다음 조각을 받아 처음부터 다시 푼다.

use std::collections::{HashMap, HashSet};

/// 일괄 조회의 커밋 형식(머리 줄 `\x01<커밋> <트리> <커밋 시각 초> <%cI>\x01<부모들>`).
pub const BATCH_LOG_FORMAT: &str = "--format=%x01%H %T %ct %cI%x01%P";

const HEADER_MARK: char = '\x01';
/// 머리 줄 앞부분의 칸 수(커밋, 트리, 시각 초, %cI).
const HEADER_FIELDS: usize = 4;
/// `--raw` 줄의 앞 칸 수(`:<mode> <mode> <oid> <oid> <상태>`).
const RAW_FIELDS: usize = 5;
const RAW_MARK: char = ':';
const GITLINK_MODE: &str = "160000";
/// 트리 mode 와 없음 mode(`-t` 가 내는 트리 줄의 양쪽).
const TREE_MODE: &str = "040000";
const ABSENT_MODE: &str = "000000";

/// 바뀐 잎 하나(경로 바이트, 부모나 커밋 쪽에서 gitlink 였는가).
pub type ChangedLeaf = (Vec<u8>, bool);
/// `still_interesting` 의 여유(`SLOP`).
const SLOP: u32 = 5;

/// 받은 커밋 하나.
#[derive(Debug, Clone)]
struct Commit {
    tree: String,
    time: i64,
    iso: String,
    parents: Vec<String>,
    /// 이름 묶음(빈 묶음 제외)들. 부모가 있으면 "트리가 커밋 트리와 다른 부모" 에 차례로 맞는다. 뿌리 커밋은 처음 추가된 잎.
    blocks: Vec<Vec<ChangedLeaf>>,
}

/// 걷기 실패 — 아직 받지 않은 커밋(`Need`)과 끝까지 받았는데 풀지 못함(`Broken`, 까닭 글).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkError {
    Need(String),
    Broken(String),
}

/// 이어 받은 이력.
#[derive(Debug, Default)]
pub struct History {
    commits: HashMap<String, Commit>,
    order: Vec<String>,
    finished: bool,
}

/// `core.quotePath` 의 C 인용 풀기 — `"` 로 싸이지 않은 이름은 그대로, 싸인 이름은 `\a\b\t\n\v\f\r\"\\` 와 8진 세 자리를 푼다.
pub fn unquote_c(name: &str) -> Result<Vec<u8>, String> {
    let Some(body) = name.strip_prefix('"') else { return Ok(name.as_bytes().to_vec()) };
    let body = body.strip_suffix('"').ok_or_else(|| format!("닫는 따옴표 없는 인용 이름: {name:?}"))?;
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let escaped = match bytes.get(i + 1) {
            Some(b'a') => 7,
            Some(b'b') => 8,
            Some(b't') => 9,
            Some(b'n') => 10,
            Some(b'v') => 11,
            Some(b'f') => 12,
            Some(b'r') => 13,
            Some(b'"') => b'"',
            Some(b'\\') => b'\\',
            Some(b'0'..=b'3') => {
                let digits = bytes.get(i + 1..i + 4).filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
                let digits = digits.ok_or_else(|| format!("8진 이스케이프가 세 자리가 아님: {name:?}"))?;
                out.push(digits.iter().fold(0u8, |value, digit| value * 8 + (digit - b'0')));
                i += 4;
                continue;
            }
            _ => return Err(format!("알 수 없는 이스케이프: {name:?}")),
        };
        out.push(escaped);
        i += 2;
    }
    Ok(out)
}

/// `--raw` 줄 하나 — `:<옛 mode> <새 mode> <옛 oid> <새 oid> <상태>\t<경로>`. 트리 줄(양쪽이 트리이거나 한쪽이 트리이고 다른
/// 쪽이 없음, `-t` 가 냄)은 잎이 아니라 None 이다.
fn parse_raw_line(line: &str) -> Result<Option<ChangedLeaf>, String> {
    if line.is_empty() {
        return Err("빈 이름 줄".into());
    }
    let (meta, name) = line.split_once('\t').ok_or_else(|| format!("raw 줄에 탭이 없음: {line:?}"))?;
    let fields: Vec<&str> = meta.strip_prefix(RAW_MARK).ok_or_else(|| format!("raw 줄이 아님: {line:?}"))?.split(' ').collect();
    if fields.len() != RAW_FIELDS || name.contains('\t') {
        return Err(format!("raw 줄 칸 수가 다름: {line:?}"));
    }
    let name = unquote_c(name)?;
    let tree_side = |mode: &str| mode == TREE_MODE || mode == ABSENT_MODE;
    if (fields[0] == TREE_MODE || fields[1] == TREE_MODE) && tree_side(fields[0]) && tree_side(fields[1]) {
        return Ok(None);
    }
    Ok(Some((name, fields[0] == GITLINK_MODE || fields[1] == GITLINK_MODE)))
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    /// 조각 하나(이력 출력 글)를 더한다. 더한 새 커밋 수를 돌려주고, 형식이 어긋나면 까닭 글이다.
    pub fn extend(&mut self, chunk: &str) -> Result<usize, String> {
        let mut lines: Vec<&str> = chunk.split('\n').collect();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        let mut added = 0usize;
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            let Some(rest) = line.strip_prefix(HEADER_MARK) else { return Err(format!("머리 줄이 아님: {line:?}")) };
            let Some((head, parents)) = rest.split_once(HEADER_MARK) else {
                return Err(format!("머리 줄 구분자가 없음: {line:?}"));
            };
            if parents.contains(HEADER_MARK) {
                return Err(format!("머리 줄 구분자가 많음: {line:?}"));
            }
            let fields: Vec<&str> = head.split(' ').collect();
            if fields.len() != HEADER_FIELDS || fields.iter().any(|field| field.is_empty()) {
                return Err(format!("머리 줄 칸이 넷이 아님: {line:?}"));
            }
            let time: i64 = fields[2].parse().map_err(|_| format!("커밋 시각이 정수가 아님: {line:?}"))?;
            let parents: Vec<String> =
                if parents.is_empty() { Vec::new() } else { parents.split(' ').map(str::to_string).collect() };
            if parents.iter().any(String::is_empty) {
                return Err(format!("부모 칸이 비었음: {line:?}"));
            }
            let oid = fields[0].to_string();
            let entry = match self.commits.get_mut(&oid) {
                Some(known) => {
                    if known.tree != fields[1] || known.parents != parents {
                        return Err(format!("같은 커밋의 머리 줄이 다름: {line:?}"));
                    }
                    known
                }
                None => {
                    added += 1;
                    self.order.push(oid.clone());
                    self.commits.entry(oid).or_insert(Commit {
                        tree: fields[1].to_string(),
                        time,
                        iso: fields[3].to_string(),
                        parents,
                        blocks: Vec::new(),
                    })
                }
            };
            i += 1;
            if lines.get(i) == Some(&"") {
                i += 1;
                // 줄이 하나라도 있으면 묶음이다(트리 줄만 있으면 잎 없는 묶음).
                let mut names = Vec::new();
                let mut has_lines = false;
                while i < lines.len() && !lines[i].starts_with(HEADER_MARK) {
                    has_lines = true;
                    names.extend(parse_raw_line(lines[i])?);
                    i += 1;
                }
                if has_lines {
                    entry.blocks.push(names);
                }
            }
        }
        Ok(added)
    }

    /// 이력 끝까지 받았다.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// 받은 커밋 수.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// 첫 커밋과 그 트리(일괄 조회의 HEAD).
    pub fn head(&self) -> Option<(&str, &str)> {
        let oid = self.order.first()?;
        Some((oid, &self.commits[oid].tree))
    }

    /// `oid` 가 부모 `parent`(None 이면 뿌리 커밋의 빈 트리)에 대해 바꾼 잎(받은 차례). 걷기가 쓰는 부모별 묶음 맞추기와 같은
    /// 코드이고 대조 시험이 git `diff-tree` 와 맞댄다.
    pub fn changed_leaves(&self, oid: &str, parent: Option<&str>) -> Result<Vec<ChangedLeaf>, WalkError> {
        match parent {
            Some(parent) => self.changed_against(oid, parent).map(<[ChangedLeaf]>::to_vec),
            None => self.root_leaves(oid).map(<[ChangedLeaf]>::to_vec),
        }
    }

    fn commit(&self, oid: &str) -> Result<&Commit, WalkError> {
        match self.commits.get(oid) {
            Some(commit) => Ok(commit),
            None if self.finished => Err(WalkError::Broken(format!("이력 끝까지 받았는데 커밋이 없음: {oid}"))),
            None => Err(WalkError::Need(oid.to_string())),
        }
    }

    /// `oid` 가 부모 `parent` 에 대해 바꾼 잎(부모의 트리가 같으면 빈 목록).
    fn changed_against(&self, oid: &str, parent: &str) -> Result<&[ChangedLeaf], WalkError> {
        let commit = self.commit(oid)?;
        let mut differing = Vec::new();
        for candidate in &commit.parents {
            if self.commit(candidate)?.tree != commit.tree {
                differing.push(candidate.as_str());
            }
        }
        if differing.len() != commit.blocks.len() {
            return Err(WalkError::Broken(format!(
                "부모별 묶음 수가 다름: {oid} (트리가 다른 부모 {}, 묶음 {})",
                differing.len(),
                commit.blocks.len()
            )));
        }
        Ok(match differing.iter().position(|candidate| *candidate == parent) {
            Some(index) => &commit.blocks[index],
            None => &[],
        })
    }

    /// 뿌리 커밋이 처음 추가한 잎.
    fn root_leaves(&self, oid: &str) -> Result<&[ChangedLeaf], WalkError> {
        let commit = self.commit(oid)?;
        if commit.blocks.len() > 1 {
            return Err(WalkError::Broken(format!("뿌리 커밋의 묶음이 여럿: {oid}")));
        }
        Ok(commit.blocks.first().map(Vec::as_slice).unwrap_or(&[]))
    }
}

// ── 걷기 ────────────────────────────────────────────────────────────────

const UNINTERESTING: u8 = 1;
const TREESAME: u8 = 2;
const SEEN: u8 = 4;
const ADDED: u8 = 8;
const BOTTOM: u8 = 16;

struct Walk<'a> {
    history: &'a History,
    matches: &'a dyn Fn(&[u8], bool) -> bool,
    flags: HashMap<String, u8>,
    parsed: HashSet<String>,
    rewritten: HashMap<String, Vec<String>>,
}

impl<'a> Walk<'a> {
    fn new(history: &'a History, matches: &'a dyn Fn(&[u8], bool) -> bool) -> Walk<'a> {
        Walk { history, matches, flags: HashMap::new(), parsed: HashSet::new(), rewritten: HashMap::new() }
    }

    fn flag(&self, oid: &str) -> u8 {
        self.flags.get(oid).copied().unwrap_or(0)
    }

    fn set(&mut self, oid: &str, bits: u8) {
        *self.flags.entry(oid.to_string()).or_insert(0) |= bits;
    }

    fn parents(&self, oid: &str) -> Result<Vec<String>, WalkError> {
        match self.rewritten.get(oid) {
            Some(parents) => Ok(parents.clone()),
            None => Ok(self.history.commit(oid)?.parents.clone()),
        }
    }

    fn time(&self, oid: &str) -> Result<i64, WalkError> {
        Ok(self.history.commit(oid)?.time)
    }

    /// 커밋 객체를 읽는다(git `parse_commit`): 받지 않은 커밋이면 여기서 알린다.
    fn parse(&mut self, oid: &str) -> Result<(), WalkError> {
        self.history.commit(oid)?;
        self.parsed.insert(oid.to_string());
        Ok(())
    }

    fn treesame_to(&self, oid: &str, parent: &str) -> Result<bool, WalkError> {
        Ok(!self.history.changed_against(oid, parent)?.iter().any(|(leaf, gitlink)| (self.matches)(leaf, *gitlink)))
    }

    fn same_as_empty(&self, oid: &str) -> Result<bool, WalkError> {
        Ok(!self.history.root_leaves(oid)?.iter().any(|(leaf, gitlink)| (self.matches)(leaf, *gitlink)))
    }

    /// `relevant_commit` — UNINTERESTING 이어도 범위 아래끝(BOTTOM)이면 관련 있다.
    fn relevant(&self, oid: &str) -> bool {
        self.flag(oid) & (UNINTERESTING | BOTTOM) != UNINTERESTING
    }

    fn mark_parents_uninteresting(&mut self, oid: &str) -> Result<(), WalkError> {
        let mut pending = Vec::new();
        if self.parsed.contains(oid) {
            for parent in self.parents(oid)? {
                self.mark_one(&parent, &mut pending)?;
            }
        }
        while let Some(next) = pending.pop() {
            self.mark_one(&next, &mut pending)?;
        }
        Ok(())
    }

    fn mark_one(&mut self, oid: &str, pending: &mut Vec<String>) -> Result<(), WalkError> {
        if self.flag(oid) & UNINTERESTING != 0 {
            return Ok(());
        }
        self.set(oid, UNINTERESTING);
        if self.parsed.contains(oid) {
            pending.extend(self.parents(oid)?);
        }
        Ok(())
    }

    fn try_to_simplify(&mut self, oid: &str) -> Result<(), WalkError> {
        let parents = self.parents(oid)?;
        if parents.is_empty() {
            if self.same_as_empty(oid)? {
                self.set(oid, TREESAME);
            }
            return Ok(());
        }
        let (mut relevant_parents, mut relevant_change, mut irrelevant_change) = (0usize, false, false);
        for parent in &parents {
            let relevant = self.relevant(parent);
            if relevant {
                relevant_parents += 1;
            }
            self.parse(parent)?;
            if self.treesame_to(oid, parent)? {
                if !relevant {
                    continue;
                }
                self.rewritten.insert(oid.to_string(), vec![parent.clone()]);
                self.set(oid, TREESAME);
                return Ok(());
            }
            if relevant {
                relevant_change = true;
            } else {
                irrelevant_change = true;
            }
        }
        let treesame = if relevant_parents > 0 { !relevant_change } else { !irrelevant_change };
        if treesame {
            self.set(oid, TREESAME);
        }
        Ok(())
    }

    fn insert_by_date(&self, list: &mut Vec<String>, oid: &str) -> Result<(), WalkError> {
        let date = self.time(oid)?;
        let mut index = 0usize;
        while index < list.len() && self.time(&list[index])? >= date {
            index += 1;
        }
        list.insert(index, oid.to_string());
        Ok(())
    }

    fn process_parents(&mut self, oid: &str, list: &mut Vec<String>) -> Result<(), WalkError> {
        if self.flag(oid) & ADDED != 0 {
            return Ok(());
        }
        self.set(oid, ADDED);
        if self.flag(oid) & UNINTERESTING != 0 {
            for parent in self.parents(oid)? {
                self.set(&parent, UNINTERESTING);
                self.parse(&parent)?;
                if !self.history.commit(&parent)?.parents.is_empty() {
                    self.mark_parents_uninteresting(&parent)?;
                }
                if self.flag(&parent) & SEEN != 0 {
                    continue;
                }
                self.set(&parent, SEEN);
                self.insert_by_date(list, &parent)?;
            }
            return Ok(());
        }
        self.try_to_simplify(oid)?;
        for parent in self.parents(oid)? {
            self.parse(&parent)?;
            if self.flag(&parent) & SEEN == 0 {
                self.set(&parent, SEEN);
                self.insert_by_date(list, &parent)?;
            }
        }
        Ok(())
    }
}

/// `git log <bottom>..<head> -- <조건>` 이 커밋을 하나라도 내는가(`limit_list` 와 보이는 커밋 판정).
pub fn limited_nonempty(history: &History, head: &str, bottom: &str, matches: &dyn Fn(&[u8], bool) -> bool) -> Result<bool, WalkError> {
    let mut walk = Walk::new(history, matches);
    let mut starts: Vec<String> = Vec::new();
    for (oid, uninteresting) in [(bottom, true), (head, false)] {
        walk.parse(oid)?;
        if uninteresting {
            walk.set(oid, UNINTERESTING | BOTTOM);
            walk.mark_parents_uninteresting(oid)?;
        }
        if walk.flag(oid) & SEEN == 0 {
            walk.set(oid, SEEN);
            starts.push(oid.to_string());
        }
    }
    // 시각이 늦은 차례(같은 시각은 넣은 차례).
    let mut keyed = Vec::with_capacity(starts.len());
    for oid in starts {
        keyed.push((walk.time(&oid)?, oid));
    }
    keyed.sort_by(|a, b| b.0.cmp(&a.0));
    let mut list: Vec<String> = keyed.into_iter().map(|(_, oid)| oid).collect();
    let mut new_list: Vec<String> = Vec::new();
    let mut slop = SLOP;
    // git 의 TIME_MAX — 마지막으로 새 목록에 넣은 커밋 시각.
    let mut date: Option<i64> = None;
    while !list.is_empty() {
        let oid = list.remove(0);
        walk.process_parents(&oid, &mut list)?;
        if walk.flag(&oid) & UNINTERESTING != 0 {
            walk.mark_parents_uninteresting(&oid)?;
            // still_interesting
            let Some(first) = list.first() else { break };
            if let Some(date) = date {
                if date <= walk.time(first)? {
                    slop = SLOP;
                    continue;
                }
            }
            if !list.iter().all(|other| walk.flag(other) & UNINTERESTING != 0) {
                slop = SLOP;
                continue;
            }
            slop -= 1;
            if slop > 0 {
                continue;
            }
            break;
        }
        date = Some(walk.time(&oid)?);
        new_list.push(oid);
    }
    Ok(new_list.iter().any(|oid| walk.flag(oid) & (TREESAME | UNINTERESTING) == 0))
}

/// `git log -1 --format=%cI -- <조건>` 이 고르는 커밋의 `%cI`. 고른 커밋이 없으면 None(git 의 빈 출력).
pub fn first_shown(history: &History, head: &str, matches: &dyn Fn(&[u8], bool) -> bool) -> Result<Option<String>, WalkError> {
    let mut walk = Walk::new(history, matches);
    walk.parse(head)?;
    walk.set(head, SEEN);
    let mut list = vec![head.to_string()];
    while !list.is_empty() {
        let oid = list.remove(0);
        walk.process_parents(&oid, &mut list)?;
        if walk.flag(&oid) & TREESAME != 0 {
            continue;
        }
        return Ok(Some(history.commit(&oid)?.iso.clone()));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_rules() {
        assert_eq!(unquote_c("plain name").unwrap(), b"plain name");
        assert_eq!(unquote_c("\"a\\tb\\\"c\\\\d\"").unwrap(), b"a\tb\"c\\d");
        assert_eq!(unquote_c("\"\\352\\260\\200\"").unwrap(), "가".as_bytes());
        assert_eq!(unquote_c("\"\\377x\"").unwrap(), b"\xffx");
        assert!(unquote_c("\"open").is_err());
        assert!(unquote_c("\"\\q\"").is_err());
        assert!(unquote_c("\"\\37\"").is_err());
    }

    #[test]
    fn parse_errors_are_reasons() {
        let mut history = History::new();
        assert!(history.extend("not a header\n").is_err());
        assert!(history.extend("\x01a b 1\x01\n").is_err());
        assert!(history.extend("\x01a b x c\x01\n").is_err());
        assert!(history.extend("\x01a b 1 c\x01p\n\n:100644 100644 1 2 M\tx\n\nz\n").is_err());
        assert!(history.extend("\x01a b 1 c\x01p\n\nx\n").is_err());
        assert!(history.extend("\x01a b 1 c\x01p\n\n:100644 1 2 M\tx\n").is_err());
        assert!(history.extend("\x01a b 1 c\x01 p\n").is_err());
        let mut history = History::new();
        assert_eq!(history.extend("\x01h t 2 i2\x01p\n\n:100644 100644 1 2 M\tf\n\x01p t0 1 i1\x01\n\n:000000 160000 0 1 A\tf\n").unwrap(), 2);
        assert_eq!(history.head(), Some(("h", "t")));
        assert_eq!(history.extend("\x01p t0 1 i1\x01\n").unwrap(), 0);
    }

    #[test]
    fn missing_commit_is_need_until_finished() {
        let mut history = History::new();
        history.extend("\x01h t 2 i2\x01p\n\n:100644 100644 1 2 M\tf\n").unwrap();
        let all = |_: &[u8], _: bool| true;
        assert_eq!(first_shown(&history, "h", &all), Err(WalkError::Need("p".into())));
        history.finish();
        assert!(matches!(first_shown(&history, "h", &all), Err(WalkError::Broken(_))));
    }
}

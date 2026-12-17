//! Python 표준 `difflib` 의 `SequenceMatcher`(junk 판정 없음, `autojunk` 선택)와 `unified_diff` 를 같은 결과로 옮긴 것.
//!
//! 같은 길이의 일치가 여럿이면 앞(작은 `i`, 그다음 작은 `j`)을 고르고, `autojunk` 가 켜져 있으면 길이 200 이상인 `b` 에서
//! `len(b) // 100 + 1` 번보다 많이 나오는 원소를 `b2j` 에서 뺀다(Python 과 같다). 줄 끝 처리는 하지 않는다: 줄은 받은 그대로 잇는다
//! (끝 줄바꿈이 없는 줄 뒤에 줄바꿈을 붙이지 않는다).

use std::collections::HashMap;

/// `autojunk` 가 흔한 원소를 보기 시작하는 `b` 길이.
const AUTOJUNK_MIN_LENGTH: usize = 200;
/// `unified_diff` 의 앞뒤 문맥 줄 수(Python 기본 `n=3`).
const UNIFIED_CONTEXT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpTag {
    Equal,
    Replace,
    Delete,
    Insert,
}

impl OpTag {
    /// Python 이 쓰는 이름.
    pub fn name(self) -> &'static str {
        match self {
            OpTag::Equal => "equal",
            OpTag::Replace => "replace",
            OpTag::Delete => "delete",
            OpTag::Insert => "insert",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opcode {
    pub tag: OpTag,
    pub i1: usize,
    pub i2: usize,
    pub j1: usize,
    pub j2: usize,
}

/// `difflib.SequenceMatcher(None, a, b, autojunk)`.
pub struct SequenceMatcher<'a> {
    a: &'a [&'a str],
    b: &'a [&'a str],
    b2j: HashMap<&'a str, Vec<usize>>,
}

impl<'a> SequenceMatcher<'a> {
    pub fn new(a: &'a [&'a str], b: &'a [&'a str], autojunk: bool) -> Self {
        let mut b2j: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (index, element) in b.iter().enumerate() {
            b2j.entry(*element).or_default().push(index);
        }
        if autojunk && b.len() >= AUTOJUNK_MIN_LENGTH {
            let limit = b.len() / 100 + 1;
            b2j.retain(|_, indices| indices.len() <= limit);
        }
        SequenceMatcher { a, b, b2j }
    }

    /// `find_longest_match(alo, ahi, blo, bhi)` — (i, j, 길이). junk 가 없으므로 끝 늘리기는 같은 원소만 본다.
    fn find_longest_match(&self, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (mut best_i, mut best_j, mut best_size) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut next: HashMap<usize, usize> = HashMap::new();
            if let Some(indices) = self.b2j.get(self.a[i]) {
                for &j in indices {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j.checked_sub(1).and_then(|previous| j2len.get(&previous)).copied().unwrap_or(0) + 1;
                    next.insert(j, k);
                    if k > best_size {
                        best_i = i + 1 - k;
                        best_j = j + 1 - k;
                        best_size = k;
                    }
                }
            }
            j2len = next;
        }
        while best_i > alo && best_j > blo && self.a[best_i - 1] == self.b[best_j - 1] {
            best_i -= 1;
            best_j -= 1;
            best_size += 1;
        }
        while best_i + best_size < ahi && best_j + best_size < bhi && self.a[best_i + best_size] == self.b[best_j + best_size] {
            best_size += 1;
        }
        (best_i, best_j, best_size)
    }

    /// `get_matching_blocks()` — 이웃 블록을 합치고 끝에 (len a, len b, 0) 을 붙인다.
    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let (la, lb) = (self.a.len(), self.b.len());
        let mut queue = vec![(0, la, 0, lb)];
        let mut blocks = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        blocks.sort_unstable();
        let mut merged = Vec::new();
        let (mut i1, mut j1, mut k1) = (0, 0, 0);
        for (i2, j2, k2) in blocks {
            if i1 + k1 == i2 && j1 + k1 == j2 {
                k1 += k2;
            } else {
                if k1 > 0 {
                    merged.push((i1, j1, k1));
                }
                (i1, j1, k1) = (i2, j2, k2);
            }
        }
        if k1 > 0 {
            merged.push((i1, j1, k1));
        }
        merged.push((la, lb, 0));
        merged
    }

    /// `get_opcodes()`.
    pub fn get_opcodes(&self) -> Vec<Opcode> {
        let (mut i, mut j) = (0, 0);
        let mut answer = Vec::new();
        for (ai, bj, size) in self.matching_blocks() {
            let tag = if i < ai && j < bj {
                Some(OpTag::Replace)
            } else if i < ai {
                Some(OpTag::Delete)
            } else if j < bj {
                Some(OpTag::Insert)
            } else {
                None
            };
            if let Some(tag) = tag {
                answer.push(Opcode { tag, i1: i, i2: ai, j1: j, j2: bj });
            }
            i = ai + size;
            j = bj + size;
            if size > 0 {
                answer.push(Opcode { tag: OpTag::Equal, i1: ai, i2: i, j1: bj, j2: j });
            }
        }
        answer
    }

    /// `get_grouped_opcodes(n)`.
    pub fn get_grouped_opcodes(&self, context: usize) -> Vec<Vec<Opcode>> {
        let mut codes = self.get_opcodes();
        if codes.is_empty() {
            codes.push(Opcode { tag: OpTag::Equal, i1: 0, i2: 1, j1: 0, j2: 1 });
        }
        if let Some(first) = codes.first_mut().filter(|code| code.tag == OpTag::Equal) {
            first.i1 = first.i1.max(first.i2.saturating_sub(context));
            first.j1 = first.j1.max(first.j2.saturating_sub(context));
        }
        if let Some(last) = codes.last_mut().filter(|code| code.tag == OpTag::Equal) {
            last.i2 = last.i2.min(last.i1 + context);
            last.j2 = last.j2.min(last.j1 + context);
        }
        let double = context + context;
        let mut groups = Vec::new();
        let mut group = Vec::new();
        for mut code in codes {
            if code.tag == OpTag::Equal && code.i2 - code.i1 > double {
                group.push(Opcode { i2: code.i2.min(code.i1 + context), j2: code.j2.min(code.j1 + context), ..code });
                groups.push(std::mem::take(&mut group));
                code.i1 = code.i1.max(code.i2.saturating_sub(context));
                code.j1 = code.j1.max(code.j2.saturating_sub(context));
            }
            group.push(code);
        }
        if !group.is_empty() && !(group.len() == 1 && group[0].tag == OpTag::Equal) {
            groups.push(group);
        }
        groups
    }
}

/// `_format_range_unified(start, stop)`.
fn format_range(start: usize, stop: usize) -> String {
    let length = stop - start;
    match length {
        1 => format!("{}", start + 1),
        0 => format!("{start},0"),
        _ => format!("{},{length}", start + 1),
    }
}

/// `"".join(difflib.unified_diff(a, b, fromfile, tofile))` — n=3, lineterm "\n", autojunk 켬, 날짜 없음. 같으면 빈 글.
pub fn unified_diff(a: &[&str], b: &[&str], fromfile: &str, tofile: &str) -> String {
    let matcher = SequenceMatcher::new(a, b, true);
    let mut out = String::new();
    for (index, group) in matcher.get_grouped_opcodes(UNIFIED_CONTEXT).iter().enumerate() {
        if index == 0 {
            out.push_str(&format!("--- {fromfile}\n+++ {tofile}\n"));
        }
        let (first, last) = (group[0], group[group.len() - 1]);
        out.push_str(&format!("@@ -{} +{} @@\n", format_range(first.i1, last.i2), format_range(first.j1, last.j2)));
        for code in group {
            if code.tag == OpTag::Equal {
                for line in &a[code.i1..code.i2] {
                    out.push(' ');
                    out.push_str(line);
                }
                continue;
            }
            if matches!(code.tag, OpTag::Replace | OpTag::Delete) {
                for line in &a[code.i1..code.i2] {
                    out.push('-');
                    out.push_str(line);
                }
            }
            if matches!(code.tag, OpTag::Replace | OpTag::Insert) {
                for line in &b[code.j1..code.j2] {
                    out.push('+');
                    out.push_str(line);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 같은 두 목록은 equal 하나, 빈 diff 는 머리 줄도 내지 않는다. 범위 머리의 길이 0·1 꼴과 끝 줄바꿈 없는 줄(그대로 잇는다).
    #[test]
    fn opcodes_and_unified_shapes() {
        let same = ["a\n", "b\n"];
        assert_eq!(
            SequenceMatcher::new(&same, &same, true).get_opcodes(),
            vec![Opcode { tag: OpTag::Equal, i1: 0, i2: 2, j1: 0, j2: 2 }]
        );
        assert_eq!(unified_diff(&same, &same, "x", "y"), "");
        assert_eq!(unified_diff(&[], &[], "x", "y"), "");
        assert_eq!(unified_diff(&[], &["a\n"], "x", "y"), "--- x\n+++ y\n@@ -0,0 +1 @@\n+a\n");
        assert_eq!(unified_diff(&["a"], &["a\n"], "x", "y"), "--- x\n+++ y\n@@ -1 +1 @@\n-a+a\n");
        let a = ["1\n", "2\n", "3\n", "4\n", "5\n", "6\n", "7\n", "8\n", "9\n"];
        let b = ["1\n", "2\n", "3\n", "4\n", "X\n", "6\n", "7\n", "8\n", "9\n"];
        assert_eq!(unified_diff(&a, &b, "f", "f@latest"), "--- f\n+++ f@latest\n@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+X\n 6\n 7\n 8\n");
        // 같은 길이 일치가 둘이면 앞이다(Python 은 `k > bestsize` 일 때만 바꾼다).
        let matcher = SequenceMatcher::new(&["x", "y"], &["y", "x"], false);
        assert_eq!(matcher.get_opcodes()[0], Opcode { tag: OpTag::Insert, i1: 0, i2: 0, j1: 0, j2: 1 });
    }
}

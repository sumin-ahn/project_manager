//! 티켓 보드 lint 의 순수 판정 (Python `app/ticket_lint.py`): 의존 그래프(부재·자기 참조·짝 없음·순환), 소유 표시 잔존,
//! 본문에 남은 구 역할 절 주석, 라운드·묶음 finding 글.
//!
//! 의존 검사는 Python dict 의미를 따른다. 키는 머리말 `id` 값이고(같은 키가 다시 나오면 자리는 처음, 값은 나중 것),
//! 키 비교는 Python 해시·같음(`1 == 1.0 == True`)과 같다. 목록·매핑을 키로 쓰는 자리와 반복할 수 없는 값은 Python 과 같은
//! 글의 `TypeError` 다. 순환 찾기는 반복형 깊이 우선이라 사슬 길이에 한도가 없다(Python 은 재귀 한도에서 멈춘다).

use crate::lint_report::LintFinding;
use crate::ticket_rules::PyTypeError;
use pm_pycompat::pyfmt::{py_lstrip, py_repr, py_splitlines, py_str};
use pm_pycompat::pyyaml::Value;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

const KIND_SELF_REFERENCE: &str = "self-reference";
const KIND_UNKNOWN: &str = "unknown";
const KIND_ASYMMETRIC: &str = "asymmetric";
const KIND_CYCLE: &str = "cycle";
const DEPENDS_ON: &str = "depends_on";
const BLOCKS: &str = "blocks";
const CYCLE_JOINER: &str = " → ";

/// `open-claimed-contradiction` 이 보는 소유 표시 세 필드(순서대로).
const CLAIM_RESIDUE_FIELDS: [&str; 3] = ["claimed_by", "claimed_at", "claimed_rev"];
pub const KIND_OPEN_CLAIMED: &str = "open-claimed-contradiction";

/// 구 단일 파일 컨테이너의 주석 줄 머리(`_LEGACY_GROWTH_MARKERS`).
const LEGACY_GROWTH_MARKERS: [&str; 2] = ["<!-- pm-ticket-section:", "<!-- pm-ticket-seal"];
const CODE_FENCE: &str = "```";
pub const KIND_LEGACY_GROWTH: &str = "legacy-growth-section";
const LEGACY_GROWTH_MIGRATION_HINT: &str = "변환 명령은 v1.8.1 까지 있었다(`board.py rounds migrate`). 절 내용을 라운드 파일로 옮기거나 `pm-ticket-section`·`pm-ticket-seal` 주석 줄을 지워 본문 텍스트로 남겨라";

pub const KIND_ROUND_STRAY: &str = "round-stray";
pub const KIND_ROUND_UNREADABLE: &str = "round-unreadable";
pub const KIND_ROUND_TEMPORARY: &str = "round-temporary";
pub const KIND_CLUSTER_MEMBER: &str = "cluster-member-missing";
pub const KIND_CLUSTER_DUPLICATE: &str = "cluster-duplicate";

/// Python dict 키 — 해시와 같음이 Python 과 같은 값. 참거짓과 정수인 실수는 정수로 모인다.
#[derive(Debug, Clone)]
pub enum DepKey {
    None,
    Int(i64),
    Float(f64),
    Str(String),
    /// 날짜·시각(값 그대로 비교).
    Other(Value),
}

impl PartialEq for DepKey {
    fn eq(&self, other: &DepKey) -> bool {
        match (self, other) {
            (DepKey::None, DepKey::None) => true,
            (DepKey::Int(a), DepKey::Int(b)) => a == b,
            (DepKey::Float(a), DepKey::Float(b)) => a == b,
            (DepKey::Str(a), DepKey::Str(b)) => a == b,
            (DepKey::Other(a), DepKey::Other(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for DepKey {}

impl Hash for DepKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            DepKey::None => 0u8.hash(state),
            DepKey::Int(i) => (1u8, i).hash(state),
            DepKey::Float(f) => (2u8, f.to_bits()).hash(state),
            DepKey::Str(s) => (3u8, s).hash(state),
            DepKey::Other(value) => (4u8, py_repr(value)).hash(state),
        }
    }
}

/// CPython 오류 글의 형 이름.
fn tp_name(value: &Value) -> &'static str {
    match value {
        Value::Date { .. } => "datetime.date",
        Value::DateTime(_) => "datetime.datetime",
        other => other.type_name(),
    }
}

/// 값의 dict 키. 목록·매핑은 `TypeError: unhashable type`.
pub fn dep_key(value: &Value) -> Result<DepKey, PyTypeError> {
    Ok(match value {
        Value::Null => DepKey::None,
        Value::Bool(b) => DepKey::Int(i64::from(*b)),
        Value::Int(i) => DepKey::Int(*i),
        Value::Float(f) if f.fract() == 0.0 && f.abs() < 9.2e18 => DepKey::Int(*f as i64),
        Value::Float(f) => DepKey::Float(*f),
        Value::Str(s) => DepKey::Str(s.clone()),
        Value::Date { .. } | Value::DateTime(_) => DepKey::Other(value.clone()),
        Value::Seq(_) | Value::Map(_) => return Err(PyTypeError(format!("unhashable type: '{}'", value.type_name()))),
    })
}

/// Python `==` — 수는 형을 넘어 값으로, 목록·매핑은 원소마다.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn number(value: &Value) -> Option<f64> {
        match value {
            Value::Bool(b) => Some(f64::from(u8::from(*b))),
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Seq(x), Value::Seq(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| py_eq(k, k2) && py_eq(v, v2)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            (None, None) => a == b,
            _ => false,
        },
    }
}

/// `list(fm.get(field) or [])` — 거짓 값은 빈 목록, 목록은 원소, 글은 글자, 매핑은 키, 그 밖은 `TypeError`.
pub fn dep_items(fm: &Value, field: &str) -> Result<Vec<Value>, PyTypeError> {
    let Some(value) = fm.get(field).filter(|value| value.truthy()) else { return Ok(Vec::new()) };
    Ok(match value {
        Value::Seq(items) => items.clone(),
        Value::Str(text) => text.chars().map(|c| Value::Str(c.to_string())).collect(),
        Value::Map(entries) => entries.iter().map(|(key, _)| key.clone()).collect(),
        other => return Err(PyTypeError(format!("'{}' object is not iterable", tp_name(other)))),
    })
}

/// 의존 검사의 티켓 하나 — `id` 는 표의 키(머리말 `id`, 없으면 부르는 쪽이 정한 파일 이름 ID), `fm` 은 머리말 매핑.
pub struct DepTicket {
    pub id: Value,
    pub fm: Value,
}

/// 티켓 표 — Python dict. 자리는 처음 키, 값은 나중 머리말.
struct TicketTable<'a> {
    keys: Vec<&'a Value>,
    fms: Vec<&'a Value>,
    index: HashMap<DepKey, usize>,
}

impl<'a> TicketTable<'a> {
    fn build(tickets: &'a [DepTicket]) -> Result<TicketTable<'a>, PyTypeError> {
        let mut table = TicketTable { keys: Vec::new(), fms: Vec::new(), index: HashMap::new() };
        for ticket in tickets {
            let key = dep_key(&ticket.id)?;
            match table.index.get(&key) {
                Some(&at) => table.fms[at] = &ticket.fm,
                None => {
                    table.index.insert(key, table.keys.len());
                    table.keys.push(&ticket.id);
                    table.fms.push(&ticket.fm);
                }
            }
        }
        Ok(table)
    }

    /// `value in tickets` — 해시가 안 되는 값은 `TypeError`.
    fn position(&self, value: &Value) -> Result<Option<usize>, PyTypeError> {
        Ok(self.index.get(&dep_key(value)?).copied())
    }
}

fn contains(items: &[Value], value: &Value) -> bool {
    items.iter().any(|item| py_eq(item, value))
}

/// `lint_dependencies` 의 판정 — 표 순서로 자기 참조·부재·짝 없음, 끝에 순환.
pub fn dependency_findings(tickets: &[DepTicket]) -> Result<Vec<LintFinding>, PyTypeError> {
    let table = TicketTable::build(tickets)?;
    let mut findings = Vec::new();
    for (at, tid) in table.keys.iter().enumerate() {
        let fm = table.fms[at];
        let label = py_str(tid);
        let deps = dep_items(fm, DEPENDS_ON)?;
        let blocks = dep_items(fm, BLOCKS)?;
        for (items, field) in [(&deps, DEPENDS_ON), (&blocks, BLOCKS)] {
            if contains(items, tid) {
                findings.push(LintFinding::new(&label, KIND_SELF_REFERENCE, format!("{field} contains itself")));
            }
        }
        for (items, field) in [(&deps, DEPENDS_ON), (&blocks, BLOCKS)] {
            for reference in items.iter() {
                if !py_eq(reference, tid) && table.position(reference)?.is_none() {
                    findings.push(LintFinding::new(&label, KIND_UNKNOWN, format!("{field} references missing {}", py_str(reference))));
                }
            }
        }
        for reference in &blocks {
            if py_eq(reference, tid) {
                continue;
            }
            let Some(other) = table.position(reference)? else { continue };
            let other_deps = dep_items(table.fms[other], DEPENDS_ON)?;
            if !contains(&other_deps, tid) {
                let shown = py_str(reference);
                findings.push(LintFinding::new(&label, KIND_ASYMMETRIC, format!("blocks {shown} but {shown}.depends_on lacks {label}")));
            }
        }
    }
    let mut graph: Vec<Vec<(usize, Value)>> = Vec::with_capacity(table.keys.len());
    for (at, tid) in table.keys.iter().enumerate() {
        let mut edges = Vec::new();
        for dep in dep_items(table.fms[at], DEPENDS_ON)? {
            if let Some(target) = table.position(&dep)? {
                if !py_eq(&dep, tid) {
                    edges.push((target, dep));
                }
            }
        }
        graph.push(edges);
    }
    let indices: Vec<Vec<usize>> = graph.iter().map(|edges| edges.iter().map(|(target, _)| *target).collect()).collect();
    for cycle in find_cycles(&indices) {
        // 경로의 첫 마디는 표의 키, 나머지는 그 앞 마디의 depends_on 원소 값이다(Python `stack`).
        let mut nodes: Vec<&Value> = vec![table.keys[cycle[0]]];
        for pair in cycle.windows(2) {
            let edge = graph[pair[0]].iter().find(|(target, _)| *target == pair[1]).expect("순환 경로는 그래프의 변을 따른다");
            nodes.push(&edge.1);
        }
        let mut parts = Vec::with_capacity(nodes.len());
        for (item, node) in nodes.iter().enumerate() {
            match node {
                Value::Str(text) => parts.push(text.as_str()),
                other => {
                    return Err(PyTypeError(format!("sequence item {item}: expected str instance, {} found", tp_name(other))));
                }
            }
        }
        findings.push(LintFinding::new(py_str(table.keys[cycle[0]]), KIND_CYCLE, format!("circular depends_on: {}", parts.join(CYCLE_JOINER))));
    }
    Ok(findings)
}

/// `_find_cycles` — 마디 번호 그래프의 순환 경로(닫는 마디를 끝에 다시 둠). 같은 마디 집합은 한 번. Python 재귀 깊이 우선과
/// 같은 방문 순서를 반복형으로 만든다.
pub fn find_cycles(graph: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const WHITE: u8 = 0;
    const GRAY: u8 = 1;
    const BLACK: u8 = 2;
    let mut color = vec![WHITE; graph.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut cycles = Vec::new();
    let mut seen: HashSet<Vec<usize>> = HashSet::new();
    for root in 0..graph.len() {
        if color[root] != WHITE {
            continue;
        }
        // (마디, 다음에 볼 이웃 자리)
        let mut frames: Vec<(usize, usize)> = vec![(root, 0)];
        color[root] = GRAY;
        stack.push(root);
        while let Some(frame) = frames.last_mut() {
            let (node, next) = *frame;
            if next == graph[node].len() {
                frames.pop();
                stack.pop();
                color[node] = BLACK;
                continue;
            }
            frame.1 += 1;
            let target = graph[node][next];
            if color[target] == GRAY {
                let start = stack.iter().position(|item| *item == target).expect("회색 마디는 스택에 있다");
                let mut cycle = stack[start..].to_vec();
                cycle.push(target);
                let mut key = cycle.clone();
                key.sort_unstable();
                key.dedup();
                if seen.insert(key) {
                    cycles.push(cycle);
                }
            } else if color[target] == WHITE {
                color[target] = GRAY;
                stack.push(target);
                frames.push((target, 0));
            }
        }
    }
    cycles
}

/// `lint_claim_identity` 의 한 티켓 — `open` 인데 소유 표시가 남았으면 한 건. 라벨은 `fm.get("id", "?")`.
pub fn claim_residue_finding(fm: &Value) -> Option<LintFinding> {
    let residue: Vec<String> = CLAIM_RESIDUE_FIELDS
        .iter()
        .filter_map(|field| fm.get(field).filter(|value| value.truthy()).map(|value| format!("{field}={}", py_repr(value))))
        .collect();
    if residue.is_empty() {
        return None;
    }
    let label = fm.get("id").map(py_str).unwrap_or_else(|| "?".to_string());
    Some(LintFinding::new(
        label,
        KIND_OPEN_CLAIMED,
        format!(
            "status=open 인데 {} 잔존 — 소유 표시와 상태가 모순이다. 진행 중이 아니면 잔존 필드를 지우고, 진행 중이면 claimed/ 로 옮겨 일치시켜라.",
            residue.join(", ")
        ),
    ))
}

/// `_has_legacy_growth_markers` — 펜스 밖 0열의 구 역할 절 주석 줄이 있는가. 펜스를 여닫는 줄도 펜스 안이다.
pub fn has_legacy_growth_markers(body: &str) -> bool {
    let mut inside = false;
    for line in py_splitlines(body, false) {
        if py_lstrip(line).starts_with(CODE_FENCE) {
            inside = !inside;
            continue;
        }
        if !inside && LEGACY_GROWTH_MARKERS.iter().any(|marker| line.starts_with(marker)) {
            return true;
        }
    }
    false
}

/// 구 역할 절 finding.
pub fn legacy_growth_finding(label: &str) -> LintFinding {
    LintFinding::new(label, KIND_LEGACY_GROWTH, format!("본문에 구 역할 절 주석이 남아 있다 — {LEGACY_GROWTH_MIGRATION_HINT}"))
}

/// 라운드 폴더 자리의 파일(`rel` 은 홈 기준 표시).
pub fn round_stray_detail(rel: &str) -> String {
    format!("라운드 디렉터리 자리에 파일이 있다: {rel} (이 자리엔 티켓별 라운드 디렉터리만 산다)")
}

/// 한 티켓의 라운드 판정 실패(`exc` 는 Python `str(exc)`).
pub fn round_unreadable_detail(exc: &str) -> String {
    format!("라운드 판정 실패(이 티켓만 건너뛴다): {exc}")
}

/// 남은 엔진 임시 파일(이름은 글 정렬).
pub fn round_temporary_detail(names: &[String]) -> String {
    format!("남은 엔진 임시 파일 {}개(교체 중 크래시 의심): {}", names.len(), names.join(", "))
}

/// 묶음 기록이 가리키는 티켓이 board 에 없다.
pub fn cluster_member_missing_detail(tid: &str) -> String {
    format!("멤버 티켓 부재: {tid} — 묶음 기록이 board 에 없는 티켓을 가리킨다(draft 는 승격 전까지 공유 board 밖이다)")
}

/// 한 티켓을 둘 이상의 묶음이 선언했다(`declared` 는 글 정렬).
pub fn cluster_duplicate_detail(declared: &[String]) -> String {
    format!("중복 귀속: {} — 티켓은 한 묶음에만 속한다", declared.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 재귀가 아니라서 Python 재귀 한도(약 1,000)를 넘는 사슬도 끝까지 간다(다른 동작 5).
    #[test]
    fn long_chain_cycle_is_found_without_recursion() {
        const CHAIN: usize = 200_000;
        let mut graph: Vec<Vec<usize>> = (0..CHAIN).map(|node| vec![node + 1]).collect();
        graph[CHAIN - 1] = vec![0];
        let cycles = find_cycles(&graph);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), CHAIN + 1);
        assert_eq!((cycles[0][0], cycles[0][CHAIN]), (0, 0));
    }
}

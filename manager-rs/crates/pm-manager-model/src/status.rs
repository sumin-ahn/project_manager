//! 상태 점·판 배지 판정 (`lib/status.ts`). 값은 전부 `status --json` 에서 오고 여기서 새로 계산하지 않는다.

use crate::api::{SlotRow, TagsResponse, TaskRow};
use serde::Deserialize;
use serde_json::Value;
use std::sync::OnceLock;

/// 판정표는 Python 시험(`tests/test_manager_status_dot_rule.py` 등)과 같은 파일 하나다(사본을 두지 않는다).
const RULES_JSON: &str = include_str!("status-dots.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Blue,
    Gray,
    Orange,
}

impl Dot {
    pub fn name(self) -> &'static str {
        match self {
            Dot::Blue => "blue",
            Dot::Gray => "gray",
            Dot::Orange => "orange",
        }
    }
}

/// 그 행에서 여는 동작 — 판정표의 셋째 칼럼이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Change,
    Disabled,
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DotVerdict {
    pub dot: Dot,
    pub label: String,
    pub actions: RowAction,
}

#[derive(Deserialize)]
struct Rule {
    field: String,
    equals: Value,
    dot: String,
    label: String,
    actions: String,
}

#[derive(Deserialize)]
struct Rules {
    rules: Vec<Rule>,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Rules> = OnceLock::new();
    &RULES.get_or_init(|| serde_json::from_str(RULES_JSON).expect("상태 점 규칙 파일(status-dots.json)을 읽지 못했다")).rules
}

/// 판정에 쓰는 필드 — 슬롯·task 행이 같은 규칙을 탄다. 그 행에 없는 필드는 null 이다.
pub trait StatusRow {
    fn field(&self, name: &str) -> Value;
}

impl StatusRow for SlotRow {
    fn field(&self, name: &str) -> Value {
        match name {
            "slot" => Value::from(self.slot.clone()),
            "repo" => Value::from(self.repo.clone()),
            "state" => Value::from(self.state.clone()),
            "session" => Value::from(self.session.clone()),
            "alive" => Value::from(self.alive),
            "role" => Value::from(self.role.clone()),
            "task" => Value::from(self.task.clone()),
            "branch" => Value::from(self.branch.clone()),
            "head" => Value::from(self.head.clone()),
            "stashes" => Value::from(self.stashes),
            "dirty" => Value::from(self.dirty),
            _ => Value::Null,
        }
    }
}

impl StatusRow for TaskRow {
    fn field(&self, name: &str) -> Value {
        match name {
            "name" => Value::from(self.name.clone()),
            "prefix" => Value::from(self.prefix.clone()),
            "alive" => Value::from(self.alive),
            "started" => Value::from(self.started.clone()),
            _ => Value::Null,
        }
    }
}

impl StatusRow for Value {
    fn field(&self, name: &str) -> Value {
        self.get(name).cloned().unwrap_or(Value::Null)
    }
}

fn rule_dot(name: &str) -> Dot {
    match name {
        "blue" => Dot::Blue,
        "gray" => Dot::Gray,
        "orange" => Dot::Orange,
        other => panic!("상태 점 규칙의 색이 표에 없다: {other}"),
    }
}

fn rule_action(name: &str) -> RowAction {
    match name {
        "change" => RowAction::Change,
        "disabled" => RowAction::Disabled,
        "refresh" => RowAction::Refresh,
        other => panic!("상태 점 규칙의 동작이 표에 없다: {other}"),
    }
}

/// 슬롯·task 행 하나의 판정 — 규칙표의 첫 일치가 이긴다. 규칙에 없는 행은 회색으로 바꾸지 않고 멈춘다.
pub fn row_dot(row: &dyn StatusRow) -> DotVerdict {
    for rule in rules() {
        if row.field(&rule.field) == rule.equals {
            return DotVerdict { dot: rule_dot(&rule.dot), label: rule.label.clone(), actions: rule_action(&rule.actions) };
        }
    }
    let fields = ["state", "alive", "role"].map(|name| format!("{name}={}", row.field(name)));
    panic!("상태 점 규칙에 없는 행: {}", fields.join(", "));
}

/// 프로젝트 목록의 점 — 열린 기록(작업 중) 행이 하나라도 있으면 주황, 아니면 회색.
pub fn project_dot(rows: &[&dyn StatusRow]) -> Dot {
    if rows.iter().any(|row| row_dot(*row).dot == Dot::Orange) {
        Dot::Orange
    } else {
        Dot::Gray
    }
}

/// `^v\d+\.\d+\.\d+$` 의 숫자 셋.
fn version_tuple(value: Option<&str>) -> Option<[u64; 3]> {
    let mut parts = value?.strip_prefix('v')?.split('.');
    let mut numbers = [0u64; 3];
    for number in numbers.iter_mut() {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(numbers)
}

/// "갱신 있음 ↑" — 최신 태그가 이 사본의 엔진 rev 보다 높을 때만. 비교는 숫자 셋이다.
pub fn update_available(engine_rev: Option<&str>, latest_tag: Option<&str>) -> bool {
    match (version_tuple(engine_rev), version_tuple(latest_tag)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// 슬롯 요약 한 줄 — "1 작업 중 · 2 아이들 · 1 readonly" 꼴. 처음 나온 순서를 지킨다.
pub fn slot_summary(rows: &[SlotRow]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for row in rows {
        let label = row_dot(row).label;
        match counts.iter_mut().find(|(seen, _)| *seen == label) {
            Some((_, count)) => *count += 1,
            None => counts.push((label, 1)),
        }
    }
    counts.iter().map(|(label, count)| format!("{count} {label}")).collect::<Vec<_>>().join(" · ")
}

/// 그 프로젝트의 upstream 에 해당하는 최신 태그(등록되지 않았거나 조회가 실패했으면 None).
pub fn latest_tag_of(tags: Option<&TagsResponse>, path: &str) -> Option<String> {
    let tags = tags?;
    let upstream = tags.projects.get(path)?.upstream.as_deref().filter(|name| !name.is_empty())?;
    tags.upstreams.get(upstream)?.tag.clone()
}

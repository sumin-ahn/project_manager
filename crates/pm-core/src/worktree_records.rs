//! 대여 기록 행과 task 행의 자료형 (Python `domain/worktree_records.py` 의 `Lease`·`Task` 와 키 표).
//!
//! 행을 읽을 때 정한 키 밖의 키는 `extra` 에 원래 순서로 남기고, 쓸 때 정한 키 뒤에 다시 쓴다. Python 판은 옛 칸
//! (대여 행 `branch`·`pid`, task 행 `open`·`pid`·`todos`)을 읽을 때 버리지만 Rust 판은 모르는 키로 남긴다(옛 판에서
//! 올라오는 다리가 지운다). 글이어야 하는 칸이 글이 아니면 형식 실패다(Python 판은 그 값을 그대로 다시 쓴다).

use crate::exit::EngineError;
use crate::identity_args::row_slot_numbers;
use crate::rename_rules::FORMERLY;
use crate::session_rules::{asker_name, read_tests, row_task, write_tests, PM_NAME};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list};
use pm_pycompat::pyjson::{py_truthy, JValue};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// `_LEASE_ROLE_READONLY` — 무소유 공유 슬롯의 role.
pub const LEASE_ROLE_READONLY: &str = "readonly";
/// role 이 없을 때의 값(쓰지 않는다).
pub const LEASE_ROLE_WORK: &str = "work";
/// state 가 없을 때의 값.
pub const LEASE_STATE_LEASED: &str = "leased";

/// `_LEASE_CANONICAL_KEYS` — 이 판이 칸으로 읽는 대여 행 키.
const LEASE_KEYS: [&str; 11] = ["slot", "repo", "session", "started", "state", "git", "role", "bound", "verify", "editing", "waiting"];
/// `_TASK_CANONICAL_KEYS` 가운데 칸으로 읽는 키(옛 칸 `open`·`pid`·`todos` 는 모르는 키다).
const TASK_KEYS: [&str; 4] = ["name", "prefix", "started", FORMERLY];

/// 전체 시험이 끝나기를 기다리는 리뷰 맡기기. 슬롯 하나에 이름마다 하나다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub cluster: String,
    /// 맡을 세션의 이름.
    pub name: String,
    pub text: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub new: bool,
    pub since: String,
}

impl Waiting {
    fn from_value(index: usize, value: &JValue) -> Result<Waiting, String> {
        let fields = RowFields { collection: "leases", index, row: value };
        let read = || -> Result<Waiting, String> {
            Ok(Waiting {
                cluster: fields.required_text("cluster")?,
                name: fields.required_text("name")?,
                text: fields.required_text("text")?,
                harness: fields.optional_text("harness")?,
                model: fields.optional_text("model")?,
                new: value.get("new").is_some_and(py_truthy),
                since: fields.required_text("since")?,
            })
        };
        read().map_err(|problem| format!("waiting 을 읽을 수 없다: {problem}"))
    }

    fn to_value(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let pairs = [
            ("cluster", text(&self.cluster)),
            ("name", text(&self.name)),
            ("text", text(&self.text)),
            ("harness", optional_text_value(&self.harness)),
            ("model", optional_text_value(&self.model)),
            ("new", JValue::Bool(self.new)),
            ("since", text(&self.since)),
        ];
        JValue::Obj(pairs.map(|(key, value)| (key.to_string(), value)).to_vec())
    }
}

/// 대여 기록 한 행(Python `Lease`).
#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub slot: String,
    pub repo: String,
    /// 없으면 "".
    pub session: String,
    /// 없으면 "".
    pub started: String,
    /// 없으면 "leased".
    pub state: String,
    /// 없거나 null 이면 None(쓰지 않는다). 안쪽 모르는 키는 그대로다.
    pub git: Option<JValue>,
    /// 없으면 "work"(그때는 쓰지 않는다).
    pub role: String,
    /// Python `bool(값)`. 참일 때만 `true` 로 쓴다.
    pub bound: bool,
    /// 없거나 null 이면 None(쓰지 않는다).
    pub verify: Option<String>,
    /// 고치는 중인 파일(슬롯 뿌리 기준 상대 경로, `/` 구분)과 그 세션의 등록 번호. 비면 쓰지 않는다.
    pub editing: Vec<(String, u64)>,
    /// 이 슬롯의 전체 시험이 끝나기를 기다리는 리뷰들. 맡긴 차례이고, 비면 쓰지 않는다.
    pub waiting: Vec<Waiting>,
    /// 정한 키 밖의 키(옛 칸 포함), 원래 순서.
    pub extra: Vec<(String, JValue)>,
}

/// 행 객체의 키·값 — 객체가 아니면 None.
fn pairs(row: &JValue) -> Option<&[(String, JValue)]> {
    match row {
        JValue::Obj(pairs) => Some(pairs),
        _ => None,
    }
}

/// 정한 키 밖의 키·값, 원래 순서.
fn extra_pairs(pairs: &[(String, JValue)], known: &[&str]) -> Vec<(String, JValue)> {
    pairs.iter().filter(|(key, _)| !known.contains(&key.as_str())).cloned().collect()
}

/// 한 행의 칸 읽기 — 형식 실패 글은 `{collection}[{index}]` 를 머리로 붙인다.
struct RowFields<'a> {
    collection: &'static str,
    index: usize,
    row: &'a JValue,
}

impl RowFields<'_> {
    fn not_text(&self, key: &str) -> String {
        format!("{}[{}].{key} 가 글이 아니다", self.collection, self.index)
    }

    /// 있으면 글이어야 하는 칸. 없으면 `default`.
    fn text_or(&self, key: &str, default: &str) -> Result<String, String> {
        match self.row.get(key) {
            None => Ok(default.to_string()),
            Some(JValue::Str(text)) => Ok(text.clone()),
            Some(_) => Err(self.not_text(key)),
        }
    }

    /// 없거나 null 이면 None, 그 밖은 글이어야 하는 칸.
    fn optional_text(&self, key: &str) -> Result<Option<String>, String> {
        match self.row.get(key) {
            None | Some(JValue::Null) => Ok(None),
            Some(JValue::Str(text)) => Ok(Some(text.clone())),
            Some(_) => Err(self.not_text(key)),
        }
    }

    /// 있어야 하는 글 칸.
    fn required_text(&self, key: &str) -> Result<String, String> {
        match self.row.get(key) {
            None => Err(format!("{}[{}] 에 {key} 가 없다", self.collection, self.index)),
            Some(JValue::Str(text)) => Ok(text.clone()),
            Some(_) => Err(self.not_text(key)),
        }
    }
}

impl Lease {
    /// `Lease.from_dict` 와 `_read_records_strict` 의 행 검사. 오류는 `LeaseReadError::Format` 의 detail 글이다.
    pub fn from_row(index: usize, row: &JValue) -> Result<Lease, String> {
        let Some(pairs) = pairs(row) else { return Err(format!("leases[{index}] 가 객체가 아니다")) };
        let fields = RowFields { collection: "leases", index, row };
        Ok(Lease {
            slot: fields.required_text("slot")?,
            repo: fields.required_text("repo")?,
            session: fields.text_or("session", "")?,
            started: fields.text_or("started", "")?,
            state: fields.text_or("state", LEASE_STATE_LEASED)?,
            git: row.get("git").filter(|value| **value != JValue::Null).cloned(),
            role: fields.text_or("role", LEASE_ROLE_WORK)?,
            bound: row.get("bound").is_some_and(py_truthy),
            verify: fields.optional_text("verify")?,
            editing: match row.get("editing") {
                None => Vec::new(),
                Some(JValue::Obj(marks)) => marks
                    .iter()
                    .map(|(path, id)| unsigned(id).map(|id| (path.clone(), id)))
                    .collect::<Option<_>>()
                    .ok_or_else(|| format!("leases[{index}].editing 의 값이 등록 번호가 아니다"))?,
                Some(_) => return Err(format!("leases[{index}].editing 이 객체가 아니다")),
            },
            waiting: match row.get("waiting") {
                None => Vec::new(),
                Some(JValue::Arr(items)) => items.iter().map(|item| Waiting::from_value(index, item)).collect::<Result<_, _>>()?,
                Some(_) => return Err(format!("leases[{index}].waiting 이 배열이 아니다")),
            },
            extra: extra_pairs(pairs, &LEASE_KEYS),
        })
    }

    /// `Lease.to_dict`. slot, repo, session, started, state, (git), (role), (bound), (verify), (editing), (waiting), extra 순.
    pub fn to_row(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let mut pairs = vec![
            ("slot".to_string(), text(&self.slot)),
            ("repo".to_string(), text(&self.repo)),
            ("session".to_string(), text(&self.session)),
            ("started".to_string(), text(&self.started)),
            ("state".to_string(), text(&self.state)),
        ];
        if let Some(git) = &self.git {
            pairs.push(("git".to_string(), git.clone()));
        }
        if self.role != LEASE_ROLE_WORK {
            pairs.push(("role".to_string(), text(&self.role)));
        }
        if self.bound {
            pairs.push(("bound".to_string(), JValue::Bool(true)));
        }
        if let Some(verify) = &self.verify {
            pairs.push(("verify".to_string(), text(verify)));
        }
        if !self.editing.is_empty() {
            let marks = self.editing.iter().map(|(path, id)| (path.clone(), JValue::Int((*id).into()))).collect();
            pairs.push(("editing".to_string(), JValue::Obj(marks)));
        }
        if !self.waiting.is_empty() {
            pairs.push(("waiting".to_string(), JValue::Arr(self.waiting.iter().map(Waiting::to_value).collect())));
        }
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }
}

/// 대여 기록 `tasks` 한 행(Python `Task`).
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub name: String,
    /// null 이면 None. 언제나 쓴다(`"prefix": null`).
    pub prefix: Option<String>,
    /// 없으면 "".
    pub started: String,
    /// 지난 이름. 새것이 뒤다. 비면 쓰지 않는다.
    pub formerly: Vec<String>,
    pub extra: Vec<(String, JValue)>,
}

impl Task {
    /// `Task.from_dict` 와 `_read_tasks_strict` 의 행 검사. 오류는 `LeaseReadError::Format` 의 detail 글이다.
    pub fn from_row(index: usize, row: &JValue) -> Result<Task, String> {
        let pairs = pairs(row)
            .filter(|_| row.get("name").is_some_and(py_truthy))
            .ok_or_else(|| format!("tasks[{index}] 가 이름 있는 객체가 아니다"))?;
        let fields = RowFields { collection: "tasks", index, row };
        Ok(Task {
            name: fields.required_text("name")?,
            prefix: fields.optional_text("prefix")?,
            started: fields.text_or("started", "")?,
            formerly: if row.get(FORMERLY).is_some() { fields.texts(FORMERLY)? } else { Vec::new() },
            extra: extra_pairs(pairs, &TASK_KEYS),
        })
    }

    /// `Task.to_dict` — name, prefix, started, (formerly), extra 순.
    pub fn to_row(&self) -> JValue {
        let mut pairs = vec![
            ("name".to_string(), JValue::Str(self.name.clone())),
            ("prefix".to_string(), self.prefix.clone().map_or(JValue::Null, JValue::Str)),
            ("started".to_string(), JValue::Str(self.started.clone())),
        ];
        if !self.formerly.is_empty() {
            pairs.push((FORMERLY.to_string(), text_array(&self.formerly)));
        }
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }
}

// ── 세션 행 (4.2절) ───────────────────────────────────────────────────────

const SESSION_KEYS: [&str; 17] = [
    "id", "name", "formerly", "task", "harness", "session", "opened_by", "model", "reasoning", "permission", "work", "forked_from", "mail_to",
    "read_to", "woke_to", "joined", "previous",
];
const WORK_KEYS: [&str; 13] = [
    "message", "ticket", "cluster", "doc", "role", "module", "covers", "slot", "round", "approved", "commits", "since", "notice",
];

/// 세션을 띄운 쪽. `end` 가 사용자의 터미널을 끄지 않게 한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenedBy {
    Pm,
    User,
}

impl OpenedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            OpenedBy::Pm => "pm",
            OpenedBy::User => "user",
        }
    }
}

/// 라운드를 내기 전에 한 커밋 — 번호, `git patch-id` 값, 돌린 시험.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkCommit {
    pub sha: String,
    pub patch: String,
    pub tests: Vec<(String, i64)>,
    /// 고친 모듈 가운데 시험이 없는 것의 이름. 비면 적지 않는다.
    pub no_tests: Vec<String>,
}

/// 열린 일 한 줄. 맡길 때 적고 제출하면 지운다.
#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    /// 맡긴 편지의 번호. 그 일을 가리키는 번호로도 쓴다.
    pub message: u64,
    pub ticket: Option<String>,
    pub cluster: Option<String>,
    pub doc: Option<String>,
    /// 라운드 파일 이름의 역할.
    pub role: String,
    pub module: Option<String>,
    pub covers: Vec<String>,
    /// 대여 행의 `slot` 글.
    pub slot: Option<String>,
    /// `rounds/` 아래의 상대 경로(`/` 구분).
    pub round: Option<String>,
    pub approved: Option<String>,
    pub commits: Vec<WorkCommit>,
    pub since: String,
    /// 되묻기나 PM 알림을 보낸 까닭.
    pub notice: Option<String>,
    pub extra: Vec<(String, JValue)>,
}

/// 이 이름을 바로 앞에 가졌던 대화. 물을 때만 이어 연다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Previous {
    pub harness: String,
    pub session: String,
    /// 띄울 때의 값. Codex 와 agy 는 턴마다 다시 준다. 사용자가 연 대화면 None 이고 하네스가 정한다.
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// 이 대화가 적은 인계의 차수. 인계하지 않았거나 역할 세션이면 None 이다.
    pub handoff: Option<u64>,
}

impl Previous {
    fn from_value(value: &JValue) -> Option<Previous> {
        let text = |key: &str| value.get(key).and_then(JValue::as_str).filter(|text| !text.is_empty()).map(str::to_string);
        let optional = |key: &str| match value.get(key) {
            Some(JValue::Null) => Some(None),
            _ => text(key).map(Some),
        };
        Some(Previous {
            harness: text("harness")?,
            session: text("session")?,
            model: optional("model")?,
            reasoning: optional("reasoning")?,
            handoff: match value.get("handoff")? {
                JValue::Null => None,
                number => Some(unsigned(number)?),
            },
        })
    }

    fn to_value(&self) -> JValue {
        JValue::Obj(vec![
            ("harness".to_string(), JValue::Str(self.harness.clone())),
            ("session".to_string(), JValue::Str(self.session.clone())),
            ("model".to_string(), optional_text_value(&self.model)),
            ("reasoning".to_string(), optional_text_value(&self.reasoning)),
            ("handoff".to_string(), self.handoff.map_or(JValue::Null, |number| JValue::Int(number.into()))),
        ])
    }
}

/// 대여 기록 `sessions` 한 행. 편지함, 파일 목록, 잠금 파일은 `id` 로 세션을 가리킨다.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    pub id: u64,
    pub name: String,
    pub formerly: Vec<String>,
    pub task: String,
    pub harness: String,
    /// 하네스의 세션 번호. 빈 글은 등록 전이거나 닫은 것이다.
    pub session: String,
    pub opened_by: OpenedBy,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub permission: Option<String>,
    pub work: Vec<Work>,
    pub forked_from: Option<u64>,
    /// 이 세션에 온 마지막 편지, 읽은 편지, 깨우는 데 쓴 편지의 번호.
    pub mail_to: u64,
    pub read_to: u64,
    pub woke_to: u64,
    pub joined: String,
    pub previous: Option<Previous>,
    pub extra: Vec<(String, JValue)>,
}

/// `SessionRow::extra` 의 칸.
pub(crate) const TITLE_KEY: &str = "title";

/// 0 이상의 정수.
pub(crate) fn unsigned(value: &JValue) -> Option<u64> {
    value.as_int().and_then(|number| u64::try_from(number).ok())
}

fn optional_text_value(text: &Option<String>) -> JValue {
    text.clone().map_or(JValue::Null, JValue::Str)
}

pub(crate) fn text_array(items: &[String]) -> JValue {
    JValue::Arr(items.iter().cloned().map(JValue::Str).collect())
}

impl RowFields<'_> {
    /// 있어야 하는 0 이상의 정수 칸.
    fn number(&self, key: &str) -> Result<u64, String> {
        self.row.get(key).and_then(unsigned).ok_or_else(|| format!("{}[{}].{key} 가 0 이상의 정수가 아니다", self.collection, self.index))
    }

    /// 있어야 하는 글 배열 칸.
    fn texts(&self, key: &str) -> Result<Vec<String>, String> {
        let bad = || format!("{}[{}].{key} 가 글의 배열이 아니다", self.collection, self.index);
        let Some(JValue::Arr(items)) = self.row.get(key) else { return Err(bad()) };
        items.iter().map(|item| item.as_str().map(str::to_string).ok_or_else(bad)).collect()
    }
}

impl WorkCommit {
    fn from_value(value: &JValue) -> Option<WorkCommit> {
        let text = |key: &str| value.get(key).and_then(JValue::as_str).map(str::to_string);
        let no_tests = match value.get("no_tests") {
            None => Vec::new(),
            Some(JValue::Arr(names)) => names.iter().map(|name| name.as_str().map(str::to_string)).collect::<Option<_>>()?,
            Some(_) => return None,
        };
        Some(WorkCommit { sha: text("sha")?, patch: text("patch")?, tests: read_tests(value.get("tests"))?, no_tests })
    }

    fn to_value(&self) -> JValue {
        let mut pairs = vec![
            ("sha".to_string(), JValue::Str(self.sha.clone())),
            ("patch".to_string(), JValue::Str(self.patch.clone())),
            ("tests".to_string(), write_tests(&self.tests)),
        ];
        if !self.no_tests.is_empty() {
            pairs.push(("no_tests".to_string(), text_array(&self.no_tests)));
        }
        JValue::Obj(pairs)
    }
}

impl Work {
    pub fn extra(&self, key: &str) -> Option<&JValue> {
        self.extra.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    fn from_value(index: usize, row: &JValue) -> Result<Work, String> {
        let Some(pairs) = pairs(row) else { return Err(format!("work[{index}] 가 객체가 아니다")) };
        let fields = RowFields { collection: "work", index, row };
        let commits = match row.get("commits") {
            Some(JValue::Arr(items)) => items.iter().map(WorkCommit::from_value).collect::<Option<Vec<_>>>(),
            _ => None,
        };
        Ok(Work {
            message: fields.number("message")?,
            ticket: fields.optional_text("ticket")?,
            cluster: fields.optional_text("cluster")?,
            doc: fields.optional_text("doc")?,
            role: fields.required_text("role")?,
            module: fields.optional_text("module")?,
            covers: fields.texts("covers")?,
            slot: fields.optional_text("slot")?,
            round: fields.optional_text("round")?,
            approved: fields.optional_text("approved")?,
            commits: commits.ok_or_else(|| format!("work[{index}].commits 를 읽을 수 없다"))?,
            since: fields.required_text("since")?,
            notice: fields.optional_text("notice")?,
            extra: extra_pairs(pairs, &WORK_KEYS),
        })
    }

    fn to_value(&self) -> JValue {
        let mut pairs = vec![
            ("message".to_string(), JValue::Int(self.message.into())),
            ("ticket".to_string(), optional_text_value(&self.ticket)),
            ("cluster".to_string(), optional_text_value(&self.cluster)),
            ("doc".to_string(), optional_text_value(&self.doc)),
            ("role".to_string(), JValue::Str(self.role.clone())),
            ("module".to_string(), optional_text_value(&self.module)),
            ("covers".to_string(), text_array(&self.covers)),
            ("slot".to_string(), optional_text_value(&self.slot)),
            ("round".to_string(), optional_text_value(&self.round)),
            ("approved".to_string(), optional_text_value(&self.approved)),
            ("commits".to_string(), JValue::Arr(self.commits.iter().map(WorkCommit::to_value).collect())),
            ("since".to_string(), JValue::Str(self.since.clone())),
            ("notice".to_string(), optional_text_value(&self.notice)),
        ];
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }

    /// 사람에게 보이는 대상 — 묶음으로 맡긴 일이면 묶음, 아니면 티켓이나 문서.
    pub fn target(&self) -> &str {
        self.cluster.as_deref().or(self.ticket.as_deref()).or(self.doc.as_deref()).unwrap_or("")
    }
}

impl SessionRow {
    /// 번호 없는 새 행. `id` 는 `Records::add_session` 이 정한다. 프로젝트의 세션이면 `task` 칸은 빈 글이다.
    pub fn new(task: &str, name: &str, harness: &str, opened_by: OpenedBy, joined: String) -> SessionRow {
        SessionRow {
            id: 0,
            name: name.to_string(),
            formerly: Vec::new(),
            task: row_task(name, task).to_string(),
            harness: harness.to_string(),
            session: String::new(),
            opened_by,
            model: None,
            reasoning: None,
            permission: None,
            work: Vec::new(),
            forked_from: None,
            mail_to: 0,
            read_to: 0,
            woke_to: 0,
            joined,
            previous: None,
            extra: Vec::new(),
        }
    }

    /// 하네스를 띄울 때 준 제목. 이름을 바꾸어도 하네스의 목록에는 이 제목이다. `pm` 이 띄우지 않았으면 None 이다.
    pub fn title(&self) -> Option<&str> {
        self.extra.iter().find(|(key, _)| key == TITLE_KEY).and_then(|(_, value)| value.as_str())
    }

    pub fn set_title(&mut self, title: &str) {
        self.extra.retain(|(key, _)| key != TITLE_KEY);
        self.extra.push((TITLE_KEY.to_string(), JValue::Str(title.to_string())));
    }

    pub fn is_pm(&self) -> bool {
        self.name == PM_NAME
    }

    /// 대화가 이 이름을 놓는다. 번호가 있었으면 앞 대화로 남기고 번호를 비운다. `handoff` 는 그 대화가 방금 적은 인계의 차수다.
    /// 새 대화의 하네스와 모델을 적기 전에 부른다.
    pub fn leave(&mut self, handoff: Option<u64>) {
        if !self.session.is_empty() {
            let session = std::mem::take(&mut self.session);
            // 어느 하네스의 것인지 모르는 번호는 이어 열 수 없다.
            self.previous = (!self.harness.is_empty()).then(|| Previous { harness: self.harness.clone(), session, model: self.model.clone(), reasoning: self.reasoning.clone(), handoff });
        } else if let Some(previous) = self.previous.as_mut().filter(|_| handoff.is_some()) {
            previous.handoff = handoff;
        }
    }

    /// 물음에 답하려고 잠깐 이어 연 앞 대화의 행인가. 일을 맡는 세션으로 세지 않는다.
    pub fn is_previous(&self) -> bool {
        asker_name(&self.name).is_some()
    }

    /// 어느 task 에도 속하지 않는 프로젝트의 세션인가.
    pub fn project_wide(&self) -> bool {
        self.task.is_empty()
    }

    /// 지금 할 일과 그 뒤에 기다리는 일. 프로젝트의 세션은 첫 일과 한 편지로 맡은 것이 지금 할 일이다. 다른 세션은 모두 지금 할 일이다.
    pub fn now_and_waiting(&self) -> (&[Work], &[Work]) {
        let first = self.work.first().filter(|_| self.project_wide()).map(|work| work.message);
        let now = self.work.iter().take_while(|work| first.is_none_or(|first| work.message == first)).count();
        self.work.split_at(now)
    }

    pub fn from_row(index: usize, row: &JValue) -> Result<SessionRow, String> {
        let Some(pairs) = pairs(row) else { return Err(format!("sessions[{index}] 가 객체가 아니다")) };
        let fields = RowFields { collection: "sessions", index, row };
        let within = |detail: String| format!("sessions[{index}].{detail}");
        let work = match row.get("work") {
            Some(JValue::Arr(items)) => items.iter().enumerate().map(|(at, item)| Work::from_value(at, item).map_err(within)).collect::<Result<_, _>>()?,
            _ => return Err(within("work 가 배열이 아니다".into())),
        };
        Ok(SessionRow {
            id: fields.number("id")?,
            name: fields.required_text("name")?,
            formerly: fields.texts("formerly")?,
            task: fields.required_text("task")?,
            harness: fields.required_text("harness")?,
            session: fields.required_text("session")?,
            opened_by: match fields.required_text("opened_by")?.as_str() {
                "pm" => OpenedBy::Pm,
                "user" => OpenedBy::User,
                _ => return Err(within("opened_by 가 pm 이나 user 가 아니다".into())),
            },
            model: fields.optional_text("model")?,
            reasoning: fields.optional_text("reasoning")?,
            permission: fields.optional_text("permission")?,
            work,
            forked_from: match row.get("forked_from") {
                None | Some(JValue::Null) => None,
                Some(_) => Some(fields.number("forked_from")?),
            },
            mail_to: fields.number("mail_to")?,
            read_to: fields.number("read_to")?,
            woke_to: fields.number("woke_to")?,
            joined: fields.required_text("joined")?,
            previous: row.get("previous").map(|value| Previous::from_value(value).ok_or_else(|| within("previous 를 읽을 수 없다".into()))).transpose()?,
            extra: extra_pairs(pairs, &SESSION_KEYS),
        })
    }

    pub fn to_row(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let mut pairs = vec![
            ("id".to_string(), JValue::Int(self.id.into())),
            ("name".to_string(), text(&self.name)),
            ("formerly".to_string(), text_array(&self.formerly)),
            ("task".to_string(), text(&self.task)),
            ("harness".to_string(), text(&self.harness)),
            ("session".to_string(), text(&self.session)),
            ("opened_by".to_string(), text(self.opened_by.as_str())),
            ("model".to_string(), optional_text_value(&self.model)),
            ("reasoning".to_string(), optional_text_value(&self.reasoning)),
            ("permission".to_string(), optional_text_value(&self.permission)),
            ("work".to_string(), JValue::Arr(self.work.iter().map(Work::to_value).collect())),
            ("forked_from".to_string(), self.forked_from.map_or(JValue::Null, |id| JValue::Int(id.into()))),
            ("mail_to".to_string(), JValue::Int(self.mail_to.into())),
            ("read_to".to_string(), JValue::Int(self.read_to.into())),
            ("woke_to".to_string(), JValue::Int(self.woke_to.into())),
            ("joined".to_string(), text(&self.joined)),
        ];
        pairs.extend(self.previous.as_ref().map(|previous| ("previous".to_string(), previous.to_value())));
        pairs.extend(self.extra.iter().cloned());
        JValue::Obj(pairs)
    }
}

/// `lease_is_open(lease)` — 열림 기록(`state == "leased"` 와 점유 session)이 있고 종료 기록이 아직 없다. 프로세스 조회는 하지 않는다.
pub fn lease_is_open(lease: &Lease) -> bool {
    lease.state == LEASE_STATE_LEASED && !lease.session.is_empty()
}

/// `_SLOT_SHA_SHORT` — 현황 표기의 커밋 sha 앞 글자 수.
pub const SLOT_SHA_SHORT: usize = 8;

/// `_short_sha(sha)` — 현황 표기용 앞 8글자. 없거나 빈 값은 `?`.
pub fn short_sha(sha: Option<&str>) -> String {
    match sha {
        None | Some("") => "?".to_string(),
        Some(sha) => sha.chars().take(SLOT_SHA_SHORT).collect(),
    }
}

// ── 슬롯 git 조작의 키·사유·종료 코드와 자료형 (R3-03) ──────────────────────

/// `BRANCH_PARENT_KEY` — `branch.<브랜치>.pm-parent` = 부모 브랜치 이름.
pub const BRANCH_PARENT_KEY: &str = "pm-parent";
/// `BRANCH_FORK_KEY` — `branch.<브랜치>.pm-fork` = 갈라진 커밋 sha.
pub const BRANCH_FORK_KEY: &str = "pm-fork";
/// `_GIT_CONFIG_MISSING_RC` — `git config --get`·`--get-regexp` 의 "값 없음" 종료 코드.
pub const GIT_CONFIG_MISSING_RC: i32 = 1;
/// `_BRANCH_CONFIG_PREFIX`.
pub const BRANCH_CONFIG_PREFIX: &str = "branch.";
/// `_PARENT_RECORDS_PATTERN` — 부모 기록 두 키를 한 번에 읽는 식.
pub const PARENT_RECORDS_PATTERN: &str = r"^branch\..*\.pm-(parent|fork)$";
/// `_STASH_SUBJECT_PREFIXES` — `stash list --format=%gs` 제목 꼴(`{branch}` 자리에 브랜치 이름).
pub const STASH_SUBJECT_PREFIXES: [&str; 2] = ["WIP on {branch}:", "On {branch}:"];
/// `BRANCH_DELETED`.
pub const BRANCH_DELETED: &str = "deleted";
/// `BRANCH_PRESERVED`.
pub const BRANCH_PRESERVED: &str = "preserved";
/// `BRANCH_REASON_PROTECTED` — repo 보호 브랜치.
pub const BRANCH_REASON_PROTECTED: &str = "protected";
/// `BRANCH_REASON_DEFAULT` — 공용 저장소 기본 브랜치.
pub const BRANCH_REASON_DEFAULT: &str = "default-branch";
/// `BRANCH_REASON_CHILDREN` — 자식 브랜치가 있다.
pub const BRANCH_REASON_CHILDREN: &str = "children";
/// `BRANCH_REASON_NO_PARENT` — 부모 기록 없음.
pub const BRANCH_REASON_NO_PARENT: &str = "no-parent";
/// `BRANCH_REASON_PARENT_GONE` — 부모 브랜치가 지워져 합쳐짐을 잴 수 없다.
pub const BRANCH_REASON_PARENT_GONE: &str = "parent-gone";
/// `BRANCH_REASON_UNMERGED` — 합쳐지지 않은 커밋이 있고 승인값이 없다.
pub const BRANCH_REASON_UNMERGED: &str = "unmerged";
/// `BRANCH_REASON_TIP_MOVED` — 판정 뒤 끝 커밋이 바뀌었다.
pub const BRANCH_REASON_TIP_MOVED: &str = "tip-moved";
/// `BRANCH_REASON_DELETE_REFUSED` — `git branch -D` 종료 코드가 0 이 아니다.
pub const BRANCH_REASON_DELETE_REFUSED: &str = "delete-refused";
/// `BRANCH_REASON_MERGED` — 삭제 근거, 부모에 다 합쳐짐.
pub const BRANCH_REASON_MERGED: &str = "merged";
/// `BRANCH_REASON_ACKED` — 삭제 근거, 합쳐지지 않았으나 사용자 승인값.
pub const BRANCH_REASON_ACKED: &str = "acked";
/// `ORIGIN_NO_BRANCH` — `refs/remotes/origin/<브랜치>` 없음.
pub const ORIGIN_NO_BRANCH: &str = "no-branch";
/// `ORIGIN_CONTAINS_TIP` — origin 브랜치가 끝 커밋을 담고 있다.
pub const ORIGIN_CONTAINS_TIP: &str = "contains-tip";
/// `ORIGIN_MISSING_TIP` — origin 브랜치는 있으나 끝 커밋이 없다.
pub const ORIGIN_MISSING_TIP: &str = "missing-tip";
/// `_IS_ANCESTOR_FALSE_RC` — `merge-base --is-ancestor` 의 "조상 아님" 종료 코드.
pub const IS_ANCESTOR_FALSE_RC: i32 = 1;
/// `_REV_PARSE_MISSING_RC` — `rev-parse --verify --quiet` 의 "그런 ref 없음" 종료 코드.
pub const REV_PARSE_MISSING_RC: i32 = 1;
/// `_ORIGIN_BRANCH_PREFIX`.
pub const ORIGIN_BRANCH_PREFIX: &str = "refs/remotes/origin/";
/// `BRANCH_SLOT_KEY` — 보존 직전 쓰던 슬롯.
pub const BRANCH_SLOT_KEY: &str = "pm-slot";
/// `BRANCH_PRESERVED_AT_KEY` — 보존 시각(UTC ISO).
pub const BRANCH_PRESERVED_AT_KEY: &str = "pm-preserved-at";
/// `BRANCH_PRESERVED_REASON_KEY` — 보존 사유(`BRANCH_REASON_*`).
pub const BRANCH_PRESERVED_REASON_KEY: &str = "pm-preserved-reason";
/// `_PRESERVED_RECORD_KEYS`.
pub const PRESERVED_RECORD_KEYS: [&str; 3] = [BRANCH_SLOT_KEY, BRANCH_PRESERVED_AT_KEY, BRANCH_PRESERVED_REASON_KEY];
/// `_PRESERVED_RECORD_PATTERN`.
pub const PRESERVED_RECORD_PATTERN: &str = r"^branch\..*\.pm-(slot|preserved-at|preserved-reason)$";
/// `_GIT_CONFIG_UNSET_MISSING_RC` — `git config --unset` 의 "그런 키 없음" 종료 코드.
pub const GIT_CONFIG_UNSET_MISSING_RC: i32 = 5;

/// `SlotFoldersRefused(target, reason)` — 슬롯 폴더 제한을 걸거나 읽지 못했다(Python `RuntimeError` 하위, 파사드 `[중단]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotFoldersRefused {
    /// 슬롯 또는 repo 표기.
    pub target: String,
    pub reason: String,
}

impl SlotFoldersRefused {
    /// Python 예외 이름.
    pub const TYPE_NAME: &'static str = "SlotFoldersRefused";

    pub fn new(target: impl Into<String>, reason: impl Into<String>) -> SlotFoldersRefused {
        SlotFoldersRefused { target: target.into(), reason: reason.into() }
    }
}

impl std::fmt::Display for SlotFoldersRefused {
    /// `{target} 폴더 제한 거부. {reason}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} 폴더 제한 거부. {}", self.target, self.reason)
    }
}

/// `SubmoduleStatus` — 슬롯 한 submodule 의 역할(`dev-ahead`·`drift`·`pinned`·`uninitialized`)과 경고·dirty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmoduleStatus {
    pub path: String,
    pub kind: String,
    pub warning: bool,
    pub dirty: bool,
}

/// `GitWorktree` — `git worktree list --porcelain` 한 항목. `slot` 은 `work/` 바로 아래 한 마디일 때의 슬롯 식별자다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: String,
    pub slot: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
}

/// `TaskActiveElsewhere` — 같은 task 에 다른 하네스 세션의 열린 기록이 있다(동시 세션 거부). 판정은 부르는 쪽(R5-04 `bind_task`)이 한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskActiveElsewhere {
    pub name: String,
    /// 그 기록의 시작 시각(없으면 "").
    pub started: String,
}

impl TaskActiveElsewhere {
    pub const TYPE_NAME: &'static str = "TaskActiveElsewhere";
}

impl std::fmt::Display for TaskActiveElsewhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "task {} 에 열린 세션 기록이 있습니다", pm_pycompat::pyfmt::py_repr_str(&self.name))?;
        if !self.started.is_empty() {
            write!(f, " (task 시작: {})", self.started)?;
        }
        Ok(())
    }
}

/// `SlotStatus` — 슬롯 한 줄 상태(branch, `@{upstream}` 해소, submodule 역할). 빈 `submodules` 는 submodule 없는 슬롯이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotStatus {
    pub slot: String,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub upstream_ok: bool,
    pub submodules: Vec<SubmoduleStatus>,
}

/// 기록 head 와 live head 의 관계(`HEAD_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadRelation {
    /// 같은 branch, 같은 head.
    Match,
    /// 같은 branch, live 가 기록 head 의 후손(crash 뒤 재개).
    Descendant,
    /// branch 가 바뀜, 또는 후손이 아님.
    Diverged,
    /// 기록·live head 가운데 하나가 없음.
    Unknown,
}

impl HeadRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            HeadRelation::Match => "match",
            HeadRelation::Descendant => "descendant",
            HeadRelation::Diverged => "diverged",
            HeadRelation::Unknown => "unknown",
        }
    }
}

/// `GitCompareResult` — 기록된 `lease.git`(기대)과 live 슬롯 상태의 대조. branch 는 JSON 값 그대로(없는 칸은 null)다.
#[derive(Clone, Debug, PartialEq)]
pub struct GitCompareResult {
    pub slot: String,
    /// 대여 행이 없거나 `git` 칸이 객체가 아니다(대조를 하지 않는다).
    pub unrecorded: bool,
    pub recorded_branch: JValue,
    pub live_branch: JValue,
    pub branch_match: bool,
    pub head_relation: HeadRelation,
}

impl GitCompareResult {
    /// branch 가 바뀌었거나 head 가 diverged. 기록이 없으면 거짓이다.
    pub fn fail_loud(&self) -> bool {
        !self.unrecorded && (!self.branch_match || self.head_relation == HeadRelation::Diverged)
    }
}

/// `_head_relation` — head 가운데 하나라도 없거나 빈 글이면 unknown, branch 가 다르면 diverged, head 가 같으면 match, 그 밖은
/// `is_ancestor(기록, live)` 참이면 descendant, 거짓이면 diverged. `is_ancestor` 의 오류는 그대로 올린다.
pub fn head_relation<E>(
    recorded_branch: &JValue,
    recorded_head: Option<&str>,
    live_branch: &JValue,
    live_head: Option<&str>,
    is_ancestor: impl FnOnce(&str, &str) -> Result<bool, E>,
) -> Result<HeadRelation, E> {
    let (Some(recorded), Some(live)) = (recorded_head.filter(|h| !h.is_empty()), live_head.filter(|h| !h.is_empty())) else {
        return Ok(HeadRelation::Unknown);
    };
    if recorded_branch != live_branch {
        return Ok(HeadRelation::Diverged);
    }
    if recorded == live {
        return Ok(HeadRelation::Match);
    }
    Ok(if is_ancestor(recorded, live)? { HeadRelation::Descendant } else { HeadRelation::Diverged })
}

// ── 슬롯·task 작업의 상수·순수 함수·거절 형·결과 형 (R3-04) ───────────────

/// `REBASE_REBASED` — 재배치 성공(기록 갱신 끝).
pub const REBASE_REBASED: &str = "rebased";
/// `REBASE_SKIPPED` — 앞 확인·거절로 건너뜀(사유는 `reason`).
pub const REBASE_SKIPPED: &str = "skipped";
/// `REBASE_CONFLICT` — `rebase` 종료 코드가 0 이 아님(그 상태 그대로, 기록 그대로).
pub const REBASE_CONFLICT: &str = "conflict";
/// `_REMOTE_TRACKING_PREFIX` — fetch 실패 때 대신 쓰는 기준이 원격 추적 ref 인가를 가르는 접두.
pub const REMOTE_TRACKING_PREFIX: &str = "origin/";
/// `_TASK_BRANCH_FIX` — 새 브랜치를 만드는 명령 안내.
pub const TASK_BRANCH_FIX: &str = "`pm config task branch <task> <슬롯> <브랜치> --from <부모>`";
/// `_UNRECORDED_PRESERVED_REASONS` — 보존이어도 보존 기록을 남기지 않는 판정 사유.
pub const UNRECORDED_PRESERVED_REASONS: [&str; 2] = [BRANCH_REASON_PROTECTED, BRANCH_REASON_DEFAULT];

/// 대여 행의 slot·session 글 값.
fn row_values(lease: &Lease) -> (JValue, JValue) {
    (JValue::Str(lease.slot.clone()), JValue::Str(lease.session.clone()))
}

/// `_existing_slot_numbers(repo, leases)` — 행 전부의 slot 경로·session 에서 읽은 이 repo 의 슬롯 번호.
pub fn existing_slot_numbers(repo: &str, leases: &[Lease]) -> Result<BTreeSet<u64>, EngineError> {
    let mut numbers = BTreeSet::new();
    for lease in leases {
        let (slot, session) = row_values(lease);
        numbers.extend(row_slot_numbers(repo, Some(&slot), Some(&session))?);
    }
    Ok(numbers)
}

/// `_slot_for(repo, n)` — `work/<repo>_<N>`.
pub fn slot_for(repo: &str, number: u64) -> String {
    format!("work/{repo}_{number}")
}

/// `_slot_number(repo, lease)` — 행이 이 repo 에서 쓰는 가장 작은 번호. 번호가 없으면 None(Python `inf`, 정렬에서 맨 뒤).
pub fn slot_number_key(repo: &str, lease: &Lease) -> Result<Option<u64>, EngineError> {
    let (slot, session) = row_values(lease);
    Ok(row_slot_numbers(repo, Some(&slot), Some(&session))?.into_iter().next())
}

/// `_frozen_fallback_label(ref)` — fetch 실패 때 대신 쓰는 기준의 표기(로컬 브랜치와 멈춘 원격 추적 ref 를 가른다).
pub fn frozen_fallback_label(git_ref: &str) -> String {
    if git_ref.starts_with(REMOTE_TRACKING_PREFIX) {
        format!("stale remote-tracking `{git_ref}`(직전 fetch 시점 동결)")
    } else {
        format!("로컬 `{git_ref}`(동결 head)")
    }
}

/// Python `str(Path)`.
fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 거절 형마다 Python 예외 이름 상수(`TYPE_NAME`)를 붙인다.
macro_rules! refusal_type_name {
    ($($name:ident),* $(,)?) => {
        $(impl $name {
            /// Python 예외 이름.
            pub const TYPE_NAME: &'static str = stringify!($name);
        })*
    };
}

refusal_type_name!(
    NeedsCreate, ReleaseRefused, NotTaskOwner, RemoveRefused, BareRepoMissing, CheckoutFailed, RefreshRefused, SwitchRefused,
    TaskBranchRefused, SubmoduleNotInSlot, TaskArchived, TaskEndRefused, TaskReopenRefused,
);

impl SlotResolutionError {
    /// Python 예외 이름.
    pub const TYPE_NAME: &'static str = "SlotResolutionError";
}

/// `NeedsCreate` — 빈 슬롯이 없어 새 슬롯을 만들어야 한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsCreate {
    pub repo: String,
}

impl fmt::Display for NeedsCreate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "worktree pool exhausted for repo {} — needs `git worktree add`", py_repr_str(&self.repo))
    }
}

/// `ReleaseRefused` — 커밋 안 한 변경이 있는 슬롯은 반납하지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseRefused {
    pub slot: String,
}

impl fmt::Display for ReleaseRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refusing to release slot {} — uncommitted changes", py_repr_str(&self.slot))
    }
}

/// `NotTaskOwner` — 그 task 명의가 아닌 슬롯의 반납.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotTaskOwner {
    pub slot: String,
    pub task: String,
    /// 빈 글이면 미점유.
    pub holder: String,
}

impl fmt::Display for NotTaskOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let held = if self.holder.is_empty() { "미점유(idle)".to_string() } else { format!("session {}", py_repr_str(&self.holder)) };
        write!(f, "슬롯 {} 은 task {} 소유가 아님 — {held} 이(가) 보유 중", py_repr_str(&self.slot), py_repr_str(&self.task))
    }
}

/// `RemoveRefused` — 사유는 `active-lease`·`dirty`·`unregistered-tree`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveRefused {
    pub slot: String,
    pub reason: String,
    /// active-lease 때 슬롯 state.
    pub state: Option<String>,
    /// unregistered-tree 때 사용자가 확인할 경로.
    pub path: Option<PathBuf>,
}

impl fmt::Display for RemoveRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refusing to remove slot {} — {}", py_repr_str(&self.slot), self.reason)?;
        if let Some(state) = self.state.as_deref().filter(|state| !state.is_empty()) {
            write!(f, " (state={state})")?;
        }
        if let Some(path) = &self.path {
            write!(f, " (path={})", path_text(path))?;
        }
        Ok(())
    }
}

/// `BareRepoMissing` — 공용 bare 저장소가 없거나(`broken` 거짓) 있으나 쓸 수 없다(`broken` 참).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BareRepoMissing {
    pub repo: String,
    pub bare_path: PathBuf,
    pub broken: bool,
}

impl fmt::Display for BareRepoMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let repo = &self.repo;
        let (quoted_repo, quoted_path) = (py_repr_str(repo), py_repr_str(&path_text(&self.bare_path)));
        if self.broken {
            write!(
                f,
                "bare mirror for {quoted_repo} at {quoted_path} exists but is not a valid bare git repo — 부분/깨진 bare (중단된 \
                 `git clone --bare` 잔존 가능성·하네스 타임아웃/Ctrl-C). `.repos/{repo}.git` 경로는 있으나 `git worktree add` 의 \
                 base 로 못 써 나중 날 git 에러로 죽는다. 자동 삭제는 하지 않는다(사용자 데이터 오판 위험·삭제는 사용자 위임) — \
                 `.repos/{repo}.git` 를 수동 삭제 후 `pm config repo add {repo}`(--git 불요·areas 등록 URL 로 재hydrate·미등록이면 \
                 `--git <url>`)로 재생성하라 "
            )
        } else {
            write!(
                f,
                "bare mirror for {quoted_repo} not found at {quoted_path} — `.repos/{repo}.git`(worktree 공유 .git 원)가 없다. \
                 areas.md 에 이미 등록됐으면 (multi-user: `.repos/` 는 gitignore·per-clone 이라 공유 안 됨) `pm config repo add \
                 {repo}`(--git 불요)가 areas 등록 URL 로 mirror 를 hydrate 한다; 미등록 신규 repo 면 `pm config repo add {repo} \
                 --git <url>` "
            )
        }
    }
}

/// `CheckoutFailed` — 슬롯 작업 폴더의 브랜치 전환 실패.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutFailed {
    pub slot: String,
    pub branch: String,
    pub output: String,
}

impl fmt::Display for CheckoutFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "git checkout {} failed for slot {}: {}",
            py_repr_str(&self.branch),
            py_repr_str(&self.slot),
            py_repr_str(&self.output)
        )
    }
}

/// 사유 글 뒤의 ` — <detail>`(detail 이 빈 글이면 없음).
fn detail_tail(detail: &str) -> String {
    if detail.is_empty() { String::new() } else { format!(" — {detail}") }
}

/// `RefreshRefused` — readonly 슬롯 갱신 거절. 사유는 `dirty`·`no-base`·`not-readonly`·`git-error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshRefused {
    pub slot: String,
    pub reason: String,
    pub detail: String,
}

impl fmt::Display for RefreshRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let slot = py_repr_str(&self.slot);
        let message = match self.reason.as_str() {
            "dirty" => format!(
                "슬롯 {slot} 에 미커밋 변경이 있어 refresh 를 거부한다 — read-only 슬롯의 dirty 는 '누군가 여기 썼다'는 신호다(조용히 \
                 reset 안 함). 변경을 확인·정리한 뒤 재시도하라"
            ),
            "no-base" => format!(
                "슬롯 {slot} 의 기준점(base)이 미기록이고 `--onto` 도 없어 어디로 refresh 할지 불명이다(추론 금지) — `--onto \
                 <branch>` 로 갱신 기준을 명시하라"
            ),
            "not-readonly" => format!(
                "슬롯 {slot} 은 readonly 공유 슬롯이 아니다 — refresh 는 detached read-only 슬롯 전용이다(작업 슬롯을 detach \
                 이동하면 브랜치 위치를 잃는다)"
            ),
            "git-error" => format!("슬롯 {slot} refresh 중 git 오류"),
            other => format!("슬롯 {slot} refresh 거부({other})"),
        };
        write!(f, "{message}{}", detail_tail(&self.detail))
    }
}

/// `SwitchRefused` — 기존 브랜치 전환 거절.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchRefused {
    pub slot: String,
    pub reason: String,
    pub detail: String,
}

impl fmt::Display for SwitchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let raw = &self.slot;
        let slot = py_repr_str(raw);
        let message = match self.reason.as_str() {
            "unregistered" => format!("슬롯 {slot} 이 대여 기록에 없다 — switch 는 등록된 슬롯에만 (전환+상태 다시 기록을) 수행한다"),
            "protected" => format!(
                "슬롯 {slot} 을 보호 브랜치로 전환하는 것은 거부한다 — 이 커맨드는 main-참조 상태를 *벗어나는* 전환용이다(보호목록=\
                 areas.md `protected`)"
            ),
            "protected-upstream" => format!(
                "슬롯 {slot} 을 **보호브랜치 원격을 추적하는** 브랜치로 전환하는 것은 거부한다 — 전환은 되지만 다음 부트스트랩 0단계가 \
                 다시 main-참조(origin-추적)로 막는다. upstream 이 없는 작업 브랜치로 전환하라(새 작업 브랜치는 {TASK_BRANCH_FIX})"
            ),
            "checked-out-elsewhere" => format!(
                "슬롯 {slot} 을 **다른 worktree 가 이미 checkout 중인** 브랜치로 전환하는 것은 거부한다 — 전환을 강행하면 그 브랜치 \
                 ref 가 이 슬롯 HEAD 로 리셋된다(공유 브랜치 clobber). 우회 플래그는 없다"
            ),
            "no-worktree" => format!("슬롯 {slot} 의 worktree 경로가 없다 — 전환할 트리가 없다"),
            "dirty" => format!("슬롯 {slot} 에 미커밋 변경이 있어 switch 를 거부한다 — 고친 세션이 `pm session submit` 으로 낸 뒤 다시 실행한다. 버릴지는 사용자에게 묻는다"),
            "rebase-in-progress" => format!(
                "슬롯 {slot} 에 rebase 가 진행 중이라 switch 를 거부한다 — 충돌을 푼 세션이 `pm session submit <티켓>` 으로 잇거나 \
                 `pm worktree rebase {raw} --abort` 로 되돌린다"
            ),
            "invalid-ref" => format!(
                "슬롯 {slot} 에 지정한 브랜치명이 git ref 규칙에 어긋나거나 실 브랜치명으로 정규화할 수 없다(`git check-ref-format \
                 --branch`) — 다른 이름을 지정하라"
            ),
            "not-found" => format!(
                "슬롯 {slot} 에 지정한 브랜치가 없다 — switch 는 기존 브랜치 전환만 한다. 새 브랜치는 {TASK_BRANCH_FIX} 로 만든다"
            ),
            "git-error" => format!("슬롯 {slot} 브랜치 전환 중 git 오류"),
            "record-failed" => format!(
                "슬롯 {slot} 브랜치 전환은 됐으나 기록(보존 기록 지우기 또는 대여 기록의 git 상태 재기록)에 실패했다 — 이대로면 다음 \
                 0단계가 '기록↔live diverged' 로 막는다. `pm worktree record {raw}` 로 git 상태를 다시 기록하라(보존 기록 지우기 \
                 실패였다면 원인을 해소한 뒤 같은 switch 를 다시 실행한다)"
            ),
            other => format!("슬롯 {slot} switch 거부({other})"),
        };
        write!(f, "{message}{}", detail_tail(&self.detail))
    }
}

/// `TaskBranchRefused` — task 브랜치 만들기 거절.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskBranchRefused {
    pub slot: String,
    pub reason: String,
    pub detail: String,
}

impl fmt::Display for TaskBranchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let raw = &self.slot;
        let slot = py_repr_str(raw);
        let message = match self.reason.as_str() {
            "unregistered" => format!("슬롯 {slot} 이 대여 기록에 없다 — task branch 는 등록된 슬롯에만 브랜치를 만든다"),
            "not-owner" => format!("슬롯 {slot} 은 이 task 가 대여 중인 슬롯이 아니다 — 새 브랜치는 task 소유 슬롯에서만 만든다"),
            "no-worktree" => format!("슬롯 {slot} 의 worktree 경로가 없다 — 브랜치를 만들 트리가 없다"),
            "dirty" => format!("슬롯 {slot} 에 커밋 안 한 변경이 있어 새 브랜치를 만들지 않는다 — 고친 세션이 `pm session submit` 으로 낸 뒤 다시 실행한다. 버릴지는 사용자에게 묻는다"),
            "rebase-in-progress" => format!(
                "슬롯 {slot} 에 rebase 가 진행 중이라 새 브랜치를 만들지 않는다 — 충돌을 푼 세션이 `pm session submit <티켓>` 으로 잇거나 \
                 `pm worktree rebase {raw} --abort` 로 되돌린다"
            ),
            "invalid-ref" => format!(
                "슬롯 {slot} 에 만들 브랜치명이 git ref 규칙에 어긋나거나 실 브랜치명으로 정규화할 수 없다(`git check-ref-format \
                 --branch`) — 다른 이름을 지정하라"
            ),
            "protected" => format!("슬롯 {slot} 에 보호 브랜치 이름으로 새 브랜치를 만들지 않는다(보호목록=areas.md `protected`)"),
            "exists" => format!(
                "슬롯 {slot} 에 만들 브랜치가 이미 로컬 브랜치로 있다 — 기존 브랜치로 옮기려면 `switch {raw} <브랜치>` 를 쓴다"
            ),
            "ambiguous-ref" => format!(
                "슬롯 {slot} 에 만들 브랜치명이 로컬 브랜치가 아닌 다른 ref(remote-tracking·태그)를 가리킨다 — 새 로컬 브랜치명을 \
                 지정하라(예 `task/<작업이름>`)"
            ),
            "df-conflict" => format!(
                "슬롯 {slot} 에 만들 브랜치명이 기존 브랜치와 D/F 충돌한다 (접두 부모 ref 가 이미 브랜치로 존재 → `checkout -b` 가 \
                 `cannot lock ref` 로 실패) — 다른 이름을 지정하라"
            ),
            "parent-missing" => format!(
                "슬롯 {slot} 에 새 브랜치를 만들 부모 브랜치가 로컬에도 origin 에도 없다 — 실재하는 부모 브랜치를 지정하라"
            ),
            "git-error" => format!("슬롯 {slot} 새 브랜치 생성 중 git 오류"),
            "record-failed" => format!(
                "슬롯 {slot} 에 브랜치는 만들어졌으나 기록(부모 기록 또는 대여 기록의 git 상태)에 실패했다 — 이대로면 부모 기록이 \
                 빠지거나 다음 0단계가 '기록↔live diverged' 로 막는다"
            ),
            other => format!("슬롯 {slot} task branch 거부({other})"),
        };
        write!(f, "{message}{}", detail_tail(&self.detail))
    }
}

/// `SubmoduleNotInSlot` — dev 대상 submodule 이 슬롯의 submodule 목록에 없다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmoduleNotInSlot {
    pub slot: String,
    pub sub: String,
    pub known: Vec<String>,
}

impl fmt::Display for SubmoduleNotInSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = if self.known.is_empty() { "(없음/조회 실패)".to_string() } else { py_repr_str_list(&self.known) };
        write!(
            f,
            "submodule {} 이 슬롯 {} 의 submodule 목록에 없다 (등록: {known}) — 슬롯 밖 경로·오타 거부(경계 보호).",
            py_repr_str(&self.sub),
            self.slot
        )
    }
}

/// `SlotResolutionError` — 현재 슬롯을 정하지 못했다(글은 부르는 쪽이 만든다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotResolutionError(pub String);

impl fmt::Display for SlotResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `TaskArchived` — 같은 이름의 종료 보관 폴더가 있어 새 task 를 만들지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskArchived {
    pub name: String,
    pub archives: Vec<PathBuf>,
}

impl fmt::Display for TaskArchived {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<String> =
            self.archives.iter().map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()).collect();
        write!(f, "task {} 은(는) 종료 archive로 보관됨 ({}) — task reopen 필요", py_repr_str(&self.name), names.join(", "))
    }
}

/// `TaskEndRefused`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskEndRefused {
    pub name: String,
    pub reason: String,
}

impl fmt::Display for TaskEndRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "task {} 종료 거부 — {}", py_repr_str(&self.name), self.reason)
    }
}

/// `TaskReopenRefused` — 보관 폴더 복원을 끝낼 수 없다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskReopenRefused {
    pub name: String,
    pub reason: String,
    pub archives: Vec<PathBuf>,
    pub moved_from: Option<PathBuf>,
    pub moved_to: Option<PathBuf>,
}

impl fmt::Display for TaskReopenRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "task {} reopen 거부 — {}", py_repr_str(&self.name), self.reason)?;
        if self.moved_from.is_some() || self.moved_to.is_some() {
            let shown = |path: &Option<PathBuf>| path.as_deref().map_or_else(|| "None".to_string(), path_text);
            write!(f, " (archive={}, active={})", shown(&self.moved_from), shown(&self.moved_to))?;
        }
        Ok(())
    }
}

/// `RebaseSlotResult` — 재배치한 슬롯 하나의 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseSlotResult {
    pub slot: String,
    /// `REBASE_REBASED`·`REBASE_SKIPPED`·`REBASE_CONFLICT`.
    pub outcome: &'static str,
    pub reason: Option<String>,
    pub base: Option<String>,
    pub new_head: Option<String>,
}

impl RebaseSlotResult {
    pub fn ok(&self) -> bool {
        self.outcome == REBASE_REBASED
    }
}

/// `SwitchResult` — `switch`·`create_task_branch` 성공 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchResult {
    pub slot: String,
    /// 정규화한 브랜치 이름.
    pub branch: String,
    pub head: Option<String>,
    /// 사용자 원문.
    pub requested: String,
}

impl SwitchResult {
    /// 원문이 다른 이름으로 펼쳐졌는가(`@{-1}` → `main`).
    pub fn expanded(&self) -> bool {
        self.requested != self.branch
    }
}

/// `EndTaskResult` — `dirty` 가 비지 않으면 거절(아무것도 바꾸지 않음).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndTaskResult {
    pub name: String,
    pub released: Vec<String>,
    pub dirty: Vec<String>,
    pub moved_from: Option<PathBuf>,
    pub moved_to: Option<PathBuf>,
}

impl EndTaskResult {
    pub fn refused(&self) -> bool {
        !self.dirty.is_empty()
    }
}

/// `ReopenTaskResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReopenTaskResult {
    pub name: String,
    pub moved_from: PathBuf,
    pub moved_to: PathBuf,
    pub task: Task,
}

/// `ReconcileResult` — 대여 기록과 git 작업 폴더 목록의 어긋남.
#[derive(Clone, Debug, PartialEq)]
pub struct ReconcileResult {
    pub orphans: Vec<GitWorktree>,
    pub stale: Vec<Lease>,
    pub incomplete: Vec<Lease>,
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_worktree_pool.py` 의 Lease·Task 시험 15개와 `test_session_alive_from_records.py` 1개(설계 시험 대응표).
    use super::*;

    /// `test_a_close_record_reads_closed`, `test_a_readonly_row_is_closed_because_it_has_no_session`,
    /// `test_an_open_record_without_a_close_record_reads_open` — 열림은 leased 와 session 둘 다. `_short_sha` 의 앞 8글자와 `?`.
    #[test]
    fn lease_is_open_and_short_sha() {
        let lease = |state: &str, session: &str| Lease {
            slot: "work/R_1".into(),
            repo: "R".into(),
            session: session.into(),
            started: String::new(),
            state: state.into(),
            git: None,
            role: LEASE_ROLE_WORK.into(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        };
        assert!(lease_is_open(&lease("leased", "t1")));
        assert!(!lease_is_open(&lease("idle", "")));
        assert!(!lease_is_open(&lease("leased", "")));
        assert!(!lease_is_open(&lease("idle", "t1")));
        assert_eq!(short_sha(Some("0123456789abcdef")), "01234567");
        assert_eq!(short_sha(Some("abc")), "abc");
        assert_eq!(short_sha(Some("")), "?");
        assert_eq!(short_sha(None), "?");
    }
    use pm_pycompat::pyjson::{dumps, loads, JsonLayout};

    fn json(text: &str) -> JValue {
        loads(text).unwrap()
    }

    fn lease(row: &str) -> Lease {
        Lease::from_row(0, &json(row)).unwrap()
    }

    fn one_line(value: &JValue) -> String {
        dumps(value, JsonLayout::OneLine)
    }

    /// Python `Lease(slot="work/A_1", repo="A", session=session, started="t", state=state)` 기본 칸.
    fn plain(session: &str, state: &str) -> Lease {
        Lease {
            slot: "work/A_1".into(),
            repo: "A".into(),
            session: session.into(),
            started: "t".into(),
            state: state.into(),
            git: None,
            role: LEASE_ROLE_WORK.into(),
            bound: false,
            verify: None,
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        }
    }

    /// 지금 할 일은 프로젝트의 세션이면 첫 리뷰 하나(티켓이 여럿이어도)이고, 다른 세션이면 맡은 것 모두다. 빈 task 의 행도 다시 읽힌다.
    #[test]
    fn a_project_session_does_one_review_at_a_time() {
        let work = |message: u64, ticket: &str| {
            let text = format!(r#"{{"message": {message}, "ticket": "{ticket}", "role": "x", "covers": [], "commits": [], "since": "t"}}"#);
            Work::from_value(0, &json(&text)).unwrap()
        };
        let works = vec![work(12, "T-0001"), work(12, "T-0002"), work(14, "T-0003"), work(15, "T-0004")];
        let row = |name: &str| SessionRow { work: works.clone(), ..SessionRow::new("main", name, "claude", OpenedBy::Pm, "t".into()) };
        let counts = |row: &SessionRow| (row.now_and_waiting().0.len(), row.now_and_waiting().1.len());
        let reviewer = row("code-reviewer");
        assert_eq!((reviewer.task.as_str(), reviewer.project_wide(), counts(&reviewer)), ("", true, (2, 2)));
        assert_eq!(SessionRow::from_row(0, &reviewer.to_row()).unwrap(), reviewer);
        let developer = row("developer");
        assert_eq!((developer.task.as_str(), developer.project_wide(), counts(&developer)), ("main", false, (4, 0)));
        assert_eq!(counts(&SessionRow { work: Vec::new(), ..reviewer }), (0, 0));
    }

    /// 고치는 중인 파일과 세션 행은 적었다 읽어도 같고 모르는 칸이 남는다. 빈 목록은 적지 않는다.
    #[test]
    fn editing_marks_and_session_rows_round_trip() {
        let marked = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "editing": {"b.rs": 7, "a.rs": 5}, "later": 1}"#;
        let row = lease(marked);
        assert_eq!(row.editing, [("b.rs".to_string(), 7), ("a.rs".to_string(), 5)]);
        assert_eq!(one_line(&row.to_row()), marked);
        assert_eq!(one_line(&Lease { editing: Vec::new(), waiting: Vec::new(), extra: Vec::new(), ..row }.to_row()), OLD);
        for bad in [r#"{"slot": "s", "repo": "r", "editing": []}"#, r#"{"slot": "s", "repo": "r", "editing": {"a": "7"}}"#, r#"{"slot": "s", "repo": "r", "editing": {"a": -1}}"#] {
            assert!(Lease::from_row(0, &json(bad)).unwrap_err().contains("editing"), "{bad}");
        }
        let session = r#"{"id": 7, "name": "developer", "formerly": ["dev"], "task": "main", "harness": "claude", "session": "48b4", "opened_by": "pm", "model": "sonnet", "reasoning": null, "permission": "acceptEdits", "work": [{"message": 128, "ticket": "T-0012", "cluster": null, "doc": null, "role": "developer", "module": null, "covers": ["api/**"], "slot": "work/shop_1", "round": "T-0012/02-developer.md", "approved": null, "commits": [{"sha": "3f2a", "patch": "8c1d", "tests": [["cargo test", 0]]}], "since": "2026-12-23T11:41:02+09:00", "notice": null, "x": [1]}], "forked_from": null, "mail_to": 131, "read_to": 128, "woke_to": 131, "joined": "2026-12-23T11:40:00+09:00", "renamed": []}"#;
        let row = SessionRow::from_row(0, &json(session)).unwrap();
        assert_eq!(one_line(&row.to_row()), session);
        assert_eq!((row.is_pm(), row.work[0].target()), (false, "T-0012"));
        for (from, to) in [("\"id\": 7", "\"id\": \"7\""), ("\"pm\", \"model\"", "\"root\", \"model\""), ("\"mail_to\": 131", "\"mail_to\": -1"), ("\"tests\": [[", "\"tests\": [\"a\", ["), ("\"formerly\": [\"dev\"]", "\"formerly\": [1]")] {
            let broken = session.replace(from, to);
            assert_ne!(broken, session, "{from}");
            assert!(SessionRow::from_row(3, &json(&broken)).unwrap_err().contains("[3]") , "{to}");
        }
        assert!(SessionRow::from_row(0, &json("[]")).is_err());
    }

    /// 이름을 놓은 대화는 앞 대화로 남는다. 번호가 없으면 있던 것을 두고 인계의 차수만 바꾼다. 적었다 읽어도 같고, 없으면 칸도 없다.
    #[test]
    fn a_left_conversation_is_remembered() {
        let mut row = SessionRow { session: "s-1".into(), model: Some("sonnet".into()), ..SessionRow::new("main", "developer", "codex", OpenedBy::Pm, "t".into()) };
        assert!(!one_line(&row.to_row()).contains("previous"));
        row.leave(None);
        let first = Previous { harness: "codex".into(), session: "s-1".into(), model: Some("sonnet".into()), reasoning: None, handoff: None };
        assert_eq!((row.session.as_str(), row.previous.as_ref()), ("", Some(&first)));
        row.leave(None);
        assert_eq!(row.previous.as_ref(), Some(&first));
        row.leave(Some(52));
        assert_eq!(row.previous, Some(Previous { handoff: Some(52), ..first }));
        let text = one_line(&row.to_row());
        assert!(text.ends_with(r#""joined": "t", "previous": {"harness": "codex", "session": "s-1", "model": "sonnet", "reasoning": null, "handoff": 52}}"#), "{text}");
        assert_eq!(SessionRow::from_row(0, &row.to_row()).unwrap(), row);
        for (from, to) in [(r#""s-1""#, r#""""#), (r#""s-1""#, "1"), ("52", "-1"), (r#""reasoning": null, "handoff""#, r#""handoff""#)] {
            let broken = text.replace(from, to);
            assert_ne!(broken, text, "{from}");
            assert!(SessionRow::from_row(3, &json(&broken)).unwrap_err().contains("sessions[3].previous"), "{broken}");
        }
        // 하네스를 모르는 번호는 남기지 않는다. 남기면 다음에 기록을 읽지 못한다.
        let mut unknown = SessionRow { harness: String::new(), session: "s-2".into(), ..row.clone() };
        unknown.leave(None);
        assert_eq!((unknown.session.as_str(), unknown.previous), ("", None));
        let asked = SessionRow::new("main", "prev:code-reviewer", "codex", OpenedBy::Pm, "t".into());
        assert!(asked.is_previous() && asked.project_wide() && !row.is_previous());
    }

    /// 기다리는 리뷰들은 적었다 읽어도 같다. 칸이 빠지면 그 칸을 알린다.
    #[test]
    fn a_waiting_review_round_trips() {
        let text = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "waiting": [{"cluster": "C-a", "name": "code-reviewer", "text": "글", "harness": null, "model": "m", "new": true, "since": "t2"}, {"cluster": "C-a", "name": "code-reviewer#2", "text": "둘째", "harness": "codex", "model": "x", "new": false, "since": "t3"}]}"#;
        let row = lease(text);
        assert_eq!(row.waiting.iter().map(|waiting| waiting.name.as_str()).collect::<Vec<_>>(), ["code-reviewer", "code-reviewer#2"]);
        let waiting = row.waiting[0].clone();
        assert_eq!((waiting.cluster.as_str(), waiting.harness, waiting.model.as_deref(), waiting.new), ("C-a", None, Some("m"), true));
        assert_eq!(one_line(&row.to_row()), text);
        let error = Lease::from_row(0, &json(&text.replacen("\"cluster\": \"C-a\", ", "", 1))).unwrap_err();
        assert!(error.starts_with("waiting 을 읽을 수 없다: ") && error.contains("cluster"), "{error}");
    }

    const OLD: &str = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}"#;

    #[test]
    fn bound_default_false_omitted_from_dict() {
        let row = plain("me", "leased").to_row();
        assert!(row.get("bound").is_none());
        assert_eq!(one_line(&row), OLD);
    }

    #[test]
    fn bound_true_round_trips() {
        let original = Lease { bound: true, ..plain("me", "leased") };
        let row = original.to_row();
        assert_eq!(row.get("bound"), Some(&JValue::Bool(true)));
        assert_eq!(Lease::from_row(0, &row).unwrap(), original);
    }

    #[test]
    fn from_dict_missing_bound_defaults_false_backcompat() {
        let read = lease(OLD);
        assert!(!read.bound);
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    #[test]
    fn from_dict_missing_role_defaults_work_backcompat() {
        let read = lease(OLD);
        assert_eq!(read.role, "work");
        assert!(read.to_row().get("role").is_none());
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    #[test]
    fn from_dict_old_records_without_git_round_trips_lossless() {
        let read = lease(OLD);
        assert_eq!(read.git, None);
        assert!(read.to_row().get("git").is_none());
        assert_eq!(one_line(&read.to_row()), OLD);
    }

    /// Python `to_dict` 는 정한 키 뒤에 모르는 키를 원래 순서로 둔다(dict 비교는 순서를 보지 않아 글로 확인한다).
    #[test]
    fn from_dict_preserves_unknown_keys_round_trip() {
        let payload = r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "test_cmd": "make slot-a", "git": {"base": {"branch": "main", "commit": "abc"}, "branch": "A_1", "head": "def", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "2026-07-17T14:27:00+09:00"}, "task": "myjob", "future_key": {"nested": [1, 2]}}"#;
        let read = lease(payload);
        assert_eq!(
            one_line(&read.to_row()),
            r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "git": {"base": {"branch": "main", "commit": "abc"}, "branch": "A_1", "head": "def", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "2026-07-17T14:27:00+09:00"}, "test_cmd": "make slot-a", "task": "myjob", "future_key": {"nested": [1, 2]}}"#
        );
        assert_eq!(one_line(&JValue::Obj(read.extra.clone())), r#"{"test_cmd": "make slot-a", "task": "myjob", "future_key": {"nested": [1, 2]}}"#);
        assert_eq!(read.git.as_ref(), json(payload).get("git"));
    }

    #[test]
    fn lease_git_field_round_trip_including_unknown_subkeys() {
        let git = json(r#"{"base": {"branch": "main", "commit": "c"}, "branch": "A_1", "head": "h", "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "t", "future_subkey": 1}"#);
        let original = Lease { git: Some(git.clone()), ..plain("me", "leased") };
        let restored = Lease::from_row(0, &original.to_row()).unwrap();
        assert_eq!(restored.git, Some(git));
        assert_eq!(restored, original);
    }

    #[test]
    fn lease_reads_verify_as_attribute_not_extra() {
        let row = r#"{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle", "verify": "command: make"}"#;
        let read = lease(row);
        assert_eq!(read.verify.as_deref(), Some("command: make"));
        assert!(read.extra.is_empty());
        assert_eq!(one_line(&read.to_row()), row);
        let bare = lease(r#"{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle"}"#);
        assert_eq!(bare.verify, None);
        assert!(bare.to_row().get("verify").is_none());
    }

    #[test]
    fn lease_role_default_work_omitted_from_dict() {
        let original = plain("me", "leased");
        assert_eq!(original.role, "work");
        assert!(original.to_row().get("role").is_none());
    }

    #[test]
    fn lease_role_readonly_round_trips() {
        let original = Lease { role: LEASE_ROLE_READONLY.into(), ..plain("", "leased") };
        let row = original.to_row();
        assert_eq!(row.get("role"), Some(&JValue::Str("readonly".into())));
        let restored = Lease::from_row(0, &row).unwrap();
        assert_eq!(restored.role, "readonly");
        assert_eq!(restored, original);
    }

    #[test]
    fn task_default_prefix_none() {
        let task = Task { name: "job1".into(), prefix: None, started: "t".into(), formerly: Vec::new(), extra: Vec::new() };
        assert_eq!(task.to_row().get("prefix"), Some(&JValue::Null));
        assert_eq!(one_line(&task.to_row()), r#"{"name": "job1", "prefix": null, "started": "t"}"#);
    }

    #[test]
    fn task_serialization_round_trip() {
        let task = Task {
            name: "job1".into(),
            prefix: Some("PAY".into()),
            started: "t".into(),
            formerly: vec!["old".into()],
            extra: vec![("future".into(), json(r#"{"k": 1}"#))],
        };
        let row = task.to_row();
        assert_eq!(one_line(&row), r#"{"name": "job1", "prefix": "PAY", "started": "t", "formerly": ["old"], "future": {"k": 1}}"#);
        assert!(row.get("pid").is_none() && row.get("open").is_none());
        assert_eq!(Task::from_row(0, &row).unwrap(), task);
        for bad in [r#"{"name": "a", "formerly": "b"}"#, r#"{"name": "a", "formerly": [1]}"#, r#"{"name": "a", "formerly": null}"#] {
            assert!(Task::from_row(0, &json(bad)).unwrap_err().contains("formerly"), "{bad}");
        }
    }

    /// 1.x 가 쓰던 닫은 차수는 모르는 칸으로 남고 아무 일도 하지 않는다.
    #[test]
    fn an_old_closed_session_is_only_kept() {
        let row = r#"{"name": "j", "prefix": null, "started": "t", "closed_session": 7, "future": 1}"#;
        let task = Task::from_row(0, &json(row)).unwrap();
        assert_eq!((one_line(&task.to_row()).as_str(), task.extra.len()), (row, 2));
    }

    /// 바꿔 옮김(다른 동작 6): Python 은 옛 `branch` 를 버리고 Rust 는 모르는 키로 남긴다.
    #[test]
    fn from_dict_ignores_legacy_branch_key() {
        let legacy = r#"{"slot": "work/A_1", "repo": "A", "branch": "stale-copy", "session": "me", "started": "t", "state": "leased"}"#;
        let read = lease(legacy);
        assert_eq!(read.slot, "work/A_1");
        assert_eq!(read.extra, vec![("branch".to_string(), JValue::Str("stale-copy".into()))]);
        assert_eq!(
            one_line(&read.to_row()),
            r#"{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased", "branch": "stale-copy"}"#
        );
    }

    /// 바꿔 옮김(다른 동작 6): 옛 `pid`·`open`·`session` 은 모르는 키로 남는다(1.x 에서 올라오는 다리가 지운다).
    #[test]
    fn old_task_keys_stay_as_unknown_keys() {
        let old = r#"{"name": "job", "prefix": null, "started": "t", "pid": 1613552, "open": true, "session": "ses-1"}"#;
        assert_eq!(one_line(&Task::from_row(0, &json(old)).unwrap().to_row()), old);
    }

    // ── 다른 동작 7: 글이어야 하는 칸 ──

    #[test]
    fn non_text_fields_are_format_failures() {
        let lease_cases = [
            (r#"1"#, "leases[0] 가 객체가 아니다"),
            (r#"{"repo": "A"}"#, "leases[0] 에 slot 가 없다"),
            (r#"{"slot": "work/A_1"}"#, "leases[0] 에 repo 가 없다"),
            (r#"{"slot": 1, "repo": "A"}"#, "leases[0].slot 가 글이 아니다"),
            (r#"{"slot": "s", "repo": null}"#, "leases[0].repo 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "session": null}"#, "leases[0].session 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "started": 5}"#, "leases[0].started 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "state": false}"#, "leases[0].state 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "role": null}"#, "leases[0].role 가 글이 아니다"),
            (r#"{"slot": "s", "repo": "A", "verify": 1}"#, "leases[0].verify 가 글이 아니다"),
        ];
        for (row, detail) in lease_cases {
            assert_eq!(Lease::from_row(0, &json(row)).unwrap_err(), detail, "{row}");
        }
        assert_eq!(Lease::from_row(3, &json("[]")).unwrap_err(), "leases[3] 가 객체가 아니다");
        let task_cases = [
            (r#"1"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": ""}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": 0}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"prefix": "P"}"#, "tasks[0] 가 이름 있는 객체가 아니다"),
            (r#"{"name": 5}"#, "tasks[0].name 가 글이 아니다"),
            (r#"{"name": "j", "prefix": 1}"#, "tasks[0].prefix 가 글이 아니다"),
            (r#"{"name": "j", "started": null}"#, "tasks[0].started 가 글이 아니다"),
        ];
        for (row, detail) in task_cases {
            assert_eq!(Task::from_row(0, &json(row)).unwrap_err(), detail, "{row}");
        }
        // 허용: null verify·git 은 쓰지 않음, bound 는 Python bool.
        let read = lease(r#"{"slot": "s", "repo": "A", "git": null, "verify": null, "bound": "x", "role": "work"}"#);
        assert_eq!(one_line(&read.to_row()), r#"{"slot": "s", "repo": "A", "session": "", "started": "", "state": "leased", "bound": true}"#);
        let falsy = lease(r#"{"slot": "s", "repo": "A", "bound": 0.0, "git": false}"#);
        assert_eq!(one_line(&falsy.to_row()), r#"{"slot": "s", "repo": "A", "session": "", "started": "", "state": "leased", "git": false}"#);
    }

    /// `SlotFoldersRefused` 의 글 꼴과 형 이름(Python `str(exc)`·`type(exc).__name__`).
    #[test]
    fn slot_folders_refused_text_and_type_name() {
        let refused = SlotFoldersRefused::new("work/R_2", "'a/': 빈 항목이다");
        assert_eq!(refused.to_string(), "work/R_2 폴더 제한 거부. 'a/': 빈 항목이다");
        assert_eq!(SlotFoldersRefused::TYPE_NAME, "SlotFoldersRefused");
        assert_eq!(PRESERVED_RECORD_KEYS, ["pm-slot", "pm-preserved-at", "pm-preserved-reason"]);
        assert_eq!(PARENT_RECORDS_PATTERN, "^branch\\..*\\.pm-(parent|fork)$");
    }

    // Python `test_worktree_pool.py` 의 `_head_relation` 시험 5개. 조상 검사는 부른 횟수와 인자를 본다.
    const OLD_SHA: &str = "0000000000000000000000000000000000000000";
    const NEW_SHA: &str = "1111111111111111111111111111111111111111";

    fn branch(name: &str) -> JValue {
        JValue::Str(name.into())
    }

    fn relation(recorded: (&str, Option<&str>), live: (&str, Option<&str>), ancestor: Option<bool>) -> (HeadRelation, Vec<(String, String)>) {
        let mut calls = Vec::new();
        let result = head_relation(&branch(recorded.0), recorded.1, &branch(live.0), live.1, |a: &str, d: &str| {
            calls.push((a.to_string(), d.to_string()));
            Ok::<bool, ()>(ancestor.expect("조상 검사를 부르지 않아야 한다"))
        })
        .unwrap();
        (result, calls)
    }

    #[test]
    fn head_relation_match_same_head() {
        assert_eq!(relation(("a1", Some(OLD_SHA)), ("a1", Some(OLD_SHA)), None).0, HeadRelation::Match);
    }

    #[test]
    fn head_relation_unknown_when_head_missing() {
        assert_eq!(relation(("a1", None), ("a1", Some(OLD_SHA)), None).0, HeadRelation::Unknown);
        assert_eq!(relation(("a1", Some(OLD_SHA)), ("a1", None), None).0, HeadRelation::Unknown);
        assert_eq!(relation(("a1", Some("")), ("a2", Some(OLD_SHA)), None).0, HeadRelation::Unknown, "빈 head 는 없음과 같다");
    }

    #[test]
    fn head_relation_branch_change_is_diverged() {
        // 브랜치가 바뀌면 조상 검사를 부르지 않는다.
        assert_eq!(relation(("a1", Some(OLD_SHA)), ("a2", Some(NEW_SHA)), None), (HeadRelation::Diverged, vec![]));
    }

    #[test]
    fn head_relation_descendant_is_notice() {
        let (result, calls) = relation(("a1", Some(OLD_SHA)), ("a1", Some(NEW_SHA)), Some(true));
        assert_eq!(result, HeadRelation::Descendant);
        assert_eq!(calls, [(OLD_SHA.to_string(), NEW_SHA.to_string())]);
        let failed = head_relation(&branch("a1"), Some(OLD_SHA), &branch("a1"), Some(NEW_SHA), |_: &str, _: &str| Err::<bool, &str>("git"));
        assert_eq!(failed, Err("git"), "조상 검사 오류는 값으로 바뀌지 않는다");
    }

    #[test]
    fn head_relation_nonancestor_is_diverged() {
        let result = relation(("a1", Some(OLD_SHA)), ("a1", Some(NEW_SHA)), Some(false)).0;
        assert_eq!(result, HeadRelation::Diverged);
        let compared = GitCompareResult {
            slot: "work/A_1".into(),
            unrecorded: false,
            recorded_branch: branch("a1"),
            live_branch: branch("a1"),
            branch_match: true,
            head_relation: result,
        };
        assert!(compared.fail_loud());
        assert!(!GitCompareResult { unrecorded: true, branch_match: false, ..compared.clone() }.fail_loud());
        assert!(!GitCompareResult { head_relation: HeadRelation::Descendant, ..compared }.fail_loud());
        assert_eq!(HeadRelation::Descendant.as_str(), "descendant");
        let elsewhere = TaskActiveElsewhere { name: "job".into(), started: "2026-12-10T09:00:00+09:00".into() };
        assert_eq!(elsewhere.to_string(), "task 'job' 에 열린 세션 기록이 있습니다 (task 시작: 2026-12-10T09:00:00+09:00)");
        assert_eq!(TaskActiveElsewhere { started: String::new(), ..elsewhere }.to_string(), "task 'job' 에 열린 세션 기록이 있습니다");
    }

    /// 번호 없는 행은 정렬 열쇠가 None(맨 뒤), 번호는 slot·session 가운데 작은 것. fetch 대체 표기는 origin/ 접두로 가른다.
    #[test]
    fn slot_number_key_and_fallback_label() {
        let row = |slot: &str, session: &str| Lease { slot: slot.into(), session: session.into(), ..plain("", "idle") };
        assert_eq!(slot_number_key("code", &row("work/code_3", "code_2")).unwrap(), Some(2));
        assert_eq!(slot_number_key("code", &row("custom", "")).unwrap(), None);
        let mut leases = vec![row("custom", ""), row("work/code_9", ""), row("work/code_1", "")];
        leases.sort_by_key(|lease| {
            let key = slot_number_key("code", lease).unwrap();
            (key.is_none(), key)
        });
        assert_eq!(leases.iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/code_1", "work/code_9", "custom"]);
        assert_eq!(existing_slot_numbers("code", &leases).unwrap().into_iter().collect::<Vec<_>>(), [1, 9]);
        assert_eq!(frozen_fallback_label("origin/main"), "stale remote-tracking `origin/main`(직전 fetch 시점 동결)");
        assert_eq!(frozen_fallback_label("main"), "로컬 `main`(동결 head)");
        assert_eq!(slot_for("code", 4), "work/code_4");
        assert_eq!(UNRECORDED_PRESERVED_REASONS, ["protected", "default-branch"]);
    }
}

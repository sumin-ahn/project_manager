//! 세션 표: `pm session list --json` 의 자료형, 표의 차례와 색, 끝내기 전의 판정과 명령.
//!
//! 상태의 말, 확인할 까닭, 설정과 다른지는 엔진이 준 칸 그대로다. 화면은 차례와 색만 정하고, 끝내기 앞에서 사람이 본 줄과 지금 줄을 견준다.

use crate::api::BridgeError;
use crate::error_kind::ErrorKind;
use crate::status::Dot;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    Working,
    Idle,
    Waiting,
    Closed,
    Unknown,
}

/// 세션을 띄운 쪽.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionOpener {
    Pm,
    User,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SessionValues {
    pub harness: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub model: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub reasoning: Option<String>,
}

impl SessionValues {
    /// `claude opus high`. 없는 값은 뺀다.
    pub fn text(&self) -> String {
        std::iter::once(&self.harness).chain(&self.model).chain(&self.reasoning).map(String::as_str).collect::<Vec<_>>().join(" ")
    }
}

/// 맡은 일 하나. `text` 는 지난 분이 든 글이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SessionWork {
    pub target: String,
    pub role: String,
    pub since: String,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SessionRow {
    /// 등록 번호.
    pub id: i64,
    /// 빈 글이면 어느 task 에도 속하지 않는 프로젝트의 세션(Reviewer)이다.
    pub task: String,
    pub name: String,
    pub is_pm: bool,
    pub opened_by: SessionOpener,
    pub state: SessionState,
    pub state_text: String,
    /// 상태를 모르는 까닭.
    #[serde(deserialize_with = "Option::deserialize")]
    pub state_reason: Option<String>,
    pub running: SessionValues,
    #[serde(deserialize_with = "Option::deserialize")]
    pub configured: Option<SessionValues>,
    pub differs: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub full_pct: Option<i64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub moved: Option<String>,
    pub work: Vec<SessionWork>,
    pub editing: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub attention: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub open_command: Option<String>,
}

/// 세션 목록 (`pm session list --json`, schema 1). 화면이 쓰는 칸만 읽는다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SessionsDocument {
    pub sessions: Vec<SessionRow>,
}

/// 고른 프로젝트의 마지막 목록.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionsEntry {
    pub document: Option<SessionsDocument>,
    pub error: Option<BridgeError>,
}

/// 실패하면 마지막 목록을 두고 까닭을 붙인다. `not-allowed` 는 그 프로젝트에 쓰기가 도는 중이라 마지막 값 그대로다(끝나면 다시 읽는다).
pub fn merged_sessions(previous: &SessionsEntry, reply: Result<SessionsDocument, BridgeError>) -> SessionsEntry {
    match reply {
        Ok(document) => SessionsEntry { document: Some(document), error: None },
        Err(error) if error.kind == ErrorKind::NotAllowed.as_str() => previous.clone(),
        Err(error) => SessionsEntry { document: previous.document.clone(), error: Some(error) },
    }
}

/// 그 task 의 세션(빈 글이면 프로젝트의 세션). 확인이 필요한 것이 앞이고 나머지 차례는 그대로다.
pub fn sessions_of(document: &SessionsDocument, task: &str) -> Vec<SessionRow> {
    let mut rows: Vec<SessionRow> = document.sessions.iter().filter(|row| row.task == task).cloned().collect();
    rows.sort_by_key(|row| row.attention.is_none());
    rows
}

/// 그 task(빈 글이면 프로젝트)에서 확인이 필요한 세션의 수.
pub fn attention_count(document: &SessionsDocument, task: &str) -> usize {
    document.sessions.iter().filter(|row| row.task == task && row.attention.is_some()).count()
}

/// 확인이 필요하면 빨강, 일하는 중이면 주황, 나머지는 회색.
pub fn session_dot(row: &SessionRow) -> Dot {
    match row.state {
        _ if row.attention.is_some() => Dot::Red,
        SessionState::Working => Dot::Orange,
        _ => Dot::Gray,
    }
}

/// 맡은 일의 글. 쉼표로 잇고 없으면 None 이다.
pub fn works_text(row: &SessionRow) -> Option<String> {
    (!row.work.is_empty()).then(|| row.work.iter().map(|work| work.text.as_str()).collect::<Vec<_>>().join(", "))
}

/// 끝내기 확인의 글.
pub fn end_note(row: &SessionRow) -> String {
    let mut note = match works_text(row) {
        Some(works) => format!("맡은 일: {works}. 끝내면 이 일은 취소되고, 고치던 변경은 슬롯에 남는다."),
        None => "맡은 일이 없다.".to_string(),
    };
    if row.state == SessionState::Working {
        note.push_str(" 지금 일하는 중이다.");
    }
    if row.opened_by == SessionOpener::User {
        note.push_str(" 창은 끄지 않는다.");
    }
    note
}

/// 승인한 뒤 다시 읽은 목록으로 정한 것. 든 줄은 지금 목록의 줄이다.
#[derive(Clone, Debug, PartialEq)]
pub enum EndStep {
    /// 그 등록 번호가 없다.
    Gone,
    /// 사람이 보지 못한 것이 있다. 다시 묻는다.
    Changed(SessionRow),
    Go(SessionRow),
}

/// 사람이 본 줄과 지금 목록을 등록 번호로 견준다. 새로 맡은 일, 시작한 일, 바뀐 이름이 보지 못한 것이다. 분이 든 글(`text`)과 끝난 일은 바뀐
/// 것으로 보지 않는다.
pub fn end_step(shown: &SessionRow, now: &[SessionRow]) -> EndStep {
    let Some(row) = now.iter().find(|row| row.id == shown.id) else { return EndStep::Gone };
    let same = |a: &SessionWork, b: &SessionWork| (&a.target, &a.role, &a.since) == (&b.target, &b.role, &b.since);
    let new_work = row.work.iter().any(|work| !shown.work.iter().any(|seen| same(seen, work)));
    let started = row.state == SessionState::Working && shown.state != SessionState::Working;
    let renamed = (&row.task, &row.name) != (&shown.task, &shown.name);
    if new_work || started || renamed { EndStep::Changed(row.clone()) } else { EndStep::Go(row.clone()) }
}

/// `session end <이름> --task <task>`. 프로젝트의 세션이면 `--task` 가 없다. 그 줄에 맡은 일이 있거나 `force` 면 `--force` 를 붙인다.
pub fn end_argv(row: &SessionRow, force: bool) -> Vec<String> {
    let mut argv = ["session", "end", &row.name].map(str::to_string).to_vec();
    if !row.task.is_empty() {
        argv.extend(["--task".to_string(), row.task.clone()]);
    }
    if force || !row.work.is_empty() {
        argv.push("--force".to_string());
    }
    argv
}

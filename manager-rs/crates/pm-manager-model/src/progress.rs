//! 일의 진행: `pm session list --json` 의 `progress` 칸. 글과 차례는 엔진이 정한 그대로다.

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Done,
    Now,
    Later,
    /// 이 일에는 없는 단계다.
    None,
}

/// 지금 누구 차례인가.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Turn {
    User,
    Working,
    Stuck,
    Pm,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Step {
    pub state: StepState,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WorkTicket {
    pub id: String,
    pub title: String,
    pub text: String,
}

/// 일 하나의 줄.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WorkLine {
    pub task: String,
    pub id: String,
    pub title: String,
    pub tickets: Vec<WorkTicket>,
    /// 네 칸이거나 빈 목록이다.
    pub steps: Vec<Step>,
    /// 시작한 일인가.
    pub begun: bool,
    pub turn: Turn,
    pub now: String,
}

/// 사용자가 할 것 하나.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Todo {
    /// 세션의 등록 번호.
    pub session: i64,
    pub title: String,
    pub text: String,
    /// 그 세션을 여는 명령.
    #[serde(deserialize_with = "Option::deserialize")]
    pub command: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Progress {
    pub todo: Vec<Todo>,
    pub works: Vec<WorkLine>,
    /// 할 것으로 세지 않고 알리는 글.
    pub notes: Vec<String>,
}

impl Progress {
    /// (진행 중인 일, 시작하지 않은 일). 차례는 그대로다.
    pub fn split(&self) -> (Vec<&WorkLine>, Vec<&WorkLine>) {
        self.works.iter().partition(|work| work.begun)
    }

    /// task 이름을 보일까. 둘 이상의 task 가 나올 때다.
    pub fn several_tasks(&self) -> bool {
        self.works.iter().any(|work| work.task != self.works[0].task)
    }
}

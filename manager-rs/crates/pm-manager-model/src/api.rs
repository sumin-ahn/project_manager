//! 뒤쪽 호출 이름·인자와 응답 자료형 (`api.ts`). 화면이 쓰는 필드만 두고 모르는 필드는 무시한다.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// 뒤쪽 오류 한 건. `kind` 는 뒤쪽의 종류 이름 그대로이고, 서버에 닿지 못한 호출은 화면이 `transport` 로 만든다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BridgeError {
    pub kind: String,
    pub message: String,
    #[serde(default)]
    pub stderr: String,
    pub rc: Option<i64>,
}

/// 응답의 두 모양 — `{"error": {...}}` 또는 값 (`api.ts` 의 `isError`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Reply<T> {
    Err { error: BridgeError },
    Ok(T),
}

impl<T> Reply<T> {
    pub fn into_result(self) -> Result<T, BridgeError> {
        match self {
            Reply::Ok(value) => Ok(value),
            Reply::Err { error } => Err(error),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Project {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectsResponse {
    pub projects: Vec<Project>,
}

/// 부모 브랜치 — 부모 브랜치가 지워졌으면 `ref`·`ahead`·`behind` 가 null.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotParent {
    pub name: String,
    pub fork: String,
    pub r#ref: Option<String>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
}

/// 추적 원격 브랜치 — 원격에서 지워졌으면 이름만 있고 나머지는 null.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotUpstream {
    pub name: String,
    pub head: Option<String>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
}

/// 슬롯의 원격 정보 — `--with-remote` 로 부른 조회에서만 값이 있다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotRemote {
    pub url: String,
    pub upstream: Option<SlotUpstream>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotRow {
    pub slot: String,
    pub repo: String,
    pub state: String,
    pub session: Option<String>,
    pub alive: bool,
    pub role: String,
    pub task: Option<String>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub parent: Option<SlotParent>,
    pub children: Vec<String>,
    pub stashes: i64,
    pub dirty: bool,
    pub remote: Option<SlotRemote>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TaskTodo {
    pub id: i64,
    pub text: String,
    pub created: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TaskRow {
    pub name: String,
    pub prefix: Option<String>,
    pub alive: bool,
    pub started: Option<String>,
    pub slots: Vec<String>,
    pub todos: Vec<TaskTodo>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct LintItem {
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BoardSection {
    /// 엔진 JSON 순서를 지킨다(`serde_json` 의 `preserve_order`). 보드 줄은 이 순서로 잇는다.
    pub counts: Map<String, Value>,
    pub lint: Vec<LintItem>,
    pub regression: Option<Map<String, Value>>,
    pub live_test: Option<Map<String, Value>>,
}

/// 등록 repo 한 행 (`api.ts` 의 `RepoRow`) — 화면은 이름만 쓴다(대여할 repo 고르기).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RepoRow {
    pub repo: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StatusDocument {
    pub schema: i64,
    pub engine_rev: String,
    pub pm_home: String,
    pub slots: Vec<SlotRow>,
    pub tasks: Vec<TaskRow>,
    pub repos: Vec<RepoRow>,
    pub board: Option<BoardSection>,
}

/// 사본 명령 하나의 산출 (`api.ts` 의 `CommandResult`) — 거부 문구는 엔진 원문이라 화면이 다시 쓰지 않는다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CommandResult {
    pub rc: i64,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectUpstream {
    pub upstream: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct UpstreamTag {
    pub tag: Option<String>,
    pub error: Option<BridgeError>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TagsResponse {
    pub projects: BTreeMap<String, ProjectUpstream>,
    pub upstreams: BTreeMap<String, UpstreamTag>,
}

/// 화면이 부르는 뒤쪽 이름과 인자 순서의 한 곳. 요청 본문은 `{"args": args()}` 다.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    ListProjects,
    Status { path: String, with_board: bool, with_adapters: bool, with_remote: bool },
    LatestTags,
    /// 그 사본의 `pm-config <argv…>` 한 번 (현황 탭 행 동작).
    Run { path: String, argv: Vec<String> },
}

impl Call {
    pub fn name(&self) -> &'static str {
        match self {
            Call::ListProjects => "list_projects",
            Call::Status { .. } => "status",
            Call::LatestTags => "latest_tags",
            Call::Run { .. } => "run",
        }
    }

    /// `status` 의 인자 순서는 `[path, with_board, with_adapters, with_remote]`, `run` 은 `[path, argv]` 다.
    pub fn args(&self) -> Value {
        match self {
            Call::ListProjects | Call::LatestTags => Value::Array(Vec::new()),
            Call::Status { path, with_board, with_adapters, with_remote } => {
                serde_json::json!([path, with_board, with_adapters, with_remote])
            }
            Call::Run { path, argv } => serde_json::json!([path, argv]),
        }
    }
}

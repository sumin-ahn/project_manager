//! 뒤쪽 호출 이름·인자와 응답 자료형 (`api.ts`). 화면이 쓰는 필드만 두고 모르는 필드는 무시한다.
//! 뒤쪽·엔진이 값이 없어도 null 로 늘 싣는 칸은 `Option::deserialize` 로 읽는다 — null 은 None 이고 키가 빠지면 읽기가
//! 실패한다(serde 는 그냥 둔 `Option` 칸의 빠진 키를 None 으로 채운다). 키가 실제로 빠지는 칸(`UpstreamTag`)만 그냥 둔다.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// 뒤쪽 오류 한 건. `kind` 는 뒤쪽의 종류 이름 그대로이고, 서버에 닿지 못한 호출은 화면이 `transport` 로 만든다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BridgeError {
    pub kind: String,
    pub message: String,
    pub stderr: String,
    #[serde(deserialize_with = "Option::deserialize")]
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

/// 부모 브랜치 — 부모 브랜치가 지워졌으면 `ref`·`ahead`·`behind` 가 null. `fork` 는 readonly 슬롯의 기준 기록에 커밋이
/// 없으면 null 이다(엔진 `_slot_parent_status` 가 `base.get("commit")` 을 싣는다. 옛 `set-base` 는 커밋 없이 기록했다).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotParent {
    pub name: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub fork: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub r#ref: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ahead: Option<i64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub behind: Option<i64>,
}

/// 추적 원격 브랜치 — 원격에서 지워졌으면 이름만 있고 나머지는 null.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotUpstream {
    pub name: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub head: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ahead: Option<i64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub behind: Option<i64>,
}

/// 슬롯의 원격 정보 — `--with-remote` 로 부른 조회에서만 값이 있다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotRemote {
    pub url: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub upstream: Option<SlotUpstream>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SlotRow {
    pub slot: String,
    pub repo: String,
    pub state: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub session: Option<String>,
    pub alive: bool,
    pub role: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub task: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub branch: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub head: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub parent: Option<SlotParent>,
    pub children: Vec<String>,
    pub stashes: i64,
    pub dirty: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub remote: Option<SlotRemote>,
    /// 슬롯에 따로 정한 검증 값 원문 — 없으면 None(저장소 값을 물려받는다).
    #[serde(deserialize_with = "Option::deserialize")]
    pub verify: Option<String>,
    pub verify_effective: VerifyEffective,
}

/// 슬롯 검증 값의 출처 — 엔진 `verify_rules` 의 층 이름 그대로다. 표에 없는 이름이 오면 문서 읽기가 실패한다.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VerifySource {
    Slot,
    Repo,
}

/// 슬롯에 적용되는 검증 값과 출처 — 값이 없으면 둘 다 None.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct VerifyEffective {
    #[serde(deserialize_with = "Option::deserialize")]
    pub value: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub source: Option<VerifySource>,
}

/// 슬롯 없는 보존 브랜치 (`api.ts` 의 `PreservedBranchRow`) — 슬롯 제거 때 삭제 판정이 남긴 브랜치.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PreservedBranchRow {
    pub repo: String,
    pub name: String,
    /// 보존 직전 이 브랜치를 쓰던 슬롯.
    pub slot: String,
    /// 보존 시각 (UTC ISO).
    pub preserved_at: String,
    /// 삭제 판정 사유 코드 (엔진 `BRANCH_REASON_*` 값 그대로).
    pub reason: String,
    /// 부모 브랜치 이름 — 부모 기록이 없으면 None.
    #[serde(deserialize_with = "Option::deserialize")]
    pub parent: Option<String>,
    /// 부모에 합쳐지지 않은 커밋 수 — 부모 기록이 없거나 부모 브랜치가 지워졌으면 None.
    #[serde(deserialize_with = "Option::deserialize")]
    pub unmerged: Option<i64>,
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
    #[serde(deserialize_with = "Option::deserialize")]
    pub prefix: Option<String>,
    pub alive: bool,
    #[serde(deserialize_with = "Option::deserialize")]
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
    #[serde(deserialize_with = "Option::deserialize")]
    pub regression: Option<Map<String, Value>>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub live_test: Option<Map<String, Value>>,
}

/// 등록 repo 한 행 (`api.ts` 의 `RepoRow`) — 대여할 repo 고르기와 구성 탭 repo 표. 화면이 쓰지 않는 칸(prefix,
/// area_owner)은 읽지 않는다. 빈 칸은 엔진이 null 로 싣는다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RepoRow {
    pub repo: String,
    /// 등록된 원격 주소.
    #[serde(deserialize_with = "Option::deserialize")]
    pub git: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub base: Option<String>,
    /// 보호 브랜치 칸 원문 — 비어 있으면 엔진 기본값(main, master, develop)을 쓴다.
    #[serde(deserialize_with = "Option::deserialize")]
    pub protected: Option<String>,
    /// 검증 값 원문(`none`·`command: …`) — 정하지 않았으면 None.
    #[serde(deserialize_with = "Option::deserialize")]
    pub verify: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StatusDocument {
    pub schema: i64,
    pub engine_rev: String,
    pub pm_home: String,
    pub slots: Vec<SlotRow>,
    pub preserved_branches: Vec<PreservedBranchRow>,
    pub tasks: Vec<TaskRow>,
    pub repos: Vec<RepoRow>,
    /// 설치된 하네스 이름.
    pub harnesses: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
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
    #[serde(deserialize_with = "Option::deserialize")]
    pub upstream: Option<String>,
}

/// upstream 하나의 조회 결과 — 뒤쪽은 `{"tag": …}` 또는 `{"error": {…}}` 하나만 싣는다(다른 키는 빠진다).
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
    /// 그 사본의 `pm-config <argv…>` 한 번 (현황 탭 행 동작, 구성 탭).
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

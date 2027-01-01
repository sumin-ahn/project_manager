//! 뒤쪽 호출 이름·인자와 응답 자료형 (`api.ts`). 화면이 쓰는 필드만 두고 모르는 필드는 무시한다.
//! 뒤쪽·엔진이 값이 없어도 null 로 늘 싣는 칸은 `Option::deserialize` 로 읽는다 — null 은 None 이고 키가 빠지면 읽기가
//! 실패한다(serde 는 그냥 둔 `Option` 칸의 빠진 키를 None 으로 채운다). 키가 실제로 빠지는 칸(`ConfFetch`)만 그냥 둔다.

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

/// 오류 글의 자세한 쪽 — 표준 오류가 있으면 그것, 없으면 메시지 (`stderr || message`).
pub fn error_detail(error: &BridgeError) -> String {
    if error.stderr.is_empty() { error.message.clone() } else { error.stderr.clone() }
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
    /// 그 홈의 맞춘 판 기록과 이 PC 의 pm 을 견준 상태(엔진이 늘 싣는다, T-1181·T-1182).
    pub sync: SyncSection,
    pub pm_home: String,
    pub slots: Vec<SlotRow>,
    pub preserved_branches: Vec<PreservedBranchRow>,
    pub tasks: Vec<TaskRow>,
    pub repos: Vec<RepoRow>,
    /// 설치된 하네스 이름.
    pub harnesses: Vec<String>,
    /// 설정 완전성 판정(설정 탭의 배너·배지·압축 한도 기록).
    pub conf: ConfSection,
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

/// 설정 완전성 네 목록과 압축 한도 기록 (`api.ts` 의 `ConfSection`). `missing_for_latest` 는 소스가 해소된 조회에서만 목록이고
/// 가벼운 절·무거운 절에서는 null(모름)이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfSection {
    /// 하네스 이름 → 기록. 엔진은 아는 하네스 셋을 늘 싣는다.
    pub ctx_budget: BTreeMap<String, CtxBudget>,
    pub missing_required: Vec<String>,
    pub unknown: Vec<String>,
    pub nonstandard: Vec<NonstandardKey>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub missing_for_latest: Option<Vec<String>>,
}

/// 기본값과 다른 값이 적힌 키. 화면은 키만 쓴다([기본값으로] 단추 자리).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct NonstandardKey {
    pub key: String,
}

/// 압축 한도 기록 한 도구 (`harness_ctx.ctx_budget_status`) — 기록과 설정 파일을 읽었으면 ok, 아니면 그 사유. 표에 없는
/// `status` 가 오면 문서 읽기가 실패한다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum CtxBudget {
    Ok {
        models: Vec<String>,
        /// 모델 가용 한도.
        #[serde(rename = "C")]
        c: i64,
        /// 적용 한도.
        #[serde(rename = "E")]
        e: i64,
        /// 압축 지점.
        #[serde(rename = "P")]
        p: i64,
        /// 지금 기록 값이 처음 쓰인 시각(ISO).
        applied_at: String,
        basis_text: String,
        settings_mismatch: Vec<CtxBudgetMismatch>,
    },
    Error { reason: String },
}

/// 설정 파일 값이 이 PC 기록 값과 다른 경로 하나 — `file` 은 설정 파일 값 그대로(키가 없으면 null), `record` 는 기록 값.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CtxBudgetMismatch {
    pub path: String,
    pub file: Value,
    pub record: Value,
}

/// 키 레지스트리 (`pm local-conf --keys --json`, schema 7). 화면이 쓰는 칸만 읽는다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfKeysDocument {
    /// 절 순서.
    pub groups: Vec<String>,
    /// 절 이름의 사람 말.
    pub group_labels: BTreeMap<String, String>,
    /// 한 줄로 묶는 세트 이름 → 줄 이름.
    pub units: BTreeMap<String, String>,
    /// 세트 칸 접미사 → 칸 이름.
    pub unit_fields: BTreeMap<String, String>,
    /// 절의 머리에 보일 글(글이 없는 절은 키가 없다).
    pub group_notes: BTreeMap<String, Vec<String>>,
    pub keys: Vec<ConfKeyRow>,
}

/// 레지스트리 한 행의 종류 — 실명 키 또는 패턴 키군. 표에 없는 종류가 오면 문서 읽기가 실패한다.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConfKeyKind {
    Key,
    Pattern,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfKeyRow {
    pub key: String,
    pub group: String,
    pub label: String,
    pub description: String,
    /// 군 안에서 행마다 갈리는 이름(갈리지 않는 군은 빈 표).
    pub unit_labels: BTreeMap<String, String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub default: Option<String>,
    /// 안 채웠을 때 일어나는 일 한 문장 — 기본값이 있으면 None.
    #[serde(deserialize_with = "Option::deserialize")]
    pub unset: Option<String>,
    pub required: bool,
    pub kind: ConfKeyKind,
    #[serde(deserialize_with = "Option::deserialize")]
    pub choices: Option<ConfChoices>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub recommended: Option<String>,
    /// 패턴 키군의 전개된 실명(실명 키는 None).
    #[serde(deserialize_with = "Option::deserialize")]
    pub members: Option<Vec<ConfKeyMember>>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub unit: Option<String>,
}

/// 패턴 키군에서 전개된 실명 한 행.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfKeyMember {
    pub key: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub default: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub unset: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub choices: Option<ConfChoices>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub recommended: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub unit: Option<String>,
    /// 이 행이 비었을 때 값을 물려주는 세트(모듈의 행에만 있다).
    #[serde(deserialize_with = "Option::deserialize")]
    pub inherits: Option<String>,
}

/// 그 키에 고를 수 있는 값 — `values` 는 버킷 표(`depends_on` 이 없으면 `""` 한 칸, 있으면 그 키의 값이 버킷 이름).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfChoices {
    #[serde(deserialize_with = "Option::deserialize")]
    pub depends_on: Option<String>,
    pub values: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub fetch: Option<ConfFetch>,
    pub free_text: bool,
}

/// 모델 목록 조회 — `value` 는 조회할 하네스가 키에 박힌 군, `variants_of` 는 모델별 변형을 고를 모델 키. 둘은 그 경우에만
/// 키가 있다(엔진이 키째 뺀다).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfFetch {
    pub value: Option<String>,
    pub variants_of: Option<String>,
}

/// local.conf 값 — 키 순서는 파일 순서다(그 밖의 키 절의 행 순서). 값이 글이 아니면 문서 읽기가 실패한다.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(try_from = "Map<String, Value>")]
pub struct ConfValues(Vec<(String, String)>);

impl ConfValues {
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        Self(pairs)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(name, _)| name.as_str())
    }
}

impl TryFrom<Map<String, Value>> for ConfValues {
    type Error = String;

    fn try_from(map: Map<String, Value>) -> Result<Self, String> {
        map.into_iter()
            .map(|(key, value)| match value {
                Value::String(text) => Ok((key, text)),
                other => Err(format!("설정 값 {key} 가 글이 아니다: {other}")),
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Self)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfValuesDocument {
    pub values: ConfValues,
}

/// 저장 결과 — `applied` 는 하네스 설정 파일·렌더 산출물에 반영한 줄(그 밖의 저장은 빈 목록).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConfSaveResult {
    pub applied: Vec<String>,
}

/// 모델 목록 — `variants` 는 모델별 변형(추론 강도) 목록이고 그것을 내는 원천만 채운다(나머지는 null).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct DelegateModelsDocument {
    pub models: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub variants: Option<BTreeMap<String, Vec<String>>>,
}

/// 어댑터 기능 표 한 행의 판정 — 엔진 어휘 넷뿐이다(`adapter_report.ADAPTER_FEATURE_*`). 표에 없는 값이면 문서 읽기가 실패한다.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FeatureVerdict {
    Same,
    Missing,
    Differs,
    Retired,
}

/// 기능 표의 값 요약 — 엔진 `_feature_value_summary` 가 내는 JSON 스칼라(모음은 원소 수). 모음·객체가 오면 문서 읽기가 실패한다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum FeatureValue {
    Flag(bool),
    Number(serde_json::Number),
    Text(String),
}

/// 기능 표 한 행 — `project`·`latest` 는 표시용 요약이고 그쪽에 없으면 null 이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AdapterFeature {
    pub name: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub project: Option<FeatureValue>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub latest: Option<FeatureValue>,
    pub verdict: FeatureVerdict,
}

/// 채널의 동기 방식 — 엔진이 덮는 파일(managed)과 보고만 하는 파일(report). 표에 없는 값이면 문서 읽기가 실패한다.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AdapterMode {
    Managed,
    Report,
}

/// 설치 기준과 현재 파일 사이의 줄 수 — 잴 기준이 없으면 둘 다 null 이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct DiffLines {
    #[serde(deserialize_with = "Option::deserialize")]
    pub added: Option<i64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub removed: Option<i64>,
}

/// 채널 있는 어댑터 파일 한 행. `status` 가 null 이면 선언된 대상인데 파일이 없다(나머지 판정 칸도 null·빈 값이다).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ChannelFile {
    pub path: String,
    pub harness: String,
    pub mode: AdapterMode,
    #[serde(deserialize_with = "Option::deserialize")]
    pub status: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub template_rev: Option<String>,
    pub diff_lines: DiffLines,
    /// 설치 기준 → 현재 파일. 기준을 찾지 못하면 null 이다(빈 글은 차이 없음).
    #[serde(deserialize_with = "Option::deserialize")]
    pub diff_vs_baseline: Option<String>,
    /// 현재 파일 → 최신 template.
    pub diff_vs_latest: String,
    pub features: Vec<AdapterFeature>,
    pub distance: i64,
}

/// 채널 없는 인스턴스 소유 문서 한 행(`CLAUDE.md`·`AGENTS.md`) — 검사 대상이 아니라 소유와 상태만 싣는다. `ownership` 은
/// 그리지 않지만 이 모양의 표지라 읽는다(`mode` 가 빠진 채널 행이 이 모양으로 읽히지 않게 한다).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct InstanceFile {
    pub path: String,
    pub ownership: String,
    pub status: String,
}

/// 어댑터 파일 한 행의 두 모양. 엔진은 채널 없는 문서에 `mode` 키를 싣지 않으므로 그 키로 가른다(`api.ts` 의 `"mode" in file`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(try_from = "Map<String, Value>")]
pub enum AdapterFile {
    Channel(ChannelFile),
    Instance(InstanceFile),
}

impl AdapterFile {
    pub fn path(&self) -> &str {
        match self {
            AdapterFile::Channel(file) => &file.path,
            AdapterFile::Instance(file) => &file.path,
        }
    }
}

impl TryFrom<Map<String, Value>> for AdapterFile {
    type Error = serde_json::Error;

    fn try_from(map: Map<String, Value>) -> Result<Self, Self::Error> {
        let channel = map.contains_key("mode");
        let value = Value::Object(map);
        if channel {
            serde_json::from_value(value).map(AdapterFile::Channel)
        } else {
            serde_json::from_value(value).map(AdapterFile::Instance)
        }
    }
}

/// 어댑터 절 응답 (`adapters`) — 엔진 `status --json --with-adapters` 의 `adapters` 절과 같은 호출의 `conf` 절. 소스가 해소된
/// 호출이라 `conf.missing_for_latest` 가 목록으로 오는 자리다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AdapterResponse {
    pub source: String,
    pub files: Vec<AdapterFile>,
    pub conf: ConfSection,
}

/// 전체 보기 응답 (`adapter_matrix`) — 등록 프로젝트마다 어댑터 절 응답 또는 그 프로젝트의 오류. 순서는 등록부 순서다.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(try_from = "Map<String, Value>")]
pub struct AdapterMatrixDocument(Vec<(String, Reply<AdapterResponse>)>);

impl AdapterMatrixDocument {
    pub fn new(entries: Vec<(String, Reply<AdapterResponse>)>) -> Self {
        Self(entries)
    }

    pub fn entries(&self) -> &[(String, Reply<AdapterResponse>)] {
        &self.0
    }
}

impl TryFrom<Map<String, Value>> for AdapterMatrixDocument {
    type Error = serde_json::Error;

    fn try_from(map: Map<String, Value>) -> Result<Self, Self::Error> {
        map.into_iter()
            .map(|(path, value)| serde_json::from_value(value).map(|reply| (path, reply)))
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
}

/// 고치는 중인 값 — 키 순서는 처음 고친 순서이고(JS 객체와 같다) None 은 저장할 때 그 줄을 지운다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits(Vec<(String, Option<String>)>);

impl Edits {
    /// 그 키를 고쳤으면 고친 값(None 은 지움).
    pub fn get(&self, key: &str) -> Option<&Option<String>> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    /// 있던 키는 그 자리에서 값만 바꾸고, 없던 키는 끝에 붙인다.
    pub fn set(&mut self, key: &str, value: Option<String>) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    /// 그 키를 뺀다. 나머지 순서는 그대로다.
    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(name, _)| name != key);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value.as_deref()))
    }

    /// `conf_save` 인자 꼴 — 고친 순서의 JSON 객체(지움은 null).
    pub fn to_json(&self) -> Value {
        Value::Object(self.0.iter().map(|(name, value)| {
            (name.clone(), value.clone().map(Value::String).unwrap_or(Value::Null))
        }).collect())
    }
}

/// 새 프로젝트 대화가 미리 채울 값 (`apply_defaults`) — 하네스 이름 목록.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ApplyDefaults {
    pub harnesses: Vec<String>,
}

/// 새 프로젝트 적용의 단계 하나 — 이름은 import·init·register 이고 rc·출력은 엔진 원문이다(등록 단계는 관리자가 낸 한 줄).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ApplyStep {
    pub name: String,
    pub rc: i64,
    pub stdout: String,
    pub stderr: String,
}

/// 적용 결과 — 중간에 실패해도 그때까지의 단계가 실려 온다. `path` 는 성공일 때만 등록한 경로이고 아니면 null 이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ApplyResult {
    pub steps: Vec<ApplyStep>,
    pub ok: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub path: Option<String>,
}

/// 적용 거부·실패 — 부르기 전 거부(폴더 없음, 승인 값 불일치)는 `steps` 키가 없고, 띄우기 실패·시간 초과는
/// 그때까지의 단계를 싣는다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ApplyFailure {
    pub error: BridgeError,
    #[serde(default)]
    pub steps: Vec<ApplyStep>,
}

/// `apply_new` 응답의 두 모양.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ApplyReply {
    Failed(ApplyFailure),
    Done(ApplyResult),
}

impl ApplyReply {
    pub fn into_result(self) -> Result<ApplyResult, ApplyFailure> {
        match self {
            ApplyReply::Done(result) => Ok(result),
            ApplyReply::Failed(failure) => Err(failure),
        }
    }
}

/// 창의 폴더 고르기 (`pick_folder`) — 취소하면 null.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PickedFolder {
    #[serde(deserialize_with = "Option::deserialize")]
    pub path: Option<String>,
}

/// 새 프로젝트 적용의 인자 일곱 (`apply_new`). `prefix_ack` 는 확인 대화가 돌려준 값이다(prefix 가 없으면 빈 글).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewProject {
    pub dest: String,
    pub harness: String,
    pub name: String,
    pub prefix: String,
    pub area: String,
    pub owner: String,
    pub prefix_ack: String,
}

/// 그 홈의 실행 파일 정체 — 판(`vX.Y.Z`)과 커밋(40자).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct EngineVersion {
    pub version: String,
    pub commit: String,
}

/// 맞춘 판 기록과 이 PC 의 pm 의 갈래 — 엔진의 `state` 글 그대로(모르는 값은 읽기 실패다).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SyncState {
    /// 같은 판.
    Same,
    /// 기록이 옛 판이다(다음 맞춤 갈래 명령이 맞춘다).
    Behind,
    /// 기록이 새 판이다(이 PC 의 pm 이 옛 판, pm update 로 올린다).
    Ahead,
}

/// 현황 문서의 `sync` 절 — 갈래, 맞춘 판 기록, 이 PC 의 pm.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SyncSection {
    pub state: SyncState,
    pub recorded: EngineVersion,
    pub running: EngineVersion,
}

/// 받는 곳의 최신 판과 견준 갈래 — 엔진의 `state` 글 그대로(모르는 값은 읽기 실패다).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CheckState {
    Same,
    Newer,
    Older,
    NoRelease,
}

/// 새 판 확인 문서의 받은 꼴 — 다섯 키를 엔진이 늘 싣는다. `latest` 는 `no-release` 에서만 null 이다.
#[derive(Deserialize)]
struct UpdateCheckWire {
    schema: i64,
    state: CheckState,
    release: String,
    current: EngineVersion,
    #[serde(deserialize_with = "Option::deserialize")]
    latest: Option<EngineVersion>,
}

/// 견준 결과 — 받는 곳이 없거나, 최신 정체와 그 갈래.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckOutcome {
    NoRelease,
    Same(EngineVersion),
    Newer(EngineVersion),
    Older(EngineVersion),
}

/// 새 판 확인 문서 (`pm update --check --json`, T-1167). `state` 와 `latest` 가 어긋나면(`no-release` 인데 최신이 있음, 그 밖인데
/// 최신이 null) 읽기 실패다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(try_from = "UpdateCheckWire")]
pub struct UpdateCheckDocument {
    pub schema: i64,
    /// 판 고정의 받는 곳(빈 글이면 개발 판 고정).
    pub release: String,
    pub current: EngineVersion,
    pub outcome: CheckOutcome,
}

impl TryFrom<UpdateCheckWire> for UpdateCheckDocument {
    type Error = String;

    fn try_from(wire: UpdateCheckWire) -> Result<Self, String> {
        let outcome = match (wire.state, wire.latest) {
            (CheckState::NoRelease, None) => CheckOutcome::NoRelease,
            (CheckState::Same, Some(latest)) => CheckOutcome::Same(latest),
            (CheckState::Newer, Some(latest)) => CheckOutcome::Newer(latest),
            (CheckState::Older, Some(latest)) => CheckOutcome::Older(latest),
            (state, latest) => return Err(format!("state {state:?} 와 latest {latest:?} 가 어긋난다")),
        };
        Ok(UpdateCheckDocument { schema: wire.schema, release: wire.release, current: wire.current, outcome })
    }
}

/// 화면이 부르는 뒤쪽 이름과 인자 순서의 한 곳. 요청 본문은 `{"args": args()}` 다.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    ListProjects,
    Status { path: String, with_board: bool, with_adapters: bool, with_remote: bool },
    /// 그 사본의 `pm <argv…>` 한 번 (현황 탭 행 동작, 티켓, 세션 표, 구성 탭, 이름 바꾸기 창).
    Run { path: String, argv: Vec<String> },
    /// 그 홈의 세션 목록 (`pm session list --json`).
    SessionList { path: String },
    /// 그 홈의 티켓 목록 (`pm board list --all --json`). `ended` 면 끝나고 버린 것까지다.
    TicketList { path: String, ended: bool },
    /// 티켓 하나 (`pm board show <번호> --json`). `links` 면 적은 곳도 읽는다.
    TicketShow { path: String, id: String, links: bool },
    /// 고치는 명령과 이름 바꾸기의 미리보기 (`argv` 의 명령에 `--dry-run --json`). 아무것도 바꾸지 않는다.
    Preview { path: String, argv: Vec<String> },
    /// 그 사본의 키 레지스트리 (`pm local-conf --keys --json`).
    ConfKeys { path: String },
    /// 그 사본의 local.conf 값.
    ConfValues { path: String },
    /// 바뀐 키만 저장한다(`pm config apply --json --set 키=값 …`). 값이 None 인 키는 그 줄을 지운다.
    ConfSave { path: String, updates: Edits },
    /// 레지스트리 기본값으로 되돌린다.
    ConfReset { path: String, key: String },
    /// 그 하네스의 모델 목록 (`pm config delegate models --harness <h> --json`).
    DelegateModels { path: String, harness: String },
    /// 원본 위치 전환 (`pm config upstream set -- <값>`, 값 판정과 받아올 수 있는지는 그 홈의 pm 이 한다).
    UpstreamSet { path: String, value: String },
    /// 그 홈의 갱신 미리 보기 (`pm update --dry-run`).
    UpdatePreview { path: String },
    /// 그 홈의 갱신 (`pm update` 한 번).
    UpdateApply { path: String },
    /// 그 홈의 새 판 확인 (`pm update --check --json`).
    UpdateCheck { path: String },
    /// 어댑터 파일 판정과 같은 호출의 설정 판정 (`status --json --with-adapters`).
    Adapters { path: String },
    /// 상류 값 수용 (`pm config sync-adapter-config --accept <경로>`).
    AdapterAccept { path: String, relpath: String },
    /// 등록 프로젝트 전부의 어댑터 판정.
    AdapterMatrix,
    /// 등록부에 PM 홈 하나를 더한다(뒤쪽이 경로를 풀어 적고 목록을 돌려준다).
    AddProject { path: String },
    /// 등록을 해제한다(프로젝트 폴더는 건드리지 않는다).
    RemoveProject { path: String },
    /// 창의 OS 폴더 고르기(브라우저 손님은 뒤쪽이 거절한다).
    PickFolder,
    /// 새 프로젝트 대화의 기본값.
    ApplyDefaults,
    /// 새 프로젝트 적용 — 관리자 옆 pm 의 `import --new` → 새 홈 pm 의 `config init` → 등록.
    ApplyNew(NewProject),
}

impl Call {
    pub fn name(&self) -> &'static str {
        match self {
            Call::ListProjects => "list_projects",
            Call::Status { .. } => "status",
            Call::Run { .. } => "run",
            Call::SessionList { .. } => "session_list",
            Call::TicketList { .. } => "ticket_list",
            Call::TicketShow { .. } => "ticket_show",
            Call::Preview { .. } => "preview",
            Call::ConfKeys { .. } => "conf_keys",
            Call::ConfValues { .. } => "conf_values",
            Call::ConfSave { .. } => "conf_save",
            Call::ConfReset { .. } => "conf_reset",
            Call::DelegateModels { .. } => "delegate_models",
            Call::UpstreamSet { .. } => "upstream_set",
            Call::UpdatePreview { .. } => "update_preview",
            Call::UpdateApply { .. } => "update_apply",
            Call::UpdateCheck { .. } => "update_check",
            Call::Adapters { .. } => "adapters",
            Call::AdapterAccept { .. } => "adapter_accept",
            Call::AdapterMatrix => "adapter_matrix",
            Call::AddProject { .. } => "add_project",
            Call::RemoveProject { .. } => "remove_project",
            Call::PickFolder => "pick_folder",
            Call::ApplyDefaults => "apply_defaults",
            Call::ApplyNew(_) => "apply_new",
        }
    }

    /// `status` 의 인자 순서는 `[path, with_board, with_adapters, with_remote]`, `run` 과 `preview` 는 `[path, argv]`, `ticket_list` 는 `[path, ended]`, `ticket_show` 는 `[path, id, links]`, `conf_save` 는
    /// `[path, {키: 값 또는 null}]`(키 순서는 고친 순서), 나머지 설정 호출은 `[path, 글 하나]` 또는 `[path]` 다.
    pub fn args(&self) -> Value {
        match self {
            Call::ListProjects | Call::AdapterMatrix | Call::PickFolder | Call::ApplyDefaults => {
                Value::Array(Vec::new())
            }
            Call::AddProject { path } | Call::RemoveProject { path } => serde_json::json!([path]),
            Call::ApplyNew(new) => serde_json::json!([new.dest, new.harness, new.name, new.prefix, new.area, new.owner,
                                                      new.prefix_ack]),
            Call::Status { path, with_board, with_adapters, with_remote } => {
                serde_json::json!([path, with_board, with_adapters, with_remote])
            }
            Call::Run { path, argv } | Call::Preview { path, argv } => serde_json::json!([path, argv]),
            Call::TicketList { path, ended } => serde_json::json!([path, ended]),
            Call::TicketShow { path, id, links } => serde_json::json!([path, id, links]),
            Call::SessionList { path } | Call::ConfKeys { path } | Call::ConfValues { path } | Call::UpdatePreview { path } | Call::UpdateApply { path }
            | Call::UpdateCheck { path } | Call::Adapters { path } => serde_json::json!([path]),
            Call::ConfSave { path, updates } => serde_json::json!([path, updates.to_json()]),
            Call::ConfReset { path, key } => serde_json::json!([path, key]),
            Call::DelegateModels { path, harness } => serde_json::json!([path, harness]),
            Call::UpstreamSet { path, value } => serde_json::json!([path, value]),
            Call::AdapterAccept { path, relpath } => serde_json::json!([path, relpath]),
        }
    }
}

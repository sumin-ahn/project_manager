//! 부트스트랩 보고의 Markdown·JSON, 정체성 절, 다른 창·강제 인계·보관 글, lint 결과와 막힘 경고 (Python `cli/bootstrap_report.py`
//! 와 `cli/bootstrap.py` 의 거절 글).
//!
//! 모은 값(`Report`)을 받아 글만 만든다. 명령 표기는 `pm <명령>` 이다(5단계 P4). 앞 티켓 공용 글(검증 절의 정하는 명령, main-참조
//! 해소 줄)은 그 함수의 글 그대로다. 훅 판 거절 줄(7단계)은 옮기지 않는다.

use crate::bootstrap_card::{chain_policy, command_card_markdown, environment_line, POLICY_BASIS};
use crate::bootstrap_rules::{
    bounded_warning_with_details, is_blocking_lint_line, lint_issue_lines, parse_lint_counts, LINT_REPRESENTATIVE_LIMIT,
};
use crate::exit::EngineError;
use crate::git_freshness::{format_freshness, Scope};
use crate::verify_rules::set_commands;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines};
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

/// 차수를 모를 때의 머리 표.
const SESSION_LABEL_PLACEHOLDER: &str = "PM <?>차";
/// 카운트 줄에서 앞세우는 상태.
const COUNTS_LEADING_STATUSES: [&str; 1] = ["done"];
/// 다른 창·강제 인계 글의 재료 목록에서 보이는 항목 수.
pub const HANDOVER_MAX_ITEMS: usize = 5;
/// 정체성 절 머리(끝 공백 하나까지 Python 과 같다).
pub const TASK_IDENTITY_HEADER: &str = "### task identity surface ";
const TASK_PM_STATE_POINTER_LABEL: &str = "pm_state (이 task·서술)";
/// lint 막힘 경고 끝 줄.
const LINT_OPT_IN: &str = "전체 진단(opt-in): `pm board lint --blocking`";

// ── 모은 값 ──────────────────────────────────────────────────────────────

/// board 조회 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardSummary {
    /// 상태별 수(`STATUS_DIRS` 차례).
    pub counts: Vec<(&'static str, u64)>,
    pub counts_scope: String,
    pub open_tickets: Vec<String>,
    /// `lint_result` 의 글.
    pub lint: String,
}

/// 슬롯 하나의 최근 기록(JSON `record`).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordView {
    pub state: &'static str,
    pub rc: JValue,
    pub reason: Option<String>,
}

/// 검증 절의 보유 슬롯 행.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifySlot {
    pub slot: String,
    pub repo: String,
    pub value: Option<String>,
    pub source: Option<&'static str>,
    pub record: Option<RecordView>,
    /// `verify_state_text` 의 글.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VerifySummary {
    pub unset_repos: Vec<String>,
    pub slots: Vec<VerifySlot>,
}

/// 최신 맞추기 범위 하나(Python `scope` dict).
#[derive(Debug, Clone, PartialEq)]
pub struct FreshnessScope {
    pub label: String,
    pub dir: String,
    pub fetched: bool,
    pub branch: Option<String>,
    pub detached: bool,
    pub dirty: bool,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub pulled: bool,
    pub note: Option<String>,
    pub state: &'static str,
    /// PM 홈 범위만 칸이 있다(Some). 값 None 은 board 폴더가 git 이 아닌 홈이다.
    pub board_sync: Option<Option<Box<FreshnessScope>>>,
}

impl FreshnessScope {
    /// 판정 함수가 읽는 값.
    pub fn judged(&self) -> Scope {
        Scope {
            fetched: self.fetched,
            detached: self.detached,
            dirty: Some(self.dirty),
            ahead: self.ahead,
            behind: self.behind,
            note: self.note.clone(),
        }
    }
}

/// board 폴더의 HEAD·dirty·ahead/behind.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardGit {
    pub head: String,
    pub dirty: bool,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
}

/// Git 절.
#[derive(Debug, Clone, PartialEq)]
pub struct GitSummary {
    pub branch: String,
    pub commits: Vec<(String, String)>,
    pub no_commits: bool,
    pub working_tree: String,
    pub task_cwd_slot: Option<String>,
    pub task_workspace_count: usize,
    pub board_git: Option<BoardGit>,
    pub freshness: Vec<FreshnessScope>,
    pub user_continuity: Option<String>,
}

/// 자기 task 의 마지막 handoff 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntryView {
    pub date: String,
    pub kind: String,
    pub title: String,
    pub body: String,
}

/// 차수·pm_state·할 일.
#[derive(Debug, Clone, PartialEq)]
pub struct HandoffContext {
    pub session_num: Option<u64>,
    pub session_stale: bool,
    pub state_session_num: Option<u64>,
    /// 할 일 문서의 항목(JSON 그대로)과 그 줄 글.
    pub todos: Vec<JValue>,
    pub todo_lines: Vec<String>,
    pub state_path: String,
}

/// 다른 활성 PM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardOthers {
    /// 대시보드 절 `(task, 본문)`.
    Dashboard(Vec<(String, String)>),
    /// 대여 목록 `(task, slot)`.
    Lease(Vec<(String, String)>),
}

/// 정체성 절의 슬롯 행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRow {
    pub slot: String,
    pub repo: String,
    pub branch: String,
    pub head: String,
    pub dirty: bool,
    pub record_live: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskAction {
    Created,
    Resumed,
}

impl TaskAction {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskAction::Created => "created",
            TaskAction::Resumed => "resumed",
        }
    }

    fn label(self) -> &'static str {
        match self {
            TaskAction::Created => "신규 task",
            TaskAction::Resumed => "재개(resume)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskInfo {
    pub name: String,
    pub prefix: Option<String>,
    pub action: TaskAction,
    pub started: String,
    /// `posix_path_text` 의 pm_state 경로.
    pub pm_state_path: String,
    pub slot_set: Vec<SlotRow>,
}

/// 보고 한 벌에 드는 값.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// 머리 시각(`YYYY-MM-DD HH:MM KST`).
    pub timestamp: String,
    pub os_label: String,
    pub board: BoardSummary,
    pub verify: VerifySummary,
    pub git: GitSummary,
    pub log_entry: Option<LogEntryView>,
    pub handoff: HandoffContext,
    pub dashboard_others: Option<DashboardOthers>,
    pub task: TaskInfo,
    /// 카드의 스킬 표기와 codex 절.
    pub skill_prefix: String,
    pub codex: bool,
}

/// 다른 창·강제 인계 글의 재료(읽기만 한 값).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Handover {
    pub claimed: Vec<String>,
    pub delegate_runs: Vec<String>,
    pub pm_state: String,
    pub last_log: Option<String>,
    pub slots: Vec<String>,
}

// ── 경로 표기 ────────────────────────────────────────────────────────────

/// Python `_display_path_text` — `PurePath.as_posix()`. Windows 는 `\` 를 `/` 로, 그 밖은 그대로다. UTF-8 아닌 경로는 손실 변환이다.
pub fn posix_path_text(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text
    }
}

// ── lint ─────────────────────────────────────────────────────────────────

fn lint_clean_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*✓\s*no lint issues\s*$").expect("상수 정규식"))
}

fn unreadable_lint() -> EngineError {
    EngineError::new("실행 오류", "board lint 출력을 읽지 못했다")
}

/// Python `parse_lint_result` 앞에 해석 확인을 둔다 — 머리·issue 줄·clean 줄 어느 신호도 없으면 엔진 오류(Python 은
/// `check error (unparsed)` 로 계속한다, D8). clean 줄이 있거나 issue 줄이 없으면 `clean`, 아니면 `N warnings`.
pub fn lint_result(lint_output: &str) -> Result<String, EngineError> {
    parse_lint_counts(lint_output)?.ok_or_else(unreadable_lint)?;
    if py_splitlines(lint_output, false).iter().any(|line| lint_clean_re().is_match(line)) {
        return Ok("clean".into());
    }
    Ok(match lint_issue_lines(lint_output).len() {
        0 => "clean".into(),
        count => format!("{count} warnings"),
    })
}

/// Python `format_blocking_lint_warning` 의 요약 갈래 — 총계·차단 수와 대표 항목(차단 줄 먼저, 셋까지), 줄·전체 바이트 상한.
pub fn blocking_lint_warning(lint_output: &str) -> Result<String, EngineError> {
    let (total, blocking) = parse_lint_counts(lint_output)?.ok_or_else(unreadable_lint)?;
    let issues = lint_issue_lines(lint_output);
    let candidates: Vec<&str> = issues
        .iter()
        .filter(|line| is_blocking_lint_line(line))
        .chain(issues.iter().filter(|line| !is_blocking_lint_line(line)))
        .copied()
        .take(LINT_REPRESENTATIVE_LIMIT)
        .collect();
    Ok(bounded_warning_with_details(&candidates, |selected| {
        let mut lines = vec![
            format!("[경고] board lint 차단(blocking) 이슈 — 위 dump 는 정상 출력됨: 총계 {total}건 · blocking {blocking}건"),
            format!("대표 항목 {}건:", selected.len()),
        ];
        lines.extend(selected.iter().cloned());
        let omitted = total.saturating_sub(selected.len() as u64);
        if omitted > 0 {
            lines.push(format!("  … 나머지 {omitted}건 생략"));
        }
        lines.push(LINT_OPT_IN.to_string());
        lines
    }))
}

// ── 머리·board·git 줄 ────────────────────────────────────────────────────

/// Python `_format_session_label`.
pub fn session_label(session_num: Option<u64>) -> String {
    session_num.map_or_else(|| SESSION_LABEL_PLACEHOLDER.to_string(), |num| format!("PM {num}차"))
}

/// Python `_format_stale_warning`.
pub fn stale_warning(handoff: &HandoffContext) -> Option<String> {
    handoff.session_stale.then(|| {
        format!(
            "⚠ pm_state stale (머신 간 미동기) — log 기준 PM {}차 우선 (pm_state 는 PM {}차)",
            optional_number(handoff.session_num),
            optional_number(handoff.state_session_num)
        )
    })
}

fn optional_number(value: Option<u64>) -> String {
    value.map_or_else(|| "None".to_string(), |num| num.to_string())
}

fn ordered_counts(counts: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
    let leading = counts.iter().filter(|(status, _)| COUNTS_LEADING_STATUSES.contains(status));
    let rest = counts.iter().filter(|(status, _)| !COUNTS_LEADING_STATUSES.contains(status));
    leading.chain(rest).copied().collect()
}

fn board_count_parts(counts: &[(&'static str, u64)], scope: &str, delimiter: &str) -> Vec<String> {
    ordered_counts(counts).into_iter().map(|(status, count)| format!("{status}{delimiter}{count} ({scope})")).collect()
}

/// Python `_format_board_counts_line`.
pub fn board_counts_line(counts: &[(&'static str, u64)], scope: &str) -> String {
    format!("- {}", board_count_parts(counts, scope, ": ").join(" / "))
}

/// Python `_format_board_git_freshness`.
pub fn board_git_line(board_git: &BoardGit) -> String {
    let mut parts = vec![format!("HEAD {}", board_git.head), (if board_git.dirty { "dirty" } else { "clean" }).to_string()];
    if let (Some(ahead), Some(behind)) = (board_git.ahead, board_git.behind) {
        parts.push(format!("{ahead} ahead / {behind} behind"));
    }
    parts.join(" · ")
}

/// Python `_format_verify_lines`.
fn verify_lines(verify: &VerifySummary) -> Vec<String> {
    let mut lines = vec!["### 검증 (실행하지 않음 · 최근 기록)".to_string()];
    for repo in &verify.unset_repos {
        lines.push(format!("- 저장소 {repo}: 정하지 않음. 정하는 명령: {}", set_commands(repo)));
    }
    for row in &verify.slots {
        lines.push(format!("- {}: {}", row.slot, row.text));
    }
    if lines.len() == 1 {
        lines.push("- 정하지 않은 저장소 없음 · 보유 슬롯 없음".to_string());
    }
    lines
}

/// Python `_build_markdown`(보고 절).
fn report_markdown(report: &Report) -> String {
    let board = &report.board;
    let git = &report.git;
    let handoff = &report.handoff;
    let task = &report.task.name;
    let mut lines = vec![
        format!("## {} 부트스트랩 ({})", session_label(handoff.session_num), report.timestamp),
        environment_line(&report.os_label),
    ];
    lines.extend(stale_warning(handoff));
    lines.extend(git.user_continuity.clone());
    lines.push(String::new());
    lines.push("### Board".into());
    lines.push(board_counts_line(&board.counts, &board.counts_scope));
    lines.push(format!("- lint: {}", board.lint));
    if board.open_tickets.is_empty() {
        lines.push("- open ticket (claim 가능): (없음)".into());
    } else {
        lines.push(format!("- open ticket (claim 가능): {}", board.open_tickets.join(", ")));
    }
    lines.push(String::new());
    lines.push("### Git".into());
    lines.push(format!("- branch: {}", git.branch));
    if git.no_commits {
        lines.push("- commit: (초기 커밋 없음 — fresh clone)".into());
    } else if let Some((sha, subject)) = git.commits.first() {
        lines.push(format!("- commit: {sha} {subject}"));
        lines.push("- 마지막 3 commit:".into());
        for (sha, subject) in git.commits.iter().take(3) {
            lines.push(format!("  - {sha} {subject}"));
        }
    }
    lines.push(format!("- working tree: {}", git.working_tree));
    match &git.task_cwd_slot {
        Some(slot) => lines.push(format!(
            "- task Git 대표 cwd: `{slot}` (보유 {}개 중 정렬 첫 슬롯 · freshness·검증은 전수)",
            git.task_workspace_count
        )),
        None => lines.push("- task 작업공간: 0개 — Git은 PM 홈 기준".into()),
    }
    for scope in &git.freshness {
        lines.push(format!("- freshness ({}): {}", scope.label, format_freshness(&scope.judged())));
        if let Some(Some(board_sync)) = &scope.board_sync {
            lines.push(format!("  - {}: {}", board_sync.label, format_freshness(&board_sync.judged())));
        }
    }
    if let Some(board_git) = &git.board_git {
        lines.push(format!("- board: {}", board_git_line(board_git)));
    }
    lines.push(String::new());
    lines.extend(verify_lines(&report.verify));
    lines.push(String::new());
    lines.push("### log/current.md 마지막 entry".into());
    match &report.log_entry {
        Some(entry) => {
            lines.push(format!("- date: {}", entry.date));
            lines.push(format!("- type: {}", entry.kind));
            lines.push(format!("- title: {}", entry.title));
            lines.push(String::new());
            lines.push("<details><summary>본문 (인계 컨텍스트)</summary>".into());
            lines.push(String::new());
            lines.push(entry.body.clone());
            lines.push(String::new());
            lines.push("</details>".into());
        }
        None => lines.push("- (log/current.md 없음 또는 entry 파싱 실패)".into()),
    }
    lines.push(String::new());
    lines.push("### 열린 todo".into());
    if handoff.todo_lines.is_empty() {
        lines.push(format!(
            "- 없음 — `pm config task todo add {task} <할 일 한 줄>` 로 등록한다 (등록 전에 파일을 고치면 쓰기 판정이 경고를 붙인다)."
        ));
    } else {
        lines.push(String::new());
        lines.extend(handoff.todo_lines.iter().map(|line| format!("- {line}")));
    }
    lines.push(String::new());
    if let Some(others) = &report.dashboard_others {
        lines.push("### 다른 활성 PM".into());
        match others {
            DashboardOthers::Dashboard(sections) => {
                lines.push("(수정형 대시보드 — 각 슬롯 자기 기록·상세는 log/current.md)".into());
                for (session, body) in sections {
                    lines.push(String::new());
                    lines.push(format!("**{session}**"));
                    if !body.is_empty() {
                        lines.push(body.clone());
                    }
                }
            }
            DashboardOthers::Lease(rows) => {
                lines.push("(대시보드 부재 — 현행 lease 목록으로 대체)".into());
                for (session, slot) in rows {
                    lines.push(format!("- `{session}` · `{slot}`"));
                }
            }
        }
        lines.push(String::new());
    }
    lines.push("### 권장 첫 turn".into());
    lines.push("PM 세션 시작합니다.".into());
    let summary = board_count_parts(&board.counts, &board.counts_scope, " ").join(" / ");
    lines.push(format!("- board: {summary}. lint {}.", board.lint));
    if !report.verify.unset_repos.is_empty() {
        lines.push(format!(
            "- 검증 방법을 정하지 않은 저장소: {} — 저장소를 보고 후보를 제안해 사용자와 정한다.",
            report.verify.unset_repos.join(", ")
        ));
    }
    lines.push(format!(
        "- (직전 세션 요약은 PM 손 — {} \"세션 식별\" 절 + log/current.md 마지막 handoff entry 참조)",
        report.task.pm_state_path
    ));
    lines.push("- 무엇부터 갈까요? (위 열린 todo + open ticket 목록 보고 옵션 제시)".into());
    lines.join("\n")
}

/// Python `_RECORD_LIVE_MARK`.
fn record_live_mark(state: &str) -> &str {
    match state {
        "ok" => "✓",
        "unrecorded" => "미기록",
        "unknown" => "미상",
        "diverged" => "⚠diverged",
        other => other,
    }
}

/// Python `_build_task_identity_markdown`.
pub fn task_identity_markdown(task: &TaskInfo) -> String {
    let name = &task.name;
    let prefix = task.prefix.as_deref().filter(|prefix| !prefix.is_empty()).map_or_else(|| "(없음)".to_string(), |p| format!("`{p}`"));
    let mut lines = vec![
        TASK_IDENTITY_HEADER.to_string(),
        format!("- 당신은 **task `{name}`** PM · prefix={prefix} · 상태={}.", task.action.label()),
        format!("- **prefix 상태 = {prefix}** (기본=없음) — 사용자와 확인. 변경은 `task prefix`."),
    ];
    if task.slot_set.is_empty() {
        lines.push(format!(
            "- 작업 슬롯: (없음) — 코드 작업(repo 파일 수정·커밋) 전에 `pm config alloc <repo> --task {name}` 으로 잡는다. 잡지 않은 슬롯에는 쓰지 않는다."
        ));
    } else {
        lines.push(format!("- 작업공간 (task {} 보유 {} — 전수 검증):", py_repr_str(name), task.slot_set.len()));
        for row in &task.slot_set {
            lines.push(format!(
                "    - {} · repo={} · branch={} · head={} · 기록↔live {} · {}",
                row.slot,
                row.repo,
                row.branch,
                row.head,
                record_live_mark(row.record_live),
                if row.dirty { "dirty" } else { "clean" }
            ));
        }
    }
    lines.push(format!("- {TASK_PM_STATE_POINTER_LABEL}: `{}`", task.pm_state_path));
    lines.join("\n")
}

/// Markdown 한 벌 — 보고, 빈 줄, 명령 카드, 빈 줄, 정체성 절(끝 줄바꿈 없음).
pub fn build_markdown(report: &Report) -> String {
    format!(
        "{}\n\n{}\n\n{}",
        report_markdown(report),
        command_card_markdown(&report.task.name, &report.skill_prefix, report.codex),
        task_identity_markdown(&report.task)
    )
}

// ── JSON ─────────────────────────────────────────────────────────────────

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt_s(text: Option<&str>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn int(value: u64) -> JValue {
    JValue::Int(i128::from(value))
}

fn opt_int(value: Option<i64>) -> JValue {
    value.map_or(JValue::Null, |number| JValue::Int(i128::from(number)))
}

fn opt_u64(value: Option<u64>) -> JValue {
    value.map_or(JValue::Null, int)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn scope_json(scope: &FreshnessScope) -> JValue {
    let mut pairs = vec![
        ("label", s(&scope.label)),
        ("dir", s(&scope.dir)),
        ("fetched", JValue::Bool(scope.fetched)),
        ("branch", opt_s(scope.branch.as_deref())),
        ("detached", JValue::Bool(scope.detached)),
        ("dirty", JValue::Bool(scope.dirty)),
        ("ahead", opt_int(scope.ahead)),
        ("behind", opt_int(scope.behind)),
        ("pulled", JValue::Bool(scope.pulled)),
        ("note", opt_s(scope.note.as_deref())),
        ("state", s(scope.state)),
    ];
    if let Some(board_sync) = &scope.board_sync {
        pairs.push(("board_sync", board_sync.as_deref().map_or(JValue::Null, scope_json)));
    }
    obj(pairs)
}

fn count_of(counts: &[(&'static str, u64)], status: &str) -> u64 {
    counts.iter().find(|(name, _)| *name == status).map_or(0, |(_, count)| *count)
}

/// Python `_build_json` 에 `task` 칸을 더한 값(환경의 `python`·`python_argv`·`python_source` 칸은 없다, D15).
pub fn build_json(report: &Report) -> JValue {
    let board = &report.board;
    let git = &report.git;
    let handoff = &report.handoff;
    let counts_task = JValue::Obj(board.counts.iter().map(|(status, count)| (status.to_string(), int(*count))).collect());
    let verify_slots = report
        .verify
        .slots
        .iter()
        .map(|row| {
            obj(vec![
                ("slot", s(&row.slot)),
                ("repo", s(&row.repo)),
                ("value", opt_s(row.value.as_deref())),
                ("source", opt_s(row.source)),
                (
                    "record",
                    row.record.as_ref().map_or(JValue::Null, |record| {
                        obj(vec![("state", s(record.state)), ("rc", record.rc.clone()), ("reason", opt_s(record.reason.as_deref()))])
                    }),
                ),
            ])
        })
        .collect();
    let board_git = git.board_git.as_ref().map_or(JValue::Null, |board_git| {
        obj(vec![
            ("head", s(&board_git.head)),
            ("dirty", JValue::Bool(board_git.dirty)),
            ("ahead", opt_int(board_git.ahead)),
            ("behind", opt_int(board_git.behind)),
        ])
    });
    let log_entry = report.log_entry.as_ref().map_or(JValue::Null, |entry| {
        obj(vec![("date", s(&entry.date)), ("type", s(&entry.kind)), ("title", s(&entry.title)), ("body", s(&entry.body))])
    });
    let dashboard = match &report.dashboard_others {
        None => JValue::Null,
        Some(DashboardOthers::Dashboard(sections)) => obj(vec![
            ("mode", s("dashboard")),
            ("others", JValue::Arr(sections.iter().map(|(session, body)| obj(vec![("session", s(session)), ("body", s(body))])).collect())),
        ]),
        Some(DashboardOthers::Lease(rows)) => obj(vec![
            ("mode", s("lease")),
            ("others", JValue::Arr(rows.iter().map(|(session, slot)| obj(vec![("session", s(session)), ("slot", s(slot))])).collect())),
        ]),
    };
    let task = &report.task;
    let slot_set = task
        .slot_set
        .iter()
        .map(|row| {
            obj(vec![
                ("slot", s(&row.slot)),
                ("repo", s(&row.repo)),
                ("branch", s(&row.branch)),
                ("head", s(&row.head)),
                ("dirty", JValue::Bool(row.dirty)),
                ("record_live", s(row.record_live)),
            ])
        })
        .collect();
    obj(vec![
        ("timestamp", s(&report.timestamp)),
        (
            "environment",
            obj(vec![("os", s(&report.os_label)), ("chain_policy", s(chain_policy(&report.os_label))), ("policy_basis", s(POLICY_BASIS))]),
        ),
        ("session_num", opt_u64(handoff.session_num)),
        (
            "handoff_context",
            obj(vec![
                ("session_num", opt_u64(handoff.session_num)),
                ("session_stale", JValue::Bool(handoff.session_stale)),
                ("state_session_num", opt_u64(handoff.state_session_num)),
                ("todos", JValue::Arr(handoff.todos.clone())),
                ("state_path", s(&handoff.state_path)),
            ]),
        ),
        (
            "board",
            obj(vec![
                ("done", int(count_of(&board.counts, "done"))),
                ("draft", int(count_of(&board.counts, "draft"))),
                ("open", int(count_of(&board.counts, "open"))),
                ("claimed", int(count_of(&board.counts, "claimed"))),
                ("blocked", int(count_of(&board.counts, "blocked"))),
                ("counts_scope", s(&board.counts_scope)),
                ("counts_task", counts_task),
                ("open_tickets", JValue::Arr(board.open_tickets.iter().map(|id| s(id)).collect())),
                ("lint", s(&board.lint)),
            ]),
        ),
        (
            "verify",
            obj(vec![
                ("unset_repos", JValue::Arr(report.verify.unset_repos.iter().map(|repo| s(repo)).collect())),
                ("slots", JValue::Arr(verify_slots)),
            ]),
        ),
        (
            "git",
            obj(vec![
                ("branch", s(&git.branch)),
                (
                    "commits",
                    JValue::Arr(git.commits.iter().map(|(sha, subject)| obj(vec![("sha", s(sha)), ("subject", s(subject))])).collect()),
                ),
                ("no_commits", JValue::Bool(git.no_commits)),
                ("working_tree", s(&git.working_tree)),
                ("task_cwd_slot", opt_s(git.task_cwd_slot.as_deref())),
                ("task_workspace_count", int(git.task_workspace_count as u64)),
                ("board_git", board_git),
                ("freshness", JValue::Arr(git.freshness.iter().map(scope_json).collect())),
                ("user_continuity", opt_s(git.user_continuity.as_deref())),
            ]),
        ),
        ("log_last_entry", log_entry),
        ("dashboard_others", dashboard),
        (
            "task",
            obj(vec![
                ("name", s(&task.name)),
                ("prefix", opt_s(task.prefix.as_deref())),
                ("action", s(task.action.as_str())),
                ("started", s(&task.started)),
                ("pm_state_path", s(&task.pm_state_path)),
                ("pm_state_exists", JValue::Bool(true)),
                ("slot_set", JValue::Arr(slot_set)),
            ]),
        ),
    ])
}

// ── 거절·알림 글 ─────────────────────────────────────────────────────────

fn join_capped(values: &[String]) -> String {
    if values.is_empty() {
        return "(없음)".into();
    }
    let head = values.iter().take(HANDOVER_MAX_ITEMS).cloned().collect::<Vec<_>>().join(", ");
    if values.len() <= HANDOVER_MAX_ITEMS {
        head
    } else {
        format!("{head} 외 {}건", values.len() - HANDOVER_MAX_ITEMS)
    }
}

/// Python `_render_handover(indent="  ")` — 이전 세션이 하던 것 여섯 줄.
pub fn handover_lines(handover: &Handover) -> String {
    [
        "  이전 세션이 하던 것(읽기만·복원 표시):".to_string(),
        format!("  - claim 중인 티켓: {}", join_capped(&handover.claimed)),
        format!("  - 돌려받지 않은 위임 준비: {}", join_capped(&handover.delegate_runs)),
        format!("  - 서술 pm_state: {}", handover.pm_state),
        format!("  - 마지막 기록: {}", handover.last_log.as_deref().unwrap_or("(없음)")),
        format!("  - 보유 작업 폴더: {}", join_capped(&handover.slots)),
    ]
    .join("\n")
}

fn started_text(started: &str) -> &str {
    if started.is_empty() {
        "(미상)"
    } else {
        started
    }
}

/// 다른 세션이 연 task 의 거절 글(Python `TaskActiveElsewhere` 갈래, (b) 의 명령만 `pm config task close`).
pub fn elsewhere_refusal(task: &str, started: &str, handover: &Handover) -> String {
    format!(
        "[중단] task {} 에 **열린 세션 기록**이 있습니다 (task 시작: {}) — 종료 기록이 없습니다. 그 창이 아직 살아 있는지는 기계가 알 수 없습니다(프로세스 번호로는 판정하지 않습니다) — 사용자에게 확인하세요.\n{}\n  → 택1 (사용자 응답 필요):\n     (a) 그 창을 쓰세요.\n     (b) 그 세션이 끝난 것이면 기록을 닫으세요: pm config task close {task}\n     (c) 이어받으려면 같은 명령에 `--force` 를 붙여 다시 실행하세요.",
        py_repr_str(task),
        started_text(started),
        handover_lines(handover)
    )
}

/// `--force` 로 다른 세션의 열린 기록을 이어받을 때의 알림.
pub fn force_handover_notice(task: &str, started: &str, handover: &Handover) -> String {
    format!(
        "[강제 인계] task {} 의 열린 기록(task 시작: {})을 이어받습니다 — 이전 세션이 하던 것:\n{}",
        py_repr_str(task),
        started_text(started),
        handover_lines(handover)
    )
}

/// 같은 세션이 열어 둔 다른 task 를 닫았다는 알림.
pub fn switched_notice(names: &[String]) -> String {
    format!("[task 전환] 이 세션이 열어 둔 task {} 의 열림 기록을 닫았다. 그 task 의 핸드오프 기록은 남지 않았다.", names.join(", "))
}

/// 보관된 task 이름의 거절 글. `archives` 는 보관 폴더 이름들, `skill_prefix` 는 하네스의 스킬 표기.
pub fn archived_refusal(task: &str, archives: &[String], skill_prefix: &str) -> String {
    format!(
        "[중단] task {} 은(는) 종료 archive로 보관되어 있어 새 task로 만들지 않습니다 ({}).\n  → `pm config task reopen {task}` (복수 후보면 `--archive <basename>` 추가) 후 `{skill_prefix}pm-bootstrap --task {task}` 로 재진입하세요.",
        py_repr_str(task),
        archives.join(", ")
    )
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_bootstrap_lease.py` 의 경로 표기 셋(Windows 만)과 보고 글의 꼴. 출력 바이트 전체는 `pm-cli/tests/bootstrap_cli.rs`
    //! 가 실제 홈에서 본다.
    use super::*;

    fn report() -> Report {
        let scope = |label: &str, board_sync: Option<Option<Box<FreshnessScope>>>| FreshnessScope {
            label: label.to_string(),
            dir: "/h".into(),
            fetched: true,
            branch: Some("main".into()),
            detached: false,
            dirty: false,
            ahead: Some(0),
            behind: Some(0),
            pulled: false,
            note: None,
            state: "최신",
            board_sync,
        };
        Report {
            timestamp: "2026-12-11 12:37 KST".into(),
            os_label: "linux".into(),
            board: BoardSummary {
                counts: crate::ticket_rules::STATUS_DIRS.iter().map(|status| (*status, 1)).collect(),
                counts_scope: "task t1".into(),
                open_tickets: vec!["T-0001".into()],
                lint: "clean".into(),
            },
            verify: VerifySummary::default(),
            git: GitSummary {
                branch: "t1".into(),
                commits: vec![("abc1234".into(), "init".into())],
                no_commits: false,
                working_tree: "clean".into(),
                task_cwd_slot: None,
                task_workspace_count: 0,
                board_git: None,
                freshness: vec![scope("PM 홈", Some(Some(Box::new(scope("board 서브모듈", None)))))],
                user_continuity: None,
            },
            log_entry: None,
            handoff: HandoffContext {
                session_num: Some(1),
                session_stale: false,
                state_session_num: Some(1),
                todos: Vec::new(),
                todo_lines: Vec::new(),
                state_path: "/h/.project_manager/.local/tasks/t1/pm_state.md".into(),
            },
            dashboard_others: None,
            task: TaskInfo {
                name: "t1".into(),
                prefix: None,
                action: TaskAction::Resumed,
                started: "2026-12-11T00:00:00+00:00".into(),
                pm_state_path: "/h/.project_manager/.local/tasks/t1/pm_state.md".into(),
                slot_set: Vec::new(),
            },
            skill_prefix: "/".into(),
            codex: false,
        }
    }

    /// 보고·카드·정체성 절 차례, 정체성 절 머리의 끝 공백, 끝 줄바꿈 없음, 명령 표기.
    #[test]
    fn markdown_sections_and_identity_header() {
        let markdown = build_markdown(&report());
        assert!(markdown.starts_with("## PM 1차 부트스트랩 (2026-12-11 12:37 KST)\n현재 환경: linux · chain_policy=and-if"));
        let card = markdown.find("### 이 세션 커맨드 카드").unwrap();
        let identity = markdown.find("\n### task identity surface \n").unwrap();
        assert!(markdown.find("### 권장 첫 turn").unwrap() < card && card < identity);
        assert!(markdown.contains("\n  - board 서브모듈: 최신\n"));
        assert!(markdown.contains("`pm config task todo add t1 <할 일 한 줄>`"));
        assert!(markdown.contains("`pm config alloc <repo> --task t1`"));
        assert!(!markdown.contains("python3 .project_manager/tools") && !markdown.contains("python="));
        assert!(!markdown.ends_with('\n'));
        assert_eq!(session_label(None), "PM <?>차");
    }

    /// JSON 의 환경 칸 셋(해석기 칸 없음)과 키 차례, 슬롯 범위의 `board_sync` 칸 없음.
    #[test]
    fn json_environment_and_key_order() {
        let mut value = report();
        value.git.freshness.push(FreshnessScope { label: "작업 폴더 work/a_1".into(), board_sync: None, ..value.git.freshness[0].clone() });
        let json = build_json(&value);
        let JValue::Obj(top) = &json else { panic!() };
        let keys: Vec<&str> = top.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            ["timestamp", "environment", "session_num", "handoff_context", "board", "verify", "git", "log_last_entry", "dashboard_others", "task"]
        );
        let JValue::Obj(environment) = json.get("environment").unwrap() else { panic!() };
        assert_eq!(environment.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["os", "chain_policy", "policy_basis"]);
        let JValue::Arr(freshness) = json.get("git").unwrap().get("freshness").unwrap() else { panic!() };
        assert!(freshness[0].get("board_sync").is_some() && freshness[1].get("board_sync").is_none());
    }

    /// 카운트 줄(done 먼저·이 task 꼬리표), 낡음 경고, board git 줄(upstream 없으면 ahead/behind 생략), 대시보드·할 일 절.
    #[test]
    fn counts_stale_board_git_and_sections() {
        let mut value = report();
        assert_eq!(
            board_counts_line(&value.board.counts, "task t1"),
            "- done: 1 (task t1) / draft: 1 (task t1) / open: 1 (task t1) / claimed: 1 (task t1) / blocked: 1 (task t1) / discarded: 1 (task t1)"
        );
        value.handoff.session_stale = true;
        value.handoff.session_num = Some(5);
        assert_eq!(stale_warning(&value.handoff).unwrap(), "⚠ pm_state stale (머신 간 미동기) — log 기준 PM 5차 우선 (pm_state 는 PM 1차)");
        let board_git = BoardGit { head: "abc1234".into(), dirty: true, ahead: None, behind: Some(1) };
        assert_eq!(board_git_line(&board_git), "HEAD abc1234 · dirty");
        value.handoff.todo_lines = vec!["#1 첫 할 일 (등록 2026-12-11 · 0일째)".into()];
        value.dashboard_others = Some(DashboardOthers::Lease(vec![("t2".into(), "work/code_2".into())]));
        let markdown = build_markdown(&value);
        assert!(markdown.contains("### 열린 todo\n\n- #1 첫 할 일 (등록 2026-12-11 · 0일째)\n\n### 다른 활성 PM\n(대시보드 부재 — 현행 lease 목록으로 대체)\n- `t2` · `work/code_2`\n\n### 권장 첫 turn"));
    }

    /// 거절 글의 여섯 재료 줄과 목록 자르기(다섯 뒤 `외 N건`), (b) 의 `pm` 표기.
    #[test]
    fn elsewhere_and_force_texts() {
        let handover = Handover {
            claimed: (1..=7).map(|n| format!("T-000{n}")).collect(),
            delegate_runs: Vec::new(),
            pm_state: "/h/.project_manager/.local/tasks/t1/pm_state.md".into(),
            last_log: None,
            slots: vec!["work/a_1 (갈래: (미상·detached))".into()],
        };
        let refusal = elsewhere_refusal("t1", "", &handover);
        assert!(refusal.starts_with("[중단] task 't1' 에 **열린 세션 기록**이 있습니다 (task 시작: (미상))"));
        assert!(refusal.contains("\n  - claim 중인 티켓: T-0001, T-0002, T-0003, T-0004, T-0005 외 2건\n"));
        assert!(refusal.contains("\n  - 돌려받지 않은 위임 준비: (없음)\n  - 서술 pm_state: /h/"));
        assert!(refusal.contains("(b) 그 세션이 끝난 것이면 기록을 닫으세요: pm config task close t1\n"));
        assert_eq!(refusal.lines().count(), 11);
        let notice = force_handover_notice("t1", "2026-12-11T00:00:00+00:00", &handover);
        assert!(notice.starts_with("[강제 인계] task 't1' 의 열린 기록(task 시작: 2026-12-11T00:00:00+00:00)을 이어받습니다"));
        assert_eq!(notice.lines().count(), 7);
        assert!(archived_refusal("t2", &["t2-20261211".into()], "$").ends_with("`$pm-bootstrap --task t2` 로 재진입하세요."));
    }

    /// lint 결과 — 해석되지 않는 출력은 엔진 오류(Python `check error (unparsed)`), 막힘 경고 끝 줄은 `pm` 표기.
    #[test]
    fn lint_result_and_blocking_warning() {
        assert_eq!(lint_result("✓ no lint issues\n").unwrap(), "clean");
        assert_eq!(lint_result("⚠️  2 lint issue(s) (1 blocking 차단):\n  ✗ [cycle] a\n    [thin] b\n").unwrap(), "2 warnings");
        assert_eq!(lint_result("board.py: boom\n").unwrap_err().kind, "실행 오류");
        let warning = blocking_lint_warning("⚠️  2 lint issue(s) (1 blocking 차단):\n    [thin] b\n  ✗ [cycle] a\n").unwrap();
        assert_eq!(
            warning,
            "[경고] board lint 차단(blocking) 이슈 — 위 dump 는 정상 출력됨: 총계 2건 · blocking 1건\n대표 항목 2건:\n  ✗ [cycle] a\n    [thin] b\n전체 진단(opt-in): `pm board lint --blocking`"
        );
    }

    /// Python `test_display_path_text_serializes_windows_path_as_posix`·`test_task_pm_state_pointer_is_posix_on_windows_path`·
    /// `test_task_first_session_pointer_announced_on_windows_path` — Windows 경로의 pm_state 표기는 `/` 다(VM 확인 1).
    #[cfg(windows)]
    #[test]
    fn posix_path_text_on_windows() {
        let path = Path::new(r"C:\h\.project_manager\.local\tasks\t1\pm_state.md");
        assert_eq!(posix_path_text(path), "C:/h/.project_manager/.local/tasks/t1/pm_state.md");
        let mut task = report().task;
        task.pm_state_path = posix_path_text(path);
        assert!(task_identity_markdown(&task).ends_with("- pm_state (이 task·서술): `C:/h/.project_manager/.local/tasks/t1/pm_state.md`"));
    }

    /// Unix 는 경로 글을 그대로 둔다(역사선은 파일 이름 글자다).
    #[cfg(not(windows))]
    #[test]
    fn posix_path_text_keeps_unix_text() {
        assert_eq!(posix_path_text(Path::new("/h/a\\b.md")), "/h/a\\b.md");
    }
}

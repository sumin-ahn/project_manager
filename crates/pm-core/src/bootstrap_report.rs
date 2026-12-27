//! 부트스트랩 보고의 Markdown·JSON, 정체성 절, 다른 창·강제 인계·보관 글, lint 결과와 막힘 경고 (Python `cli/bootstrap_report.py`
//! 와 `cli/bootstrap.py` 의 거절 글).
//!
//! 모은 값(`Report`)을 받아 글만 만든다. 명령 표기는 `pm <명령>` 이다(5단계 P4). 앞 티켓 공용 글(검증 절의 정하는 명령, main-참조
//! 해소 줄)은 그 함수의 글 그대로다. 훅 판 거절 줄(7단계)은 옮기지 않는다.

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

/// 카운트 줄에서 앞세우는 상태.
const COUNTS_LEADING_STATUSES: [&str; 1] = ["done"];
/// 다른 창·강제 인계 글의 재료 목록에서 보이는 항목 수.
pub const HANDOVER_MAX_ITEMS: usize = 5;
/// 정체성 절 머리(끝 공백 하나까지 Python 과 같다).
pub const TASK_IDENTITY_HEADER: &str = "### task identity surface ";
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
}

/// 검증 절의 보유 슬롯 행.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifySlot {
    pub slot: String,
    pub repo: String,
    pub value: Option<String>,
    pub source: Option<&'static str>,
    pub record: Option<RecordView>,
    /// 전체 시험 상태의 글.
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

/// 시작할 때 원격에서 받은 기록 저장소. `problem` 은 받지 못한 까닭이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub label: &'static str,
    pub problem: Option<String>,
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
    pub received: Vec<Received>,
    /// 보유 슬롯의 최신 맞추기.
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

/// 차수와 할 일.
#[derive(Debug, Clone, PartialEq)]
pub struct HandoffContext {
    pub session_num: u64,
    /// 할 일 문서의 항목(JSON 그대로)과 그 줄 글.
    pub todos: Vec<JValue>,
    pub todo_lines: Vec<String>,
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
    pub slot_set: Vec<SlotRow>,
}

/// 보고 한 벌에 드는 값.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// 머리 시각(`YYYY-MM-DD HH:MM KST`).
    pub timestamp: String,
    pub board: BoardSummary,
    pub verify: VerifySummary,
    pub git: GitSummary,
    /// 이 task 의 마지막 인계.
    pub log_entry: Option<LogEntryView>,
    /// 그 뒤의(인계가 없으면 모든) 기록의 수와 마지막 것의 머리.
    pub later_records: (usize, Option<String>),
    pub handoff: HandoffContext,
    pub task: TaskInfo,
}

/// 다른 창·강제 인계 글의 재료(읽기만 한 값).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Handover {
    pub claimed: Vec<String>,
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

/// 사람이 읽는 보고 — 머리, 사용자 줄, task 절, Board, Git, 검증, 직전 인계, 열린 할 일(끝 줄바꿈 없음). 뒤에 지금 할 수 있는 일이 이어진다.
pub fn build_markdown(report: &Report) -> String {
    let board = &report.board;
    let git = &report.git;
    let handoff = &report.handoff;
    let task = &report.task.name;
    let mut lines = vec![format!("## PM {}차 부트스트랩 ({})", handoff.session_num, report.timestamp)];
    lines.extend(git.user_continuity.clone());
    lines.push(String::new());
    lines.push(task_identity_markdown(&report.task));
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
    for received in &git.received {
        if let Some(problem) = &received.problem {
            lines.push(format!("- 받기 ({}): 하지 못함. {problem}", received.label));
        }
    }
    for scope in &git.freshness {
        lines.push(format!("- freshness ({}): {}", scope.label, format_freshness(&scope.judged())));
    }
    if let Some(board_git) = &git.board_git {
        lines.push(format!("- board: {}", board_git_line(board_git)));
    }
    lines.push(String::new());
    lines.extend(verify_lines(&report.verify));
    lines.push(String::new());
    lines.push("### 마지막 인계".into());
    let later = |head: &str| match &report.later_records {
        (count, Some(last)) => Some(format!("- {head} {count}건. 마지막: {last}")),
        _ => None,
    };
    match &report.log_entry {
        Some(entry) => {
            lines.push(format!("- date: {}", entry.date));
            lines.push(format!("- type: {}", entry.kind));
            lines.push(format!("- title: {}", entry.title));
            lines.extend(later("그 뒤의 기록"));
            lines.push(String::new());
            lines.push("<details><summary>본문 (인계 컨텍스트)</summary>".into());
            lines.push(String::new());
            lines.push(entry.body.clone());
            lines.push(String::new());
            lines.push("</details>".into());
        }
        None => {
            lines.push("- log/current.md 에 이 task 의 인계가 없다".into());
            lines.extend(later("기록"));
        }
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
    lines.join("\n")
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

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn scope_json(scope: &FreshnessScope) -> JValue {
    obj(vec![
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
    ])
}

fn count_of(counts: &[(&'static str, u64)], status: &str) -> u64 {
    counts.iter().find(|(name, _)| *name == status).map_or(0, |(_, count)| *count)
}

/// `--json` 의 값.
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
                        obj(vec![("state", s(record.state)), ("rc", record.rc.clone())])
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
        ("session_num", int(handoff.session_num)),
        (
            "handoff_context",
            obj(vec![("session_num", int(handoff.session_num)), ("todos", JValue::Arr(handoff.todos.clone()))]),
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
                (
                    "received",
                    JValue::Arr(git.received.iter().map(|received| obj(vec![("label", s(received.label)), ("problem", opt_s(received.problem.as_deref()))])).collect()),
                ),
                ("freshness", JValue::Arr(git.freshness.iter().map(scope_json).collect())),
                ("user_continuity", opt_s(git.user_continuity.as_deref())),
            ]),
        ),
        ("log_last_entry", log_entry),
        (
            "task",
            obj(vec![
                ("name", s(&task.name)),
                ("prefix", opt_s(task.prefix.as_deref())),
                ("action", s(task.action.as_str())),
                ("started", s(&task.started)),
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

/// Python `_render_handover(indent="  ")` — 이전 세션이 하던 것 네 줄.
pub fn handover_lines(handover: &Handover) -> String {
    [
        "  이전 세션이 하던 것(읽기만·복원 표시):".to_string(),
        format!("  - claim 중인 티켓: {}", join_capped(&handover.claimed)),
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

/// 보관된 task 이름의 거절 글. `archives` 는 보관 폴더 이름들.
pub fn archived_refusal(task: &str, archives: &[String]) -> String {
    format!(
        "[중단] task {} 은(는) 종료 archive로 보관되어 있어 새 task로 만들지 않습니다 ({}).\n  → `pm config task reopen {task}` (복수 후보면 `--archive <basename>` 추가) 후 `pm bootstrap --task {task}` 로 다시 연다.",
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
        Report {
            timestamp: "2026-12-11 12:37 KST".into(),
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
                received: vec![Received { label: "PM 홈", problem: None }, Received { label: "board", problem: Some("board 의 원격에 닿지 못했다".into()) }],
                freshness: Vec::new(),
                user_continuity: None,
            },
            log_entry: None,
            later_records: (0, None),
            handoff: HandoffContext {
                session_num: 1,
                todos: Vec::new(),
                todo_lines: Vec::new(),
            },
            task: TaskInfo {
                name: "t1".into(),
                prefix: None,
                action: TaskAction::Resumed,
                started: "2026-12-11T00:00:00+00:00".into(),
                slot_set: Vec::new(),
            },
        }
    }

    /// 절의 차례. 직전 인계와 할 일이 끝에 있어 지금 할 수 있는 일이 바로 이어진다. 받지 못한 저장소만 까닭을 적는다.
    #[test]
    fn markdown_ends_with_the_last_handoff_and_todos() {
        let mut value = report();
        let markdown = build_markdown(&value);
        assert!(markdown.starts_with("## PM 1차 부트스트랩 (2026-12-11 12:37 KST)\n\n### task identity surface \n"), "{markdown}");
        let at: Vec<usize> = ["### task identity", "### Board", "### Git", "### 검증", "### 마지막 인계", "### 열린 todo"].iter().map(|title| markdown.find(title).unwrap()).collect();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{at:?}");
        assert!(markdown.contains("\n- 받기 (board): 하지 못함. board 의 원격에 닿지 못했다\n") && !markdown.contains("받기 (PM 홈)"));
        assert!(markdown.contains("`pm config alloc <repo> --task t1`"));
        assert!(markdown.ends_with("(등록 전에 파일을 고치면 쓰기 판정이 경고를 붙인다)."), "{markdown}");
        value.handoff.todo_lines = vec!["#1 첫 할 일 (등록 2026-12-11 · 0일째)".into()];
        assert!(build_markdown(&value).ends_with("### 열린 todo\n\n- #1 첫 할 일 (등록 2026-12-11 · 0일째)"));
    }

    #[test]
    fn json_keys_and_received() {
        let json = build_json(&report());
        let JValue::Obj(top) = &json else { panic!() };
        let keys: Vec<&str> = top.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["timestamp", "session_num", "handoff_context", "board", "verify", "git", "log_last_entry", "task"]);
        let received = pm_pycompat::pyjson::dumps(json.get("git").unwrap().get("received").unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine);
        assert_eq!(received, r#"[{"label": "PM 홈", "problem": null}, {"label": "board", "problem": "board 의 원격에 닿지 못했다"}]"#);
    }

    /// 카운트 줄(done 먼저·이 task 꼬리표), board git 줄(upstream 없으면 ahead/behind 생략).
    #[test]
    fn counts_and_board_git() {
        assert_eq!(
            board_counts_line(&report().board.counts, "task t1"),
            "- done: 1 (task t1) / draft: 1 (task t1) / open: 1 (task t1) / claimed: 1 (task t1) / blocked: 1 (task t1) / discarded: 1 (task t1)"
        );
        let board_git = BoardGit { head: "abc1234".into(), dirty: true, ahead: None, behind: Some(1) };
        assert_eq!(board_git_line(&board_git), "HEAD abc1234 · dirty");
    }

    /// 거절 글의 네 재료 줄과 목록 자르기(다섯 뒤 `외 N건`), (b) 의 `pm` 표기.
    #[test]
    fn elsewhere_and_force_texts() {
        let handover = Handover {
            claimed: (1..=7).map(|n| format!("T-000{n}")).collect(),
            last_log: None,
            slots: vec!["work/a_1 (갈래: (미상·detached))".into()],
        };
        let refusal = elsewhere_refusal("t1", "", &handover);
        assert!(refusal.starts_with("[중단] task 't1' 에 **열린 세션 기록**이 있습니다 (task 시작: (미상))"));
        assert!(refusal.contains("\n  - claim 중인 티켓: T-0001, T-0002, T-0003, T-0004, T-0005 외 2건\n"));
        assert!(refusal.contains("외 2건\n  - 마지막 기록: (없음)\n"));
        assert!(refusal.contains("(b) 그 세션이 끝난 것이면 기록을 닫으세요: pm config task close t1\n"));
        assert_eq!(refusal.lines().count(), 9);
        let notice = force_handover_notice("t1", "2026-12-11T00:00:00+00:00", &handover);
        assert!(notice.starts_with("[강제 인계] task 't1' 의 열린 기록(task 시작: 2026-12-11T00:00:00+00:00)을 이어받습니다"));
        assert_eq!(notice.lines().count(), 5);
        assert!(archived_refusal("t2", &["t2-20261211".into()]).ends_with("`pm bootstrap --task t2` 로 다시 연다."));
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

    #[cfg(windows)]
    #[test]
    fn posix_path_text_on_windows() {
        assert_eq!(posix_path_text(Path::new(r"C:\h\.project_manager\x.md")), "C:/h/.project_manager/x.md");
    }

    /// Unix 는 경로 글을 그대로 둔다(역사선은 파일 이름 글자다).
    #[cfg(not(windows))]
    #[test]
    fn posix_path_text_keeps_unix_text() {
        assert_eq!(posix_path_text(Path::new("/h/a\\b.md")), "/h/a\\b.md");
    }
}

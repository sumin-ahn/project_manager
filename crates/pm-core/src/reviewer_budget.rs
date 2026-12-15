//! 추가 리뷰어 예산·지문 규칙 (Python `domain/reviewer_budget.py` 의 R4-02 몫): 설정 키, 수렴 사유, 안내 글(자리 표시를 채우는
//! 함수), 대상 지문, 기계 사본 경로, 빈 diff 안내, 세션 예산 손상 판정, 라운드 기록 셈, must-fix 셈, 종료 코드.
//!
//! 진행 신호 표(R4-07), 예산 판정 값 묶음과 세션 예산 고치기·종료 코드 4(R4-11)는 옮기지 않는다. 폐지된 `--ack-rounds` 안내는
//! 옮기지 않는다(C1, D9). 파일·시계·난수를 건드리지 않는다(존재 확인은 부르는 쪽 콜백).

use crate::exit::{EngineError, Exit};
use crate::review::{
    render_pm_review_block_skeleton, finding_placeholder_id, ReviewError, ADDITIONAL_REVIEWER_ROLE, CONTRACT_PLACEHOLDER_WORDS,
    PM_REVIEW_FIX_TEST_RULE, PM_REVIEW_SEVERITY_MUST_FIX,
};
use crate::review_state::next_review_finding_id;
use crate::review::jrepr;
use crate::reviewer_result::{extract_must_fix_items, has_must_fix_section, is_none_items, Verdict};
use crate::sha256::sha256_hex;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::sync::OnceLock;

pub const ADDITIONAL_REVIEWER_TIMEOUT_KEY: &str = "additional_reviewer.timeout";
pub const ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY: &str = "additional_reviewer.idle_timeout";
pub const ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY: &str = "additional_reviewer.incomplete_rounds_max";
pub const ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY: &str = "additional_reviewer.session_budget";
/// 추가 리뷰어 진행 신호 선언 키(R4-07).
pub const ADDITIONAL_REVIEWER_PROGRESS_SIGNAL_KEY: &str = "additional_reviewer.progress_signal";
/// 마무리 조건 상한 — 코드 리뷰 라운드 수 상한.
pub const REVIEW_ROUNDS_MAX_KEY: &str = "additional_reviewer.rounds_max";
/// 라운드 기록 최상위의 세션 호출 예산 절 키.
pub const SESSION_BUDGET_SECTION_KEY: &str = "wave";
/// 리뷰 집계 티켓 이름으로 쓸 수 없는 기록 최상위 예약 키.
pub const RESERVED_RECORD_KEYS: [&str; 1] = [SESSION_BUDGET_SECTION_KEY];
/// 예약 키 자리에 이런 칸이 있으면 예약 키 도입 이전의 리뷰 집계 티켓 항목이다.
const REVIEW_TICKET_ENTRY_MARKERS: [&str; 3] = ["count", "records", "rounds"];
/// 실패 사유 첫 줄의 글자 상한.
const FIRST_OUTPUT_LINE_LIMIT: usize = 200;
/// 지문 접두.
const FINGERPRINT_PREFIX: &str = "sha256:";
/// 세션 예산 시작 시각이 없을 때의 표시.
const STARTED_UNRECORDED: &str = "미기록";
/// 남은 must-fix 를 셀 수 없을 때의 표시.
const RESIDUAL_UNKNOWN: &str = "미상";
/// must-fix 추이에서 셀 근거가 없던 라운드와 빈 추이의 표시.
const SERIES_UNKNOWN: &str = "미상";
const SERIES_EMPTY: &str = "없음";

macro_rules! authoritative_ticket_context {
    () => {
        "티켓 §결정·§설계·PM 판정 블록은 **권위 있는 확정 사항**이다 — 그 결정을 되돌리라는 지적은 `design-proposal` 로 분류하고 must-fix 로 내지 마라. must-fix 는 티켓 목표·결정 안에서의 결함에 한한다."
    };
}
macro_rules! unaccounted_run_tail {
    () => {
        "리뷰어를 부르면 라운드 기록에 남지 않고 라운드·세션 호출 예산도 쓰지 않습니다 — 그 라운드에서 나온 반려 must-fix 는 릴리즈 차단(`board.py live-test record`)이 읽는 기록에 남지 않습니다.\n  · 집계에 넣으려면 `--ticket <T-NNNN>`(리뷰 집계 티켓 자동 유도) 또는 `--review-ticket <T-NNNN>` 로 실행하세요."
    };
}

/// 맥락 헤더의 권위 문단(review_context.local.md 가 없을 때).
pub const AUTHORITATIVE_TICKET_CONTEXT: &str = authoritative_ticket_context!();
/// 기본 리뷰 맥락 헤더.
pub const DEFAULT_CONTEXT_HEADER: &str = concat!("## 리뷰 맥락\n\n리뷰 입력 좌표의 명령으로 diff를 직접 읽고 코드리뷰하라. 프로젝트 고유 맥락(`.project_manager/review_context.local.md`)이\n설정돼 있으면 그 기준을 우선한다.\n\n", authoritative_ticket_context!(), "\n");
/// 출력 형식 블록(판정 해석이 의존한다).
pub const OUTPUT_FORMAT_BLOCK: &str = "### 출력 형식 (필수)\n아래 형식으로 응답하라:\n\n판정: [통과 | 반려]\n\n**must-fix** (반드시 수정):\n- (없으면 \"없음\" · 있으면 아래 블록의 finding ID 만 나열한다)\n\n**suggestion** (권장):\n- (없으면 \"없음\" · 있으면 아래 블록의 finding ID 만 나열한다)\n\n";
const VERSIONED_BLOCK_HEADER: &str = "### 구조화 판정 블록 (필수)\n위 산문 뒤에 아래 스키마의 블록을 **정확히 하나** 출력하라. 엔진이 이 회신 전문을 리뷰 집계 티켓의\n`additional-reviewer` 라운드 파일로 돌려받고, PM 은 이 블록으로 판정한다 — 증거·권고·심각도는 블록이\n단일 진실이므로 산문에 같은 항목을 다시 서술하지 마라.\n\n";
const EMPTY_DIFF_GUIDANCE: &str = "오류: 리뷰할 diff 가 없습니다 (검토 경로에 tracked 변경 없음).\n  빈 diff 를 리뷰하면 추가 리뷰어가 '변경 없음'을 통과로 판정해 가짜 통과(false-green)가\n  발생합니다 — 추가 리뷰어를 호출하지 않고 중단합니다.\n  · 첫 provenance의 `diff_root`가 실 변경 worktree인지 확인하고, 필요하면 그 repo를 가리키는\n    절대 `--paths <경로>`로 다시 실행하세요. 프로세스 cwd는 diff 판정 입력이 아닙니다.\n  · 신규 파일만 변경했다면 먼저 `git add` 후 재실행하세요 (diff 는 tracked 변경만 봅니다).";
/// 집계 밖 명시 opt-out 실행의 경고.
pub const UNACCOUNTED_OPT_OUT_NOTICE: &str = concat!("경고: `--no-review-ticket` 명시 opt-out — 이 실행이 ", unaccounted_run_tail!());
/// 실 호출에 집계 지정이나 opt-out 이 없을 때의 거부 안내.
pub const REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE: &str = "오류: 실 호출에는 리뷰 집계 티켓 지정 또는 명시 opt-out 이 필요합니다 — 이 실행은 호출하지 않았습니다.\n  · 라운드 집계에 넣으려면 `--ticket <T-NNNN>`(리뷰 집계 티켓 자동 유도) 또는 `--review-ticket <T-NNNN>` 를 지정하세요.\n  · 집계 밖 자문 실행이면 `--no-review-ticket` 을 명시하세요.";
/// 판정 블록의 집계 밖 실행 표시.
pub const SUMMARY_UNACCOUNTED_REVIEW_TICKET: &str = "(없음 — 집계 밖·라운드 기록 안 함)";
const APPROVAL_RESUMED_VERB: &str = "재개";
const APPROVAL_REFUSED_VERB: &str = "기록(이번 실행은 남은 기준이 막아 거부)";

/// 마무리 차단 사유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Convergence {
    Diverging,
    CapUnresolved,
    CapReached,
}

impl Convergence {
    pub fn as_str(self) -> &'static str {
        match self {
            Convergence::Diverging => "diverging",
            Convergence::CapUnresolved => "cap-unresolved",
            Convergence::CapReached => "cap-reached",
        }
    }

    /// 안내 글의 사유 표시.
    pub fn reason(self) -> &'static str {
        match self {
            Convergence::Diverging => "직전 라운드 대비 must_fix 증가(발산) — 상한 전 조기 차단",
            Convergence::CapUnresolved => "라운드 상한 도달 · must_fix 미해소",
            Convergence::CapReached => "라운드 상한 도달",
        }
    }
}

// ── 안내 글 (자리 표시를 채운 글) ─────────────────────────────────────────

/// `_ROUND_LIMIT_GUIDANCE` — 미완 라운드 상한 도달.
pub fn round_limit_guidance(
    review_ticket: &str,
    unacked: u64,
    verdicts: u64,
    incomplete: u64,
    incomplete_limit: u64,
    record_path: &str,
    count: u64,
) -> String {
    format!("오류: 추가 리뷰어 미완 라운드 상한 도달 — 리뷰 집계 티켓 {review_ticket} · count={unacked}(판정 {verdicts} · 미완 {incomplete})\n  (미완 재시도 상한 {incomplete_limit}). 무한 라운드 차단이라 초과분은 기계가 멈춥니다 — 자의 우회 불가.\n  · **미완**은 판정이 없던 호출입니다 — 타임아웃·중단뿐 아니라 **오염 진단으로 무효화된 판정**도 미완에 들어갑니다(판정 범위와 같은 규칙이라 두 곳이 갈리지 않습니다).\n  · 먼저 `--rounds-report` 로 라운드별 산출과 마무리 상황을 확인하세요.\n  · 현재 티켓을 정지하고 사용자에게 보고하세요 — 라운드 연장 승인(`--ack-rounds`)은 폐지됐습니다.\n  · 미완 재시도 상한은 local.conf `additional_reviewer.incomplete_rounds_max` 로 조정합니다.\n  (기록 파일: {record_path} · count={count})")
}

/// `_CONVERGENCE_GUIDANCE` — 마무리 조건 차단. `default` 는 라운드 상한 키의 엔진 기본값이다.
#[allow(clippy::too_many_arguments)]
pub fn convergence_guidance(
    review_ticket: &str,
    kind: Convergence,
    rounds: u64,
    completed: u64,
    inflight: u64,
    limit: u64,
    series: &[Option<u64>],
    default: u64,
    record_path: &str,
) -> String {
    let reason = kind.reason();
    let series = format_must_fix_series(series);
    let knob = REVIEW_ROUNDS_MAX_KEY;
    format!("오류: 리뷰 마무리 통과 조건에서 막힘 — 리뷰 집계 티켓 {review_ticket} · {reason}\n  라운드 {rounds}(완료 {completed} · 진행 중 예약 {inflight}) / 상한 {limit} · must_fix 추이 [{series}]\n  · 라운드를 더 쓰지 않습니다. 현재 티켓을 정지하고 남은 지적을 사용자에게 보고하세요.\n  · 라운드별 산출은 `--rounds-report --review-ticket {review_ticket}` 로 확인하세요.\n  · 상한 조정은 local.conf `{knob}` (기본 {default}).\n  (기록 파일: {record_path})")
}

/// `_REVIEW_TICKET_DERIVED_NOTICE`(미리보기면 `_REVIEW_TICKET_DERIVED_DRY_RUN_NOTICE`).
pub fn review_ticket_derived_notice(review_ticket: &str, dry_run: bool) -> String {
    if dry_run {
        format!("리뷰 집계 티켓 자동 유도: --review-ticket {review_ticket} (--ticket 값에서 유도 — 미리보기라 이번 실행은 기록·집계하지 않고, 실 호출 때 라운드 집계가 이 리뷰 집계 티켓에 붙습니다).")
    } else {
        format!("리뷰 집계 티켓 자동 유도: --review-ticket {review_ticket} (--ticket 값에서 유도 — 이 실행이 리뷰어를 부르면 라운드 집계가 리뷰 집계 티켓 {review_ticket} 에 붙습니다). 집계 밖 자문 실행은 --no-review-ticket 으로 명시하세요.")
    }
}

/// `_REVIEW_TICKET_OPT_OUT_CONFLICT_GUIDANCE`.
pub fn review_ticket_opt_out_conflict_guidance(review_ticket: &str) -> String {
    format!("오류: `--no-review-ticket` 과 `--review-ticket {review_ticket}` 는 함께 쓸 수 없습니다 — 이 실행은 아무것도 하지 않았습니다.\n  · `--review-ticket` 은 이 라운드를 기록하겠다는 지정이고, `--no-review-ticket` 은 기록하지 않겠다는 opt-out 입니다.\n  · 집계에 넣으려면 `--no-review-ticket` 을 빼고, 집계 밖 자문이면 `--review-ticket` 을 빼세요.")
}

/// `_SESSION_BUDGET_GUIDANCE` — 시작 시각이 없거나 비면 "미기록"(Python 부르는 쪽의 `started or "미기록"`).
pub fn session_budget_guidance(review_ticket: &str, spent: u64, budget: u64, started: Option<&str>, record_path: &str) -> String {
    let started = started.filter(|text| !text.is_empty()).unwrap_or(STARTED_UNRECORDED);
    format!("오류: 세션 호출 예산 소진 — `--reset-session-budget` 으로 재개(예산 리셋)\n  리뷰 집계 티켓 {review_ticket} · 세션 호출 예산 spent={spent} (예산 {budget} · 시작 {started})\n  · 리뷰 집계 티켓별 라운드 상한과 **별개**인 세션 단위 총 라운드 예산입니다 — 티켓 수 × 라운드 상한으로 라운드가 확장되는 것을 막습니다.\n  · 먼저 `--rounds-report` 로 라운드별 산출을 확인하세요.\n  · 같은 범위가 정상적으로 마무리되는 중이면 PM 이 자율로 `--reset-session-budget` 을 붙여 재개합니다 (spent 를 0 으로 리셋):\n      python3 .project_manager/tools/additional_reviewer.py --review-ticket {review_ticket} --reset-session-budget [기존 옵션]\n  · 마무리가 안 되고 있으면(같은 지적 반복·범위 발산) 사용자에게 보고하세요.\n  · 예산 조정은 local.conf `additional_reviewer.session_budget`.\n  (기록 파일: {record_path})")
}

/// `_RESOLVE_REVIEW_PM_VERIFIED_GUIDANCE`.
pub fn resolve_review_pm_verified_guidance(review_ticket: &str, detail: &str) -> String {
    format!("오류: 리뷰 집계 티켓 {review_ticket} 에는 pm-verified 처분을 선언할 수 없습니다 — {detail}\n  · `--pm-verified` 는 PM 판정 범위(수락한 리뷰 지적)가 그 채널 accepted 남은 지적 없이, 그 채널 남은 must-fix 건수만큼 전건 처분되고, accepted 가 있었을 때만 기계 확인이 1건 이상 기록됐을 때만 선언됩니다.\n  · 판정 범위 상태는 `python3 .project_manager/tools/pm_delegate.py review accepted --ticket {review_ticket}` 로 확인하세요.")
}

/// `_RESOLVE_REVIEW_UNKNOWN_GUIDANCE`.
pub fn resolve_review_unknown_guidance(review_ticket: &str, record_path: &str) -> String {
    format!("오류: 리뷰 집계 티켓 {review_ticket} 는 라운드 기록이 없습니다 — 처분할 남은 지적이 없습니다.\n  · 처분 선언의 입력은 라운드 기록의 사실뿐입니다(그 리뷰 집계 티켓으로 실제 돈 라운드).\n  · 리뷰 집계 티켓 이름을 `--rounds-report` 로 확인하세요 (기록 파일: {record_path}).")
}

/// `_RESOLVE_REVIEW_DRY_RUN_GUIDANCE`.
pub fn resolve_review_dry_run_guidance(review_ticket: &str) -> String {
    format!("오류: `--resolve-review {review_ticket}` 는 `--dry-run` 과 함께 쓸 수 없습니다 — 이 실행은 아무것도 하지 않았습니다.\n  · 처분 선언은 기록에 사실을 남기는 것이 목적이라 미리보기가 성립하지 않습니다 (호출은 어차피 없습니다).\n  · 지금 상태만 보려면 `--rounds-report --review-ticket {review_ticket}` 를 쓰세요.")
}

/// `_RESOLVE_REVIEW_NO_RESIDUAL_GUIDANCE` — 남은 must-fix 를 셀 수 없으면 "미상".
pub fn resolve_review_no_residual_guidance(review_ticket: &str, residual: Option<u64>) -> String {
    let residual = residual.map_or_else(|| RESIDUAL_UNKNOWN.to_string(), |count| count.to_string());
    format!("오류: 리뷰 집계 티켓 {review_ticket} 에는 처분할 남은 must-fix 가 없습니다 (최종 라운드 must_fix={residual}).\n  · 처분 선언은 **반려로 끝난** 리뷰 집계 티켓의 남은 지적을 소화하는 기록입니다 — 남은 지적이 없으면 라이브 시험 통과 조건도 이 리뷰 집계 티켓을 보지 않습니다(무대상).\n  · 현재 상태는 `--rounds-report --review-ticket {review_ticket}` 로 확인하세요.")
}

/// `_RESOLVE_REVIEW_MODE_GUIDANCE`.
pub fn resolve_review_mode_guidance(review_ticket: &str) -> String {
    format!("오류: `--resolve-review {review_ticket}` 에는 `--pm-verified`가 필요합니다 — 이 실행은 아무것도 하지 않았습니다.\n  · PM 판정 범위의 기계 확인 증거로만 해소합니다(재호출 없음 — accepted 남은 지적 0·남은 must-fix 건수만큼 전건 처분·필요 시 기계 확인 1건 이상).\n  · 후속 티켓·후속 리뷰 집계 티켓으로 남은 지적을 넘기는 처분은 지원하지 않습니다.")
}

/// `_RESOLVE_REVIEW_REQUIRED_GUIDANCE` — `value` 는 플래그 뒤에 붙일 글(없으면 빈 글).
pub fn resolve_review_required_guidance(flag: &str, value: &str) -> String {
    format!("오류: `{flag}` 는 `--resolve-review <T-NNNN>` 와 함께 써야 합니다 — 처분할 리뷰 집계 티켓이 없으면 선언할 사실이 없습니다.\n      python3 .project_manager/tools/additional_reviewer.py --resolve-review <T-NNNN> {flag}{value}")
}

/// `_versioned_block_requirement(next_finding_id, confirmation_ids)` — 추가 리뷰어 채널의 구조화 블록 요구. 다음 ID 가 없거나
/// 비면 첫 ID(`X-001`), 확인 ID 가 None 이면 자리표시 하나다.
pub fn versioned_block_requirement<S: AsRef<str>>(next_finding_id: Option<&str>, confirmation_ids: Option<&[S]>) -> Result<String, ReviewError> {
    let role = ADDITIONAL_REVIEWER_ROLE;
    let next_id = match next_finding_id.filter(|id| !id.is_empty()) {
        Some(id) => id.to_string(),
        None => next_review_finding_id("", role, &[])?,
    };
    let prefix = finding_placeholder_id(role)?.trim_end_matches("-NNN").to_string();
    let next_id = format!("`{next_id}`");
    let top_severity = PM_REVIEW_SEVERITY_MUST_FIX;
    let placeholder_words = CONTRACT_PLACEHOLDER_WORDS.join("·");
    let rules = format!("- `id` 는 이 채널 전용 접두 `{prefix}-` 를 쓰고 **이번 라운드는 {next_id} 부터** 매긴다 —\n  티켓 전역 유일이라 본문에 이미 있는 ID 를 다시 쓰면 엔진이 이 라운드를 돌려받지 않는다.\n- `severity` 가 \"반드시 고쳐야 하는가\"의 단일 진실이다(가장 높은 값 `{top_severity}` 는 산문\n  must-fix 절과 같은 건수여야 한다).\n- `authority` 는 티켓 §목표/§결정 또는 `[[T-NNNN]]`·`[[ADR-NNNN]]` 같은 권위 근거를 적는다.\n- 직전 라운드 지적의 해소 확인 라운드는 그 `{prefix}-` ID 를 `confirmations` 에 싣는다.\n- `fix_contract`의 여섯 문자열은 모두 **구체값**이어야 한다. angle-bracket metavariable와\n  parser 금지어({placeholder_words})를 쓰지 마라. 경로는 실제 repo-relative 경로를, 명령은\n  그대로 실행 가능한 단일 명령을 적는다.\n- 구조화 블록의 JSON 문자열 값에는 `<` 또는 `>` 문자를 아예 쓰지 마라. metavariable가\n  필요하면 꺾쇠 없이 `ticket ID`처럼 평문으로 적는다.\n- 유효한 구체값 예: location=`.project_manager/tools/additional_reviewer.py:_VERSIONED_BLOCK_RULES` ·\n  failure=`금지어 안내가 parser 목록과 어긋난다` · design=`parser 상수에서 안내를 렌더한다` ·\n  test=`tests/test_config.py` · command=`make check` · expected=`ok`.\n- 위 티켓 본문에 이미 있는 블록(지난 라운드 산출·빈 양식)을 회신에 **재인용하지 마라** —\n  이 회신에는 네가 이번에 낸 블록 하나만 있어야 한다.\n- 블록이 없거나 스키마를 어기면 엔진이 이 라운드를 돌려받지 않는다(라운드 파일 없음 · 종료코드 ≠ 0).\n\n");
    let confirmations: Vec<String> = match confirmation_ids {
        Some(ids) => ids.iter().map(|id| id.as_ref().to_string()).collect(),
        None => vec![finding_placeholder_id(role)?],
    };
    let skeleton = render_pm_review_block_skeleton(role, &confirmations, None)?;
    Ok(format!("{VERSIONED_BLOCK_HEADER}{rules}{PM_REVIEW_FIX_TEST_RULE}\n\n{skeleton}\n"))
}

// ── 지문과 경로 ──────────────────────────────────────────────────────────

/// `_target_rev_fingerprint(diff)` — `sha256:` 와 diff 글 UTF-8 바이트의 SHA-256 소문자 16진.
pub fn target_rev_fingerprint(diff: &str) -> String {
    format!("{FINGERPRINT_PREFIX}{}", sha256_hex(diff.as_bytes()))
}

/// `_MACHINE_MIRROR_RE.match(path)` — 기계 생성·설치 산출물 경로(템플릿 엔진 사본, opencode 패키지 트리).
pub fn is_machine_mirror_path(path: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^templates/[^/]+/\.project_manager/|^\.opencode/node_modules/").unwrap()).is_match(path)
}

/// `_empty_diff_guidance(paths, root)` — 빈 diff 안내. 쉼표가 든 경로 가운데 없는 것이 있으면 형식 진단을 덧붙인다. 존재 확인은
/// 쉼표 든 경로만 `exists` 로 묻고, 그 실패는 그대로 올린다.
pub fn empty_diff_guidance<S: AsRef<str>>(
    paths: &[S],
    exists: &mut dyn FnMut(&str) -> Result<bool, EngineError>,
) -> Result<String, EngineError> {
    let mut suspicious: Vec<String> = Vec::new();
    for raw in paths.iter().map(AsRef::as_ref) {
        if !raw.contains(',') || exists(raw)? {
            continue;
        }
        suspicious.push(py_repr_str(raw));
    }
    if suspicious.is_empty() {
        return Ok(EMPTY_DIFF_GUIDANCE.to_string());
    }
    Ok(format!(
        "{EMPTY_DIFF_GUIDANCE}\n  · --paths는 공백 구분 인자입니다. 콤마가 든 미존재 경로를 감지했습니다: {}\n    예: --paths a.py b.py (자동 교정하지 않음 — 콤마가 파일명인 경우를 보존).",
        suspicious.join(", ")
    ))
}

// ── 라운드 기록 판정 ─────────────────────────────────────────────────────

/// `_reserved_review_ticket_error(review_ticket, flag)` — 리뷰 집계 티켓 이름이 기록 예약 키면 거부 안내(아니면 None).
pub fn reserved_review_ticket_error(review_ticket: Option<&str>, flag: &str) -> Option<String> {
    let review_ticket = review_ticket.filter(|name| RESERVED_RECORD_KEYS.contains(name))?;
    let mut keys = RESERVED_RECORD_KEYS.to_vec();
    keys.sort();
    let keys = keys.join(", ");
    Some(format!("오류: `{flag} {review_ticket}` 는 라운드 기록의 예약 키라 리뷰 집계 티켓 이름으로 쓸 수 없습니다 (예약 키: {keys}).\n  · 그 키는 기록 최상위에서 세션 호출 예산 절이 씁니다 — 같은 이름의 리뷰 집계 티켓은 티켓별 집계와 세션 호출 예산이 서로 덮어써 라운드 상한·예산이 둘 다 조용히 무력화됩니다.\n  · 다른 리뷰 집계 티켓 이름으로 다시 실행하세요 (이름 형식 제약은 없습니다 — 예약 키만 거부)."))
}

/// Python `type(value).__name__`(JSON 값). 리뷰 라운드 기록 판정(`pm_infra::review_rounds`)도 쓴다.
pub fn python_type_name(value: &JValue) -> &'static str {
    match value {
        JValue::Null => "NoneType",
        JValue::Bool(_) => "bool",
        JValue::Int(_) | JValue::BigInt(_) => "int",
        JValue::Float(_) => "float",
        JValue::Str(_) => "str",
        JValue::Arr(_) => "list",
        JValue::Obj(_) => "dict",
    }
}

/// `_session_budget_frame_corruption(raw)` — 세션 예산 절 자체가 못 쓸 상태인지(없거나 정상이면 None).
pub fn session_budget_frame_corruption(raw: Option<&JValue>) -> Option<String> {
    match raw {
        None | Some(JValue::Null) => None,
        Some(JValue::Obj(entries)) => entries
            .iter()
            .any(|(key, _)| REVIEW_TICKET_ENTRY_MARKERS.contains(&key.as_str()))
            .then(|| format!("예약 키 `{SESSION_BUDGET_SECTION_KEY}` 자리의 옛 리뷰 집계 티켓 항목")),
        Some(other) => Some(format!("`{SESSION_BUDGET_SECTION_KEY}` 절 형식 오류({})", python_type_name(other))),
    }
}

/// `_session_budget_spent_corruption(spent)` — `spent` 가 정수가 아니거나 음수면 손상 글(null 은 None).
pub fn session_budget_spent_corruption(spent: &JValue) -> Option<String> {
    match spent {
        JValue::Null => None,
        JValue::Int(number) if *number < 0 => Some(format!("`{SESSION_BUDGET_SECTION_KEY}.spent` 음수({number})")),
        JValue::BigInt(digits) if digits.starts_with('-') => Some(format!("`{SESSION_BUDGET_SECTION_KEY}.spent` 음수({digits})")),
        JValue::Int(_) | JValue::BigInt(_) => None,
        other => Some(format!("`{SESSION_BUDGET_SECTION_KEY}.spent` 값 손상({})", jrepr(other))),
    }
}

/// `_session_budget_corruption_note(raw)` — 절 진단과 `spent` 진단을 합친 손상 글(정상·없음이면 None).
pub fn session_budget_corruption_note(raw: Option<&JValue>) -> Option<String> {
    if let Some(frame) = session_budget_frame_corruption(raw) {
        return Some(frame);
    }
    raw.and_then(|value| value.get("spent")).and_then(session_budget_spent_corruption)
}

/// `_review_ticket_names(round_records)` — 기록 최상위의 리뷰 집계 티켓 키(예약 키 뺌, 정렬). `round_records` 는 JSON 객체의
/// 칸(`pyjson::loads` 가 겹친 키를 이미 하나로 합친 것)이다.
pub fn review_ticket_names(round_records: &[(String, JValue)]) -> Vec<String> {
    let mut names: Vec<String> =
        round_records.iter().map(|(key, _)| key.clone()).filter(|key| key != SESSION_BUDGET_SECTION_KEY).collect();
    names.sort();
    names
}

/// `_recorded_round_outcomes(round_records, since)` — 기록에 남은 라운드 산출 수. `since`(UTC ISO 시각 글)를 주면 그 뒤의 것만
/// 센다(같은 꼴의 글 비교).
pub fn recorded_round_outcomes(round_records: &[(String, JValue)], since: Option<&str>) -> usize {
    let mut total = 0;
    for name in review_ticket_names(round_records) {
        let entry = round_records.iter().find(|(key, _)| *key == name).map(|(_, value)| value);
        let Some(JValue::Arr(rows)) = entry.and_then(|entry| entry.get("rounds")) else { continue };
        for row in rows {
            if !matches!(row, JValue::Obj(_)) {
                continue;
            }
            let timestamp = row.get("ts").and_then(JValue::as_str);
            if since.is_none_or(|since| timestamp.is_some_and(|timestamp| timestamp >= since)) {
                total += 1;
            }
        }
    }
    total
}

/// 라운드 결과 가운데 산출 셈이 읽는 칸(Python 결과 사전의 `ok`·`contamination`·`verdict`·`answer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundOutcomeInput<'a> {
    pub ok: bool,
    pub contaminated: bool,
    pub verdict: Option<Verdict>,
    pub answer: Option<&'a str>,
}

/// `_round_has_verdict(result)` — 통과나 반려 판정이 실제로 있었는가(실패·오염 결과는 판정이 아니다).
pub fn round_has_verdict(result: &RoundOutcomeInput) -> bool {
    if !result.ok || result.contaminated {
        return false;
    }
    result.verdict.is_some_and(|verdict| verdict.has_pass || verdict.has_must_fix)
}

/// `_round_must_fix_items(result)` — 이번 라운드가 지적한 must-fix 항목 글. 판정이 없거나 회신이 없거나 must-fix 절이 없으면
/// None, "없음" 표기는 빈 목록.
pub fn round_must_fix_items(result: &RoundOutcomeInput) -> Option<Vec<String>> {
    if !round_has_verdict(result) {
        return None;
    }
    let answer = result.answer?;
    if !has_must_fix_section(answer) {
        return None;
    }
    let items = extract_must_fix_items(answer);
    Some(if is_none_items(&items) { Vec::new() } else { items })
}

/// `_must_fix_count(result)` — 항목 수(셀 근거가 없으면 None).
pub fn must_fix_count(result: &RoundOutcomeInput) -> Option<usize> {
    round_must_fix_items(result).map(|items| items.len())
}

/// `_format_must_fix_series(series)` — must-fix 추이 표기(셀 근거가 없던 라운드는 "미상", 빈 추이는 "없음").
pub fn format_must_fix_series(series: &[Option<u64>]) -> String {
    if series.is_empty() {
        return SERIES_EMPTY.to_string();
    }
    series.iter().map(|value| value.map_or_else(|| SERIES_UNKNOWN.to_string(), |count| count.to_string())).collect::<Vec<_>>().join(" → ")
}

/// `_approval_notes(session_budget_reset, session_budget, resumed)` — 이번 실행이 적용한 승인 고지(없으면 빈 목록).
pub fn approval_notes(session_budget_reset: bool, session_budget: u64, resumed: bool) -> Vec<String> {
    let verb = if resumed { APPROVAL_RESUMED_VERB } else { APPROVAL_REFUSED_VERB };
    let mut notes = Vec::new();
    if session_budget_reset {
        notes.push(format!("세션 호출 예산 승인 {verb}: spent 리셋 (예산 {session_budget})."));
    }
    notes
}

/// `_first_output_line(result)` — 실패 사유 한 줄: 다듬은 출력의 첫 줄 앞 200글자(없으면 빈 글).
pub fn first_output_line(output: Option<&str>) -> String {
    let text = py_strip(output.unwrap_or_default());
    py_splitlines(text, false).first().map(|line| line.chars().take(FIRST_OUTPUT_LINE_LIMIT).collect()).unwrap_or_default()
}

/// `determine_exit_code(result)` — 실패나 must-fix 면 반려, 아니고 통과면 성공, 판정이 불명확하면 반려.
pub fn determine_exit_code(failed: bool, any_must_fix: bool, all_pass: bool) -> Exit {
    if failed || any_must_fix {
        return Exit::Rejected;
    }
    if all_pass {
        Exit::Success
    } else {
        Exit::Rejected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{assert_verify_command_shape, contract_string, PM_REVIEW_FIX_CONTRACT_KEYS};

    /// `test_machine_mirror_predicate_is_the_single_exclusion_rule`(R4-10 이 더함, 바꿔 옮김) — 이 술어가 보는 꼴(템플릿 엔진 사본,
    /// opencode 패키지 트리)만. `./`·역슬래시 표기 정규화와 manifest 의 어댑터 거울 행(`templates/claude_code/.claude/agents/…`)은 Python
    /// `review_diff.is_machine_mirror_path` 몫이라 이 술어의 입력이 아니다.
    #[test]
    fn machine_mirror_predicate_table() {
        for (path, mirrored) in [
            ("templates/claude_code/.project_manager/tools/board.py", true),
            ("templates/codex/.project_manager/tools/pm_delegate.py", true),
            ("templates/opencode/.project_manager/local.conf", true),
            (".opencode/node_modules/pkg/index.js", true),
            (".project_manager/tools/board.py", false),
            (".opencode/package.json", false),
            ("templates/claude_code/CLAUDE.md", false),
            ("tests/test_board_lint.py", false),
        ] {
            assert_eq!(is_machine_mirror_path(path), mirrored, "{path}");
        }
    }

    const PASS_ANSWER: &str = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n";
    const REJECT_ANSWER: &str =
        "판정: 반려\n\n**must-fix** (반드시 수정):\n- 기록 파일을 락 없이 쓴다\n- 종료 코드가 판정과 어긋난다\n\n**suggestion** (권장):\n- 주석 보강\n";

    fn outcome(ok: bool, has_pass: bool, has_must_fix: bool, answer: Option<&str>) -> RoundOutcomeInput<'_> {
        RoundOutcomeInput { ok, contaminated: false, verdict: Some(Verdict { has_must_fix, has_pass }), answer }
    }

    fn obj(entries: &[(&str, JValue)]) -> JValue {
        JValue::Obj(entries.iter().map(|(key, value)| (key.to_string(), value.clone())).collect())
    }

    /// `test_failed_result_with_partial_verdict_text_is_still_incomplete`.
    #[test]
    fn failed_result_with_partial_verdict_text_is_still_incomplete() {
        assert!(!round_has_verdict(&outcome(false, true, false, None)));
    }

    /// `test_review_ticket_names_skip_the_reserved_session_budget_key`.
    #[test]
    fn review_ticket_names_skip_the_reserved_session_budget_key() {
        let records = vec![
            ("T-0302".to_string(), obj(&[("count", JValue::Int(1))])),
            (SESSION_BUDGET_SECTION_KEY.to_string(), obj(&[("spent", JValue::Int(1))])),
        ];
        assert_eq!(review_ticket_names(&records), ["T-0302"]);
    }

    /// `test_review_ticket_entry_detection_survives_the_retired_marker_removal`.
    #[test]
    fn review_ticket_entry_detection_survives_the_retired_marker_removal() {
        let old_shape = obj(&[
            ("count", JValue::Int(4)),
            ("acked_through", JValue::Int(2)),
            ("records", JValue::Arr(Vec::new())),
            ("rounds", JValue::Arr(Vec::new())),
        ]);
        assert_eq!(
            session_budget_frame_corruption(Some(&old_shape)).as_deref(),
            Some(format!("예약 키 `{SESSION_BUDGET_SECTION_KEY}` 자리의 옛 리뷰 집계 티켓 항목").as_str())
        );
        let normal = obj(&[("id", JValue::Str("abc".into())), ("started", JValue::Null), ("spent", JValue::Int(0))]);
        assert_eq!(session_budget_frame_corruption(Some(&normal)), None);
    }

    /// `test_must_fix_count_reads_only_the_answer_channel`(Rust 입력에는 진행 로그 칸이 없어 회신만 넘긴다).
    #[test]
    fn must_fix_count_reads_only_the_answer_channel() {
        assert_eq!(must_fix_count(&outcome(true, true, false, Some(PASS_ANSWER))), Some(0));
    }

    /// `test_must_fix_count_is_null_when_the_section_is_absent`.
    #[test]
    fn must_fix_count_is_null_when_the_section_is_absent() {
        assert_eq!(must_fix_count(&outcome(true, false, true, Some("판정: 반려\n\n리뷰 본문: 락 순서가 위험합니다.\n"))), None);
        assert_eq!(must_fix_count(&outcome(true, true, false, Some(PASS_ANSWER))), Some(0));
    }

    /// `test_must_fix_count_is_null_without_a_valid_verdict`.
    #[test]
    fn must_fix_count_is_null_without_a_valid_verdict() {
        assert_eq!(must_fix_count(&outcome(false, false, false, Some(REJECT_ANSWER))), None);
        let contaminated = RoundOutcomeInput { contaminated: true, ..outcome(true, false, true, Some(REJECT_ANSWER)) };
        assert_eq!(must_fix_count(&contaminated), None);
        assert_eq!(must_fix_count(&outcome(false, false, false, None)), None);
        assert_eq!(must_fix_count(&outcome(true, false, true, Some(REJECT_ANSWER))), Some(2));
    }

    /// `test_prompt_requires_concrete_fix_contract_values`.
    #[test]
    fn prompt_requires_concrete_fix_contract_values() {
        let requirement = versioned_block_requirement::<&str>(None, None).unwrap();
        assert!(requirement.contains("여섯 문자열은 모두 **구체값**"));
        assert!(requirement.contains("JSON 문자열 값에는 `<` 또는 `>` 문자를 아예 쓰지 마라"));
        assert!(requirement.find("parser 금지어(").unwrap() < requirement.find("```pm-review-v1").unwrap());
        let forbidden = requirement.split_once("parser 금지어(").unwrap().1.split_once(')').unwrap().0;
        for word in CONTRACT_PLACEHOLDER_WORDS {
            assert!(forbidden.contains(word), "{word}");
        }
        let example = requirement.split_once("- 유효한 구체값 예:").unwrap().1.split_once("\n- 위 티켓 본문").unwrap().0;
        assert!(!example.contains("pytest"));
        assert!(!Regex::new(r"<[^>\n]+>").unwrap().is_match(example));
        let pairs: Vec<(String, String)> = Regex::new(r"(location|failure|design|test|command|expected)=`([^`]*)`")
            .unwrap()
            .captures_iter(example)
            .map(|found| (found[1].to_string(), found[2].to_string()))
            .collect();
        assert_eq!(pairs.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), PM_REVIEW_FIX_CONTRACT_KEYS);
        for (key, value) in &pairs {
            let json = JValue::Str(value.clone());
            assert_eq!(&contract_string(Some(&json), &format!("example.{key}")).unwrap(), value);
        }
        let command = &pairs.iter().find(|(key, _)| key == "command").unwrap().1;
        assert_verify_command_shape(command, "example.command").unwrap();
        assert!(requirement.ends_with("\n\n"));
    }

    /// `test_comma_guidance_requires_comma_and_missing_element`(파일 대신 존재 콜백).
    #[test]
    fn comma_guidance_requires_comma_and_missing_element() {
        let present = ["exists.py", "valid,name.py", "second.py"];
        let mut exists = |path: &str| -> Result<bool, EngineError> { Ok(present.contains(&path)) };
        let suspicious = empty_diff_guidance(&["exists.py,second.py"], &mut exists).unwrap();
        let ordinary = empty_diff_guidance(&["missing.py"], &mut exists).unwrap();
        let legitimate = empty_diff_guidance(&["valid,name.py"], &mut exists).unwrap();
        assert!(suspicious.contains("공백 구분"));
        assert!(!ordinary.contains("공백 구분"));
        assert!(!legitimate.contains("공백 구분"));
    }
}

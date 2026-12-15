//! 기록 경계 보충 항목과 컨텍스트 복구 글·상한, ctx 사용률·구간 규칙 (Python `domain/ctx_recovery.py`).
//!
//! checkpoint 항목의 빈 양식(R5-02), 세 하네스가 함께 쓰는 ctx 안내 글과 연속성 안내, 쓴 %·구간 판정, 세션·경계 키, snapshot 의 진행 중
//! 작업 줄과 이중 상한 자르기를 둔다. 머리 꼴은 핸드오프 수집(`handoff_text::collect_session_entries`)이 읽는 꼴과 같아야 한다.
//! 글의 명령 표기는 Rust 판 이름(`pm log …`, `pm delegate …`)이다(설계 다른 동작 1). `rotation_due` 는 relay 만 부르므로 옮기지
//! 않는다(U5 가정). 글자 수는 Python 처럼 코드 포인트로 센다.

use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use pm_pycompat::pyjson::{dumps_str, dumps_str_ascii, py_str_value, JValue};

/// log 머리의 task 태그 앞머리(`(task:<이름>)`). 핸드오프 수집과 같은 값이다.
pub use crate::handoff_text::TASK_TAG_PREFIX;

/// checkpoint 를 남긴 계기.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointTrigger {
    Manual,
    Compaction,
}

impl CheckpointTrigger {
    /// 머리 끝의 계기 글(`--trigger` 값과 같다).
    pub fn as_str(self) -> &'static str {
        match self {
            CheckpointTrigger::Manual => "manual",
            CheckpointTrigger::Compaction => "compaction",
        }
    }
}

/// `build_checkpoint_entry(task, trigger, date)` — `## [<날짜>] checkpoint | (task:<task>) — <계기>` 머리와 뼈대 두 줄. 앞 빈 줄은
/// 부르는 쪽이 붙인다.
pub fn build_checkpoint_entry(task: &str, trigger: CheckpointTrigger, date: &str) -> String {
    format!(
        "## [{date}] checkpoint | ({TASK_TAG_PREFIX}{task}) — {}\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n",
        trigger.as_str()
    )
}

// ── 하네스·구간 ──────────────────────────────────────────────────────────

/// ctx 관측을 보내는 하네스 셋(Python `CTX_HARNESSES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtxHarness {
    Claude,
    Codex,
    Opencode,
}

impl CtxHarness {
    pub const ALL: [CtxHarness; 3] = [CtxHarness::Claude, CtxHarness::Codex, CtxHarness::Opencode];

    pub fn as_str(self) -> &'static str {
        match self {
            CtxHarness::Claude => "claude",
            CtxHarness::Codex => "codex",
            CtxHarness::Opencode => "opencode",
        }
    }
}

impl std::str::FromStr for CtxHarness {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        CtxHarness::ALL.into_iter().find(|harness| harness.as_str() == text).ok_or(())
    }
}

/// 안내 글의 강도와 경계 종류(`pm log ctx-guidance --level` 값 넷).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuidanceLevel {
    Warn,
    Warn2,
    Final,
    Precompact,
}

impl GuidanceLevel {
    pub const ALL: [GuidanceLevel; 4] = [GuidanceLevel::Warn, GuidanceLevel::Warn2, GuidanceLevel::Final, GuidanceLevel::Precompact];

    pub fn as_str(self) -> &'static str {
        match self {
            GuidanceLevel::Warn => "warn",
            GuidanceLevel::Warn2 => "warn2",
            GuidanceLevel::Final => "final",
            GuidanceLevel::Precompact => "precompact",
        }
    }

    /// 머리 꼬리표(`[ctx-warn]` 등의 안쪽).
    fn label(self) -> &'static str {
        match self {
            GuidanceLevel::Warn => "ctx-warn",
            GuidanceLevel::Warn2 => "ctx-warn/강화",
            GuidanceLevel::Final => "ctx-warn/최종",
            GuidanceLevel::Precompact => "ctx-checkpoint",
        }
    }
}

impl std::str::FromStr for GuidanceLevel {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        GuidanceLevel::ALL.into_iter().find(|level| level.as_str() == text).ok_or(())
    }
}

/// 쓴 % 의 구간. `Stop` 의 안내와 구간 표식 이름은 `final` 이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtxLevel {
    Ok,
    Warn,
    Warn2,
    Stop,
}

impl CtxLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            CtxLevel::Ok => "ok",
            CtxLevel::Warn => "warn",
            CtxLevel::Warn2 => "warn2",
            CtxLevel::Stop => "stop",
        }
    }

    /// 이 구간이 내는 안내(ok 는 없음).
    pub fn guidance_level(self) -> Option<GuidanceLevel> {
        match self {
            CtxLevel::Ok => None,
            CtxLevel::Warn => Some(GuidanceLevel::Warn),
            CtxLevel::Warn2 => Some(GuidanceLevel::Warn2),
            CtxLevel::Stop => Some(GuidanceLevel::Final),
        }
    }
}

/// 두 경고 비율(쓴 %, `ctx.checkpoint_at_pct`·`ctx.precompact_at_pct`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtxThresholds {
    pub checkpoint_at_pct: i64,
    pub precompact_at_pct: i64,
}

// ── 상수 ────────────────────────────────────────────────────────────────

/// snapshot 한 번의 전체 시간 상한(초).
pub const SNAPSHOT_TIMEOUT_SECS: f64 = 3.0;
/// snapshot 글의 글자 수 상한.
pub const SNAPSHOT_MAX_CHARS: usize = 8_000;
/// snapshot 글의 UTF-8 바이트 상한.
pub const SNAPSHOT_MAX_BYTES: usize = 24_000;
/// 열린 할 일 절에 보이는 줄 수.
pub const TODO_MAX_SHOWN: usize = 8;
/// 작업 중 변경 조회의 git 호출 상한.
pub const WIP_PROBE_MAX_CALLS: usize = 3;
/// 작업 중 변경 조회 한 번의 시간 상한(초).
pub const WIP_PROBE_TIMEOUT_SECS: f64 = 1.0;
/// 2단 경고 임계 마진(%p) — warn2 구간은 max(precompact_at − 이 값, checkpoint_at) 이상이다.
pub const CTX_WARN2_MARGIN_PCT: i64 = 3;
/// snapshot 정체성 절의 머리.
pub const SNAPSHOT_IDENTITY_HEADING: &str = "## PM 정체성 (compaction 복구)";
/// 진행 중 작업 줄마다 보이는 항목 수(돌려받지 않은 라운드 준비·미마감 raw·claimed 티켓·작업 중 변경).
pub const INFLIGHT_UNCOLLECTED_SHOWN: usize = 3;
pub const INFLIGHT_RAW_SHOWN: usize = 3;
pub const INFLIGHT_CLAIMED_SHOWN: usize = 12;
pub const INFLIGHT_SLOT_SHOWN: usize = 4;
/// 진행 중 작업 줄 하나의 글자 수 상한.
pub const INFLIGHT_MAX_LINE_CHARS: usize = 200;
/// 진행 중 작업 절 몸통의 줄 수 상한.
pub const INFLIGHT_MAX_LINES: usize = 8;
/// 세션 키 길이 상한(표식·기록 파일 이름).
const SESSION_KEY_MAX_CHARS: usize = 64;
/// 경계 키 길이 상한.
const MARKER_KEY_MAX_CHARS: usize = 96;
/// 키가 비었을 때의 이름.
const UNKNOWN_KEY: &str = "unknown";
/// 쓴 % 의 위 끝.
const USED_PCT_MAX: i64 = 100;

macro_rules! required_auto {
    () => {
        "압축은 자동이고 세션은 그대로 이어진다"
    };
}
macro_rules! required_handoff {
    () => {
        "핸드오프는 사용자 명시 지시로만 한다"
    };
}
macro_rules! required_scope {
    () => {
        "컨텍스트 잔량은 작업 범위·중단 결정의 입력이 아니며 checkpoint 기록은 진행 중 작업과 병행하고 진행 중 작업은 계속한다. 세션 종료·작업 축소는 사용자 지시로만 한다"
    };
}
macro_rules! continuity {
    () => {
        concat!(
            required_auto!(),
            ". checkpoint는 압축 후 서사 복구용이지 종료 신호가 아니다. ",
            required_handoff!(),
            ". ",
            required_scope!(),
            "."
        )
    };
}

/// 모든 안내가 담아야 하는 표현 셋.
pub const CTX_GUARD_REQUIRED_EXPRESSIONS: [&str; 3] = [required_auto!(), required_handoff!(), required_scope!()];
/// 세 하네스가 함께 쓰는 연속성 안내(정책 글의 단일 진실).
pub const CTX_GUARD_CONTINUITY_GUIDANCE: &str = continuity!();
/// 압축 앞 기록 줄(breadcrumb).
pub const PRECOMPACT_BREADCRUMB: &str = concat!("\n> ⚠ auto-compact 발생 — ", continuity!(), "\n");
/// snapshot 의 늘 남기는 절.
pub const SNAPSHOT_HEARSAY_WARNING: &str = concat!(
    "## 전언 경고 (요약 속 단언은 미검증)\n",
    "- 압축 요약이 남긴 \"불가·없음·누구 몫·이미 됨\"은 근거가 지워진 전언이다. 행동 전제로 삼기 전에 실측 1회.\n",
    "- 접근 경로·환경·선례는 CLAUDE.md 와 `pm log tail`, log/current.md 검색으로 확인한다.\n",
    "- 이 절은 판단 재료다. 진행 중 작업은 계속한다.\n"
);

// ── 안내 글 ──────────────────────────────────────────────────────────────

/// `build_ctx_guard_guidance(level, used_pct=, precompact_at_pct=)` — 구간은 표현 강도만 다르고 정책은 연속성 안내 한 상수에서 온다.
/// 쓴 % 는 받은 값 그대로(음수도) 적고, 압축 임박 경고 비율은 final 에만 적는다.
pub fn build_ctx_guard_guidance(level: GuidanceLevel, used_pct: Option<i64>, precompact_at_pct: Option<i64>) -> String {
    let (status, command) = if level == GuidanceLevel::Precompact {
        (
            "compaction 경계가 감지됐다. ".to_string(),
            "checkpoint 빈 양식이 생성됐다면 현재 구간·서사 불릿을 보충한다. 빈 양식이 없으면 \
             `pm log checkpoint --task <task> --trigger compaction`으로 기록한다. "
                .to_string(),
        )
    } else {
        let mut status = String::new();
        if let Some(used) = used_pct {
            status = format!("컨텍스트 사용 {used}%");
            if let (GuidanceLevel::Final, Some(precompact)) = (level, precompact_at_pct) {
                status.push_str(&format!(" (압축 임박 경고 {precompact}% 이상)"));
            }
            status.push_str(". ");
        }
        let trigger = if level == GuidanceLevel::Final { " --trigger compaction" } else { "" };
        (
            status,
            format!(
                "checkpoint 기록 권고 구간이다. `pm log checkpoint --task <task>{trigger}`으로 현재 구간·서사를 기록한다. \
                 `<task>`에는 현재 task 이름을 사용한다. "
            ),
        )
    };
    format!("[{}] {status}{command}{CTX_GUARD_CONTINUITY_GUIDANCE}", level.label())
}

// ── 쓴 %·구간 ────────────────────────────────────────────────────────────

/// `context_used_pct(tokens, budget)` — tokens/E×100 을 동률 짝수 반올림하고 0~100 으로 자른다. 토큰 0(미측정)과 E 0 이하는 0.
pub fn context_used_pct(tokens: u64, budget: i64) -> i64 {
    if tokens == 0 || budget <= 0 {
        return 0;
    }
    let used = (tokens as f64 / budget as f64 * 100.0).round_ties_even();
    if used >= USED_PCT_MAX as f64 {
        USED_PCT_MAX
    } else {
        // 양수 나눗셈이라 0 이상 100 미만이다.
        used as i64
    }
}

/// `warn2_threshold` — max(precompact_at − 마진, checkpoint_at).
pub fn warn2_threshold(thresholds: CtxThresholds) -> i64 {
    thresholds.precompact_at_pct.saturating_sub(CTX_WARN2_MARGIN_PCT).max(thresholds.checkpoint_at_pct)
}

/// `classify(used_pct, budget)` — 세 경계는 모두 그 값을 포함한다.
pub fn classify(used_pct: i64, thresholds: CtxThresholds) -> CtxLevel {
    if used_pct >= thresholds.precompact_at_pct {
        CtxLevel::Stop
    } else if used_pct >= warn2_threshold(thresholds) {
        CtxLevel::Warn2
    } else if used_pct >= thresholds.checkpoint_at_pct {
        CtxLevel::Warn
    } else {
        CtxLevel::Ok
    }
}

// ── 키 ──────────────────────────────────────────────────────────────────

/// 파일 이름 안전 글자(Python `str.isalnum()` 대신 `char::is_alphanumeric`, 다른 동작 16)·`-`·`_` 만 `limit` 글자까지, 비면 `unknown`.
fn safe_key(value: &str, limit: usize) -> String {
    let safe: String = value.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').take(limit).collect();
    if safe.is_empty() {
        UNKNOWN_KEY.to_string()
    } else {
        safe
    }
}

/// `safe_session_id` — 앞뒤 공백을 뗀 세션 ID 의 안전 글자 64자.
pub fn safe_session_id(session_id: &str) -> String {
    safe_key(py_strip(session_id), SESSION_KEY_MAX_CHARS)
}

/// `_safe_marker_key` — 경계·범위 값의 안전 글자 96자(공백을 떼지 않는다).
pub fn safe_marker_key(value: &str) -> String {
    safe_key(value, MARKER_KEY_MAX_CHARS)
}

// ── 진행 중 작업 줄 ──────────────────────────────────────────────────────

/// 줄 하나로 바꿀 글자 — C0 제어 글자(`\x00`~`\x1f`), DEL 과 C1 제어 글자(`\x7f`~`\x9f`), 줄·문단 구분자(U+2028·U+2029).
/// `py_splitlines` 의 줄 경계(LF, CR, VT, FF, `\x1c`~`\x1e`, U+0085, U+2028, U+2029)를 모두 덮는다. Python 판은 `\x00`~`\x1f`·`\x7f`
/// 만 바꿔 U+0085·U+2028·U+2029 가 남는다(다른 동작 17).
fn is_inflight_control(c: char) -> bool {
    c <= '\x1f' || ('\x7f'..='\u{9f}').contains(&c) || c == '\u{2028}' || c == '\u{2029}'
}

/// `_inflight_safe_text` — 줄로 바꿀 글자(`is_inflight_control`)가 이어진 자리를 공백 하나로 바꾸고 앞뒤 공백을 뗀다. 기록·설정·인자에서
/// 읽어 한 줄 글에 넣는 값은 모두 이 함수를 거친다(snapshot·모델 바뀜 안내·미해소 안내, 다른 동작 17~19).
pub fn inflight_safe_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_run = false;
    for c in value.chars() {
        if is_inflight_control(c) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    py_strip(&out).to_string()
}

/// `_fold_join` — 앞 `shown` 개만 ` · ` 로 잇고 나머지는 `외 N<unit>`.
pub fn fold_join(items: &[String], shown: usize, unit: &str) -> String {
    let head = &items[..items.len().min(shown)];
    let mut text = head.join(" · ");
    let remaining = items.len() - head.len();
    if remaining > 0 {
        text.push_str(&format!(" 외 {remaining}{unit}"));
    }
    text
}

/// 앞 `count` 글자.
fn first_chars(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// `_inflight_capped_line` — 줄 상한을 넘으면 `content` 만 잘라 `…` 를 붙인다(접두·꼬리는 둔다).
pub fn inflight_capped_line(prefix: &str, content: &str, suffix: &str) -> String {
    let line = format!("{prefix}{content}{suffix}");
    if line.chars().count() <= INFLIGHT_MAX_LINE_CHARS {
        return line;
    }
    let fixed = prefix.chars().count() + suffix.chars().count() + 1;
    if fixed >= INFLIGHT_MAX_LINE_CHARS {
        return first_chars(&line, INFLIGHT_MAX_LINE_CHARS).to_string();
    }
    format!("{prefix}{}…{suffix}", first_chars(content, INFLIGHT_MAX_LINE_CHARS - fixed))
}

/// 행 칸의 Python `str(row[key])`(없으면 `None`).
fn field_text(row: &JValue, key: &str) -> String {
    py_str_value(row.get(key))
}

/// `_uncollected_copies_line` — 돌려받지 않은 라운드 준비 줄(라벨은 줄 경계를 접는다).
pub fn uncollected_copies_line(rows: &[JValue]) -> String {
    let prefix = "- 돌려받지 않은 라운드 준비 ";
    let suffix = " → `pm delegate ticket copies --uncollected`";
    if rows.is_empty() {
        return inflight_capped_line(prefix, "0건", suffix);
    }
    let labels: Vec<String> = rows
        .iter()
        .map(|row| inflight_safe_text(&format!("{} {}#{}", field_text(row, "ticket"), field_text(row, "role"), field_text(row, "ordinal"))))
        .collect();
    let content = format!("{}건: {}", rows.len(), fold_join(&labels, INFLIGHT_UNCOLLECTED_SHOWN, "건"));
    inflight_capped_line(prefix, &content, suffix)
}

/// `_unfinished_raw_line` — 미마감 위임 raw 줄(칸과 기록 파일 경로는 줄 경계를 접은 `str(값)`).
pub fn unfinished_raw_line(rows: &[JValue], record_path: &str) -> String {
    let record_path = inflight_safe_text(record_path);
    let prefix = "- 미마감 위임 raw ";
    let suffix = " → `pm delegate raw --unfinished`";
    if rows.is_empty() {
        return inflight_capped_line(prefix, &format!("0건 (기록 파일: {record_path})"), suffix);
    }
    let labels: Vec<String> = rows
        .iter()
        .map(|row| {
            format!(
                "{} {}/{}",
                inflight_safe_text(&field_text(row, "started_at")),
                inflight_safe_text(&field_text(row, "surface")),
                inflight_safe_text(&field_text(row, "harness"))
            )
        })
        .collect();
    let content = format!("{}건: {} (기록 파일: {record_path})", rows.len(), fold_join(&labels, INFLIGHT_RAW_SHOWN, "건"));
    inflight_capped_line(prefix, &content, suffix)
}

/// `_claimed_tickets_line` — claimed 티켓 ID 줄(제어 글자를 접고 정렬).
pub fn claimed_tickets_line(ticket_ids: &[String]) -> String {
    let prefix = "- claimed 티켓 ";
    if ticket_ids.is_empty() {
        return format!("{prefix}0건");
    }
    let mut safe: Vec<String> = ticket_ids.iter().map(|id| inflight_safe_text(id)).collect();
    safe.sort();
    let folded = fold_join(&safe, INFLIGHT_CLAIMED_SHOWN, "건");
    inflight_capped_line(prefix, &format!("{}건: {folded}", ticket_ids.len()), "")
}

// ── snapshot 상한 ────────────────────────────────────────────────────────

fn within_limits(text: &str) -> bool {
    text.chars().count() <= SNAPSHOT_MAX_CHARS && text.len() <= SNAPSHOT_MAX_BYTES
}

/// 조건을 만족하는 가장 긴 앞 글자 수(조건은 글자 수에 대해 단조라 이분 탐색).
fn longest_prefix(total: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0usize, total);
    while low < high {
        let middle = (low + high).div_ceil(2);
        if fits(middle) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    low
}

/// `_truncate_snapshot_text` — 글자·UTF-8 경계를 지키며 앞을 남긴다.
fn truncate_snapshot_text(text: &str) -> String {
    let text = first_chars(text, SNAPSHOT_MAX_CHARS);
    if text.len() <= SNAPSHOT_MAX_BYTES {
        return text.to_string();
    }
    let count = longest_prefix(text.chars().count(), |count| first_chars(text, count).len() <= SNAPSHOT_MAX_BYTES);
    first_chars(text, count).to_string()
}

/// `f"{trimmed}\n{suffix}" if trimmed else suffix`.
fn join_kept(trimmed: &str, suffix: &str) -> String {
    if trimmed.is_empty() {
        suffix.to_string()
    } else {
        format!("{trimmed}\n{suffix}")
    }
}

/// `_truncate_identity_keeping_suffix` — 늘 남기는 꼬리를 온전히 붙이고 정체성 절만 자른다.
fn truncate_identity_keeping_suffix(identity: &str, suffix: &str) -> String {
    if suffix.is_empty() {
        return truncate_snapshot_text(&format!("{}\n", py_rstrip(identity)));
    }
    let combined = join_kept(py_rstrip(identity), suffix);
    if within_limits(&combined) {
        return combined;
    }
    let count = longest_prefix(identity.chars().count(), |count| {
        within_limits(&join_kept(py_rstrip(first_chars(identity, count)), suffix))
    });
    join_kept(py_rstrip(first_chars(identity, count)), suffix)
}

/// `cap_snapshot_sections(identity, sections, required=)` — 뒤 절부터 통째로 빼고, 앞 `required` 절은 빼지 않으며 그래도 넘치면 정체성
/// 절을 잘라 이중 상한을 지킨다.
pub fn cap_snapshot_sections(identity: &str, sections: &[String], required: usize) -> String {
    let mut kept: Vec<&str> = sections.iter().map(String::as_str).collect();
    while kept.len() > required {
        let joined = std::iter::once(identity).chain(kept.iter().copied()).collect::<Vec<_>>().join("\n");
        let text = format!("{}\n", py_rstrip(&joined));
        if within_limits(&text) {
            return text;
        }
        kept.pop();
    }
    let required_text = if kept.is_empty() { String::new() } else { format!("{}\n", py_rstrip(&kept.join("\n"))) };
    truncate_identity_keeping_suffix(identity, &required_text)
}

/// 하네스 훅 봉투 `{"systemMessage":<글>,"suppressOutput":false}`(한 줄, 구분자 공백 없음). `ascii` 면 ASCII 이스케이프.
pub fn hook_envelope(text: &str, ascii: bool) -> String {
    let message = if ascii { dumps_str_ascii(text) } else { dumps_str(text) };
    format!("{{\"systemMessage\":{message},\"suppressOutput\":false}}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    /// Python 시험의 끝맺음 낱말 금지 정규식 셋.
    fn forbidden_patterns() -> Vec<regex::Regex> {
        [r"마무리", r"새\s*(?:큰\s*)?작업.{0,20}(?:시작하지|시작\s*말)", r"현재\s*서사\s*기록.{0,20}우선"]
            .iter()
            .map(|pattern| regex::Regex::new(pattern).unwrap())
            .collect()
    }

    /// Python `CTX_GUARD_FORBIDDEN_EXPRESSIONS`(시험만 쓴다, 옮기지 않은 상수의 값).
    const FORBIDDEN_EXPRESSION: &str = "새 큰 작업보다 현재 서사 기록을 우선";

    const TH: CtxThresholds = CtxThresholds { checkpoint_at_pct: 70, precompact_at_pct: 80 };

    fn all_levels(used: i64, precompact: i64) -> Vec<String> {
        GuidanceLevel::ALL.iter().map(|level| build_ctx_guard_guidance(*level, Some(used), Some(precompact))).collect()
    }

    /// `test_build_checkpoint_entry_explicit_date_is_deterministic`.
    #[test]
    fn build_checkpoint_entry_explicit_date_is_deterministic() {
        let entry = build_checkpoint_entry("t1", CheckpointTrigger::Manual, "2026-08-05");
        assert_eq!(entry, build_checkpoint_entry("t1", CheckpointTrigger::Manual, "2026-08-05"));
        assert!(entry.starts_with("## [2026-08-05] checkpoint | (task:t1) — manual\n"), "{entry}");
    }

    /// `test_checkpoint_task_header_remains_byte_compatible` — 머리와 뼈대 두 줄의 바이트(측정 L24 의 덧붙임에서 앞 개행을 뺀 값).
    #[test]
    fn checkpoint_task_header_remains_byte_compatible() {
        assert_eq!(
            build_checkpoint_entry("main", CheckpointTrigger::Manual, "2026-12-11"),
            "## [2026-12-11] checkpoint | (task:main) — manual\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n"
        );
    }

    /// 압축 계기의 머리(`test_cmd_checkpoint_appends_explicit_compaction_trigger` 의 머리 몫).
    #[test]
    fn compaction_trigger_header() {
        assert_eq!(CheckpointTrigger::Compaction.as_str(), "compaction");
        assert!(build_checkpoint_entry("orch-dev-T0547", CheckpointTrigger::Compaction, "2026-12-11")
            .starts_with("## [2026-12-11] checkpoint | (task:orch-dev-T0547) — compaction\n\n- 구간: "));
    }

    /// `test_policy_constant_states_auto_continuation_and_user_only_handoff`.
    #[test]
    fn policy_constant_states_auto_continuation_and_user_only_handoff() {
        let policy = CTX_GUARD_CONTINUITY_GUIDANCE;
        assert_eq!(CTX_GUARD_REQUIRED_EXPRESSIONS.len(), 3);
        for needle in [
            "압축은 자동",
            "세션은 그대로 이어진다",
            "checkpoint는 압축 후 서사 복구용이지 종료 신호가 아니다",
            "핸드오프는 사용자 명시 지시로만 한다",
            "컨텍스트 잔량은 작업 범위·중단 결정의 입력이 아니",
            "checkpoint 기록은 진행 중 작업과 병행",
            "진행 중 작업은 계속한다",
            "세션 종료·작업 축소는 사용자 지시로만 한다",
        ] {
            assert!(policy.contains(needle), "{needle}");
        }
        assert_eq!(
            policy,
            format!(
                "{}. checkpoint는 압축 후 서사 복구용이지 종료 신호가 아니다. {}. {}.",
                CTX_GUARD_REQUIRED_EXPRESSIONS[0], CTX_GUARD_REQUIRED_EXPRESSIONS[1], CTX_GUARD_REQUIRED_EXPRESSIONS[2]
            )
        );
    }

    /// `test_every_ctx_level_includes_shared_policy_and_no_winding_down_phrase` (펼침 4).
    #[test]
    fn every_ctx_level_includes_shared_policy_and_no_winding_down_phrase() {
        for text in all_levels(82, 80) {
            assert!(text.contains(CTX_GUARD_CONTINUITY_GUIDANCE), "{text}");
            assert!(!forbidden_patterns().iter().any(|pattern| pattern.is_match(&text)), "{text}");
        }
    }

    /// `test_forbidden_winding_down_phrases_are_absent_from_rendered_outputs` (펼침 4).
    #[test]
    fn forbidden_winding_down_phrases_are_absent_from_rendered_outputs() {
        for text in all_levels(82, 80) {
            assert!(!forbidden_patterns().iter().any(|pattern| pattern.is_match(&text)), "{text}");
            assert!(!text.contains(FORBIDDEN_EXPRESSION), "{text}");
        }
    }

    /// `test_ctx_guidance_all_levels_preserve_required_and_forbid_accident_phrase` (펼침 4).
    #[test]
    fn ctx_guidance_all_levels_preserve_required_and_forbid_accident_phrase() {
        assert!(!CTX_GUARD_CONTINUITY_GUIDANCE.contains(FORBIDDEN_EXPRESSION));
        for text in all_levels(92, 80) {
            for required in CTX_GUARD_REQUIRED_EXPRESSIONS {
                assert!(CTX_GUARD_CONTINUITY_GUIDANCE.contains(required));
                assert!(text.contains(required), "{text}");
            }
            assert!(!text.contains(FORBIDDEN_EXPRESSION));
        }
    }

    /// `test_precompact_breadcrumb_is_continuation_not_handoff_completion_signal`.
    #[test]
    fn precompact_breadcrumb_is_continuation_not_handoff_completion_signal() {
        assert!(PRECOMPACT_BREADCRUMB.contains("auto-compact 발생"));
        assert!(CTX_GUARD_REQUIRED_EXPRESSIONS.iter().all(|required| PRECOMPACT_BREADCRUMB.contains(required)));
        assert!(!PRECOMPACT_BREADCRUMB.contains("수동 핸드오프") && !PRECOMPACT_BREADCRUMB.contains("미완"));
        assert_eq!(PRECOMPACT_BREADCRUMB, format!("\n> ⚠ auto-compact 발생 — {CTX_GUARD_CONTINUITY_GUIDANCE}\n"));
    }

    /// 안내 다섯 꼴의 바이트 수(설계 표 2-2 의 Rust 바이트)와 머리.
    #[test]
    fn guidance_bytes_match_measured_lengths() {
        let cases = [
            (GuidanceLevel::Warn, None, None, 594, "[ctx-warn] checkpoint 기록 권고 구간이다. `pm log checkpoint --task <task>`으로 "),
            (GuidanceLevel::Warn, Some(75), Some(80), 619, "[ctx-warn] 컨텍스트 사용 75%. checkpoint"),
            (GuidanceLevel::Warn2, Some(78), Some(80), 626, "[ctx-warn/강화] 컨텍스트 사용 78%. "),
            (GuidanceLevel::Final, Some(92), Some(80), 681, "[ctx-warn/최종] 컨텍스트 사용 92% (압축 임박 경고 80% 이상). "),
            (GuidanceLevel::Precompact, None, None, 652, "[ctx-checkpoint] compaction 경계가 감지됐다. checkpoint 빈 양식이"),
        ];
        for (level, used, precompact, bytes, head) in cases {
            let text = build_ctx_guard_guidance(level, used, precompact);
            assert_eq!(text.len(), bytes, "{text}");
            assert!(text.starts_with(head), "{text}");
            assert!(text.ends_with(CTX_GUARD_CONTINUITY_GUIDANCE));
        }
        assert!(build_ctx_guard_guidance(GuidanceLevel::Final, Some(92), None).contains("`pm log checkpoint --task <task> --trigger compaction`으로"));
    }

    /// 명령 표기(다른 동작 1): 안내 넷·전언 경고·기록 줄에 Python 진입 이름과 `py -3` 안내가 없다.
    #[test]
    fn texts_use_pm_command_notation() {
        let mut texts = all_levels(75, 80);
        texts.extend([SNAPSHOT_HEARSAY_WARNING.to_string(), PRECOMPACT_BREADCRUMB.to_string()]);
        texts.push(uncollected_copies_line(&[]));
        texts.push(unfinished_raw_line(&[], "x"));
        for text in texts {
            for old in ["python3", ".py", "py -3", "Windows", "pm-config"] {
                assert!(!text.contains(old), "{old}: {text}");
            }
        }
        assert!(SNAPSHOT_HEARSAY_WARNING.contains("CLAUDE.md 와 `pm log tail`, log/current.md 검색으로"));
    }

    /// `test_ctx_guidance_takes_used_and_precompact_at` 의 안내 몫 — 비율은 final 에만, 쓴 % 는 음수도 그대로.
    #[test]
    fn final_ratio_only_in_final_and_used_pct_verbatim() {
        assert!(build_ctx_guard_guidance(GuidanceLevel::Final, Some(82), Some(80)).contains("컨텍스트 사용 82% (압축 임박 경고 80% 이상)"));
        assert!(!build_ctx_guard_guidance(GuidanceLevel::Warn, Some(72), Some(80)).contains("압축 임박 경고"));
        assert!(build_ctx_guard_guidance(GuidanceLevel::Warn, Some(-5), None).contains("컨텍스트 사용 -5%. "));
        assert!(!build_ctx_guard_guidance(GuidanceLevel::Precompact, Some(82), Some(80)).contains("82"));
        assert_eq!("warn2".parse::<GuidanceLevel>(), Ok(GuidanceLevel::Warn2));
        assert!("stop".parse::<GuidanceLevel>().is_err());
    }

    /// `test_classify_boundaries`.
    #[test]
    fn classify_boundaries() {
        let th = CtxThresholds { checkpoint_at_pct: 80, precompact_at_pct: 90 };
        let table = [(50, "ok"), (80, "warn"), (79, "ok"), (86, "warn"), (87, "warn2"), (89, "warn2"), (90, "stop"), (91, "stop")];
        for (used, level) in table {
            assert_eq!(classify(used, th).as_str(), level, "{used}");
        }
    }

    /// `test_nudge2_threshold_derivation`.
    #[test]
    fn nudge2_threshold_derivation() {
        assert_eq!(CTX_WARN2_MARGIN_PCT, 3);
        let at = |checkpoint, precompact| warn2_threshold(CtxThresholds { checkpoint_at_pct: checkpoint, precompact_at_pct: precompact });
        assert_eq!((at(70, 80), at(80, 90), at(79, 80), at(78, 80)), (77, 87, 79, 78));
        assert_eq!(at(0, i64::MIN), 0, "뺄셈 넘침 없음");
    }

    /// `test_level_rounding_table` 의 순수 몫(회전 판정은 relay 몫이라 옮기지 않음, U5).
    #[test]
    fn level_rounding_table() {
        let rounding = [((1, 200), 0), ((3, 200), 2), ((5, 200), 2), ((139, 200), 70), ((141, 200), 70), ((143, 200), 72),
            ((400_000, 200_000), 100), ((0, 200_000), 0), ((15_328, 0), 0), ((15_328, 20_000), 77), ((15_328, -1), 0)];
        for ((tokens, budget), used) in rounding {
            assert_eq!(context_used_pct(tokens, budget), used, "{tokens}/{budget}");
        }
        let table = [(69, "ok"), (70, "warn"), (76, "warn"), (77, "warn2"), (79, "warn2"), (80, "stop"), (100, "stop")];
        for (used, level) in table {
            assert_eq!(classify(used, TH).as_str(), level);
        }
        assert_eq!(classify(context_used_pct(795, 1000), TH), CtxLevel::Stop);
        assert_eq!(CtxLevel::Stop.guidance_level(), Some(GuidanceLevel::Final));
        assert_eq!(CtxLevel::Ok.guidance_level(), None);
    }

    /// 측정 `used-pct.json` 의 값(동률 짝수, 0~100 자르기, u64 끝).
    #[test]
    fn used_pct_rounds_ties_to_even_and_clamps() {
        let e = 200_000;
        assert_eq!([1_000, 1_001, 139_000, 141_000, 199_999, 200_001, u64::MAX].map(|t| context_used_pct(t, e)), [0, 1, 70, 70, 100, 100, 100]);
        assert_eq!([1, 2, 3].map(|t| context_used_pct(t, 3)), [33, 67, 100]);
        let odd: Vec<i64> = (1..=21).step_by(2).map(|t| context_used_pct(t, 200)).collect();
        assert_eq!(odd, [0, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10]);
        assert_eq!(context_used_pct(139_000, 200_000), 70, "69.5 는 70 (69 아님)");
        assert_eq!(context_used_pct(1, i64::MAX), 0);
    }

    /// `test_sanitize_session_id_matches_hook_rule`.
    #[test]
    fn sanitize_session_id_matches_hook_rule() {
        assert!(!safe_session_id("../../etc/passwd").contains('/'));
        assert_eq!(safe_session_id("a/b"), "ab");
        assert_eq!(safe_session_id("  "), "unknown");
        assert_eq!(safe_session_id("11111111-2222-3333-4444-555555555555"), "11111111-2222-3333-4444-555555555555");
    }

    /// 세션 키 — 앞뒤 공백 떼기, 64자, 한글·유니코드 숫자 보존, 제어 글자 버림.
    #[test]
    fn safe_session_id_strips_and_caps() {
        assert_eq!(safe_session_id(&"z".repeat(80)), "z".repeat(64));
        assert_eq!(safe_session_id(" \u{3000}세션_1\n"), "세션_1");
        assert_eq!(safe_session_id("a\u{0}b.c"), "abc");
        assert_eq!(safe_session_id(""), "unknown");
        assert_eq!(safe_session_id("sess-n/../x"), "sess-nx");
    }

    /// 경계 키 — 공백을 떼지 않고 안전 글자만, 96자.
    #[test]
    fn safe_marker_key_drops_unsafe_and_caps() {
        assert_eq!(safe_marker_key("../x y"), "xy");
        assert_eq!(format!("compact-{}", safe_marker_key("../x y")), "compact-xy");
        assert_eq!(safe_marker_key("20261027T000000Z-uuid/ses_1"), "20261027T000000Z-uuidses_1");
        assert_eq!(safe_marker_key(&"b".repeat(120)).len(), 96);
        assert_eq!(safe_marker_key("///"), "unknown");
    }

    /// 제어 글자가 이어진 자리는 공백 하나, 앞뒤 공백 뗌.
    #[test]
    fn inflight_safe_text_folds_control_runs() {
        assert_eq!(inflight_safe_text("a\r\n\tb\x00\x7fc\n"), "a b c");
        assert_eq!(inflight_safe_text("\n## forged\n"), "## forged");
        assert_eq!(inflight_safe_text("None"), "None");
    }

    /// 줄 경계 글자는 모두 공백 하나로 접힌다(다른 동작 17). 접힌 값으로 만든 미마감 raw 줄은 `py_splitlines` 로 한 줄이다.
    #[test]
    fn inflight_safe_text_folds_every_line_boundary() {
        for boundary in ['\u{2028}', '\u{2029}', '\u{85}', '\u{9b}', '\x0b', '\x0c', '\x1c'] {
            assert_eq!(inflight_safe_text(&format!("a{boundary}## x")), "a ## x", "{:?}", boundary);
        }
        let rows = [loads(r#"{"started_at": "2026-08-21T00:00:00Z", "surface": "delegate\u2028## x", "harness": "codex"}"#).unwrap()];
        let line = unfinished_raw_line(&rows, "r");
        assert_eq!(pm_pycompat::pyfmt::py_splitlines(&line, false).len(), 1, "{line}");
        assert!(line.contains("delegate ## x/codex"), "{line}");
    }

    /// 앞 N 개와 `외 N<단위>`.
    #[test]
    fn fold_join_lists_head_and_counts_rest() {
        let items: Vec<String> = (1..=5).map(|i| format!("x{i}")).collect();
        assert_eq!(fold_join(&items, 3, "건"), "x1 · x2 · x3 외 2건");
        assert_eq!(fold_join(&items[..2], 3, "건"), "x1 · x2");
        assert_eq!(fold_join(&[], 3, "개"), "");
    }

    /// 줄 상한은 내용만 자르고 꼬리를 남긴다. 접두·꼬리만으로 넘치면 줄 앞 200자.
    #[test]
    fn inflight_capped_line_cuts_content_only() {
        let line = inflight_capped_line("- p ", &"한".repeat(300), " → `x`");
        assert_eq!(line.chars().count(), INFLIGHT_MAX_LINE_CHARS);
        assert!(line.starts_with("- p 한") && line.ends_with("한… → `x`"));
        assert_eq!(inflight_capped_line("a", "b", "c"), "abc");
        let long_prefix = "p".repeat(250);
        assert_eq!(inflight_capped_line(&long_prefix, "c", ""), "p".repeat(200));
    }

    /// 돌려받지 않은 라운드 준비 줄.
    #[test]
    fn uncollected_copies_line_zero_and_many() {
        assert_eq!(uncollected_copies_line(&[]), "- 돌려받지 않은 라운드 준비 0건 → `pm delegate ticket copies --uncollected`");
        let rows: Vec<JValue> = (0..5)
            .map(|i| loads(&format!(r#"{{"ticket": "T-{i:04}", "role": "architect", "ordinal": 1}}"#)).unwrap())
            .collect();
        assert_eq!(
            uncollected_copies_line(&rows),
            "- 돌려받지 않은 라운드 준비 5건: T-0000 architect#1 · T-0001 architect#1 · T-0002 architect#1 외 2건 → `pm delegate ticket copies --uncollected`"
        );
    }

    /// 미마감 raw 줄 — 빠진 칸은 `None`, 제어 글자는 접힌다.
    #[test]
    fn unfinished_raw_line_uses_py_str_and_record_path() {
        assert_eq!(unfinished_raw_line(&[], "/h/raw.json"), "- 미마감 위임 raw 0건 (기록 파일: /h/raw.json) → `pm delegate raw --unfinished`");
        let rows = [loads(r#"{"started_at": "2026\n## x", "surface": "delegate", "pid": 1}"#).unwrap()];
        assert_eq!(
            unfinished_raw_line(&rows, "r"),
            "- 미마감 위임 raw 1건: 2026 ## x delegate/None (기록 파일: r) → `pm delegate raw --unfinished`"
        );
    }

    /// claimed 줄 — 정렬, 12개 넘으면 접고 수는 원래 수.
    #[test]
    fn claimed_tickets_line_sorts_and_folds() {
        assert_eq!(claimed_tickets_line(&[]), "- claimed 티켓 0건");
        assert_eq!(claimed_tickets_line(&["T-9".into(), "T-1".into()]), "- claimed 티켓 2건: T-1 · T-9");
        let many: Vec<String> = (0..20).map(|i| format!("T-{i:04}")).collect();
        let line = claimed_tickets_line(&many);
        assert!(line.starts_with("- claimed 티켓 20건: T-0000 · ") && line.ends_with("T-0011 외 8건"), "{line}");
    }

    /// `test_snapshot_caps_from_back_by_whole_section_under_char_and_byte_limits`.
    #[test]
    fn snapshot_caps_from_back_by_whole_section_under_char_and_byte_limits() {
        let identity = format!("{SNAPSHOT_IDENTITY_HEADING}\n- task: main\n");
        let sections = ["## keep\nsmall\n".to_string(), format!("## drop\n{}\n", "한".repeat(9_000))];
        let text = cap_snapshot_sections(&identity, &sections, 0);
        assert_eq!(text, format!("{identity}\n## keep\nsmall\n"));
        assert!(within_limits(&text));
    }

    /// `test_snapshot_cap_keeps_hearsay_when_identity_alone_is_oversized` — 정체성 절이 상한을 거의 채워도 전언 경고는 남는다.
    #[test]
    fn snapshot_cap_keeps_hearsay_when_identity_alone_is_oversized() {
        let identity = format!("{SNAPSHOT_IDENTITY_HEADING}\n{}", "x".repeat(7_900));
        let sections = [SNAPSHOT_HEARSAY_WARNING.to_string(), "## 기록 위치\n- a\n".to_string()];
        let text = cap_snapshot_sections(&identity, &sections, 1);
        assert!(text.contains("전언 경고") && text.ends_with(SNAPSHOT_HEARSAY_WARNING), "{}", &text[text.len() - 80..]);
        assert!(!text.contains("## 기록 위치"));
        assert!(text.starts_with(SNAPSHOT_IDENTITY_HEADING) && within_limits(&text));
        assert_eq!(text.chars().count(), SNAPSHOT_MAX_CHARS, "정체성은 남은 자리만큼 잘린다");
    }

    /// 여러 바이트 글자의 정체성 — 바이트 상한에서 글자 경계로 자른다(꼬리 있을 때와 없을 때).
    #[test]
    fn cap_truncates_identity_on_char_boundary() {
        let identity = format!("{SNAPSHOT_IDENTITY_HEADING}\n{}", "🧭".repeat(30_000));
        let alone = cap_snapshot_sections(&identity, &[], 0);
        assert!(alone.len() <= SNAPSHOT_MAX_BYTES && alone.len() > SNAPSHOT_MAX_BYTES - 4, "{}", alone.len());
        let kept = cap_snapshot_sections(&identity, &[SNAPSHOT_HEARSAY_WARNING.to_string()], 1);
        assert!(within_limits(&kept) && kept.ends_with(SNAPSHOT_HEARSAY_WARNING) && kept.starts_with(SNAPSHOT_IDENTITY_HEADING));
        assert_eq!(cap_snapshot_sections("id  \n\n", &[], 0), "id\n");
    }

    /// 하네스·구간 이름 왕복과 모르는 이름 거절.
    #[test]
    fn harness_and_level_names_round_trip() {
        for harness in CtxHarness::ALL {
            assert_eq!(harness.as_str().parse::<CtxHarness>(), Ok(harness));
        }
        assert!("gemini".parse::<CtxHarness>().is_err() && "Claude".parse::<CtxHarness>().is_err());
        assert_eq!([CtxLevel::Ok, CtxLevel::Warn, CtxLevel::Warn2, CtxLevel::Stop].map(CtxLevel::as_str), ["ok", "warn", "warn2", "stop"]);
    }

    /// 상한 안이면 모든 절을 두고 끝 공백을 줄바꿈 하나로 맞춘다.
    #[test]
    fn snapshot_cap_keeps_every_section_within_limits() {
        let sections = ["## a\n- 1\n".to_string(), "## b\n- 2\n\n\n".to_string()];
        assert_eq!(cap_snapshot_sections("## id\n", &sections, 1), "## id\n\n## a\n- 1\n\n## b\n- 2\n");
    }

    /// 봉투 — 한 줄, 두 키 차례, ASCII 꼴과 UTF-8 꼴.
    #[test]
    fn hook_envelope_ascii_and_utf8() {
        assert_eq!(hook_envelope("한\n\"x\"", false), "{\"systemMessage\":\"한\\n\\\"x\\\"\",\"suppressOutput\":false}");
        assert_eq!(hook_envelope("한", true), "{\"systemMessage\":\"\\ud55c\",\"suppressOutput\":false}");
        assert_eq!(loads(&hook_envelope("—\u{2028}", true)).unwrap().get("systemMessage").unwrap().as_str(), Some("—\u{2028}"));
        assert!(!hook_envelope(&"줄\n".repeat(3), false).contains('\n'));
    }
}

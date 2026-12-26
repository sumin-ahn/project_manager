//! 리뷰어 답신의 판정 해석 (Python `domain/review_verdict.py` 전부).
//!
//! 판정 낱말 정확일치, 산문 판정과 must-fix 추출·진단, 기계 블록(`pm-review-v1`) 판정, 두 출처의 결합을 맡는다.
//! 진단의 원인·해결 방법 글은 Python 판과 바이트까지 같다.

use crate::review::{
    exact_keys, json_blocks, malformed, parse_confirmation, parse_finding, version, ReviewError, INTERNAL_REVIEW_ROLE,
    PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_SEVERITIES,
    PM_REVIEW_SEVERITY_MUST_FIX, PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL, PM_REVIEW_SUPPORTED_VERSIONS,
};
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::sync::OnceLock;

/// must-fix 0건 항목 낱말. 첫 항목이 표준형이다.
pub(crate) const NONE_ITEM_TOKENS: [&str; 5] = ["없음", "해당 없음", "n/a", "na", "none"];
/// 표준 선언을 고르는 선호 순서(`_REJECT_TOKENS`·`_PASS_TOKENS`).
pub(crate) const REJECT_TOKENS: [&str; 7] = ["must-fix", "must fix", "MUST-FIX", "MUST FIX", "반려", "REJECT", "reject"];
const PASS_TOKENS: [&str; 8] = ["통과", "PASS", "pass", "승인", "APPROVE", "approve", "lgtm", "LGTM"];
/// 판정값 허용 낱말 — 정확일치다.
pub(crate) const PASS_VERDICT_TOKENS: [&str; 8] = ["통과", "PASS", "pass", "승인", "APPROVE", "approve", "LGTM", "lgtm"];
pub(crate) const REJECT_VERDICT_TOKENS: [&str; 3] = ["반려", "REJECT", "reject"];
/// 정확일치 전에 양끝에서 떼는 강조·문장부호.
const VERDICT_WORD_TRIM: &str = "*_`.,!;:";

const REREVIEW_LAST_RESORT: &str = "재리뷰는 유료 호출이라 기본 행동이 아닙니다 — 먼저 돌려받은 라운드 파일을 읽고 PM이 직접 판정하세요(`pm board review resolve --cluster <묶음>`). 그래도 재리뷰가 필요하면:";
const PASS_BOTH_SOURCES_RULE: &str = "통과는 기계 블록과 산문이 모두 통과일 때만 기록합니다 —";
const PASS_NO_REREVIEW: &str = "이미 돌려받은 라운드 파일을 PM이 직접 판정해도 되며 재리뷰(유료 호출)는 필요 없습니다.";
const VERDICT_CONFLICT_REPAIR: &str = "돌려받은 라운드 파일에서 두 출처 중 무엇이 이 라운드의 실제 판정인지 확인해 산출을 일치시키세요. 어느 쪽도 라운드 기록에 적지 않았습니다.";
const NO_OUTPUT_REASON: &str = "산출 본문 없음";

/// 판정 낱말 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictKind {
    Pass,
    Reject,
    Unknown,
}

impl VerdictKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerdictKind::Pass => "pass",
            VerdictKind::Reject => "reject",
            VerdictKind::Unknown => "unknown",
        }
    }
}

/// 판정을 세운 출처.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictSource {
    Block,
    Reply,
}

impl VerdictSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerdictSource::Block => "block",
            VerdictSource::Reply => "reply",
        }
    }
}

/// 판정을 세우지 못한 사유의 기계 코드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticCode {
    MissingVerdictWord,
    ConflictingVerdictWords,
    PassWithoutZeroMustFix,
    RejectWithoutMustFixItems,
    BlockReplyVerdictConflict,
    BlockSourceUnusable,
}

impl DiagnosticCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiagnosticCode::MissingVerdictWord => "missing-verdict-word",
            DiagnosticCode::ConflictingVerdictWords => "conflicting-verdict-words",
            DiagnosticCode::PassWithoutZeroMustFix => "pass-without-zero-must-fix",
            DiagnosticCode::RejectWithoutMustFixItems => "reject-without-must-fix-items",
            DiagnosticCode::BlockReplyVerdictConflict => "block-reply-verdict-conflict",
            DiagnosticCode::BlockSourceUnusable => "block-source-unusable",
        }
    }
}

/// `InternalReplyOutcome` — 판정(0 통과, 1 반려, 없음)과 must-fix 항목.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyOutcome {
    pub verdict: Option<u8>,
    pub must_fix_items: Option<Vec<String>>,
}

const UNKNOWN: ReplyOutcome = ReplyOutcome { verdict: None, must_fix_items: None };

impl ReplyOutcome {
    fn item_count(&self) -> usize {
        self.must_fix_items.as_ref().map_or(0, Vec::len)
    }
}

/// `InternalReplyDiagnostic` — 기계 코드와 사람용 원인·해결 방법.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyDiagnostic {
    pub code: DiagnosticCode,
    pub reason: String,
    pub repair: String,
}

impl ReplyDiagnostic {
    pub fn message(&self) -> String {
        format!("{} — {}", self.reason, self.repair)
    }
}

/// `InternalReplyAssessment` — 한 출처의 판정과, 판정이 없을 때의 진단.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyAssessment {
    pub outcome: ReplyOutcome,
    pub diagnostic: Option<ReplyDiagnostic>,
}

/// `InternalRoundVerdict` — 두 출처를 결합한 판정과 출처, 상충한 두 값, 다른 출처가 못 선 사유(알림).
#[derive(Debug, Clone, PartialEq)]
pub struct RoundVerdict {
    pub outcome: ReplyOutcome,
    pub diagnostic: Option<ReplyDiagnostic>,
    pub source: Option<VerdictSource>,
    pub conflict: Option<[(VerdictSource, String); 2]>,
    pub note: Option<String>,
}

macro_rules! cached_regex {
    ($name:ident, $pattern:expr) => {
        fn $name() -> &'static Regex {
            static RE: OnceLock<Regex> = OnceLock::new();
            RE.get_or_init(|| Regex::new($pattern).unwrap())
        }
    };
}

// Python `re` 의 `.match` 는 `\A` 고정, `.fullmatch`·`$` 는 `\z` 로 옮겼다(줄은 `splitlines` 로 나눠 줄바꿈이 없다).
cached_regex!(
    must_fix_header_re,
    r"(?i)\A\s{0,3}(?P<decorator>#{1,6}\s*|\*{2})?must[- ]fix\*{0,2}(?:\s*\([^)]*\))?\s*(?P<colon>:)?[ \t]*(?P<inline>.*)\z"
);
cached_regex!(must_fix_count_declaration_re, r"(?i)\A\s{0,3}must[- ]fix\s+\d+\s*건(?:이)?\s+남았습니다\.?\s*\z");
cached_regex!(section_header_re, r"\A\s{0,3}#{1,6}\s+\S");
cached_regex!(bold_header_re, r"\A\s*\*\*[^*]+\*\*\s*:?[ \t]*\z");
cached_regex!(plain_section_re, r"(?i)\A(?:나머지\s+판정|정상\s+확인\s+항목|지정\s+회귀|회귀|테스트|NEW)\s*:\s*\z");
cached_regex!(plain_text_re, r"\A\S");
cached_regex!(table_row_re, r"\A\s{0,3}\|");
cached_regex!(list_item_re, r"\A(?P<indent> {0,3})(?:[-*+]|\d+[.)])\s+(?P<item>.+)\z");
cached_regex!(fence_re, r"\A(?P<indent> {0,3})(?P<marker>`{3,}|~{3,})(?P<rest>.*)\z");
cached_regex!(verdict_line_re, r"\A[ \t]*[*_#\s-]*판정[ \t]*:[ \t]*(\S+)");
cached_regex!(code_fence_re, r"\A\s*(?:```|~~~)");
cached_regex!(quote_line_re, r"\A\s*>");

/// `_INTERNAL_NONE_ITEM_RE` — 낱말 안 공백만 유연하게(`_internal_none_item_pattern`).
fn none_item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let tokens: Vec<String> = NONE_ITEM_TOKENS.iter().map(|token| regex::escape(token).replace(' ', r"\s*")).collect();
        Regex::new(&format!(r"(?i)\A(?:{})\.?\z", tokens.join("|"))).unwrap()
    })
}

/// `_internal_canonical_verdict_forms` — 선호 순서에서 허용 집합에 든 첫 낱말의 표준 선언(통과, 반려).
pub(crate) fn canonical_verdict_forms() -> (String, String) {
    fn canonical(preferred: &[&str], allowed: &[&str]) -> String {
        let token = preferred.iter().find(|word| allowed.contains(word)).expect("선호 낱말 가운데 허용 낱말이 있다");
        format!("판정: {token}")
    }
    (canonical(&PASS_TOKENS, &PASS_VERDICT_TOKENS), canonical(&REJECT_TOKENS, &REJECT_VERDICT_TOKENS))
}

fn verdict_forms_notice() -> String {
    let (canonical_pass, canonical_reject) = canonical_verdict_forms();
    format!("`{canonical_pass}` 또는 `{canonical_reject}`")
}

fn block_unusable_repair() -> String {
    format!(
        "라운드 파일에 `{PM_REVIEW_BLOCK}` 블록을 정확히 하나 남기고 finding마다 severity(<{}>)를 채우세요.",
        PM_REVIEW_SEVERITIES.join("|")
    )
}

fn pass_needs_both_sources_repair() -> String {
    format!("{PASS_BOTH_SOURCES_RULE} 라운드 파일 판정 절에 허용 선언형 한 줄과 must-fix 0건 항목을 남기세요. {PASS_NO_REREVIEW}")
}

fn pass_needs_block_source_repair() -> String {
    format!("{PASS_BOTH_SOURCES_RULE} {} {PASS_NO_REREVIEW}", block_unusable_repair())
}

// ── 산문 판정의 네 진단 (`_internal_reply_diagnostic`) ──────────────────────

fn missing_verdict_diagnostic() -> ReplyDiagnostic {
    ReplyDiagnostic {
        code: DiagnosticCode::MissingVerdictWord,
        reason: "판정 낱말 없음".into(),
        repair: format!("재리뷰 시 행 선두에 허용 선언형 하나({})를 쓰세요.", verdict_forms_notice()),
    }
}

fn conflicting_verdict_diagnostic(words: &[String]) -> ReplyDiagnostic {
    let found = words.iter().map(|word| py_repr_str(word)).collect::<Vec<_>>().join(", ");
    let found = if found.is_empty() { "(빈 값)".to_string() } else { found };
    ReplyDiagnostic {
        code: DiagnosticCode::ConflictingVerdictWords,
        reason: format!("판정 낱말 상충(통과·반려 혼재 또는 unknown 혼재: {found})"),
        repair: format!("재리뷰 시 행 선두 선언을 허용형 하나({})만 남기세요.", verdict_forms_notice()),
    }
}

fn pass_without_zero_diagnostic() -> ReplyDiagnostic {
    ReplyDiagnostic {
        code: DiagnosticCode::PassWithoutZeroMustFix,
        reason: "통과 선언인데 must-fix 0건 절 부재".into(),
        repair: format!(
            "재리뷰 시 must-fix 절을 목록으로 쓰고 0건이면 `- {}` 한 항목을 남기세요. 산문 `없습니다`는 0건으로 읽히지 않습니다.",
            NONE_ITEM_TOKENS[0]
        ),
    }
}

fn reject_without_items_diagnostic() -> ReplyDiagnostic {
    ReplyDiagnostic {
        code: DiagnosticCode::RejectWithoutMustFixItems,
        reason: "반려 선언인데 must-fix 항목 없음".into(),
        repair: "재리뷰 시 must-fix 절에 실제 수정 항목을 `- ...` 또는 `1. ...` 목록으로 남기세요.".into(),
    }
}

// ── 낱말 ──────────────────────────────────────────────────────────────

/// `verdict_kind` — 앞뒤 공백과 양끝 강조·문장부호를 뗀 낱말의 정확일치.
pub fn verdict_kind(word: &str) -> VerdictKind {
    let normalized = py_strip(word).trim_matches(|c| VERDICT_WORD_TRIM.contains(c));
    if PASS_VERDICT_TOKENS.contains(&normalized) {
        VerdictKind::Pass
    } else if REJECT_VERDICT_TOKENS.contains(&normalized) {
        VerdictKind::Reject
    } else {
        VerdictKind::Unknown
    }
}

/// `verdict_words` — 행 선두 `판정:` 선언의 낱말. 코드 울타리 안과 인용 줄은 뺀다.
pub fn verdict_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut in_fence = false;
    for line in py_splitlines(text, false) {
        if code_fence_re().is_match(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || quote_line_re().is_match(line) {
            continue;
        }
        if let Some(caps) = verdict_line_re().captures(line) {
            words.push(py_strip(&caps[1]).to_string());
        }
    }
    words
}

// ── must-fix 항목 ───────────────────────────────────────────────────────

/// 머리 줄 다음 줄 번호와 머리 줄에 붙은 글. 머리 줄이 없으면 None.
fn must_fix_section_start(lines: &[&str]) -> Option<(usize, String)> {
    for (index, line) in lines.iter().enumerate() {
        if must_fix_count_declaration_re().is_match(line) {
            // 개수 선언의 숫자는 믿지 않고 뒤 목록만 센다.
            return Some((index + 1, String::new()));
        }
        if let Some(caps) = must_fix_header_re().captures(line) {
            let inline = py_strip(caps.name("inline").map_or("", |m| m.as_str()));
            // 꾸밈이 없으면 정확한 맨 제목이나 쌍점 제목만 받는다(임의 본문 문장은 제목이 아니다).
            if caps.name("decorator").is_some() || caps.name("colon").is_some() || inline.is_empty() {
                return Some((index + 1, inline.to_string()));
            }
        }
    }
    None
}

/// must-fix 절 본문 줄과 울타리 안 여부. 제목·굵은 제목·평문 절 이름, 빈 줄 뒤 최상위 평문에서 끝난다.
fn must_fix_section_body(lines: &[&str], start: usize, inline: String) -> Vec<(String, bool)> {
    let mut body: Vec<(String, bool)> = if inline.is_empty() { Vec::new() } else { vec![(inline, false)] };
    let mut fence_char: Option<char> = None;
    let mut fence_length = 0usize;
    for line in &lines[start..] {
        let fence = fence_re().captures(line);
        if let Some(open) = fence_char {
            body.push((line.to_string(), true));
            if let Some(fence) = &fence {
                let marker = &fence["marker"];
                if marker.starts_with(open) && marker.chars().count() >= fence_length && py_strip(&fence["rest"]).is_empty() {
                    fence_char = None;
                    fence_length = 0;
                }
            }
            continue;
        }
        if let Some(fence) = &fence {
            let marker = &fence["marker"];
            fence_char = marker.chars().next();
            fence_length = marker.chars().count();
            body.push((line.to_string(), true));
            continue;
        }
        if section_header_re().is_match(line) || bold_header_re().is_match(line) || plain_section_re().is_match(line) {
            break;
        }
        let previous_blank = body.last().is_some_and(|(previous, _)| py_strip(previous).is_empty());
        let stripped = py_strip(line);
        if previous_blank
            && !stripped.is_empty()
            && plain_text_re().is_match(line)
            && !list_item_re().is_match(line)
            && !table_row_re().is_match(line)
            && !none_item_re().is_match(stripped)
        {
            break;
        }
        body.push((line.to_string(), false));
    }
    body
}

/// `_extract_internal_must_fix_items` — must-fix 절의 울타리 밖 목록 줄 가운데 가장 얕은 들여쓰기 줄이 항목이다.
/// 절이 없거나 비면 None, 명시 "없음" 은 빈 목록.
pub fn extract_must_fix_items(reply: &str) -> Option<Vec<String>> {
    let lines = py_splitlines(reply, false);
    let (start, inline) = must_fix_section_start(&lines)?;
    let body = must_fix_section_body(&lines, start, inline);
    let nonempty: Vec<&str> =
        body.iter().filter(|(_, fenced)| !fenced).map(|(line, _)| py_strip(line)).filter(|line| !line.is_empty()).collect();
    if !nonempty.is_empty() && nonempty.iter().all(|line| none_item_re().is_match(line)) {
        return Some(Vec::new());
    }
    let top_indent = body
        .iter()
        .filter(|(_, fenced)| !fenced)
        .filter_map(|(line, _)| list_item_re().captures(line).map(|caps| caps["indent"].len()))
        .min()?;
    let mut items: Vec<String> = Vec::new();
    let mut explicit_none = false;
    for (line, fenced) in &body {
        let caps = if *fenced { None } else { list_item_re().captures(line) };
        match caps {
            Some(caps) if caps["indent"].len() == top_indent => {
                let item = py_strip(&caps["item"]);
                if none_item_re().is_match(item) {
                    explicit_none = true;
                    continue;
                }
                items.push(item.to_string());
            }
            _ => {
                // 깊은 줄과 이어지는 줄은 앞 항목에 공백으로 붙인다.
                if let Some(last) = items.last_mut() {
                    let continuation = py_strip(line);
                    if !continuation.is_empty() {
                        last.push(' ');
                        last.push_str(continuation);
                    }
                }
            }
        }
    }
    // "없음" 과 실제 항목이 섞이면 미상이다.
    if explicit_none {
        return if items.is_empty() { Some(Vec::new()) } else { None };
    }
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

// ── 판정 ──────────────────────────────────────────────────────────────

fn unknown_with(diagnostic: ReplyDiagnostic) -> ReplyAssessment {
    ReplyAssessment { outcome: UNKNOWN, diagnostic: Some(diagnostic) }
}

/// `_internal_reply_assessment` — 산문 판정 낱말과 must-fix 항목을 맞대 판정한다. Python 의 None 은 빈 글이다.
pub fn reply_assessment(reply: &str) -> ReplyAssessment {
    if py_strip(reply).is_empty() {
        return unknown_with(missing_verdict_diagnostic());
    }
    let words = verdict_words(reply);
    let Some(last_word) = words.last() else {
        return unknown_with(missing_verdict_diagnostic());
    };
    let kinds: Vec<VerdictKind> = words.iter().map(|word| verdict_kind(word)).collect();
    let kind = verdict_kind(last_word);
    if kinds.iter().any(|k| *k == VerdictKind::Unknown || *k != kind) {
        return unknown_with(conflicting_verdict_diagnostic(&words));
    }
    // 여기서 낱말은 모두 통과이거나 모두 반려다.
    let items = extract_must_fix_items(reply);
    if kind == VerdictKind::Pass {
        // 명시 "없음" 절까지 있어야 0건 통과다.
        return match items {
            Some(items) if items.is_empty() => {
                ReplyAssessment { outcome: ReplyOutcome { verdict: Some(0), must_fix_items: Some(items) }, diagnostic: None }
            }
            _ => unknown_with(pass_without_zero_diagnostic()),
        };
    }
    match items {
        Some(items) if !items.is_empty() => {
            ReplyAssessment { outcome: ReplyOutcome { verdict: Some(1), must_fix_items: Some(items) }, diagnostic: None }
        }
        _ => unknown_with(reject_without_items_diagnostic()),
    }
}

/// `_internal_reply_outcome` — 산문 판정의 값만.
pub fn reply_outcome(reply: &str) -> ReplyOutcome {
    reply_assessment(reply).outcome
}

/// 블록 하나로 세운 판정. 실패는 블록 해석의 손상 글이다.
fn block_outcome(text: &str) -> Result<ReplyOutcome, ReviewError> {
    let blocks: Vec<_> = json_blocks(text)?.into_iter().filter(|block| block.kind == PM_REVIEW_BLOCK).collect();
    if blocks.len() != 1 {
        return Err(malformed(format!("{PM_REVIEW_BLOCK} block이 정확히 하나여야 합니다(발견 {}건)", blocks.len())));
    }
    let value = &blocks[0].value;
    exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK)?;
    let block_version = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS)?;
    let field = |key: &str| value.iter().find(|(name, _)| name == key).map(|(_, member)| member);
    let (Some(JValue::Arr(raw_findings)), Some(JValue::Arr(raw_confirmations))) = (field("findings"), field("confirmations"))
    else {
        return Err(malformed("findings/confirmations는 JSON array여야 합니다"));
    };
    // Python 과 같이 순번 0·code-reviewer 채널로 읽는다(추가 리뷰어의 X- 접두는 여기서 손상이 된다).
    let findings = raw_findings
        .iter()
        .map(|item| parse_finding(item, 0, INTERNAL_REVIEW_ROLE, block_version))
        .collect::<Result<Vec<_>, _>>()?;
    let confirmations =
        raw_confirmations.iter().map(|item| parse_confirmation(item, 0, INTERNAL_REVIEW_ROLE)).collect::<Result<Vec<_>, _>>()?;
    let unspecified: Vec<&str> = findings.iter().filter(|f| f.severity.is_empty()).map(|f| f.id.as_str()).collect();
    if !unspecified.is_empty() {
        return Err(malformed(format!("severity {PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL} finding: {}", unspecified.join(", "))));
    }
    let mut items: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == PM_REVIEW_SEVERITY_MUST_FIX)
        .map(|f| format!("{} — {}", f.id, f.recommendation))
        .collect();
    items.extend(
        confirmations
            .iter()
            .filter(|c| c.status != PM_REVIEW_CONFIRMATION_RESOLVED)
            .map(|c| format!("{}({}) — {}", c.id, c.status, c.evidence)),
    );
    Ok(ReplyOutcome { verdict: Some(if items.is_empty() { 0 } else { 1 }), must_fix_items: Some(items) })
}

/// `_internal_block_assessment` — `pm-review-v1` 블록만으로 판정한다. must-fix 는 must-fix finding 과 해소되지 않은
/// 확인의 합이다. 블록이 판정을 세우지 못하면(부재·손상·severity 미기재) 그 사유 글이 든 진단이다(Python 규칙).
/// 블록 JSON 의 깊이 초과만 Err 다(Rust 판만 읽지 못하는 입력이라 판정 불능 진단으로 접지 않는다).
pub fn block_assessment(text: &str) -> Result<ReplyAssessment, ReviewError> {
    let reason = if py_strip(text).is_empty() {
        NO_OUTPUT_REASON.to_string()
    } else {
        match block_outcome(text) {
            Ok(outcome) => return Ok(ReplyAssessment { outcome, diagnostic: None }),
            Err(error) if error.json_too_deep => return Err(error),
            Err(error) => error.message,
        }
    };
    Ok(unknown_with(ReplyDiagnostic {
        code: DiagnosticCode::BlockSourceUnusable,
        reason: format!("기계 블록 기준 판정 불능({reason})"),
        repair: block_unusable_repair(),
    }))
}

fn verdict_label(verdict: u8, outcome: &ReplyOutcome) -> String {
    let (canonical_pass, canonical_reject) = canonical_verdict_forms();
    let form = if verdict != 0 { canonical_reject } else { canonical_pass };
    format!("{form}(must-fix {}건)", outcome.item_count())
}

fn decided(outcome: ReplyOutcome, source: VerdictSource, note: Option<String>) -> RoundVerdict {
    RoundVerdict { outcome, diagnostic: None, source: Some(source), conflict: None, note }
}

fn undecided(diagnostic: ReplyDiagnostic) -> RoundVerdict {
    RoundVerdict { outcome: UNKNOWN, diagnostic: Some(diagnostic), source: None, conflict: None, note: None }
}

/// `_internal_round_verdict` — 같은 글의 기계 블록 출처와 산문 출처를 결합한다. 반려는 한 출처로 서고 통과는 두
/// 출처가 모두 통과일 때만 선다. 두 출처가 서로 다른 값을 세우면 판정하지 않는다. Err 는 `block_assessment` 의
/// 깊이 초과뿐이다.
pub fn round_verdict(text: &str) -> Result<RoundVerdict, ReviewError> {
    let reply_side = reply_assessment(text);
    let block_side = block_assessment(text)?;
    let (block, reply) = (&block_side.outcome, &reply_side.outcome);
    let (canonical_pass, _) = canonical_verdict_forms();

    if let (Some(block_verdict), Some(reply_verdict)) = (block.verdict, reply.verdict) {
        if block_verdict != reply_verdict {
            let conflict = [
                (VerdictSource::Block, verdict_label(block_verdict, block)),
                (VerdictSource::Reply, verdict_label(reply_verdict, reply)),
            ];
            let diagnostic = ReplyDiagnostic {
                code: DiagnosticCode::BlockReplyVerdictConflict,
                reason: format!("두 판정 기준 상충 — 기계 블록 {} · 산문 {}", conflict[0].1, conflict[1].1),
                repair: VERDICT_CONFLICT_REPAIR.into(),
            };
            return Ok(RoundVerdict { conflict: Some(conflict), ..undecided(diagnostic) });
        }
        // 두 출처 합의 — 항목은 블록 한 출처에서 만든다.
        return Ok(decided(block_side.outcome, VerdictSource::Block, None));
    }
    if block.verdict.is_some_and(|verdict| verdict != 0) {
        return Ok(decided(block_side.outcome, VerdictSource::Block, None));
    }
    let reply_diagnostic = reply_side.diagnostic.clone().unwrap_or_else(missing_verdict_diagnostic);
    if block.verdict.is_some() {
        // 블록만 통과 — 통과는 두 출처 합의가 필요하다.
        return Ok(undecided(ReplyDiagnostic {
            reason: format!("{} · 기계 블록은 {canonical_pass}(must-fix {}건)", reply_diagnostic.reason, block.item_count()),
            repair: pass_needs_both_sources_repair(),
            ..reply_diagnostic
        }));
    }
    if let Some(reply_verdict) = reply.verdict {
        // 이 갈래의 블록 출처는 판정을 세우지 못했으므로 진단이 있다.
        let block_diagnostic = block_side.diagnostic.as_ref().expect("판정이 없는 블록 출처의 진단");
        if reply_verdict == 0 {
            // 산문만 통과 — 채울 출처는 기계 블록이다.
            return Ok(undecided(ReplyDiagnostic {
                code: DiagnosticCode::BlockSourceUnusable,
                reason: format!("{} · 산문은 {canonical_pass}(must-fix {}건)", block_diagnostic.reason, reply.item_count()),
                repair: pass_needs_block_source_repair(),
            }));
        }
        // 산문만 반려 — 값을 기록하고 블록 출처가 못 선 사유는 알림으로만 남긴다.
        return Ok(decided(reply_side.outcome, VerdictSource::Reply, Some(block_diagnostic.message())));
    }
    let mut reason = reply_diagnostic.reason.clone();
    if let Some(block_diagnostic) = &block_side.diagnostic {
        reason = format!("{reason} · {}", block_diagnostic.reason);
    }
    let repair = format!("{REREVIEW_LAST_RESORT} {}", reply_diagnostic.repair);
    Ok(undecided(ReplyDiagnostic { reason, repair, ..reply_diagnostic }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_forms_and_kinds() {
        assert_eq!(canonical_verdict_forms(), ("판정: 통과".to_string(), "판정: 반려".to_string()));
        assert_eq!(verdict_kind(" **통과**. "), VerdictKind::Pass);
        assert_eq!(verdict_kind("`반려`"), VerdictKind::Reject);
        assert_eq!(verdict_kind("[통과"), VerdictKind::Unknown);
        assert_eq!(verdict_kind("PASS/REJECT"), VerdictKind::Unknown);
    }

    #[test]
    fn round_verdict_needs_both_sources_for_pass() {
        let block = "```pm-review-v1\n{\"version\":3,\"findings\":[],\"confirmations\":[]}\n```\n";
        let both = format!("판정: 통과\n\n## must-fix\n- 없음\n\n{block}");
        let verdict = round_verdict(&both).unwrap();
        assert_eq!(verdict.outcome, ReplyOutcome { verdict: Some(0), must_fix_items: Some(Vec::new()) });
        assert_eq!(verdict.source, Some(VerdictSource::Block));
        let block_only = round_verdict(block).unwrap();
        assert_eq!(block_only.outcome, UNKNOWN);
        assert_eq!(block_only.diagnostic.as_ref().map(|d| d.code), Some(DiagnosticCode::MissingVerdictWord));
        let prose_only = round_verdict("판정: 통과\n\n## must-fix\n- 없음\n").unwrap();
        assert_eq!(prose_only.diagnostic.as_ref().map(|d| d.code), Some(DiagnosticCode::BlockSourceUnusable));
        let prose_reject = round_verdict("판정: 반려\n\n## must-fix\n- 하나\n").unwrap();
        assert_eq!(prose_reject.source, Some(VerdictSource::Reply));
        assert_eq!(
            prose_reject.note.as_deref().map(|n| n.starts_with("기계 블록 기준 판정 불능(pm-review-v1 block이 정확히 하나여야 합니다(발견 0건))")),
            Some(true)
        );
    }

    /// 깊이 129 블록(객체 1 + 배열 128)은 판정 불능 진단으로 접지 않고 Err 다. 깊이 128 은 지금 판정 그대로다.
    #[test]
    fn deep_block_is_an_error_not_a_diagnostic() {
        let block = |arrays: usize| {
            format!(
                "판정: 반려\n\n## must-fix\n- 하나\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[],\"confirmations\":[],\"x\":{}{}}}\n```\n",
                "[".repeat(arrays),
                "]".repeat(arrays)
            )
        };
        let deep = block(128);
        let error = block_assessment(&deep).expect_err("깊이 129 는 Err");
        assert!(error.json_too_deep);
        assert_eq!(error.message, "pm-review-v1 JSON 파싱 실패: JSON 겹침 깊이가 128 을 넘는다: line 1 column 178 (char 177)");
        assert_eq!(round_verdict(&deep).expect_err("round_verdict 도 Err"), error);
        // 깊이 128 은 읽어 스키마 손상(extra 키) 진단이고, 산문 반려가 판정을 세운다.
        let shallow = block(127);
        let assessment = block_assessment(&shallow).expect("깊이 128 은 읽는다");
        assert_eq!(assessment.outcome, UNKNOWN);
        assert_eq!(
            assessment.diagnostic.as_ref().map(|d| d.reason.as_str()),
            Some("기계 블록 기준 판정 불능(pm-review-v1 schema 불일치(missing=[], extra=['x']))")
        );
        let verdict = round_verdict(&shallow).expect("깊이 128 판정");
        assert_eq!(verdict.source, Some(VerdictSource::Reply));
        assert_eq!(verdict.outcome.verdict, Some(1));
        // 깊이 밖 블록 실패(JSON 손상)는 지금처럼 진단이다.
        let broken = block_assessment("```pm-review-v1\n{\"a\":}\n```\n").expect("손상은 진단");
        assert_eq!(broken.diagnostic.map(|d| d.code), Some(DiagnosticCode::BlockSourceUnusable));
    }
}

//! 티켓 리뷰 상태 판정 (Python `domain/review_state.py` 의 2단계 몫과 `review_form` 의 PM-owned 술어).
//!
//! 명세와 읽은 라운드를 묶어 `board show` 의 리뷰 요약, 수락한 지적, 남은 리뷰 건수, 완료 판정 사유, pm-verified 증거
//! 사유를 세운다. 파일을 읽지 않는다. 블록 JSON 의 깊이 초과는 어느 자리에서도 사유 글·경고 줄·건너뜀으로 접지
//! 않고 `ReviewError.json_too_deep` 이 참인 Err 로 올린다(Rust 판만 읽지 못하는 입력이다).

use crate::exit::EngineError;
use crate::review::{
    disposition_payload_keys, disposition_role, exact_keys, expected_match, finding_id_prefix, json_blocks, malformed,
    parse_confirmation, parse_disposition, parse_finding, parse_machine_confirmation_row, parse_verify_row,
    refused_marker_present, requote_verify_placeholder, review_id_re, verify_row_is_unfilled, version, Block, Confirmation,
    Disposition, Finding, MachineConfirmation, ReviewError, ReviewErrorCode, VerifyRow, INTERNAL_REVIEW_ROLE,
    PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK, PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_DISPOSITION_BLOCK,
    PM_REVIEW_DISPOSITION_PAYLOAD_KEYS, PM_REVIEW_DISPOSITION_VERSION, PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS,
    PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS, PM_REVIEW_MACHINE_CONFIRMATION_VERSION, PM_REVIEW_PAYLOAD_KEYS,
    PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, PM_REVIEW_PM_OWNED_SCOPE_PREFIX, PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL,
    PM_REVIEW_SUPPORTED_VERSIONS, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_VERIFY_PAYLOAD_KEYS, PM_REVIEW_VERIFY_PM_OWNED_REASON,
    PM_REVIEW_VERIFY_VERSION, REVIEW_ROLES,
};
use crate::review_verdict::{reply_outcome, round_verdict, ReplyOutcome};
use crate::round_rules::Round;
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use pm_pycompat::pyjson::JValue;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// 깊이 초과를 Python 이 깊이를 다 읽었을 때와 다르게 내는 엔진 오류 이름(T-1105 `load_rounds` 와 같다).
const DEPTH_ERROR_NAME: &str = "RecursionError";
/// 리뷰 상태의 그 밖의 Err 이름(Python traceback 의 클래스 이름).
const REVIEW_ERROR_NAME: &str = "PMReviewError";
/// 확인 이력에서 남은 must-fix 로 세는 상태.
const UNRESOLVED_STATES: [&str; 2] = ["unresolved", "regressed"];
/// 같은 accepted finding 의 연속 미해소·퇴행이 이 수에 이르면 반복 미해소다.
const REPEATED_UNRESOLVED_LIMIT: usize = 2;

/// `PMReviewAccepted`: accepted 판정만 남은 지적과 확인 커서.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewAccepted {
    pub accepted: Vec<(Finding, Disposition)>,
    pub finding_zero: bool,
    /// finding ID 마다 다음 기계 확인이 넘어서야 하는 developer 라운드 순번(Python 튜플 순서 그대로).
    pub confirmation_cursor: Vec<(String, u64)>,
}

/// `ReviewResidual`: 판정 범위 마지막 code-reviewer 라운드의 남은 must-fix 건수(None 은 판정 불능).
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewResidual {
    pub ordinal: u64,
    pub must_fix: Option<usize>,
    pub diagnostic: Option<String>,
}

/// 리뷰 상태의 Err 를 엔진 오류로: 깊이 초과는 `RecursionError`, 그 밖은 `PMReviewError`. 글은 `ReviewError` 글 그대로.
pub fn review_engine_error(error: ReviewError) -> EngineError {
    let name = if error.json_too_deep { DEPTH_ERROR_NAME } else { REVIEW_ERROR_NAME };
    EngineError::new(name, error.message)
}

fn is_review_role(role: &str) -> bool {
    REVIEW_ROLES.contains(&role)
}

/// `_PM_REVIEW_AUTHORITY_REF_RE` — 선행 ticket·spec·ADR wikilink.
fn authority_ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[(?:T-(?:[A-Za-z0-9]+-)*\d+|ADR-\d+|[^\]]*[Ss]pec[^\]]*)\]\]").unwrap())
}

/// `_pm_review_is_pm_owned_binding` — 한 finding 의 strict PM-owned 이중 연결.
fn is_pm_owned_binding(disposition: Option<&Disposition>, verify_row: &VerifyRow) -> bool {
    disposition.is_some_and(|d| d.decision == "accepted" && d.scope.starts_with(PM_REVIEW_PM_OWNED_SCOPE_PREFIX))
        && !verify_row.machine_verifiable
        && verify_row.reason == PM_REVIEW_VERIFY_PM_OWNED_REASON
        && !verify_row.expected.is_empty()
}

/// `_pm_review_refused_rounds` — 엔진 표시가 붙은 라운드의 (역할, 순번).
fn refused_rounds(rounds: &[Round]) -> BTreeSet<(&str, u64)> {
    rounds.iter().filter(|item| refused_marker_present(&item.text)).map(|item| (item.role.as_str(), item.ordinal)).collect()
}

/// 순번으로 안정 정렬한 라운드(같은 순번은 입력 차례).
fn sorted_by_ordinal(rounds: &[Round]) -> Vec<&Round> {
    let mut sorted: Vec<&Round> = rounds.iter().collect();
    sorted.sort_by_key(|item| item.ordinal);
    sorted
}

/// `_pm_review_surface_rounds` — 판정 범위 리뷰 라운드(순번 순, 거부 표시·빈 양식 그대로 제외).
fn surface_rounds(rounds: &[Round]) -> Vec<&Round> {
    let refused = refused_rounds(rounds);
    sorted_by_ordinal(rounds)
        .into_iter()
        .filter(|item| {
            is_review_role(&item.role) && !refused.contains(&(item.role.as_str(), item.ordinal)) && !item.pending
        })
        .collect()
}

/// `_pm_review_section_review_blocks` — 그 라운드 파일 안의 리뷰 블록.
fn section_review_blocks(round: &Round) -> Result<Vec<Block>, ReviewError> {
    Ok(json_blocks(&round.text)?.into_iter().filter(|block| block.kind == PM_REVIEW_BLOCK).collect())
}

/// `collect_review_finding_declarations(_, reviewer_role, rounds)` — 판정 범위에 실재하는 그 채널 finding ID.
/// 읽지 못한 라운드는 건너뛰고(Python 과 같음) 깊이 초과만 Err.
pub fn collect_review_finding_declarations(reviewer_role: &str, rounds: &[Round]) -> Result<BTreeSet<String>, ReviewError> {
    let prefix = format!("{}-", finding_id_prefix(reviewer_role)?);
    let mut declared = BTreeSet::new();
    for item in surface_rounds(rounds) {
        if item.role != reviewer_role {
            continue;
        }
        let blocks = match section_review_blocks(item) {
            Ok(blocks) => blocks,
            Err(error) if error.json_too_deep => return Err(error),
            Err(_) => continue,
        };
        for block in blocks {
            let Some(JValue::Arr(findings)) = block.get("findings") else { continue };
            for entry in findings {
                let Some(JValue::Str(finding_id)) = entry.get("id") else { continue };
                if finding_id.starts_with(&prefix) && review_id_re().is_match(finding_id) {
                    declared.insert(finding_id.clone());
                }
            }
        }
    }
    Ok(declared)
}

/// `_pm_review_verify_round_declarations` — 그 developer 라운드의 (채워진 verify 행, 자리표시자 그대로인 ID).
fn verify_round_declarations(round: &Round) -> Result<(Vec<VerifyRow>, Vec<String>), ReviewError> {
    let blocks: Vec<Block> = json_blocks(&requote_verify_placeholder(&round.text))?
        .into_iter()
        .filter(|block| block.kind == PM_REVIEW_VERIFY_BLOCK)
        .collect();
    if blocks.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if blocks.len() != 1 {
        return Err(malformed(format!(
            "developer ordinal={}에는 {PM_REVIEW_VERIFY_BLOCK} block이 최대 하나여야 합니다",
            round.ordinal
        )));
    }
    let value = &blocks[0].value;
    exact_keys(value, &PM_REVIEW_VERIFY_PAYLOAD_KEYS, PM_REVIEW_VERIFY_BLOCK)?;
    version(value, PM_REVIEW_VERIFY_BLOCK, &[PM_REVIEW_VERIFY_VERSION])?;
    let Some(JValue::Arr(verifications)) = blocks[0].get("verifications") else {
        return Err(malformed("verifications는 JSON array여야 합니다"));
    };
    let mut rows: Vec<VerifyRow> = Vec::new();
    let mut unfilled: Vec<String> = Vec::new();
    for item in verifications {
        if verify_row_is_unfilled(item) {
            if let Some(JValue::Str(finding_id)) = item.get("id") {
                let finding_id = py_strip(finding_id);
                if !finding_id.is_empty() {
                    unfilled.push(finding_id.to_string());
                }
            }
            continue;
        }
        let row = parse_verify_row(item)?;
        if rows.iter().any(|existing| existing.id == row.id) {
            return Err(malformed(format!("developer ordinal={} verify ID 중복: {}", round.ordinal, row.id)));
        }
        rows.push(row);
    }
    let mut placeholders: Vec<String> = Vec::new();
    for finding_id in unfilled {
        if !placeholders.contains(&finding_id) && !rows.iter().any(|row| row.id == finding_id) {
            placeholders.push(finding_id);
        }
    }
    Ok((rows, placeholders))
}

/// `_pm_review_verify_rows_for_round` — 그 developer 라운드의 채워진 verify 행.
fn verify_rows_for_round(round: &Round) -> Result<Vec<VerifyRow>, ReviewError> {
    Ok(verify_round_declarations(round)?.0)
}

/// `_pm_review_confirmation_floor` — 그 finding 의 다음 확인이 넘어서야 하는 순번.
fn confirmation_floor(finding: &Finding, reviewer_confirmations: &[Confirmation], machine: &[MachineConfirmation]) -> u64 {
    let mut floor = finding.reviewer_ordinal;
    for item in reviewer_confirmations {
        floor = floor.max(item.reviewer_ordinal);
    }
    for item in machine {
        floor = floor.max(item.round);
    }
    floor
}

/// `_pm_review_rejected_finding_ids` — 그 채널·순번에서 PM 이 rejected 로 판정한 finding ID.
fn rejected_finding_ids(ticket_text: &str, reviewer_role: &str, reviewer_ordinal: u64) -> Result<BTreeSet<String>, ReviewError> {
    Ok(disposition_rows_for_ordinal(ticket_text, reviewer_ordinal, reviewer_role)?
        .into_iter()
        .filter(|row| row.decision == "rejected")
        .map(|row| row.id)
        .collect())
}

/// 판정 블록의 `reviewer_ordinal` — 0 이상 정수의 십진 글과, u64 안이면 그 값. 아니면 None(손상).
fn disposition_ordinal(block: &Block) -> Option<(String, Option<u64>)> {
    match block.get("reviewer_ordinal") {
        Some(JValue::Int(value)) if *value >= 0 => Some((value.to_string(), u64::try_from(*value).ok())),
        Some(JValue::BigInt(digits)) if !digits.starts_with('-') => Some((digits.clone(), None)),
        _ => None,
    }
}

const DISPOSITION_ORDINAL_ERROR: &str = "disposition reviewer_ordinal은 0 이상 정수여야 합니다";

/// `_pm_review_disposition_rows_for_ordinal` — 그 채널·순번의 유일한 PM 판정 블록의 판정 행.
fn disposition_rows_for_ordinal(ticket_text: &str, ordinal: u64, role: &str) -> Result<Vec<Disposition>, ReviewError> {
    let label = format!("reviewer {role} ordinal={ordinal}");
    let mut matches: Vec<Block> = Vec::new();
    for block in json_blocks(ticket_text)? {
        if block.kind != PM_REVIEW_DISPOSITION_BLOCK {
            continue;
        }
        let Some((_, block_ordinal)) = disposition_ordinal(&block) else {
            return Err(malformed(DISPOSITION_ORDINAL_ERROR));
        };
        let block_role = disposition_role(&block)?;
        if block_ordinal == Some(ordinal) && block_role == role {
            matches.push(block);
        }
    }
    if matches.len() > 1 {
        return Err(malformed(format!("{label} disposition block 중복")));
    }
    let Some(block) = matches.pop() else { return Ok(Vec::new()) };
    version(&block.value, PM_REVIEW_DISPOSITION_BLOCK, &[PM_REVIEW_DISPOSITION_VERSION])?;
    if block.has("finding_zero") {
        exact_keys(
            &block.value,
            &disposition_payload_keys(&block, &PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS),
            PM_REVIEW_DISPOSITION_BLOCK,
        )?;
        if block.get("finding_zero") != Some(&JValue::Str("accepted".into())) {
            return Err(malformed(format!("{label} finding_zero disposition 불일치")));
        }
        return Ok(Vec::new());
    }
    exact_keys(&block.value, &disposition_payload_keys(&block, &PM_REVIEW_DISPOSITION_PAYLOAD_KEYS), PM_REVIEW_DISPOSITION_BLOCK)?;
    let Some(JValue::Arr(raw_rows)) = block.get("dispositions") else {
        return Err(malformed("dispositions는 JSON array여야 합니다"));
    };
    let mut rows = Vec::new();
    for raw in raw_rows {
        rows.push(parse_disposition(raw, ordinal, role)?);
    }
    if has_duplicate(rows.iter().map(|row| row.id.as_str())) {
        return Err(malformed(format!("{label} disposition ID 중복")));
    }
    Ok(rows)
}

fn has_duplicate<'a>(ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    let mut duplicate = false;
    for id in ids {
        duplicate |= !seen.insert(id);
    }
    duplicate
}

/// 리뷰 역할 블록의 위치 오류 글.
fn review_block_placement_error() -> ReviewError {
    malformed(format!("{PM_REVIEW_BLOCK}은 리뷰 역할 라운드 안에 있어야 합니다(허용 채널: {})", REVIEW_ROLES.join(", ")))
}

fn verify_block_placement_error() -> ReviewError {
    malformed(format!("{PM_REVIEW_VERIFY_BLOCK}은 developer 라운드 파일 안에만 있어야 합니다"))
}

/// 명세의 판정 블록 하나와 그 채널(역할, 순번 글, u64 안이면 순번).
struct DispositionChannel {
    role: String,
    ordinal_text: String,
    ordinal: Option<u64>,
    block: Block,
}

/// 확인 블록의 `round` — 1 이상 정수의 십진 글과, u64 안이면 그 값.
struct ConfirmationRound {
    text: String,
    value: Option<u64>,
}

impl ConfirmationRound {
    fn read(block: &Block) -> Option<ConfirmationRound> {
        match block.get("round") {
            Some(JValue::Int(value)) if *value >= 1 => {
                Some(ConfirmationRound { text: value.to_string(), value: u64::try_from(*value).ok() })
            }
            // i128 을 넘는 양의 정수다.
            Some(JValue::BigInt(digits)) if !digits.starts_with('-') => {
                Some(ConfirmationRound { text: digits.clone(), value: None })
            }
            _ => None,
        }
    }

    /// `round_ordinal <= last`. u64 밖 값은 앞 확인 순번(언제나 u64 안)보다 크다.
    fn not_after(&self, last: u64) -> bool {
        self.value.is_some_and(|value| value <= last)
    }
}

/// finding ID 를 열쇠로 넣은 차례를 지키는 목록(dict 의 setdefault·append).
fn push_keyed<T>(map: &mut Vec<(String, Vec<T>)>, key: &str, value: T) {
    match map.iter_mut().find(|(existing, _)| existing == key) {
        Some((_, values)) => values.push(value),
        None => map.push((key.to_string(), vec![value])),
    }
}

fn keyed<'a, T>(map: &'a [(String, Vec<T>)], key: &str) -> &'a [T] {
    map.iter().find(|(existing, _)| existing == key).map_or(&[], |(_, values)| values.as_slice())
}

fn channel_label(role: &str, ordinal: &str) -> String {
    format!("reviewer {role} ordinal={ordinal}")
}

/// `parse_pm_review_accepted` — 리뷰 제안·PM 판정·확인 상태를 accepted 만 남은 지적으로 줄인다. Python 이
/// `PMReviewError` 를 던지는 모든 자리가 Err 이고 코드·글·채널이 같다.
pub fn parse_pm_review_accepted(ticket_text: &str, rounds: &[Round]) -> Result<ReviewAccepted, ReviewError> {
    let reviewer_sections = surface_rounds(rounds);
    let refused = refused_rounds(rounds);
    let mut review_by_channel: Vec<((String, u64), Block)> = Vec::new();
    let mut dev_rounds_by_ordinal: BTreeMap<u64, &Round> = BTreeMap::new();
    let mut pending_dev_ordinals: BTreeSet<u64> = BTreeSet::new();
    for item in sorted_by_ordinal(rounds) {
        if refused.contains(&(item.role.as_str(), item.ordinal)) {
            continue;
        }
        let is_developer = item.role == "developer";
        if item.pending {
            if is_developer {
                pending_dev_ordinals.insert(item.ordinal);
            }
            continue;
        }
        let scan_text = if is_developer { requote_verify_placeholder(&item.text) } else { item.text.clone() };
        for block in json_blocks(&scan_text)? {
            if block.kind == PM_REVIEW_VERIFY_BLOCK {
                if !is_developer {
                    return Err(verify_block_placement_error());
                }
                continue;
            }
            if block.kind != PM_REVIEW_BLOCK {
                return Err(malformed(format!("{}은 라운드 파일 밖 명세의 PM 영역에 있어야 합니다", block.kind)));
            }
            if !is_review_role(&item.role) {
                return Err(review_block_placement_error());
            }
            if review_by_channel.iter().any(|((role, ordinal), _)| *role == item.role && *ordinal == item.ordinal) {
                return Err(malformed(format!("reviewer {} ordinal={} review block 중복", item.role, item.ordinal)));
            }
            review_by_channel.push(((item.role.clone(), item.ordinal), block));
        }
        if is_developer {
            dev_rounds_by_ordinal.insert(item.ordinal, item);
        }
    }
    let has_review_channel =
        |role: &str, ordinal: u64| review_by_channel.iter().any(|((r, o), _)| r == role && *o == ordinal);

    let mut confirmation_blocks: Vec<Block> = Vec::new();
    let mut disposition_blocks: Vec<DispositionChannel> = Vec::new();
    for block in json_blocks(ticket_text)? {
        if block.kind == PM_REVIEW_BLOCK {
            return Err(review_block_placement_error());
        }
        if block.kind == PM_REVIEW_VERIFY_BLOCK {
            return Err(verify_block_placement_error());
        }
        if block.kind == PM_REVIEW_CONFIRMATION_BLOCK {
            confirmation_blocks.push(block);
            continue;
        }
        let Some((ordinal_text, ordinal)) = disposition_ordinal(&block) else {
            return Err(malformed(DISPOSITION_ORDINAL_ERROR));
        };
        let role = disposition_role(&block)?;
        if disposition_blocks.iter().any(|existing| existing.role == role && existing.ordinal_text == ordinal_text) {
            return Err(malformed(format!("reviewer {role} ordinal={ordinal_text} disposition block 중복")));
        }
        disposition_blocks.push(DispositionChannel { role, ordinal_text, ordinal, block });
    }

    if reviewer_sections.is_empty() || review_by_channel.is_empty() {
        return Err(malformed("versioned reviewer finding block이 없습니다"));
    }
    let latest = reviewer_sections[reviewer_sections.len() - 1];
    if !has_review_channel(&latest.role, latest.ordinal) {
        return Err(malformed(format!("최신 {} 라운드에 versioned finding block이 없습니다", latest.role)));
    }

    let mut findings: Vec<Finding> = Vec::new();
    let mut confirmations: Vec<(String, Vec<Confirmation>)> = Vec::new();
    let mut zero_channels: BTreeSet<(String, u64)> = BTreeSet::new();
    let mut channels: Vec<&((String, u64), Block)> = review_by_channel.iter().collect();
    channels.sort_by(|a, b| a.0.cmp(&b.0));
    for ((role, ordinal), block) in channels {
        let label = channel_label(role, &ordinal.to_string());
        let value = &block.value;
        exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK)?;
        let block_version = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS)?;
        let (Some(JValue::Arr(raw_findings)), Some(JValue::Arr(raw_confirmations))) =
            (block.get("findings"), block.get("confirmations"))
        else {
            return Err(malformed("findings/confirmations는 JSON array여야 합니다"));
        };
        let parsed_findings =
            raw_findings.iter().map(|item| parse_finding(item, *ordinal, role, block_version)).collect::<Result<Vec<_>, _>>()?;
        let parsed_confirmations =
            raw_confirmations.iter().map(|item| parse_confirmation(item, *ordinal, role)).collect::<Result<Vec<_>, _>>()?;
        let local_ids: Vec<&str> = parsed_findings.iter().map(|item| item.id.as_str()).collect();
        if has_duplicate(local_ids.iter().copied()) {
            return Err(malformed(format!("{label} finding ID 중복")));
        }
        if has_duplicate(parsed_confirmations.iter().map(|item| item.id.as_str())) {
            return Err(malformed(format!("{label} confirmation ID 중복")));
        }
        for finding in &parsed_findings {
            if findings.iter().any(|existing| existing.id == finding.id) {
                return Err(malformed(format!("티켓 안 finding ID 재선언: {}", finding.id)));
            }
            findings.push(finding.clone());
        }
        for confirmation in &parsed_confirmations {
            if !findings.iter().any(|existing| existing.id == confirmation.id) || local_ids.contains(&confirmation.id.as_str()) {
                return Err(malformed(format!("confirmation이 선행 finding ID를 참조하지 않음: {}", confirmation.id)));
            }
            push_keyed(&mut confirmations, &confirmation.id, confirmation.clone());
        }
        if parsed_findings.is_empty() && parsed_confirmations.is_empty() {
            let section = reviewer_sections
                .iter()
                .find(|item| item.role == *role && item.ordinal == *ordinal)
                .expect("리뷰 블록 채널은 판정 범위 라운드에서 왔다");
            if reply_outcome(&section.text) != (ReplyOutcome { verdict: Some(0), must_fix_items: Some(Vec::new()) }) {
                return Err(malformed(format!("finding 0 {label}은 통과+must-fix 0건 선언과 모순")));
            }
            zero_channels.insert((role.clone(), *ordinal));
        }
    }

    let mut dispositions: Vec<Disposition> = Vec::new();
    let mut accepted_zero: BTreeSet<(String, u64)> = BTreeSet::new();
    for channel in &disposition_blocks {
        let label = channel_label(&channel.role, &channel.ordinal_text);
        let Some(ordinal) = channel.ordinal.filter(|ordinal| has_review_channel(&channel.role, *ordinal)) else {
            return Err(malformed(format!("disposition이 없는 리뷰 라운드를 참조: {label}")));
        };
        let block = &channel.block;
        if block.has("finding_zero") {
            exact_keys(
                &block.value,
                &disposition_payload_keys(block, &PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS),
                PM_REVIEW_DISPOSITION_BLOCK,
            )?;
            version(&block.value, PM_REVIEW_DISPOSITION_BLOCK, &[PM_REVIEW_DISPOSITION_VERSION])?;
            let key = (channel.role.clone(), ordinal);
            if !zero_channels.contains(&key) || block.get("finding_zero") != Some(&JValue::Str("accepted".into())) {
                return Err(malformed(format!("{label} finding_zero disposition 불일치")));
            }
            accepted_zero.insert(key);
            continue;
        }
        exact_keys(&block.value, &disposition_payload_keys(block, &PM_REVIEW_DISPOSITION_PAYLOAD_KEYS), PM_REVIEW_DISPOSITION_BLOCK)?;
        version(&block.value, PM_REVIEW_DISPOSITION_BLOCK, &[PM_REVIEW_DISPOSITION_VERSION])?;
        let Some(JValue::Arr(raw_rows)) = block.get("dispositions") else {
            return Err(malformed("dispositions는 JSON array여야 합니다"));
        };
        let source_ids: BTreeSet<&str> = findings
            .iter()
            .filter(|finding| finding.reviewer_role == channel.role && finding.reviewer_ordinal == ordinal)
            .map(|finding| finding.id.as_str())
            .collect();
        let parsed = raw_rows.iter().map(|item| parse_disposition(item, ordinal, &channel.role)).collect::<Result<Vec<_>, _>>()?;
        if has_duplicate(parsed.iter().map(|item| item.id.as_str())) {
            return Err(malformed(format!("{label} disposition ID 중복")));
        }
        let extra: BTreeSet<&str> = parsed.iter().map(|item| item.id.as_str()).filter(|id| !source_ids.contains(id)).collect();
        if !extra.is_empty() {
            let extra: Vec<&str> = extra.into_iter().collect();
            return Err(malformed(format!("{label} extra disposition ID: {}", py_repr_str_list(&extra))));
        }
        for disposition in parsed {
            match dispositions.iter_mut().find(|existing| existing.id == disposition.id) {
                Some(existing) => *existing = disposition,
                None => dispositions.push(disposition),
            }
        }
    }
    let disposition_of = |finding_id: &str| dispositions.iter().find(|item| item.id == finding_id);

    let mut machine_confirmations: Vec<(String, Vec<MachineConfirmation>)> = Vec::new();
    let mut last_confirmation_round: Option<u64> = None;
    let mut verify_rows_cache: BTreeMap<u64, Vec<VerifyRow>> = BTreeMap::new();
    for block in &confirmation_blocks {
        exact_keys(&block.value, &PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS, PM_REVIEW_CONFIRMATION_BLOCK)?;
        version(&block.value, PM_REVIEW_CONFIRMATION_BLOCK, &[PM_REVIEW_MACHINE_CONFIRMATION_VERSION])?;
        let Some(round) = ConfirmationRound::read(block) else {
            return Err(malformed("confirmation.round은 1 이상 정수여야 합니다"));
        };
        if let Some(last) = last_confirmation_round {
            if round.not_after(last) {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} round={}가 명세 누적 순서상 단조 증가가 아닙니다(직전 round={last}) — round 는 티켓 전역 고유 키이며 재사용·역순 참조는 malformed",
                    round.text
                )));
            }
        }
        // 산출 있는 developer 라운드가 아니면 None, 맞으면 그 라운드의 verify 행(처음 볼 때 해석).
        let developer = round.value.and_then(|value| dev_rounds_by_ordinal.get(&value).map(|target| (value, *target)));
        let Some((round_ordinal, target)) = developer else {
            let reason = if round.value.is_some_and(|value| pending_dev_ordinals.contains(&value)) {
                "아직 돌려받지 않은 developer 라운드입니다(빈 양식 그대로 · 산출 없음)"
            } else {
                "developer 라운드가 아닙니다"
            };
            return Err(malformed(format!("{PM_REVIEW_CONFIRMATION_BLOCK} round={}는 {reason}", round.text)));
        };
        last_confirmation_round = Some(round_ordinal);
        if !verify_rows_cache.contains_key(&round_ordinal) {
            let rows = verify_rows_for_round(target)?;
            verify_rows_cache.insert(round_ordinal, rows);
        }
        let verify_rows = &verify_rows_cache[&round_ordinal];
        let Some(JValue::Arr(raw_rows)) = block.get("confirmations") else {
            return Err(malformed("confirmations는 JSON array여야 합니다"));
        };
        let mut local_ids: Vec<String> = Vec::new();
        for raw in raw_rows {
            let row = parse_machine_confirmation_row(raw, round_ordinal)?;
            local_ids.push(row.id.clone());
            let Some(source_finding) = findings.iter().find(|finding| finding.id == row.id) else {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} id={}가 알려진 finding ID를 참조하지 않습니다",
                    row.id
                )));
            };
            let floor = confirmation_floor(
                source_finding,
                keyed(&confirmations, &row.id),
                keyed(&machine_confirmations, &row.id),
            );
            if round_ordinal <= floor {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} id={}의 round={round_ordinal}가 그 finding 의 선언/기존 확인(ordinal={floor}) 보다 뒤가 아닙니다 — 선-선언 round 차용이거나 과거 round 로 최신 관측을 덮어씁니다",
                    row.id
                )));
            }
            let Some(verify_row) = verify_rows.iter().find(|verify| verify.id == row.id) else {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} id={}가 round={round_ordinal}의 verify 행과 연결되지 않습니다(id 없음)",
                    row.id
                )));
            };
            let pm_owned = is_pm_owned_binding(disposition_of(&row.id), verify_row);
            if !verify_row.machine_verifiable {
                if !pm_owned {
                    return Err(malformed(format!(
                        "{PM_REVIEW_CONFIRMATION_BLOCK} id={}는 machine_verifiable=false 이며 strict pm-owned 이중 연결도 없어 reviewer 확인 전용입니다",
                        row.id
                    )));
                }
                if row.status != PM_REVIEW_CONFIRMATION_RESOLVED
                    || row.command != PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND
                    || row.observed != verify_row.expected
                {
                    return Err(malformed(format!(
                        "{PM_REVIEW_CONFIRMATION_BLOCK} id={} PM-owned terminal 확인은 status=resolved · command={} · observed=verify.expected와 정확히 일치해야 합니다",
                        row.id,
                        py_repr_str(PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND)
                    )));
                }
            } else {
                if verify_row.command != row.command {
                    return Err(malformed(format!(
                        "{PM_REVIEW_CONFIRMATION_BLOCK} id={}가 round={round_ordinal}의 verify 행과 연결되지 않습니다(command 불일치)",
                        row.id
                    )));
                }
                if row.status == PM_REVIEW_CONFIRMATION_RESOLVED && expected_match(&verify_row.expected, &row.observed).is_none() {
                    return Err(malformed(format!(
                        "{PM_REVIEW_CONFIRMATION_BLOCK} id={} resolved 인데 expected가 observed에 없습니다",
                        row.id
                    )));
                }
            }
            let id = row.id.clone();
            push_keyed(&mut machine_confirmations, &id, row);
        }
        if has_duplicate(local_ids.iter().map(String::as_str)) {
            return Err(malformed(format!("{PM_REVIEW_CONFIRMATION_BLOCK} round={round_ordinal} ID 중복")));
        }
    }

    let pending: Vec<&str> = {
        let mut ids: Vec<&str> =
            findings.iter().map(|finding| finding.id.as_str()).filter(|id| disposition_of(id).is_none()).collect();
        ids.sort();
        ids
    };
    let pending_zero: Vec<&(String, u64)> = zero_channels.difference(&accepted_zero).collect();
    if !pending.is_empty() || !pending_zero.is_empty() {
        let mut pairs: BTreeSet<(String, u64)> = pending_zero.iter().map(|pair| (*pair).clone()).collect();
        for finding_id in &pending {
            let finding = findings.iter().find(|finding| finding.id == *finding_id).expect("미판정 ID 는 finding 이다");
            pairs.insert((finding.reviewer_role.clone(), finding.reviewer_ordinal));
        }
        let mut channel_labels: Vec<String> = pairs.iter().map(|(role, ordinal)| format!("{role}[{ordinal}]")).collect();
        channel_labels.sort();
        let zero_labels: Vec<String> = pending_zero.iter().map(|(role, ordinal)| format!("{role}[{ordinal}]")).collect();
        return Err(ReviewError {
            code: ReviewErrorCode::Pending,
            message: format!(
                "PM 미판정 finding={}; finding-zero 리뷰 라운드={}; 대상 채널={}",
                py_repr_str_list(&pending),
                py_repr_str_list(&zero_labels),
                py_repr_str_list(&channel_labels)
            ),
            channels: pairs.into_iter().collect(),
            json_too_deep: false,
        });
    }
    let decision_of = |finding_id: &str| disposition_of(finding_id).expect("미판정이 없으면 모든 finding 에 판정이 있다");
    let mut required: Vec<&str> =
        dispositions.iter().filter(|item| item.decision == "decision-required").map(|item| item.id.as_str()).collect();
    required.sort();
    if !required.is_empty() {
        return Err(ReviewError {
            code: ReviewErrorCode::DecisionRequired,
            ..malformed(format!("선행 권위 결정이 필요한 finding: {}", py_repr_str_list(&required)))
        });
    }
    let mut confirmed: BTreeSet<&str> = confirmations.iter().map(|(id, _)| id.as_str()).collect();
    confirmed.extend(machine_confirmations.iter().map(|(id, _)| id.as_str()));
    let redisplayed: Vec<&str> = confirmed.into_iter().filter(|id| decision_of(id).decision == "rejected").collect();
    if !redisplayed.is_empty() {
        return Err(malformed(format!("rejected finding ID가 확인 라운드에 재등장: {}", py_repr_str_list(&redisplayed))));
    }

    let mut accepted: Vec<(Finding, Disposition)> = Vec::new();
    let mut repeated: Vec<&str> = Vec::new();
    for finding in &findings {
        let disposition = decision_of(&finding.id);
        if disposition.decision != "accepted" {
            continue;
        }
        if (finding.classification == "design-proposal" || finding.design_change)
            && !authority_ref_re().is_match(&disposition.prerequisite)
        {
            return Err(ReviewError {
                code: ReviewErrorCode::DecisionRequired,
                ..malformed(format!("accepted 설계 finding {}의 선행 ticket/spec/ADR wikilink가 없습니다", finding.id))
            });
        }
        let mut events: Vec<(u64, &str)> = keyed(&confirmations, &finding.id)
            .iter()
            .map(|item| (item.reviewer_ordinal, item.status.as_str()))
            .chain(keyed(&machine_confirmations, &finding.id).iter().map(|item| (item.round, item.status.as_str())))
            .collect();
        events.sort_by_key(|(ordinal, _)| *ordinal);
        let trailing_unresolved =
            events.iter().rev().take_while(|(_, status)| UNRESOLVED_STATES.contains(status)).count();
        if trailing_unresolved >= REPEATED_UNRESOLVED_LIMIT {
            repeated.push(&finding.id);
        } else if events.last().is_none_or(|(_, status)| *status != PM_REVIEW_CONFIRMATION_RESOLVED) {
            accepted.push((finding.clone(), disposition.clone()));
        }
    }
    if !repeated.is_empty() {
        repeated.sort();
        return Err(ReviewError {
            code: ReviewErrorCode::RepeatedUnresolved,
            ..malformed(format!("동일 accepted finding 2회 연속 미해소/퇴행: {}", py_repr_str_list(&repeated)))
        });
    }
    let cursor_baseline = last_confirmation_round.unwrap_or(0);
    let confirmation_cursor = findings
        .iter()
        .map(|finding| {
            let floor =
                confirmation_floor(finding, keyed(&confirmations, &finding.id), keyed(&machine_confirmations, &finding.id));
            (finding.id.clone(), cursor_baseline.max(floor))
        })
        .collect();
    Ok(ReviewAccepted { accepted, finding_zero: !zero_channels.is_empty(), confirmation_cursor })
}

/// `_pm_review_machine_confirmation_count` — 그 채널 접두의 기계·PM-owned 확인 행 수(관용 카운트).
fn machine_confirmation_count(ticket_text: &str, reviewer_role: &str) -> Result<usize, ReviewError> {
    let prefix = format!("{}-", finding_id_prefix(reviewer_role)?);
    let mut total = 0;
    for block in json_blocks(ticket_text)? {
        if block.kind != PM_REVIEW_CONFIRMATION_BLOCK {
            continue;
        }
        // 수락한 지적이 같은 블록을 먼저 엄격히 확인해 공개 함수로는 이 갈래에 닿지 않는다(Python 과 같은 줄).
        let Some(JValue::Arr(rows)) = block.get("confirmations") else { continue };
        total += rows.iter().filter(|row| matches!(row.get("id"), Some(JValue::Str(id)) if id.starts_with(&prefix))).count();
    }
    Ok(total)
}

/// `pm_verified_evidence_problem` — pm-verified 완료 처분의 증거 판정(채널 하나). 통과면 None, 막히면 사유 글.
/// Err 는 review 역할이 아닌 `reviewer_role`(Python 과 같은 malformed 글)과 깊이 초과뿐이다.
pub fn pm_verified_evidence_problem(
    ticket_text: &str,
    rounds: &[Round],
    reviewer_role: &str,
    surface_floor: Option<usize>,
) -> Result<Option<String>, ReviewError> {
    if !is_review_role(reviewer_role) {
        return Err(malformed(format!(
            "pm-verified 증거 판정 채널이 review 채널이 아닙니다: {}",
            py_repr_str(reviewer_role)
        )));
    }
    let review_accepted = match parse_pm_review_accepted(ticket_text, rounds) {
        Ok(review_accepted) => review_accepted,
        Err(error) if error.json_too_deep => return Err(error),
        Err(error) => return Ok(Some(format!("수락한 지적 파싱 실패[{}]: {}", error.code.as_str(), error.message))),
    };
    let channel_accepted: Vec<&str> = review_accepted
        .accepted
        .iter()
        .filter(|(finding, _)| finding.reviewer_role == reviewer_role)
        .map(|(finding, _)| finding.id.as_str())
        .collect();
    if !channel_accepted.is_empty() {
        return Ok(Some(format!("{reviewer_role} 채널 PM 판정 accepted 남은 지적이 있습니다: {}", channel_accepted.join(", "))));
    }
    let declared = collect_review_finding_declarations(reviewer_role, rounds)?;
    let Some(surface_floor) = surface_floor else {
        return Ok(Some(format!("{reviewer_role} 채널 판정 범위의 남은 지적 하한을 확인할 수 없어 차단합니다(미상)")));
    };
    if declared.len() < surface_floor {
        return Ok(Some(format!(
            "{reviewer_role} 채널 판정 범위 finding {}건이 남은 지적 {surface_floor}건에 못 미칩니다 — 전건 처분 후 다시 선언하세요",
            declared.len()
        )));
    }
    let mut rejected: BTreeSet<String> = BTreeSet::new();
    for item in surface_rounds(rounds) {
        if item.role != reviewer_role {
            continue;
        }
        rejected.extend(rejected_finding_ids(ticket_text, reviewer_role, item.ordinal)?);
    }
    let had_accepted = declared.iter().any(|id| !rejected.contains(id));
    if had_accepted && machine_confirmation_count(ticket_text, reviewer_role)? < 1 {
        return Ok(Some(format!("{reviewer_role} 채널의 기계 확인({PM_REVIEW_CONFIRMATION_BLOCK}) 기록이 없습니다")));
    }
    Ok(None)
}

/// `_pm_review_summary_section_rows` — 한 리뷰 라운드의 요약 줄.
fn summary_section_rows(round: &Round, label: &str, pm_area: &str) -> Result<Vec<String>, ReviewError> {
    let blocks = section_review_blocks(round)?;
    if blocks.is_empty() {
        return Ok(vec![format!("  {label} versioned block 없음")]);
    }
    if blocks.len() != 1 {
        return Err(malformed(format!(
            "reviewer ordinal={}에는 {PM_REVIEW_BLOCK} block이 정확히 하나여야 합니다",
            round.ordinal
        )));
    }
    let value = &blocks[0].value;
    exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK)?;
    let block_version = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS)?;
    let (Some(JValue::Arr(raw_findings)), Some(JValue::Arr(raw_confirmations))) =
        (blocks[0].get("findings"), blocks[0].get("confirmations"))
    else {
        return Err(malformed("findings/confirmations는 JSON array여야 합니다"));
    };
    let mut findings = Vec::new();
    for item in raw_findings {
        findings.push(parse_finding(item, round.ordinal, &round.role, block_version)?);
    }
    let mut confirmations = Vec::new();
    for item in raw_confirmations {
        confirmations.push(parse_confirmation(item, round.ordinal, &round.role)?);
    }
    // 판정 블록 해석이 finding 0건 확인보다 먼저다(판정 블록이 깨지면 finding 0건 라운드도 요약 불가).
    let dispositions = disposition_rows_for_ordinal(pm_area, round.ordinal, &round.role)?;
    if findings.is_empty() && confirmations.is_empty() {
        return Ok(vec![format!("  {label} finding 0건")]);
    }
    let decision = |id: &str| dispositions.iter().rev().find(|d| d.id == id).map_or("미판정", |d| d.decision.as_str());
    let mut rows: Vec<String> = findings
        .iter()
        .map(|f| {
            let severity = if f.severity.is_empty() { PM_REVIEW_SEVERITY_UNSPECIFIED_LABEL } else { &f.severity };
            format!("  {label} {} severity={severity} class={} PM={}", f.id, f.classification, decision(&f.id))
        })
        .collect();
    rows.extend(confirmations.iter().map(|c| format!("  {label} {} 확인={}", c.id, c.status)));
    Ok(rows)
}

/// `_pm_review_summary_rows` — 리뷰 라운드마다 요약 줄. 라운드 하나의 손상은 그 라운드 경고 줄로 접되 깊이 초과는 Err.
fn summary_rows(ticket_text: &str, rounds: &[Round]) -> Result<Vec<String>, ReviewError> {
    let refused = refused_rounds(rounds);
    let mut rows = Vec::new();
    for item in sorted_by_ordinal(rounds) {
        if !is_review_role(&item.role) {
            continue;
        }
        let label = format!("{}[{}]", item.role, item.ordinal);
        if refused.contains(&(item.role.as_str(), item.ordinal)) {
            rows.push(format!("  {label} 돌려받기 거부(판정 범위 제외)"));
            continue;
        }
        match summary_section_rows(item, &label, ticket_text) {
            Ok(section) => rows.extend(section),
            Err(error) if error.json_too_deep => return Err(error),
            Err(error) => rows.push(format!("  {label} ⚠ 요약 불가: {error}")),
        }
    }
    Ok(rows)
}

/// `render_pm_review_summary` — `board show` 끝의 리뷰 finding 요약(없으면 빈 글).
/// Err 는 깊이 초과뿐이다(그 밖의 손상은 그 라운드 한 줄 `⚠ 요약 불가: 글` 로 접는다).
pub fn render_pm_review_summary(ticket_text: &str, rounds: &[Round]) -> Result<String, ReviewError> {
    let rows = summary_rows(ticket_text, rounds)?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("-- 리뷰 finding 요약 --\n{}\n", rows.join("\n")))
}

/// `review_residual` — 판정 범위 code-reviewer 라운드 가운데 마지막 것의 남은 must-fix 건수. 그 라운드가 없으면 None.
/// Err 는 깊이 초과뿐이다.
pub fn review_residual(rounds: &[Round]) -> Result<Option<ReviewResidual>, ReviewError> {
    let Some(last) = surface_rounds(rounds).into_iter().filter(|item| item.role == INTERNAL_REVIEW_ROLE).last() else {
        return Ok(None);
    };
    let assessment = round_verdict(&last.text)?;
    let outcome = &assessment.outcome;
    let must_fix = match (outcome.verdict, &outcome.must_fix_items) {
        (Some(0), _) => Some(0),
        (Some(1), Some(items)) => Some(items.len()),
        _ => None,
    };
    let diagnostic = match (&must_fix, &assessment.diagnostic) {
        (None, Some(diagnostic)) => Some(diagnostic.message()),
        _ => None,
    };
    Ok(Some(ReviewResidual { ordinal: last.ordinal, must_fix, diagnostic }))
}

/// `_review_residual_problem` — 남은 것이 처분·확인되지 않은 사유 글.
fn review_residual_problem(residual: &ReviewResidual, problem: &str) -> String {
    let label = match residual.must_fix {
        None => "미상(판정 무효)".to_string(),
        Some(count) => format!("must-fix {count}건"),
    };
    let mut message = format!(
        "code-reviewer 리뷰 라운드 {:02} 의 남은 지적 {label} 가 처분·확인되지 않았습니다 — {problem}",
        residual.ordinal
    );
    if let Some(diagnostic) = &residual.diagnostic {
        message.push_str(&format!("\n판정 추출 진단: {diagnostic}"));
    }
    message
}

/// `review_completion_problem` — 완료를 막는 남은 리뷰 사유(없으면 None). Err 는 깊이 초과뿐이다.
pub fn review_completion_problem(ticket_text: &str, rounds: &[Round]) -> Result<Option<String>, ReviewError> {
    let Some(residual) = review_residual(rounds)? else { return Ok(None) };
    if residual.must_fix == Some(0) {
        return Ok(None);
    }
    let problem = pm_verified_evidence_problem(ticket_text, rounds, INTERNAL_REVIEW_ROLE, residual.must_fix)?;
    Ok(problem.map(|problem| review_residual_problem(&residual, &problem)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(role: &str, ordinal: u64, text: &str) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending: false }
    }

    /// 겹침 깊이가 `1 + arrays` 인 `kind` 블록(앞 칸은 `fields`).
    fn nested_block(kind: &str, fields: &str, arrays: usize) -> String {
        format!("```{kind}\n{{{fields}\"x\":{}{}}}\n```\n", "[".repeat(arrays), "]".repeat(arrays))
    }

    const REVIEW_FIELDS: &str = "\"version\":3,\"findings\":[],\"confirmations\":[],";
    const DISPOSITION_FIELDS: &str = "\"version\":1,\"reviewer_ordinal\":1,\"dispositions\":[],";
    /// 깊이 129(상한 128 초과)와 128 을 만드는 배열 수.
    const TOO_DEEP_ARRAYS: usize = 128;
    const DEEPEST_READABLE_ARRAYS: usize = 127;
    const DEPTH_MESSAGE: &str = "JSON 파싱 실패: JSON 겹침 깊이가 128 을 넘는다: line 1 column";
    const MUST_FIX_REVIEW: &str = "## must-fix\n- F-001 수정\n\n판정: 반려\n\n```pm-review-v1\n{\"version\":2,\"findings\":[{\"id\":\"F-001\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"a\",\"evidence\":\"e\",\"recommendation\":\"r\",\"design_change\":false}],\"confirmations\":[]}\n```\n";

    fn assert_too_deep(error: ReviewError, kind: &str) {
        assert!(error.json_too_deep, "{}", error.message);
        assert!(error.message.starts_with(&format!("{kind} {DEPTH_MESSAGE}")), "{}", error.message);
    }

    #[test]
    fn summary_lists_findings_with_pm_decision() {
        let ticket = "---\nid: T-1\n---\n```pm-review-disposition-v1\n{\"version\":1,\"reviewer_ordinal\":2,\"dispositions\":[{\"id\":\"F-001\",\"decision\":\"accepted\",\"reason\":\"x\",\"scope\":\"s\",\"prerequisite\":\"\"}]}\n```\n";
        let out = render_pm_review_summary(ticket, &[round("developer", 1, "d"), round("code-reviewer", 2, MUST_FIX_REVIEW)]);
        assert_eq!(
            out.unwrap(),
            "-- 리뷰 finding 요약 --\n  code-reviewer[2] F-001 severity=must-fix class=implementation-defect PM=accepted\n"
        );
        assert_eq!(render_pm_review_summary(ticket, &[round("developer", 1, "d")]).unwrap(), "", "리뷰 라운드 없음");
    }

    #[test]
    fn summary_reports_block_errors_per_round() {
        let bad = "```pm-review-v1\n{\"version\": 2, \"findings\": [], \"confirmations\": [], \"x\": 1}\n```\n";
        let out = render_pm_review_summary("", &[round("code-reviewer", 1, bad), round("code-reviewer", 2, "no block")]);
        assert_eq!(
            out.unwrap(),
            "-- 리뷰 finding 요약 --\n  code-reviewer[1] ⚠ 요약 불가: pm-review-v1 schema 불일치(missing=[], extra=['x'])\n  code-reviewer[2] versioned block 없음\n"
        );
    }

    /// 요약의 깊이 초과는 그 라운드 경고 줄로 접지 않고 Err 다(리뷰 라운드의 블록, 명세의 판정 블록). 깊이 128 은 읽는다.
    #[test]
    fn summary_depth_overflow_is_an_error() {
        let deep_round = nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS);
        let error = render_pm_review_summary("", &[round("code-reviewer", 1, &deep_round)]).expect_err("리뷰 라운드 깊이 초과");
        assert_too_deep(error, PM_REVIEW_BLOCK);
        let deep_ticket = nested_block(PM_REVIEW_DISPOSITION_BLOCK, DISPOSITION_FIELDS, TOO_DEEP_ARRAYS);
        let error =
            render_pm_review_summary(&deep_ticket, &[round("code-reviewer", 1, MUST_FIX_REVIEW)]).expect_err("판정 블록 깊이 초과");
        assert_too_deep(error, PM_REVIEW_DISPOSITION_BLOCK);
        // 깊이 128 은 읽어서 스키마 손상으로 그 라운드 한 줄만 경고다.
        let readable = nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, DEEPEST_READABLE_ARRAYS);
        assert_eq!(
            render_pm_review_summary("", &[round("code-reviewer", 1, &readable)]).unwrap(),
            "-- 리뷰 finding 요약 --\n  code-reviewer[1] ⚠ 요약 불가: pm-review-v1 schema 불일치(missing=[], extra=['x'])\n"
        );
    }

    /// 짝 없는 대리 코드는 깊이 초과가 아니다 — 손상으로 그 라운드 한 줄에 접힌다(다른 동작 4).
    #[test]
    fn lone_surrogate_is_a_summary_warning_not_an_error() {
        let text = MUST_FIX_REVIEW.replace("\"evidence\":\"e\"", "\"evidence\":\"\\ud800\"");
        assert_eq!(
            render_pm_review_summary("", &[round("code-reviewer", 1, &text)]).unwrap(),
            "-- 리뷰 finding 요약 --\n  code-reviewer[1] ⚠ 요약 불가: pm-review-v1 JSON 파싱 실패: 짝 없는 대리 코드 \\ud800 는 지원하지 않는다\n"
        );
        let accepted = parse_pm_review_accepted("", &[round("code-reviewer", 1, &text)]).expect_err("손상");
        assert_eq!((accepted.code, accepted.json_too_deep), (ReviewErrorCode::Malformed, false));
    }

    /// 선언 수집은 읽지 못한 라운드를 건너뛰되 깊이 초과는 Err 다.
    #[test]
    fn declarations_skip_broken_rounds_but_not_depth_overflow() {
        let broken = "```pm-review-v1\n{\"a\":1}\n";
        let declared =
            collect_review_finding_declarations(INTERNAL_REVIEW_ROLE, &[round("code-reviewer", 1, broken), round("code-reviewer", 2, MUST_FIX_REVIEW)]);
        assert_eq!(declared.unwrap().into_iter().collect::<Vec<_>>(), ["F-001"]);
        let deep = nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS);
        let error = collect_review_finding_declarations(INTERNAL_REVIEW_ROLE, &[round("code-reviewer", 1, &deep)])
            .expect_err("깊이 초과는 건너뛰지 않는다");
        assert_too_deep(error, PM_REVIEW_BLOCK);
    }

    /// 남은 리뷰 건수·완료 판정 사유·pm-verified 증거는 깊이 초과를 판정 불능 진단이나 사유 글로 접지 않는다.
    #[test]
    fn residual_completion_and_evidence_raise_depth_overflow() {
        let deep_review = format!("판정: 반려\n\n## must-fix\n- 하나\n\n{}", nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS));
        let rounds = [round("code-reviewer", 1, &deep_review)];
        assert_too_deep(review_residual(&rounds).expect_err("남은 건수"), PM_REVIEW_BLOCK);
        assert_too_deep(review_completion_problem("", &rounds).expect_err("완료 판정 사유"), PM_REVIEW_BLOCK);
        // 남은 건수는 서고(must-fix 1) 명세의 판정 블록이 깊으면 증거 판정(수락한 지적)이 Err 를 올린다.
        let rounds = [round("code-reviewer", 1, MUST_FIX_REVIEW)];
        let deep_ticket = nested_block(PM_REVIEW_DISPOSITION_BLOCK, DISPOSITION_FIELDS, TOO_DEEP_ARRAYS);
        assert_eq!(review_residual(&rounds).unwrap().map(|r| r.must_fix), Some(Some(1)));
        assert_too_deep(review_completion_problem(&deep_ticket, &rounds).expect_err("완료 판정 사유"), PM_REVIEW_DISPOSITION_BLOCK);
        let evidence = pm_verified_evidence_problem(&deep_ticket, &rounds, INTERNAL_REVIEW_ROLE, Some(1));
        assert_too_deep(evidence.expect_err("증거"), PM_REVIEW_DISPOSITION_BLOCK);
        // 깊이 밖 손상은 지금처럼 사유 글이다.
        let broken = "```pm-review-disposition-v1\n{\"a\":}\n```\n";
        let reason = pm_verified_evidence_problem(broken, &rounds, INTERNAL_REVIEW_ROLE, Some(1)).unwrap();
        assert_eq!(
            reason.as_deref(),
            Some("수락한 지적 파싱 실패[malformed]: pm-review-disposition-v1 JSON 파싱 실패: Expecting value: line 1 column 6 (char 5)")
        );
    }

    #[test]
    fn evidence_refuses_a_non_review_role() {
        let error = pm_verified_evidence_problem("", &[], "developer", Some(0)).expect_err("리뷰 역할이 아님");
        assert_eq!(error.code, ReviewErrorCode::Malformed);
        assert_eq!(error.message, "pm-verified 증거 판정 채널이 review 채널이 아닙니다: 'developer'");
        assert!(!error.json_too_deep);
    }

    #[test]
    fn engine_error_names() {
        let deep = render_pm_review_summary("", &[round("code-reviewer", 1, &nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS))])
            .expect_err("깊이 초과");
        let message = deep.message.clone();
        let engine = review_engine_error(deep);
        assert_eq!((engine.kind.as_str(), engine.detail), ("RecursionError", message));
        let other = review_engine_error(malformed("글"));
        assert_eq!((other.kind.as_str(), other.detail.as_str()), ("PMReviewError", "글"));
    }
}

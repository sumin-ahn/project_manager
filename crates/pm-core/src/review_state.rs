//! 티켓 리뷰 상태 판정 (Python `domain/review_state.py` 의 2단계 몫과 `review_form` 의 PM-owned 술어).
//!
//! 명세와 읽은 라운드를 묶어 `board show` 의 리뷰 요약, 수락한 지적, 남은 리뷰 건수, 완료 판정 사유, pm-verified 증거
//! 사유를 세운다. 파일을 읽지 않는다. 블록 JSON 의 깊이 초과는 어느 자리에서도 사유 글·경고 줄·건너뜀으로 접지
//! 않고 `ReviewError.json_too_deep` 이 참인 Err 로 올린다(Rust 판만 읽지 못하는 입력이다).

use crate::design_rules::is_design_review;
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
use crate::review::{verify_form_values, PM_REVIEW_VERIFY_GAP_REASON};
use crate::review_verdict::{reply_outcome, round_verdict, ReplyOutcome};
use crate::round_form::REVIEW_SUBJECT_ROLE;
use crate::round_rules::Round;
use crate::session_rules::submit_records;
use crate::ticket_rules::parse_ticket_text;
use pm_pycompat::pyyaml::Value;
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_strip};
use pm_pycompat::pyjson::JValue;
use std::collections::{BTreeMap, BTreeSet};

/// 깊이 초과를 Python 이 깊이를 다 읽었을 때와 다르게 내는 엔진 오류 이름(T-1105 `load_rounds` 와 같다).
const DEPTH_ERROR_NAME: &str = "깊이 초과";
/// 리뷰 상태의 그 밖의 Err 이름(Python traceback 의 클래스 이름).
const REVIEW_ERROR_NAME: &str = "PMReviewError";
/// 확인 이력에서 남은 must-fix 로 세는 상태.
const UNRESOLVED_STATES: [&str; 2] = ["unresolved", "regressed"];
/// 받아들인 지적이 이 수만큼 이어 풀리지 않으면 되풀이다.
const REPEATED_UNRESOLVED_LIMIT: usize = 2;

/// 위임 라운드 없이 PM 이 직접 편집하는 티켓 등급 — 리뷰 라운드가 없으면 종결이 리뷰를 요구하지 않는다.
pub const PM_DIRECT_TIER: &str = "pm-direct";
/// 설계 라운드의 역할.
const ARCHITECT_ROLE: &str = "architect";
/// 구현 라운드의 역할.
const DEVELOPER_ROLE: &str = "developer";
/// 명세 머리말의 등급 키.
const TIER_KEY: &str = "tier";
/// 명세 머리말을 읽을 때의 출처 이름(오류 글).
const TICKET_TEXT_SOURCE: &str = "<티켓 명세>";
/// finding ID 숫자 자릿수 상한(`collect_review_finding_ids` 의 `\d{1,6}`).
const FINDING_ID_MAX_DIGITS: usize = 6;
/// 다음 finding ID 숫자의 최소 자릿수(`{:03d}`).
const FINDING_ID_MIN_WIDTH: usize = 3;

/// `PMReviewAccepted`: accepted 판정만 남은 지적과 확인 커서. Python 의 `finding_zero`(부르는 곳 없음)는 옮기지 않는다.
/// `confirmation_cursor` 는 finding 마다(나온 차례) 다음 기계 확인이 넘어서야 하는 developer 라운드 순번이다.
/// `seen` 은 `accepted` 와 같은 차례로 그 지적을 낸 리뷰의 순번이다. 설계의 리뷰가 낸 지적을 고친 설계의 리뷰가 다시 풀리지 않았다고 하면 그
/// 리뷰의 순번이다.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewAccepted {
    pub accepted: Vec<(Finding, Disposition)>,
    pub confirmation_cursor: Vec<(String, u64)>,
    pub seen: Vec<u64>,
}

const MUST_FIX: &str = "must-fix";

/// 읽어 짝을 맞춘 리뷰의 제안, PM 의 판정, 확인. 판정이 남았는지는 보지 않는다.
struct ReviewRecords {
    findings: Vec<Finding>,
    dispositions: Vec<Disposition>,
    confirmations: Vec<(String, Vec<Confirmation>)>,
    machine_confirmations: Vec<(String, Vec<MachineConfirmation>)>,
    last_confirmation_round: Option<u64>,
    /// 리뷰 라운드의 순번과 낸 세션의 이름.
    reviewers: BTreeMap<u64, Option<String>>,
    /// 제출한 설계와 구현 라운드의 순번.
    works: Vec<u64>,
}

impl ReviewRecords {
    fn disposition_of(&self, finding_id: &str) -> Option<&Disposition> {
        self.dispositions.iter().find(|item| item.id == finding_id)
    }

    /// 같은 변경을 본 다른 이름의 두 리뷰인가.
    fn beside(&self, one: u64, other: u64) -> bool {
        self.reviewers.get(&one) != self.reviewers.get(&other) && !work_between(&self.works, one, other)
    }

    /// 같은 변경을 본 다른 리뷰가 풀리지 않았다고 한 확인인가. 저마다의 마지막 확인을 본다. 풀리지 않았다는 확인이 둘이면 앞의 것만 남긴다.
    fn overruled(&self, all: &[Confirmation], one: &Confirmation) -> bool {
        let same_reviewer = |a: u64, b: u64| self.reviewers.get(&a) == self.reviewers.get(&b);
        let is_last = |item: &Confirmation| !all.iter().any(|later| later.reviewer_ordinal > item.reviewer_ordinal && same_reviewer(later.reviewer_ordinal, item.reviewer_ordinal) && !work_between(&self.works, later.reviewer_ordinal, item.reviewer_ordinal));
        let unsolved = |status: &str| UNRESOLVED_STATES.contains(&status);
        all.iter().filter(|other| self.beside(other.reviewer_ordinal, one.reviewer_ordinal) && unsolved(&other.status) && is_last(other)).any(|other| !unsolved(&one.status) || other.reviewer_ordinal < one.reviewer_ordinal)
    }

    /// 이 지적의 확인들 (순번, 상태, 리뷰의 확인인가). 순번 차례다. 같은 변경을 본 두 리뷰의 확인이 다르면 풀리지 않은 것만 남는다.
    fn events(&self, finding_id: &str) -> Vec<(u64, &str, bool)> {
        let by_reviewers = keyed(&self.confirmations, finding_id);
        let mut events: Vec<(u64, &str, bool)> = by_reviewers
            .iter()
            .filter(|item| !self.overruled(by_reviewers, item))
            .map(|item| (item.reviewer_ordinal, item.status.as_str(), true))
            .chain(keyed(&self.machine_confirmations, finding_id).iter().map(|item| (item.round, item.status.as_str(), false)))
            .collect();
        events.sort_by_key(|(ordinal, _, _)| *ordinal);
        events
    }

    /// 받아들였고 아직 풀리지 않은 지적들.
    fn open(&self) -> impl Iterator<Item = (&Finding, &Disposition)> {
        self.findings.iter().filter_map(|finding| {
            let disposition = self.disposition_of(&finding.id).filter(|disposition| disposition.decision == "accepted")?;
            (!self.resolved(finding)).then_some((finding, disposition))
        })
    }

    fn resolved(&self, finding: &Finding) -> bool {
        self.events(&finding.id).last().is_some_and(|(_, status, _)| *status == PM_REVIEW_CONFIRMATION_RESOLVED)
    }

    /// 풀리지 않은 필수 지적을 PM 이 아직 정하지 않았는가.
    fn undecided_must_fix(&self) -> bool {
        self.findings.iter().any(|finding| finding.severity == MUST_FIX && self.disposition_of(&finding.id).is_none() && !self.resolved(finding))
    }
}

/// `ReviewResidual`: 마지막 리뷰와 같은 변경을 본 리뷰들의 남은 must-fix 건수(None 은 판정 불능). 순번은 마지막 리뷰의 것이다.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewResidual {
    pub ordinal: u64,
    pub must_fix: Option<usize>,
    /// 한 리뷰의 가장 많은 건수. 두 리뷰가 같은 지적을 적을 수 있어, 티켓의 지적 수는 합이 아니라 이것과 견준다.
    pub floor: usize,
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

/// `_pm_review_is_pm_owned_binding` — 한 finding 의 strict PM-owned 이중 연결.
fn is_pm_owned_binding(disposition: Option<&Disposition>, verify_row: &VerifyRow) -> bool {
    disposition.is_some_and(|d| d.decision == "accepted" && d.scope.starts_with(PM_REVIEW_PM_OWNED_SCOPE_PREFIX))
        && !verify_row.machine_verifiable
        && verify_row.reason == PM_REVIEW_VERIFY_PM_OWNED_REASON
        && !verify_row.expected.is_empty()
}

/// `_pm_review_refused_rounds` — 엔진 표시가 붙은 라운드의 (역할, 순번).
pub(crate) fn refused_rounds(rounds: &[Round]) -> BTreeSet<(&str, u64)> {
    rounds.iter().filter(|item| refused_marker_present(&item.text)).map(|item| (item.role.as_str(), item.ordinal)).collect()
}

/// 순번으로 안정 정렬한 라운드(같은 순번은 입력 차례).
pub(crate) fn sorted_by_ordinal(rounds: &[Round]) -> Vec<&Round> {
    let mut sorted: Vec<&Round> = rounds.iter().collect();
    sorted.sort_by_key(|item| item.ordinal);
    sorted
}

/// `_pm_review_surface_rounds` — 판정 범위 리뷰 라운드(순번 순, 거부 표시·빈 양식 그대로 제외). 같은 변경의 다른 리뷰를 이미 냈으면 내지 않은 리뷰도
/// 뺀다.
pub(crate) fn surface_rounds(rounds: &[Round]) -> Vec<&Round> {
    surface_with(rounds, None)
}

/// `submitting` 은 지금 내는 리뷰의 순번이다. 제출 기록이 없어도 낸 것으로 본다.
fn surface_with(rounds: &[Round], submitting: Option<u64>) -> Vec<&Round> {
    let refused = refused_rounds(rounds);
    let unsent = unsent_beside(rounds, submitting);
    sorted_by_ordinal(rounds)
        .into_iter()
        .filter(|item| {
            is_review_role(&item.role) && !refused.contains(&(item.role.as_str(), item.ordinal)) && !item.pending && !unsent.contains(&item.ordinal)
        })
        .collect()
}

// ── 같은 변경을 본 리뷰들 ─────────────────────────────────────────────────

/// 제출한 설계와 구현 라운드의 순번.
fn submitted_works(rounds: &[Round]) -> Vec<u64> {
    rounds.iter().filter(|round| [ARCHITECT_ROLE, DEVELOPER_ROLE].contains(&round.role.as_str()) && !submit_records(&round.text).is_empty()).map(|round| round.ordinal).collect()
}

/// 두 순번 사이에 설계나 구현을 냈는가.
fn work_between(works: &[u64], one: u64, other: u64) -> bool {
    works.iter().any(|work| (one.min(other)..one.max(other)).contains(work))
}

/// 이 라운드를 낸 세션의 이름. 제출 기록이 없으면 None 이다.
fn submitter(round: &Round) -> Option<String> {
    submit_records(&round.text).pop().map(|record| record.by)
}

/// 내지 않은 리뷰 가운데, 같은 변경의 다른 리뷰를 이미 낸 것들의 순번. 아직 쓰는 중이거나 거둔 것이라 티켓의 판정에 들지 않는다.
fn unsent_beside(rounds: &[Round], submitting: Option<u64>) -> BTreeSet<u64> {
    let works = submitted_works(rounds);
    let reviews = rounds.iter().filter(|round| round.role == INTERNAL_REVIEW_ROLE);
    let (sent, unsent): (Vec<&Round>, Vec<&Round>) = reviews.partition(|round| Some(round.ordinal) == submitting || submitter(round).is_some());
    unsent.iter().map(|round| round.ordinal).filter(|one| sent.iter().any(|other| !work_between(&works, *one, other.ordinal))).collect()
}

/// 마지막 리뷰와 같은 변경을 본 리뷰들. 그 앞의 마지막 제출한 설계나 구현 라운드보다 뒤의 것이고 순번 차례다. 한 세션이 여러 번 냈으면 마지막
/// 것만이다.
pub fn last_reviews(rounds: &[Round]) -> Vec<&Round> {
    let reviews: Vec<&Round> = surface_rounds(rounds).into_iter().filter(|round| round.role == INTERNAL_REVIEW_ROLE).collect();
    let Some(last) = reviews.last().map(|round| round.ordinal) else { return Vec::new() };
    let works = submitted_works(rounds);
    let mut found: Vec<&Round> = Vec::new();
    for review in reviews.into_iter().rev().filter(|review| !work_between(&works, review.ordinal, last)) {
        if found.iter().all(|later| submitter(later) != submitter(review)) {
            found.push(review);
        }
    }
    found.reverse();
    found
}

/// 이 이름의 세션이 다음 리뷰에서 볼 것을 전에 본 적이 있는가. 다음 리뷰가 구현을 보면 설계만 본 리뷰는 세지 않는다. 낸 이름을 모르는 라운드는
/// 자기 것으로 본다.
pub fn has_reviewed(rounds: &[Round], name: &str) -> bool {
    let works = submitted_works(rounds);
    let works: Vec<Round> = rounds.iter().filter(|round| works.contains(&round.ordinal)).cloned().collect();
    let of_code = !is_design_review(&works, u64::MAX);
    let mut own = rounds.iter().filter(|round| round.role == INTERNAL_REVIEW_ROLE && !round.pending && submitter(round).is_none_or(|by| by == name));
    own.any(|round| !(of_code && is_design_review(&works, round.ordinal)))
}

/// 이 이름의 세션이 새 리뷰에서 확인할 지적을 낸 리뷰들(순번, 글). 새 설계나 구현 뒤의 리뷰면 그 앞의 리뷰 모두이고, 같은 변경을 다시 보면 자기가 낸
/// 것이다. 다른 세션이 이미 본 변경을 처음 보면 그 변경 앞의 리뷰들이다.
pub fn reviews_to_confirm<'a>(rounds: &'a [Round], name: &str) -> Vec<(u64, &'a str)> {
    let last = last_reviews(rounds);
    let shown = |reviews: Vec<&'a Round>| reviews.into_iter().map(|round| (round.ordinal, round.text.as_str())).collect();
    let work = submitted_works(rounds).into_iter().max().unwrap_or(0);
    if last.last().is_none_or(|review| review.ordinal < work) {
        return shown(last);
    }
    // 낸 이름을 모르는 라운드는 자기 것으로 본다.
    let own: Vec<&Round> = last.into_iter().filter(|round| submitter(round).is_none_or(|by| by == name)).collect();
    if !own.is_empty() {
        return shown(own);
    }
    // 라운드는 순번 차례로 읽힌다.
    shown(last_reviews(&rounds[..rounds.partition_point(|round| round.ordinal < work)]))
}

/// [`reviews_to_confirm`] 에, 받아들였고 아직 풀리지 않은 지적을 낸 더 앞의 리뷰를 더한 것. 뒤늦게 낸 리뷰의 지적은 마지막 리뷰의 것이 아니어서 그것만
/// 보면 아무도 확인하지 않는다. 같은 변경의 것은 자기가 낸 것만이다. PM 이 직접 고치는 티켓은 고친 것의 라운드가 없어 모두 같은 변경이다. 판정하지 않은 지적이 남은 티켓은 더할 것을 아직 모른다.
pub fn open_reviews_to_confirm<'a>(ticket_text: &str, rounds: &'a [Round], name: &str) -> Result<Vec<(u64, &'a str)>, ReviewError> {
    let mut found = reviews_to_confirm(rounds, name);
    let work = submitted_works(rounds).into_iter().max().unwrap_or(0);
    let accepted = match parse_pm_review_accepted(ticket_text, rounds) {
        Ok(found) => found.accepted,
        Err(error) if error.json_too_deep => return Err(error),
        Err(_) => return Ok(found),
    };
    for round in rounds.iter().filter(|round| round.role == INTERNAL_REVIEW_ROLE && (round.ordinal < work || submitter(round).as_deref() == Some(name))) {
        let open = accepted.iter().any(|(finding, _)| finding.reviewer_ordinal == round.ordinal);
        if open && found.iter().all(|(ordinal, _)| *ordinal != round.ordinal) {
            found.push((round.ordinal, round.text.as_str()));
        }
    }
    found.sort_by_key(|(ordinal, _)| *ordinal);
    Ok(found)
}

/// 이 리뷰가 확인에 적은 지적 가운데, 같은 변경을 본 다른 세션의 리뷰가 낸 것 (번호, 그 라운드 파일). 고치기 전의 지적이라 확인할 것이 없다.
pub fn confirmed_beside(rounds: &[Round], ordinal: u64, name: &str) -> Result<Vec<(String, String)>, ReviewError> {
    let Some(round) = rounds.iter().find(|round| round.role == INTERNAL_REVIEW_ROLE && round.ordinal == ordinal) else { return Ok(Vec::new()) };
    let works = submitted_works(rounds);
    let (_, confirmations) = parse_review_block(&block_for_round(ordinal, &round.text)?, ordinal, &round.role)?;
    let mut found = Vec::new();
    for other in rounds.iter().filter(|other| other.role == INTERNAL_REVIEW_ROLE && other.ordinal != ordinal && !work_between(&works, other.ordinal, ordinal) && submitter(other).is_some_and(|by| by != name)) {
        let (findings, _) = parse_review_block(&block_for_round(other.ordinal, &other.text)?, other.ordinal, &other.role)?;
        found.extend(findings.into_iter().filter(|finding| confirmations.iter().any(|item| item.id == finding.id)).map(|finding| (finding.id, other.file_name.clone())));
    }
    Ok(found)
}

/// 두 이름 이상의 세션이 낸 리뷰가 있는 티켓인가. 그러면 한 리뷰의 통과로 끝내지 않고 지적을 모두 본다.
fn several_reviewers(rounds: &[Round]) -> bool {
    let names: BTreeSet<String> = rounds.iter().filter(|round| round.role == INTERNAL_REVIEW_ROLE).filter_map(submitter).collect();
    names.len() > 1
}

/// `_pm_review_section_review_blocks` — 그 라운드 파일 안의 리뷰 블록.
fn section_review_blocks(round: &Round) -> Result<Vec<Block>, ReviewError> {
    Ok(json_blocks(&round.text)?.into_iter().filter(|block| block.kind == PM_REVIEW_BLOCK).collect())
}

/// `collect_review_finding_declarations(_, reviewer_role, rounds, before_ordinal)` — 판정 범위에 실재하는 그 채널 finding ID.
/// `before_ordinal` 을 주면 그 순번 앞 라운드만 센다. 읽지 못한 라운드는 건너뛰고(Python 과 같음) 깊이 초과만 Err.
pub fn collect_review_finding_declarations(
    reviewer_role: &str,
    rounds: &[Round],
    before_ordinal: Option<u64>,
) -> Result<BTreeSet<String>, ReviewError> {
    let prefix = format!("{}-", finding_id_prefix(reviewer_role)?);
    let mut declared = BTreeSet::new();
    for item in surface_rounds(rounds) {
        if item.role != reviewer_role || before_ordinal.is_some_and(|before| item.ordinal >= before) {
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

/// `_pm_review_verify_round_declarations` — 그 developer 라운드(순번 `ordinal`, 글 `text`)가 남긴 (채워진 verify 행, 자리표시자
/// 그대로인 ID). 블록이 없으면 둘 다 비고, 자리표시자 ID 는 나온 차례로 겹침 없이 채워진 행이 없는 것만이다.
pub fn verify_round_declarations(ordinal: u64, text: &str) -> Result<(BTreeMap<String, VerifyRow>, Vec<String>), ReviewError> {
    let blocks: Vec<Block> = json_blocks(&requote_verify_placeholder(text))?
        .into_iter()
        .filter(|block| block.kind == PM_REVIEW_VERIFY_BLOCK)
        .collect();
    let Some(block) = blocks.first() else { return Ok((BTreeMap::new(), Vec::new())) };
    if blocks.len() != 1 {
        return Err(malformed(format!("developer ordinal={ordinal}에는 {PM_REVIEW_VERIFY_BLOCK} block이 최대 하나여야 합니다")));
    }
    let value = &block.value;
    exact_keys(value, &PM_REVIEW_VERIFY_PAYLOAD_KEYS, PM_REVIEW_VERIFY_BLOCK)?;
    version(value, PM_REVIEW_VERIFY_BLOCK, &[PM_REVIEW_VERIFY_VERSION])?;
    let Some(JValue::Arr(verifications)) = block.get("verifications") else {
        return Err(malformed("verifications는 JSON array여야 합니다"));
    };
    let mut rows: BTreeMap<String, VerifyRow> = BTreeMap::new();
    let mut unfilled: Vec<String> = Vec::new();
    for item in verifications {
        if verify_row_is_unfilled(item) {
            if let Some(JValue::Str(finding_id)) = item.get("id") {
                let finding_id = py_strip(finding_id);
                if !finding_id.is_empty() && !unfilled.iter().any(|seen| seen == finding_id) {
                    unfilled.push(finding_id.to_string());
                }
            }
            continue;
        }
        let row = parse_verify_row(item)?;
        if rows.contains_key(&row.id) {
            return Err(malformed(format!("developer ordinal={ordinal} verify ID 중복: {}", row.id)));
        }
        rows.insert(row.id.clone(), row);
    }
    unfilled.retain(|finding_id| !rows.contains_key(finding_id));
    Ok((rows, unfilled))
}

/// `_pm_review_verify_rows_for_round` — 그 developer 라운드의 채워진 verify 행(기계 확인 연결의 검사 범위).
pub(crate) fn verify_rows_for_round(round: &Round) -> Result<BTreeMap<String, VerifyRow>, ReviewError> {
    Ok(verify_round_declarations(round.ordinal, &round.text)?.0)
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
pub(crate) fn rejected_finding_ids(
    ticket_text: &str,
    reviewer_role: &str,
    reviewer_ordinal: u64,
) -> Result<BTreeSet<String>, ReviewError> {
    Ok(disposition_rows_for_ordinal(ticket_text, reviewer_ordinal, reviewer_role)?
        .1
        .into_iter()
        .filter(|(row, _)| row.decision == "rejected")
        .map(|(row, _)| row.id)
        .collect())
}

/// PM 이 받아들이지 않은 지적의 번호와 까닭(라운드 차례).
pub fn rejected_findings(ticket_text: &str, rounds: &[Round]) -> Result<Vec<(String, String)>, ReviewError> {
    let mut found = Vec::new();
    for round in rounds.iter().filter(|round| REVIEW_ROLES.contains(&round.role.as_str())) {
        let (_, rows) = disposition_rows_for_ordinal(ticket_text, round.ordinal, &round.role)?;
        found.extend(rows.into_iter().filter(|(row, _)| row.decision == "rejected").map(|(row, _)| (row.id, row.reason)));
    }
    Ok(found)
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

/// 판정 블록 하나와 검증한 판정 행·그 행의 원래 값.
pub(crate) type DispositionRows = (Option<Block>, Vec<(Disposition, Vec<(String, JValue)>)>);

/// `_pm_review_disposition_rows_for_ordinal` — 그 채널·순번의 유일한 PM 판정 블록과 검증한 판정 행(원래 값과 함께). 블록이
/// 없으면 (None, 빈 목록).
pub(crate) fn disposition_rows_for_ordinal(ticket_text: &str, ordinal: u64, role: &str) -> Result<DispositionRows, ReviewError> {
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
    let Some(block) = matches.pop() else { return Ok((None, Vec::new())) };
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
        return Ok((Some(block), Vec::new()));
    }
    exact_keys(&block.value, &disposition_payload_keys(&block, &PM_REVIEW_DISPOSITION_PAYLOAD_KEYS), PM_REVIEW_DISPOSITION_BLOCK)?;
    let Some(JValue::Arr(raw_rows)) = block.get("dispositions") else {
        return Err(malformed("dispositions는 JSON array여야 합니다"));
    };
    let mut rows = Vec::new();
    for raw in raw_rows {
        let parsed = parse_disposition(raw, ordinal, role)?;
        // 판정 행 판독이 바로 위에서 객체 꼴을 확인했다.
        let JValue::Obj(entries) = raw else { return Err(malformed("disposition은 JSON object여야 합니다")) };
        rows.push((parsed, entries.clone()));
    }
    if has_duplicate(rows.iter().map(|(row, _)| row.id.as_str())) {
        return Err(malformed(format!("{label} disposition ID 중복")));
    }
    Ok((Some(block), rows))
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

/// 리뷰 제안, PM 판정, 확인을 읽어 서로 맞는지 본다. `submitting` 은 지금 내는 리뷰의 순번이다.
fn read_review_records(ticket_text: &str, rounds: &[Round], submitting: Option<u64>) -> Result<ReviewRecords, ReviewError> {
    let reviewer_sections = surface_with(rounds, submitting);
    let refused = refused_rounds(rounds);
    let unsent = unsent_beside(rounds, submitting);
    let mut review_by_channel: Vec<((String, u64), Block)> = Vec::new();
    let mut dev_rounds_by_ordinal: BTreeMap<u64, &Round> = BTreeMap::new();
    let mut pending_dev_ordinals: BTreeSet<u64> = BTreeSet::new();
    for item in sorted_by_ordinal(rounds) {
        if refused.contains(&(item.role.as_str(), item.ordinal)) || (item.role == INTERNAL_REVIEW_ROLE && unsent.contains(&item.ordinal)) {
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
    let mut verify_rows_cache: BTreeMap<u64, BTreeMap<String, VerifyRow>> = BTreeMap::new();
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
        let verify_rows = match verify_rows_cache.entry(round_ordinal) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(verify_rows_for_round(target)?),
        };
        let Some(JValue::Arr(raw_rows)) = block.get("confirmations") else {
            return Err(malformed("confirmations는 JSON array여야 합니다"));
        };
        // 같은 블록 안 같은 ID 의 둘째 행은 첫 행이 올린 확인 하한(= 이 round)에 아래 하한 검사로 먼저 막힌다.
        // 그래서 Python 의 블록 안 ID 중복 검사(704~705행)는 닿지 않아 옮기지 않는다.
        for raw in raw_rows {
            let row = parse_machine_confirmation_row(raw, round_ordinal)?;
            let Some(source_finding) = findings.iter().find(|finding| finding.id == row.id) else {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} id={}가 알려진 finding ID를 참조하지 않습니다",
                    row.id
                )));
            };
            // 이 확인을 적은 뒤에 낸 리뷰는 앞서 나와도 된다. 어느 것이 뒤인지는 `events` 가 순번으로 가른다.
            let floor = confirmation_floor(source_finding, &[], keyed(&machine_confirmations, &row.id));
            if round_ordinal <= floor {
                return Err(malformed(format!(
                    "{PM_REVIEW_CONFIRMATION_BLOCK} id={}의 round={round_ordinal}가 그 finding 의 선언/기존 확인(ordinal={floor}) 보다 뒤가 아닙니다 — 선-선언 round 차용이거나 과거 round 로 최신 관측을 덮어씁니다",
                    row.id
                )));
            }
            let Some(verify_row) = verify_rows.get(&row.id) else {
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
    }

    let reviewers = reviewer_sections.iter().map(|round| (round.ordinal, submitter(round))).collect();
    Ok(ReviewRecords { findings, dispositions, confirmations, machine_confirmations, last_confirmation_round, reviewers, works: submitted_works(rounds) })
}

/// `parse_pm_review_accepted` — 리뷰 제안·PM 판정·확인 상태를 accepted 만 남은 지적으로 줄인다. 지적이 없는 리뷰는 판정을 기다리지 않는다.
pub fn parse_pm_review_accepted(ticket_text: &str, rounds: &[Round]) -> Result<ReviewAccepted, ReviewError> {
    let records = read_review_records(ticket_text, rounds, None)?;
    let ReviewRecords { findings, dispositions, confirmations, machine_confirmations, last_confirmation_round, .. } = &records;
    let disposition_of = |finding_id: &str| records.disposition_of(finding_id);
    let pending: Vec<&str> = {
        let mut ids: Vec<&str> =
            findings.iter().map(|finding| finding.id.as_str()).filter(|id| disposition_of(id).is_none()).collect();
        ids.sort();
        ids
    };
    if !pending.is_empty() {
        let mut pairs: BTreeSet<(String, u64)> = BTreeSet::new();
        for finding_id in &pending {
            let finding = findings.iter().find(|finding| finding.id == *finding_id).expect("미판정 ID 는 finding 이다");
            pairs.insert((finding.reviewer_role.clone(), finding.reviewer_ordinal));
        }
        let mut channel_labels: Vec<String> = pairs.iter().map(|(role, ordinal)| format!("{role}[{ordinal}]")).collect();
        channel_labels.sort();
        return Err(ReviewError {
            code: ReviewErrorCode::Pending,
            message: format!(
                "PM 미판정 finding={}; 대상 채널={}",
                py_repr_str_list(&pending),
                py_repr_str_list(&channel_labels)
            ),
            channels: pairs.into_iter().collect(),
            json_too_deep: false,
        });
    }
    let mut required: Vec<&str> =
        dispositions.iter().filter(|item| item.decision == "decision-required").map(|item| item.id.as_str()).collect();
    required.sort();
    if !required.is_empty() {
        return Err(ReviewError {
            code: ReviewErrorCode::DecisionRequired,
            ..malformed(format!("선행 권위 결정이 필요한 finding: {}", py_repr_str_list(&required)))
        });
    }
    let accepted = records.open().map(|(finding, disposition)| (finding.clone(), disposition.clone())).collect();
    let of_design = |ordinal: u64| is_design_review(rounds, ordinal);
    let seen_at = |finding: &Finding| {
        let again = records.events(&finding.id).into_iter().filter(|(ordinal, _, by_reviewer)| *by_reviewer && of_design(*ordinal)).map(|(ordinal, _, _)| ordinal).max();
        again.filter(|_| of_design(finding.reviewer_ordinal)).unwrap_or(finding.reviewer_ordinal)
    };
    let seen = records.open().map(|(finding, _)| seen_at(finding)).collect();
    // 확인 커서 = max(이 ID 의 인과 하한, 명세 전역 단조 커서). 새 확인 블록은 명세 끝에 붙어 두 제약을 다 넘어야 한다.
    let baseline = last_confirmation_round.unwrap_or(0);
    let confirmation_cursor = findings
        .iter()
        .map(|finding| {
            let floor = confirmation_floor(
                finding,
                keyed(confirmations, &finding.id),
                keyed(machine_confirmations, &finding.id),
            );
            (finding.id.clone(), baseline.max(floor))
        })
        .collect();
    Ok(ReviewAccepted { accepted, confirmation_cursor, seen })
}

/// 두 번 이어 풀리지 않은 지적과, 둘째로 그렇게 본 순번. 앞에 센 확인보다 뒤에 고친 구현이
/// 있을 때만 센다. 풀렸거나 그 사이에 설계를 냈으면 처음부터 센다. 거절한 지적과
/// 지금 풀린 지적은 들지 않는다. 설계의 리뷰는 고친 코드를 보지 않으므로 거기서 풀리지 않은 것은 세지 않는다. `submitting` 은 지금 내는 리뷰의 순번이다.
pub fn repeated_findings(ticket_text: &str, rounds: &[Round], submitting: Option<u64>) -> Result<Vec<(String, u64)>, ReviewError> {
    let records = read_review_records(ticket_text, rounds, submitting)?;
    let designs: Vec<u64> = rounds.iter().filter(|round| round.role == ARCHITECT_ROLE && !round.pending).map(|round| round.ordinal).collect();
    let fixes: Vec<u64> = rounds.iter().filter(|round| round.role == REVIEW_SUBJECT_ROLE && !round.pending).map(|round| round.ordinal).collect();
    let mut found = Vec::new();
    for (finding, _) in records.open() {
        let (mut unsolved, mut before, mut counted, mut repeated) = (0, 0, finding.reviewer_ordinal, None);
        for (ordinal, status, by_reviewer) in records.events(&finding.id) {
            if !UNRESOLVED_STATES.contains(&status) || designs.iter().any(|design| (before..ordinal).contains(design)) {
                (unsolved, repeated) = (0, None);
            }
            let fixed_since = fixes.iter().any(|fix| (counted + 1..=ordinal).contains(fix));
            if UNRESOLVED_STATES.contains(&status) && !(by_reviewer && is_design_review(rounds, ordinal)) && fixed_since {
                (unsolved, counted) = (unsolved + 1, ordinal);
            }
            if unsolved == REPEATED_UNRESOLVED_LIMIT {
                repeated = repeated.or(Some(ordinal));
            }
            before = ordinal;
        }
        found.extend(repeated.map(|ordinal| (finding.id.clone(), ordinal)));
    }
    Ok(found)
}

/// 판정하지 않았거나, 받아들였고 풀리지 않은 지적이 있는 까닭. 지적의 수가 판정의 필수 지적 수에 못 미쳐도 까닭이다.
/// 풀렸다는 것은 뒤에 낸 리뷰나 기계 확인이 적은 것이고, 둘 가운데 하나면 된다. Err 는 리뷰 역할이 아닌 `reviewer_role` 과 깊이 초과뿐이다.
pub fn pm_verified_evidence_problem(ticket_text: &str, rounds: &[Round], reviewer_role: &str, surface_floor: Option<usize>) -> Result<Option<String>, ReviewError> {
    if !is_review_role(reviewer_role) {
        return Err(malformed(format!("pm-verified 증거 판정 채널이 review 채널이 아닙니다: {}", py_repr_str(reviewer_role))));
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
    let declared = collect_review_finding_declarations(reviewer_role, rounds, None)?;
    let Some(surface_floor) = surface_floor else {
        return Ok(Some(format!("{reviewer_role} 채널 판정 범위의 남은 지적 하한을 확인할 수 없어 차단합니다(미상)")));
    };
    if declared.len() < surface_floor {
        return Ok(Some(format!(
            "{reviewer_role} 채널 판정 범위 finding {}건이 남은 지적 {surface_floor}건에 못 미칩니다 — 전건 처분 후 다시 선언하세요",
            declared.len()
        )));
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
    let dispositions: Vec<Disposition> =
        disposition_rows_for_ordinal(pm_area, round.ordinal, &round.role)?.1.into_iter().map(|(row, _)| row).collect();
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

/// `review_residual` — 마지막 리뷰와 같은 변경을 본 리뷰들의 남은 must-fix 건수의 합. 하나라도 읽지 못하면 미상이다. 리뷰가 없으면 None.
/// Err 는 깊이 초과뿐이다.
pub fn review_residual(rounds: &[Round]) -> Result<Option<ReviewResidual>, ReviewError> {
    let mut residual: Option<ReviewResidual> = None;
    for review in last_reviews(rounds) {
        let assessment = round_verdict(&review.text)?;
        let must_fix = match (assessment.outcome.verdict, &assessment.outcome.must_fix_items) {
            (Some(0), _) => Some(0),
            (Some(1), Some(items)) => Some(items.len()),
            _ => None,
        };
        let (earlier, floor, unread) = residual.map_or((Some(0), 0, None), |found| (found.must_fix, found.floor, found.diagnostic));
        let diagnostic = unread.or_else(|| assessment.diagnostic.filter(|_| must_fix.is_none()).map(|diagnostic| diagnostic.message()));
        residual = Some(ReviewResidual { ordinal: review.ordinal, must_fix: earlier.zip(must_fix).map(|(earlier, more)| earlier + more), floor: floor.max(must_fix.unwrap_or(0)), diagnostic });
    }
    Ok(residual)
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

/// 한 세션의 마지막 리뷰가 통과면, 받아들인 지적이 모두 풀렸고 정하지 않은 필수 지적이 없는 티켓은 나머지를 보지 않고 끝난다. 종결의 입력 확인과 완료 확인이 함께 쓴다.
fn settled_by_pass(ticket_text: &str, rounds: &[Round], residual: &ReviewResidual) -> Result<bool, ReviewError> {
    if residual.must_fix != Some(0) || several_reviewers(rounds) {
        return Ok(false);
    }
    match read_review_records(ticket_text, rounds, None) {
        Ok(records) => Ok(records.open().next().is_none() && !records.undecided_must_fix()),
        Err(error) if error.json_too_deep => Err(error),
        // 까닭은 부른 쪽이 이어서 읽으며 말한다.
        Err(_) => Ok(false),
    }
}

/// 받아들였고 풀리지 않은 지적이 모두, 낸 리뷰나 마지막 확인보다 뒤에 고친 구현이 있는가. 그러면 고칠 것이 아니라 다시 볼 것이다. 지적의 번호들이다.
pub fn fixed_but_unconfirmed(ticket_text: &str, rounds: &[Round]) -> Result<Vec<String>, ReviewError> {
    let records = read_review_records(ticket_text, rounds, None)?;
    let last_fix = rounds.iter().filter(|round| round.role == REVIEW_SUBJECT_ROLE && !round.pending).map(|round| round.ordinal).max().unwrap_or(0);
    let fixed = |finding: &Finding| records.events(&finding.id).last().map_or(finding.reviewer_ordinal, |(ordinal, _, _)| (*ordinal).max(finding.reviewer_ordinal)) < last_fix;
    Ok(if records.open().all(|(finding, _)| fixed(finding)) { records.open().map(|(finding, _)| finding.id.clone()).collect() } else { Vec::new() })
}

/// `review_completion_problem` — 완료를 막는 남은 리뷰 사유(없으면 None). Err 는 깊이 초과뿐이다.
pub fn review_completion_problem(ticket_text: &str, rounds: &[Round]) -> Result<Option<String>, ReviewError> {
    let Some(residual) = review_residual(rounds)? else { return Ok(None) };
    if settled_by_pass(ticket_text, rounds, &residual)? {
        return Ok(None);
    }
    let problem = pm_verified_evidence_problem(ticket_text, rounds, INTERNAL_REVIEW_ROLE, residual.must_fix.map(|_| residual.floor))?;
    Ok(problem.map(|problem| review_residual_problem(&residual, &problem)))
}

// ── finding ID 채번 ──────────────────────────────────────────────────────

/// `[A-Za-z0-9_-]` — finding ID 둘러보기의 낱말 글자(ASCII).
fn is_finding_id_neighbor(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// `(?<![A-Za-z0-9_-]){접두}-(\d{1,6})(?![A-Za-z0-9_-])` 의 손 검사 — 일치마다 (ID 글, 숫자 값). 숫자는 ASCII 만 받는다(다른 동작
/// D2). 나눔 글자가 모두 ASCII 라 바이트로 걸어도 글자 경계를 넘지 않는다.
fn finding_id_matches<'a>(text: &'a str, prefix: &str) -> Vec<(&'a str, u32)> {
    let bytes = text.as_bytes();
    let head = format!("{prefix}-");
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let starts_here = bytes[index..].starts_with(head.as_bytes())
            && (index == 0 || !is_finding_id_neighbor(bytes[index - 1]));
        if starts_here {
            let digits_start = index + head.len();
            let mut end = digits_start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let length = end - digits_start;
            if (1..=FINDING_ID_MAX_DIGITS).contains(&length) && (end == bytes.len() || !is_finding_id_neighbor(bytes[end])) {
                // 6자리 이하 ASCII 숫자라 u32 를 넘지 않는다.
                let number = bytes[digits_start..end].iter().fold(0u32, |value, digit| value * 10 + u32::from(digit - b'0'));
                found.push((&text[index..end], number));
                index = end;
                continue;
            }
        }
        index += 1;
    }
    found
}

/// `collect_review_finding_ids(text, reviewer_role)` — 본문에 이미 나온 그 채널 finding ID 전부(산문 인용 포함 관용 스캔).
pub fn collect_review_finding_ids(text: &str, reviewer_role: &str) -> Result<BTreeSet<String>, ReviewError> {
    let prefix = finding_id_prefix(reviewer_role)?;
    Ok(finding_id_matches(text, prefix).into_iter().map(|(id, _)| id.to_string()).collect())
}

/// `next_review_finding_id(ticket_text, reviewer_role, rounds)` — 명세와 거부 표시 없는 라운드에 나온 가장 큰 번호 + 1
/// (`{접두}-{:03}`).
pub fn next_review_finding_id(ticket_text: &str, reviewer_role: &str, rounds: &[Round]) -> Result<String, ReviewError> {
    let prefix = finding_id_prefix(reviewer_role)?;
    let texts = std::iter::once(ticket_text)
        .chain(rounds.iter().filter(|item| !refused_marker_present(&item.text)).map(|item| item.text.as_str()));
    let highest = texts.flat_map(|text| finding_id_matches(text, prefix)).map(|(_, number)| u64::from(number)).max();
    let next = highest.map_or(1, |number| number + 1);
    Ok(format!("{prefix}-{next:0width$}", width = FINDING_ID_MIN_WIDTH))
}

// ── 한 리뷰 라운드의 블록 ──────────────────────────────────────────────────

/// `_pm_review_block_for_round` — 그 라운드 글의 유일한 리뷰 블록. 없거나 둘 이상이면 malformed.
pub(crate) fn block_for_round(ordinal: u64, text: &str) -> Result<Block, ReviewError> {
    let mut matches: Vec<Block> = json_blocks(text)?.into_iter().filter(|block| block.kind == PM_REVIEW_BLOCK).collect();
    match matches.pop() {
        Some(block) if matches.is_empty() => Ok(block),
        _ => Err(malformed(format!("reviewer ordinal={ordinal}에는 {PM_REVIEW_BLOCK} block이 정확히 하나여야 합니다"))),
    }
}

/// 리뷰 블록의 finding·confirmation 판독(`_pm_review_round_ids` 와 판정 빈 양식이 같은 차례로 검사한다).
pub(crate) fn parse_review_block(block: &Block, ordinal: u64, role: &str) -> Result<(Vec<Finding>, Vec<Confirmation>), ReviewError> {
    let value = &block.value;
    exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK)?;
    let block_version = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS)?;
    let (Some(JValue::Arr(raw_findings)), Some(JValue::Arr(raw_confirmations))) = (block.get("findings"), block.get("confirmations"))
    else {
        return Err(malformed("findings/confirmations는 JSON array여야 합니다"));
    };
    let findings = raw_findings.iter().map(|item| parse_finding(item, ordinal, role, block_version)).collect::<Result<Vec<_>, _>>()?;
    let confirmations = raw_confirmations.iter().map(|item| parse_confirmation(item, ordinal, role)).collect::<Result<Vec<_>, _>>()?;
    Ok((findings, confirmations))
}

/// `_pm_review_round_ids` — 그 리뷰 라운드(역할 `role`, 순번 `ordinal`, 글 `text`) 블록의 finding·confirmation ID(나온 차례).
pub fn round_ids(role: &str, ordinal: u64, text: &str) -> Result<Vec<String>, ReviewError> {
    let (findings, confirmations) = parse_review_block(&block_for_round(ordinal, text)?, ordinal, role)?;
    let ids: Vec<String> = findings.into_iter().map(|item| item.id).chain(confirmations.into_iter().map(|item| item.id)).collect();
    if has_duplicate(ids.iter().map(String::as_str)) {
        return Err(malformed(format!("reviewer ordinal={ordinal} finding/confirmation ID 중복")));
    }
    Ok(ids)
}

// ── verify 빈 양식 분류 ────────────────────────────────────────────────────

/// `_pm_review_latest_verify_rows` — ID 별 최신 verify 행과 그 행이 실린 developer 라운드 순번(누적). 자리표시자 그대로인 행은 앞
/// 선언을 지운다. `through_ordinal` 은 그 순번까지로 자른다.
pub fn latest_verify_rows(rounds: &[Round], through_ordinal: Option<u64>) -> Result<BTreeMap<String, (u64, VerifyRow)>, ReviewError> {
    let mut latest: BTreeMap<String, (u64, VerifyRow)> = BTreeMap::new();
    for item in sorted_by_ordinal(rounds) {
        if item.role != "developer" || item.pending || through_ordinal.is_some_and(|through| item.ordinal > through) {
            continue;
        }
        let (rows, unfilled) = verify_round_declarations(item.ordinal, &item.text)?;
        for finding_id in unfilled {
            latest.remove(&finding_id);
        }
        for (finding_id, row) in rows {
            latest.insert(finding_id, (item.ordinal, row));
        }
    }
    Ok(latest)
}

/// `PMReviewVerifyTemplate` — accepted finding 을 다섯 갈래로 나눈 결과와 다음 빈 양식의 verify 행.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifyTemplate {
    /// (source round, 확인 가능 행) — source round 오름차순, 같은 라운드는 나온 차례.
    pub machine_rows: Vec<(u64, VerifyRow)>,
    /// (id, source round, 사유).
    pub reviewer_required: Vec<(String, u64, String)>,
    /// (id, source round, 빈틈 요지).
    pub gap: Vec<(String, u64, String)>,
    /// (id, source round, 확인 커서).
    pub stale: Vec<(String, u64, u64)>,
    pub missing: Vec<String>,
    /// 열린 accepted 전건 × (그 ID 의 최신 선언 값 또는 None).
    pub prefill_rows: Vec<(String, Option<Vec<(String, String)>>)>,
    pub pm_owned_rows: Vec<(u64, VerifyRow)>,
}

impl VerifyTemplate {
    /// 다음 developer 빈 양식이 실을 verify 행. 값이 없는 행(None)은 빈 목록이고 빈 양식이 안내 글을 낸다.
    pub fn form_prefill_rows(&self) -> Vec<(String, Vec<(String, String)>)> {
        self.prefill_rows.iter().map(|(id, values)| (id.clone(), values.clone().unwrap_or_default())).collect()
    }
}

/// `pm_review_verify_template(ticket_text, rounds, round_ordinal)` — accepted finding 의 확인 대상 분류. `round_ordinal` 을 주면
/// 그 developer 라운드까지의 누적으로 판정한다.
pub fn pm_review_verify_template(ticket_text: &str, rounds: &[Round], round_ordinal: Option<u64>) -> Result<VerifyTemplate, ReviewError> {
    let review_accepted = parse_pm_review_accepted(ticket_text, rounds)?;
    if let Some(ordinal) = round_ordinal {
        if !rounds.iter().any(|item| item.role == "developer" && item.ordinal == ordinal) {
            return Err(malformed(format!("developer ordinal={ordinal} 라운드가 없습니다")));
        }
    }
    let latest_rows = latest_verify_rows(rounds, round_ordinal)?;
    let accepted_ids: BTreeSet<&str> = review_accepted.accepted.iter().map(|(finding, _)| finding.id.as_str()).collect();
    let accepted_rows: BTreeMap<String, VerifyRow> = latest_rows
        .iter()
        .filter(|(finding_id, _)| accepted_ids.contains(finding_id.as_str()))
        .map(|(finding_id, (_, row))| (finding_id.clone(), row.clone()))
        .collect();
    let pm_owned_ids = pm_owned_contract_ids(&review_accepted, &accepted_rows, false)?;
    let cursor_of = |finding_id: &str| {
        review_accepted.confirmation_cursor.iter().find(|(id, _)| id == finding_id).map_or(0, |(_, cursor)| *cursor)
    };
    let mut template = VerifyTemplate {
        machine_rows: Vec::new(),
        reviewer_required: Vec::new(),
        gap: Vec::new(),
        stale: Vec::new(),
        missing: Vec::new(),
        prefill_rows: Vec::new(),
        pm_owned_rows: Vec::new(),
    };
    for (finding, _) in &review_accepted.accepted {
        let entry = latest_rows.get(&finding.id);
        let contract_prefill = finding.fix_contract.as_ref().map(|contract| {
            let field = |key: &str| contract.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone()).unwrap_or_default();
            vec![
                ("command".to_string(), field("command")),
                ("expected".to_string(), field("expected")),
                ("before".to_string(), field("failure")),
                ("reason".to_string(), String::new()),
            ]
        });
        let prefill = match entry {
            None => contract_prefill,
            Some((_, row)) => Some(verify_form_values(row)),
        };
        template.prefill_rows.push((finding.id.clone(), prefill));
        let Some((source_round, row)) = entry else {
            template.missing.push(finding.id.clone());
            continue;
        };
        let source_round = *source_round;
        if row.reason == PM_REVIEW_VERIFY_GAP_REASON {
            template.gap.push((finding.id.clone(), source_round, row.expected.clone()));
        } else if pm_owned_ids.contains(&finding.id) {
            template.pm_owned_rows.push((source_round, row.clone()));
        } else if !row.machine_verifiable {
            template.reviewer_required.push((
                finding.id.clone(),
                source_round,
                format!("dev 선언 기계 판정 불가({}) — reviewer 확인 전용", row.reason),
            ));
        } else if source_round <= cursor_of(&finding.id) {
            template.stale.push((finding.id.clone(), source_round, cursor_of(&finding.id)));
        } else {
            template.machine_rows.push((source_round, row.clone()));
        }
    }
    template.machine_rows.sort_by_key(|(source_round, _)| *source_round);
    Ok(template)
}

/// `_pm_review_pm_owned_contract_ids(review_accepted, verify_rows, require_marked)` — PM 몫 이중 연결(판정 scope 의 `pm-owned:` 와
/// verify 행의 `pm-owned` 선언)이 같은 ID 에 함께 있는 것. 한쪽만 있으면 malformed(`require_marked` 가 거짓이면 표시만 있는
/// 쪽은 본다).
pub fn pm_owned_contract_ids(
    accepted: &ReviewAccepted,
    verify_rows: &BTreeMap<String, VerifyRow>,
    require_marked: bool,
) -> Result<BTreeSet<String>, ReviewError> {
    let marked: BTreeSet<&str> = accepted
        .accepted
        .iter()
        .filter(|(_, disposition)| disposition.scope.starts_with(PM_REVIEW_PM_OWNED_SCOPE_PREFIX))
        .map(|(finding, _)| finding.id.as_str())
        .collect();
    let declared: BTreeSet<&str> = verify_rows
        .iter()
        .filter(|(_, row)| !row.machine_verifiable && row.reason == PM_REVIEW_VERIFY_PM_OWNED_REASON && !row.expected.is_empty())
        .map(|(finding_id, _)| finding_id.as_str())
        .collect();
    if require_marked {
        let undeclared: Vec<&str> = marked.difference(&declared).copied().collect();
        if !undeclared.is_empty() {
            return Err(malformed(format!(
                "PM-owned accepted scope와 developer verify 선언이 일치하지 않습니다: {} — machine_verifiable=false · reason={PM_REVIEW_VERIFY_PM_OWNED_REASON} · expected 실값이 필요합니다",
                undeclared.join(", ")
            )));
        }
    }
    let impostors: Vec<&str> = declared.difference(&marked).copied().collect();
    if !impostors.is_empty() {
        return Err(malformed(format!(
            "developer verify가 PM-owned를 선언했지만 accepted scope 표시가 없습니다: {} — scope는 {} prefix로 시작해야 합니다",
            impostors.join(", "),
            py_repr_str(PM_REVIEW_PM_OWNED_SCOPE_PREFIX)
        )));
    }
    Ok(marked.intersection(&declared).map(|finding_id| finding_id.to_string()).collect())
}

// ── 종결 입력 판정 ───────────────────────────────────────────────────────

/// `pm_verified_resolution_input_problem` — resolve 전 확인 입력 판정. 준비가 끝났으면 None, 아니면 사유 글. Err 는 리뷰 역할이
/// 아닌 `reviewer_role` 과 깊이 초과뿐이다(그 밖의 판독 실패는 사유 글로 접는다 · 함수 계약).
pub fn pm_verified_resolution_input_problem(
    ticket_text: &str,
    rounds: &[Round],
    reviewer_role: &str,
    surface_floor: Option<usize>,
) -> Result<Option<String>, ReviewError> {
    if !is_review_role(reviewer_role) {
        return Err(malformed(format!("pm-verified preflight 채널이 review 채널이 아닙니다: {}", py_repr_str(reviewer_role))));
    }
    let parsed = parse_pm_review_accepted(ticket_text, rounds)
        .and_then(|accepted| pm_review_verify_template(ticket_text, rounds, None).map(|template| (accepted, template)));
    let (review_accepted, template) = match parsed {
        Ok(parsed) => parsed,
        Err(error) if error.json_too_deep => return Err(error),
        Err(error) => return Ok(Some(format!("수락한 지적/verify 입력 파싱 실패[{}]: {}", error.code.as_str(), error.message))),
    };
    let accepted_ids: BTreeSet<&str> = review_accepted
        .accepted
        .iter()
        .filter(|(finding, _)| finding.reviewer_role == reviewer_role)
        .map(|(finding, _)| finding.id.as_str())
        .collect();
    let Some(surface_floor) = surface_floor else {
        return Ok(Some(format!("{reviewer_role} 채널 판정 범위의 남은 지적 하한을 확인할 수 없어 차단합니다(미상)")));
    };
    let declared = collect_review_finding_declarations(reviewer_role, rounds, None)?;
    if declared.len() < surface_floor {
        return Ok(Some(format!(
            "{reviewer_role} 채널 판정 범위 finding {}건이 남은 지적 {surface_floor}건에 못 미칩니다 — 전건 처분 후 다시 preflight 하세요",
            declared.len()
        )));
    }
    if accepted_ids.is_empty() {
        return Ok(None);
    }
    let in_channel = |ids: &mut dyn Iterator<Item = &str>| -> Vec<String> {
        let mut found: Vec<String> = ids.filter(|id| accepted_ids.contains(id)).map(str::to_string).collect();
        found.sort();
        found.dedup();
        found
    };
    let missing = in_channel(&mut template.missing.iter().map(String::as_str));
    if !missing.is_empty() {
        return Ok(Some(format!("final-fix verify 선언이 없습니다: {}", missing.join(", "))));
    }
    let gaps = in_channel(&mut template.gap.iter().map(|(id, _, _)| id.as_str()));
    if !gaps.is_empty() {
        return Ok(Some(format!("수정 방법에 빈틈이 있는 finding은 terminal 확인할 수 없습니다: {}", gaps.join(", "))));
    }
    let reviewer_only = in_channel(&mut template.reviewer_required.iter().map(|(id, _, _)| id.as_str()));
    if !reviewer_only.is_empty() {
        return Ok(Some(format!("임의 machine_verifiable=false finding은 terminal 확인할 수 없습니다: {}", reviewer_only.join(", "))));
    }
    let stale = in_channel(&mut template.stale.iter().map(|(id, _, _)| id.as_str()));
    if !stale.is_empty() {
        return Ok(Some(format!("final-fix verify 선언이 stale입니다: {}", stale.join(", "))));
    }
    let ready: BTreeSet<&str> =
        template.machine_rows.iter().chain(&template.pm_owned_rows).map(|(_, row)| row.id.as_str()).collect();
    // 앞 네 갈래가 수락 ID 를 모두 나눈 뒤라 입력이 닿지 않지만 종결 판정의 안전 확인이라 둔다(설계 7장).
    let uncovered: Vec<&str> = accepted_ids.difference(&ready).copied().collect();
    if !uncovered.is_empty() {
        return Ok(Some(format!("terminal 확인 입력으로 분류되지 않은 finding: {}", uncovered.join(", "))));
    }
    Ok(None)
}

/// 구현을 본 마지막 리뷰들. 같은 변경을 함께 본 것 모두이고 순번 차례다. 마지막 설계 라운드보다 뒤에 제출했고, 바로 앞의 설계나 구현 라운드가 구현인
/// 것. 그 뒤의 수정 라운드는 상관없다. 제출 기록이 없는 라운드는 내지 않은 것이다.
pub fn implementation_reviews(rounds: &[Round]) -> Vec<Round> {
    let submitted: Vec<Round> = rounds.iter().filter(|round| !submit_records(&round.text).is_empty()).cloned().collect();
    let design = submitted.iter().filter(|round| round.role == ARCHITECT_ROLE).map(|round| round.ordinal).max().unwrap_or(0);
    last_reviews(&submitted).into_iter().filter(|review| review.ordinal > design && !is_design_review(&submitted, review.ordinal)).cloned().collect()
}

/// `review_resolution_input_problem` — 종결의 확인·처분 입력 선검사(남은 것이 없으면 None, 아니면 사유와 해결 방법). 명세 머리말
/// 판독 실패와 깊이 초과는 엔진 오류다.
pub fn review_resolution_input_problem(ticket_text: &str, rounds: &[Round]) -> Result<Option<String>, EngineError> {
    let unsent = unsent_beside(rounds, None);
    let Some(last) = sorted_by_ordinal(rounds).into_iter().rev().find(|item| item.role == INTERNAL_REVIEW_ROLE && !unsent.contains(&item.ordinal)) else {
        return review_absence_problem(ticket_text);
    };
    if last.pending {
        return Ok(Some(format!(
            "code-reviewer 리뷰 라운드 {:02} 가 끝나지 않았습니다(빈 양식 그대로). 리뷰한 세션의 제출을 기다리거나 다시 맡깁니다: `pm session assign code-reviewer <묶음> '<글>'`",
            last.ordinal
        )));
    }
    let Some(residual) = review_residual(rounds).map_err(review_engine_error)? else {
        return Ok(Some(format!(
            "판정 범위에 오른 code-reviewer 리뷰 라운드가 없습니다(전부 폐기). 다시 맡깁니다: `pm session assign code-reviewer <묶음> '<글>'`"
        )));
    };
    if settled_by_pass(ticket_text, rounds, &residual).map_err(review_engine_error)? {
        return Ok(None);
    }
    let problem = pm_verified_resolution_input_problem(ticket_text, rounds, INTERNAL_REVIEW_ROLE, residual.must_fix.map(|_| residual.floor))
        .map_err(review_engine_error)?;
    Ok(problem.map(|problem| review_residual_problem(&residual, &problem)))
}

/// code-reviewer 라운드가 없을 때 — 명세 머리말 `tier` 가 pm-direct 면 None, 아니면 리뷰 없음 사유.
fn review_absence_problem(ticket_text: &str) -> Result<Option<String>, EngineError> {
    let (frontmatter, _) =
        parse_ticket_text(ticket_text, TICKET_TEXT_SOURCE).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
    let Value::Map(_) = &frontmatter else {
        return Err(EngineError::new("형식 오류", format!("머리말이 매핑이 아니다 ({})", frontmatter.type_name())));
    };
    if frontmatter.get(TIER_KEY) == Some(&Value::Str(PM_DIRECT_TIER.to_string())) {
        return Ok(None);
    }
    Ok(Some("code-reviewer 리뷰 라운드가 없습니다 — 묶음 종결은 제출한 리뷰가 있어야 합니다: `pm session assign code-reviewer <묶음> '<글>'`".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::ADDITIONAL_REVIEWER_ROLE;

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

    /// 구현을 본 리뷰는 마지막 설계보다 뒤이고 바로 앞이 구현인 제출된 리뷰다. 그 뒤의 수정은 상관없다.
    #[test]
    fn implementation_review_follows_the_last_design() {
        let record = |by: &str| crate::session_rules::SubmitRecord { submitted: "2026-12-25T00:00:00+09:00".into(), by: by.into(), harness: "claude".into(), model: None, commits: Vec::new(), tests: Vec::new(), pm: "x".into(), extra: Vec::new() };
        let seen = |roles: &[(&str, bool)]| {
            let rounds: Vec<Round> = roles.iter().zip(1..).map(|((role, submitted), ordinal)| round(role, ordinal, &if *submitted { crate::session_rules::with_submit_record("글\n", &record(role)) } else { "글\n".into() })).collect();
            implementation_reviews(&rounds).iter().map(|round| round.ordinal).collect::<Vec<_>>()
        };
        const NONE: [u64; 0] = [];
        const DESIGN: (&str, bool) = ("architect", true);
        const BUILD: (&str, bool) = ("developer", true);
        const REVIEW: (&str, bool) = ("code-reviewer", true);
        assert_eq!(seen(&[BUILD, REVIEW]), [2]);
        assert_eq!(seen(&[BUILD, REVIEW, BUILD]), [2], "수정 라운드는 막지 않는다");
        assert_eq!(seen(&[DESIGN, REVIEW, BUILD, REVIEW]), [4]);
        assert_eq!(seen(&[DESIGN, REVIEW]), NONE, "설계 리뷰");
        assert_eq!(seen(&[DESIGN, REVIEW, BUILD]), NONE);
        assert_eq!(seen(&[BUILD, REVIEW, DESIGN]), NONE, "다시 설계했다");
        assert_eq!(seen(&[BUILD, REVIEW, DESIGN, REVIEW]), NONE, "두 번째 설계 리뷰");
        assert_eq!(seen(&[BUILD, ("code-reviewer", false)]), NONE, "내지 않은 리뷰");
        assert_eq!(seen(&[]), NONE);
    }

    /// 지적과 확인을 담은 리뷰 라운드. 번호는 순번과 같다.
    fn review(ordinal: u64, findings: &[&str], confirmed: &[(&str, &str)]) -> Round {
        let findings: Vec<String> = findings.iter().map(|id| format!(r#"{{"id":"{id}","class":"implementation-defect","severity":"must-fix","authority":"a","evidence":"e","recommendation":"r","design_change":false}}"#)).collect();
        let confirmations: Vec<String> = confirmed.iter().map(|(id, status)| format!(r#"{{"id":"{id}","status":"{status}","evidence":"e"}}"#)).collect();
        let verdict = if findings.is_empty() && confirmed.iter().all(|(_, status)| *status == "resolved") { "## must-fix\n- 없음\n\n판정: 통과\n" } else { "## must-fix\n- 고친다\n\n판정: 반려\n" };
        round(INTERNAL_REVIEW_ROLE, ordinal, &format!("{verdict}\n```pm-review-v1\n{{\"version\":2,\"findings\":[{}],\"confirmations\":[{}]}}\n```\n", findings.join(","), confirmations.join(",")))
    }

    fn decided(rows: &[(u64, &str, &str)]) -> String {
        let block = |(ordinal, id, decision): &(u64, &str, &str)| {
            let scope = if *decision == "accepted" { "s" } else { "" };
            format!("```pm-review-disposition-v1\n{{\"version\":1,\"reviewer_ordinal\":{ordinal},\"dispositions\":[{{\"id\":\"{id}\",\"decision\":\"{decision}\",\"reason\":\"x\",\"scope\":\"{scope}\",\"prerequisite\":\"\"}}]}}\n```\n")
        };
        format!("---\nid: T-1\n---\n{}", rows.iter().map(block).collect::<String>())
    }

    /// 받아들인 지적이 구현의 리뷰에서 두 번 이어 풀리지 않으면 둘째 순번과 함께 나온다. 글자는 역할이고, `u` 와 `r` 은 앞 지적을 풀리지 않음과
    /// 풀림으로 적은 리뷰, `p` 는 확인 없이 통과한 리뷰다. 둘째 라운드가 지적을 낸다.
    #[test]
    fn a_finding_repeats_when_two_fixes_in_a_row_leave_it() {
        for (roles, repeated, open) in [
            ("d!", None, true),
            ("d!du", None, true),
            ("d!dudu", Some(6), true),
            ("d!dududu", Some(6), true),
            ("d!dudr", None, false),
            ("d!drdu", None, true),
            ("d!dudrdu", None, true),
            ("d!dudrdudu", Some(10), true),
            ("d!dpdu", None, true),
            // 한 번 고친 것의 확인은 몇 번이든 한 번이다. 고치지 않고 다시 본 것도 세지 않는다.
            ("d!duu", None, true),
            ("d!duuu", None, true),
            ("d!uu", None, true),
            ("d!duudu", Some(7), true),
            // 설계를 내면 처음부터 센다. 그 설계의 리뷰는 고친 코드를 보지 않는다.
            ("d!dudua", Some(6), true),
            ("d!duduau", None, true),
            ("d!duduaudu", None, true),
            ("d!duduaududu", Some(12), true),
            ("d!duadu", None, true),
            // 설계의 지적은 고칠 때마다 새 설계가 있다.
            ("a!auau", None, true),
        ] {
            let rounds: Vec<Round> = roles
                .chars()
                .zip(1..)
                .map(|(letter, ordinal)| match letter {
                    'd' => round("developer", ordinal, "d"),
                    'a' => round(ARCHITECT_ROLE, ordinal, "a"),
                    '!' => review(ordinal, &["F-001"], &[]),
                    'u' => review(ordinal, &[], &[("F-001", "unresolved")]),
                    'r' => review(ordinal, &[], &[("F-001", "resolved")]),
                    _ => review(ordinal, &[], &[]),
                })
                .collect();
            let accepted = decided(&[(2, "F-001", "accepted")]);
            let expected: Vec<(String, u64)> = repeated.map(|ordinal| ("F-001".to_string(), ordinal)).into_iter().collect();
            assert_eq!(repeated_findings(&accepted, &rounds, None).unwrap(), expected, "{roles}");
            assert_eq!(!parse_pm_review_accepted(&accepted, &rounds).unwrap().accepted.is_empty(), open, "{roles}");
        }
    }

    /// 두 이름의 리뷰. `D` 는 낸 구현, `1` 과 `2` 는 그 이름의 낸 통과, `x` 와 `y` 는 같은 이름들의 쓰는 중인 리뷰다. 같은 변경을 본 것은 이름마다 마지막
    /// 하나이고, 다른 쪽을 냈으면 쓰는 중인 것은 세지 않는다. 확인할 것은 새 구현 뒤면 앞의 모두, 아니면 자기 것이나 그 구현 앞의 것이다.
    #[test]
    fn reviews_of_one_change_are_read_together() {
        for (roles, last, first_confirms, second_confirms) in [
            ("D1", &[2][..], &[2][..], &[][..]),
            ("D12", &[2, 3], &[2], &[3]),
            ("D21", &[2, 3], &[3], &[2]),
            ("D12D", &[2, 3], &[2, 3], &[2, 3]),
            ("D12D1", &[5], &[5], &[2, 3]),
            ("D121", &[3, 4], &[4], &[3]),
            ("D1y", &[2], &[2], &[]),
            ("Dx2", &[3], &[], &[3]),
            ("D1Dx", &[4], &[4], &[4]),
            ("", &[], &[], &[]),
        ] {
            let rounds: Vec<Round> = roles
                .chars()
                .zip(1..)
                .map(|(letter, ordinal)| match letter {
                    'D' => sent(round("developer", ordinal, "d"), "developer"),
                    '1' => sent(review(ordinal, &[], &[]), "code-reviewer"),
                    '2' => sent(review(ordinal, &[], &[]), "code-reviewer#2"),
                    _ => review(ordinal, &[], &[]),
                })
                .collect();
            let confirms = |name| reviews_to_confirm(&rounds, name).iter().map(|(ordinal, _)| *ordinal).collect::<Vec<_>>();
            assert_eq!(last_reviews(&rounds).iter().map(|round| round.ordinal).collect::<Vec<_>>(), last, "{roles}");
            assert_eq!((confirms("code-reviewer"), confirms("code-reviewer#2")), (first_confirms.to_vec(), second_confirms.to_vec()), "{roles}");
        }
    }

    fn sent(round: Round, by: &str) -> Round {
        let record = crate::session_rules::SubmitRecord { submitted: "2026-12-27T00:00:00+09:00".into(), by: by.into(), harness: "claude".into(), model: None, commits: Vec::new(), tests: Vec::new(), pm: "x".into(), extra: Vec::new() };
        Round { text: crate::session_rules::with_submit_record(&round.text, &record), ..round }
    }

    /// 두 리뷰의 확인이 다르면 낸 차례와 상관없이 풀리지 않은 것이고, 둘 다 풀리지 않았다고 해도 한 번 고친 것이다. 같은 세션이 다시 보고 풀렸다고 하면 풀린
    /// 것이다. 뒤의 통과는 앞의 남은 지적을 덮지 않는다.
    #[test]
    fn two_reviews_that_differ_leave_the_finding_open() {
        let (one, two) = ("code-reviewer", "code-reviewer#2");
        let (yes, no) = ("resolved", "unresolved");
        for (reviews, open) in [
            (&[(one, no), (two, yes)][..], true),
            (&[(one, yes), (two, no)], true),
            (&[(one, no), (two, no)], true),
            (&[(one, yes), (two, yes)], false),
            (&[(one, no), (two, yes), (one, yes)], false),
            (&[(one, no), (one, yes)], false),
        ] {
            let mut rounds = vec![sent(round("developer", 1, "d"), "developer"), sent(review(2, &["F-001"], &[]), one), sent(round("developer", 3, "d"), "developer")];
            rounds.extend((4..).zip(reviews).map(|(ordinal, (name, status))| sent(review(ordinal, &[], &[("F-001", status)]), name)));
            let ticket = decided(&[(2, "F-001", "accepted")]);
            assert_eq!(!parse_pm_review_accepted(&ticket, &rounds).unwrap().accepted.is_empty(), open, "{reviews:?}");
            assert!(repeated_findings(&ticket, &rounds, None).unwrap().is_empty(), "{reviews:?}");
            let input = review_resolution_input_problem(&ticket, &rounds).unwrap();
            assert_eq!(input.is_some(), open, "{reviews:?} {input:?}");
            assert_eq!(review_completion_problem(&ticket, &rounds).unwrap().is_some(), open, "{reviews:?}");
        }
    }

    /// 뒤의 통과 하나로 끝나지 않는다. 그 리뷰가 적지 않은 지적은 한 세션이 보았든 두 세션이 보았든 남는다.
    #[test]
    fn a_later_pass_does_not_settle_the_other_reviewer() {
        for other in ["code-reviewer#2", "code-reviewer"] {
            let dev = |ordinal| sent(round("developer", ordinal, "d"), "developer");
            let rounds = [dev(1), sent(review(2, &["F-001"], &[]), "code-reviewer"), sent(review(3, &["F-002"], &[]), other), dev(4), sent(review(5, &[], &[("F-001", "resolved")]), "code-reviewer")];
            let ticket = decided(&[(2, "F-001", "accepted"), (3, "F-002", "accepted")]);
            let left = review_completion_problem(&ticket, &rounds).unwrap();
            assert_eq!(left.as_ref().map(|text| text.contains("F-002") && !text.contains("F-001")), Some(true), "{other} {left:?}");
        }
    }

    /// 받아들인 지적은 뒤에 낸 리뷰가 풀렸다고 적어야 확인된 것이고, 그러면 기계 확인을 더 바라지 않는다. 마지막 리뷰의 새 지적은 PM 이 물리치면 끝난다. 종결의
    /// 입력 확인과 완료 확인은 같은 답을 낸다. 제출 기록이 없는 1.x 의 라운드도 같다.
    #[test]
    fn accepted_findings_close_only_when_a_later_review_confirms_them() {
        let (one, two) = ("code-reviewer", "code-reviewer#2");
        type Later<'a> = &'a [(&'a str, &'a [&'a str], &'a [(&'a str, &'a str)])];
        let cases: [(&str, Later, Option<&str>); 11] = [
            ("풀렸고 새 지적을 물리침", &[(one, &["F-002"], &[("F-001", "resolved")])], None),
            ("풀렸고 통과", &[(one, &[], &[("F-001", "resolved")])], None),
            ("같은 세션이 새 지적을 다시 본 뒤 물리침", &[(one, &["F-002"], &[("F-001", "resolved")]), (one, &[], &[("F-002", "unresolved")])], None),
            ("고쳤다고만 함", &[], Some("F-001")),
            ("적지 않은 통과", &[(one, &[], &[])], Some("F-001")),
            ("적지 않고 새 지적을 물리침", &[(one, &["F-002"], &[])], Some("F-001")),
            ("풀리지 않음", &[(one, &[], &[("F-001", "unresolved")])], Some("F-001")),
            ("풀리지 않았고 새 지적을 물리침", &[(one, &["F-002"], &[("F-001", "regressed")])], Some("F-001")),
            ("풀리지 않은 뒤 적지 않은 통과", &[(one, &[], &[("F-001", "unresolved")]), (one, &[], &[])], Some("F-001")),
            ("둘째만 풀렸다고 함", &[(one, &[], &[("F-001", "unresolved")]), (two, &["F-002"], &[("F-001", "resolved")])], Some("F-001")),
            ("둘째의 적지 않은 통과", &[(two, &[], &[])], Some("F-001")),
        ];
        for (name, later, open) in cases {
            for recorded in [true, false] {
                // 두 Reviewer 는 제출 기록으로만 가른다.
                if !recorded && later.iter().any(|(by, _, _)| *by == two) {
                    continue;
                }
                let sent = |round, by| if recorded { sent(round, by) } else { round };
                let mut rounds = vec![sent(round("developer", 1, "d"), "developer"), sent(review(2, &["F-001"], &[]), one), sent(round("developer", 3, "d"), "developer")];
                rounds.extend((4..).zip(later).map(|(ordinal, (by, findings, confirmed))| sent(review(ordinal, findings, confirmed), by)));
                let mut rows = vec![(2, "F-001", "accepted")];
                rows.extend((4..).zip(later).filter(|(_, (_, findings, _))| !findings.is_empty()).map(|(ordinal, _)| (ordinal, "F-002", "rejected")));
                let ticket = decided(&rows);
                for problem in [review_resolution_input_problem(&ticket, &rounds).unwrap(), review_completion_problem(&ticket, &rounds).unwrap()] {
                    assert_eq!(problem.is_some(), open.is_some(), "{name} {recorded}: {problem:?}");
                    assert!(open.is_none_or(|id| problem.as_ref().unwrap().contains(id)), "{name} {recorded}: {problem:?}");
                }
            }
        }
    }

    /// 거절하거나 정하지 않은 지적은 되풀이로 세지 않는다. 다른 지적을 아직 정하지 않았어도 받아들인 지적은 센다.
    #[test]
    fn only_accepted_findings_repeat() {
        let dev = |ordinal| round("developer", ordinal, "d");
        let again = |id| [(id, "unresolved")];
        let rounds = [dev(1), review(2, &["F-001"], &[]), dev(3), review(4, &[], &again("F-001")), dev(5), review(6, &["F-002"], &again("F-001"))];
        assert_eq!(repeated_findings(&decided(&[(2, "F-001", "accepted")]), &rounds, None).unwrap(), [("F-001".to_string(), 6)]);
        assert_eq!(parse_pm_review_accepted(&decided(&[(2, "F-001", "accepted")]), &rounds).unwrap_err().code, ReviewErrorCode::Pending);
        for ticket in [decided(&[]), decided(&[(2, "F-001", "rejected")])] {
            assert!(repeated_findings(&ticket, &rounds, None).unwrap().is_empty());
        }
        assert!(repeated_findings("```pm-review-disposition-v1\n{\n```\n", &rounds, None).is_err());
    }

    /// 지적이 없는 리뷰는 판정을 기다리지 않는다. 1.x 가 적은 판정 블록은 읽고 지나간다.
    #[test]
    fn a_review_without_findings_waits_for_no_decision() {
        let rounds = [round(ARCHITECT_ROLE, 1, "a"), review(2, &[], &[])];
        let old = "---\nid: T-1\n---\n```pm-review-disposition-v1\n{\"version\":1,\"reviewer_ordinal\":2,\"finding_zero\":\"accepted\"}\n```\n";
        for ticket in [decided(&[]).as_str(), old] {
            assert!(parse_pm_review_accepted(ticket, &rounds).unwrap().accepted.is_empty());
        }
        let found = [round("developer", 1, "d"), review(2, &["F-001"], &[])];
        assert!(parse_pm_review_accepted(old, &found).unwrap_err().message.contains("finding_zero"));
    }

    /// 고친 설계의 리뷰가 풀리지 않았다고 한 설계 지적은 그 리뷰의 것이 된다. 구현의 지적은 낸 리뷰의 것 그대로다.
    #[test]
    fn a_design_finding_belongs_to_the_last_review_that_saw_it() {
        for (first, second, seen) in [(ARCHITECT_ROLE, ARCHITECT_ROLE, 4), ("developer", ARCHITECT_ROLE, 2), (ARCHITECT_ROLE, "developer", 2)] {
            let rounds = [round(first, 1, "x"), review(2, &["F-001"], &[]), round(second, 3, "x"), review(4, &[], &[("F-001", "unresolved")])];
            assert_eq!(parse_pm_review_accepted(&decided(&[(2, "F-001", "accepted")]), &rounds).unwrap().seen, [seen], "{first} {second}");
        }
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
            collect_review_finding_declarations(INTERNAL_REVIEW_ROLE, &[round("code-reviewer", 1, broken), round("code-reviewer", 2, MUST_FIX_REVIEW)], None);
        assert_eq!(declared.unwrap().into_iter().collect::<Vec<_>>(), ["F-001"]);
        let deep = nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS);
        let error = collect_review_finding_declarations(INTERNAL_REVIEW_ROLE, &[round("code-reviewer", 1, &deep)], None)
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

    /// 추가 리뷰어 라운드 글 — 판 3 블록에 finding ID 들(`head` 는 블록 앞 글).
    fn external_round_text(head: &str, ids: &[&str]) -> String {
        let findings: Vec<String> = ids
            .iter()
            .map(|id| {
                format!(
                    "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"설계\",\"evidence\":\"e\",\"recommendation\":\"r\",\"fix_contract\":{{\"location\":\"src/a.py:1\",\"failure\":\"f\",\"design\":\"d\",\"test\":\"tests/test_a.py\",\"command\":\"make check\",\"expected\":\"ok\"}},\"design_change\":false}}"
                )
            })
            .collect();
        format!(
            "## 추가 리뷰 (additional-reviewer · 2026-01-02)\n\n{head}판정: 반려\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[{}],\"confirmations\":[]}}\n```\n",
            findings.join(",")
        )
    }

    /// `test_next_finding_id_sees_the_round_files_not_only_the_spec` — 다음 ID 는 명세와 모든 라운드를 본다.
    #[test]
    fn rvrules_next_finding_id_sees_the_round_files_not_only_the_spec() {
        let rounds = [
            round(ADDITIONAL_REVIEWER_ROLE, 1, &external_round_text("", &["X-001"])),
            round(ADDITIONAL_REVIEWER_ROLE, 2, &external_round_text("", &["X-004"])),
        ];
        assert_eq!(next_review_finding_id("명세에는 ID 가 없다", ADDITIONAL_REVIEWER_ROLE, &rounds).unwrap(), "X-005");
        // 999 다음은 자릿수가 늘고, 리뷰 역할이 아니면 malformed 다.
        assert_eq!(next_review_finding_id("X-999", ADDITIONAL_REVIEWER_ROLE, &[]).unwrap(), "X-1000");
        assert_eq!(next_review_finding_id("", "developer", &[]).unwrap_err().message, "review 채널이 아닌 역할: developer");
    }

    /// `test_declarations_count_only_the_surface_rounds`(표 9-4) — 선언 집합은 거부 표시
    /// 라운드·산문 인용을 세지 않고, 다음 ID 는 산문 인용까지 넓게 본다.
    #[test]
    fn rvrules_declarations_count_only_the_surface_rounds() {
        let refused_line = "<!-- pm-review-refused role=additional-reviewer -->";
        let rounds = [
            round(ADDITIONAL_REVIEWER_ROLE, 1, &external_round_text("", &["X-001"])),
            round(ADDITIONAL_REVIEWER_ROLE, 2, &external_round_text(&format!("{refused_line}\n\n"), &["X-002"])),
        ];
        let spec = "\n산문에서 X-050 을 인용한다.\n";
        let declared = collect_review_finding_declarations(ADDITIONAL_REVIEWER_ROLE, &rounds, None).unwrap();
        assert_eq!(declared.into_iter().collect::<Vec<_>>(), ["X-001"]);
        assert_eq!(next_review_finding_id(spec, ADDITIONAL_REVIEWER_ROLE, &rounds).unwrap(), "X-051");
        // 앞 순번만 세는 자리(판정 빈 양식의 재선언 판정).
        assert!(collect_review_finding_declarations(ADDITIONAL_REVIEWER_ROLE, &rounds, Some(1)).unwrap().is_empty());
    }

    /// D2: finding ID 숫자는 ASCII 만 받는다(Python `\d`·`int()` 는 ASCII 밖 숫자도 받는다). 둘러보기 고정 사례도 본다.
    #[test]
    fn rvrules_finding_ids_take_ascii_digits_only() {
        let ids = |text: &str| collect_review_finding_ids(text, INTERNAL_REVIEW_ROLE).unwrap().into_iter().collect::<Vec<_>>();
        assert_eq!(ids("F-12\u{663}"), ["F-12"]);
        assert_eq!(next_review_finding_id("F-\u{661}\u{662}\u{663}", INTERNAL_REVIEW_ROLE, &[]).unwrap(), "F-001");
        assert_eq!(ids("F-001에서 (F-007) F-001"), ["F-001", "F-007"]);
        for none in ["AF-001", "F-001_x", "F-1234567", "F-F-002", "X-000", "F-", "F-a"] {
            assert!(ids(none).is_empty(), "{none:?}");
        }
        assert_eq!(ids("F-123456"), ["F-123456"]);
    }

    #[test]
    fn engine_error_names() {
        let deep = render_pm_review_summary("", &[round("code-reviewer", 1, &nested_block(PM_REVIEW_BLOCK, REVIEW_FIELDS, TOO_DEEP_ARRAYS))])
            .expect_err("깊이 초과");
        let message = deep.message.clone();
        let engine = review_engine_error(deep);
        assert_eq!((engine.kind.as_str(), engine.detail), ("깊이 초과", message));
        let other = review_engine_error(malformed("글"));
        assert_eq!((other.kind.as_str(), other.detail.as_str()), ("PMReviewError", "글"));
    }
}

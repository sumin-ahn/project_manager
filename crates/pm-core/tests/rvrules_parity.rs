//! 파이썬 대조: `tools/twoway/gen_rvrules_cases.py` 가 Python 판 리뷰 계약·추가 리뷰어 규칙(R4-02)을 입력마다 돌린 결과와 Rust 판
//! 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이고 결과는 `{"value": 값}`,
//! `{"raise": 이름, "text": 글}`(리뷰 오류는 `code`·`channels` 도, YAML 오류는 `{"raise": 이름, "yaml": true}`), 표준 오류로 낸 경고는
//! `"stderr"` 칸이다. state 묶음 결과의 `{"text": 번호}` 는 text 묶음 글 표의 글이다. 묶음마다 시험 하나가 그 묶음 줄을 모두
//! 대조하고, `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::exit::EngineError;
use pm_core::review::{
    pm_review_prescription, MachineConfirmation, ReviewError, ReviewErrorCode, VerifyRow, ARCHITECT_TEST_NO_TESTS_REASON_KEY,
    PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, REVIEW_ROLES,
};
use pm_core::review_contract::{self as contract, ContractError, ContractTarget, ContractTestRequirement};
use pm_core::review_state::{self as state, VerifyTemplate};
use pm_core::reviewer_budget::{self as budget, Convergence, RoundOutcomeInput};
use pm_core::reviewer_result::{self as result, Verdict};
use pm_core::round_form::{self, RoundForm, RoundFormError};
use pm_core::round_rules::{self, Round, RoundsError};
use pm_core::{delegate_errors::DelegateError, reviewer_prompt};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::collections::{BTreeMap, BTreeSet};

const FIXTURE: &str = include_str!("fixtures/rvrules_cases.hex");
const BUNDLES: [&str; 11] = ["text", "const", "guidance", "budget", "result", "prompt", "contract", "forms", "state", "merge", "ids"];
/// 상태 기록의 고정 인자(생성기와 같다).
const ACCEPTED_TICKET: &str = "T-0001";
const OUT_OF_RANGE_ORDINAL: u64 = 99;
const DEVELOPER_REGRESSION: &str = "make check";
const EVIDENCE_FRONTMATTER: &str = "---\nid: T-0001\n---\n";
const ARCHITECT_EVIDENCE_TEXT: &str = "## 설계 (architect · 2026-01-02)\n\n실산출\n";
const LATEST_ROLES: [&str; 4] = ["developer", "code-reviewer", "additional-reviewer", "architect"];
const RESOLUTION_FLOORS: [Option<usize>; 4] = [None, Some(0), Some(1), Some(3)];
/// PyYAML 예외 이름(결과의 `"yaml": true` 꼴).
const YAML_ERROR_NAMES: [&str; 10] = [
    "YAML 오류",
    "MarkedYAMLError",
    "ReaderError",
    "YAML 오류",
    "YAML 오류",
    "YAML 오류",
    "YAML 오류",
    "EmitterError",
    "SerializerError",
    "RepresenterError",
];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`.
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

// ── 값 만들기 ────────────────────────────────────────────────────────────

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s(text: Option<impl Into<String>>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn int(number: impl Into<i128>) -> JValue {
    JValue::Int(number.into())
}

fn arr(items: Vec<JValue>) -> JValue {
    JValue::Arr(items)
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn value(inner: JValue) -> JValue {
    obj(vec![("value", inner)])
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    obj(vec![("raise", s(name)), ("text", s(text.to_string()))])
}

fn review_raised(error: &ReviewError) -> JValue {
    obj(vec![
        ("raise", s("PMReviewError")),
        ("code", s(error.code.as_str())),
        ("text", s(error.message.clone())),
        ("channels", arr(error.channels.iter().map(|(role, ordinal)| arr(vec![s(role.clone()), int(*ordinal)])).collect())),
    ])
}

fn engine_raised(error: &EngineError) -> JValue {
    if YAML_ERROR_NAMES.contains(&error.kind.as_str()) {
        return obj(vec![("raise", s(error.kind.clone())), ("yaml", JValue::Bool(true))]);
    }
    raised(&error.kind, &error.detail)
}

fn delegate_raised(error: &DelegateError) -> JValue {
    raised(DelegateError::TYPE_NAME, error.message())
}

fn rounds_raised(error: &RoundsError) -> JValue {
    raised("RoundsError", &error.0)
}

fn contract_raised(error: &ContractError) -> JValue {
    match error {
        ContractError::Review(error) => review_raised(error),
        ContractError::Delegate(error) => delegate_raised(error),
        ContractError::Engine(error) => engine_raised(error),
    }
}

/// 결과 칸에 표준 오류 경고(줄마다 줄바꿈)를 붙인다.
fn with_warnings(mut record: JValue, warnings: &[String]) -> JValue {
    if !warnings.is_empty() {
        if let JValue::Obj(pairs) = &mut record {
            pairs.push(("stderr".into(), s(warnings.iter().map(|line| format!("{line}\n")).collect::<String>())));
        }
    }
    record
}

fn form_result(form: Result<RoundForm, ContractError>) -> JValue {
    match form {
        Ok(form) => with_warnings(value(s(form.text)), &form.warnings),
        Err(error) => contract_raised(&error),
    }
}

fn verify_row(row: &VerifyRow) -> JValue {
    arr(vec![
        s("row"),
        s(row.id.clone()),
        JValue::Bool(row.machine_verifiable),
        s(row.command.clone()),
        s(row.expected.clone()),
        s(row.before.clone()),
        s(row.reason.clone()),
    ])
}

fn source_rows(rows: &[(u64, VerifyRow)]) -> JValue {
    arr(rows.iter().map(|(source, row)| arr(vec![int(*source), verify_row(row)])).collect())
}

fn template_value(template: &VerifyTemplate) -> JValue {
    let triples = |rows: &[(String, u64, String)]| arr(rows.iter().map(|(id, source, text)| arr(vec![s(id.clone()), int(*source), s(text.clone())])).collect());
    obj(vec![
        ("machine", source_rows(&template.machine_rows)),
        ("reviewer_required", triples(&template.reviewer_required)),
        ("gap", triples(&template.gap)),
        ("stale", arr(template.stale.iter().map(|(id, source, cursor)| arr(vec![s(id.clone()), int(*source), int(*cursor)])).collect())),
        ("missing", strings(&template.missing)),
        (
            "prefill",
            arr(template
                .prefill_rows
                .iter()
                .map(|(id, values)| {
                    let values = values.as_ref().map_or(JValue::Null, |values| {
                        arr(values.iter().map(|(key, text)| arr(vec![s(key.clone()), s(text.clone())])).collect())
                    });
                    arr(vec![s(id.clone()), values])
                })
                .collect()),
        ),
        ("pm_owned", source_rows(&template.pm_owned_rows)),
    ])
}

fn target_value(target: &ContractTarget) -> JValue {
    obj(vec![("path", s(target.path.clone())), ("in_tree", JValue::Bool(target.in_tree))])
}

// ── 인자 읽기 ────────────────────────────────────────────────────────────

fn text(args: &[JValue], index: usize) -> &str {
    args[index].as_str().expect("글 인자")
}

fn opt_text(args: &[JValue], index: usize) -> Option<&str> {
    match &args[index] {
        JValue::Null => None,
        other => Some(other.as_str().expect("글 또는 null 인자")),
    }
}

fn boolean(args: &[JValue], index: usize) -> bool {
    match &args[index] {
        JValue::Bool(flag) => *flag,
        other => panic!("참거짓이 아님: {other:?}"),
    }
}

fn count(value: &JValue) -> u64 {
    u64::try_from(value.as_int().expect("정수 인자")).expect("음이 아닌 정수")
}

fn list(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    list(value).iter().map(|item| item.as_str().expect("글 원소").to_string()).collect()
}

fn opt_texts(value: &JValue) -> Option<Vec<String>> {
    match value {
        JValue::Null => None,
        other => Some(texts(other)),
    }
}

/// `[[순번, 역할, 글, 대기], …]`.
fn rounds(value: &JValue) -> Vec<Round> {
    list(value)
        .iter()
        .map(|item| {
            let fields = list(item);
            let ordinal = count(&fields[0]);
            let role = fields[1].as_str().expect("역할").to_string();
            let pending = matches!(fields[3], JValue::Bool(true));
            Round { ordinal, file_name: format!("{ordinal:02}-{role}.md"), role, text: fields[2].as_str().expect("글").to_string(), pending }
        })
        .collect()
}

/// `[순번, 글]` 또는 null.
fn previous(value: &JValue) -> Option<(u64, &str)> {
    match value {
        JValue::Null => None,
        other => {
            let fields = list(other);
            Some((count(&fields[0]), fields[1].as_str().expect("직전 라운드 글")))
        }
    }
}

fn machine_row(value: &JValue) -> MachineConfirmation {
    let fields = list(value);
    assert_eq!(fields[0].as_str(), Some("mc"), "기계 확인 행 꼴");
    let field = |index: usize| fields[index].as_str().expect("행 칸").to_string();
    MachineConfirmation { id: field(1), status: field(2), command: field(3), observed: field(4), round: count(&fields[5]) }
}

fn review_code(name: &str) -> ReviewErrorCode {
    match name {
        "unsealed" => ReviewErrorCode::Unsealed,
        "malformed" => ReviewErrorCode::Malformed,
        "pending" => ReviewErrorCode::Pending,
        "decision-required" => ReviewErrorCode::DecisionRequired,
        "repeated-unresolved" => ReviewErrorCode::RepeatedUnresolved,
        other => panic!("모르는 리뷰 오류 코드: {other}"),
    }
}

fn convergence(name: &str) -> Convergence {
    match name {
        "diverging" => Convergence::Diverging,
        "cap-unresolved" => Convergence::CapUnresolved,
        "cap-reached" => Convergence::CapReached,
        other => panic!("모르는 수렴 사유: {other}"),
    }
}

fn outcome(args: &[JValue]) -> RoundOutcomeInput<'_> {
    let verdict = match &args[2] {
        JValue::Null => None,
        other => {
            let fields = list(other);
            Some(Verdict { has_must_fix: matches!(fields[0], JValue::Bool(true)), has_pass: matches!(fields[1], JValue::Bool(true)) })
        }
    };
    RoundOutcomeInput { ok: boolean(args, 0), contaminated: boolean(args, 1), verdict, answer: opt_text(args, 3) }
}

/// 설정 `{"k": 값}`(값이 null 이면 빈 설정).
fn knob_conf(args: &[JValue]) -> Vec<(String, String)> {
    opt_text(args, 0).map(|text| vec![("k".to_string(), text.to_string())]).unwrap_or_default()
}

// ── 묶음별 Rust 결과 ─────────────────────────────────────────────────────

fn constant(name: &str, args: &[JValue]) -> Option<JValue> {
    let text = |item: &str| Some(value(s(item)));
    match name {
        "review::ARCHITECT_TEST_NO_TESTS_REASON_KEY" => text(ARCHITECT_TEST_NO_TESTS_REASON_KEY),
        "review_state::PM_DIRECT_TIER" => text(state::PM_DIRECT_TIER),
        "review_state::PREPARE_REOPEN_ORDINAL_FLAG" => text(state::PREPARE_REOPEN_ORDINAL_FLAG),
        "review_contract::PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT" => {
            Some(value(int(i128::try_from(contract::PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT).expect("상한"))))
        }
        "review_contract::PM_REVIEW_CONFIRMATION_SECTION" => text(contract::PM_REVIEW_CONFIRMATION_SECTION),
        "round_form::REVIEW_SUBJECT_ROLE" => text(round_form::REVIEW_SUBJECT_ROLE),
        "reviewer_budget::ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY" => text(budget::ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY),
        "reviewer_budget::ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY" => text(budget::ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY),
        "reviewer_budget::ADDITIONAL_REVIEWER_TIMEOUT_KEY" => text(budget::ADDITIONAL_REVIEWER_TIMEOUT_KEY),
        "reviewer_budget::ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY" => text(budget::ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY),
        "reviewer_budget::REVIEW_ROUNDS_MAX_KEY" => text(budget::REVIEW_ROUNDS_MAX_KEY),
        "reviewer_budget::SESSION_BUDGET_SECTION_KEY" => text(budget::SESSION_BUDGET_SECTION_KEY),
        "reviewer_budget::RESERVED_RECORD_KEYS" => {
            let mut keys = budget::RESERVED_RECORD_KEYS.to_vec();
            keys.sort();
            Some(value(strings(&keys)))
        }
        "reviewer_budget::AUTHORITATIVE_TICKET_CONTEXT" => text(budget::AUTHORITATIVE_TICKET_CONTEXT),
        "reviewer_budget::DEFAULT_CONTEXT_HEADER" => text(budget::DEFAULT_CONTEXT_HEADER),
        "reviewer_budget::OUTPUT_FORMAT_BLOCK" => text(budget::OUTPUT_FORMAT_BLOCK),
        "reviewer_budget::REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE" => text(budget::REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE),
        "reviewer_budget::UNACCOUNTED_OPT_OUT_NOTICE" => text(budget::UNACCOUNTED_OPT_OUT_NOTICE),
        "reviewer_budget::SUMMARY_UNACCOUNTED_REVIEW_TICKET" => text(budget::SUMMARY_UNACCOUNTED_REVIEW_TICKET),
        "reviewer_budget::Convergence::reason" => text(convergence(text_arg(args, 0)).reason()),
        "review_contract::internal_review_format_preamble" => Some(value(s(contract::internal_review_format_preamble()))),
        _ => None,
    }
}

fn text_arg(args: &[JValue], index: usize) -> &str {
    text(args, index)
}

fn guidance(name: &str, args: &[JValue]) -> Option<JValue> {
    let ticket = || text(args, 0);
    Some(value(s(match name {
        "reviewer_budget::round_limit_guidance" => budget::round_limit_guidance(
            ticket(),
            count(&args[1]),
            count(&args[2]),
            count(&args[3]),
            count(&args[4]),
            text(args, 5),
            count(&args[6]),
        ),
        "reviewer_budget::convergence_guidance" => {
            let series: Vec<Option<u64>> =
                list(&args[6]).iter().map(|item| if matches!(item, JValue::Null) { None } else { Some(count(item)) }).collect();
            budget::convergence_guidance(
                ticket(),
                convergence(text(args, 1)),
                count(&args[2]),
                count(&args[3]),
                count(&args[4]),
                count(&args[5]),
                &series,
                count(&args[7]),
                text(args, 8),
            )
        }
        "reviewer_budget::review_ticket_derived_notice" => budget::review_ticket_derived_notice(ticket(), boolean(args, 1)),
        "reviewer_budget::review_ticket_opt_out_conflict_guidance" => budget::review_ticket_opt_out_conflict_guidance(ticket()),
        "reviewer_budget::session_budget_guidance" => {
            budget::session_budget_guidance(ticket(), count(&args[1]), count(&args[2]), opt_text(args, 3), text(args, 4))
        }
        "reviewer_budget::resolve_review_pm_verified_guidance" => budget::resolve_review_pm_verified_guidance(ticket(), text(args, 1)),
        "reviewer_budget::resolve_review_unknown_guidance" => budget::resolve_review_unknown_guidance(ticket(), text(args, 1)),
        "reviewer_budget::resolve_review_dry_run_guidance" => budget::resolve_review_dry_run_guidance(ticket()),
        "reviewer_budget::resolve_review_no_residual_guidance" => {
            // 생성기는 서식 틀에 수(없으면 "미상")를 그대로 넣는다. 이름표 글은 부르는 쪽(`review_ticket_residual_label`)이 만든다.
            let residual = if matches!(args[1], JValue::Null) { "미상".to_string() } else { count(&args[1]).to_string() };
            budget::resolve_review_no_residual_guidance(ticket(), &residual)
        }
        "reviewer_budget::resolve_review_mode_guidance" => budget::resolve_review_mode_guidance(ticket()),
        "reviewer_budget::resolve_review_required_guidance" => budget::resolve_review_required_guidance(text(args, 0), text(args, 1)),
        "reviewer_prompt::spawn_empty_form_developer_round_warning" => {
            reviewer_prompt::spawn_empty_form_developer_round_warning(ticket(), text(args, 1), text(args, 2))
        }
        _ => return None,
    })))
}

fn budget_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "reviewer_budget::session_budget_frame_corruption" => value(opt_s(budget::session_budget_frame_corruption(Some(&args[0])))),
        "reviewer_budget::session_budget_corruption_note" => value(opt_s(budget::session_budget_corruption_note(Some(&args[0])))),
        "reviewer_budget::session_budget_spent_corruption" => value(opt_s(budget::session_budget_spent_corruption(&args[0]))),
        "reviewer_budget::review_ticket_names" => {
            let JValue::Obj(record) = &args[0] else { panic!("기록이 아님") };
            value(strings(&budget::review_ticket_names(record)))
        }
        "reviewer_budget::recorded_round_outcomes" => {
            let JValue::Obj(record) = &args[0] else { panic!("기록이 아님") };
            value(int(i128::try_from(budget::recorded_round_outcomes(record, opt_text(args, 1))).expect("수")))
        }
        "reviewer_budget::reserved_review_ticket_error" => value(opt_s(budget::reserved_review_ticket_error(opt_text(args, 0), text(args, 1)))),
        "reviewer_budget::approval_notes" => value(strings(&budget::approval_notes(boolean(args, 0), count(&args[1]), boolean(args, 2)))),
        "reviewer_budget::format_must_fix_series" => {
            let series: Vec<Option<u64>> =
                list(&args[0]).iter().map(|item| if matches!(item, JValue::Null) { None } else { Some(count(item)) }).collect();
            value(s(budget::format_must_fix_series(&series)))
        }
        "reviewer_budget::first_output_line" => value(s(budget::first_output_line(opt_text(args, 0)))),
        "reviewer_budget::determine_exit_code" => {
            value(int(budget::determine_exit_code(boolean(args, 0), boolean(args, 1), boolean(args, 2)).code()))
        }
        "reviewer_budget::round_has_verdict" => value(JValue::Bool(budget::round_has_verdict(&outcome(args)))),
        "reviewer_budget::round_must_fix_items" => value(budget::round_must_fix_items(&outcome(args)).map_or(JValue::Null, |items| strings(&items))),
        "reviewer_budget::must_fix_count" => {
            value(budget::must_fix_count(&outcome(args)).map_or(JValue::Null, |n| int(i128::try_from(n).expect("수"))))
        }
        "reviewer_budget::target_rev_fingerprint" => value(s(budget::target_rev_fingerprint(text(args, 0)))),
        "reviewer_budget::is_machine_mirror_path" => value(JValue::Bool(budget::is_machine_mirror_path(text(args, 0)))),
        "reviewer_budget::empty_diff_guidance" => {
            let existing = texts(&args[1]);
            let mut exists = |path: &str| -> Result<bool, EngineError> { Ok(existing.iter().any(|item| item == path)) };
            match budget::empty_diff_guidance(&texts(&args[0]), &mut exists) {
                Ok(guidance) => value(s(guidance)),
                Err(error) => engine_raised(&error),
            }
        }
        _ => return None,
    })
}

fn result_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "reviewer_result::parse_verdict" => {
            let verdict = result::parse_verdict(text(args, 0));
            value(arr(vec![
                arr(vec![s("has_must_fix"), JValue::Bool(verdict.has_must_fix)]),
                arr(vec![s("has_pass"), JValue::Bool(verdict.has_pass)]),
            ]))
        }
        "reviewer_result::detect_output_contamination" => {
            let found = result::detect_output_contamination(text(args, 0));
            value(obj(vec![
                ("verdicts", strings(&found.verdicts)),
                ("raw_artifacts", strings(&found.raw_artifacts)),
                ("transcripts", strings(&found.transcripts)),
                ("verdict_conflict", JValue::Bool(found.verdict_conflict())),
                ("contaminated", JValue::Bool(found.contaminated())),
                ("markers", strings(&found.markers())),
            ]))
        }
        "reviewer_result::extract_must_fix_items" => value(strings(&result::extract_must_fix_items(text(args, 0)))),
        "reviewer_result::is_none_items" => value(JValue::Bool(result::is_none_items(&texts(&args[0])))),
        "reviewer_result::knob_value_key" => value(opt_s(result::knob_value_key(&knob_conf(args), "k"))),
        "reviewer_result::knob_raw" => value(s(result::knob_raw(&knob_conf(args), "k"))),
        "reviewer_result::conf_default_int" => match result::conf_default_int(text(args, 0)) {
            Ok(number) => value(int(number)),
            Err(error) => engine_raised(&error),
        },
        _ => return None,
    })
}

fn prompt_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "reviewer_budget::versioned_block_requirement" => {
            let ids = opt_texts(&args[1]);
            match budget::versioned_block_requirement(opt_text(args, 0), ids.as_deref()) {
                Ok(requirement) => value(s(requirement)),
                Err(error) => review_raised(&error),
            }
        }
        "reviewer_prompt::select_ticket_body_for_review" => match reviewer_prompt::select_ticket_body_for_review(text(args, 0), &rounds(&args[1])) {
            Ok(selection) => value(obj(vec![
                ("text", s(selection.text)),
                ("omitted_rounds", int(i128::try_from(selection.omitted_rounds).expect("수"))),
            ])),
            Err(error) => rounds_raised(&error),
        },
        _ => return None,
    })
}

fn contract_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "review_contract::contract_target" => match contract::contract_target(text(args, 0), text(args, 1), boolean(args, 2)) {
            Ok(target) => value(target.as_ref().map_or(JValue::Null, target_value)),
            Err(error) => delegate_raised(&error),
        },
        "review_contract::contract_test_requirement" => {
            match contract::contract_test_requirement(text(args, 0), text(args, 1), boolean(args, 2)) {
                Ok(ContractTestRequirement::Existing(target)) => value(arr(vec![s("existing"), target_value(&target)])),
                Ok(ContractTestRequirement::Changed(target)) => value(arr(vec![s("changed"), target_value(&target)])),
                Ok(ContractTestRequirement::Location) => value(arr(vec![s("location"), JValue::Null])),
                Err(error) => delegate_raised(&error),
            }
        }
        "review_contract::parse_architect_tests" => match contract::parse_architect_tests(text(args, 0)) {
            Ok(None) => value(JValue::Null),
            Ok(Some(tests)) => value(arr(tests
                .iter()
                .map(|test| strings(&[&test.id, &test.target, &test.command, &test.expected, &test.negative]))
                .collect())),
            Err(error) => contract_raised(&error),
        },
        "review_contract::pm_review_observed_excerpt" => value(s(contract::pm_review_observed_excerpt(text(args, 0), text(args, 1)))),
        "review_contract::pm_review_refused_line" => value(s(contract::pm_review_refused_line(text(args, 0)))),
        "review_contract::round_text_with_refused_marker" => value(s(contract::round_text_with_refused_marker(text(args, 0), text(args, 1)))),
        "review_contract::round_text_without_refused_marker" => {
            value(s(contract::round_text_without_refused_marker(text(args, 0), text(args, 1))))
        }
        _ => return None,
    })
}

fn round_form_result(form: Result<RoundForm, RoundFormError>) -> JValue {
    match form {
        Ok(form) => with_warnings(value(s(form.text)), &form.warnings),
        Err(RoundFormError::Rounds(error)) => rounds_raised(&error),
        Err(RoundFormError::Engine(error)) => engine_raised(&error),
    }
}

fn forms_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "round_rules::render_round_header" => match round_rules::render_round_header(text(args, 0), text(args, 1)) {
            Ok(header) => value(s(header)),
            Err(error) => rounds_raised(&error),
        },
        "round_rules::section_label" => match round_rules::section_label(text(args, 0), opt_text(args, 1)) {
            Ok(label) => value(opt_s(label)),
            Err(error) => rounds_raised(&error),
        },
        "round_rules::round_form_header_override" => {
            value(s(round_rules::round_form_header_override(text(args, 0), text(args, 1), text(args, 2), text(args, 3))))
        }
        "round_form::render_round_form" => round_form_result(round_form::render_round_form(
            text(args, 0),
            text(args, 1),
            text(args, 2),
            previous(&args[3]),
            &rounds(&args[4]),
            opt_text(args, 5),
        )),
        "round_form::render_ticket_growth_section_form" => form_result(round_form::render_ticket_growth_section_form(
            text(args, 0),
            text(args, 1),
            previous(&args[2]),
            &rounds(&args[3]),
            opt_text(args, 4),
        )),
        _ => return None,
    })
}

fn template_result(template: Result<VerifyTemplate, ReviewError>) -> JValue {
    match template {
        Ok(template) => value(template_value(&template)),
        Err(error) => review_raised(&error),
    }
}

fn disposition_result(rendered: Result<String, ContractError>) -> JValue {
    match rendered {
        Ok(text) => value(s(text)),
        Err(error) => contract_raised(&error),
    }
}

fn merge_result(merged: &Result<(String, bool), ReviewError>) -> JValue {
    match merged {
        Ok((text, changed)) => value(arr(vec![s(text.clone()), JValue::Bool(*changed)])),
        Err(error) => review_raised(error),
    }
}

fn problem_result(problem: Result<Option<String>, impl Into<JValueError>>) -> JValue {
    match problem {
        Ok(reason) => value(opt_s(reason)),
        Err(error) => error.into().0,
    }
}

/// 오류를 결과 칸으로 옮긴 값.
struct JValueError(JValue);

impl From<ReviewError> for JValueError {
    fn from(error: ReviewError) -> Self {
        JValueError(review_raised(&error))
    }
}

impl From<EngineError> for JValueError {
    fn from(error: EngineError) -> Self {
        JValueError(engine_raised(&error))
    }
}

/// 생성기 `state_record` 와 같은 칸을 같은 차례로(설계 표 10-2).
fn state_record(ticket_text: &str, items: &[Round]) -> JValue {
    let mut record: Vec<(&str, JValue)> = Vec::new();
    record.push(("verify_template", template_result(state::pm_review_verify_template(ticket_text, items, None))));
    record.push((
        "verify_render",
        match state::pm_review_verify_template(ticket_text, items, None) {
            Ok(template) => value(s(contract::render_pm_review_verify_template(&template))),
            Err(error) => review_raised(&error),
        },
    ));
    let accepted = state::parse_pm_review_accepted(ticket_text, items);
    record.push((
        "accepted_render",
        match &accepted {
            Ok(accepted) => value(s(contract::render_pm_review_accepted(ACCEPTED_TICKET, accepted))),
            Err(error) => review_raised(error),
        },
    ));
    record.push((
        "cursor",
        match &accepted {
            Ok(accepted) => value(arr(accepted.confirmation_cursor.iter().map(|(id, cursor)| arr(vec![s(id.clone()), int(*cursor)])).collect())),
            Err(error) => review_raised(error),
        },
    ));
    let roles: Vec<Option<&str>> = std::iter::once(None).chain(REVIEW_ROLES.iter().copied().map(Some)).chain([Some("developer")]).collect();
    record.push((
        "disposition",
        arr(roles.iter().map(|role| disposition_result(contract::render_pm_review_disposition_template(ticket_text, items, None, *role))).collect()),
    ));
    let review_ordinals: BTreeSet<u64> = items.iter().filter(|item| REVIEW_ROLES.contains(&item.role.as_str())).map(|item| item.ordinal).collect();
    record.push((
        "disposition_at",
        arr(review_ordinals
            .iter()
            .copied()
            .chain([OUT_OF_RANGE_ORDINAL])
            .map(|ordinal| {
                arr(vec![int(ordinal), disposition_result(contract::render_pm_review_disposition_template(ticket_text, items, Some(ordinal), None))])
            })
            .collect()),
    ));
    let developer_ordinals: BTreeSet<u64> = items.iter().filter(|item| item.role == "developer").map(|item| item.ordinal).collect();
    record.push((
        "verify_at",
        arr(developer_ordinals
            .iter()
            .copied()
            .chain([OUT_OF_RANGE_ORDINAL])
            .map(|ordinal| arr(vec![int(ordinal), template_result(state::pm_review_verify_template(ticket_text, items, Some(ordinal)))]))
            .collect()),
    ));
    record.push((
        "next_id",
        arr(REVIEW_ROLES
            .iter()
            .map(|role| match state::next_review_finding_id(ticket_text, role, items) {
                Ok(id) => value(s(id)),
                Err(error) => review_raised(&error),
            })
            .collect()),
    ));
    record.push((
        "finding_ids",
        arr(REVIEW_ROLES
            .iter()
            .map(|role| match state::collect_review_finding_ids(ticket_text, role) {
                Ok(ids) => value(strings(&ids.into_iter().collect::<Vec<_>>())),
                Err(error) => review_raised(&error),
            })
            .collect()),
    ));
    record.push((
        "review_forms",
        arr(REVIEW_ROLES
            .iter()
            .map(|role| {
                form_result(round_form::render_ticket_growth_section_form(
                    role,
                    ticket_text,
                    round_rules::previous_round_of_role(items, role),
                    items,
                    None,
                ))
            })
            .collect()),
    ));
    record.push((
        "latest",
        arr(LATEST_ROLES
            .iter()
            .map(|role| value(round_rules::latest_round_of_role(items, role).map_or(JValue::Null, |item| int(item.ordinal))))
            .collect()),
    ));
    record.push((
        "developer_form",
        form_result(round_form::render_ticket_growth_section_form("developer", ticket_text, None, items, Some(DEVELOPER_REGRESSION))),
    ));
    let evidence_text = if ticket_text.starts_with("---\n") { ticket_text.to_string() } else { format!("{EVIDENCE_FRONTMATTER}{ticket_text}") };
    let mut evidence_rounds = items.to_vec();
    evidence_rounds.push(Round {
        ordinal: 0,
        role: "architect".into(),
        file_name: "00-architect.md".into(),
        text: ARCHITECT_EVIDENCE_TEXT.into(),
        pending: false,
    });
    record.push((
        "developer_form_evidence",
        form_result(round_form::render_ticket_growth_section_form("developer", &evidence_text, None, &evidence_rounds, None)),
    ));
    record.push((
        "uncollected_warning",
        match round_form::uncollected_developer_round_warning(items) {
            Ok(warning) => with_warnings(value(JValue::Null), &warning.into_iter().collect::<Vec<_>>()),
            Err(error) => rounds_raised(&error),
        },
    ));
    record.push(("resolution", problem_result(state::review_resolution_input_problem(ticket_text, items))));
    let cells: Vec<(&str, Option<usize>)> = REVIEW_ROLES
        .iter()
        .flat_map(|role| RESOLUTION_FLOORS.iter().map(move |floor| (*role, *floor)))
        .chain([("developer", Some(0))])
        .collect();
    record.push((
        "pm_verified_resolution",
        arr(cells
            .iter()
            .map(|(role, floor)| problem_result(state::pm_verified_resolution_input_problem(ticket_text, items, role, *floor)))
            .collect()),
    ));
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| (items[*a].ordinal, &items[*a].role).cmp(&(items[*b].ordinal, &items[*b].role)));
    record.push((
        "collect_problems",
        arr(order
            .into_iter()
            .filter(|index| REVIEW_ROLES.contains(&items[*index].role.as_str()) && !items[*index].pending)
            .map(|index| {
                let item = &items[index];
                let others: Vec<Round> = items.iter().enumerate().filter(|(other, _)| *other != index).map(|(_, round)| round.clone()).collect();
                arr(vec![
                    int(item.ordinal),
                    s(item.role.clone()),
                    problem_result(contract::review_collect_problem(&item.text, ticket_text, &others, &item.role)),
                ])
            })
            .collect()),
    ));
    if let (Ok(template), Ok(accepted)) = (state::pm_review_verify_template(ticket_text, items, None), &accepted) {
        let latest_rows: BTreeMap<String, VerifyRow> = state::latest_verify_rows(items, None)
            .expect("verify 빈 양식이 섰으면 최신 행도 읽힌다")
            .into_iter()
            .map(|(id, (_, row))| (id, row))
            .collect();
        record.push((
            "pm_owned_required",
            match state::pm_owned_contract_ids(accepted, &latest_rows, true) {
                Ok(ids) => value(strings(&ids.into_iter().collect::<Vec<_>>())),
                Err(error) => review_raised(&error),
            },
        ));
        let confirmations: Vec<(u64, MachineConfirmation)> = template
            .machine_rows
            .iter()
            .map(|(source, row)| (*source, row.command.clone(), row))
            .chain(template.pm_owned_rows.iter().map(|(source, row)| (*source, PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND.to_string(), row)))
            .map(|(source, command, row)| {
                (source, MachineConfirmation { id: row.id.clone(), status: "resolved".into(), command, observed: row.expected.clone(), round: source })
            })
            .collect();
        let section = contract::render_pm_review_confirmation_section(&confirmations);
        record.push(("confirmation_section", s(section.clone())));
        let merged = contract::merge_pm_review_confirmation_section(ticket_text, &section, items);
        record.push(("merge", merge_result(&merged)));
        if let (Ok((merged_text, _)), false) = (&merged, confirmations.is_empty()) {
            record.push(("merge_again", merge_result(&contract::merge_pm_review_confirmation_section(merged_text, &section, items))));
        }
    }
    obj(record)
}

fn state_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "state_record" => state_record(text(args, 0), &rounds(&args[1])),
        "review_contract::render_pm_review_confirmation_section" => {
            let rows: Vec<(u64, MachineConfirmation)> = list(&args[0])
                .iter()
                .map(|item| {
                    let fields = list(item);
                    (count(&fields[0]), machine_row(&fields[1]))
                })
                .collect();
            value(s(contract::render_pm_review_confirmation_section(&rows)))
        }
        "round_form::render_round_form" => round_form_result(round_form::render_round_form(
            text(args, 0),
            text(args, 1),
            text(args, 2),
            previous(&args[3]),
            &rounds(&args[4]),
            opt_text(args, 5),
        )),
        _ => return None,
    })
}

fn merge_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "review_contract::merge_pm_review_confirmation_section" => {
            merge_result(&contract::merge_pm_review_confirmation_section(text(args, 0), text(args, 1), &rounds(&args[2])))
        }
        "review_contract::validate_review_block" => problem_result(contract::validate_review_block(text(args, 0), text(args, 1))),
        "review_contract::review_collect_problem" => {
            problem_result(contract::review_collect_problem(text(args, 0), text(args, 1), &rounds(&args[2]), text(args, 3)))
        }
        "review::pm_review_prescription" => {
            let channels: Vec<(String, u64)> = list(&args[2])
                .iter()
                .map(|item| {
                    let fields = list(item);
                    (fields[0].as_str().expect("채널 역할").to_string(), count(&fields[1]))
                })
                .collect();
            value(s(pm_review_prescription(review_code(text(args, 0)), text(args, 1), &channels)))
        }
        _ => return None,
    })
}

fn ids_row(name: &str, args: &[JValue]) -> Option<JValue> {
    Some(match name {
        "review_state::next_review_finding_id" => match state::next_review_finding_id(text(args, 0), text(args, 1), &rounds(&args[2])) {
            Ok(id) => value(s(id)),
            Err(error) => review_raised(&error),
        },
        "review_state::collect_review_finding_ids" => match state::collect_review_finding_ids(text(args, 0), text(args, 1)) {
            Ok(ids) => value(strings(&ids.into_iter().collect::<Vec<_>>())),
            Err(error) => review_raised(&error),
        },
        _ => return None,
    })
}

fn rust_result(bundle: &str, name: &str, args: &[JValue]) -> Option<JValue> {
    match bundle {
        "const" => constant(name, args),
        "guidance" => guidance(name, args),
        "budget" => budget_row(name, args),
        "result" => result_row(name, args),
        "prompt" => prompt_row(name, args),
        "contract" => contract_row(name, args),
        "forms" => forms_row(name, args),
        "state" => state_row(name, args),
        "merge" => merge_row(name, args),
        "ids" => ids_row(name, args),
        _ => None,
    }
}

// ── 대조 ─────────────────────────────────────────────────────────────────

/// text 묶음의 글 표(번호 → 글).
fn text_table() -> Vec<String> {
    let mut table = Vec::new();
    for line in FIXTURE.lines().filter(|line| line.starts_with("text\t")) {
        let parts: Vec<&str> = line.split('\t').collect();
        let index = loads(&unhex(parts[2])).expect("글 번호").get_index();
        assert_eq!(index, table.len(), "글 표 번호가 차례대로가 아님");
        table.push(loads(&unhex(parts[3])).expect("글").as_str().expect("글 칸").to_string());
    }
    table
}

trait FirstIndex {
    fn get_index(&self) -> usize;
}

impl FirstIndex for JValue {
    fn get_index(&self) -> usize {
        usize::try_from(list(self)[0].as_int().expect("번호")).expect("번호")
    }
}

/// state 기록의 `{"text": 번호}` 를 글 표의 글로 되돌린다.
fn expand(value: JValue, table: &[String]) -> JValue {
    match value {
        JValue::Obj(pairs) if pairs.len() == 1 && pairs[0].0 == "text" && matches!(pairs[0].1, JValue::Int(_)) => {
            let index = usize::try_from(pairs[0].1.as_int().expect("번호")).expect("번호");
            s(table.get(index).expect("글 표 밖 번호").clone())
        }
        JValue::Obj(pairs) => JValue::Obj(pairs.into_iter().map(|(key, item)| (key, expand(item, table))).collect()),
        JValue::Arr(items) => JValue::Arr(items.into_iter().map(|item| expand(item, table)).collect()),
        other => other,
    }
}

/// 알려진 차이(R4-08 PM 판단 2026-12-11): architect 시험 계약의 글 칸은 꺾쇠·자리표시 낱말이 들어 있어도 엔진 빈 양식 글과 다르면
/// 값이다. Python 이 `architect …를 placeholder가 아닌 실값으로 채워야 합니다` 로 거부한 `parse_architect_tests` 줄에서 Rust 가 값을
/// 돌려주거나, 정해진 거절 글(id 꼴 불일치, target 첫 토큰이 경로 아님, command 금지 토큰, 칸이 빈 양식 글 그대로) 가운데 하나를 낼
/// 때만 같은 것으로 본다(다른 함수, 다른 Python 글, 다른 Rust 글은 넓히지 않는다).
fn architect_placeholder_difference(name: &str, want: &str, got: &JValue) -> bool {
    let python_placeholder = name == "review_contract::parse_architect_tests"
        && want.starts_with("{\"raise\":\"DelegateError\",\"text\":\"architect ")
        && want.ends_with("를 placeholder가 아닌 실값으로 채워야 합니다\"}");
    if !python_placeholder {
        return false;
    }
    if got.get("value").is_some() {
        return true;
    }
    if got.get("raise") != Some(&JValue::Str("DelegateError".into())) {
        return false;
    }
    let Some(JValue::Str(text)) = got.get("text") else { return false };
    let row_rule = text.strip_prefix("architect test ").is_some_and(|rest| {
        let after_id = rest.split_once('.').map_or("", |(_, field)| field);
        after_id.starts_with("target의 첫 토큰이 경로가 아닙니다(") || after_id.starts_with("command 는 금지 토큰(")
    });
    let skeleton = ["target", "command", "expected", "negative"]
        .iter()
        .any(|field| *text == format!("architect test.{field}를 placeholder가 아닌 실값으로 채워야 합니다"));
    text.starts_with("architect test.id 형식 불일치: ") || row_rule || skeleton
}

/// 알려진 차이(T-1190): 구현 라운드의 양식은 설계를 보지 않는다. 설계는 맡길 때 본다. Python 이 설계의 근거가 없다고 거부한 `developer_form` 만
/// 견주지 않는다(같은 줄의 다른 칸은 그대로 견준다).
fn design_evidence_difference(want: &JValue, got: JValue) -> JValue {
    let refused = want.get("developer_form").and_then(|form| form.get("text")).and_then(JValue::as_str).is_some_and(|text| text.contains("`design: done`"));
    match got {
        JValue::Obj(pairs) if refused => {
            JValue::Obj(pairs.into_iter().map(|(key, item)| if key == "developer_form" { (key, want.get("developer_form").cloned().expect("칸")) } else { (key, item) }).collect())
        }
        other => other,
    }
}

/// 알려진 차이(T-1190): 완료 조건을 구현과 리뷰의 양식에 하나씩 옮긴다. 옮긴 줄을 Python 의 자리표시 줄로 되돌리고 견준다.
fn finish_items_difference(name: &str, got: JValue) -> JValue {
    let JValue::Obj(mut pairs) = got else { return got };
    if let Some((_, JValue::Str(text))) = pairs.iter_mut().find(|(key, _)| ["round_form::render_round_form", "round_form::render_ticket_growth_section_form"].contains(&name) && key == "value") {
        let mut lines: Vec<&str> = Vec::new();
        let mut reviewing = false;
        let mut skipped = false;
        for line in text.split('\n') {
            reviewing = line == "## 완료 조건" || (reviewing && line.ends_with(": <충족|미충족>, <근거>"));
            let answer = line.ends_with(": <충족 근거>");
            if reviewing || (answer && lines.last() == Some(&"- <완료 조건>: <충족 근거>")) {
                skipped = reviewing;
                continue;
            }
            // 리뷰의 절 뒤의 빈 줄도 옮긴 것이다.
            if std::mem::take(&mut skipped) && line.is_empty() {
                continue;
            }
            lines.push(if answer { "- <완료 조건>: <충족 근거>" } else { line });
        }
        *text = lines.join("\n");
    }
    JValue::Obj(pairs)
}

/// 알려진 차이(T-1190): 리뷰가 없거나 끝나지 않았을 때의 명령은 `pm session assign code-reviewer` 다. 까닭이 같고 명령만 다르면 같은 것으로 본다.
fn review_command_difference(want: &JValue, got: JValue) -> JValue {
    let cause = |value: &JValue| match value {
        JValue::Obj(pairs) => pairs.iter().find_map(|(key, value)| (key == "value" || key == "text").then(|| value.as_str()).flatten()).map(str::to_string),
        value => value.as_str().map(str::to_string),
    };
    let JValue::Obj(mut pairs) = got else { return got };
    if let (Some((_, mine)), Some(python)) = (pairs.iter_mut().find(|(key, _)| key == "resolution"), want.get("resolution")) {
        let (rust_text, python_text) = (cause(mine).unwrap_or_default(), cause(python).unwrap_or_default());
        let same_cause = ["가 끝나지 않았습니다(빈 양식 그대로)", "리뷰 라운드가 없습니다(전부 폐기)", "리뷰 라운드가 없습니다 — "].iter().any(|cause| rust_text.contains(cause));
        if same_cause && rust_text.contains("`pm session assign code-reviewer <묶음> '<글>'`") && python_text.contains("`pm delegate ") {
            *mine = python.clone();
        }
    }
    JValue::Obj(pairs)
}

/// `bundle` 줄을 모두 대조해 (줄 수, 불일치 글) 을 돌려준다.
fn check(bundle: &str) -> (usize, Vec<String>) {
    let table = if bundle == "state" { text_table() } else { Vec::new() };
    let mut rows = 0;
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 4, "{}번째 줄의 칸 수", index + 1);
        if parts[0] != bundle {
            continue;
        }
        rows += 1;
        let input = unhex(parts[2]);
        let args = loads(&input).expect("입력 JSON");
        let want = expand(loads(&unhex(parts[3])).expect("결과 JSON"), &table);
        let got = rust_result(bundle, parts[1], list(&args)).map(|got| review_command_difference(&want, finish_items_difference(parts[1], design_evidence_difference(&want, got))));
        let want = compact(&want);
        match got {
            Some(got) if compact(&got) == want => {}
            Some(got) if architect_placeholder_difference(parts[1], &want, &got) => {}
            Some(got) => {
                let shown: String = input.chars().take(300).collect();
                failures.push(format!("{}번째 줄 {} {shown}\n  Python: {want}\n  Rust:   {}", index + 1, parts[1], compact(&got)));
            }
            None => failures.push(format!("{}번째 줄 모르는 이름 {}", index + 1, parts[1])),
        }
    }
    (rows, failures)
}

fn assert_bundle(bundle: &str) {
    let (rows, failures) = check(bundle);
    assert!(rows > 0, "{bundle} 묶음 0줄");
    let shown: Vec<&String> = failures.iter().take(5).collect();
    assert!(failures.is_empty(), "{bundle} {}건 불일치(앞 5건):\n{}", failures.len(), shown.iter().map(|line| line.as_str()).collect::<Vec<_>>().join("\n"));
}

#[test]
fn every_bundle_has_rows() {
    let mut counts = BTreeMap::new();
    for line in FIXTURE.lines() {
        let bundle = line.split('\t').next().unwrap_or_default();
        assert!(BUNDLES.contains(&bundle), "묶음 목록 밖 줄: {bundle}");
        *counts.entry(bundle).or_insert(0usize) += 1;
    }
    for bundle in BUNDLES {
        assert!(counts.get(bundle).copied().unwrap_or(0) > 0, "{bundle} 묶음 0줄");
    }
}

#[test]
fn const_rows_match_python() {
    assert_bundle("const");
}

#[test]
fn guidance_rows_match_python() {
    assert_bundle("guidance");
}

#[test]
fn budget_rows_match_python() {
    assert_bundle("budget");
}

#[test]
fn result_rows_match_python() {
    assert_bundle("result");
}

#[test]
fn prompt_rows_match_python() {
    assert_bundle("prompt");
}

#[test]
fn contract_rows_match_python() {
    assert_bundle("contract");
}

#[test]
fn forms_rows_match_python() {
    assert_bundle("forms");
}

#[test]
fn state_rows_match_python() {
    assert_bundle("state");
}

#[test]
fn merge_rows_match_python() {
    assert_bundle("merge");
}

#[test]
fn ids_rows_match_python() {
    assert_bundle("ids");
}

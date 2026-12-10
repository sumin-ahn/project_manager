//! 리뷰 상태와 라운드 검증 판정 결과를 정규 JSON 한 줄로 적는다 (`tools/twoway/gen_review_state_cases.py` 의
//! `state_record`·`rounds_record` 와 같은 꼴).
//!
//! 대조 장치용 실행 파일(`main.rs`)과 Python 결과 비교 시험(`tests/review_state_parity.rs`)이 이 파일 하나를 함께 쓴다.
//! 묶음: `tests`·`branch`·`real`(입력 `[이름, 명세 글, [[순번, 역할, 글, 대기], …]]`), `rounds`(입력
//! `[[[이름, "file" 또는 "dir", 글], …] 또는 null]`).

use pm_core::review::{Disposition, Finding, ReviewError, REVIEW_ROLES};
use pm_core::review_state::{
    collect_review_finding_declarations, parse_pm_review_accepted, pm_verified_evidence_problem,
    render_pm_review_summary, review_completion_problem, review_residual,
};
use pm_core::round_form::text_is_pending;
use pm_core::round_rules::{round_problems, Round};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};

/// 기록 묶음 이름 전부.
pub const GROUPS: [&str; 4] = ["tests", "branch", "rounds", "real"];
/// pm-verified 증거 칸의 하한(리뷰 역할마다).
const EVIDENCE_FLOORS: [Option<usize>; 3] = [None, Some(0), Some(1)];
/// 리뷰 역할이 아닌 증거 칸(오류 글).
const NON_REVIEW_EVIDENCE: (&str, Option<usize>) = ("developer", Some(0));
/// 점 접두 항목은 라운드가 아니다(`round_problems` 의 입력 조건, 폴더 읽기 `stores` 가 뺀다).
const TEMPORARY_PREFIX: char = '.';

/// 기록 값 — Python `json.dumps(..., ensure_ascii=False, separators=(",", ":"))` 와 같은 글로 적는다.
enum J {
    Null,
    Bool(bool),
    Int(i128),
    Str(String),
    List(Vec<J>),
    Obj(Vec<(&'static str, J)>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => (if *b { "true" } else { "false" }).into(),
            J::Int(i) => i.to_string(),
            J::Str(s) => dumps_str(s),
            J::List(items) => format!("[{}]", items.iter().map(J::dump).collect::<Vec<_>>().join(",")),
            J::Obj(members) => format!(
                "{{{}}}",
                members.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), v.dump())).collect::<Vec<_>>().join(",")
            ),
        }
    }
}

fn s(text: &str) -> J {
    J::Str(text.to_string())
}

fn opt_str(text: Option<&str>) -> J {
    text.map_or(J::Null, s)
}

fn int(value: u64) -> J {
    J::Int(value.into())
}

/// Python 의 `PMReviewError` 기록 `["err", 코드, 글, [[역할, 순번], …]]`.
fn error_record(error: &ReviewError) -> J {
    let channels = error.channels.iter().map(|(role, ordinal)| J::List(vec![s(role), int(*ordinal)])).collect();
    J::List(vec![s("err"), s(error.code.as_str()), s(&error.message), J::List(channels)])
}

/// Python 이 던지지 않는 자리의 Rust Err(깊이 초과). Python 기록과 달라 대조에서 드러난다.
fn rust_error_record(error: &ReviewError) -> J {
    J::List(vec![s("rust-err"), s(error.code.as_str()), s(&error.message)])
}

fn guard<T>(result: Result<T, ReviewError>, record: impl FnOnce(T) -> J) -> J {
    match result {
        Ok(value) => J::List(vec![s("ok"), record(value)]),
        Err(error) => error_record(&error),
    }
}

fn finding_record(f: &Finding) -> J {
    let contract = f.fix_contract.as_ref().map_or(J::Null, |fields| {
        J::List(fields.iter().map(|(key, value)| J::List(vec![s(key), s(value)])).collect())
    });
    J::List(vec![
        s(&f.id),
        s(&f.classification),
        s(&f.authority),
        s(&f.evidence),
        s(&f.recommendation),
        J::Bool(f.design_change),
        int(f.reviewer_ordinal),
        s(&f.severity),
        s(&f.reviewer_role),
        contract,
    ])
}

fn disposition_record(d: &Disposition) -> J {
    J::List(vec![
        s(&d.id),
        s(&d.decision),
        s(&d.reason),
        s(&d.scope),
        s(&d.prerequisite),
        int(d.reviewer_ordinal),
        s(&d.reviewer_role),
    ])
}

/// 기록 칸 순서: summary, accepted, declared(리뷰 역할 차례), residual, completion, evidence.
fn state_record(ticket_text: &str, rounds: &[Round]) -> J {
    let summary = render_pm_review_summary(ticket_text, rounds).map_or_else(|e| rust_error_record(&e), |text| s(&text));
    let accepted = match parse_pm_review_accepted(ticket_text, rounds) {
        Ok(accepted) => J::List(vec![
            s("ok"),
            J::List(
                accepted.accepted.iter().map(|(f, d)| J::List(vec![finding_record(f), disposition_record(d)])).collect(),
            ),
            J::Bool(accepted.finding_zero),
            J::List(accepted.confirmation_cursor.iter().map(|(id, cursor)| J::List(vec![s(id), int(*cursor)])).collect()),
        ]),
        Err(error) => error_record(&error),
    };
    let declared = REVIEW_ROLES
        .iter()
        .map(|role| guard(collect_review_finding_declarations(role, rounds), |ids| J::List(ids.iter().map(|id| s(id)).collect())))
        .collect();
    let residual = match review_residual(rounds) {
        Ok(None) => J::Null,
        Ok(Some(residual)) => J::List(vec![
            int(residual.ordinal),
            residual.must_fix.map_or(J::Null, |count| int(count as u64)),
            opt_str(residual.diagnostic.as_deref()),
        ]),
        Err(error) => rust_error_record(&error),
    };
    let completion =
        review_completion_problem(ticket_text, rounds).map_or_else(|e| rust_error_record(&e), |text| opt_str(text.as_deref()));
    let mut cells: Vec<(&str, Option<usize>)> =
        REVIEW_ROLES.iter().flat_map(|role| EVIDENCE_FLOORS.iter().map(move |floor| (*role, *floor))).collect();
    cells.push(NON_REVIEW_EVIDENCE);
    let evidence = cells
        .into_iter()
        .map(|(role, floor)| guard(pm_verified_evidence_problem(ticket_text, rounds, role, floor), |text| opt_str(text.as_deref())))
        .collect();
    J::Obj(vec![
        ("summary", summary),
        ("accepted", accepted),
        ("declared", J::List(declared)),
        ("residual", residual),
        ("completion", completion),
        ("evidence", J::List(evidence)),
    ])
}

fn input_str(value: &JValue) -> Result<&str, String> {
    value.as_str().ok_or_else(|| format!("입력 칸이 글이 아니다: {value:?}"))
}

fn input_rounds(value: &JValue) -> Result<Vec<Round>, String> {
    let JValue::Arr(rows) = value else { return Err(format!("라운드 칸이 목록이 아니다: {value:?}")) };
    rows.iter()
        .map(|row| match row {
            JValue::Arr(fields) => match fields.as_slice() {
                [JValue::Int(ordinal), JValue::Str(role), JValue::Str(text), JValue::Bool(pending)] => {
                    let ordinal = u64::try_from(*ordinal).map_err(|_| format!("순번이 u64 범위 밖이다: {ordinal}"))?;
                    Ok(Round {
                        ordinal,
                        role: role.clone(),
                        file_name: format!("{ordinal:02}-{role}.md"),
                        text: text.clone(),
                        pending: *pending,
                    })
                }
                _ => Err(format!("라운드 행 꼴이 다르다: {row:?}")),
            },
            other => Err(format!("라운드 행이 목록이 아니다: {other:?}")),
        })
        .collect()
}

/// `rounds` 묶음: 폴더 항목으로 `round_problems` 를 돌린 `[[코드, 글], …]`.
fn rounds_record(entries: &JValue) -> Result<J, String> {
    let mut items: Vec<(String, bool, String)> = Vec::new();
    match entries {
        JValue::Null => {}
        JValue::Arr(rows) => {
            for row in rows {
                let JValue::Arr(fields) = row else { return Err(format!("항목이 목록이 아니다: {row:?}")) };
                let [JValue::Str(name), JValue::Str(kind), JValue::Str(text)] = fields.as_slice() else {
                    return Err(format!("항목 꼴이 다르다: {row:?}"));
                };
                if !name.starts_with(TEMPORARY_PREFIX) {
                    items.push((name.clone(), kind == "file", text.clone()));
                }
            }
        }
        other => return Err(format!("rounds 입력이 목록·null 이 아니다: {other:?}")),
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<(String, bool)> = items.iter().map(|(name, is_file, _)| (name.clone(), *is_file)).collect();
    let problems = round_problems(&entries, |name, role| {
        let (_, _, text) = items.iter().find(|(entry, _, _)| entry == name).expect("판정이 받은 이름은 항목이다");
        text_is_pending(role, text).map_err(|e| e.to_string())
    })?;
    Ok(J::List(problems.iter().map(|problem| J::List(vec![s(problem.code), s(&problem.detail)])).collect()))
}

/// 묶음 이름과 입력 JSON 글로 기록 JSON 글을 만든다. 모르는 묶음·입력 꼴 오류는 Err.
pub fn record_for(group: &str, input_json: &str) -> Result<String, String> {
    let JValue::Arr(args) = loads(input_json).map_err(|e| format!("입력 JSON: {e}"))? else {
        return Err("입력은 JSON 목록이어야 한다".into());
    };
    let record = match (group, args.as_slice()) {
        ("tests" | "branch" | "real", [_name, ticket_text, rounds]) => state_record(input_str(ticket_text)?, &input_rounds(rounds)?),
        ("rounds", [entries]) => rounds_record(entries)?,
        _ if !GROUPS.contains(&group) => return Err(format!("모르는 묶음: {group}")),
        _ => return Err(format!("{group} 묶음의 입력 꼴이 다르다: {input_json}")),
    };
    Ok(record.dump())
}

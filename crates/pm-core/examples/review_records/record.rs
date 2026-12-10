//! 리뷰 기록 해석 결과를 정규 JSON 한 줄로 적는다 (`tools/twoway/gen_review_cases.py` 의 `record` 와 같은 꼴).
//!
//! 대조 장치용 실행 파일(`main.rs`)과 Python 결과 비교 시험(`tests/review_parity.rs`)이 이 파일 하나를 함께 쓴다.
//! 기록 꼴은 설계 라운드 "대조 기록 꼴" 절이다. 묶음: `json`·`form`·`marker`·`verdict`·`real`(글 하나),
//! `verify_row`(verify 행 하나), `expected_match`(기대값과 출력).

use pm_core::review::{
    disposition_payload_keys, disposition_role, exact_keys, expected_match, json_blocks, parse_confirmation,
    parse_disposition, parse_finding, parse_machine_confirmation_row, parse_verify_row, refused_marker_present,
    requote_verify_placeholder, verify_row_is_unfilled, version, Block, ReviewError, INTERNAL_REVIEW_ROLE,
    PM_REVIEW_BLOCK, PM_REVIEW_CONFIRMATION_BLOCK, PM_REVIEW_DISPOSITION_BLOCK, PM_REVIEW_DISPOSITION_PAYLOAD_KEYS,
    PM_REVIEW_DISPOSITION_VERSION, PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS, PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS,
    PM_REVIEW_MACHINE_CONFIRMATION_VERSION, PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_SUPPORTED_VERSIONS, PM_REVIEW_VERIFY_BLOCK,
    PM_REVIEW_VERIFY_PAYLOAD_KEYS, PM_REVIEW_VERIFY_VERSION, PM_REVIEW_VERSION, REVIEW_ROLES,
};
use pm_core::review_verdict::{
    block_assessment, extract_must_fix_items, reply_assessment, reply_outcome, round_verdict, verdict_kind, verdict_words,
    ReplyAssessment, ReplyDiagnostic, ReplyOutcome,
};
use pm_pycompat::pyjson::{dumps_str, loads, loads_rejecting_duplicates, JValue};
use pm_pycompat::pyyaml::py_float_repr;

/// 기록 묶음 이름 전부.
pub const GROUPS: [&str; 7] = ["json", "form", "marker", "verdict", "verify_row", "expected_match", "real"];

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

fn strs(items: &[String]) -> J {
    J::List(items.iter().map(|item| s(item)).collect())
}

fn opt_strs(items: &Option<Vec<String>>) -> J {
    items.as_ref().map_or(J::Null, |items| strs(items))
}

fn ordinal(value: u64) -> J {
    J::Int(value.into())
}

/// 읽은 JSON 값의 `json.dumps` 표기(블록 값 칸).
fn json_value_text(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(b) => (if *b { "true" } else { "false" }).into(),
        JValue::Int(i) => i.to_string(),
        JValue::BigInt(text) => text.clone(),
        JValue::Float(f) if f.is_nan() => "NaN".into(),
        JValue::Float(f) if f.is_infinite() => (if *f > 0.0 { "Infinity" } else { "-Infinity" }).into(),
        JValue::Float(f) => py_float_repr(*f),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(json_value_text).collect::<Vec<_>>().join(",")),
        JValue::Obj(members) => format!(
            "{{{}}}",
            members.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), json_value_text(v))).collect::<Vec<_>>().join(",")
        ),
    }
}

fn error(e: &ReviewError) -> J {
    J::List(vec![s("err"), s(e.code.as_str()), s(&e.message)])
}

fn guard<T>(result: Result<T, ReviewError>, record: impl FnOnce(T) -> J) -> J {
    match result {
        Ok(value) => record(value),
        Err(e) => error(&e),
    }
}

fn keys_record(result: Result<(), ReviewError>) -> J {
    guard(result, |_| s("ok"))
}

/// 0 이상 u64 범위의 정수면 그 값, 아니면 0(기록 꼴의 블록 순번·라운드 칸).
fn ordinal_or_zero(value: Option<&JValue>) -> u64 {
    match value {
        Some(JValue::Int(i)) => u64::try_from(*i).unwrap_or(0),
        _ => 0,
    }
}

fn field<'a>(block: &'a Block, key: &str) -> Option<&'a JValue> {
    block.value.iter().find(|(name, _)| name == key).map(|(_, member)| member)
}

/// 목록 칸의 원소마다 행 기록. 목록이 아니면 null.
fn rows(value: Option<&JValue>, row: impl Fn(&JValue) -> J) -> J {
    match value {
        Some(JValue::Arr(items)) => J::List(items.iter().map(row).collect()),
        _ => J::Null,
    }
}

fn verify_record(item: &JValue) -> J {
    guard(parse_verify_row(item), |v| {
        J::List(vec![s("verify"), s(&v.id), J::Bool(v.machine_verifiable), s(&v.command), s(&v.expected), s(&v.before), s(&v.reason)])
    })
}

/// 블록 하나에 이 티켓이 옮긴 해석 함수를 모두 적용한 기록.
fn block_record(block: &Block, role: &str, round_ordinal: u64) -> J {
    let value = &block.value;
    let mut out: Vec<(&'static str, J)> = vec![("kind", s(&block.kind))];
    if block.kind == PM_REVIEW_BLOCK {
        let review_role = if REVIEW_ROLES.contains(&role) { role } else { INTERNAL_REVIEW_ROLE };
        out.push(("keys", keys_record(exact_keys(value, &PM_REVIEW_PAYLOAD_KEYS, PM_REVIEW_BLOCK))));
        let block_version = version(value, PM_REVIEW_BLOCK, &PM_REVIEW_SUPPORTED_VERSIONS);
        let row_version = *block_version.as_ref().unwrap_or(&PM_REVIEW_VERSION);
        out.push(("version", guard(block_version, J::Int)));
        out.push((
            "rows",
            rows(field(block, "findings"), |item| {
                guard(parse_finding(item, round_ordinal, review_role, row_version), |f| {
                    let contract = f.fix_contract.map_or(J::Null, |fields| {
                        J::List(fields.iter().map(|(k, v)| J::List(vec![s(k), s(v)])).collect())
                    });
                    J::List(vec![
                        s("finding"),
                        s(&f.id),
                        s(&f.classification),
                        s(&f.authority),
                        s(&f.evidence),
                        s(&f.recommendation),
                        J::Bool(f.design_change),
                        ordinal(f.reviewer_ordinal),
                        s(&f.severity),
                        s(&f.reviewer_role),
                        contract,
                    ])
                })
            }),
        ));
        out.push((
            "rows2",
            rows(field(block, "confirmations"), |item| {
                guard(parse_confirmation(item, round_ordinal, review_role), |c| {
                    J::List(vec![s("confirmation"), s(&c.id), s(&c.status), s(&c.evidence), ordinal(c.reviewer_ordinal), s(&c.reviewer_role)])
                })
            }),
        ));
    } else if block.kind == PM_REVIEW_VERIFY_BLOCK {
        out.push(("keys", keys_record(exact_keys(value, &PM_REVIEW_VERIFY_PAYLOAD_KEYS, PM_REVIEW_VERIFY_BLOCK))));
        out.push(("version", guard(version(value, PM_REVIEW_VERIFY_BLOCK, &[PM_REVIEW_VERIFY_VERSION]), J::Int)));
        out.push((
            "rows",
            rows(field(block, "verifications"), |item| {
                if verify_row_is_unfilled(item) {
                    J::List(vec![s("unfilled")])
                } else {
                    verify_record(item)
                }
            }),
        ));
    } else if block.kind == PM_REVIEW_DISPOSITION_BLOCK {
        let role_result = disposition_role(block);
        let disposition_channel = role_result.as_ref().map_or(INTERNAL_REVIEW_ROLE.to_string(), Clone::clone);
        out.push(("role", guard(role_result, |r| s(&r))));
        out.push(("version", guard(version(value, PM_REVIEW_DISPOSITION_BLOCK, &[PM_REVIEW_DISPOSITION_VERSION]), J::Int)));
        let base: &[&str] = if field(block, "finding_zero").is_some() {
            &PM_REVIEW_FINDING_ZERO_PAYLOAD_KEYS
        } else {
            &PM_REVIEW_DISPOSITION_PAYLOAD_KEYS
        };
        out.push((
            "keys",
            keys_record(exact_keys(value, &disposition_payload_keys(block, base), PM_REVIEW_DISPOSITION_BLOCK)),
        ));
        let block_ordinal = ordinal_or_zero(field(block, "reviewer_ordinal"));
        out.push((
            "rows",
            rows(field(block, "dispositions"), |item| {
                guard(parse_disposition(item, block_ordinal, &disposition_channel), |d| {
                    J::List(vec![
                        s("disposition"),
                        s(&d.id),
                        s(&d.decision),
                        s(&d.reason),
                        s(&d.scope),
                        s(&d.prerequisite),
                        ordinal(d.reviewer_ordinal),
                        s(&d.reviewer_role),
                    ])
                })
            }),
        ));
    } else if block.kind == PM_REVIEW_CONFIRMATION_BLOCK {
        out.push((
            "keys",
            keys_record(exact_keys(value, &PM_REVIEW_MACHINE_CONFIRMATION_PAYLOAD_KEYS, PM_REVIEW_CONFIRMATION_BLOCK)),
        ));
        out.push((
            "version",
            guard(version(value, PM_REVIEW_CONFIRMATION_BLOCK, &[PM_REVIEW_MACHINE_CONFIRMATION_VERSION]), J::Int),
        ));
        let block_round = ordinal_or_zero(field(block, "round"));
        out.push((
            "rows",
            rows(field(block, "confirmations"), |item| {
                guard(parse_machine_confirmation_row(item, block_round), |m| {
                    J::List(vec![s("mconf"), s(&m.id), s(&m.status), s(&m.command), s(&m.observed), ordinal(m.round)])
                })
            }),
        ));
    }
    J::Obj(out)
}

/// 블록 읽기 기록과 읽은 블록.
fn scan(text: &str, with_values: bool) -> (J, Vec<Block>) {
    match json_blocks(text) {
        Err(e) => (error(&e), Vec::new()),
        Ok(blocks) => {
            let listed = blocks
                .iter()
                .map(|b| {
                    if with_values {
                        J::List(vec![s(&b.kind), s(&json_value_text(&JValue::Obj(b.value.clone())))])
                    } else {
                        s(&b.kind)
                    }
                })
                .collect();
            (J::List(vec![s("ok"), J::List(listed)]), blocks)
        }
    }
}

fn diagnostic_record(diagnostic: &Option<ReplyDiagnostic>) -> J {
    diagnostic.as_ref().map_or(J::Null, |d| J::List(vec![s(d.code.as_str()), s(&d.reason), s(&d.repair)]))
}

fn verdict_value(outcome: &ReplyOutcome) -> J {
    outcome.verdict.map_or(J::Null, |v| J::Int(v.into()))
}

fn assessment_record(assessment: &ReplyAssessment) -> J {
    J::List(vec![verdict_value(&assessment.outcome), opt_strs(&assessment.outcome.must_fix_items), diagnostic_record(&assessment.diagnostic)])
}

/// 글 하나의 기록. `json` 은 블록 값까지, `verdict` 는 판정까지, `real` 은 둘 다.
fn text_record(text: &str, role: &str, round_ordinal: u64, group: &str) -> J {
    let with_values = matches!(group, "json" | "real");
    let with_verdict = matches!(group, "verdict" | "real");
    let requoted = requote_verify_placeholder(text);
    let mut out: Vec<(&'static str, J)> =
        vec![("refused", J::Bool(refused_marker_present(text))), ("requoted", J::Bool(requoted != text))];
    let (scan_record, mut blocks) = scan(text, with_values);
    out.push(("scan", scan_record));
    if requoted != text {
        let (requoted_record, requoted_blocks) = scan(&requoted, with_values);
        out.push(("scan_rq", requoted_record));
        blocks = requoted_blocks;
    }
    out.push(("blocks", J::List(blocks.iter().map(|b| block_record(b, role, round_ordinal)).collect())));
    if !with_verdict {
        return J::Obj(out);
    }
    let words = verdict_words(text);
    out.push(("words", strs(&words)));
    out.push(("kinds", J::List(words.iter().map(|w| s(verdict_kind(w).as_str())).collect())));
    out.push(("items", opt_strs(&extract_must_fix_items(text))));
    // 산문 판정은 값(`reply_outcome`)과 진단(`reply_assessment`)을 따로 지나게 적는다.
    let reply = ReplyAssessment { outcome: reply_outcome(text), diagnostic: reply_assessment(text).diagnostic };
    out.push(("reply", assessment_record(&reply)));
    // 깊이 초과(Rust 판만 Err)는 손상 기록 꼴로 적는다. Python 기록과 달라 대조에서 다른 기록으로 드러난다.
    out.push(("block", guard(block_assessment(text), |a| assessment_record(&a))));
    let verdict = match round_verdict(text) {
        Ok(verdict) => verdict,
        Err(failure) => {
            out.push(("round", error(&failure)));
            return J::Obj(out);
        }
    };
    out.push((
        "round",
        J::List(vec![
            verdict_value(&verdict.outcome),
            opt_strs(&verdict.outcome.must_fix_items),
            diagnostic_record(&verdict.diagnostic),
            verdict.source.map_or(J::Null, |source| s(source.as_str())),
            verdict.conflict.map_or(J::Null, |pair| {
                J::List(pair.iter().map(|(source, value)| J::List(vec![s(source.as_str()), s(value)])).collect())
            }),
            verdict.note.map_or(J::Null, |note| s(&note)),
        ]),
    ));
    J::Obj(out)
}

fn input_str(value: &JValue) -> Result<&str, String> {
    value.as_str().ok_or_else(|| format!("입력 칸이 글이 아니다: {value:?}"))
}

fn input_ordinal(value: &JValue) -> Result<u64, String> {
    match value {
        JValue::Int(i) => u64::try_from(*i).map_err(|_| format!("순번이 u64 범위 밖이다: {i}")),
        other => Err(format!("순번이 정수가 아니다: {other:?}")),
    }
}

/// 묶음 이름과 입력 JSON 글로 기록 JSON 글을 만든다. 모르는 묶음·입력 꼴 오류는 Err.
pub fn record_for(group: &str, input_json: &str) -> Result<String, String> {
    let JValue::Arr(args) = loads(input_json).map_err(|e| format!("입력 JSON: {e}"))? else {
        return Err("입력은 JSON 목록이어야 한다".into());
    };
    let record = match (group, args.as_slice()) {
        ("json" | "form" | "marker" | "verdict", [text, role, round]) => {
            text_record(input_str(text)?, input_str(role)?, input_ordinal(round)?, group)
        }
        ("real", [_path, text, role, round]) => text_record(input_str(text)?, input_str(role)?, input_ordinal(round)?, group),
        ("verify_row", [row]) => {
            let row = loads_rejecting_duplicates(input_str(row)?).map_err(|e| format!("verify 행 JSON: {e}"))?;
            verify_record(&row)
        }
        ("expected_match", [expected, output]) => match expected_match(input_str(expected)?, input_str(output)?) {
            None => J::Null,
            Some((start, end)) => J::List(vec![J::Int(start as i128), J::Int(end as i128)]),
        },
        _ if !GROUPS.contains(&group) => return Err(format!("모르는 묶음: {group}")),
        _ => return Err(format!("{group} 묶음의 입력 꼴이 다르다: {input_json}")),
    };
    Ok(record.dump())
}

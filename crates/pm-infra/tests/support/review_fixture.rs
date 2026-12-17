// 리뷰 라운드·PM 판정·verify 선언 글을 만드는 시험 도우미(Python `tests/test_cluster_review_round.py` 의 `_reviewer_block`·
// `_disposition_block`·`_verify_block`·`_accepted_ticket`·`_pm_owned_ticket`·`_partially_confirmed_pm_owned_ticket` 꼴).
// pm-infra 단위 시험(`review_evidence`, `delegate_resolve`)과 pm-cli 명령 시험이 `#[path]` 로 함께 쓴다.

use pm_core::review::MachineConfirmation;
use pm_core::review_contract::render_pm_review_confirmation_section;
use pm_core::round_rules::Round;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};

pub const DAY: &str = "2026-12-10";
pub const PM_OWNED_SCOPE: &str = "pm-owned: ADR·current-truth·local 기록";
pub const PM_OWNED_EXPECTED: &str = "PM audit 완료 실값";

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn compact(value: &JValue) -> String {
    dumps(value, JsonLayout::Compact)
}

/// must-fix finding 하나(수정 계약의 명령은 리뷰어 몫이라 실행하지 않는다).
pub fn finding(id: &str) -> JValue {
    obj(vec![
        ("id", s(id)),
        ("class", s("implementation-defect")),
        ("severity", s("must-fix")),
        ("authority", s("티켓 §목표")),
        ("evidence", s(&format!("{id} 관측"))),
        ("recommendation", s(&format!("{id} 권고"))),
        (
            "fix_contract",
            obj(vec![
                ("location", s("src/example.py:1")),
                ("failure", s(&format!("{id} 관측"))),
                ("design", s(&format!("{id} 수정"))),
                ("test", s(&format!("{id} 회귀"))),
                ("command", s("git --version")),
                ("expected", s("git version")),
            ]),
        ),
        ("design_change", JValue::Bool(false)),
    ])
}

/// PM 소유로 닫는 finding(수정 위치가 PM 홈 기록).
pub fn pm_owned_finding(id: &str) -> JValue {
    let JValue::Obj(mut pairs) = finding(id) else { unreachable!() };
    for (key, value) in pairs.iter_mut() {
        if key == "fix_contract" {
            *value = obj(vec![
                ("location", s("/pm-home/.project_manager/.local/review_rounds.json")),
                ("failure", s("PM-owned current-truth 감사 미완")),
                ("design", s("PM이 같은 fix 단계에서 권위 문서와 local 기록을 일회 정리")),
                ("test", s("PM 홈 절대경로 audit 결과와 current-truth 정렬을 종결 기록한다")),
                ("command", s("git --version")),
                ("expected", s("0")),
            ]);
        }
    }
    JValue::Obj(pairs)
}

/// code-reviewer 라운드 본문.
pub fn reviewer_round_text(findings: &[JValue]) -> String {
    let payload = compact(&obj(vec![("version", JValue::Int(pm_core::review::PM_REVIEW_VERSION)), ("findings", JValue::Arr(findings.to_vec())), ("confirmations", JValue::Arr(vec![]))]));
    let ids: Vec<String> = findings.iter().map(|finding| match finding.get("id") {
        Some(JValue::Str(id)) => format!("- {id}"),
        _ => unreachable!(),
    }).collect();
    let mustfix = if ids.is_empty() { "- 없음".to_string() } else { ids.join("\n") };
    let verdict = if findings.is_empty() { "통과" } else { "반려" };
    format!(
        "## 리뷰 (code-reviewer · {DAY})\n\n## must-fix\n{mustfix}\n\n## 판정\n판정: {verdict} · finding {}건\n\n```pm-review-v1\n{payload}\n```\n",
        findings.len()
    )
}

/// PM 판정 행 하나.
pub fn decision(id: &str, verdict: &str, scope: Option<&str>) -> JValue {
    let default_scope = if verdict == "accepted" { format!("{id} 허용 범위") } else { String::new() };
    obj(vec![
        ("id", s(id)),
        ("decision", s(verdict)),
        ("reason", s(&format!("PM {verdict} 근거"))),
        ("scope", s(scope.unwrap_or(&default_scope))),
        ("prerequisite", s("")),
    ])
}

/// 명세 PM 영역의 판정 블록.
pub fn disposition_block(ordinal: i128, rows: Vec<JValue>) -> String {
    let payload = compact(&obj(vec![
        ("version", JValue::Int(1)),
        ("reviewer_role", s("code-reviewer")),
        ("reviewer_ordinal", JValue::Int(ordinal)),
        ("dispositions", JValue::Arr(rows)),
    ]));
    format!("```pm-review-disposition-v1\n{payload}\n```\n")
}

/// developer 라운드의 verify 행.
pub fn verify_row(id: &str, command: &str, expected: &str, machine_verifiable: bool, reason: &str) -> JValue {
    let before = if machine_verifiable { "옛 값" } else { "" };
    obj(vec![
        ("id", s(id)),
        ("machine_verifiable", JValue::Bool(machine_verifiable)),
        ("command", s(command)),
        ("expected", s(expected)),
        ("before", s(before)),
        ("reason", s(reason)),
    ])
}

/// developer 라운드 본문(verify 블록 포함).
pub fn developer_round_text(rows: Vec<JValue>) -> String {
    let payload = compact(&obj(vec![("version", JValue::Int(1)), ("verifications", JValue::Arr(rows))]));
    format!(
        "## 구현 보충 (developer · {DAY})\n\n## 변경 파일\n- `x.py`: fix\n\n## 신규 테스트\n- 1개\n\n## 회귀\n- 커맨드: `pytest`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n\n```pm-review-verify-v1\n{payload}\n```\n"
    )
}

pub fn round(ordinal: u64, role: &str, text: String) -> Round {
    Round { ordinal, role: role.to_string(), file_name: format!("{ordinal:02}-{role}.md"), text, pending: false }
}

/// 리뷰 라운드 1(F-001 accepted) + developer 라운드 2(verify 선언) — (명세 PM 영역 글, 라운드).
pub fn accepted_ticket(command: &str, expected: &str) -> (String, Vec<Round>) {
    let reviewer = round(1, "code-reviewer", reviewer_round_text(&[finding("F-001")]));
    let spec = disposition_block(1, vec![decision("F-001", "accepted", None)]);
    let developer = round(2, "developer", developer_round_text(vec![verify_row("F-001", command, expected, true, "")]));
    (spec, vec![reviewer, developer])
}

/// F-001 기계 확인만 먼저 기록되고 PM 소유 F-003 행이 빠진 재시도 입력.
pub fn partially_confirmed_pm_owned_ticket() -> (String, Vec<Round>) {
    let reviewer = round(1, "code-reviewer", reviewer_round_text(&[finding("F-001"), pm_owned_finding("F-003")]));
    let spec = disposition_block(1, vec![decision("F-001", "accepted", None), decision("F-003", "accepted", Some(PM_OWNED_SCOPE))]);
    let developer = round(
        2,
        "developer",
        developer_round_text(vec![verify_row("F-001", "echo hi", "hi", true, ""), verify_row("F-003", "", PM_OWNED_EXPECTED, false, "pm-owned")]),
    );
    let partial = render_pm_review_confirmation_section(&[(
        2,
        MachineConfirmation { id: "F-001".into(), status: "resolved".into(), command: "echo hi".into(), observed: "rc=0\nhi".into(), round: 2 },
    )]);
    (format!("{spec}\n{partial}"), vec![reviewer, developer])
}

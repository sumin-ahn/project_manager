//! 구성 탭의 글 줄 (`ConfigTab.tsx` 의 `SlotVerifyValue`·`PRESERVED_REASON_LABELS`·`unmergedText`, 슬롯 행 브랜치 줄)과
//! 구성 탭이 읽는 문서 칸. 시험 자료는 TypeScript 화면과 같은 파일을 읽는다.

use pm_manager_model::*;

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

fn effective(value: Option<&str>, source: Option<VerifySource>) -> VerifyEffective {
    VerifyEffective { value: value.map(str::to_string), source }
}

/// 슬롯 검증 칸 — 적용 값과 출처를 함께 말하고, 값이 없으면 "정하지 않음" 자리(None)다.
#[test]
fn slot_verify_text_names_value_and_source() {
    assert_eq!(slot_verify_text(&effective(Some("none"), Some(VerifySource::Slot))).as_deref(), Some("none (슬롯 값)"));
    assert_eq!(slot_verify_text(&effective(Some("command: make test"), Some(VerifySource::Repo))).as_deref(),
               Some("command: make test (저장소 값 물려받음)"));
    assert_eq!(slot_verify_text(&effective(Some("none"), None)).as_deref(), Some("none"));
    assert_eq!(slot_verify_text(&effective(None, None)), None);
}

/// 보존 사유는 사람 말로, 표에 없는 코드는 코드 그대로 보인다. 합쳐지지 않은 커밋은 센 수 또는 셀 수 없는 까닭이다.
#[test]
fn preserved_rows_say_reason_and_unmerged_count_or_why_not() {
    let document = fixture();
    let kept = &document.preserved_branches[0];
    assert_eq!((kept.name.as_str(), preserved_reason_label(&kept.reason).as_str()), ("app_6", "합쳐지지 않은 커밋 있음"));
    assert_eq!(unmerged_text(kept), "합쳐지지 않은 커밋 2개");
    let loose = &document.preserved_branches[1];
    assert_eq!(preserved_reason_label(&loose.reason), "부모 기록 없음");
    assert_eq!(unmerged_text(loose), "부모 기록 없음 · 판정 불가");
    let gone = PreservedBranchRow { parent: Some("master".to_string()), unmerged: None, ..loose.clone() };
    assert_eq!(unmerged_text(&gone), "부모 master 없음 · 판정 불가");
    assert_eq!(preserved_reason_label("merged-later"), "merged-later");
}

/// 슬롯 행 브랜치 줄 — 브랜치가 없으면 그렇다고 적고, HEAD 는 앞 8자다.
#[test]
fn slot_branch_line_is_branch_then_short_head() {
    let document = fixture();
    let slot = |name: &str| document.slots.iter().find(|row| row.slot == name).expect(name).clone();
    assert_eq!(slot_branch_line(&slot("work/app_2")), "app_2 @ea647d3c");
    assert_eq!(slot_branch_line(&slot("work/app_1")), "브랜치 없음 @ea647d3c");
    let bare = SlotRow { head: None, ..slot("work/app_1") };
    assert_eq!(slot_branch_line(&bare), "브랜치 없음");
}

/// 구성 탭이 읽는 칸이 문서에 있다. 출처 이름이 표(slot, repo)에 없으면 문서 읽기가 실패한다(빈 값으로 바꾸지 않는다).
#[test]
fn status_document_reads_config_fields_and_rejects_unknown_source() {
    let document = fixture();
    assert_eq!(document.harnesses, vec!["claude".to_string()]);
    let app = document.repos.iter().find(|row| row.repo == "app").expect("app");
    assert_eq!((app.git.as_deref(), app.base.as_deref(), app.protected.as_deref(), app.verify.as_deref()),
               (Some("/projects/remote/app.git"), Some("master"), None, None));
    assert_eq!(document.slots[0].verify_effective, effective(None, None));
    let mut value: serde_json::Value =
        serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json")).expect("시험 자료");
    value["slots"][0]["verify_effective"] = serde_json::json!({"value": "none", "source": "area"});
    let error = serde_json::from_value::<StatusDocument>(value).expect_err("표에 없는 출처");
    assert!(error.to_string().contains("unknown variant `area`"), "{error}");
}

/// 구성 탭이 읽는 칸은 값이 null 이어도 키는 늘 있다. 키가 빠진 문서는 None 으로 읽지 않고 실패한다.
#[test]
fn status_document_fails_when_a_config_key_is_missing() {
    let keys = [("/repos/0", "git"), ("/repos/0", "base"), ("/repos/0", "protected"), ("/repos/0", "verify"),
                ("/slots/0", "verify"), ("/slots/0/verify_effective", "value"), ("/slots/0/verify_effective", "source"),
                ("/preserved_branches/0", "parent"), ("/preserved_branches/0", "unmerged")];
    for (pointer, key) in keys {
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json")).expect("시험 자료");
        value.pointer_mut(pointer).and_then(|row| row.as_object_mut()).expect(pointer).remove(key)
            .unwrap_or_else(|| panic!("시험 자료에 {pointer}/{key} 키가 있다"));
        let error = serde_json::from_value::<StatusDocument>(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{pointer}/{key}: {error}");
    }
    // 값이 null 인 키는 그대로 None 으로 읽는다(시험 자료의 repos·slots 칸은 null 이다).
    assert_eq!(fixture().repos[1].protected, None);
}

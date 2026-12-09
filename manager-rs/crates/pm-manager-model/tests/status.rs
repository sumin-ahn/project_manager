//! `status.test.tsx`(10개)와 `SlotRemote.test.tsx`(5개)를 옮긴 시험과 뒤쪽 호출 이름·인자 시험 1개.
//! 시험 자료는 TypeScript 화면과 같은 파일을 읽는다.

use pm_manager_model::*;
use serde_json::json;

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

fn slot_of<'a>(document: &'a StatusDocument, name: &str) -> &'a SlotRow {
    document.slots.iter().find(|row| row.slot == name).expect(name)
}

fn task_of<'a>(document: &'a StatusDocument, name: &str) -> &'a TaskRow {
    document.tasks.iter().find(|row| row.name == name).expect(name)
}

// ── status.test.tsx: 상태 점 — 판정 순서(첫 일치가 이긴다) ──

#[test]
fn readonly_slot_is_blue_even_when_leased_without_session_and_closed() {
    let document = fixture();
    let readonly = slot_of(&document, "work/app_1");
    assert_eq!((readonly.state.as_str(), readonly.session.as_deref(), readonly.alive, readonly.role.as_str()),
               ("leased", None, false, "readonly"));
    assert_eq!(row_dot(readonly),
               DotVerdict { dot: Dot::Blue, label: "readonly".to_string(), actions: RowAction::Refresh });
}

#[test]
fn change_actions_come_from_the_same_rule_and_only_open_records_are_disabled() {
    let document = fixture();
    assert_eq!(row_dot(slot_of(&document, "work/app_3")).actions, RowAction::Change);
    assert_eq!(row_dot(slot_of(&document, "work/app_2")).actions, RowAction::Disabled);
    assert_eq!(row_dot(slot_of(&document, ".")).actions, RowAction::Disabled);
    assert_eq!(row_dot(slot_of(&document, "work/app_1")).actions, RowAction::Refresh);
    assert_eq!(row_dot(task_of(&document, "demo")).actions, RowAction::Change);
}

#[test]
fn idle_slot_is_gray_and_open_record_is_orange() {
    let document = fixture();
    assert_eq!(row_dot(slot_of(&document, "work/app_3")).dot, Dot::Gray);
    assert_eq!(row_dot(slot_of(&document, "work/app_2")).dot, Dot::Orange);
    assert_eq!(row_dot(slot_of(&document, ".")).dot, Dot::Orange);
}

#[test]
fn task_rows_follow_the_same_rules() {
    let document = fixture();
    assert_eq!(row_dot(task_of(&document, "demo")).dot, Dot::Gray);
    assert_eq!(row_dot(task_of(&document, "live")).dot, Dot::Orange);
}

#[test]
#[should_panic(expected = "상태 점 규칙")]
fn row_outside_the_rules_panics_instead_of_turning_gray() {
    row_dot(&json!({}));
}

// ── status.test.tsx: 프로젝트 목록 점 ──

#[test]
fn project_dot_is_orange_when_a_row_is_working() {
    let document = fixture();
    let rows: Vec<&dyn StatusRow> = document.slots.iter().map(|row| row as &dyn StatusRow).collect();
    assert_eq!(project_dot(&rows), Dot::Orange);
}

#[test]
fn project_dot_is_gray_without_open_records_and_ignores_readonly() {
    let document = fixture();
    assert_eq!(project_dot(&[slot_of(&document, "."), slot_of(&document, "work/app_1")]), Dot::Orange);
    assert_eq!(project_dot(&[slot_of(&document, "work/app_1"), slot_of(&document, "work/app_3")]), Dot::Gray);
}

// ── status.test.tsx: 버전 비교 ──

#[test]
fn versions_compare_as_three_numbers() {
    assert!(update_available(Some("v1.7.9"), Some("v1.7.13")));
    assert!(!update_available(Some("v1.7.13"), Some("v1.7.9")));
    assert!(!update_available(Some("v1.7.13"), Some("v1.7.13")));
}

#[test]
fn unknown_version_shows_no_update() {
    assert!(!update_available(None, Some("v2.0.0")));
    assert!(!update_available(Some("v1.7.13"), None));
}

// ── status.test.tsx: 슬롯 요약 ──

#[test]
fn slot_summary_is_one_compact_line() {
    assert_eq!(slot_summary(&fixture().slots), "2 작업 중 · 1 readonly · 2 아이들 · 1 닫힘");
}

// ── SlotRemote.test.tsx ──

fn row(patch: impl FnOnce(&mut SlotRow)) -> SlotRow {
    let mut row = SlotRow {
        slot: "work/app_1".to_string(), repo: "app".to_string(), state: "leased".to_string(),
        session: Some("main".to_string()), alive: true, role: "work".to_string(), task: Some("main".to_string()),
        branch: Some("task/x".to_string()), head: Some("0af3782a1111111111111111111111111111111".to_string()),
        parent: None, children: Vec::new(), stashes: 0, dirty: false, remote: None,
        verify: None, verify_effective: VerifyEffective { value: None, source: None },
    };
    patch(&mut row);
    row
}

fn parent() -> SlotParent {
    SlotParent { name: "main".to_string(), fork: "e4f2436f55d79f70147d19fd65187f88fd3650be".to_string(),
                 r#ref: Some("origin/main".to_string()), ahead: Some(3), behind: Some(0) }
}

#[test]
fn lineage_names_parent_fork_and_engine_counts() {
    assert_eq!(lineage_lines(&row(|row| row.parent = Some(parent()))), vec!["부모 main@e4f2436f · 3 커밋 앞"]);
    assert_eq!(lineage_lines(&row(|row| row.parent = Some(SlotParent { ahead: Some(0), behind: Some(2), ..parent() }))),
               vec!["부모 main@e4f2436f · 2 커밋 뒤"]);
}

#[test]
fn lineage_says_when_parent_branch_is_gone_or_unrecorded() {
    let gone = SlotParent { r#ref: None, ahead: None, behind: None, ..parent() };
    assert_eq!(lineage_lines(&row(|row| row.parent = Some(gone))), vec!["부모 main@e4f2436f · 부모 브랜치 없음"]);
    assert_eq!(lineage_lines(&row(|_| {})), vec!["부모 기록 없음"]);
    assert!(lineage_lines(&row(|row| row.branch = None)).is_empty());
}

#[test]
fn lineage_lists_children_and_stash_only_when_present() {
    let lines = lineage_lines(&row(|row| {
        row.parent = Some(parent());
        row.children = vec!["task/y".to_string(), "task/z".to_string()];
        row.stashes = 2;
    }));
    assert_eq!(lines, vec!["부모 main@e4f2436f · 3 커밋 앞", "자식 브랜치 task/y, task/z", "stash 2개"]);
}

#[test]
fn remote_lines_name_origin_and_tracking_branch() {
    let value = SlotRemote { url: "git@example.invalid:app.git".to_string(), upstream: None };
    assert_eq!(remote_lines(Some(&value), None), vec!["origin git@example.invalid:app.git", "추적 원격 브랜치 없음"]);
    let ahead = SlotUpstream { name: "origin/task/x".to_string(),
                               head: Some("0af3782a1111111111111111111111111111111".to_string()),
                               ahead: Some(1), behind: Some(0) };
    assert_eq!(remote_lines(Some(&SlotRemote { upstream: Some(ahead), ..value.clone() }), None)[1],
               "추적 원격 브랜치 origin/task/x@0af3782a · 1 커밋 앞");
    let gone = SlotUpstream { name: "origin/task/x".to_string(), head: None, ahead: None, behind: None };
    assert_eq!(remote_lines(Some(&SlotRemote { upstream: Some(gone), ..value }), None)[1],
               "추적 원격 브랜치 origin/task/x · 원격에 없음");
}

#[test]
fn remote_lines_say_before_lookup_or_failure_in_one_line() {
    assert_eq!(remote_lines(None, None), vec!["원격 확인 전"]);
    let failed = Entry {
        error: Some(BridgeError { kind: "timeout".to_string(), message: "git fetch origin 실패".to_string(),
                                  stderr: String::new(), rc: Some(1) }),
        ..Default::default()
    };
    assert_eq!(remote_lines(None, Some(&failed)), vec!["원격 확인 실패 — git fetch origin 실패"]);
}

// ── 뒤쪽 호출 이름과 인자 순서 (새 시험) ──

#[test]
fn calls_keep_names_and_argument_order() {
    let status = Call::Status { path: "/p".to_string(), with_board: true, with_adapters: false, with_remote: false };
    assert_eq!((status.name(), status.args()), ("status", json!(["/p", true, false, false])));
    assert_eq!((Call::ListProjects.name(), Call::ListProjects.args()), ("list_projects", json!([])));
    assert_eq!((Call::LatestTags.name(), Call::LatestTags.args()), ("latest_tags", json!([])));
}

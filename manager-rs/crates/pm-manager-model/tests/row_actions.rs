//! 행 동작의 판정과 문구 (`StatusRowActions.tsx` 의 `forceCloseNote`·`todoLine`) 와 `run` 호출 모양.

use pm_manager_model::{force_close_note, todo_line, BridgeError, Call, CommandResult, Reply, SlotRow, StatusDocument,
                       TaskTodo};

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

fn slot(name: &str) -> SlotRow {
    fixture().slots.into_iter().find(|row| row.slot == name).expect(name)
}

/// 2026-09-18T00:00:00Z (밀리초).
const NOW_MS: f64 = 1_789_689_600_000.0;

fn todo(created: &str) -> TaskTodo {
    TaskTodo { id: 7, text: "슬롯 쓰기 가드 실측".to_string(), created: created.to_string() }
}

/// StatusRowActions 6 (문구 부분) — 강제 닫기 문구는 stash 로 옮겨진다는 사실을 값으로 말한다.
#[test]
fn force_close_note_says_changes_move_to_stash() {
    let dirty = slot(".");
    assert!(dirty.dirty);
    let note = force_close_note(&dirty);
    assert!(note.contains("stash 로 옮겨진다") && !note.contains("변경은 그대로 남는다"), "{note}");
    assert!(note.contains("이 슬롯에는 커밋하지 않은 변경이 있다"));
    let clean = SlotRow { dirty: false, ..dirty };
    let note = force_close_note(&clean);
    assert!(note.contains("stash 로 옮겨진다") && !note.contains("그대로 남는다"), "{note}");
}

/// todo 한 줄 — ID·내용·등록일·묵은 날 수 (엔진 `format_todo_line` 과 같은 꼴).
#[test]
fn todo_line_shows_id_text_date_and_days() {
    assert_eq!(todo_line(&todo("2026-09-16T00:00:00+00:00"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-09-16 · 2일째)");
    assert_eq!(todo_line(&todo("2026-09-17T09:00:00+09:00"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-09-17 · 1일째)");
    assert_eq!(todo_line(&todo("2026-09-17T00:00:00.5Z"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-09-17 · 0일째)");
}

/// 등록일이 없으면 그렇다고 적고, 읽지 못하는 시각이면 나이를 지어내지 않고 등록일만 적는다.
#[test]
fn todo_line_without_created_or_unreadable_created() {
    assert_eq!(todo_line(&todo(""), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록일 없음)");
    assert_eq!(todo_line(&todo("2026-09-16 아침"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-09-16)");
    assert_eq!(todo_line(&todo("2026-13-16T00:00:00+00:00"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-13-16)");
}

/// 등록 시각이 지금보다 뒤여도 0일째다.
#[test]
fn todo_line_age_never_goes_below_zero() {
    assert_eq!(todo_line(&todo("2026-09-20T00:00:00+00:00"), NOW_MS), "#7 슬롯 쓰기 가드 실측 (등록 2026-09-20 · 0일째)");
}

/// `run` 호출은 이름 run, 인자 [path, argv] 다.
#[test]
fn run_call_sends_path_then_argv() {
    let call = Call::Run { path: "/p".to_string(), argv: vec!["task".to_string(), "end".to_string(), "t1".to_string()] };
    assert_eq!(call.name(), "run");
    assert_eq!(call.args(), serde_json::json!(["/p", ["task", "end", "t1"]]));
}

/// `run` 응답은 사본 명령의 산출이거나 뒤쪽 오류다.
#[test]
fn run_reply_reads_result_or_bridge_error() {
    let result: Reply<CommandResult> = serde_json::from_str(r#"{"rc": 1, "stdout": "", "stderr": "거부"}"#).expect("산출");
    assert_eq!(result.into_result(), Ok(CommandResult { rc: 1, stdout: String::new(), stderr: "거부".to_string() }));
    let refused: Reply<CommandResult> = serde_json::from_str(
        r#"{"error": {"kind": "not-allowed", "message": "부르지 않았다", "stderr": "", "rc": 2}}"#).expect("오류");
    assert_eq!(refused.into_result(), Err(BridgeError { kind: "not-allowed".to_string(), message: "부르지 않았다".to_string(),
                                                       stderr: String::new(), rc: Some(2) }));
}

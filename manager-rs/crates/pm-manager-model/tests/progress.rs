//! 일의 진행을 읽고 나누기. 시험 자료의 칸은 엔진의 시험(`session_state.rs`)이 실제 출력과 견준다.

use pm_manager_model::*;
use serde_json::Value;

fn base() -> Value {
    serde_json::from_str(include_str!("fixtures/session-list.sample.json")).expect("시험 자료 session-list.sample.json")
}

/// 받은 글과 차례를 바꾸지 않는다. 칸이 빠지거나 모르는 값이 오면 읽지 않는다.
#[test]
fn progress_is_read_as_the_engine_wrote_it() {
    let document: SessionsDocument = serde_json::from_value(base()).expect("목록");
    let mut progress = document.progress;
    let ids = |works: Vec<&WorkLine>| works.iter().map(|work| work.id.clone()).collect::<Vec<_>>();
    let (begun, waiting) = progress.split();
    assert_eq!((ids(begun), ids(waiting)), (vec!["C-refund".into(), "C-coupon".into(), "C-pay".into(), "release-shop-v2.0.0".into()], vec!["C-later".to_string()]));
    assert_eq!((progress.works[0].turn, progress.works[1].steps[1].state, progress.works[1].steps[0].state), (Turn::User, StepState::Now, StepState::None));
    assert!(progress.several_tasks());
    progress.works.retain(|work| work.task == "demo");
    assert!(!progress.several_tasks());
    progress.works.clear();
    assert!(!progress.several_tasks());

    let places = [("", "todo"), ("", "works"), ("", "notes"), ("/todo/0", "session"), ("/todo/0", "title"), ("/todo/0", "text"), ("/todo/0", "command"), ("/works/0", "task"), ("/works/0", "id"),
                  ("/works/0", "title"), ("/works/0", "tickets"), ("/works/0", "steps"), ("/works/0", "begun"), ("/works/0", "turn"), ("/works/0", "now"), ("/works/0/steps/0", "state"),
                  ("/works/0/steps/0", "text"), ("/works/0/tickets/0", "id"), ("/works/0/tickets/0", "title"), ("/works/0/tickets/0", "text")];
    for (at, key) in places {
        let mut value = base();
        value.pointer_mut(&format!("/progress{at}")).and_then(Value::as_object_mut).expect(at).remove(key).expect(key);
        let error = serde_json::from_value::<SessionsDocument>(value).expect_err(key).to_string();
        assert!(error.contains(&format!("missing field `{key}`")), "{at} {key}: {error}");
    }
    let mut missing = base();
    missing.as_object_mut().expect("목록").remove("progress");
    assert!(serde_json::from_value::<SessionsDocument>(missing).is_err());
    for at in ["/progress/works/0/turn", "/progress/works/0/steps/0/state"] {
        let mut value = base();
        *value.pointer_mut(at).expect(at) = "sleeping".into();
        assert!(serde_json::from_value::<SessionsDocument>(value).is_err(), "{at}");
    }
}

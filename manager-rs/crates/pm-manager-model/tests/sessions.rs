//! 세션 표의 차례와 색, 끝내기 전의 판정, 목록 합치기. 시험 자료의 칸은 엔진의 시험(`session_state.rs`)이 실제 출력과 견준다.

use pm_manager_model::*;

fn document() -> SessionsDocument {
    serde_json::from_str(include_str!("fixtures/session-list.sample.json")).expect("시험 자료 session-list.sample.json")
}

fn row(name: &str) -> SessionRow {
    document().sessions.into_iter().find(|row| row.name == name).unwrap_or_else(|| panic!("{name}"))
}

/// 확인할 것이 앞이고 나머지는 등록 차례다. 다른 task 와 프로젝트의 세션은 들지 않는다.
#[test]
fn rows_to_check_come_first_and_the_rest_keep_their_order() {
    let mut document = document();
    document.sessions[3].attention = Some("까닭".into());
    let rows = sessions_of(&document, "demo");
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [4, 1, 2, 3, 6]);
    assert_eq!(rows.iter().map(session_dot).collect::<Vec<_>>(), [Dot::Red, Dot::Orange, Dot::Gray, Dot::Orange, Dot::Gray]);
    assert_eq!(sessions_of(&document, "").iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["code-reviewer"]);
    assert_eq!(Dot::Red.name(), "red");
    assert_eq!(["demo", "live", "", "none"].map(|task| attention_count(&document, task)), [1, 1, 1, 0]);
}

#[test]
fn the_note_says_what_ending_does() {
    assert_eq!(end_note(&row("developer-order")),
               "맡은 일: T-0012 구현 (65분). 끝내면 이 일은 취소되고, 고치던 변경은 슬롯에 남는다. 지금 일하는 중이다.");
    assert_eq!(end_note(&row("developer-order-hard")), "맡은 일이 없다.");
    assert_eq!(end_note(&row("researcher")), "맡은 일이 없다. 창은 끄지 않는다.");
    assert_eq!((row("developer-order").running.text(), row("researcher").running.text()), ("claude sonnet high".to_string(), "claude opus".to_string()));
}

/// 사람이 본 것과 같거나 줄어들었으면 끝내고, 보지 못한 것이 있으면 다시 묻는다.
#[test]
fn ending_stops_at_what_the_person_did_not_see() {
    let shown = row("developer-order");
    let step = |change: &dyn Fn(&mut SessionRow)| {
        let mut now = shown.clone();
        change(&mut now);
        match end_step(&shown, &[row("pm"), now]) {
            EndStep::Gone => "없음",
            EndStep::Changed(_) => "다시",
            EndStep::Go(_) => "끝냄",
        }
    };
    let new_work = SessionWork { target: "T-0013".into(), role: "developer".into(), since: "2026-12-25T12:47:00+09:00".into(), text: "T-0013 구현 (0분)".into() };
    assert_eq!(step(&|_| {}), "끝냄");
    assert_eq!(step(&|row| row.work[0].text = "T-0012 구현 (66분)".into()), "끝냄", "분만 바뀌었다");
    assert_eq!(step(&|row| row.state = SessionState::Idle), "끝냄");
    assert_eq!(step(&|row| row.work.push(new_work.clone())), "다시");
    assert_eq!(step(&|row| row.work = vec![new_work.clone()]), "다시");
    assert_eq!(step(&|row| row.work[0].since = "2026-12-25T12:47:00+09:00".into()), "다시", "같은 티켓을 다시 맡았다");
    assert_eq!(step(&|row| row.name = "developer-cart".into()), "다시");
    assert_eq!(step(&|row| row.id = 30), "없음");
    let idle = row("developer-order-hard");
    let started = SessionRow { state: SessionState::Working, ..idle.clone() };
    assert_eq!(end_step(&idle, &[started.clone()]), EndStep::Changed(started));
    // 본 일이 그 사이 끝났으면 강제하지 않는다.
    let finished = SessionRow { work: Vec::new(), ..shown.clone() };
    assert_eq!(end_step(&shown, &[finished.clone()]), EndStep::Go(finished.clone()));
    assert_eq!(end_argv(&finished, false).join(" "), "session end developer-order --task demo");
    assert_eq!(end_argv(&shown, false).join(" "), "session end developer-order --task demo --force");
    let reviewer = row("code-reviewer");
    assert_eq!(end_argv(&reviewer, false).join(" "), "session end code-reviewer --force");
    assert_eq!(end_argv(&SessionRow { work: Vec::new(), ..reviewer }, false).join(" "), "session end code-reviewer");
    assert_eq!(end_argv(&finished, true).last().map(String::as_str), Some("--force"));
}

/// 실패는 마지막 목록 옆에 까닭을 붙이고, 쓰기가 도는 동안의 거절은 말하지 않는다. 다음 성공이 까닭을 지운다.
#[test]
fn a_failed_read_keeps_the_last_list() {
    let failure = |kind: ErrorKind| BridgeError { kind: kind.as_str().into(), message: "까닭".into(), stderr: String::new(), rc: None };
    let last = merged_sessions(&SessionsEntry::default(), Ok(document()));
    let failed = merged_sessions(&last, Err(failure(ErrorKind::Timeout)));
    assert!(failed.document == last.document && failed.error.is_some());
    assert_eq!(merged_sessions(&failed, Err(failure(ErrorKind::NotAllowed))), failed);
    assert_eq!(merged_sessions(&failed, Ok(document())), last);
}

/// 엔진이 늘 싣는 칸이 빠지거나 모르는 상태가 오면 읽지 않는다.
#[test]
fn a_missing_field_or_an_unknown_state_is_not_read() {
    let base: serde_json::Value = serde_json::from_str(include_str!("fixtures/session-list.sample.json")).expect("시험 자료");
    for key in ["id", "task", "name", "is_pm", "opened_by", "state", "state_text", "state_reason", "running", "configured", "differs", "full_pct",
                "moved", "work", "editing", "attention", "open_command"] {
        let mut value = base.clone();
        value["sessions"][0].as_object_mut().expect("줄").remove(key).expect(key);
        let error = serde_json::from_value::<SessionsDocument>(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{key}: {error}");
    }
    let mut unknown = base.clone();
    unknown["sessions"][0]["state"] = "sleeping".into();
    assert!(serde_json::from_value::<SessionsDocument>(unknown).is_err());
}

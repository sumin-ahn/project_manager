//! 요청 이름·인자에서 `Call` 읽기(`Call::from_request`)와 오류 종류 이름. 뒤쪽이 요청을 읽는 자리라 받아들일 꼴과 막을 꼴을 함께 본다.

use pm_manager_model::*;
use serde_json::{json, Value};
use std::collections::HashSet;

fn every_call() -> Vec<Call> {
    let mut updates = Edits::default();
    updates.set("delegate.model", Some("opus".to_string()));
    updates.set("ctx.compact_at_pct", None);
    vec![
        Call::ListProjects,
        Call::Status { path: "/p".into(), with_board: true, with_adapters: false, with_remote: true },
        Call::Run { path: "/p".into(), argv: vec!["repo".into(), "list".into()] },
        Call::SessionList { path: "/p".into() },
        Call::TicketList { path: "/p".into(), ended: true },
        Call::TicketShow { path: "/p".into(), id: "T-0421".into(), links: false },
        Call::Preview { path: "/p".into(), argv: vec!["board".into(), "reid".into(), "T-0012=T-0112".into()] },
        Call::ConfKeys { path: "/p".into() },
        Call::ConfValues { path: "/p".into() },
        Call::ConfSave { path: "/p".into(), updates },
        Call::ConfReset { path: "/p".into(), key: "delegate.model".into() },
        Call::DelegateModels { path: "/p".into(), harness: "claude".into() },
        Call::UpstreamSet { path: "/p".into(), value: "/up".into() },
        Call::UpdatePreview { path: "/p".into() },
        Call::UpdateApply { path: "/p".into() },
        Call::UpdateCheck { path: "/p".into() },
        Call::Adapters { path: "/p".into() },
        Call::AdapterAccept { path: "/p".into(), relpath: ".claude/settings.json".into() },
        Call::AdapterMatrix,
        Call::AddProject { path: "/p".into() },
        Call::RemoveProject { path: "/p".into() },
        Call::PickFolder,
        Call::ApplyDefaults,
        Call::ApplyNew(NewProject {
            dest: "/new".into(),
            harness: "claude".into(),
            name: "n".into(),
            prefix: "x".into(),
            area: "a".into(),
            owner: "o".into(),
            prefix_ack: "x".into(),
        }),
    ]
}

fn args_of(value: Value) -> Vec<Value> {
    value.as_array().expect("인자는 배열이다").clone()
}

#[test]
fn every_call_comes_back_from_its_own_name_and_args() {
    for call in every_call() {
        let args = args_of(call.args());
        assert_eq!(Call::from_request(call.name(), &args), Ok(call.clone()), "{}", call.name());
    }
}

#[test]
fn the_names_are_all_different() {
    let calls = every_call();
    let names: HashSet<&str> = calls.iter().map(Call::name).collect();
    assert_eq!(names.len(), calls.len());
    assert!(["session_list", "ticket_list", "ticket_show", "preview"].iter().all(|name| names.contains(name)), "{names:?}");
}

#[test]
fn a_name_the_screen_does_not_call_is_unknown() {
    for name in ["rename_preview", "upstream_show", "latest_tags", "nope", "_projects", "", "a/b", "LIST_PROJECTS", "ctx_capacity"] {
        assert_eq!(Call::from_request(name, &[]), Err(RequestShape::UnknownName), "{name:?}");
    }
}

#[test]
fn args_of_the_wrong_count_or_type_are_refused() {
    let wrong: Vec<(&str, Value)> = vec![
        ("list_projects", json!(["/p"])),
        ("pick_folder", json!([null])),
        ("add_project", json!([])),
        ("add_project", json!([7])),
        ("remove_project", json!(["/p", "/q"])),
        ("conf_keys", json!([{"path": "/p"}])),
        ("conf_values", json!([null])),
        ("update_preview", json!([])),
        ("update_apply", json!([true])),
        ("update_check", json!([])),
        ("update_check", json!(["/p", "/q"])),
        ("update_check", json!([null])),
        ("adapters", json!([["/p"]])),
        ("status", json!(["/p", "no", false, false])),
        ("status", json!(["/p"])),
        ("status", json!(["/p", false, false, false, false])),
        ("status", json!([1, false, false, false])),
        ("status", json!(["/p", 1, false, false])),
        ("run", json!(["/p", "status"])),
        ("run", json!(["/p", ["repo", 1]])),
        ("run", json!(["/p"])),
        ("session_list", json!([])),
        ("session_list", json!(["/p", "/q"])),
        ("ticket_list", json!(["/p"])),
        ("ticket_list", json!(["/p", "true"])),
        ("ticket_show", json!(["/p", "T-0421"])),
        ("ticket_show", json!(["/p", 421, false])),
        ("ticket_show", json!(["/p", "T-0421", false, 1])),
        ("preview", json!(["/p"])),
        ("preview", json!(["/p", "board reid"])),
        ("preview", json!(["/p", ["board", 1]])),
        ("conf_save", json!(["/p", {"k": 1}])),
        ("conf_save", json!(["/p", ["k"]])),
        ("conf_reset", json!(["/p"])),
        ("delegate_models", json!(["/p", null])),
        ("upstream_set", json!([1, "/up"])),
        ("adapter_accept", json!(["/p", "a", "b"])),
        ("apply_new", json!(["/new", "claude", "n", "x", "a", "o"])),
        ("apply_new", json!(["/new", "claude", "n", "x", "a", "o", "/up", "x"])),
        ("apply_new", json!(["/new", "claude", "n", "x", "a", "o", 1])),
    ];
    for (name, args) in wrong {
        assert_eq!(Call::from_request(name, &args_of(args.clone())), Err(RequestShape::WrongArgs), "{name} {args}");
    }
}

#[test]
fn conf_save_keeps_the_received_key_order_and_null_deletes() {
    let args = args_of(json!(["/p", {"b.key": "2", "a.key": null}]));
    let Ok(Call::ConfSave { updates, .. }) = Call::from_request("conf_save", &args) else {
        panic!("conf_save 를 읽지 못했다");
    };
    assert_eq!(updates.iter().collect::<Vec<_>>(), vec![("b.key", Some("2")), ("a.key", None)]);
}

#[test]
fn the_ten_error_kind_names_are_all_different() {
    let names: HashSet<&str> = ErrorKind::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(names.len(), 10);
    assert_eq!(ErrorKind::OldGeneration.as_str(), "old-generation");
    assert_eq!(ErrorKind::Engine.as_str(), "engine");
    assert_eq!(ErrorKind::Transport.as_str(), "transport");
}

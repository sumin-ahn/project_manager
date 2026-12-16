//! 새 프로젝트 대화의 호출(`apply_defaults`, `apply_new`)을 시험 서버와 가짜 pm 으로 본다. 관리자 옆 pm 은 시험 폴더 `manager/` 의
//! 가짜 pm 이고, 새 홈은 미리 만든 시험 홈이다(가짜 import 는 파일을 만들지 않는다). 두 단계는 같은 `--home` 이라 한 기록에 쌓인다.

mod common;

use common::*;
use pm_core::install_rules::REGISTERED_HARNESSES;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const UPSTREAM: &str = "https://e.invalid/releases";

/// 관리자 옆 pm 을 둔다(새 홈 시험 홈의 pm 과 같은 가짜).
fn place_manager_pm(root: &Path) {
    let pm = manager_pm(root);
    std::fs::create_dir_all(pm.parent().expect("폴더")).expect("manager 폴더");
    std::fs::hard_link(fake_pm(), &pm).expect("가짜 pm 하드 링크");
}

fn args(dest: &str, harness: &str, name: &str, prefix: &str, upstream: &str, prefix_ack: &str) -> Value {
    json!([dest, harness, name, prefix, "", "", upstream, prefix_ack])
}

fn registry_bytes(server: &TestServer) -> Option<Vec<u8>> {
    std::fs::read(server.registry()).ok()
}

/// 대화의 기본값은 등록 하네스 목록과 엔진의 릴리즈 받는 곳이다(git 0회).
#[test]
fn the_dialog_defaults_come_from_the_engine_constants() {
    let server = TestServer::start("defaults");
    assert_eq!(server.post("apply_defaults", json!([])), json!({"harnesses": REGISTERED_HARNESSES, "upstream": DEFAULT_RELEASE_BASE}));
}

/// import(관리자 옆 pm, 작업 폴더는 그 폴더) → init(새 홈 pm, 작업 폴더는 새 홈) → 등록 차례이고, 단계마다 엔진 원문이 실린다.
#[test]
fn apply_new_runs_import_then_init_then_register() {
    let server = TestServer::start("apply-ok");
    place_manager_pm(&server.root.0);
    let home = server.home("new home");
    home.script(json!({"import": {"stdout": "✓ 복사\n"}, "config init": {"stdout": "✓ init\n", "stderr": "주의\n"}}));
    let response = server.post("apply_new", args(&home.path(), "codex", "새 이름", "dm", UPSTREAM, "dm"));
    assert_eq!(response.to_string(), json!({"steps": [
        {"name": "import", "rc": 0, "stdout": "✓ 복사\n", "stderr": ""},
        {"name": "init", "rc": 0, "stdout": "✓ init\n", "stderr": "주의\n"},
        {"name": "register", "rc": 0, "stdout": format!("등록부에 추가: {}", home.path()), "stderr": ""},
    ], "ok": true, "path": home.path()}).to_string());
    let manager_folder = text(manager_pm(&server.root.0).parent().expect("폴더"));
    assert_eq!(home.calls(), vec![
        json!({"home": home.path(), "argv": ["import", format!("--new={}", home.path()), "--harness=codex", "--name=새 이름",
                                              "--fill=manual", format!("--upstream={UPSTREAM}")], "cwd": manager_folder}),
        json!({"home": home.path(), "argv": ["config", "init", "--prefix=dm", "--user-ack=dm"], "cwd": home.path()}),
    ]);
    assert_eq!(server.post("list_projects", json!([]))["projects"], json!([{"path": home.path(), "name": "new home"}]));
}

/// import 에 `--from` 은 없고 `--upstream=` 은 늘 있다. 이름이 비면 `--name` 이 없고, prefix 가 없으면 init 에 승인 값이 없다.
#[test]
fn the_import_command_always_carries_upstream_and_no_source() {
    let server = TestServer::start("apply-args");
    place_manager_pm(&server.root.0);
    let home = server.home("demo");
    home.script(json!({"": {}}));
    server.post("apply_new", json!([home.path(), "claude", "", "", "a b", "-o", "  ../up  ", "ignored"]));
    assert_eq!(home.argvs(), vec![
        vec!["import".to_string(), format!("--new={}", home.path()), "--harness=claude".into(), "--fill=manual".into(),
             "--upstream=../up".into()],
        vec!["config".to_string(), "init".into(), "--area=a b".into(), "--owner=-o".into()],
    ]);
    assert!(home.argvs().iter().flatten().all(|token| !token.starts_with("--from")));
}

/// 띄우기 전 거절 — 폴더 빔, 절대 경로 아님(E9), 승인 값 다름, upstream 빔, 관리자 옆 pm 없음. 엔진 기록 0, 등록부 바이트 그대로.
#[test]
fn every_refusal_before_spawning_leaves_no_call_and_the_registry_bytes() {
    let server = TestServer::start("apply-refused");
    let home = server.home("demo");
    home.script(json!({"": {}}));
    server.post("add_project", json!([home.path()]));
    let registry = registry_bytes(&server);
    let cases = [
        (args("  ", "claude", "", "", UPSTREAM, ""), "invalid-path", "적용할 폴더를 고르지 않았다.".to_string(), json!(2)),
        (args("rel/demo", "claude", "", "", UPSTREAM, ""), "invalid-path", "적용할 폴더는 절대 경로여야 한다: rel/demo".to_string(), json!(2)),
        (args(&home.path(), "claude", "", "dm", UPSTREAM, "DM"), "invalid-path",
         "prefix 승인 값이 다르다 — 확인 대화에서 'dm' 를 그대로 승인해야 한다 (받은 값: 'DM').".to_string(), json!(2)),
        (args(&home.path(), "claude", "", "", " \t", ""), "invalid-path",
         "upstream 이 비어 있다 — 이 값이 그 프로젝트의 갱신 경로다.".to_string(), json!(2)),
        (args(&home.path(), "claude", "", "", UPSTREAM, ""), "spawn",
         format!("관리자 옆에 pm 실행 파일이 없다: {}. pm config manager 로 띄운 관리자에서 새 프로젝트를 만든다.",
                 text(&manager_pm(&server.root.0))), Value::Null),
    ];
    for (request, kind, message, rc) in cases {
        let response = server.post("apply_new", request);
        assert_eq!(response, json!({"error": {"kind": kind, "message": message, "stderr": "", "rc": rc}}));
    }
    assert!(home.calls().is_empty());
    assert_eq!(registry_bytes(&server), registry);
}

/// `~` 로 시작하는 폴더는 HOME 아래로 풀린다.
#[test]
fn a_tilde_folder_is_resolved_under_home() {
    let server = TestServer::start("apply-tilde");
    place_manager_pm(&server.root.0);
    let home = server.home("tilde-home");
    home.script(json!({"": {}}));
    let response = server.post("apply_new", args("~/tilde-home", "claude", "", "", UPSTREAM, ""));
    assert_eq!(response["path"], json!(home.path()));
    assert_eq!(home.argvs()[0][1], format!("--new={}", home.path()));
}

/// import 가 0 이 아니면 init·등록이 없고, init 이 0 이 아니면 등록이 없다. 어느 쪽도 등록부 바이트는 그대로다.
#[test]
fn a_failed_apply_leaves_the_registry_untouched() {
    let server = TestServer::start("apply-failed");
    place_manager_pm(&server.root.0);
    let home = server.home("demo");
    home.script(json!({"import": {"rc": 1, "stderr": "[중단] 대상이 비어있지 않습니다\n"}}));
    let first = server.post("apply_new", args(&home.path(), "claude", "", "", UPSTREAM, ""));
    assert_eq!(first, json!({"steps": [{"name": "import", "rc": 1, "stdout": "", "stderr": "[중단] 대상이 비어있지 않습니다\n"}],
                             "ok": false, "path": null}));
    home.script(json!({"import": {}, "config init": {"rc": 2, "stderr": "usage\n"}}));
    let second = server.post("apply_new", args(&home.path(), "claude", "", "", UPSTREAM, ""));
    let names: Vec<&str> = second["steps"].as_array().expect("단계").iter().map(|step| step["name"].as_str().expect("이름")).collect();
    assert_eq!((names, second["ok"].clone(), second["path"].clone()), (vec!["import", "init"], json!(false), Value::Null));
    assert_eq!(registry_bytes(&server), None);
}

/// 등록부에 더하지 못하면 등록 단계가 rc 1 과 등록부 오류 글이고 결과는 실패다.
#[test]
fn a_registry_that_cannot_be_written_fails_the_register_step() {
    let server = TestServer::start("apply-register");
    place_manager_pm(&server.root.0);
    let home = server.home("demo");
    home.script(json!({"": {}}));
    std::fs::create_dir_all(server.registry()).expect("폴더인 등록부");
    let response = server.post("apply_new", args(&home.path(), "claude", "", "", UPSTREAM, ""));
    let register = &response["steps"][2];
    assert_eq!((register["name"].clone(), register["rc"].clone(), register["stdout"].clone()), (json!("register"), json!(1), json!("")));
    assert!(register["stderr"].as_str().expect("글").starts_with("등록부를 읽지 못했다: "), "{register}");
    assert_eq!((response["ok"].clone(), response["path"].clone()), (json!(false), Value::Null));
}

/// 단계가 상한을 넘기면 오류 값과 그때까지의 단계가 함께 오고 등록하지 않는다.
#[test]
fn a_timed_out_step_comes_back_with_the_steps_so_far() {
    let limits = pm_manager_backend::Limits { apply: Duration::from_secs(1), ..pm_manager_backend::Limits::DEFAULT };
    let server = TestServer::start_with("apply-timeout", limits, None);
    place_manager_pm(&server.root.0);
    let home = server.home("demo");
    home.script(json!({"import": {"stdout": "✓ 복사\n"}, "config init": {"stdout": "보드\n", "hold_ms": 20_000}}));
    let response = server.post("apply_new", args(&home.path(), "claude", "", "", UPSTREAM, ""));
    let keys: Vec<&String> = response.as_object().expect("객체").keys().collect();
    assert_eq!(keys, ["error", "steps"]);
    assert_eq!((response["error"]["kind"].clone(), response["error"]["stderr"].clone()), (json!("timeout"), json!("보드\n")));
    assert_eq!(response["steps"], json!([{"name": "import", "rc": 0, "stdout": "✓ 복사\n", "stderr": ""}]));
    assert_eq!(registry_bytes(&server), None);
}

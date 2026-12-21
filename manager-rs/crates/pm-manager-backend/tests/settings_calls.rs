//! 설정 탭의 엔진 호출(`conf_save`, `conf_reset`, `delegate_models`, `adapters`, `adapter_accept`, `adapter_matrix`, `upstream_set`)을
//! 시험 서버와 가짜 pm 으로 본다. 부른 argv·작업 폴더는 가짜 pm 기록으로 보고, 띄움 0 은 기록이 없음으로 본다. 엔진 문서의 내용(값
//! 검사, local.conf 쓰기, 수용의 백업)은 엔진 시험과 실제 pm 맞대기(`real_pm.rs`)가 본다.

mod common;

use common::*;
use serde_json::{json, Value};
use std::time::Duration;

const LIGHT_STATUS: &str = r#"{"schema":2,"conf":{"missing_required":[],"nonstandard":[{"key":"a.key"}]}}"#;

fn applied(changed: bool, lines: &[&str]) -> String {
    json!({"changed": changed, "applied": lines}).to_string()
}

/// 저장 한 번은 `config apply --json --set=…` 하나와 가벼운 현황 하나다. 응답의 `conf` 는 다시 읽은 현황의 것이다(요청 값이 아니다).
#[test]
fn a_save_runs_apply_once_and_answers_with_the_requeried_conf() {
    let server = TestServer::start("save-once");
    let home = server.home("demo");
    home.script(json!({"config apply": {"stdout": applied(true, &[".claude/settings.json: autoCompactEnabled"])},
                       "config status": {"stdout": LIGHT_STATUS}}));
    let response = server.post("conf_save", json!([home.path(), {"a.key": "1", "b.key": null}]));
    assert_eq!(response.to_string(), json!({"changed": true,
        "conf": {"missing_required": [], "nonstandard": [{"key": "a.key"}]},
        "applied": [".claude/settings.json: autoCompactEnabled"]}).to_string());
    assert_eq!(home.calls(), vec![
        json!({"home": home.path(), "argv": ["config", "apply", "--json", "--set=a.key=1", "--set=b.key="], "cwd": home.path()}),
        json!({"home": home.path(), "argv": ["config", "status", "--json"], "cwd": home.path()}),
    ]);
}

/// 같은 값을 다시 저장하면 엔진의 `changed` 거짓이 그대로 간다.
#[test]
fn saving_an_unchanged_value_reports_no_change() {
    let server = TestServer::start("save-unchanged");
    let home = server.home("demo");
    home.script(json!({"config apply": {"stdout": applied(false, &[])}, "config status": {"stdout": LIGHT_STATUS}}));
    let response = server.post("conf_save", json!([home.path(), {"a.key": "1"}]));
    assert_eq!((response["changed"].clone(), response["applied"].clone()), (json!(false), json!([])));
}

/// `-` 로 시작하는 키, 빈칸·따옴표·한글 값은 쪼개지거나 이어지지 않고 받은 차례로 한 토큰씩 닿는다(E3).
#[test]
fn keys_and_values_reach_the_engine_as_one_token_each_in_order() {
    let server = TestServer::start("save-tokens");
    let home = server.home("demo");
    home.script(json!({"config apply": {"stdout": applied(true, &[])}, "config status": {"stdout": LIGHT_STATUS}}));
    server.post("conf_save", json!([home.path(), {"z.key": "a b", "-x": "\"", "한.키": "값 하나", "e.key": ""}]));
    assert_eq!(home.argvs()[0], ["config", "apply", "--json", "--set=z.key=a b", "--set=-x=\"", "--set=한.키=값 하나", "--set=e.key="]);
}

/// `=` 든 키(D1)와 upstream 키(E1)는 띄우기 전에 거절하고 프로젝트 폴더는 그대로다.
#[test]
fn an_equals_key_or_the_upstream_key_never_reaches_the_engine() {
    let server = TestServer::start("save-refused");
    let home = server.home("demo");
    home.script(json!({"": {"stdout": applied(true, &[])}}));
    let before = home.snapshot();
    let equals = server.post("conf_save", json!([home.path(), {"ok.key": "1", "a=b": "c"}]));
    assert_eq!(equals, json!({"error": {"kind": "invalid-value", "message": "키 이름에 '=' 가 있어 저장하지 않았다: a=b",
                                        "stderr": "", "rc": 2}}));
    let upstream = server.post("conf_save", json!([home.path(), {"upstream.path": "../x"}]));
    assert_eq!(upstream, json!({"error": {"kind": "invalid-value",
        "message": "upstream.path 는 설정 저장으로 쓰지 않는다. upstream_set 으로 쓴다.", "stderr": "", "rc": 2}}));
    let reset = server.post("conf_reset", json!([home.path(), "a=b"]));
    assert_eq!(error_of(&reset).0, "invalid-value");
    assert!(home.calls().is_empty());
    assert_eq!(home.snapshot(), before);
}

/// 반영 전 거부(종료 3)만 `invalid-value` 이고 글은 표준 오류 전체(앞뒤 공백 뺌)다. 다시 읽지 않는다.
#[test]
fn an_apply_refusal_is_invalid_value_with_every_reason_line() {
    let server = TestServer::start("save-refusal");
    let home = server.home("demo");
    let stderr = "[중단] 반영 전 거부\n  - ctx.compact_at_pct: 범위 밖\n";
    home.script(json!({"config apply": {"rc": 3, "stderr": stderr}}));
    let response = server.post("conf_save", json!([home.path(), {"ctx.compact_at_pct": "200"}]));
    assert_eq!(response, json!({"error": {"kind": "invalid-value",
        "message": "[중단] 반영 전 거부\n  - ctx.compact_at_pct: 범위 밖", "stderr": stderr, "rc": 3}}));
    assert_eq!(home.calls().len(), 1);
}

/// 그 밖의 0 아닌 종료는 엔진 실패(`engine`, 첫 표준 오류 줄)다 — 먼저 갱신으로 바꾸지 않는다(D3).
#[test]
fn apply_crash_is_not_reported_as_invalid_value() {
    let server = TestServer::start("save-crash");
    let home = server.home("demo");
    home.script(json!({"config apply": {"rc": 1, "stderr": "[엔진 오류] OSError: x\n"}}));
    let response = server.post("conf_save", json!([home.path(), {"a.key": "1"}]));
    assert_eq!(response, json!({"error": {"kind": "engine", "message": "pm 이 종료 코드 1 로 끝났다: [엔진 오류] OSError: x",
                                          "stderr": "[엔진 오류] OSError: x\n", "rc": 1}}));
}

/// 종료 0 인데 JSON 이 아니거나 `{changed, applied}` 꼴이 아니면 `not-json` 이다(E12). 다시 읽지 않는다.
#[test]
fn an_apply_document_of_another_shape_is_not_json() {
    let server = TestServer::start("save-shape");
    let home = server.home("demo");
    for (stdout, message) in [
        ("done\n", "설정 반영 출력이 JSON 이 아니다 (expected value at line 1 column 1)"),
        ("[1]", "설정 반영 출력이 JSON 객체가 아니다"),
        (r#"{"changed":true}"#, "설정 반영 출력이 {changed, applied} 꼴이 아니다"),
        (r#"{"changed":"yes","applied":[]}"#, "설정 반영 출력이 {changed, applied} 꼴이 아니다"),
        (r#"{"changed":true,"applied":[1]}"#, "설정 반영 출력이 {changed, applied} 꼴이 아니다"),
    ] {
        home.script(json!({"config apply": {"stdout": stdout}}));
        let (kind, got, _, rc) = error_of(&server.post("conf_save", json!([home.path(), {"a.key": "1"}])));
        assert_eq!((kind.as_str(), got.as_str(), rc), ("not-json", message, json!(0)), "{stdout}");
    }
    assert!(home.argvs().iter().all(|argv| argv[1] == "apply"));
}

/// 서버의 pm 이 없으면 설정 저장은 띄우지 않고 `spawn` 이다.
#[test]
fn a_save_without_the_server_pm_spawns_nothing() {
    let server = TestServer::start("save-no-pm");
    let home = server.home("demo");
    std::fs::remove_file(server.pm()).expect("pm 지우기");
    let response = server.post("conf_save", json!([home.path(), {"a.key": "1"}]));
    assert_eq!(error_of(&response).0, "spawn");
    assert!(home.calls().is_empty());
}

/// 홈이 아닌 폴더는 띄우기 전에 거절한다.
#[test]
fn a_save_that_cannot_reach_the_project_is_an_error_dict() {
    let server = TestServer::start("save-nohome");
    let response = server.post("conf_save", json!([text(&server.root.0.join("nowhere")), {"a.key": "1"}]));
    assert_eq!(error_of(&response).0, "invalid-path");
}

mod reset {
    use super::*;

    fn keys(default: Value) -> String {
        json!({"schema": 6, "keys": [{"key": "p.*", "kind": "pattern", "default": "x"},
                                     {"key": "a.key", "kind": "key", "default": default}]}).to_string()
    }

    /// 기본값은 그 홈의 키 표가 낸 값이고(D7), 키 표 한 번 → apply 한 번 → 현황 한 번 차례다.
    #[test]
    fn conf_reset_writes_the_home_registry_default() {
        let server = TestServer::start("reset-default");
        let home = server.home("demo");
        home.script(json!({"local-conf": {"stdout": keys(json!("7"))}, "config apply": {"stdout": applied(true, &[])},
                           "config status": {"stdout": LIGHT_STATUS}}));
        let response = server.post("conf_reset", json!([home.path(), "a.key"]));
        assert_eq!(response["changed"], json!(true));
        assert_eq!(home.argvs(), vec![
            vec!["local-conf", "--keys", "--json"],
            vec!["config", "apply", "--json", "--set=a.key=7"],
            vec!["config", "status", "--json"],
        ]);
    }

    /// 기본값이 없는 키·모르는 키·패턴 키는 키 표 한 번 뒤 apply 없이 거절한다(E2).
    #[test]
    fn a_key_without_a_declared_default_has_nothing_to_reset_to() {
        let server = TestServer::start("reset-none");
        let home = server.home("demo");
        home.script(json!({"local-conf": {"stdout": keys(Value::Null)}, "config apply": {"stdout": applied(true, &[])}}));
        for key in ["a.key", "none.key", "p.*"] {
            let response = server.post("conf_reset", json!([home.path(), key]));
            assert_eq!(response, json!({"error": {"kind": "invalid-value",
                "message": format!("기본값이 선언되지 않은 키는 되돌릴 수 없다: {key}"), "stderr": "", "rc": 2}}));
        }
        assert_eq!(home.argvs(), vec![vec!["local-conf", "--keys", "--json"]; 3]);
    }

    /// 키 표가 낮은 판이면 먼저 갱신이고 apply 는 없다.
    #[test]
    fn an_older_key_table_stops_before_apply() {
        let server = TestServer::start("reset-old");
        let home = server.home("demo");
        home.script(json!({"local-conf": {"stdout": r#"{"schema":5,"keys":[]}"#}}));
        assert_eq!(error_of(&server.post("conf_reset", json!([home.path(), "a.key"]))).0, "old-generation");
        assert_eq!(home.calls().len(), 1);
    }
}

mod models {
    use super::*;

    /// 문서는 감싸지 않고 그대로, 하네스는 `--harness=<값>` 한 토큰이다.
    #[test]
    fn the_model_document_comes_back_unchanged() {
        let server = TestServer::start("models-ok");
        let home = server.home("demo");
        let document = r#"{"harness":"claude","kind":"alias","models":["opus","sonnet"],"variants":null}"#;
        home.script(json!({"config delegate models": {"stdout": document}}));
        let response = server.post("delegate_models", json!([home.path(), "-x y"]));
        assert_eq!(response.to_string(), document);
        assert_eq!(home.argvs(), vec![vec!["config", "delegate", "models", "--harness=-x y", "--json"]]);
    }

    /// 0 아닌 종료(모르는 하네스 2, 조회 실패 3)는 빈 목록이 아니라 엔진 실패다(D3).
    #[test]
    fn a_live_query_that_fails_is_an_error_dict_not_an_empty_list() {
        let server = TestServer::start("models-fail");
        let home = server.home("demo");
        for rc in [2, 3] {
            home.script(json!({"config delegate models": {"rc": rc, "stderr": "[중단] 미지원 harness: no-such\n"}}));
            let response = server.post("delegate_models", json!([home.path(), "no-such"]));
            assert_eq!(response, json!({"error": {"kind": "engine",
                "message": format!("pm 이 종료 코드 {rc} 로 끝났다: [중단] 미지원 harness: no-such"),
                "stderr": "[중단] 미지원 harness: no-such\n", "rc": rc}}));
        }
        home.script(json!({"config delegate models": {"stdout": "nope"}}));
        assert_eq!(error_of(&server.post("delegate_models", json!([home.path(), "claude"]))).0, "not-json");
    }

    /// 모델 조회는 설정 호출의 상한(읽기 상한)에서 끊긴다.
    #[test]
    fn the_model_query_waits_on_the_read_limit() {
        let limits = pm_manager_backend::Limits { read: Duration::from_secs(1), ..pm_manager_backend::Limits::DEFAULT };
        let server = TestServer::start_with("models-limit", limits, None);
        let home = server.home("demo");
        home.script(json!({"": {"sleep_ms": 20_000}}));
        let started = std::time::Instant::now();
        let response = server.post("delegate_models", json!([home.path(), "claude"]));
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(error_of(&response).0, "timeout");
    }
}

mod adapters {
    use super::*;

    fn status_with_adapters(adapters: Value) -> String {
        json!({"schema": 2, "adapters": adapters, "conf": {"missing_for_latest": ["qa.platforms"]}}).to_string()
    }

    /// 어댑터 절은 엔진 한 번(`--with-adapters`)이고 같은 문서의 `conf` 절이 붙는다.
    #[test]
    fn the_section_carries_the_conf_verdict_of_the_same_call() {
        let server = TestServer::start("adapters-one");
        let home = server.home("demo");
        home.script(json!({"config status": {"stdout": status_with_adapters(json!({"source": "pm v2.0.0", "files": []}))}}));
        let response = server.post("adapters", json!([home.path()]));
        assert_eq!(response.to_string(),
                   json!({"source": "pm v2.0.0", "files": [], "conf": {"missing_for_latest": ["qa.platforms"]}}).to_string());
        assert_eq!(home.argvs(), vec![vec!["config", "status", "--json", "--with-adapters"]]);
    }

    /// 엔진 문서에 `adapters` 절이 객체가 아니면(null) 빈 절이 아니라 `not-json` 이다.
    #[test]
    fn a_document_without_the_adapter_section_is_not_json() {
        let server = TestServer::start("adapters-null");
        let home = server.home("demo");
        home.script(json!({"config status": {"stdout": status_with_adapters(Value::Null)}}));
        let response = server.post("adapters", json!([home.path()]));
        assert_eq!(error_of(&response).1, "현황 출력의 adapters 절이 객체가 아니다");
    }

    /// 수용은 `--accept=<경로>` 한 토큰이고 종료 코드와 두 흐름을 그대로 돌려준다(거부 글도 그대로).
    #[test]
    fn accepting_a_path_the_copy_does_not_know_is_refused_word_for_word() {
        let server = TestServer::start("accept");
        let home = server.home("demo");
        home.script(json!({"config sync-adapter-config": {"rc": 1, "stdout": "", "stderr": "[중단] 대상 아님: -x\n"}}));
        let response = server.post("adapter_accept", json!([home.path(), "-x"]));
        assert_eq!(response, json!({"rc": 1, "stdout": "", "stderr": "[중단] 대상 아님: -x\n"}));
        assert_eq!(home.argvs(), vec![vec!["config", "sync-adapter-config", "--accept=-x"]]);
    }

    #[test]
    fn an_empty_registry_gives_an_empty_matrix() {
        let server = TestServer::start("matrix-empty");
        assert_eq!(server.post("adapter_matrix", json!([])), json!({}));
    }

    /// 전체 보기는 등록부 차례의 홈 전부이고, 한 홈의 실패(먼저 갱신·엔진 실패)는 그 칸에만 남는다.
    #[test]
    fn one_broken_project_does_not_take_the_matrix_down() {
        let server = TestServer::start("matrix-broken");
        let (first, second, third) = (server.home("b-first"), server.home("a-second"), server.home("c-third"));
        let section = json!({"source": "pm v2.0.0", "files": []});
        first.script(json!({"config status": {"stdout": status_with_adapters(section.clone())}}));
        second.script(json!({"config status": {"stdout": json!({"schema": 1}).to_string()}}));
        third.script(json!({"config status": {"rc": 1, "stderr": "[중단] x\n"}}));
        for home in [&first, &second, &third] {
            server.post("add_project", json!([home.path()]));
        }
        let response = server.post("adapter_matrix", json!([]));
        let keys: Vec<&String> = response.as_object().expect("객체").keys().collect();
        assert_eq!(keys, [&first.path(), &second.path(), &third.path()]);
        assert_eq!(response[first.path()]["source"], json!("pm v2.0.0"));
        assert_eq!(error_of(&response[second.path()]).0, "old-generation");
        assert_eq!(error_of(&response[third.path()]).0, "engine");
        assert_eq!(second.calls().len(), 1);
    }

    /// 등록부를 읽지 못하면 빈 표가 아니라 오류다.
    #[test]
    fn an_unreadable_registry_is_an_error_for_the_matrix() {
        let server = TestServer::start("matrix-registry");
        std::fs::create_dir_all(server.registry()).expect("폴더인 등록부");
        assert_eq!(error_of(&server.post("adapter_matrix", json!([]))).0, "invalid-path");
    }
}

mod upstream {
    use super::*;

    /// 값은 `--` 뒤 한 토큰이고(옵션으로 읽히지 않는다) 거부는 세 값 그대로다. 값 판정은 엔진이 한다.
    #[test]
    fn the_value_goes_after_the_double_dash_and_comes_back_word_for_word() {
        let server = TestServer::start("upstream-set");
        let home = server.home("demo");
        let stderr = "[중단] upstream 값 거부 (기록 안 함) — leading dash\n";
        home.script(json!({"config upstream set": {"rc": 1, "stderr": stderr}}));
        let response = server.post("upstream_set", json!([home.path(), "-x"]));
        assert_eq!(response, json!({"rc": 1, "stdout": "", "stderr": stderr}));
        assert_eq!(home.argvs(), vec![vec!["config", "upstream", "set", "--", "-x"]]);
    }

    /// 받아들인 전환도 세 값 그대로다(기록은 엔진이 하고 그 확인은 실제 pm 맞대기가 본다).
    #[test]
    fn upstream_set_records_a_reachable_local_repository() {
        let server = TestServer::start("upstream-ok");
        let home = server.home("demo");
        home.script(json!({"config upstream set": {"stdout": "✓ upstream 설정: ../up  (path)\n"}}));
        let response = server.post("upstream_set", json!([home.path(), "../up"]));
        assert_eq!(response, json!({"rc": 0, "stdout": "✓ upstream 설정: ../up  (path)\n", "stderr": ""}));
    }
}

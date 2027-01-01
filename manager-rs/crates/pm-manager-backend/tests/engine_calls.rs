//! 홈의 pm 을 부르는 호출(`status`, `conf_keys`, `conf_values`, `run`, `session_list`, `ticket_list`, `ticket_show`, `preview`)을 시험 서버와 가짜 pm 으로 본다. 가짜 pm 기록으로 argv·작업
//! 폴더를 보고, 띄움 0 은 기록이 없음으로 본다. 엔진 문서 내용은 엔진 시험이 보고 여기서는 넘기기만 본다.

mod common;

use common::*;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../pm-manager-model/tests/fixtures").join(name).to_str().expect("UTF-8").to_string()
}

fn fixture_value(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture(name)).expect("시험 자료")).expect("시험 자료 JSON")
}

fn status_args(path: &str, board: bool, adapters: bool, remote: bool) -> Value {
    json!([path, board, adapters, remote])
}

mod status_call {
    use super::*;

    /// 엔진 문서를 감싸거나 고치지 않고 받은 차례 그대로 넘긴다 — 부른 argv 는 `config status --json`, 작업 폴더는 홈이다.
    #[test]
    fn status_returns_the_engine_document_unwrapped() {
        let server = TestServer::start("status-document");
        let home = server.home("demo");
        home.script(json!({"config status": {"stdout_file": fixture("status.sample.json")}}));
        let response = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(response, fixture_value("status.sample.json"));
        assert_eq!(response.to_string(), fixture_value("status.sample.json").to_string(), "키 차례가 바뀌었다");
        let calls = home.calls();
        assert_eq!(calls, vec![json!({"home": home.path(), "argv": ["config", "status", "--json"], "cwd": home.path()})]);
    }

    /// 참인 깃발만 `--with-board`, `--with-adapters`, `--with-remote` 차례로 붙는다(무거운 절은 보드를 싣고 가벼운 절은 싣지 않는다).
    #[test]
    fn the_flag_argv_follows_the_three_booleans_in_order() {
        let server = TestServer::start("status-flags");
        let home = server.home("demo");
        home.script(json!({"config status": {"stdout": "{\"schema\":2}"}}));
        for (board, adapters, remote) in [(false, false, false), (true, false, false), (true, true, true), (false, false, true)] {
            assert_eq!(server.post("status", status_args(&home.path(), board, adapters, remote)), json!({"schema": 2}));
        }
        let tail = |flags: &[&str]| -> Vec<String> {
            ["config", "status", "--json"].iter().chain(flags).map(|arg| arg.to_string()).collect()
        };
        assert_eq!(home.argvs(), vec![
            tail(&[]),
            tail(&["--with-board"]),
            tail(&["--with-board", "--with-adapters", "--with-remote"]),
            tail(&["--with-remote"]),
        ]);
    }

    #[test]
    fn a_copy_whose_status_json_is_older_or_has_no_schema_is_asked_to_update_first() {
        let server = TestServer::start("status-schema");
        let home = server.home("demo");
        for (stdout, found) in [("{\"schema\":1}", "1"), ("{\"slots\":[]}", "없음")] {
            home.script(json!({"config status": {"stdout": stdout, "stderr": "warn\n"}}));
            let response = server.post("status", status_args(&home.path(), false, false, false));
            assert_eq!(response, json!({"error": {"kind": "old-generation",
                "message": format!("이 사본의 현황 JSON 은 schema {found} 이다. 화면이 읽는 것은 schema 2 이니 먼저 갱신하라."),
                "stderr": "warn\n", "rc": 0}}));
        }
    }

    /// 종료 코드가 0 이 아니면 `engine` 이다(갱신을 권하지 않는다). 표준 오류 전부와 종료 코드를 싣는다.
    #[test]
    fn an_engine_that_ends_with_a_nonzero_code_keeps_its_stderr() {
        let server = TestServer::start("status-exit");
        let home = server.home("demo");
        home.script(json!({"config status": {"rc": 2, "stderr": "\nusage: pm config status\nerror: unknown\n"}}));
        let response = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(response, json!({"error": {"kind": "engine", "message": "pm 이 종료 코드 2 로 끝났다: usage: pm config status",
            "stderr": "\nusage: pm config status\nerror: unknown\n", "rc": 2}}));
        home.script(json!({"config status": {"rc": 1}}));
        let quiet = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(error_of(&quiet), ("engine".into(), "pm 이 종료 코드 1 로 끝났다".into(), String::new(), json!(1)));
    }

    #[test]
    fn output_that_is_not_json_is_not_read_as_a_status() {
        let server = TestServer::start("status-not-json");
        let home = server.home("demo");
        home.script(json!({"config status": {"stdout": "not json\n"}}));
        let plain = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(plain, json!({"error": {"kind": "not-json",
            "message": "현황 출력이 JSON 이 아니다 (expected ident at line 1 column 2)", "stderr": "not json\n", "rc": 0}}));
        home.script(json!({"config status": {"stdout": "not json\n", "stderr": "warn\n"}}));
        let warned = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(error_of(&warned).2, "warn\n");
        home.script(json!({"config status": {"stdout": "[1,2]"}}));
        let array = server.post("status", status_args(&home.path(), false, false, false));
        assert_eq!(error_of(&array), ("not-json".into(), "현황 출력이 JSON 객체가 아니다".into(), "[1,2]".into(), json!(0)));
    }

    #[test]
    fn a_folder_that_is_not_a_pm_home_is_refused_before_spawning() {
        let server = TestServer::start("status-plain");
        let plain = server.root.0.join("plain");
        std::fs::create_dir_all(&plain).expect("폴더");
        let response = server.post("status", status_args(&text(&plain), false, false, false));
        assert_eq!(response, json!({"error": {"kind": "invalid-path",
            "message": format!("PM 홈이 아니다 (.project_manager/ 없음): {}", text(&plain)), "stderr": "", "rc": null}}));
        let empty = server.post("status", status_args("", false, false, false));
        assert_eq!(error_of(&empty), ("invalid-path".into(), "PM 홈 경로가 비었다".into(), String::new(), Value::Null));
    }

    /// 서버의 pm(데스크톱 앱 옆)이 없거나 폴더면 아무것도 띄우지 않고 `spawn` 과 안내 글이다. 홈 아래 실행 파일은 찾지 않는다.
    #[test]
    fn a_server_without_its_pm_refuses_without_spawning() {
        let server = TestServer::start("status-no-pm");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "{\"schema\":2}"}}));
        let pm = server.pm();
        std::fs::remove_file(&pm).expect("pm 지우기");
        let expected = json!({"error": {"kind": "spawn",
            "message": format!("관리자 옆에 pm 실행 파일이 없다: {}. pm desktop 으로 띄운 관리자에서 쓴다.", text(&pm)),
            "stderr": "", "rc": null}});
        assert_eq!(server.post("status", status_args(&home.path(), false, false, false)), expected);
        std::fs::create_dir(&pm).expect("폴더인 pm");
        assert_eq!(server.post("status", status_args(&home.path(), false, false, false)), expected);
        let bin = home.home.join(".project_manager").join("bin");
        std::fs::create_dir_all(&bin).expect("홈 bin");
        std::fs::hard_link(fake_pm(), bin.join(format!("pm{}", std::env::consts::EXE_SUFFIX))).expect("홈 아래 pm");
        assert_eq!(server.post("status", status_args(&home.path(), false, false, false)), expected, "홈 아래 pm 을 찾았다");
        assert!(home.calls().is_empty());
    }

    /// 실행할 수 없는 서버의 pm 은 띄우기 실패(`spawn`)다.
    #[test]
    fn a_pm_that_cannot_be_launched_is_a_spawn_failure() {
        let server = TestServer::start("status-spawn");
        let home = server.home("demo");
        let pm = server.pm();
        std::fs::remove_file(&pm).expect("링크 지우기");
        std::fs::write(&pm, "not an executable\n").expect("실행 못 하는 pm");
        let response = server.post("status", status_args(&home.path(), false, false, false));
        let (kind, message, stderr, rc) = error_of(&response);
        assert_eq!((kind.as_str(), stderr.as_str(), rc), ("spawn", "", Value::Null));
        assert!(message.starts_with(&format!("{} 를 실행하지 못했다 (", text(&pm))), "{message}");
        if cfg!(unix) {
            assert!(message.ends_with("(실행 파일이 아니거나 실행 권한이 없다)"), "{message}");
        }
    }

    #[test]
    fn a_copy_that_never_answers_hits_the_timeout() {
        let limits = pm_manager_backend::Limits { read: Duration::from_secs(1), run: Duration::from_secs(1), ..pm_manager_backend::Limits::DEFAULT };
        let server = TestServer::start_with("status-timeout", limits, None);
        let home = server.home("demo");
        home.script(json!({"": {"sleep_ms": 20_000}}));
        let started = std::time::Instant::now();
        let response = server.post("status", status_args(&home.path(), false, false, false));
        assert!(started.elapsed() < Duration::from_secs(15), "끊지 않고 끝까지 기다렸다");
        let pm = text(&server.pm());
        assert_eq!(response, json!({"error": {"kind": "timeout",
            "message": format!("1초 안에 응답이 없다: {pm} --home {} config status --json", home.path()), "stderr": "", "rc": null}}));
        let run = server.post("run", json!([home.path(), ["config", "repo", "list"]]));
        assert_eq!(error_of(&run).1, format!("1초 안에 응답이 없다: {pm} --home {} config repo list", home.path()));
    }

    /// 읽는 호출은 프로젝트 폴더에 아무것도 쓰지 않는다(가짜 pm 의 대본과 기록은 홈 밖이다).
    #[test]
    fn read_only_calls_write_nothing_into_the_project_folder() {
        let server = TestServer::start("status-read-only");
        let home = server.home("demo");
        std::fs::write(home.home.join(".project_manager/local.conf"), "a.key=1\n").expect("local.conf");
        home.script(json!({"config status": {"stdout": "{\"schema\":2}"}, "local-conf": {"stdout": "{\"schema\":8}"}}));
        let before = home.snapshot();
        assert_eq!(server.post("status", status_args(&home.path(), true, true, true)), json!({"schema": 2}));
        assert_eq!(server.post("conf_keys", json!([home.path()])), json!({"schema": 8}));
        assert_eq!(server.post("conf_values", json!([home.path()])), json!({"values": {"a.key": "1"}}));
        assert_eq!(home.snapshot(), before);
        assert_eq!(home.calls().len(), 2);
    }

    /// 엔진 출력의 못 읽는 바이트는 U+FFFD, 줄 끝은 `\n` 이다.
    #[test]
    fn engine_output_is_read_as_lossy_utf8_with_unix_line_ends() {
        let server = TestServer::start("status-decode");
        let home = server.home("demo");
        home.script(json!({"config repo list": {"stdout_hex": "610d0a62ff0d63", "stderr": "e\r\n"}}));
        let response = server.post("run", json!([home.path(), ["config", "repo", "list"]]));
        assert_eq!(response, json!({"rc": 0, "stdout": "a\nb\u{fffd}\nc", "stderr": "e\n"}));
    }
}

mod conf_calls {
    use super::*;

    #[test]
    fn conf_keys_comes_from_the_project_copy_registry() {
        let server = TestServer::start("conf-keys");
        let home = server.home("demo");
        home.script(json!({"local-conf --keys --json": {"stdout_file": fixture("conf-keys.sample.json")}}));
        let response = server.post("conf_keys", json!([home.path()]));
        assert_eq!(response.to_string(), fixture_value("conf-keys.sample.json").to_string());
        assert_eq!(home.calls(), vec![json!({"home": home.path(), "argv": ["local-conf", "--keys", "--json"], "cwd": home.path()})]);
    }

    #[test]
    fn a_registry_without_the_choice_fields_is_an_old_generation() {
        let server = TestServer::start("conf-keys-old");
        let home = server.home("demo");
        for found in ["1", "7"] {
            home.script(json!({"local-conf": {"stdout": format!("{{\"schema\":{found}}}")}}));
            let response = server.post("conf_keys", json!([home.path()]));
            assert_eq!(response, json!({"error": {"kind": "old-generation",
                "message": format!("이 사본의 키 레지스트리는 schema {found} 다 — 화면이 읽는 것은 schema 8(선택지·권장값·안 채웠을 때 \
                                    일어나는 일·한 세트 묶음)이니 먼저 갱신하라."),
                "stderr": "", "rc": 0}}));
        }
        home.script(json!({"local-conf": {"stdout": "{\"schema\":8}"}}));
        assert_eq!(server.post("conf_keys", json!([home.path()])), json!({"schema": 8}));
    }

    #[test]
    fn an_old_generation_copy_cannot_answer_the_key_list() {
        let server = TestServer::start("conf-keys-exit");
        let home = server.home("demo");
        home.script(json!({"local-conf": {"rc": 2, "stderr": "usage: pm local-conf\npm: error: unrecognized arguments: --keys\n"}}));
        let response = server.post("conf_keys", json!([home.path()]));
        let (kind, message, stderr, rc) = error_of(&response);
        assert_eq!((kind.as_str(), message.as_str(), rc), ("engine", "pm 이 종료 코드 2 로 끝났다: usage: pm local-conf", json!(2)));
        assert!(stderr.contains("--keys"), "{stderr}");
    }

    #[test]
    fn a_key_list_that_is_not_a_json_object_is_not_json() {
        let server = TestServer::start("conf-keys-array");
        let home = server.home("demo");
        home.script(json!({"local-conf": {"stdout": "[{\"schema\":8}]"}}));
        let response = server.post("conf_keys", json!([home.path()]));
        assert_eq!(error_of(&response), ("not-json".into(), "키 목록 출력이 JSON 객체가 아니다".into(), "[{\"schema\":8}]".into(), json!(0)));
    }

    /// 값은 파일 차례이고 같은 키는 마지막 값이 첫 자리에 남는다. 키 표에 없는 키도 그대로다.
    #[test]
    fn conf_values_carries_the_file_values_and_nothing_else() {
        let server = TestServer::start("conf-values");
        let home = server.home("demo");
        std::fs::write(home.home.join(".project_manager/local.conf"), "# 머리\nruntime.py=python3\nb.key=2\n\na.key = 1\nb.key=3\nnoeq\n")
            .expect("local.conf");
        let response = server.post("conf_values", json!([home.path()]));
        assert_eq!(response.to_string(), r#"{"values":{"runtime.py":"python3","b.key":"3","a.key":"1"}}"#);
        std::fs::remove_file(home.home.join(".project_manager/local.conf")).expect("지우기");
        assert_eq!(server.post("conf_values", json!([home.path()])), json!({"values": {}}));
    }

    /// 값 읽기는 하위 프로세스를 띄우지 않는다 — 서버의 pm 이 없어도 값은 오고 현황은 띄우기 실패다.
    #[test]
    fn reading_the_values_does_not_run_the_copy_again() {
        let server = TestServer::start("conf-values-no-spawn");
        let home = server.home("demo");
        std::fs::write(home.home.join(".project_manager/local.conf"), "a.key=1\n").expect("local.conf");
        std::fs::remove_file(server.pm()).expect("pm 지우기");
        assert_eq!(server.post("conf_values", json!([home.path()])), json!({"values": {"a.key": "1"}}));
        assert_eq!(error_of(&server.post("status", status_args(&home.path(), false, false, false))).0, "spawn");
        assert!(home.calls().is_empty());
    }

    /// 읽지 못하는 local.conf 는 빈 값이 아니라 오류다.
    #[test]
    fn an_unreadable_local_conf_is_an_error_not_empty_values() {
        let server = TestServer::start("conf-values-dir");
        let home = server.home("demo");
        let conf = home.home.join(".project_manager").join("local.conf");
        std::fs::create_dir(&conf).expect("폴더인 local.conf");
        let response = server.post("conf_values", json!([home.path()]));
        let (kind, message, _, rc) = error_of(&response);
        assert_eq!((kind.as_str(), rc), ("invalid-path", Value::Null));
        assert!(message.starts_with(&format!("local.conf 를 읽지 못했다: {} (", text(&conf))), "{message}");
        std::fs::remove_dir(&conf).expect("지우기");
        std::fs::write(&conf, b"a.key=\xff\n").expect("UTF-8 아닌 local.conf");
        assert_eq!(error_of(&server.post("conf_values", json!([home.path()]))).0, "invalid-path");
    }
}

mod run_call {
    use super::*;

    const OUT_OF_LIST: [&[&str]; 10] = [
        &["config", "repo", "remove", "app"],
        &["config", "init", "--prefix", "dm"],
        &["config", "update"],
        &["config", "upstream", "set", "/tmp/x"],
        &["config", "sync-adapter-config", "--accept-all"],
        &["config", "whoami"],
        &["config", "repo"],
        &["config", "task"],
        &["config", "worktree"],
        &[],
    ];

    fn run_home(name: &str) -> (TestServer, TestHome) {
        let server = TestServer::start(name);
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "done\n"}}));
        (server, home)
    }

    #[test]
    fn a_command_outside_the_list_never_spawns() {
        let (server, home) = run_home("run-outside");
        for argv in OUT_OF_LIST {
            let response = server.post("run", json!([home.path(), argv]));
            let (kind, message, stderr, rc) = error_of(&response);
            assert_eq!((kind.as_str(), stderr.as_str(), rc), ("not-allowed", "", json!(2)), "{argv:?}");
            let shown = if argv.is_empty() { "(빈 인자)".to_string() } else { argv.join(" ") };
            assert!(message.starts_with(&format!("화면이 부르는 pm 명령이 아니다: {shown} (허용: config status · ")), "{message}");
        }
        assert!(home.calls().is_empty());
    }

    #[test]
    fn a_refusal_comes_before_the_path_is_even_resolved() {
        let (server, _home) = run_home("run-before-path");
        let missing = text(&server.root.0.join("does-not-exist"));
        let outside = server.post("run", json!([missing, ["config", "repo", "remove", "app"]]));
        assert_eq!(error_of(&outside).0, "not-allowed");
        let forced = server.post("run", json!([missing, ["config", "worktree", "remove", "s", "--force"]]));
        assert_eq!(error_of(&forced).0, "forbidden-flag");
        assert_eq!(error_of(&server.post("run", json!([missing, ["config", "repo", "list"]]))).0, "invalid-path");
    }

    #[test]
    fn the_force_flag_is_refused_before_any_spawn() {
        let (server, home) = run_home("run-force");
        let cases: [(&[&str], &str); 4] = [
            (&["config", "worktree", "remove", "work/app_1", "--force"], "forbidden-flag"),
            (&["config", "worktree", "remove", "--force", "work/app_1"], "forbidden-flag"),
            (&["config", "worktree", "remove", "work/app_1", "--force=1"], "forbidden-flag"),
            (&["config", "repo", "remove", "--force"], "not-allowed"),
        ];
        for (argv, kind) in cases {
            let (found, message, stderr, rc) = error_of(&server.post("run", json!([home.path(), argv])));
            assert_eq!((found.as_str(), stderr.as_str(), rc), (kind, "", json!(2)), "{argv:?}");
            if kind == "forbidden-flag" {
                assert!(message.starts_with("--force 는 이 명령에서 화면에 없다 — 받은 토큰 '--force"), "{message}");
            }
        }
        assert!(home.calls().is_empty());
    }

    /// 열린 기록을 닫는 강제(`release … --force`, `task close`)와 `--forced-note` 는 화면의 자리라 지난다.
    #[test]
    fn closing_an_open_record_by_force_is_a_screen_place() {
        let (server, home) = run_home("run-close");
        for argv in [&["config", "release", "s1", "--force"][..], &["config", "task", "close", "t1", "--force"], &["config", "worktree", "remove", "s", "--forced-note"]] {
            assert_eq!(server.post("run", json!([home.path(), argv])), json!({"rc": 0, "stdout": "done\n", "stderr": ""}));
        }
        assert_eq!(home.argvs().len(), 3);
    }

    #[test]
    fn release_stays_in_the_list_because_the_screen_calls_it() {
        let (server, home) = run_home("run-release");
        let response = server.post("run", json!([home.path(), ["config", "release", "work/app_1", "--task", "t1"]]));
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(home.argvs(), vec![vec!["config", "release", "work/app_1", "--task", "t1"]]);
    }

    /// 화면 argv 는 `--home <홈>` 뒤에 그대로 닿고 작업 폴더는 홈이다. 뒤쪽은 `--user-ack` 를 만들지 않는다.
    #[test]
    fn the_argv_reaches_the_copy_unchanged() {
        let (server, home) = run_home("run-argv");
        server.post("run", json!([home.path(), ["config", "repo", "list"]]));
        server.post("run", json!([home.path(), ["config", "worktree", "remove", "work/app_1"]]));
        server.post("run", json!([home.path(), ["config", "verify", "app", "command: make test"]]));
        assert_eq!(home.calls(), vec![
            json!({"home": home.path(), "argv": ["config", "repo", "list"], "cwd": home.path()}),
            json!({"home": home.path(), "argv": ["config", "worktree", "remove", "work/app_1"], "cwd": home.path()}),
            json!({"home": home.path(), "argv": ["config", "verify", "app", "command: make test"], "cwd": home.path()}),
        ]);
    }

    /// 0 이 아닌 종료 코드는 오류가 아니라 세 값 그대로다.
    #[test]
    fn a_nonzero_exit_comes_back_as_the_three_values() {
        let (server, home) = run_home("run-rc");
        home.script(json!({"config repo list": {"rc": 1, "stdout": "partial", "stderr": "boom\n"}}));
        let response = server.post("run", json!([home.path(), ["config", "repo", "list"]]));
        assert_eq!(response.to_string(), r#"{"rc":1,"stdout":"partial","stderr":"boom\n"}"#);
    }

    #[test]
    fn rejections_leave_the_project_tree_untouched() {
        let (server, home) = run_home("run-untouched");
        let before = home.snapshot();
        for argv in OUT_OF_LIST {
            server.post("run", json!([home.path(), argv]));
        }
        server.post("run", json!([home.path(), ["config", "worktree", "remove", "s", "--force"]]));
        assert_eq!(home.snapshot(), before);
        assert!(home.calls().is_empty());
    }

    #[test]
    fn the_refusal_has_the_shape_the_screen_already_knows() {
        let (server, home) = run_home("run-shape");
        for argv in [&["config", "whoami"][..], &["config", "worktree", "remove", "s", "--force"]] {
            let response = server.post("run", json!([home.path(), argv]));
            let error = response["error"].as_object().expect("오류");
            assert_eq!(error.keys().collect::<Vec<_>>(), ["kind", "message", "stderr", "rc"]);
            assert_eq!(response.as_object().expect("객체").len(), 1);
        }
    }
}

mod session_calls {
    use super::*;
    use pm_infra::session_store::HARNESS_SESSION_ENV;

    /// 하네스 세션 안에서 띄운 앱도 그 세션의 번호를 넘기지 않는다. 로그인이나 PATH 같은 다른 변수는 그대로 넘긴다.
    #[test]
    fn the_harness_session_of_the_caller_is_not_passed_on() {
        let mut env: Vec<(&str, &str)> = HARNESS_SESSION_ENV.iter().map(|(_, name)| (*name, "99990000-0000-4000-8000-000000000001")).collect();
        env.push(("PM_FAKE_SEEN", "1"));
        let server = TestServer::start_in("session-env", &env);
        let home = server.home("demo");
        home.script(json!({"session list --json": {"stdout_file": fixture("session-list.sample.json")}}));
        assert_eq!(server.post("session_list", json!([home.path()])), fixture_value("session-list.sample.json"));
        assert_eq!(home.calls(), vec![json!({"home": home.path(), "argv": ["session", "list", "--json"], "cwd": home.path(),
                                             "seen": ["PM_FAKE_SEEN"]})]);
    }

    #[test]
    fn an_unreadable_session_list_is_an_error() {
        let server = TestServer::start("session-errors");
        let home = server.home("demo");
        for (answer, kind, message) in [
            (json!({"rc": 1, "stderr": "멈춤: 까닭\n"}), "engine", "pm 이 종료 코드 1 로 끝났다: 멈춤: 까닭"),
            (json!({"stdout": "글\n"}), "not-json", "세션 목록 출력이 JSON 이 아니다"),
            (json!({"stdout": "{\"sessions\":[]}"}), "old-generation", "이 사본의 세션 목록 JSON 은 schema 없음 이다"),
        ] {
            home.script(json!({"session list": answer}));
            let found = error_of(&server.post("session_list", json!([home.path()])));
            assert!(found.0 == kind && found.1.starts_with(message), "{found:?}");
        }
    }

    /// 실행할 낱말은 엔진의 명령을 나눈 것이다. 따옴표가 든 이름도 그대로 남는다.
    #[test]
    fn the_preview_carries_the_words_to_run() {
        let server = TestServer::start("rename-preview");
        let home = server.home("demo");
        let document = json!({"changes": [["it's a", "b c"]], "lines": ["바꿀 것"], "command": "pm config task rename 'it'\"'\"'s a' 'b c'"});
        home.script(json!({"config task rename": {"stdout": document.to_string()}}));
        let answer = server.post("preview", json!([home.path(), ["config", "task", "rename", "it's a", "b c"]]));
        assert_eq!(answer["argv"], json!(["config", "task", "rename", "it's a", "b c"]));
        assert_eq!((&answer["changes"], &answer["lines"]), (&document["changes"], &document["lines"]));
        assert_eq!(home.argvs(), vec![vec!["config", "task", "rename", "--dry-run", "--json", "it's a", "b c"]]);
    }

    /// 거절의 글은 그대로 넘기고, 읽을 수 없는 답으로는 실행할 낱말을 만들지 않는다.
    #[test]
    fn a_refused_preview_keeps_the_text_of_the_engine() {
        let server = TestServer::start("rename-refused");
        let home = server.home("demo");
        let reid = json!([home.path(), ["board", "reid", "T-0012=T-0013"]]);
        let refusal = "멈춤: T-0013 는 이미 있다\n바뀐 것 없음\n";
        for rc in [1, 2] {
            home.script(json!({"board reid": {"rc": rc, "stderr": refusal}}));
            let found = error_of(&server.post("preview", reid.clone()));
            assert_eq!((found.0.as_str(), found.2.as_str(), found.3), ("engine", refusal, json!(rc)));
        }
        for stdout in ["바뀐 것 없음\n", "{\"changes\":[]}", "{\"command\":\"rm -r x\"}", "{\"command\":\"pm 'x\"}"] {
            home.script(json!({"board reid": {"stdout": stdout}}));
            let found = error_of(&server.post("preview", reid.clone()));
            assert_eq!((found.0.as_str(), found.2.as_str()), ("not-json", stdout));
        }
        let before = home.calls().len();
        for argv in [json!(["session", "end", "developer"]), json!(["config", "task", "end", "t1"]), json!([])] {
            assert_eq!(error_of(&server.post("preview", json!([home.path(), argv]))).0, "not-allowed");
        }
        assert_eq!(home.calls().len(), before, "이름 바꾸기가 아닌 명령은 띄우지 않는다");
    }

    /// 끝난 것까지인지와 적은 곳까지인지는 명령의 낱말이다. 번호는 `--` 뒤라 무엇을 넣어도 옵션이 아니다.
    #[test]
    fn tickets_are_read_with_the_words_of_the_engine() {
        let server = TestServer::start("tickets");
        let home = server.home("demo");
        home.script(json!({"board list": {"stdout_file": fixture("ticket-list.sample.json")}, "board show": {"stdout_file": fixture("ticket.sample.json")}}));
        for ended in [false, true] {
            assert_eq!(server.post("ticket_list", json!([home.path(), ended])), fixture_value("ticket-list.sample.json"));
        }
        for (id, links) in [("T-0421", false), ("--links", true)] {
            assert_eq!(server.post("ticket_show", json!([home.path(), id, links])), fixture_value("ticket.sample.json"));
        }
        assert_eq!(home.argvs(), [vec!["board", "list", "--all", "--json"], vec!["board", "list", "--all", "--json", "--status", "all"],
                                  vec!["board", "show", "--json", "--", "T-0421"], vec!["board", "show", "--json", "--links", "--", "--links"]]);
        home.script(json!({"board": {"stdout": "{\"tickets\":[]}"}}));
        for (found, name) in [(server.post("ticket_list", json!([home.path(), false])), "티켓 목록 JSON"), (server.post("ticket_show", json!([home.path(), "T-1", false])), "티켓 JSON")] {
            let found = error_of(&found);
            assert!(found.0 == "old-generation" && found.1.contains(name), "{found:?}");
        }
    }

    /// 할 수 있는 것이 없으면 실행할 낱말이 비고 까닭이 온다.
    #[test]
    fn a_preview_with_nothing_to_do_has_no_words() {
        let server = TestServer::start("preview-blocked");
        let home = server.home("demo");
        let document = json!({"changes": [], "lines": ["못 하는 것"], "command": "", "blocked": [["T-0421", "잡은 티켓이다"]]});
        home.script(json!({"board discard": {"stdout": document.to_string()}}));
        let answer = server.post("preview", json!([home.path(), ["board", "discard", "T-0421", "--reason=--json"]]));
        assert_eq!((&answer["argv"], &answer["blocked"]), (&json!([]), &document["blocked"]));
        assert_eq!(home.argvs(), [vec!["board", "discard", "--dry-run", "--json", "T-0421", "--reason=--json"]]);
    }
}

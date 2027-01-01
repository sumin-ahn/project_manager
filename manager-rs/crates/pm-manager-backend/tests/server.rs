//! 서버 길·막는 장치·등록부 호출·쓰기 중 거절·알림 스트림을 원시 소켓으로 본다. 막는 장치는 막을 사례와 막지 않을 사례를 함께 둔다.

mod common;

use common::*;
use pm_core::manager_launch_rules::MANAGER_READY_PREFIX;
use pm_manager_backend::{FolderPicker, Limits};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn assert_no_cors(response: &str) {
    let (_, headers, _) = split_response(response);
    assert!(!headers.iter().any(|line| line.to_ascii_lowercase().starts_with("access-control-")), "{response}");
}

mod http_rules {
    use super::*;

    #[test]
    fn a_given_port_is_the_port_and_an_omitted_one_is_chosen_free() {
        let first = TestServer::start("port-first");
        let second = TestServer::start("port-second");
        assert!(first.port != 0 && second.port != 0 && first.port != second.port);
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("빈 자리").local_addr().expect("주소").port();
        let root = Scratch::new("port-fixed");
        let options = pm_manager_backend::ServerOptions {
            port: free,
            registry: Some(root.0.join("projects.json")),
            assets: assets(),
            folder_picker: None,
            env: test_env(&root.0, &[]),
            limits: Limits::DEFAULT,
            observer: None,
            pm: root.0.join("desktop").join("pm"),
        };
        let fixed = pm_manager_backend::Server::start(options).expect("고정 포트");
        assert_eq!(fixed.port(), free);
        assert_eq!(fixed.url(), format!("http://127.0.0.1:{free}"));
        assert_eq!(fixed.address_line(), format!("{MANAGER_READY_PREFIX}http://127.0.0.1:{free}"));
        let taken = pm_manager_backend::ServerOptions {
            port: free,
            registry: None,
            assets: assets(),
            folder_picker: None,
            env: test_env(&root.0, &[]),
            limits: Limits::DEFAULT,
            observer: None,
            pm: root.0.join("desktop").join("pm"),
        };
        let refused = pm_manager_backend::Server::start(taken).err().expect("이미 쓰는 포트");
        assert!(refused.to_string().starts_with(&format!("관리자 서버를 127.0.0.1:{free} 에 열지 못했다 (")), "{refused}");
        fixed.stop();
    }

    /// 127.0.0.1 하나만 듣는다 — IPv6 loopback 과 이 PC 의 다른 주소로는 닿지 않는다.
    #[test]
    fn only_the_loopback_address_reaches_the_server() {
        let server = TestServer::start("bind");
        assert!(TcpStream::connect(("::1", server.port)).is_err(), "::1 로 닿았다");
        let lan = std::net::UdpSocket::bind(("0.0.0.0", 0))
            .and_then(|socket| socket.connect(("192.0.2.1", 9)).map(|()| socket))
            .and_then(|socket| socket.local_addr());
        match lan {
            Ok(address) if !address.ip().is_loopback() && !address.ip().is_unspecified() => {
                let reached = TcpStream::connect_timeout(&(address.ip(), server.port).into(), Duration::from_secs(2));
                assert!(reached.is_err(), "{} 로 닿았다", address.ip());
            }
            other => eprintln!("이 PC 의 loopback 밖 주소를 찾지 못해 건너뜀: {other:?}"),
        }
        assert_eq!(server.post("list_projects", json!([])), json!({"projects": []}));
    }

    /// Host 가 이 서버 주소가 아니면 모든 길에서 403 이다(DNS rebinding). localhost 와 대문자 꼴은 지난다.
    #[test]
    fn a_foreign_host_is_refused_on_every_path() {
        let server = TestServer::start("host");
        let port = server.port;
        let body = r#"{"args":[]}"#;
        for (host, shown) in [(Some(format!("evil.example:{port}")), format!("evil.example:{port}")),
                              (Some(format!("127.0.0.1:{}", port.wrapping_add(1))), format!("127.0.0.1:{}", port.wrapping_add(1))),
                              (None, "(없음)".to_string())] {
            let host_line = host.map(|host| format!("Host: {host}\r\n")).unwrap_or_default();
            for request in [
                format!("GET / HTTP/1.1\r\n{host_line}\r\n"),
                format!("GET /events HTTP/1.1\r\n{host_line}\r\n"),
                format!("OPTIONS /api/run HTTP/1.1\r\n{host_line}\r\n"),
                format!("POST /api/list_projects HTTP/1.1\r\n{host_line}X-Manager-Client: browser\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()),
            ] {
                let response = exchange(port, request.as_bytes());
                let (status, headers, text) = split_response(&response);
                assert_eq!(status, "HTTP/1.1 403 Forbidden", "{request}");
                assert!(headers.contains(&"Content-Type: text/plain; charset=utf-8".to_string()));
                assert_eq!(text, format!("Host 머리가 이 서버 주소가 아니라 받지 않았다: {shown}"));
                assert_no_cors(&response);
            }
        }
        let doubled = exchange(port, format!("GET / HTTP/1.1\r\nHost: {}\r\nHost: {}\r\n\r\n", host(port), host(port)).as_bytes());
        assert!(doubled.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{doubled}");
        for passing in [format!("localhost:{port}"), format!("LOCALHOST:{port}"), host(port)] {
            let response = exchange(port, format!("GET / HTTP/1.1\r\nHost: {passing}\r\n\r\n").as_bytes());
            assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{passing}: {response}");
        }
    }

    /// 다른 출처의 사전 확인(OPTIONS)과 그 밖의 방법은 501 이고 어느 응답에도 CORS 머리가 없다.
    #[test]
    fn other_methods_are_not_implemented_and_nothing_carries_cors_headers() {
        let server = TestServer::start("methods");
        let port = server.port;
        let preflight = exchange(port, format!(
            "OPTIONS /api/run HTTP/1.1\r\nHost: {}\r\nOrigin: http://evil.example\r\nAccess-Control-Request-Method: POST\r\n\
             Access-Control-Request-Headers: x-manager-client\r\n\r\n", host(port)).as_bytes());
        assert_eq!(split_response(&preflight).0, "HTTP/1.1 501 Not Implemented");
        assert_eq!(split_response(&preflight).2, "지원하지 않는 방법이다: OPTIONS");
        assert_no_cors(&preflight);
        let put = exchange(port, format!("PUT /api/list_projects HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes());
        assert_eq!(split_response(&put).2, "지원하지 않는 방법이다: PUT");
        let crossed = post_raw(port, "list_projects", r#"{"args":[]}"#, Some("browser"));
        assert_no_cors(&crossed);
        assert_no_cors(&get(port, "/"));
    }

    #[test]
    fn the_screen_bundle_comes_out_of_the_same_server() {
        let server = TestServer::start("bundle");
        let port = server.port;
        for path in ["/", "/?client=window", "/index.html"] {
            let response = get(port, path);
            let (status, headers, body) = split_response(&response);
            assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
            assert!(headers.contains(&"Content-Type: text/html; charset=utf-8".to_string()), "{response}");
            assert!(headers.contains(&format!("Content-Length: {}", INDEX.len())), "{response}");
            assert!(headers.contains(&"Connection: close".to_string()), "{response}");
            assert_eq!(body, INDEX);
        }
        for (path, kind) in [("/assets/app.js", "text/javascript; charset=utf-8"), ("/assets/app.wasm", "application/wasm"),
                             ("/assets/app.css", "text/css; charset=utf-8"), ("/icon.svg", "image/svg+xml"),
                             ("/favicon.ico", "application/octet-stream")] {
            let response = exchange(port, format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes());
            assert!(response.contains(&format!("\r\nContent-Type: {kind}\r\n")), "{path}: {response}");
        }
        let head = exchange(port, format!("HEAD / HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes());
        let (status, headers, body) = split_response(&head);
        assert_eq!((status.as_str(), body.as_str()), ("HTTP/1.1 200 OK", ""));
        assert!(headers.contains(&format!("Content-Length: {}", INDEX.len())));
    }

    /// 표에 정확히 있는 이름만 낸다 — 폴더 목록, 경로 거슬러 오르기, 퍼센트 풀기, 다른 방법의 `/api` 는 없다.
    #[test]
    fn anything_outside_the_bundle_table_is_not_found() {
        let server = TestServer::start("not-found");
        let port = server.port;
        for path in ["/missing", "/assets/", "/assets", "/../../etc/passwd", "/%2e%2e/%2e%2e/etc/passwd", "/api/list_projects",
                     "/api/x", "/events/"] {
            let response = get(port, path);
            assert_eq!(split_response(&response), ("HTTP/1.1 404 Not Found".to_string(),
                vec!["Content-Type: text/plain; charset=utf-8".to_string(), format!("Content-Length: {}", format!("없는 파일이다: {path}").len()),
                     "Connection: close".to_string()],
                format!("없는 파일이다: {path}")), "{path}");
        }
        let absolute = exchange(port, format!("POST http://evil.example/api/run HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes());
        assert!(absolute.starts_with("HTTP/1.1 404 Not Found\r\n"), "{absolute}");
        let post = exchange(port, format!("POST /x HTTP/1.1\r\nHost: {}\r\nX-Manager-Client: browser\r\nContent-Length: 2\r\n\r\n{{}}",
                                          host(port)).as_bytes());
        assert!(post.starts_with("HTTP/1.1 404 Not Found\r\n") && post.ends_with("없는 파일이다: /x"), "{post}");
    }

    /// 손님 표시 없는 요청(사전 확인 없이 보낼 수 있는 text/plain 폼 꼴 포함)은 부르기 전에 거절한다.
    #[test]
    fn a_post_without_the_client_marker_is_refused_before_the_method_runs() {
        let server = TestServer::start("marker-none");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "done\n"}}));
        let body = json!({"args": [home.path(), ["config", "repo", "list"]]}).to_string();
        let request = format!("POST /api/run HTTP/1.1\r\nHost: {}\r\nContent-Type: text/plain\r\nOrigin: http://evil.example\r\n\
                               Content-Length: {}\r\n\r\n{body}", host(server.port), body.len());
        let response = json_body(&exchange(server.port, request.as_bytes()));
        assert_eq!(response, json!({"error": {"kind": "not-allowed",
            "message": "X-Manager-Client 머리가 없거나 모르는 값이라 부르지 않았다 — 이 서버의 이름은 관리자 화면(창·브라우저)만 부른다.",
            "stderr": "", "rc": 2}}));
        assert!(home.calls().is_empty());
    }

    #[test]
    fn an_unknown_client_marker_is_refused_too() {
        let server = TestServer::start("marker-unknown");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "done\n"}}));
        for client in ["curl", "Window", "BROWSER", "", "window, browser"] {
            let response = server.post_as("run", json!([home.path(), ["config", "repo", "list"]]), Some(client));
            assert_eq!(error_of(&response).0, "not-allowed", "{client:?}");
            assert!(error_of(&response).1.starts_with("X-Manager-Client 머리가"), "{client:?}");
        }
        assert!(home.calls().is_empty());
    }

    #[test]
    fn the_two_markers_the_screen_sends_are_the_ones_that_pass() {
        let server = TestServer::start("marker-pass");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "{\"schema\":2}"}}));
        for client in ["window", "browser"] {
            assert_eq!(server.post_as("status", json!([home.path(), false, false, false]), Some(client)), json!({"schema": 2}));
        }
        assert_eq!(home.calls().len(), 2);
    }

    #[test]
    fn an_unknown_name_is_refused_with_a_reason() {
        let server = TestServer::start("unknown-name");
        for name in ["rm_rf", "upstream_show", "latest_tags", "ctx_capacity", "_projects", "a/b", ""] {
            let response = server.post(name, json!([]));
            assert_eq!(response, json!({"error": {"kind": "not-allowed",
                "message": format!("화면이 부르는 브리지 이름이 아니다: '{name}'"), "stderr": "", "rc": 2}}), "{name}");
        }
    }

    /// 본문 꼴이 틀린 요청에도 응답이 있다(Python 판은 연결을 끊었다).
    #[test]
    fn a_malformed_body_is_answered_with_an_error() {
        let server = TestServer::start("body-shape");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "{\"schema\":2}"}}));
        let port = server.port;
        let shape = |reason: &str| format!("요청 본문이 {{\"args\":[…]}} 꼴의 JSON 객체가 아니다: {reason}");
        let cases = [
            ("list_projects", "nope".to_string(), shape("expected ident at line 1 column 2")),
            ("list_projects", "[1]".to_string(), shape("객체가 아니다")),
            ("list_projects", r#"{"args":"s"}"#.to_string(), shape("args 가 배열이 아니다")),
            ("list_projects", r#"{"args":[1]}"#.to_string(), "list_projects 의 인자가 화면이 보내는 꼴이 아니다: [1]".to_string()),
            ("status", json!({"args": [7, false, false, false]}).to_string(),
             "status 의 인자가 화면이 보내는 꼴이 아니다: [7,false,false,false]".to_string()),
            ("status", json!({"args": [home.path(), "no", false, false]}).to_string(),
             format!("status 의 인자가 화면이 보내는 꼴이 아니다: [{},\"no\",false,false]", serde_json::to_string(&home.path()).expect("글"))),
            ("status", json!({"args": [home.path()]}).to_string(),
             format!("status 의 인자가 화면이 보내는 꼴이 아니다: [{}]", serde_json::to_string(&home.path()).expect("글"))),
            ("run", json!({"args": [home.path(), "status"]}).to_string(),
             format!("run 의 인자가 화면이 보내는 꼴이 아니다: [{},\"status\"]", serde_json::to_string(&home.path()).expect("글"))),
        ];
        for (name, body, message) in cases {
            let response = json_body(&post_raw(port, name, &body, Some("browser")));
            assert_eq!(response, json!({"error": {"kind": "not-allowed", "message": message, "stderr": "", "rc": 2}}), "{body}");
        }
        assert!(home.calls().is_empty());
        let empty = exchange(port, format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nX-Manager-Client: browser\r\n\r\n", host(port)).as_bytes());
        assert_eq!(json_body(&empty), json!({"projects": []}));
        let no_args = json_body(&post_raw(port, "list_projects", "{}", Some("browser")));
        assert_eq!(no_args, json!({"projects": []}));
    }

    /// 거짓·큰 Content-Length, 잘린 본문, 큰 머리, 엉뚱한 요청 줄, `Transfer-Encoding` 뒤에도 서버는 다음 요청에 답한다.
    #[test]
    fn hostile_requests_never_stop_the_server() {
        let server = TestServer::start("hostile");
        let port = server.port;
        let too_large = format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nX-Manager-Client: browser\r\nContent-Length: 2000000\r\n\r\n", host(port));
        let response = json_body(&exchange(port, too_large.as_bytes()));
        assert_eq!(response, json!({"error": {"kind": "not-allowed", "message": "요청 본문이 1048576 바이트를 넘어 부르지 않았다.",
                                              "stderr": "", "rc": 2}}));
        for length in ["1000000000000", "18446744073709551615", "1000000000000000000000000000000", "9000000000000000"] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
            stream.set_read_timeout(Some(IO_TIMEOUT)).expect("상한");
            let request = format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nX-Manager-Client: browser\r\nContent-Length: {length}\r\n\r\nabc",
                                  host(port));
            stream.write_all(request.as_bytes()).expect("쓰기");
            stream.shutdown(std::net::Shutdown::Write).expect("닫기");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("답");
            assert!(answer.contains("요청 본문이 1048576 바이트를 넘어 부르지 않았다."), "{length}: {answer}");
        }
        for broken in [
            format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nContent-Length: -1\r\n\r\n", host(port)),
            format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab", host(port)),
            "GARBAGE\r\n\r\n".to_string(),
            "GET / HTTP/9\r\n\r\n".to_string(),
            "\u{0}\u{1}\u{2}\r\n\r\n".to_string(),
        ] {
            let answer = exchange(port, broken.as_bytes());
            assert!(answer.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{broken:?}: {answer}");
        }
        let chunked = exchange(port, format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
                                             host(port)).as_bytes());
        assert!(chunked.starts_with("HTTP/1.1 411 Length Required\r\n"), "{chunked}");
        let huge_head = exchange(port, format!("GET / HTTP/1.1\r\nHost: {}\r\nX-Pad: {}\r\n\r\n", host(port), "a".repeat(20_000)).as_bytes());
        assert!(huge_head.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"), "{huge_head}");
        for cut in [format!("POST /api/list_projects HTTP/1.1\r\nHost: {}\r\nX-Manager-Client: browser\r\nContent-Length: 100\r\n\r\n{{\"ar",
                            host(port)), "GET / HTT".to_string(), String::new()] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
            stream.set_read_timeout(Some(IO_TIMEOUT)).expect("상한");
            stream.write_all(cut.as_bytes()).expect("쓰기");
            stream.shutdown(std::net::Shutdown::Write).expect("닫기");
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).expect("답");
            assert!(answer.is_empty(), "{cut:?}: {}", String::from_utf8_lossy(&answer));
        }
        assert_eq!(server.post("list_projects", json!([])), json!({"projects": []}));
        assert!(get(port, "/").starts_with("HTTP/1.1 200 OK\r\n"));
    }
}

/// 시험용 폴더 고르기 — 정한 답을 돌려준다.
struct Picker(Result<Option<PathBuf>, String>);

impl FolderPicker for Picker {
    fn pick(&self) -> Result<Option<PathBuf>, String> {
        self.0.clone()
    }
}

mod http_rules_folder_dialog {
    use super::*;

    fn with_picker(name: &str, answer: Result<Option<PathBuf>, String>) -> TestServer {
        TestServer::start_with(name, Limits::DEFAULT, Some(Arc::new(Picker(answer))))
    }

    /// 폴더 고르기는 창 손님만 연다 — 표시 요구가 창 전용 판정을 덮지 않는다.
    #[test]
    fn the_folder_dialog_is_window_only_and_answers_choice_and_cancel() {
        let chosen = with_picker("pick-chosen", Ok(Some(PathBuf::from("/골라진/폴더"))));
        let refused = chosen.post_as("pick_folder", json!([]), Some("browser"));
        assert_eq!(refused, json!({"error": {"kind": "not-allowed",
            "message": "폴더 고르기 대화상자는 창에서만 열린다 — 브라우저에서는 경로를 직접 입력하라.", "stderr": "", "rc": 2}}));
        assert_eq!(chosen.post_as("pick_folder", json!([]), Some("window")), json!({"path": "/골라진/폴더"}));
        let cancelled = with_picker("pick-cancel", Ok(None));
        assert_eq!(cancelled.post_as("pick_folder", json!([]), Some("window")).to_string(), r#"{"path":null}"#);
        let broken = with_picker("pick-broken", Err("대화 상자 없음".to_string()));
        assert_eq!(broken.post_as("pick_folder", json!([]), Some("window")), json!({"error": {"kind": "spawn",
            "message": "폴더 고르기 대화를 열지 못했다: 대화 상자 없음", "stderr": "", "rc": null}}));
        let none = TestServer::start("pick-none");
        assert_eq!(none.post_as("pick_folder", json!([]), Some("window")), json!({"error": {"kind": "not-allowed",
            "message": "이 실행에는 폴더 고르기 대화가 없다. 경로를 직접 입력하라.", "stderr": "", "rc": 2}}));
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_folder_that_is_not_utf8_is_an_invalid_path() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/a\xffb".to_vec()));
        let server = with_picker("pick-utf8", Ok(Some(path)));
        assert_eq!(server.post_as("pick_folder", json!([]), Some("window")), json!({"error": {"kind": "invalid-path",
            "message": "고른 폴더 경로가 UTF-8 이 아니다: /a\u{fffd}b", "stderr": "", "rc": null}}));
    }
}

mod registry_calls {
    use super::*;

    #[test]
    fn list_add_remove_round_trip() {
        let server = TestServer::start("registry-round-trip");
        let home = server.home("demo");
        assert_eq!(server.post("list_projects", json!([])), json!({"projects": []}));
        let added = server.post("add_project", json!([home.path()]));
        assert_eq!(added, json!({"projects": [{"path": home.path(), "name": "demo"}]}));
        assert_eq!(server.post("list_projects", json!([])), added);
        assert_eq!(std::fs::read_to_string(server.registry()).expect("등록부"),
                   format!("[\n  {}\n]\n", serde_json::to_string(&home.path()).expect("글")));
        assert_eq!(server.post("remove_project", json!([home.path()])), json!({"projects": []}));
        assert!(home.home.join(".project_manager").is_dir());
    }

    /// 창 손님이 더한 것을 브라우저 손님이 본다 — 서버 하나에 값은 한 벌이다.
    #[test]
    fn the_window_and_the_browser_share_one_registry() {
        let server = TestServer::start("registry-shared");
        let home = server.home("demo");
        server.post_as("add_project", json!([home.path()]), Some("window"));
        assert_eq!(server.post_as("list_projects", json!([]), Some("browser")),
                   json!({"projects": [{"path": home.path(), "name": "demo"}]}));
    }

    /// 같은 서버에 겹친 더하기가 모두 남는다.
    #[test]
    fn concurrent_adds_all_stay() {
        let server = TestServer::start("registry-concurrent");
        let homes: Vec<String> = (0..8).map(|index| server.home(&format!("h{index}")).path()).collect();
        let port = server.port;
        let threads: Vec<_> = homes.iter().cloned()
            .map(|home| std::thread::spawn(move || post_as(port, "add_project", json!([home]), Some("browser"))))
            .collect();
        for thread in threads {
            let added = thread.join().expect("스레드");
            assert!(added.get("error").is_none(), "{added}");
        }
        let listed = server.post("list_projects", json!([]));
        let mut paths: Vec<String> = listed["projects"].as_array().expect("목록").iter().map(|row| row["path"].as_str().expect("글").to_string()).collect();
        paths.sort();
        assert_eq!(paths, homes);
    }

    #[test]
    fn a_refused_registration_comes_back_as_an_error_dict() {
        let server = TestServer::start("registry-refused");
        let plain = server.root.0.join("plain");
        std::fs::create_dir_all(&plain).expect("폴더");
        assert_eq!(server.post("add_project", json!([text(&plain)])), json!({"error": {"kind": "invalid-path",
            "message": format!("PM 홈이 아니다 (.project_manager/ 없음): {}", text(&plain)), "stderr": "", "rc": null}}));
        assert_eq!(error_of(&server.post("add_project", json!([""]))).1, "PM 홈 경로가 비었다");
        assert!(!server.registry().exists());
    }

    #[test]
    fn an_unreadable_registry_surfaces_as_an_error_dict() {
        let server = TestServer::start("registry-unreadable");
        std::fs::create_dir_all(server.registry().parent().expect("부모")).expect("폴더");
        std::fs::write(server.registry(), "not json").expect("등록부");
        let response = server.post("list_projects", json!([]));
        assert_eq!(response, json!({"error": {"kind": "invalid-path",
            "message": format!("등록부가 JSON 이 아니다: {} (expected ident at line 1 column 2)", text(&server.registry())),
            "stderr": "", "rc": null}}));
    }

    /// 실패는 null·빈 객체·빈 목록이 아니라 언제나 오류 JSON 이다.
    #[test]
    fn failures_are_never_answered_with_none_or_an_empty_value() {
        let server = TestServer::start("registry-never-empty");
        std::fs::create_dir_all(server.registry()).expect("폴더인 등록부");
        let plain = text(&server.root.0.join("absent"));
        let failing = [
            ("list_projects", json!([])),
            ("add_project", json!([plain])),
            ("remove_project", json!([plain])),
            ("status", json!([plain, false, false, false])),
            ("conf_keys", json!([plain])),
            ("conf_values", json!([plain])),
            ("run", json!([plain, ["config", "repo", "list"]])),
        ];
        for (name, args) in failing {
            let response = server.post(name, args);
            let (kind, message, _, _) = error_of(&response);
            assert!(!kind.is_empty() && !message.is_empty(), "{name}: {response}");
        }
    }
}

mod write_lock {
    use super::*;

    /// 오래 도는 `run` 하나를 띄운다 — 가짜 pm 이 기록을 남긴 뒤 `release` 파일이 생길 때까지 기다린다.
    fn start_long_run(server: &TestServer, home: &TestHome, release: &std::path::Path) -> std::thread::JoinHandle<Value> {
        home.script(json!({
            "config repo add": {"wait_for": text(release), "stdout": "done\n"},
            "config status": {"stdout": "{\"schema\":2}"},
            "config": {"stdout": "other\n"},
            "": {"stdout": "{\"schema\":2}"},
        }));
        let (port, path) = (server.port, home.path());
        let thread = std::thread::spawn(move || post_as(port, "run", json!([path, ["config", "repo", "add", "app"]]), Some("browser")));
        wait_until("오래 도는 run 의 시작", || !home.calls().is_empty());
        thread
    }

    fn busy(key: &str) -> Value {
        json!({"error": {"kind": "not-allowed",
            "message": format!("{key} 에 저장·적용(run)이 도는 중이라 이 요청은 부르지 않았다 — 끝난 뒤 다시 불러라."), "stderr": "", "rc": 2}})
    }

    #[test]
    fn a_read_or_write_of_the_busy_project_is_refused_with_a_reason() {
        let server = TestServer::start("lock-busy");
        let home = server.home("demo");
        let release = server.root.0.join("release");
        let running = start_long_run(&server, &home, &release);
        let key = home.path();
        assert_eq!(server.post("status", json!([key, false, false, false])), busy(&key));
        assert_eq!(server.post("run", json!([key, ["config", "repo", "list"]])), busy(&key));
        assert_eq!(server.post("conf_values", json!([key])), busy(&key));
        assert_eq!(server.post("session_list", json!([key])), busy(&key));
        assert_eq!(server.post("ticket_list", json!([key, true])), busy(&key));
        assert_eq!(server.post("ticket_show", json!([key, "T-0421", false])), busy(&key));
        assert_eq!(server.post("preview", json!([key, ["board", "reid", "T-0012=T-0112"]])), busy(&key));
        assert_eq!(server.post("conf_keys", json!([key])), busy(&key));
        assert_eq!(server.post("add_project", json!([key])), busy(&key));
        assert_eq!(server.post("remove_project", json!([key])), busy(&key));
        assert_eq!(home.calls().len(), 1, "거절했는데 띄웠다");
        std::fs::write(&release, "").expect("끝내기");
        assert_eq!(running.join().expect("스레드"), json!({"rc": 0, "stdout": "done\n", "stderr": ""}));
        assert_eq!(server.post("run", json!([key, ["config", "repo", "list"]])), json!({"rc": 0, "stdout": "other\n", "stderr": ""}));
    }

    /// 다른 프로젝트와 키 없는 호출은 그대로 돈다. 같은 홈을 다른 글(끝 `/`)로 부르면 막지 않는다(키는 받은 글 그대로다).
    #[test]
    fn another_project_keeps_working_while_one_is_busy() {
        let server = TestServer::start("lock-other");
        let home = server.home("demo");
        let other = server.home("other");
        other.script(json!({"": {"stdout": "{\"schema\":2}"}}));
        let release = server.root.0.join("release");
        let running = start_long_run(&server, &home, &release);
        assert_eq!(server.post("status", json!([other.path(), false, false, false])), json!({"schema": 2}));
        assert_eq!(server.post("list_projects", json!([])), json!({"projects": []}));
        assert_eq!(server.post("status", json!([format!("{}/", home.path()), false, false, false])), json!({"schema": 2}));
        std::fs::write(&release, "").expect("끝내기");
        running.join().expect("스레드");
    }
}

mod event_stream {
    use super::*;

    /// 멈춘 뒤 열린 스트림이 끝나기까지의 전체 상한.
    const STOP_LIMIT: Duration = Duration::from_secs(5);

    const STREAM_HEAD: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";

    fn subscribe(port: u16) -> BufReader<TcpStream> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
        stream.set_read_timeout(Some(IO_TIMEOUT)).expect("상한");
        stream.write_all(format!("GET /events?x=1 HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes()).expect("요청");
        let mut reader = BufReader::new(stream);
        let mut head = vec![0u8; STREAM_HEAD.len()];
        reader.read_exact(&mut head).expect("머리");
        assert_eq!(String::from_utf8(head).expect("UTF-8"), STREAM_HEAD);
        reader
    }

    /// 빈 줄로 끝나는 알림 한 덩이(`: keep-alive` 나 `data: …`).
    fn next_block(reader: &mut BufReader<TcpStream>) -> String {
        let mut block = String::new();
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).expect("줄") > 0, "스트림이 끝났다");
            if line == "\n" {
                return block;
            }
            block.push_str(&line);
        }
    }

    fn next_data(reader: &mut BufReader<TcpStream>) -> String {
        loop {
            let block = next_block(reader);
            if block != ": keep-alive\n" {
                return block;
            }
        }
    }

    #[test]
    fn a_finished_run_shows_up_on_the_one_event_stream() {
        let server = TestServer::start("events");
        let home = server.home("demo");
        home.script(json!({"": {"stdout": "done\n"}}));
        let mut stream = subscribe(server.port);
        let started = Instant::now();
        assert_eq!(next_block(&mut stream), ": keep-alive\n");
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        wait_until("구독 하나", || server.listeners() == 1);
        server.post("run", json!([home.path(), ["config", "repo", "list"]]));
        let event = json!({"name": "run", "path": home.path()}).to_string();
        assert_eq!(next_data(&mut stream), format!("data: {event}\n"));
        server.post("run", json!([home.path(), ["board", "edit", "--json", "T-0421", "--move-to=coupon"]]));
        assert_eq!(next_data(&mut stream), format!("data: {event}\n"), "고치는 명령도 쓰기다");
        server.post("run", json!([home.path(), ["config", "whoami"]]));
        assert_eq!(next_data(&mut stream), format!("data: {event}\n"), "허용 밖 run 도 실행에 들어간 쓰기라 알린다");
        server.post("status", json!([home.path(), "no", false, false]));
        server.post("conf_save", json!([home.path()]));
        // 보기만 하는 호출은 다른 화면이 다시 읽게 하지 않는다.
        server.post("session_list", json!([home.path()]));
        server.post("ticket_list", json!([home.path(), false]));
        server.post("ticket_show", json!([home.path(), "T-0421", true]));
        server.post("preview", json!([home.path(), ["board", "reid", "T-0012=T-0112"]]));
        server.post("run", json!([format!("{}x", home.path()), ["config", "repo", "list"]]));
        let other = json!({"name": "run", "path": format!("{}x", home.path())}).to_string();
        assert_eq!(next_data(&mut stream), format!("data: {other}\n"), "거절한 요청은 알림이 없다");
    }

    /// 쓰기 중 거절은 알림이 없다.
    #[test]
    fn a_busy_refusal_sends_no_event() {
        let server = TestServer::start("events-busy");
        let home = server.home("demo");
        let release = server.root.0.join("release");
        home.script(json!({"config repo add": {"wait_for": text(&release)}, "": {"stdout": "x"}}));
        let mut stream = subscribe(server.port);
        let (port, path) = (server.port, home.path());
        let running = std::thread::spawn(move || post_as(port, "run", json!([path, ["config", "repo", "add", "app"]]), Some("browser")));
        wait_until("오래 도는 run 의 시작", || !home.calls().is_empty());
        assert_eq!(error_of(&server.post("run", json!([home.path(), ["config", "repo", "list"]]))).0, "not-allowed");
        std::fs::write(&release, "").expect("끝내기");
        running.join().expect("스레드");
        let event = json!({"name": "run", "path": home.path()}).to_string();
        assert_eq!(next_data(&mut stream), format!("data: {event}\n"));
        server.post("run", json!([format!("{}x", home.path()), ["config", "repo", "list"]]));
        assert_eq!(next_data(&mut stream), format!("data: {}\n", json!({"name": "run", "path": format!("{}x", home.path())})));
    }

    /// 머리를 받은 뒤 끊긴 손님의 구독은 풀린다.
    #[test]
    fn an_event_stream_cut_off_after_its_headers_still_unsubscribes() {
        let server = TestServer::start("events-cut");
        let stream = subscribe(server.port);
        wait_until("구독 하나", || server.listeners() == 1);
        drop(stream);
        wait_until("구독 풀림", || server.listeners() == 0);
    }

    /// 서버를 멈추면 열린 스트림이 끝난다(손님이 EOF 를 받는다).
    #[test]
    fn stopping_the_server_ends_open_streams() {
        let mut server = TestServer::start("events-stop");
        let mut stream = subscribe(server.port);
        wait_until("구독 하나", || server.listeners() == 1);
        server.server.take().expect("서버").stop();
        // keep-alive 가 올 때마다 읽기 상한이 새로 시작되므로 전체 상한을 따로 둔다 — 멈춤이 스트림을 끝내지 못하면 5초 안에 실패한다.
        let deadline = Instant::now() + STOP_LIMIT;
        let mut received = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "멈춘 뒤 {STOP_LIMIT:?} 안에 스트림이 끝나지 않았다");
            stream.get_mut().set_read_timeout(Some(left)).expect("상한");
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => received.extend_from_slice(&chunk[..count]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    panic!("멈춘 뒤 {STOP_LIMIT:?} 안에 스트림이 끝나지 않았다")
                }
                Err(error) => panic!("스트림 읽기 실패: {error}"),
            }
        }
        let rest = String::from_utf8(received).expect("UTF-8");
        assert!(rest.chars().all(|c| ": keep-alive\n".contains(c)), "{rest}");
        // 다른 시험이 띄우던 자식이 exec 하기 전까지 열린 포트를 잠깐 물려받는다.
        wait_until("멈춘 뒤의 연결 거절", || TcpStream::connect(("127.0.0.1", server.port)).is_err());
    }
}

mod call_observer {
    use super::*;
    use pm_manager_backend::{CallObserver, Server, ServerOptions};
    use std::sync::Mutex;

    /// 받은 호출을 차례대로 적는 관찰자.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, Option<String>, Value)>>);

    impl CallObserver for Recorder {
        fn answered(&self, name: &str, client: Option<&str>, reply: &Value) {
            self.0.lock().expect("기록").push((name.to_string(), client.map(str::to_string), reply.clone()));
        }
    }

    /// 관찰자는 답한 `/api` 호출마다 이름·손님 표시·보낸 응답 그대로를 받는다(거절한 호출 포함). 정적 파일은 받지 않는다.
    #[test]
    fn the_observer_sees_every_answered_api_call_with_its_client_and_reply() {
        let root = Scratch::new("observer");
        let recorder = Arc::new(Recorder::default());
        let options = ServerOptions {
            port: 0,
            registry: Some(root.0.join("projects.json")),
            assets: assets(),
            folder_picker: None,
            env: test_env(&root.0, &[]),
            limits: Limits::DEFAULT,
            observer: Some(recorder.clone()),
            pm: root.0.join("desktop").join("pm"),
        };
        let server = Server::start(options).expect("서버");
        let port = server.port();
        let window_reply = post_as(port, "list_projects", json!([]), Some("window"));
        let browser_reply = post_as(port, "pick_folder", json!([]), Some("browser"));
        assert!(get(port, "/").starts_with("HTTP/1.1 200 OK\r\n"));
        wait_until("호출 둘", || recorder.0.lock().expect("기록").len() == 2);
        let seen = recorder.0.lock().expect("기록").clone();
        assert_eq!(seen, [
            ("list_projects".to_string(), Some("window".to_string()), window_reply),
            ("pick_folder".to_string(), Some("browser".to_string()), browser_reply),
        ]);
        assert_eq!(seen[0].2, json!({"projects": []}));
        assert!(!root.0.join("projects.json").exists(), "목록 읽기가 등록부를 만들었다");
        server.stop();
    }
}

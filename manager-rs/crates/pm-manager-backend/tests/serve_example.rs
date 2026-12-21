//! 개발용 서버 `pm-manager-serve` — 주소 줄, 인자 오류, 화면 산출물 없는 폴더, 끊긴 손님 뒤 표준 오류. 언제나 시험 폴더의 등록부와
//! HOME 으로 띄우고 창을 열지 않는다.

mod common;

use common::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn serve_example() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pm-manager-serve"))
}

fn command(root: &Path) -> Command {
    let mut command = Command::new(serve_example());
    command.env_clear().env("HOME", root).env("USERPROFILE", root).current_dir(root);
    if cfg!(windows) {
        for name in ["SystemRoot", "windir"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    command
}

fn dist(root: &Path) -> PathBuf {
    let dist = root.join("dist");
    std::fs::create_dir_all(dist.join("assets")).expect("화면 폴더");
    std::fs::write(dist.join("index.html"), INDEX).expect("index.html");
    std::fs::write(dist.join("assets").join("app.js"), "console.log(1)").expect("app.js");
    dist
}

/// 띄운 예제 하나 — 버리면 끊고 기다린다(이 시험이 띄운 자식만).
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|status| status.is_none()) {
            self.0.kill().expect("예제 끊기");
        }
        self.0.wait().expect("예제 기다리기");
    }
}

fn start(root: &Path) -> (Running, String, u16) {
    let child = command(root)
        .args(["--dist".as_ref(), dist(root).as_os_str(), "--registry".as_ref(), root.join("projects.json").as_os_str(), "--pm".as_ref(),
               root.join("pm").as_os_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("예제 띄우기");
    let mut running = Running(child);
    let mut line = String::new();
    BufReader::new(running.0.stdout.as_mut().expect("표준 출력")).read_line(&mut line).expect("주소 줄");
    let port = line.trim_end().rsplit(':').next().and_then(|port| port.parse().ok()).expect("주소 줄의 포트");
    (running, line, port)
}

fn finish(mut running: Running) -> (String, String) {
    running.0.kill().expect("예제 끊기");
    running.0.wait().expect("예제 기다리기");
    let mut stdout = String::new();
    running.0.stdout.take().expect("표준 출력").read_to_string(&mut stdout).expect("표준 출력 읽기");
    let mut stderr = String::new();
    running.0.stderr.take().expect("표준 오류").read_to_string(&mut stderr).expect("표준 오류 읽기");
    (stdout, stderr)
}

mod serve_example {
    use super::*;

    /// 주소는 표준 출력에 한 번 나오고 그 주소가 화면을 낸다.
    #[test]
    fn the_running_server_says_its_address_once_on_stdout() {
        let root = Scratch::new("serve-address");
        let (running, line, port) = start(&root.0);
        assert_eq!(line, format!("관리자 주소: http://127.0.0.1:{port}\n"));
        let page = get(port, "/");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n") && page.ends_with(INDEX), "{page}");
        assert_eq!(post_as(port, "list_projects", serde_json::json!([]), Some("browser")), serde_json::json!({"projects": []}));
        let (rest, _) = finish(running);
        assert_eq!(rest, "", "주소 줄 뒤에 표준 출력이 더 있다");
        assert!(!root.0.join(".config").exists(), "사용자 자리 등록부를 건드렸다");
    }

    #[test]
    fn wrong_arguments_end_with_the_usage_and_code_2() {
        let root = Scratch::new("serve-usage");
        let dist = dist(&root.0);
        let (dist, registry, pm) = (dist.to_str().expect("UTF-8"), root.0.join("r.json"), root.0.join("pm"));
        let (registry, pm) = (registry.to_str().expect("UTF-8"), pm.to_str().expect("UTF-8"));
        let cases: [(&[&str], &str); 7] = [
            (&[], "--dist 가 없다"),
            (&["--dist", dist], "--registry 가 없다"),
            (&["--dist", dist, "--registry", registry], "--pm 이 없다"),
            (&["--dist", dist, "--registry", registry, "--pm", pm, "--port", "x"], "--port 는 0~65535 정수다: x"),
            (&["--dist", dist, "--registry", registry, "--pm", pm, "--port", "70000"], "--port 는 0~65535 정수다: 70000"),
            (&["--dist", dist, "--dist", dist, "--registry", registry], "--dist 를 두 번 받았다"),
            (&["--dist", dist, "--registry", registry, "--open"], "모르는 인자: --open"),
        ];
        for (args, reason) in cases {
            let output = command(&root.0).args(args).output().expect("예제");
            assert_eq!(output.status.code(), Some(2), "{args:?}");
            assert_eq!(String::from_utf8(output.stderr).expect("UTF-8"),
                       format!("사용법: pm-manager-serve --dist <화면 산출물 폴더> --registry <등록부 파일> --pm <실행 파일> [--port <번호>]\n{reason}\n"));
            assert!(output.stdout.is_empty());
        }
        let no_value = command(&root.0).args(["--dist"]).output().expect("예제");
        assert_eq!(no_value.status.code(), Some(2));
    }

    #[test]
    fn a_folder_without_index_html_does_not_start() {
        let root = Scratch::new("serve-no-index");
        let empty = root.0.join("empty");
        std::fs::create_dir_all(&empty).expect("폴더");
        let output = command(&root.0)
            .args(["--dist".as_ref(), empty.as_os_str(), "--registry".as_ref(), root.0.join("r.json").as_os_str(), "--pm".as_ref(), root.0.join("pm").as_os_str()])
            .output().expect("예제");
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8(output.stderr).expect("UTF-8"), format!("[중단] 화면 산출물 폴더에 index.html 이 없다: {}\n", empty.display()));
        assert!(output.stdout.is_empty());
    }

    /// 응답 중이나 알림 스트림 중에 끊은 손님은 표준 오류에 남지 않는다.
    #[test]
    fn clients_that_hang_up_leave_nothing_on_stderr() {
        let root = Scratch::new("serve-hang-up");
        let (running, _, port) = start(&root.0);
        for _ in 0..5 {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
            stream.write_all(format!("GET /assets/app.js HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes()).expect("요청");
            drop(stream);
        }
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
        stream.set_read_timeout(Some(IO_TIMEOUT)).expect("상한");
        stream.write_all(format!("GET /events HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes()).expect("요청");
        let mut head = [0u8; 16];
        stream.read_exact(&mut head).expect("머리");
        drop(stream);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(get(port, "/").starts_with("HTTP/1.1 200 OK\r\n"));
        let (_, stderr) = finish(running);
        assert_eq!(stderr, "");
    }
}

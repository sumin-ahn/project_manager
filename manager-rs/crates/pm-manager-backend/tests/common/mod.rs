//! 뒤쪽 시험 공용 — 시험 폴더, 가짜 pm 을 둔 시험 홈, 시험 서버, 원시 HTTP 손님. 시험은 Python 을 돌리지 않고 창을 띄우지 않으며
//! 등록부는 언제나 시험 폴더의 파일이다.
#![allow(dead_code)]

#[path = "../../../../../crates/pm-infra/tests/support/fake_exec.rs"]
pub mod fake_exec;

use pm_manager_backend::{Assets, FolderPicker, Limits, Server, ServerOptions};
use serde_json::Value;
use std::borrow::Cow;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const INDEX: &str = "<html>화면</html>";
pub const IO_TIMEOUT: Duration = Duration::from_secs(20);
/// 기다리는 조건을 다시 보는 간격과 상한.
const POLL: Duration = Duration::from_millis(10);
pub const WAIT_LIMIT: Duration = Duration::from_secs(20);

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 다른 폴더(cargo 의 시험 임시 폴더 아래). 버릴 때 지운다(실패 길 포함).
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("pm-manager-backend")
            .join(format!("{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("남은 시험 폴더");
        }
        std::fs::create_dir_all(&root).expect("시험 폴더");
        Scratch(std::fs::canonicalize(&root).map(strip_verbatim).expect("시험 폴더 풀기"))
    }
}

/// Windows `canonicalize` 의 `\\?\` 머리를 뗀다(뒤쪽의 경로 풀기와 같은 꼴).
fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(stripped) => PathBuf::from(stripped),
        None => path,
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        writable(&self.0);
        let removed = std::fs::remove_dir_all(&self.0);
        // 이미 실패해 풀리는 중이면 정리 실패로 두 번째 panic(프로세스 중단)을 내지 않는다 — 앞 실패가 시험 결과다.
        if !std::thread::panicking() {
            removed.expect("시험 폴더 정리");
        }
    }
}

#[cfg(unix)]
fn writable(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o755)).expect("권한");
            writable(&entry.path());
        }
    }
}

pub fn text(path: &Path) -> String {
    path.to_str().expect("시험 경로는 UTF-8").to_string()
}

/// 시험 홈(표시 폴더만). 서버의 pm 이 `--home` 값으로 대본을 고른다. 대본과 부른 기록은 홈 밖(같은 부모)에 있다.
pub struct TestHome {
    pub home: PathBuf,
}

pub fn fake_pm() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pm-manager-fake-pm"))
}

/// 시험 서버의 pm 자리(시험 폴더의 `desktop/` 아래, 데스크톱 앱 옆 pm 꼴). 모든 홈과 새 프로젝트를 이 하나로 부른다.
pub fn server_pm(root: &Path) -> PathBuf {
    pm_manager_backend::pm_beside(&root.join("desktop").join("pm-desktop"))
}

impl TestHome {
    pub fn new(root: &Path, name: &str) -> TestHome {
        let home = root.join(name);
        std::fs::create_dir_all(home.join(".project_manager")).expect("시험 홈");
        TestHome { home }
    }

    pub fn path(&self) -> String {
        text(&self.home)
    }

    pub fn script(&self, script: Value) {
        std::fs::write(format!("{}.fake-pm.json", self.path()), script.to_string()).expect("대본");
    }

    /// 가짜 pm 이 부른 기록(`{"argv","cwd"}` 줄). 띄움 0 은 빈 목록이다.
    pub fn calls(&self) -> Vec<Value> {
        match std::fs::read_to_string(format!("{}.fake-pm-calls.jsonl", self.path())) {
            Ok(body) => body.lines().map(|line| serde_json::from_str(line).expect("기록 줄")).collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("기록을 읽지 못했다: {error}"),
        }
    }

    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.calls()
            .iter()
            .map(|call| call["argv"].as_array().expect("argv").iter().map(|arg| arg.as_str().expect("글").to_string()).collect())
            .collect()
    }

    /// 홈 아래 모든 파일·폴더(상대 이름과 바이트).
    pub fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, folder: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(folder).expect("목록") {
                let path = entry.expect("항목").path();
                let name = path.strip_prefix(root).expect("상대").to_string_lossy().into_owned();
                if path.is_dir() {
                    out.push((format!("{name}/"), Vec::new()));
                    walk(root, &path, out);
                } else {
                    out.push((name, std::fs::read(&path).expect("파일")));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.home, &self.home, &mut out);
        out.sort();
        out
    }
}

/// 시험 서버의 환경 — HOME 은 시험 폴더, PATH 는 비운다(가짜 pm 은 절대 경로로 띄운다).
pub fn test_env(root: &Path, more: &[(&str, &str)]) -> pm_infra::env::Env {
    let mut pairs = vec![("HOME".to_string(), text(root)), ("USERPROFILE".to_string(), text(root))];
    pairs.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    if cfg!(windows) {
        for name in ["SystemRoot", "SYSTEMROOT", "windir"] {
            if let Some(value) = std::env::var_os(name) {
                pairs.push((name.to_string(), value.to_string_lossy().into_owned()));
            }
        }
    }
    pm_infra::env::Env::from_pairs(pairs)
}

pub fn assets() -> Assets {
    Assets::from_files(vec![
        ("index.html".to_string(), Cow::Borrowed(INDEX.as_bytes())),
        ("assets/app.js".to_string(), Cow::Borrowed(&b"console.log(1)"[..])),
        ("assets/app.wasm".to_string(), Cow::Borrowed(&b"\0asm\x01\0\0\0"[..])),
        ("assets/app.css".to_string(), Cow::Borrowed(&b"body{}"[..])),
        ("icon.svg".to_string(), Cow::Borrowed(&b"<svg/>"[..])),
        ("favicon.ico".to_string(), Cow::Borrowed(&b"\0\0\x01\0"[..])),
    ])
    .expect("화면 표")
}

pub struct TestServer {
    pub server: Option<Server>,
    pub port: u16,
    pub root: Scratch,
}

impl TestServer {
    pub fn start(name: &str) -> TestServer {
        Self::start_with(name, Limits::DEFAULT, None)
    }

    pub fn start_with(name: &str, limits: Limits, folder_picker: Option<Arc<dyn FolderPicker>>) -> TestServer {
        Self::launch(name, limits, folder_picker, &[])
    }

    /// 앱이 이 변수들도 든 환경에서 뜬 서버.
    pub fn start_in(name: &str, env: &[(&str, &str)]) -> TestServer {
        Self::launch(name, Limits::DEFAULT, None, env)
    }

    fn launch(name: &str, limits: Limits, folder_picker: Option<Arc<dyn FolderPicker>>, env: &[(&str, &str)]) -> TestServer {
        let root = Scratch::new(name);
        let pm = server_pm(&root.0);
        std::fs::create_dir_all(pm.parent().expect("폴더")).expect("pm 폴더");
        // 복사본은 다른 시험 스레드의 띄우기와 겹치면 실행이 ETXTBSY 로 실패할 수 있어 하드 링크로 둔다.
        std::fs::hard_link(fake_pm(), &pm).expect("가짜 pm 하드 링크");
        let options = ServerOptions {
            port: 0,
            registry: Some(root.0.join("config").join("projects.json")),
            assets: assets(),
            folder_picker,
            env: test_env(&root.0, env),
            limits,
            observer: None,
            pm,
        };
        let server = Server::start(options).expect("시험 서버");
        let port = server.port();
        TestServer { server: Some(server), port, root }
    }

    /// 이 서버가 모든 홈을 부르는 pm.
    pub fn pm(&self) -> PathBuf {
        server_pm(&self.root.0)
    }

    pub fn home(&self, name: &str) -> TestHome {
        TestHome::new(&self.root.0, name)
    }

    pub fn registry(&self) -> PathBuf {
        self.root.0.join("config").join("projects.json")
    }

    pub fn listeners(&self) -> usize {
        self.server.as_ref().expect("서버").listeners()
    }

    pub fn post(&self, name: &str, args: Value) -> Value {
        post_as(self.port, name, args, Some("browser"))
    }

    pub fn post_as(&self, name: &str, args: Value, client: Option<&str>) -> Value {
        post_as(self.port, name, args, client)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
    }
}

pub fn host(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// 원시 요청 하나를 보내고 서버가 닫을 때까지 받은 바이트(글로).
pub fn exchange(port: u16, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("연결");
    stream.set_read_timeout(Some(IO_TIMEOUT)).expect("상한");
    stream.write_all(request).expect("요청 쓰기");
    let mut received = Vec::new();
    stream.read_to_end(&mut received).expect("응답 읽기");
    String::from_utf8(received).expect("응답은 UTF-8")
}

/// 응답의 상태 줄, 머리 줄들, 본문.
pub fn split_response(response: &str) -> (String, Vec<String>, String) {
    let (head, body) = response.split_once("\r\n\r\n").expect("머리와 본문");
    let mut lines = head.split("\r\n").map(str::to_string);
    let status = lines.next().expect("상태 줄");
    (status, lines.collect(), body.to_string())
}

pub fn post_raw(port: u16, name: &str, body: &str, client: Option<&str>) -> String {
    let marker = client.map(|client| format!("X-Manager-Client: {client}\r\n")).unwrap_or_default();
    let request = format!(
        "POST /api/{name} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n{marker}Content-Length: {}\r\n\r\n{body}",
        host(port),
        body.len()
    );
    exchange(port, request.as_bytes())
}

/// 화면이 보내는 꼴 그대로의 호출(`{"args":…}`). 응답은 언제나 200 과 JSON 객체 하나다.
pub fn post_as(port: u16, name: &str, args: Value, client: Option<&str>) -> Value {
    let response = post_raw(port, name, &serde_json::json!({ "args": args }).to_string(), client);
    json_body(&response)
}

pub fn json_body(response: &str) -> Value {
    let (status, headers, body) = split_response(response);
    assert_eq!(status, "HTTP/1.1 200 OK", "{response}");
    assert!(headers.contains(&"Content-Type: application/json; charset=utf-8".to_string()), "{response}");
    let value: Value = serde_json::from_str(&body).expect("JSON 본문");
    assert!(value.is_object(), "{body}");
    value
}

pub fn get(port: u16, path: &str) -> String {
    exchange(port, format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", host(port)).as_bytes())
}

/// 조건이 설 때까지 기다린다(상한을 넘으면 실패).
pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < WAIT_LIMIT, "{what} 을 기다리다 상한을 넘었다");
        std::thread::sleep(POLL);
    }
}

/// 오류 JSON 의 네 칸.
pub fn error_of(value: &Value) -> (String, String, String, Value) {
    let error = value.get("error").unwrap_or_else(|| panic!("오류가 아니다: {value}"));
    let keys: Vec<&str> = error.as_object().expect("오류 객체").keys().map(String::as_str).collect();
    assert_eq!(keys, ["kind", "message", "stderr", "rc"], "{value}");
    (
        error["kind"].as_str().expect("kind").to_string(),
        error["message"].as_str().expect("message").to_string(),
        error["stderr"].as_str().expect("stderr").to_string(),
        error["rc"].clone(),
    )
}

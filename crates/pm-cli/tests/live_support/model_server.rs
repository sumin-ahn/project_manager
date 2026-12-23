//! 가짜 모델 서버 — 실제 `claude` 가 붙는 이 PC 의 `/v1/messages`. 사용자 계정과 모델을 쓰지 않는다.
//!
//! 마지막 사용자 글만 보고 답한다(차례를 기억하지 않는다).
//! - 백틱으로 싼 `pm session join …` 이나 `pm session inbox` 가 있으면 그 명령을 Bash 로 부른다.
//! - `실행: <명령>` 줄이 있으면 그 명령을 Bash 로 부른다.
//! - `늦게` 가 있으면 답을 `SLOW` 만큼 미룬 뒤 `pm session list` 를 부른다. 일하는 중인 세션을 만든다.
//! - 나머지는 글 하나로 턴을 끝낸다.

use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const SLOW: Duration = Duration::from_secs(5);
const SLOW_COMMAND: &str = "pm session list";
const DONE: &str = "알았다.";

pub struct ModelServer {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl ModelServer {
    pub fn start() -> ModelServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stopping = Arc::new(AtomicBool::new(false));
        let seen = stopping.clone();
        let accepting = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if seen.load(Ordering::SeqCst) {
                    return;
                }
                // 끊긴 연결 하나가 서버를 멈추지 않는다. 답을 받지 못한 하네스는 다시 부른다.
                if let Ok(stream) = stream {
                    std::thread::spawn(move || answer(stream));
                }
            }
        });
        ModelServer { address, stopping, accepting: Some(accepting) }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for ModelServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // 받기를 깨워 끝나게 한다.
        let _ = TcpStream::connect(self.address);
        let _ = self.accepting.take().unwrap().join();
    }
}

/// 연결 하나의 요청들.
fn answer(mut stream: TcpStream) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    loop {
        let mut request = String::new();
        if reader.read_line(&mut request).ok()? == 0 {
            return None;
        }
        let mut length = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).ok()?;
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        let (kind, reply) = if request.starts_with("POST /v1/messages") && !request.contains("count_tokens") {
            respond(&String::from_utf8_lossy(&body))
        } else {
            ("application/json", "{\"input_tokens\": 1}".to_string())
        };
        write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\r\n{reply}", reply.len()).ok()?;
        stream.flush().ok()?;
    }
}

/// 값에 든 글을 차례로 잇는다.
fn texts(value: &JValue, found: &mut String) {
    match value {
        JValue::Str(text) => {
            found.push_str(text);
            found.push('\n');
        }
        JValue::Arr(items) => items.iter().for_each(|item| texts(item, found)),
        JValue::Obj(pairs) => pairs.iter().filter(|(key, _)| key == "text" || key == "content").for_each(|(_, item)| texts(item, found)),
        _ => {}
    }
}

/// 마지막 사용자 글이 시키는 명령.
pub fn command_in(said: &str) -> Option<String> {
    let quoted = said.split('`').skip(1).step_by(2).find(|part| part.starts_with("pm session join ") || part.starts_with("pm session inbox"));
    let slow = || said.contains("늦게").then_some(SLOW_COMMAND);
    let asked = || said.lines().find_map(|line| line.split_once("실행: ").map(|(_, command)| command.trim()));
    quoted.or_else(slow).or_else(asked).map(str::to_string)
}

fn quoted(text: &str) -> String {
    dumps(&JValue::Str(text.to_string()), JsonLayout::OneLine)
}

/// 요청 하나의 답(내용 종류, 글).
fn respond(body: &str) -> (&'static str, String) {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let number = NUMBER.fetch_add(1, Ordering::SeqCst);
    let request = loads(body).unwrap_or(JValue::Null);
    let mut said = String::new();
    if let Some(JValue::Arr(messages)) = request.get("messages") {
        if let Some(content) = messages.iter().rfind(|message| message.get("role").and_then(JValue::as_str) == Some("user")).and_then(|message| message.get("content")) {
            texts(content, &mut said);
        }
    }
    // 도구를 주지 않은 요청은 제목 짓기 같은 곁일이다.
    let has_tools = matches!(request.get("tools"), Some(JValue::Arr(tools)) if !tools.is_empty());
    let command = if has_tools { command_in(&said) } else { None };
    if command.as_deref() == Some(SLOW_COMMAND) {
        std::thread::sleep(SLOW);
    }
    let model = quoted(request.get("model").and_then(JValue::as_str).unwrap_or("fake"));
    let head = |content: &str, stop: &str| {
        format!(r#"{{"id":"msg_{number}","type":"message","role":"assistant","model":{model},"content":[{content}],"stop_reason":{stop},"stop_sequence":null,"usage":{{"input_tokens":1,"output_tokens":1}}}}"#)
    };
    let (open, delta, whole, stop) = match &command {
        Some(command) => {
            let input = format!(r#"{{"command":{}}}"#, quoted(command));
            (
                format!(r#"{{"type":"tool_use","id":"toolu_{number}","name":"Bash","input":{{}}}}"#),
                format!(r#"{{"type":"input_json_delta","partial_json":{}}}"#, quoted(&input)),
                format!(r#"{{"type":"tool_use","id":"toolu_{number}","name":"Bash","input":{input}}}"#),
                "\"tool_use\"",
            )
        }
        None => (
            r#"{"type":"text","text":""}"#.to_string(),
            format!(r#"{{"type":"text_delta","text":{}}}"#, quoted(DONE)),
            format!(r#"{{"type":"text","text":{}}}"#, quoted(DONE)),
            "\"end_turn\"",
        ),
    };
    if !matches!(request.get("stream"), Some(JValue::Bool(true))) {
        return ("application/json", head(&whole, stop));
    }
    let events = [
        ("message_start", format!(r#"{{"type":"message_start","message":{}}}"#, head("", "null"))),
        ("content_block_start", format!(r#"{{"type":"content_block_start","index":0,"content_block":{open}}}"#)),
        ("content_block_delta", format!(r#"{{"type":"content_block_delta","index":0,"delta":{delta}}}"#)),
        ("content_block_stop", r#"{"type":"content_block_stop","index":0}"#.to_string()),
        ("message_delta", format!(r#"{{"type":"message_delta","delta":{{"stop_reason":{stop},"stop_sequence":null}},"usage":{{"output_tokens":1}}}}"#)),
        ("message_stop", r#"{"type":"message_stop"}"#.to_string()),
    ];
    ("text/event-stream", events.iter().map(|(event, data)| format!("event: {event}\ndata: {data}\n\n")).collect())
}

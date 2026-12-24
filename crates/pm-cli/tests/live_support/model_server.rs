//! 가짜 모델 서버 — 실제 하네스가 붙는 이 PC 의 `/v1/messages`(claude), `/v1/responses`(codex), `/v1/chat/completions`(opencode). 사용자
//! 계정과 모델을 쓰지 않는다. 받은 몸은 모두 기억한다.
//!
//! 마지막 사용자 글이나 도구의 출력만 보고 답한다(차례를 기억하지 않는다).
//! - 백틱으로 싼 `pm session join …` 이나 `pm session inbox` 가 있으면 그 명령을 셸 도구로 부른다.
//! - `실행: <명령>` 줄이 있으면 그 명령을 셸 도구로 부른다.
//! - `늦게` 가 있으면 답을 `SLOW` 만큼 미룬 뒤 `pm session list` 를 부른다. 일하는 중인 세션을 만든다.
//! - `가득` 이 있으면 대화가 압축할 만큼 찼다고 답하고 `pm session list` 를 부른다.
//! - 나머지는 글 하나로 턴을 끝낸다.

use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SLOW: Duration = Duration::from_secs(5);
const SLOW_COMMAND: &str = "pm session list";
const DONE: &str = "알았다.";
/// 압축을 일으키는 토큰 수. 장면이 Claude 와 Codex 에 정해 주는 한도(100,000)를 넘는다.
const FULL_TOKENS: u64 = 190_000;
/// 요약을 청하는 글: OpenCode, Claude.
const SUMMARY_ASKED: [&str; 2] = ["You MUST use this format", "REMINDER: Do NOT call any tools. Respond with plain text only"];
/// OpenCode 는 압축한 글이 이 꼴이 아니면 압축을 실패로 본다.
const SUMMARY: &str = "## Objective\n- lab\n\n## Requirements\n- (none)\n\n## Decisions\n- (none)\n\n## Work State\n### Completed\n- (none)\n\n### Active\n- (none)\n\n### Blocked\n- (none)\n\n## Next Move\n1. (none)\n\n## Relevant Files\n(none)\n\n## Important Context\n- (none)";

pub struct ModelServer {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
    received: Arc<Mutex<Vec<String>>>,
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl ModelServer {
    pub fn start() -> ModelServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stopping = Arc::new(AtomicBool::new(false));
        let seen = stopping.clone();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        let accepting = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if seen.load(Ordering::SeqCst) {
                    return;
                }
                // 끊긴 연결 하나가 서버를 멈추지 않는다. 답을 받지 못한 하네스는 다시 부른다.
                if let Ok(stream) = stream {
                    let log = log.clone();
                    std::thread::spawn(move || answer(stream, &log));
                }
            }
        });
        ModelServer { address, stopping, received, accepting: Some(accepting) }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// 요청 하나에 이 글들이 모두 들었는가.
    pub fn received_all(&self, texts: &[&str]) -> bool {
        self.received.lock().unwrap().iter().any(|body| texts.iter().all(|text| body.contains(text)))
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

/// 하네스마다 다른 요청과 답의 꼴.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Messages,
    Responses,
    Chat,
}

/// 연결 하나의 요청들.
fn answer(mut stream: TcpStream, log: &Mutex<Vec<String>>) -> Option<()> {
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
        let body = String::from_utf8_lossy(&body).into_owned();
        let shape = if request.contains("count_tokens") {
            None
        } else {
            [("/v1/messages", Shape::Messages), ("/v1/responses", Shape::Responses), ("/v1/chat/completions", Shape::Chat)].into_iter().find(|(path, _)| request.starts_with(&format!("POST {path}")))
        };
        let (kind, reply) = match shape {
            Some((_, shape)) => {
                log.lock().unwrap().push(body.clone());
                respond(shape, &body)
            }
            None => ("application/json", "{\"input_tokens\": 1, \"data\": [], \"models\": []}".to_string()),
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
        JValue::Obj(pairs) => pairs.iter().filter(|(key, _)| key == "text" || key == "content" || key == "output").for_each(|(_, item)| texts(item, found)),
        _ => {}
    }
}

/// 마지막 사용자 글이 시키는 명령.
pub fn command_in(said: &str) -> Option<String> {
    let quoted = said.split('`').skip(1).step_by(2).find(|part| part.starts_with("pm session join ") || part.starts_with("pm session inbox"));
    let slow = || (said.contains("늦게") || said.contains("가득")).then_some(SLOW_COMMAND);
    let asked = || said.lines().find_map(|line| line.split_once("실행: ").map(|(_, command)| command.trim()));
    quoted.or_else(slow).or_else(asked).map(str::to_string)
}

fn quoted(text: &str) -> String {
    dumps(&JValue::Str(text.to_string()), JsonLayout::OneLine)
}

/// 마지막 사용자 글이나 도구의 출력.
fn last_said(shape: Shape, request: &JValue) -> String {
    let mut said = String::new();
    let Some(JValue::Arr(items)) = request.get(if shape == Shape::Responses { "input" } else { "messages" }) else { return said };
    let text = |item: &JValue, key: &str| item.get(key).and_then(JValue::as_str).unwrap_or_default().to_string();
    if let Some(last) = items.iter().rfind(|item| matches!(text(item, "role").as_str(), "user" | "tool") || text(item, "type").ends_with("_output")) {
        texts(last, &mut said);
    }
    said
}

/// 요청이 준 셸 도구의 이름과, 그 도구가 받는 꼴의 인자.
fn shell_call(request: &JValue, command: &str) -> Option<(String, String)> {
    let Some(JValue::Arr(tools)) = request.get("tools") else { return None };
    let name = |tool: &JValue| tool.get("name").or_else(|| tool.get("function")?.get("name")).and_then(JValue::as_str).map(str::to_string);
    let names: Vec<String> = tools.iter().filter_map(name).collect();
    let found = ["Bash", "exec_command", "shell_command", "shell", "bash"].into_iter().find(|known| names.iter().any(|name| name == known))?;
    let quoted = quoted(command);
    Some((found.to_string(), if found == "exec_command" { format!(r#"{{"cmd":{quoted}}}"#) } else { format!(r#"{{"command":{quoted},"description":"lab"}}"#) }))
}

/// 요청 하나의 답(내용 종류, 글).
fn respond(shape: Shape, body: &str) -> (&'static str, String) {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let number = NUMBER.fetch_add(1, Ordering::SeqCst);
    let request = loads(body).unwrap_or(JValue::Null);
    let said = last_said(shape, &request);
    // 도구를 주지 않은 요청은 제목 짓기 같은 곁일이다. 압축은 도구를 함께 주어도 요약만 받는다.
    let summary = SUMMARY_ASKED.iter().any(|asked| body.contains(asked));
    let call = command_in(&said).filter(|_| !summary).and_then(|command| shell_call(&request, &command));
    if call.is_some() && said.contains("늦게") {
        std::thread::sleep(SLOW);
    }
    let tokens = if call.is_some() && said.contains("가득") { FULL_TOKENS } else { 1 };
    let text = if summary { SUMMARY } else { DONE };
    let stream = matches!(request.get("stream"), Some(JValue::Bool(true)));
    let model = quoted(request.get("model").and_then(JValue::as_str).unwrap_or("fake"));
    let events = match shape {
        Shape::Messages => {
            let head = |content: &str, stop: &str| {
                format!(r#"{{"id":"msg_{number}","type":"message","role":"assistant","model":{model},"content":[{content}],"stop_reason":{stop},"stop_sequence":null,"usage":{{"input_tokens":{tokens},"output_tokens":1}}}}"#)
            };
            let (open, delta, whole, stop) = match &call {
                Some((name, input)) => (
                    format!(r#"{{"type":"tool_use","id":"toolu_{number}","name":"{name}","input":{{}}}}"#),
                    format!(r#"{{"type":"input_json_delta","partial_json":{}}}"#, quoted(input)),
                    format!(r#"{{"type":"tool_use","id":"toolu_{number}","name":"{name}","input":{input}}}"#),
                    "\"tool_use\"",
                ),
                None => (
                    r#"{"type":"text","text":""}"#.to_string(),
                    format!(r#"{{"type":"text_delta","text":{}}}"#, quoted(text)),
                    format!(r#"{{"type":"text","text":{}}}"#, quoted(text)),
                    "\"end_turn\"",
                ),
            };
            if !stream {
                return ("application/json", head(&whole, stop));
            }
            vec![
                ("message_start", format!(r#"{{"type":"message_start","message":{}}}"#, head("", "null"))),
                ("content_block_start", format!(r#"{{"type":"content_block_start","index":0,"content_block":{open}}}"#)),
                ("content_block_delta", format!(r#"{{"type":"content_block_delta","index":0,"delta":{delta}}}"#)),
                ("content_block_stop", r#"{"type":"content_block_stop","index":0}"#.to_string()),
                ("message_delta", format!(r#"{{"type":"message_delta","delta":{{"stop_reason":{stop},"stop_sequence":null}},"usage":{{"output_tokens":1}}}}"#)),
                ("message_stop", r#"{"type":"message_stop"}"#.to_string()),
            ]
        }
        Shape::Responses => {
            let item = match &call {
                Some((name, input)) => format!(r#"{{"type":"function_call","id":"fc_{number}","call_id":"call_{number}","name":"{name}","arguments":{},"status":"completed"}}"#, quoted(input)),
                None => format!(r#"{{"type":"message","id":"msg_{number}","role":"assistant","status":"completed","content":[{{"type":"output_text","text":{},"annotations":[]}}]}}"#, quoted(text)),
            };
            let response = |status: &str, output: &str| {
                format!(
                    r#"{{"id":"resp_{number}","object":"response","status":"{status}","output":[{output}],"usage":{{"input_tokens":{tokens},"output_tokens":1,"total_tokens":{},"input_tokens_details":{{"cached_tokens":0}},"output_tokens_details":{{"reasoning_tokens":0}}}}}}"#,
                    tokens + 1
                )
            };
            if !stream {
                return ("application/json", response("completed", &item));
            }
            vec![
                ("response.created", format!(r#"{{"type":"response.created","response":{}}}"#, response("in_progress", ""))),
                ("response.output_item.done", format!(r#"{{"type":"response.output_item.done","output_index":0,"item":{item}}}"#)),
                ("response.completed", format!(r#"{{"type":"response.completed","response":{}}}"#, response("completed", &item))),
            ]
        }
        Shape::Chat => {
            let (said, finish) = match &call {
                Some((name, input)) => (format!(r#""tool_calls":[{{"index":0,"id":"call_{number}","type":"function","function":{{"name":"{name}","arguments":{}}}}}]"#, quoted(input)), "tool_calls"),
                None => (format!(r#""content":{}"#, quoted(text)), "stop"),
            };
            let usage = format!(r#""usage":{{"prompt_tokens":{tokens},"completion_tokens":1,"total_tokens":{}}}"#, tokens + 1);
            if !stream {
                return ("application/json", format!(r#"{{"id":"c{number}","object":"chat.completion","created":1,"model":{model},"choices":[{{"index":0,"message":{{"role":"assistant",{said}}},"finish_reason":"{finish}"}}],{usage}}}"#));
            }
            let head = format!(r#""id":"c{number}","object":"chat.completion.chunk","created":1,"model":{model}"#);
            vec![
                ("", format!(r#"{{{head},"choices":[{{"index":0,"delta":{{"role":"assistant",{said}}},"finish_reason":null}}]}}"#)),
                ("", format!(r#"{{{head},"choices":[{{"index":0,"delta":{{}},"finish_reason":"{finish}"}}],{usage}}}"#)),
                ("", "[DONE]".to_string()),
            ]
        }
    };
    let line = |(event, data): &(&str, String)| if event.is_empty() { format!("data: {data}\n\n") } else { format!("event: {event}\ndata: {data}\n\n") };
    ("text/event-stream", events.iter().map(line).collect())
}

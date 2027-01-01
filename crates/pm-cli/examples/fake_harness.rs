//! 가짜 하네스 — 실제 하네스와 모델을 부르지 않는다. 역할 세션의 명령에만 답하고, 그 밖의 명령은 종료 64 다.
//!
//! 표준 라이브러리만 쓴다(cargo 시험이 이 파일 하나를 `rustc` 로 따로 컴파일한다). 감싼 실행 파일(`codex`·`claude`·`opencode`·`agy`, 만드는
//! 곳은 cargo 시험 도우미)이 상태 폴더 경로를 박아 부른다:
//!
//!   fake_harness <하네스 이름> <상태 폴더> [하네스 인자…]
//!
//! 상태 폴더의 `alive-<pid>` 는 도는 동안 쥐는 잠금이다. `--sleep-child <상태 폴더>` 로 부르면 그 잠금을 쥐고 잠만 잔다.
//!
//! `claude` 의 창 없는 세션 명령 넷(실제 2.1.357 로 확인한 동작)에는 언제나 답한다. 세션 하나가 `sessions/<번호>` 파일(한 줄에
//! `<칸>\t<값>`: `name`, `status`, `waiting`, `cwd`, `stopped_at`, 터미널에서 연 창이면 `kind`)이고, 받은 띄우기는 `launches` 에 `<종류>\t<번호>\t<앞 번호>\t<인자 JSON>` 으로
//! 남는다(종류 `new`, `resume`, `copy`).
//! - `--bg [옵션] <글>`: 새 번호로 목록에 넣고 `busy` 다.
//! - `--resume <번호> --bg <글>`: 옵션이 하나도 없고, 멈춘 지 1초가 넘었거나 목록에 없는 세션이면 같은 번호로 잇는다. 아니면 새 번호의
//!   복사본이다.
//! - `agents --json --all`: 멈춘 세션은 `state: stopped` 로 남고 `status` 가 없다. 외부 통신을 끄는 변수 없이 부르면 `loud` 에 적는다.
//! - `stop <번호나 앞 8자>`.
//! - `fail-<bg|agents|stop>` 파일이 있으면 그 명령은 파일의 글을 내고 종료 1 이다. `fail-next-<…>` 는 한 번만이다.
//! - `hold-<bg|agents|stop>` 파일이 있으면 없어질 때까지(30초까지) 답하지 않는다. 받은 때 `began`, 답한 뒤 `answered` 에 종류를 한 줄 적는다.
//! - `--bg` 는 받은 환경 가운데 `CLAUDE_CODE_` 로 시작하는 이름을 `launch-env` 에 적는다.
//!
//! 상태 폴더에 `session-mode` 파일이 있으면 `codex`, `opencode`, `agy` 도 세션 명령에 답한다(실제 0.166.0, 2.3.2, 1.6.4 로 확인한 동작). 세션 파일과
//! `launches`, `hold-`, `fail-`, `fail-next-`, `began`, `answered` 는 위와 같다.
//! - `codex … exec [resume|fork <번호>] … -`: 종류 `exec`. `launches` 의 인자 끝에 표준 입력의 글을 더한다. 받은 환경의 이름을 `launch-env` 에
//!   적고, `turn-<차례>.end`(첫 줄 종료 코드, 나머지 표준 오류)나 `turn-all.end` 가 생길 때까지 끝나지 않는다.
//! - `codex queue … --thread <번호> --message <글>`: 종류 `queue`. `queue-reply`(첫 줄 종료 코드, 나머지 표준 오류)대로 끝난다. 없으면 0 이다.
//! - `agy --input-format stream-json … --settings <파일>`: 종류 `exec`. 설정을 `settings-<차례>.json` 으로 베끼고, `turn-<차례>.out` 에 새로 생기는
//!   줄을 도는 중에 낸다. 끝은 `codex` 와 같다. `.out` 이 없으면 끝에 성공한 결과 사건을 낸다. `agy models` 는 모델 두 줄이다.
//! - `agy agentapi send-message <대화 번호> <글>`: 종류 `send`(실제 1.6.7 의 꼴). 환경의 주소와 열쇠가 `agy-windows`(줄마다 `<주소>\t<열쇠>\t<대화
//!   번호>`)의 창과 맞고 그 주소에서 누가 듣고 있어야 받는다. 받으면 `sent` 에 `<대화 번호>\t<인자 JSON>` 을, 환경의 이름을 `send-env` 에 적는다. 실패는
//!   언제나 표준 출력의 JSON 과 종료 1 이고, 열쇠가 다르면 글에 받은 열쇠를 담는다(가리는지 보려는 것이다).
//! - `opencode service status`: `service-stopped` 파일이 있으면 `stopped`. 종류 `status`.
//! - `opencode api <METHOD> <경로> …`: 종류는 하는 일의 이름(`create`, `fork`, `synthetic`, `active`, `list`, `get`, `rename`, `delete`,
//!   `interrupt`, `permission`, `form`). `api` 에 `<METHOD>\t<경로>\t<몸>` 을 적는다. 꺼진 서비스는 켜고 받은 환경의 이름을 `service-env` 에 적는다.
//!   `service-lingers` 가 있으면 다시 꺼질 때까지 남는 프로세스를 함께 띄운다.
//!   세션 파일의 `status` 가 `busy` 나 `waiting` 이면 도는 목록에 있다. 없는 번호는 표준 오류 `HTTP 404` 와 종료 1 이다. 목록은 한 쪽에 둘씩이고
//!   받은 거르기는 듣지 않는다.
//!
//! `claude -p --session-id <번호>` 는 작업 폴더의 `.claude/settings.json` 에 기다리는 `Stop` 항목이 있으면 그 훅을 돌리고 끝나기를 기다린다.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::Duration;

/// 손자 프로세스로 다시 부를 때의 첫 인자.
const SLEEP_CHILD: &str = "--sleep-child";
/// 켠 서비스로 남는 프로세스의 첫 인자.
const SERVICE_CHILD: &str = "--service-child";
const IDLE_SLEEP_SEC: u64 = 60;
const UNKNOWN_COMMAND_EXIT: u8 = 64;
const USAGE_EXIT: u8 = 2;
/// 열린 agy 창에 글을 넣는 명령의 종류.
const SEND: &str = "send";

fn read_or(path: &Path, default: &str) -> String {
    fs::read_to_string(path).unwrap_or_else(|_| default.to_string())
}

fn append(path: &Path, text: &str) {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).expect("기록 파일");
    file.write_all(text.as_bytes()).expect("기록 쓰기");
}

/// JSON 글 값(따옴표 포함).
fn json_text(text: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            ch if (ch as u32) < 0x20 => quoted.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn json_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|item| json_text(item)).collect::<Vec<_>>().join(", "))
}

fn fail(text: &str, code: u8) -> ExitCode {
    eprint!("{text}");
    ExitCode::from(code)
}

/// 멈춘 뒤 이어 하기가 같은 번호로 되기까지의 시간.
const RESUME_AFTER_STOP_MS: u128 = 1_000;

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("시각").as_millis()
}

/// 세션 파일의 칸들.
fn session_fields(path: &Path) -> Vec<(String, String)> {
    read_or(path, "").lines().filter_map(|line| line.split_once('\t')).map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

fn field<'f>(fields: &'f [(String, String)], key: &str) -> Option<&'f str> {
    fields.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

fn write_session(path: &Path, fields: &[(&str, &str)]) {
    fs::write(path, fields.iter().map(|(key, value)| format!("{key}\t{value}\n")).collect::<String>()).expect("세션 쓰기");
}

fn session_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder).expect("세션 폴더").map(|entry| entry.expect("세션").file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn list_sessions(folder: &Path) -> String {
    let rows: Vec<String> = session_names(folder)
        .iter()
        .map(|id| {
            let fields = session_fields(&folder.join(id));
            let mut row = format!(
                "{{\"id\": {}, \"kind\": {}, \"sessionId\": {}, \"name\": {}, \"cwd\": {}",
                json_text(&id[..8]),
                json_text(field(&fields, "kind").unwrap_or("background")),
                json_text(id),
                json_text(field(&fields, "name").unwrap_or_default()),
                json_text(field(&fields, "cwd").unwrap_or_default())
            );
            match field(&fields, "status") {
                Some(status) => row.push_str(&format!(", \"status\": {}, \"state\": \"working\", \"pid\": 1", json_text(status))),
                None => row.push_str(", \"state\": \"stopped\""),
            }
            if let Some(waiting) = field(&fields, "waiting") {
                row.push_str(&format!(", \"waitingFor\": {}", json_text(waiting)));
            }
            row.push('}');
            row
        })
        .collect();
    format!("[{}]", rows.join(", "))
}

/// 창 없는 세션 명령이면 그 답. 아니면 None 이다.
fn claude_session_command(state: &Path, args: &[String]) -> Option<ExitCode> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let kind = match words.as_slice() {
        ["agents", "--json", "--all"] => "agents",
        ["stop", _] => "stop",
        words if words.contains(&"--bg") => "bg",
        _ => return None,
    };
    Some(gated(state, kind, || answer_session_command(state, args, kind)))
}

/// 종류마다의 실패. `agy agentapi` 만 표준 출력의 JSON 으로 말한다.
fn refuse(kind: &str, text: &str) -> ExitCode {
    if kind != SEND {
        return fail(text, 1);
    }
    println!("{{\"response\": {{}}, \"error\": {}}}", json_text(text.trim_end()));
    ExitCode::from(1)
}

/// 기록, 멈춤, 실패를 거쳐 답한다.
fn gated(state: &Path, kind: &str, answer: impl FnOnce() -> ExitCode) -> ExitCode {
    append(&state.join("began"), &format!("{kind}\n"));
    let hold = state.join(format!("hold-{kind}"));
    for _ in 0..1500 {
        if !hold.exists() {
            break;
        }
        sleep(Duration::from_millis(20));
    }
    let once = state.join(format!("fail-next-{kind}"));
    let code = if let Ok(text) = fs::read_to_string(&once) {
        fs::remove_file(once).expect("한 번 실패 지우기");
        refuse(kind, &text)
    } else if let Ok(text) = fs::read_to_string(state.join(format!("fail-{kind}"))) {
        refuse(kind, &text)
    } else {
        answer()
    };
    append(&state.join("answered"), &format!("{kind}\n"));
    code
}

fn answer_session_command(state: &Path, args: &[String], kind: &str) -> ExitCode {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let folder = state.join("sessions");
    fs::create_dir_all(&folder).expect("세션 폴더");
    if kind == "agents" {
        if std::env::var_os("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC").is_none() {
            append(&state.join("loud"), "agents\n");
        }
        println!("{}", list_sessions(&folder));
        return ExitCode::SUCCESS;
    }
    let cwd = std::env::current_dir().expect("현재 폴더").display().to_string();
    if kind == "stop" {
        let Some(id) = session_names(&folder).into_iter().find(|id| id.starts_with(words[1])) else {
            return fail(&format!("No job matching {}\n", words[1]), 1);
        };
        let path = folder.join(&id);
        let fields = session_fields(&path);
        write_session(&path, &[("name", field(&fields, "name").unwrap_or_default()), ("cwd", &cwd), ("stopped_at", &now_ms().to_string())]);
        println!("stopped {}", &id[..8]);
        return ExitCode::SUCCESS;
    }
    let started = read_or(&state.join("launches"), "").lines().count() + 1;
    let fresh = format!("5e55{started:04x}-0000-4000-8000-{started:012x}");
    let (how, id, from) = match words.as_slice() {
        ["--resume", from, "--bg", _] => {
            let fields = session_fields(&folder.join(from));
            let running = field(&fields, "status").is_some();
            let just_stopped = field(&fields, "stopped_at").and_then(|at| at.parse::<u128>().ok()).is_some_and(|at| now_ms() - at < RESUME_AFTER_STOP_MS);
            if running || just_stopped { ("copy", fresh, *from) } else { ("resume", from.to_string(), *from) }
        }
        words => match words.iter().position(|word| *word == "--resume") {
            Some(at) => ("copy", fresh, words[at + 1]),
            None => ("new", fresh, ""),
        },
    };
    let name = words.iter().position(|word| *word == "--name").map(|at| words[at + 1].to_string());
    let name = name.unwrap_or_else(|| field(&session_fields(&folder.join(from)), "name").unwrap_or_default().to_string());
    write_session(&folder.join(&id), &[("name", &name), ("status", "busy"), ("cwd", &cwd)]);
    append(&state.join("launches"), &format!("{how}\t{id}\t{from}\t{}\n", json_list(args)));
    let names: String = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()).filter(|name| name.starts_with("CLAUDE_CODE_")).map(|name| format!("{name}\n")).collect();
    append(&state.join("launch-env"), &names);
    println!("backgrounded · {}\n  claude attach {}   open it\n  claude stop {}     stop it", &id[..8], &id[..8], &id[..8]);
    ExitCode::SUCCESS
}

/// 다음 세션의 차례(1부터).
fn next_launch(state: &Path) -> usize {
    read_or(&state.join("launches"), "").lines().count() + 1
}

fn record_launch(state: &Path, how: &str, id: &str, from: &str, args: &[String], line: &str) {
    let args: Vec<String> = args.iter().cloned().chain([line.to_string()]).collect();
    append(&state.join("launches"), &format!("{how}\t{id}\t{from}\t{}\n", json_list(&args)));
}

fn write_env_names(path: &Path) {
    let names: BTreeSet<String> = std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
    fs::write(path, names.into_iter().map(|name| format!("{name}\n")).collect::<String>()).expect("환경 이름");
}

/// 첫 줄이 종료 코드이고 나머지가 표준 오류인 글대로 끝난다.
fn end_with(text: &str) -> ExitCode {
    let (code, error) = text.split_once('\n').unwrap_or((text, ""));
    fail(error, code.trim().parse().expect("종료 코드"))
}

/// 세션 노릇을 하는 `codex`.
fn codex_session_command(state: &Path, args: &[String]) -> ExitCode {
    let word_after = |name: &str| args.iter().position(|word| word == name).and_then(|at| args.get(at + 1)).cloned().unwrap_or_default();
    if args.first().map(String::as_str) == Some("queue") {
        return gated(state, "queue", || {
            let thread = word_after("--thread");
            record_launch(state, "queue", &thread, &thread, args, &word_after("--message"));
            end_with(&read_or(&state.join("queue-reply"), "0"))
        });
    }
    let exec = args.iter().position(|word| word == "exec").expect("exec");
    let mut line = String::new();
    std::io::stdin().read_to_string(&mut line).expect("표준 입력");
    gated(state, "exec", || {
        let number = next_launch(state);
        let fresh = format!("019c0de0-{number:04x}-7000-8000-{number:012x}");
        let from = args[args.len() - 2].clone();
        let (how, id, from) = match args.get(exec + 1).map(String::as_str) {
            Some("resume") => ("resume", from.clone(), from),
            Some("fork") => ("copy", fresh, from),
            _ => ("new", fresh, String::new()),
        };
        write_env_names(&state.join("launch-env"));
        println!("{{\"type\": \"thread.started\", \"thread_id\": {}}}", json_text(&id));
        std::io::stdout().flush().expect("표준 출력");
        record_launch(state, how, &id, &from, args, &line);
        let (end, all) = (state.join(format!("turn-{number}.end")), state.join("turn-all.end"));
        for _ in 0..3000 {
            match fs::read_to_string(&end) {
                Ok(text) if text.contains('\n') => return end_with(&text),
                _ if all.exists() => return ExitCode::SUCCESS,
                _ => sleep(Duration::from_millis(20)),
            }
        }
        fail("turn-end 파일이 없다\n", 9)
    })
}

/// 열린 창에 글을 넣는 `agy agentapi send-message`.
fn agy_send(state: &Path, args: &[String]) -> ExitCode {
    let [to, _] = args else { return fail(&format!("모르는 인자 {args:?}\n"), USAGE_EXIT) };
    if args.iter().any(|arg| arg.starts_with("--")) {
        return fail(&format!("모르는 인자 {args:?}\n"), USAGE_EXIT);
    }
    gated(state, SEND, || {
        let given = |name: &str| std::env::var(name).unwrap_or_default();
        let (address, key) = (given("ANTIGRAVITY_LS_ADDRESS"), given("ANTIGRAVITY_CSRF_TOKEN"));
        if address.is_empty() {
            return refuse(SEND, "ANTIGRAVITY_LS_ADDRESS is not set");
        }
        if let Err(error) = std::net::TcpStream::connect(address.as_str()) {
            return refuse(SEND, &format!("rpc error: code = Unavailable desc = connection error: {error}"));
        }
        let windows = fs::read_to_string(state.join("agy-windows")).expect("창 목록");
        let windows: Vec<Vec<&str>> = windows.lines().map(|line| line.split('\t').collect()).filter(|window: &Vec<&str>| window[0] == address).collect();
        if !windows.iter().any(|window| window[1] == key) {
            return refuse(SEND, &format!("rpc error: code = Unauthenticated desc = unauthenticated: invalid CSRF token {key}"));
        }
        if !windows.iter().any(|window| window[2] == to) {
            return refuse(SEND, &format!("rpc error: code = NotFound desc = not_found: recipient conversation \"{to}\" not found"));
        }
        write_env_names(&state.join("send-env"));
        append(&state.join("sent"), &format!("{to}\t{}\n", json_list(args)));
        println!("{{\"response\": {{\"sendMessage\": {{\"recipientId\": {}}}}}}}", json_text(to));
        ExitCode::SUCCESS
    })
}

/// 세션 노릇을 하는 `agy`.
fn agy_session_command(state: &Path, args: &[String]) -> ExitCode {
    if args.get(..2).is_some_and(|head| head == ["agentapi", "send-message"]) {
        return agy_send(state, &args[2..]);
    }
    if args == ["models"] {
        eprintln!("Fetching available models...");
        println!("gemini-a\tGemini A\ngemini-a-hard\tGemini A (Hard)");
        return ExitCode::SUCCESS;
    }
    let word_after = |name: &str| args.iter().position(|word| word == name).and_then(|at| args.get(at + 1)).cloned();
    if args.get(..4).map(|head| head.join(" ")).as_deref() != Some("--input-format stream-json --output-format stream-json") {
        return fail(&format!("모르는 인자 {args:?}\n"), USAGE_EXIT);
    }
    let Some(settings) = word_after("--settings").and_then(|path| fs::read_to_string(path).ok()) else { return fail("--settings 파일이 없다\n", USAGE_EXIT) };
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("표준 입력");
    let line = body_text(&input, "content").expect("content");
    gated(state, "exec", || {
        let number = next_launch(state);
        let from = word_after("--conversation").unwrap_or_default();
        let (how, id) = if from.is_empty() { ("new", format!("a9100000-{number:04x}-4000-8000-{number:012x}")) } else { ("resume", from.clone()) };
        fs::write(state.join(format!("settings-{number}.json")), settings).expect("설정 베끼기");
        write_env_names(&state.join("launch-env"));
        println!("{{\"event\":\"init\",\"conversation_id\":{}}}", json_text(&id));
        std::io::stdout().flush().expect("표준 출력");
        record_launch(state, how, &id, &from, args, &line);
        let (out, end, all) = (state.join(format!("turn-{number}.out")), state.join(format!("turn-{number}.end")), state.join("turn-all.end"));
        let mut told = 0;
        for _ in 0..3000 {
            // 끝을 먼저 본다. 끝보다 앞서 적은 출력을 빠뜨리지 않는다.
            let ended = fs::read_to_string(&end).ok().filter(|text| text.contains('\n')).or_else(|| all.exists().then(|| "0\n".to_string()));
            let text = read_or(&out, "");
            let whole = text.rfind('\n').map_or(0, |at| at + 1);
            if whole > told {
                print!("{}", &text[told..whole]);
                std::io::stdout().flush().expect("표준 출력");
                told = whole;
            }
            let Some(ended) = ended else {
                sleep(Duration::from_millis(20));
                continue;
            };
            if !out.exists() {
                println!("{{\"event\":\"result\",\"result\":{{\"conversation_id\":{},\"status\":\"SUCCESS\",\"response\":\"\"}}}}", json_text(&id));
            }
            return end_with(&ended);
        }
        fail("turn-end 파일이 없다\n", 9)
    })
}

/// JSON 몸에서 글 칸 하나(이 가짜가 받는 몸은 엔진이 만든 한 줄이다).
fn body_text(body: &str, key: &str) -> Option<String> {
    let start = body.find(&format!("\"{key}\": \""))? + key.len() + 5;
    let mut out = String::new();
    let mut chars = body[start..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                other => out.push(other),
            },
            ch => out.push(ch),
        }
    }
    None
}

/// 세션 노릇을 하는 `opencode`.
fn opencode_session_command(state: &Path, args: &[String]) -> ExitCode {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let stopped = state.join("service-stopped");
    if words == ["service", "status"] {
        return gated(state, "status", || {
            println!("{}", if stopped.exists() { "stopped" } else { "http://127.0.0.1:4096" });
            ExitCode::SUCCESS
        });
    }
    let ["api", method, path, more @ ..] = words.as_slice() else { return fail(&format!("모르는 명령 {words:?}\n"), USAGE_EXIT) };
    let option = |name: &str| more.iter().position(|word| *word == name).and_then(|at| more.get(at + 1)).copied().unwrap_or_default();
    let body = option("--data");
    let parts: Vec<&str> = path.trim_start_matches("/api/session").split('/').filter(|part| !part.is_empty()).collect();
    let (kind, id) = match (*method, parts.as_slice()) {
        ("POST", []) => ("create", ""),
        ("GET", []) => ("list", ""),
        ("GET", ["active"]) => ("active", ""),
        ("GET", [id]) => ("get", *id),
        ("PATCH", [id]) => ("rename", *id),
        ("DELETE", [id]) => ("delete", *id),
        ("POST", [id, "fork"]) => ("fork", *id),
        ("POST", [id, "synthetic"]) => ("synthetic", *id),
        ("POST", [id, "interrupt"]) => ("interrupt", *id),
        ("GET", [id, "permission"]) => ("permission", *id),
        ("GET", [id, "form"]) => ("form", *id),
        _ => return fail(&format!("모르는 경로 {method} {path}\n"), USAGE_EXIT),
    };
    append(&state.join("api"), &format!("{method}\t{path}\t{body}\n"));
    if stopped.exists() {
        fs::remove_file(&stopped).expect("서비스 켜기");
        write_env_names(&state.join("service-env"));
        if state.join("service-lingers").exists() {
            let mut service = Command::new(std::env::current_exe().expect("자기 경로"));
            service.arg(SERVICE_CHILD).arg(state).current_dir(std::env::temp_dir());
            service.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("서비스 띄우기");
        }
    }
    gated(state, kind, || answer_opencode_api(state, kind, id, body, option("--param")))
}

fn answer_opencode_api(state: &Path, kind: &str, id: &str, body: &str, param: &str) -> ExitCode {
    let folder = state.join("sessions");
    fs::create_dir_all(&folder).expect("세션 폴더");
    let answer = |data: String| {
        println!("{{\"data\": {data}}}");
        ExitCode::SUCCESS
    };
    let place = folder.join(id);
    if !id.is_empty() && !place.exists() {
        return fail("HTTP 404 Not Found\n", 1);
    }
    let fields = if id.is_empty() { Vec::new() } else { session_fields(&place) };
    let of = |fields: &[(String, String)], key: &str| field(fields, key).unwrap_or_default().to_string();
    let change = |key: &str, value: &str| {
        let mut kept: Vec<(&str, &str)> = fields.iter().filter(|(name, _)| name != key).map(|(name, value)| (name.as_str(), value.as_str())).collect();
        kept.push((key, value));
        write_session(&place, &kept);
    };
    let running = |fields: &[(String, String)]| matches!(field(fields, "status"), Some("busy" | "waiting"));
    let shown = |id: &str| {
        let fields = session_fields(&folder.join(id));
        let failed = of(&fields, "status") == "failed";
        let outcome = if failed { "\"failed\", \"error\": {\"message\": \"한도 초과\"}" } else { "\"succeeded\"" };
        format!("{{\"id\": {}, \"title\": {}, \"location\": {{\"directory\": {}}}, \"outcome\": {outcome}}}", json_text(id), json_text(&of(&fields, "name")), json_text(&of(&fields, "cwd")))
    };
    match kind {
        "create" | "fork" => {
            let number = read_or(&state.join("made"), "").lines().count() + 1;
            append(&state.join("made"), "x\n");
            let fresh = format!("ses_fake{number:04}00000000000000000");
            let (name, cwd) = match kind {
                "create" => (body_text(body, "title").unwrap_or_default(), body_text(body, "directory").unwrap_or_default()),
                _ => (format!("{} (fork #1)", of(&fields, "name")), of(&fields, "cwd")),
            };
            write_session(&folder.join(&fresh), &[("name", &name), ("status", "idle"), ("cwd", &cwd), ("from", id)]);
            answer(shown(&fresh))
        }
        "rename" => {
            change("name", &body_text(body, "title").expect("title"));
            ExitCode::SUCCESS
        }
        "delete" => {
            fs::remove_file(&place).expect("세션 지우기");
            ExitCode::SUCCESS
        }
        "synthetic" => {
            let first = !read_or(&state.join("launches"), "").lines().any(|line| line.split('\t').nth(1) == Some(id));
            let from = of(&fields, "from");
            let how = if !first { "resume" } else if from.is_empty() { "new" } else { "copy" };
            change("status", "busy");
            record_launch(state, how, id, if first { &from } else { id }, &["api".to_string()], &body_text(body, "text").expect("text"));
            answer("{}".into())
        }
        "interrupt" => {
            change("status", "idle");
            ExitCode::SUCCESS
        }
        "active" => {
            let rows: Vec<String> = session_names(&folder).iter().filter(|id| running(&session_fields(&folder.join(id)))).map(|id| format!("{}: {{\"type\": \"running\"}}", json_text(id))).collect();
            answer(format!("{{{}}}", rows.join(", ")))
        }
        "get" => answer(shown(id)),
        "permission" => answer(if of(&fields, "status") == "waiting" { "[{\"id\": \"per_1\"}]".into() } else { "[]".into() }),
        "form" => answer("[]".into()),
        _ => {
            // 새것부터 한 쪽에 둘씩.
            let mut names = session_names(&folder);
            names.reverse();
            let start: usize = param.strip_prefix("cursor=").map_or(0, |at| at.parse().expect("cursor"));
            let rows: Vec<String> = names.iter().skip(start).take(2).map(|id| shown(id)).collect();
            let next = if start + 2 < names.len() { format!("{{\"next\": \"{}\"}}", start + 2) } else { "{}".into() };
            println!("{{\"data\": [{}], \"cursor\": {next}}}", rows.join(", "));
            ExitCode::SUCCESS
        }
    }
}

/// 작업 폴더의 설정에 기다리는 `Stop` 훅이 있으면 돌리고 끝나기를 기다린다.
fn run_waiting_stop_hook(session: &str) {
    let cwd = std::env::current_dir().expect("현재 폴더");
    if !read_or(&cwd.join(".claude").join("settings.json"), "").contains("hook claude stop") {
        return;
    }
    let mut hook = Command::new("pm")
        .arg("--home")
        .arg(&cwd)
        .args(["hook", "claude", "stop"])
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Stop 훅 띄우기");
    let payload = format!("{{\"hook_event_name\": \"Stop\", \"session_id\": {}, \"cwd\": {}}}", json_text(session), json_text(&cwd.display().to_string()));
    hook.stdin.take().expect("표준 입력").write_all(payload.as_bytes()).expect("훅 입력");
    hook.wait_with_output().expect("Stop 훅");
}

/// 도는 동안 잠금을 쥔다. 끝난 프로세스의 번호는 다른 프로세스가 곧 다시 쓸 수 있어(Windows) 번호로는 남았는지 알 수 없다.
fn hold_alive(state: &Path) -> fs::File {
    let file = fs::File::create(state.join(format!("alive-{}", std::process::id()))).expect("도는 표시");
    file.lock().expect("도는 표시의 잠금");
    file
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some(SLEEP_CHILD) {
        let _alive = hold_alive(Path::new(&argv[1]));
        sleep(Duration::from_secs(IDLE_SLEEP_SEC));
        return ExitCode::SUCCESS;
    }
    if argv.first().map(String::as_str) == Some(SERVICE_CHILD) {
        let stopped = Path::new(&argv[1]).join("service-stopped");
        for _ in 0..IDLE_SLEEP_SEC * 20 {
            if stopped.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        return ExitCode::SUCCESS;
    }
    let [harness, state, args @ ..] = argv.as_slice() else {
        eprintln!("사용: fake_harness <하네스 이름> <상태 폴더> [하네스 인자…]");
        return ExitCode::from(USAGE_EXIT);
    };
    let state = Path::new(state);
    let _alive = hold_alive(state);
    if harness == "claude" {
        if let Some(exit) = claude_session_command(state, args) {
            return exit;
        }
    }
    if harness == "claude" && args.first().is_some_and(|arg| arg == "-p") {
        let id = args.iter().position(|arg| arg == "--session-id").expect("--session-id 인자");
        run_waiting_stop_hook(&args[id + 1]);
        return ExitCode::SUCCESS;
    }
    if state.join("session-mode").exists() {
        match harness.as_str() {
            "codex" => return codex_session_command(state, args),
            "opencode" => return opencode_session_command(state, args),
            "agy" => return agy_session_command(state, args),
            _ => {}
        }
    }
    fail(&format!("모르는 명령: {harness} {}\n", args.join(" ")), UNKNOWN_COMMAND_EXIT)
}

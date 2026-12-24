//! 가짜 하네스 — 실제 하네스와 모델을 부르지 않는다. `pm delegate` 명령 시험(cargo)과 두 판 대조(`tools/twoway`)가 함께 쓴다.
//!
//! 표준 라이브러리만 쓴다(cargo 시험이 이 파일 하나를 `rustc` 로 따로 컴파일한다). 감싼 실행 파일(`codex`·`claude`·`opencode`·`agy`, 만드는
//! 곳은 cargo 시험 도우미와 `tools/twoway/fake_harness.py` 의 `install`)이 상태 폴더 경로를 박아 부른다:
//!
//!   fake_harness <하네스 이름> <상태 폴더> [하네스 인자…]
//!
//! 상태 폴더:
//! - `modes`: 부를 때마다 한 줄씩 쓴다(마지막 줄은 남은 호출 모두). 없으면 `mode`, 그것도 없으면 `ok`.
//! - `session`: 회신 세션 id(없으면 하네스별 기본값).
//! - `actions`: 출력 앞에 작업 폴더에서 할 일, 한 줄에 `<행동>\t<값>`(값의 `\n` 은 줄바꿈, `\\` 는 역사선).
//!   `write\t<상대 경로>=<글>`, `commit\t<메시지>`, `fill_copy\t<글>`(프롬프트의 라운드 사본 경로를 찾아 첫 줄 뒤에 글),
//!   `symlink_copy\t-`(사본을 `.bak` 으로 옮기고 그 자리에 링크, Unix), `sleep\t<초>`, `sigint_parent\t-`(부모에게 SIGINT, Unix),
//!   `fill_review\t<글>`(사본이 있으면 첫 줄을 두고 그 아래를 글로 바꾸고, 하네스 최종 회신 글을 그 글로 바꾼다), `lock_prompt_dir\t-`(opencode
//!   전달 파일 폴더를 읽기·탐색 전용으로, Unix).
//! - 기록: `calls.jsonl`(하네스 이름, 인자, 현재 폴더, 받은 환경 키 이름(값은 적지 않음), 표준 입력과 opencode `--file` 의 길이·요약 값,
//!   모드), `prompt-<n>.txt`, `alive-<pid>`(도는 동안 쥐는 잠금, 손자도), `count`.
//!
//! 모드 12: `ok`, `mismatch`(다른 세션 id), `fail`(rc 2), `quota`(rc 1, `rate_limit_exceeded`), `auth`(rc 1, 401), `missing`(하네스별
//! "세션 없음" 글, rc 1), `empty`(rc 0 무출력), `idle`(한 줄 뒤 잠), `silent`(무출력 잠), `hang`(무출력으로 오래 잠), `child`(손자를
//! 남기고 정상), `garbage`(rc 0, JSON 아닌 출력).
//!
//! `claude` 의 창 없는 세션 명령 넷(실제 2.1.357 로 확인한 동작)은 위 모드와 상관없이 답한다. 세션 하나가 `sessions/<번호>` 파일(한 줄에
//! `<칸>\t<값>`: `name`, `status`, `waiting`, `cwd`, `stopped_at`)이고, 받은 띄우기는 `launches` 에 `<종류>\t<번호>\t<앞 번호>\t<인자 JSON>` 으로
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
//! - `opencode service status`: `service-stopped` 파일이 있으면 `stopped`. 종류 `status`.
//! - `opencode api <METHOD> <경로> …`: 종류는 하는 일의 이름(`create`, `fork`, `synthetic`, `active`, `list`, `get`, `rename`, `delete`,
//!   `interrupt`, `permission`, `form`). `api` 에 `<METHOD>\t<경로>\t<몸>` 을 적는다. 꺼진 서비스는 켜고 받은 환경의 이름을 `service-env` 에 적는다.
//!   `service-lingers` 가 있으면 다시 꺼질 때까지 남는 프로세스를 함께 띄운다.
//!   세션 파일의 `status` 가 `busy` 나 `waiting` 이면 도는 목록에 있다. 없는 번호는 표준 오류 `HTTP 404` 와 종료 1 이다. 목록은 한 쪽에 둘씩이고
//!   받은 거르기는 듣지 않는다.
//!
//! `-p` 는 답을 낸 뒤 작업 폴더의 `.claude/settings.json` 에 기다리는 `Stop` 항목이 있으면 그 훅을 돌리고 끝나기를 기다린다. 출력도 그때까지
//! 나오지 않는다.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::Duration;

/// 손자 프로세스로 다시 부를 때의 첫 인자.
const SLEEP_CHILD: &str = "--sleep-child";
/// 켠 서비스로 남는 프로세스의 첫 인자.
const SERVICE_CHILD: &str = "--service-child";
const DEFAULT_REPLY: &str = "판정: 통과\n- 없음";
const IDLE_SLEEP_SEC: u64 = 60;
const HANG_SLEEP_SEC: u64 = 120;
const UNKNOWN_MODE_EXIT: u8 = 64;
const USAGE_EXIT: u8 = 2;
const SINGLE_COPY_HEAD: &str = "이 위임의 산출은 ";
const SINGLE_COPY_TAIL: &str = " **하나에만**";
const CLUSTER_SEAT_HEAD: &str = "- T-";

fn default_session(harness: &str) -> &'static str {
    match harness {
        "codex" => "0199a0b0-0000-7000-8000-00000000c0de",
        "claude" => "0199a0b0-0000-7000-8000-0000000c1a0d",
        _ => "ses_fake0000000000000000000001",
    }
}

fn other_session(harness: &str) -> String {
    match harness {
        "opencode" => "ses_other000000000000000000002".to_string(),
        _ => {
            let base = default_session(harness);
            format!("{}beef", &base[..base.len() - 4])
        }
    }
}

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

/// 짧은 요약 값(FNV-1a 64비트, 16진 12자). 두 판이 같은 가짜 하네스를 쓰므로 같은 입력은 같은 값이다.
/// `\r\n` 을 `\n` 으로 접는다.
fn fold_crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (index, byte) in data.iter().enumerate() {
        if *byte == b'\r' && data.get(index + 1) == Some(&b'\n') {
            continue;
        }
        out.push(*byte);
    }
    out
}

fn digest(data: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")[..12].to_string()
}

fn unescape(value: &str) -> String {
    let mut text = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            text.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some(other) => text.push(other),
            None => text.push('\\'),
        }
    }
    text
}

/// 프롬프트에서 라운드 사본 경로들(사본 하나 안내 또는 묶음 자리 줄).
fn copy_paths(prompt: &str) -> Vec<PathBuf> {
    if let Some(start) = prompt.find(SINGLE_COPY_HEAD) {
        let rest = &prompt[start + SINGLE_COPY_HEAD.len()..];
        if let Some(end) = rest.find(SINGLE_COPY_TAIL) {
            return vec![PathBuf::from(&rest[..end])];
        }
    }
    prompt
        .lines()
        .filter(|line| line.starts_with(CLUSTER_SEAT_HEAD))
        .filter_map(|line| line.split_once(": ").map(|(_, path)| PathBuf::from(path.trim())))
        .collect()
}

fn fill_copy(copy: &Path, text: &str) {
    let original = fs::read_to_string(copy).expect("사본 읽기");
    let (head, rest) = original.split_once('\n').unwrap_or((original.as_str(), ""));
    fs::write(copy, format!("{head}\n{text}\n{rest}")).expect("사본 쓰기");
}

/// 사본 첫 줄(헤더)을 두고 그 아래를 `text` 로 바꾼다(돌려받을 수 있는 리뷰 라운드를 만들 때).
fn replace_below_header(copy: &Path, text: &str) {
    let original = fs::read_to_string(copy).expect("사본 읽기");
    let head = original.split('\n').next().unwrap_or("");
    fs::write(copy, format!("{head}\n{text}\n")).expect("사본 쓰기");
}

fn git(args: &[&str]) {
    let status = Command::new("git").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().expect("git 실행");
    assert!(status.success(), "git {args:?} 실패");
}

#[cfg(unix)]
fn symlink_copy(copy: &Path) {
    let backup = PathBuf::from(format!("{}.bak", copy.display()));
    fs::rename(copy, &backup).expect("사본 옮기기");
    std::os::unix::fs::symlink(&backup, copy).expect("링크 만들기");
}

#[cfg(not(unix))]
fn symlink_copy(_copy: &Path) {
    panic!("symlink_copy 는 Unix 만");
}

#[cfg(unix)]
fn sigint_parent() {
    let parent = std::os::unix::process::parent_id();
    let status = Command::new("kill").args(["-INT", &parent.to_string()]).status().expect("kill 실행");
    assert!(status.success(), "부모에게 SIGINT 실패");
}

#[cfg(not(unix))]
fn sigint_parent() {
    panic!("sigint_parent 는 Unix 만");
}

/// opencode `--file` 전달 파일이 든 폴더를 읽기·탐색 전용으로 바꾼다(엔진의 전달 파일 삭제가 실패하게, Unix).
#[cfg(unix)]
fn lock_prompt_dir() {
    use std::os::unix::fs::PermissionsExt;
    let args: Vec<String> = std::env::args().collect();
    let index = args.iter().position(|arg| arg == "--file").expect("--file 인자");
    let folder = Path::new(&args[index + 1]).parent().expect("전달 파일 폴더").to_path_buf();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).expect("권한 바꾸기");
}

#[cfg(not(unix))]
fn lock_prompt_dir() {
    panic!("lock_prompt_dir 는 Unix 만");
}

/// 행동을 하고, 최종 회신 글을 바꾸라는 행동이 있으면 그 글.
fn run_actions(state: &Path, prompt: &str) -> Option<String> {
    let mut reply = None;
    for line in read_or(&state.join("actions"), "").lines().filter(|line| !line.trim().is_empty()) {
        let (action, value) = line.split_once('\t').unwrap_or((line, ""));
        let value = unescape(value);
        match action {
            "write" => {
                let (relative, text) = value.split_once('=').unwrap_or((value.as_str(), "x\n"));
                let target = std::env::current_dir().expect("현재 폴더").join(relative);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).expect("폴더 만들기");
                }
                fs::write(target, text).expect("파일 쓰기");
            }
            "commit" => {
                git(&["add", "-A"]);
                git(&["commit", "-q", "-m", &value]);
            }
            "fill_copy" => copy_paths(prompt).iter().for_each(|copy| fill_copy(copy, &value)),
            "fill_review" => {
                copy_paths(prompt).iter().for_each(|copy| replace_below_header(copy, &value));
                reply = Some(value);
            }
            "symlink_copy" => copy_paths(prompt).first().into_iter().for_each(|copy| symlink_copy(copy)),
            "sleep" => sleep(Duration::from_secs_f64(value.parse().expect("초"))),
            "sigint_parent" => sigint_parent(),
            "lock_prompt_dir" => lock_prompt_dir(),
            other => panic!("모르는 행동 {other}"),
        }
    }
    reply
}

fn success(harness: &str, session: &str, reply: &str) {
    let text = json_text(reply);
    let lines = match harness {
        "codex" => vec![
            format!("{{\"type\": \"thread.started\", \"thread_id\": {}}}", json_text(session)),
            format!("{{\"type\": \"item.completed\", \"item\": {{\"type\": \"agent_message\", \"text\": {text}}}}}"),
            "{\"type\": \"turn.completed\", \"usage\": {\"input_tokens\": 3, \"cached_input_tokens\": 0, \"output_tokens\": 1}}".to_string(),
        ],
        "claude" => vec![
            format!("{{\"type\": \"system\", \"subtype\": \"init\", \"session_id\": {}}}", json_text(session)),
            format!("{{\"type\": \"result\", \"subtype\": \"success\", \"is_error\": false, \"result\": {text}, \"session_id\": {}}}", json_text(session)),
        ],
        _ => vec![
            format!("{{\"type\": \"step_start\", \"sessionID\": {}, \"part\": {{\"type\": \"step-start\"}}}}", json_text(session)),
            format!("{{\"type\": \"text\", \"sessionID\": {}, \"part\": {{\"type\": \"text\", \"text\": {text}}}}}", json_text(session)),
            format!(
                "{{\"type\": \"step_finish\", \"sessionID\": {}, \"part\": {{\"tokens\": {{\"input\": 3, \"output\": 1, \"reasoning\": 0, \"cache\": {{\"read\": 0, \"write\": 0}}}}}}}}",
                json_text(session)
            ),
        ],
    };
    let mut out = std::io::stdout().lock();
    for line in lines {
        writeln!(out, "{line}").expect("표준 출력");
    }
    out.flush().expect("표준 출력");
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
                "{{\"id\": {}, \"kind\": \"background\", \"sessionId\": {}, \"name\": {}, \"cwd\": {}",
                json_text(&id[..8]),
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
        fail(&text, 1)
    } else if let Ok(text) = fs::read_to_string(state.join(format!("fail-{kind}"))) {
        fail(&text, 1)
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

/// 세션 노릇을 하는 `agy`.
fn agy_session_command(state: &Path, args: &[String]) -> ExitCode {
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
    if state.join("session-mode").exists() {
        match harness.as_str() {
            "codex" => return codex_session_command(state, args),
            "opencode" => return opencode_session_command(state, args),
            "agy" => return agy_session_command(state, args),
            _ => {}
        }
    }
    let count: usize = read_or(&state.join("count"), "0").trim().parse().unwrap_or(0);
    fs::write(state.join("count"), (count + 1).to_string()).expect("count");
    let modes: Vec<String> = read_or(&state.join("modes"), "").lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect();
    let mode = match modes.as_slice() {
        [] => Some(read_or(&state.join("mode"), "ok").trim().to_string()).filter(|mode| !mode.is_empty()).unwrap_or_else(|| "ok".into()),
        listed => listed[count.min(listed.len() - 1)].clone(),
    };
    let session = Some(read_or(&state.join("session"), "").trim().to_string()).filter(|text| !text.is_empty());
    let mut stdin = Vec::new();
    if harness == "codex" || harness == "claude" {
        std::io::stdin().read_to_end(&mut stdin).expect("표준 입력");
    }
    let mut prompt = String::from_utf8_lossy(&stdin).into_owned();
    let mut file_info = "null".to_string();
    if let Some(index) = args.iter().position(|arg| arg == "--file") {
        let path = args.get(index + 1).cloned().unwrap_or_default();
        file_info = match fs::read(&path) {
            Ok(data) => {
                prompt = String::from_utf8_lossy(&data).into_owned();
                format!("{{\"len\": {}, \"sha\": {}}}", data.len(), json_text(&digest(&data)))
            }
            Err(error) => format!("{{\"error\": {}}}", json_text(&format!("{:?}", error.kind()))),
        };
    }
    // Windows 의 Python 판은 텍스트 모드로 프롬프트를 보내 `\n` 이 `\r\n` 이 된다(R4-06 다른 동작 D14). 두 판을 맞대는 길이와 해시는
    // 줄 끝을 `\n` 으로 접은 바이트로 잰다(Rust 판은 `\n` 그대로 보내 접을 것이 없다).
    let recorded_stdin = if cfg!(windows) { fold_crlf(&stdin) } else { stdin.clone() };
    let env_keys: BTreeSet<String> = std::env::vars_os().map(|(key, _)| key.to_string_lossy().into_owned()).collect();
    let cwd = std::env::current_dir().map(|path| path.display().to_string()).unwrap_or_default();
    append(
        &state.join("calls.jsonl"),
        &format!(
            "{{\"harness\": {}, \"args\": {}, \"cwd\": {}, \"env_keys\": {}, \"stdin\": {{\"len\": {}, \"sha\": {}}}, \"file\": {file_info}, \"mode\": {}}}\n",
            json_text(harness),
            json_list(args),
            json_text(&cwd),
            json_list(&env_keys.into_iter().collect::<Vec<_>>()),
            recorded_stdin.len(),
            json_text(&digest(&recorded_stdin)),
            json_text(&mode)
        ),
    );
    fs::write(state.join(format!("prompt-{count}.txt")), &prompt).expect("프롬프트 기록");
    let reply = run_actions(state, &prompt).unwrap_or_else(|| DEFAULT_REPLY.to_string());
    let session_id = session.unwrap_or_else(|| default_session(harness).to_string());
    if harness == "claude" {
        run_waiting_stop_hook(&session_id);
    }
    match mode.as_str() {
        "ok" => success(harness, &session_id, &reply),
        "mismatch" => success(harness, &other_session(harness), &reply),
        "fail" => return fail("boom\n", 2),
        "quota" => return fail("rate_limit_exceeded\n", 1),
        "auth" => return fail("unexpected status 401 Unauthorized\n", 1),
        "missing" => {
            let text = match harness.as_str() {
                "claude" => "No conversation found with session ID: x\n",
                "codex" => "Error: thread/resume failed: no rollout found for thread id x (code -32600)\n",
                _ => "Error: Session not found\n",
            };
            return fail(text, 1);
        }
        "empty" => {}
        "garbage" => println!("this is not json"),
        "idle" => {
            println!("{{\"type\":\"thread.started\",\"thread_id\":{}}}", json_text(&session_id));
            std::io::stdout().flush().expect("표준 출력");
            sleep(Duration::from_secs(IDLE_SLEEP_SEC));
        }
        "silent" => sleep(Duration::from_secs(IDLE_SLEEP_SEC)),
        "hang" => sleep(Duration::from_secs(HANG_SLEEP_SEC)),
        "child" => {
            let me = std::env::current_exe().expect("자기 경로");
            Command::new(me).arg(SLEEP_CHILD).arg(state).spawn().expect("손자 띄우기");
            success(harness, &session_id, &reply);
        }
        other => return fail(&format!("모르는 모드 {other}\n"), UNKNOWN_MODE_EXIT),
    }
    ExitCode::SUCCESS
}

//! 가짜 하네스 — 실제 하네스와 모델을 부르지 않는다. `pm delegate` 명령 시험(cargo)과 두 판 대조(`tools/twoway`)가 함께 쓴다.
//!
//! 표준 라이브러리만 쓴다(cargo 시험이 이 파일 하나를 `rustc` 로 따로 컴파일한다). 감싼 실행 파일(`codex`·`claude`·`opencode`, 만드는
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
//!   모드), `prompt-<n>.txt`, `pids`(자기 pid), `grandchild.pid`, `count`.
//!
//! 모드 12: `ok`, `mismatch`(다른 세션 id), `fail`(rc 2), `quota`(rc 1, `rate_limit_exceeded`), `auth`(rc 1, 401), `missing`(하네스별
//! "세션 없음" 글, rc 1), `empty`(rc 0 무출력), `idle`(한 줄 뒤 잠), `silent`(무출력 잠), `hang`(무출력으로 오래 잠), `child`(손자를
//! 남기고 정상), `garbage`(rc 0, JSON 아닌 출력).

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::Duration;

/// 손자 프로세스로 다시 부를 때의 첫 인자.
const SLEEP_CHILD: &str = "--sleep-child";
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

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some(SLEEP_CHILD) {
        sleep(Duration::from_secs(argv.get(1).and_then(|value| value.parse().ok()).unwrap_or(IDLE_SLEEP_SEC)));
        return ExitCode::SUCCESS;
    }
    let [harness, state, args @ ..] = argv.as_slice() else {
        eprintln!("사용: fake_harness <하네스 이름> <상태 폴더> [하네스 인자…]");
        return ExitCode::from(USAGE_EXIT);
    };
    let state = Path::new(state);
    append(&state.join("pids"), &format!("{}\n", std::process::id()));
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
            let child = Command::new(me).args([SLEEP_CHILD, &IDLE_SLEEP_SEC.to_string()]).spawn().expect("손자 띄우기");
            fs::write(state.join("grandchild.pid"), child.id().to_string()).expect("손자 pid");
            success(harness, &session_id, &reply);
        }
        other => return fail(&format!("모르는 모드 {other}\n"), UNKNOWN_MODE_EXIT),
    }
    ExitCode::SUCCESS
}

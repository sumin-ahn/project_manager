//! 시험 전용 가짜 pm. 시험 서버의 pm 자리(데스크톱 앱 옆 pm 꼴)에 이 실행 파일의 하드 링크를 두고, 모든 시험 홈을 이 하나로 부른다(대본은
//! `--home` 값으로 고른다).
//!
//! - argv 는 `--home <홈> 나머지…` 여야 한다(아니면 종료 코드 98).
//! - 대본 `<홈>.fake-pm.json`(홈 폴더 밖, 같은 부모): `{"앞 토큰 공백 이음": {"rc", "stdout", "stdout_file", "stdout_hex",
//!   "stderr", "sleep_ms", "hold_ms", "wait_for"}}`(칸은 모두 생략 가능). 나머지 토큰을 공백으로 이은 글이 키와 같거나 `키 + " "` 로 시작하는
//!   가장 긴 키를 고른다(빈 키는 모두와 맞는다). 대본이 없거나 깨지면 97, 맞는 키가 없으면 96.
//! - 고른 뒤 먼저 `<홈>.fake-pm-calls.jsonl` 에 `{"home":"--home 값","argv":[나머지…],"cwd":"작업 폴더"}` 한 줄을 붙인다(홈 안에는 쓰지 않는다).
//!   하네스의 세션 번호나 `PM_FAKE_SEEN` 변수를 받았으면 그 이름들을 `"seen"` 칸에 더한다.
//! - `wait_for` 가 있으면 그 파일이 생길 때까지 기다린다(60초 넘으면 95). 그 뒤 `sleep_ms` 만큼 자고 표준 출력(`stdout_file`,
//!   `stdout_hex`, `stdout` 차례로 있는 것 하나)과 표준 오류를 쓰고, `hold_ms` 만큼 더 잔 뒤 `rc` 로 끝난다(쓴 뒤 멈춘 자식).

use pm_infra::session_store::HARNESS_SESSION_ENV;
use serde_json::{json, Map, Value};
use std::io::Write;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const HOME_FLAG: &str = "--home";
/// 세션 번호가 아닌 변수. 함께 빠지지 않는지 본다.
const OTHER_VARIABLE: &str = "PM_FAKE_SEEN";
const SCRIPT_SUFFIX: &str = ".fake-pm.json";
const CALLS_SUFFIX: &str = ".fake-pm-calls.jsonl";
const BAD_ARGV: u8 = 98;
const BAD_SCRIPT: u8 = 97;
const NO_ANSWER: u8 = 96;
const WAIT_TIMED_OUT: u8 = 95;
const WAIT_POLL: Duration = Duration::from_millis(10);
const WAIT_LIMIT: Duration = Duration::from_secs(60);

fn fail(code: u8, message: &str) -> ExitCode {
    eprintln!("fake_pm: {message}");
    ExitCode::from(code)
}

fn text<'a>(answer: &'a Map<String, Value>, key: &str) -> &'a str {
    answer.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    if hex.len() % 2 != 0 {
        return Err(format!("stdout_hex 의 글자 수가 홀수다: {hex}"));
    }
    (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).map_err(|error| format!("stdout_hex: {error}"))).collect()
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (home, rest) = match argv.split_first() {
        Some((flag, tail)) if flag == HOME_FLAG && !tail.is_empty() => (&tail[0], &tail[1..]),
        _ => return fail(BAD_ARGV, "첫 인자가 --home 이 아니다"),
    };
    let script_path = format!("{home}{SCRIPT_SUFFIX}");
    let script: Map<String, Value> = match std::fs::read_to_string(&script_path).map_err(|error| error.to_string())
        .and_then(|body| serde_json::from_str(&body).map_err(|error| error.to_string()))
    {
        Ok(script) => script,
        Err(error) => return fail(BAD_SCRIPT, &format!("대본을 읽지 못했다: {script_path} ({error})")),
    };
    let joined = rest.join(" ");
    let chosen = script
        .iter()
        .filter(|(key, _)| key.is_empty() || joined == **key || joined.starts_with(&format!("{key} ")))
        .max_by_key(|(key, _)| key.len());
    let Some((_, Value::Object(answer))) = chosen else {
        return fail(NO_ANSWER, &format!("정해 둔 답이 없다: {joined}"));
    };
    let cwd = std::env::current_dir().map(|cwd| cwd.to_string_lossy().into_owned()).unwrap_or_default();
    let mut record = json!({"home": home, "argv": rest, "cwd": cwd});
    let names = HARNESS_SESSION_ENV.iter().map(|(_, name)| *name).chain([OTHER_VARIABLE]);
    let seen: Vec<&str> = names.filter(|name| std::env::var_os(name).is_some()).collect();
    if !seen.is_empty() {
        record["seen"] = json!(seen);
    }
    let line = format!("{record}\n");
    let calls_path = format!("{home}{CALLS_SUFFIX}");
    let appended = std::fs::OpenOptions::new().create(true).append(true).open(&calls_path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(error) = appended {
        return fail(BAD_SCRIPT, &format!("기록을 쓰지 못했다: {calls_path} ({error})"));
    }
    let wait_for = text(answer, "wait_for");
    if !wait_for.is_empty() {
        let started = Instant::now();
        while !std::path::Path::new(wait_for).exists() {
            if started.elapsed() > WAIT_LIMIT {
                return fail(WAIT_TIMED_OUT, &format!("기다린 파일이 생기지 않았다: {wait_for}"));
            }
            std::thread::sleep(WAIT_POLL);
        }
    }
    std::thread::sleep(Duration::from_millis(answer.get("sleep_ms").and_then(Value::as_u64).unwrap_or(0)));
    let stdout = if !text(answer, "stdout_file").is_empty() {
        std::fs::read(text(answer, "stdout_file")).map_err(|error| error.to_string())
    } else if !text(answer, "stdout_hex").is_empty() {
        hex_bytes(text(answer, "stdout_hex"))
    } else {
        Ok(text(answer, "stdout").as_bytes().to_vec())
    };
    let stdout = match stdout {
        Ok(stdout) => stdout,
        Err(error) => return fail(BAD_SCRIPT, &error),
    };
    let written = std::io::stdout().write_all(&stdout).and_then(|()| std::io::stdout().flush())
        .and_then(|()| std::io::stderr().write_all(text(answer, "stderr").as_bytes()))
        .and_then(|()| std::io::stderr().flush());
    if let Err(error) = written {
        return fail(BAD_SCRIPT, &format!("출력을 쓰지 못했다 ({error})"));
    }
    std::thread::sleep(Duration::from_millis(answer.get("hold_ms").and_then(Value::as_u64).unwrap_or(0)));
    let rc = answer.get("rc").and_then(Value::as_i64).unwrap_or(0);
    std::process::exit(i32::try_from(rc).unwrap_or(i32::MAX))
}

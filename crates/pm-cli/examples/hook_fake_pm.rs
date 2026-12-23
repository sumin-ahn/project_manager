//! 가짜 `pm` — 훅 명령 글과 OpenCode 플러그인 시험이 PATH 폴더의 `pm`(Windows `pm.exe`) 자리에 둔다.
//!
//! 표준 라이브러리만 쓴다(cargo 시험이 이 파일 하나를 `rustc` 로 따로 컴파일한다). 받은 인자와 표준 입력 길이를 한 줄 JSON
//! `{"fake":true,"args":[…],"stdin":<바이트 수>}` 로 표준 출력에 낸다. 실행 파일 옆 파일(같은 이름에 확장자만 다름)로 거동을 바꾼다:
//! - `<이름>.rc`: 종료 코드(없으면 0).
//! - `<이름>.silent`: 표준 출력을 내지 않는다.
//! - `<이름>.out`: 위 JSON 대신 이 파일의 바이트를 그대로 낸다.
//! - `<이름>.err`: 이 파일의 바이트를 표준 오류에 낸다.
//! - `<이름>.big`: 이 수만큼의 `x` 를 표준 출력에 낸다(출력 상한 시험).
//! - 부를 때마다 `<이름>.calls` 에 위 JSON 한 줄을 덧붙인다(인자에 든 줄바꿈·따옴표는 JSON 이스케이프).
//!
//! 하위 명령마다 거동을 따로 줄 수 있다(OpenCode 플러그인 시험). 하위 명령 열쇠는 `--home <홈>` 뒤 두 낱말을 `-` 로 이은 것이고
//! (`log-snapshot` 등), `hook opencode <이름>` 이면 셋째 낱말까지다(`hook-opencode-tool` 등). `<이름>.<열쇠>.<종류>` 파일이 하나라도
//! 있으면 그 열쇠의 호출은 그 파일들(종류는 위와 같음)만 본다. 없고 `<이름>.real` 이 있으면 그 파일에 적힌 실행 파일(실제 `pm`)에
//! 같은 인자와 표준 입력을 넘기고 그 표준 출력·표준 오류·종료 코드를 그대로 돌려준다. 둘 다 없으면 위의 이름 단위 거동이다.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const BEHAVIOR_KINDS: [&str; 5] = ["rc", "silent", "out", "err", "big"];

fn json_text(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn sibling(exe: &Path, extension: &str) -> PathBuf {
    exe.with_extension(extension)
}

/// 하위 명령 열쇠 — `--home <홈>` 을 건너뛴 앞 두 낱말. `hook opencode` 면 셋이다.
fn subcommand_key(args: &[String]) -> Option<String> {
    let rest = if args.first().map(String::as_str) == Some("--home") { args.get(2..).unwrap_or(&[]) } else { args };
    match rest {
        [first, second, third, ..] if first == "hook" && second == "opencode" => Some(format!("{first}-{second}-{third}")),
        [first, second, ..] => Some(format!("{first}-{second}")),
        [first] => Some(first.clone()),
        [] => None,
    }
}

/// 거동 파일의 접두 확장자 — 그 열쇠의 파일이 하나라도 있으면 `<열쇠>.`, 아니면 빈 글.
fn behavior_prefix(exe: &Path, key: Option<&str>) -> Option<String> {
    let key = key?;
    BEHAVIOR_KINDS.iter().any(|kind| sibling(exe, &format!("{key}.{kind}")).exists()).then(|| format!("{key}."))
}

/// 실제 `pm` 에 넘겨 그 결과를 그대로 돌려준다.
fn delegate(real: &str, args: &[String], input: &[u8]) -> ExitCode {
    let mut child = Command::new(real.trim()).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("실제 pm 띄우기");
    let mut pipe = child.stdin.take().expect("표준 입력");
    let _ = pipe.write_all(input);
    drop(pipe);
    let output = child.wait_with_output().expect("실제 pm 기다리기");
    let _ = std::io::stdout().write_all(&output.stdout);
    let _ = std::io::stderr().write_all(&output.stderr);
    let _ = std::io::stdout().flush();
    ExitCode::from((output.status.code().unwrap_or(1) & 0xff) as u8)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let exe = std::env::current_exe().expect("실행 파일 경로");
    let line = format!("{{\"fake\":true,\"args\":[{}],\"stdin\":{}}}", args.iter().map(|arg| json_text(arg)).collect::<Vec<_>>().join(","), input.len());
    if let Ok(mut calls) = fs::OpenOptions::new().create(true).append(true).open(sibling(&exe, "calls")) {
        let _ = writeln!(calls, "{line}");
    }
    let key = subcommand_key(&args);
    let prefix = behavior_prefix(&exe, key.as_deref());
    if prefix.is_none() {
        if let Ok(real) = fs::read_to_string(sibling(&exe, "real")) {
            return delegate(&real, &args, &input);
        }
    }
    let prefix = prefix.unwrap_or_default();
    let file = |kind: &str| sibling(&exe, &format!("{prefix}{kind}"));
    if let Ok(bytes) = fs::read(file("err")) {
        let _ = std::io::stderr().write_all(&bytes);
    }
    let mut stdout = std::io::stdout();
    if let Ok(count) = fs::read_to_string(file("big")) {
        let count: usize = count.trim().parse().expect("큰 출력 수");
        let _ = stdout.write_all(&vec![b'x'; count]);
    } else if let Ok(bytes) = fs::read(file("out")) {
        let _ = stdout.write_all(&bytes);
    } else if !file("silent").exists() {
        let _ = writeln!(stdout, "{line}");
    }
    let _ = stdout.flush();
    let code: u8 = fs::read_to_string(file("rc")).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0);
    ExitCode::from(code)
}

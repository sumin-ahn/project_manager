//! 인자 해석 (Python `__main__.main` 의 argparse 를 공통 규칙인 clap 규칙으로). 인자는 `--registry <경로>`, `--port <번호>`,
//! `--log <파일>`(셋 다 `--이름=<값>` 꼴도), `--smoke`, `--version`, `-h`/`--help` 여섯이다.
//!
//! - 왼쪽부터 읽고, 인자 하나의 오류는 만난 자리에서 낸다(clap 과 같다). `-h`/`--help` 는 만난 자리에서 도움말로 끝낸다(그 뒤는 보지
//!   않는다). 짧은 인자는 `-h` 하나라 `-h` 로 시작하는 짧은 인자 묶음(`-hx`, `-h=x`)도 clap 처럼 도움말이다.
//! - `--port` 값은 clap 의 정수 해석기와 같게 부호 붙은 십진수(`+80`, `-0`)를 읽고 0~65535 안만 받는다. 공백·`_`·ASCII 밖 숫자는
//!   거절한다.
//! - 값을 다음 인자에서 가져올 때 그 인자가 `-` 로 시작하고 두 글자 이상이면 값으로 받지 않고 값 없음 오류다. 붙인 꼴
//!   (`--registry=--smoke`)의 값은 그대로 값이다. `-` 하나는 값이다.
//! - 모르는 인자, 값 없는 인자, 같은 인자 두 번, 위치 인자(`--` 뒤 포함), 빈 `--registry`·`--log`, `u16` 밖 `--port` 는 사용법 오류(종료
//!   코드 2)다. 뒤에 아무것도 없는 `--` 는 받는다(clap 과 같다, argparse 는 거절).
//! - `--registry`·`--log` 값은 OS 문자열 그대로다(붙인 꼴도). 해석은 GTK·WebView2·포트·파일을 건드리지 않는다.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

pub const USAGE: &str = "사용법: pm-manager [--registry <경로>] [--port <번호>] [--log <파일>] [--smoke] [--version]

PM 프로젝트 관리자 (창 하나)

  --registry <경로>  등록부(projects.json) 위치 덮어쓰기 (기본: 사용자 설정 폴더)
  --port <번호>      창과 브라우저가 함께 붙는 로컬 서버 포트 (기본: 빈 포트 자동)
  --log <파일>       출력 줄을 표준 출력 대신 이 파일에 덧붙여 쓴다 (pm config manager 가 Windows 에서 준다)
  --smoke            창을 열어 화면·뒤쪽을 한 번 확인하고 닫는다 (사람 없이, 종료 코드 0=정상)
  --version          판을 찍고 끝낸다
  -h, --help         이 도움말을 찍고 끝낸다";

const REGISTRY: &str = "--registry";
const PORT: &str = "--port";
const LOG: &str = "--log";
const SMOKE: &str = "--smoke";
const VERSION: &str = "--version";
const HELP_SHORT: &str = "-h";
const HELP_LONG: &str = "--help";
const OPTIONS_END: &str = "--";
const VALUE_SEPARATOR: u8 = b'=';
const OPTION_HEAD: u8 = b'-';
const HELP_SHORT_LETTER: u8 = b'h';

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Open(Options),
    Smoke(Options),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `--registry` 값 그대로(풀기는 뒤쪽이 한다). 없으면 사용자 설정 폴더.
    pub registry: Option<PathBuf>,
    /// 0 이면 OS 가 고른 빈 포트.
    pub port: u16,
    /// 출력 줄을 쓸 기록 파일(없으면 표준 출력).
    pub log: Option<PathBuf>,
}

/// 사용법 오류의 설명(표준 오류에 `error: <설명>` 으로 나간다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageError(pub String);

#[derive(Default)]
struct Seen {
    registry: Option<OsString>,
    port: Option<u16>,
    log: Option<OsString>,
    smoke: bool,
    version: bool,
}

fn shown(value: &OsStr) -> String {
    format!("{value:?}")
}

fn twice(flag: &str) -> UsageError {
    UsageError(format!("{flag} 를 두 번 받았다"))
}

fn no_value(flag: &str) -> UsageError {
    UsageError(format!("{flag} 의 값이 없다"))
}

fn flag(slot: &mut bool, name: &str) -> Result<(), UsageError> {
    if *slot {
        return Err(twice(name));
    }
    *slot = true;
    Ok(())
}

fn port_value(value: &OsStr) -> Result<u16, UsageError> {
    value
        .to_str()
        .and_then(|text| text.parse::<i64>().ok())
        .and_then(|number| u16::try_from(number).ok())
        .ok_or_else(|| UsageError(format!("{PORT} 는 0~65535 십진수다: {}", shown(value))))
}

fn set_registry(seen: &mut Seen, value: &OsStr) -> Result<(), UsageError> {
    if seen.registry.is_some() {
        return Err(twice(REGISTRY));
    }
    if value.is_empty() {
        return Err(UsageError(format!("{REGISTRY} 의 값이 비었다")));
    }
    seen.registry = Some(value.to_os_string());
    Ok(())
}

fn set_log(seen: &mut Seen, value: &OsStr) -> Result<(), UsageError> {
    if seen.log.is_some() {
        return Err(twice(LOG));
    }
    if value.is_empty() {
        return Err(UsageError(format!("{LOG} 의 값이 비었다")));
    }
    seen.log = Some(value.to_os_string());
    Ok(())
}

fn set_port(seen: &mut Seen, value: &OsStr) -> Result<(), UsageError> {
    if seen.port.is_some() {
        return Err(twice(PORT));
    }
    seen.port = Some(port_value(value)?);
    Ok(())
}

/// `--이름=<값>` 꼴이면 `=` 뒤의 값(OS 문자열 그대로).
fn attached_value<'a>(argument: &'a OsStr, name: &str) -> Option<&'a OsStr> {
    let bytes = argument.as_encoded_bytes();
    let value = bytes.strip_prefix(name.as_bytes())?.strip_prefix(&[VALUE_SEPARATOR])?;
    // SAFETY: `value` 는 `as_encoded_bytes` 의 바이트를 ASCII 머리(`--이름=`) 바로 뒤에서 자른 꼬리다. 비어 있지 않은 UTF-8 글
    // 바로 뒤에서 자른 조각은 같은 플랫폼의 OS 문자열 바이트로 유효하다(`OsStr::from_encoded_bytes_unchecked` 의 조건).
    Some(unsafe { OsStr::from_encoded_bytes_unchecked(value) })
}

/// 다음 인자를 `flag` 의 값으로. 없거나 `-` 로 시작하는 두 글자 이상 인자면 값 없음이다.
fn next_value<'a>(rest: &mut std::slice::Iter<'a, OsString>, flag: &str) -> Result<&'a OsStr, UsageError> {
    let value = rest.next().ok_or_else(|| no_value(flag))?;
    let bytes = value.as_encoded_bytes();
    if bytes.len() > 1 && bytes[0] == OPTION_HEAD {
        return Err(no_value(flag));
    }
    Ok(value)
}

/// `-h` 로 시작하는 짧은 인자(묶음 포함). `--` 로 시작하는 긴 인자는 아니다.
fn is_short_help(argument: &OsStr) -> bool {
    let bytes = argument.as_encoded_bytes();
    bytes.len() >= HELP_SHORT.len() && bytes[0] == OPTION_HEAD && bytes[1] == HELP_SHORT_LETTER
}

fn unknown(argument: &OsStr) -> UsageError {
    match argument.to_str() {
        Some(text) => UsageError(format!("모르는 인자: {text}")),
        None => UsageError(format!("모르는 인자: {}", shown(argument))),
    }
}

fn positional(argument: &OsStr) -> UsageError {
    UsageError(format!("위치 인자는 받지 않는다: {}", shown(argument)))
}

pub fn parse(argv: &[OsString]) -> Result<Command, UsageError> {
    let mut seen = Seen::default();
    let mut rest = argv.iter();
    while let Some(argument) = rest.next() {
        if let Some(value) = attached_value(argument, REGISTRY) {
            set_registry(&mut seen, value)?;
            continue;
        }
        if let Some(value) = attached_value(argument, PORT) {
            set_port(&mut seen, value)?;
            continue;
        }
        if let Some(value) = attached_value(argument, LOG) {
            set_log(&mut seen, value)?;
            continue;
        }
        match argument.to_str() {
            Some(REGISTRY) => set_registry(&mut seen, next_value(&mut rest, REGISTRY)?)?,
            Some(PORT) => set_port(&mut seen, next_value(&mut rest, PORT)?)?,
            Some(LOG) => set_log(&mut seen, next_value(&mut rest, LOG)?)?,
            Some(SMOKE) => flag(&mut seen.smoke, SMOKE)?,
            Some(VERSION) => flag(&mut seen.version, VERSION)?,
            Some(HELP_LONG) => return Ok(Command::Help),
            _ if is_short_help(argument) => return Ok(Command::Help),
            Some(OPTIONS_END) => match rest.next() {
                Some(after) => return Err(positional(after)),
                None => break,
            },
            _ if argument.as_encoded_bytes().len() > 1 && argument.as_encoded_bytes()[0] == OPTION_HEAD => {
                return Err(unknown(argument))
            }
            _ => return Err(positional(argument)),
        }
    }
    Ok(command(seen))
}

fn command(seen: Seen) -> Command {
    if seen.version {
        return Command::Version;
    }
    let options = Options { registry: seen.registry.map(PathBuf::from), port: seen.port.unwrap_or(0), log: seen.log.map(PathBuf::from) };
    if seen.smoke {
        Command::Smoke(options)
    } else {
        Command::Open(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(argv: &[&str]) -> Result<Command, UsageError> {
        parse(&argv.iter().map(OsString::from).collect::<Vec<_>>())
    }

    fn options(registry: Option<&str>, port: u16) -> Options {
        Options { registry: registry.map(PathBuf::from), port, log: None }
    }

    fn refused(reason: &str) -> Result<Command, UsageError> {
        Err(UsageError(reason.to_string()))
    }

    /// `head` 뒤에 UTF-8 로 풀리지 않는 한 단위를 붙인 OS 문자열(Unix 는 바이트 0xFF, Windows 는 짝 없는 서로게이트 0xD800).
    #[cfg(unix)]
    fn non_utf8(head: &str) -> OsString {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = head.as_bytes().to_vec();
        bytes.push(0xff);
        OsString::from_vec(bytes)
    }

    #[cfg(windows)]
    fn non_utf8(head: &str) -> OsString {
        use std::os::windows::ffi::OsStringExt;
        let mut wide: Vec<u16> = head.encode_utf16().collect();
        wide.push(0xd800);
        OsString::from_wide(&wide)
    }

    /// 정상 넷과 판·도움말.
    #[test]
    fn the_four_flags_and_the_help_are_read() {
        assert_eq!(parsed(&[]), Ok(Command::Open(options(None, 0))));
        assert_eq!(parsed(&["--registry", "/r/p.json", "--port", "8765"]), Ok(Command::Open(options(Some("/r/p.json"), 8765))));
        assert_eq!(parsed(&["--registry=/r/p.json", "--smoke"]), Ok(Command::Smoke(options(Some("/r/p.json"), 0))));
        assert_eq!(parsed(&["--port", "0", "--smoke"]), Ok(Command::Smoke(options(None, 0))));
        assert_eq!(parsed(&["--port", "65535"]), Ok(Command::Open(options(None, 65535))));
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--smoke", "--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--version", "--smoke"]), Ok(Command::Version));
        assert_eq!(parsed(&["-h"]), Ok(Command::Help));
        assert_eq!(parsed(&["--help", "--version"]), Ok(Command::Help));
        assert_eq!(parsed(&["--version", "--help"]), Ok(Command::Help));
    }

    /// `--log <파일>`(T-1159): 띄운 꼴·붙인 꼴, 빈 값·두 번·값 없음은 사용법 오류.
    #[test]
    fn the_log_flag_takes_a_file() {
        let logged = |log: &str| Options { registry: None, port: 0, log: Some(PathBuf::from(log)) };
        assert_eq!(parsed(&["--log", "manager.log"]), Ok(Command::Open(logged("manager.log"))));
        assert_eq!(parsed(&["--log=C:\\d\\manager.log", "--smoke"]), Ok(Command::Smoke(logged("C:\\d\\manager.log"))));
        assert_eq!(parsed(&["--log", "manager.log", "--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--log", ""]), refused("--log 의 값이 비었다"));
        assert_eq!(parsed(&["--log="]), refused("--log 의 값이 비었다"));
        assert_eq!(parsed(&["--log", "a", "--log=b"]), refused("--log 를 두 번 받았다"));
        assert_eq!(parsed(&["--log"]), refused("--log 의 값이 없다"));
        assert_eq!(parsed(&["--log", "--smoke"]), refused("--log 의 값이 없다"));
    }

    /// 오류 갈래: 범위 밖·수 아닌 포트, 빈 등록부, 모르는 인자, 값 없음, 두 번, 위치 인자. 어느 것도 명령을 돌려주지 않는다.
    #[test]
    fn every_usage_error_is_refused_with_its_reason() {
        let cases: [(&[&str], &str); 21] = [
            (&["--port", "70000"], r#"--port 는 0~65535 십진수다: "70000""#),
            (&["--port", "abc"], r#"--port 는 0~65535 십진수다: "abc""#),
            (&["--port", ""], r#"--port 는 0~65535 십진수다: """#),
            (&["--port", "70000", "--version"], r#"--port 는 0~65535 십진수다: "70000""#),
            (&["--registry", ""], "--registry 의 값이 비었다"),
            (&["--registry="], "--registry 의 값이 비었다"),
            (&["--window"], "모르는 인자: --window"),
            (&["--reg", "/a"], "모르는 인자: --reg"),
            (&["--sm"], "모르는 인자: --sm"),
            (&["-x"], "모르는 인자: -x"),
            (&["-xh"], "모르는 인자: -xh"),
            (&["--help=x"], "모르는 인자: --help=x"),
            (&["--smoke=1"], "모르는 인자: --smoke=1"),
            (&["--port"], "--port 의 값이 없다"),
            (&["--registry"], "--registry 의 값이 없다"),
            (&["--smoke", "--smoke"], "--smoke 를 두 번 받았다"),
            (&["--version", "--version"], "--version 를 두 번 받았다"),
            (&["--registry", "a", "--registry=b"], "--registry 를 두 번 받았다"),
            (&["--port=1", "--port", "2"], "--port 를 두 번 받았다"),
            (&["extra"], r#"위치 인자는 받지 않는다: "extra""#),
            (&["-"], r#"위치 인자는 받지 않는다: "-""#),
        ];
        for (argv, reason) in cases {
            assert_eq!(parsed(argv), refused(reason), "{argv:?}");
        }
    }

    /// 값의 꼴(clap 규칙): `=` 로 붙인 값은 무엇이든 값이고, 다음 인자에서 가져오는 값은 `-` 로 시작하는 두 글자 이상이면 값 없음이다.
    /// `--` 뒤의 인자는 위치 인자이고, 뒤에 아무것도 없는 `--` 는 받는다.
    #[test]
    fn the_value_forms_follow_the_clap_rule() {
        assert_eq!(parsed(&["--port=8765"]), Ok(Command::Open(options(None, 8765))));
        assert_eq!(parsed(&["--port=8765", "--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--registry=--smoke"]), Ok(Command::Open(options(Some("--smoke"), 0))));
        assert_eq!(parsed(&["--registry=a=b"]), Ok(Command::Open(options(Some("a=b"), 0))));
        assert_eq!(parsed(&["--registry", "-"]), Ok(Command::Open(options(Some("-"), 0))));
        assert_eq!(parsed(&["--smoke", "--"]), Ok(Command::Smoke(options(None, 0))));
        assert_eq!(parsed(&["--registry", "--smoke"]), refused("--registry 의 값이 없다"));
        assert_eq!(parsed(&["--registry", "--"]), refused("--registry 의 값이 없다"));
        assert_eq!(parsed(&["--registry", "-x"]), refused("--registry 의 값이 없다"));
        assert_eq!(parsed(&["--port", "--smoke"]), refused("--port 의 값이 없다"));
        assert_eq!(parsed(&["--port", "-1"]), refused("--port 의 값이 없다"));
        assert_eq!(parsed(&["--port", "-"]), refused(r#"--port 는 0~65535 십진수다: "-""#));
        assert_eq!(parsed(&["--port="]), refused(r#"--port 는 0~65535 십진수다: """#));
        assert_eq!(parsed(&["--port=-1"]), refused(r#"--port 는 0~65535 십진수다: "-1""#));
        // 부호 붙은 십진수(clap 의 정수 해석기와 같다): `+` 는 받고, `-0` 은 0, 그 밖의 음수·부호만·공백·`_`·ASCII 밖 숫자는 거절.
        assert_eq!(parsed(&["--port", "+80"]), Ok(Command::Open(options(None, 80))));
        assert_eq!(parsed(&["--port=+80"]), Ok(Command::Open(options(None, 80))));
        assert_eq!(parsed(&["--port", "+65535"]), Ok(Command::Open(options(None, 65535))));
        assert_eq!(parsed(&["--port=0080"]), Ok(Command::Open(options(None, 80))));
        assert_eq!(parsed(&["--port=-0"]), Ok(Command::Open(options(None, 0))));
        assert_eq!(parsed(&["--port", "-80"]), refused("--port 의 값이 없다"));
        for value in ["-80", "+", "+-1", " 80", "80 ", "0_80", "+65536", "٣"] {
            let argument = format!("--port={value}");
            assert_eq!(parsed(&[argument.as_str()]), refused(&format!("--port 는 0~65535 십진수다: {value:?}")), "{value}");
        }
        assert_eq!(parsed(&["--", "x"]), refused(r#"위치 인자는 받지 않는다: "x""#));
        assert_eq!(parsed(&["--", "--help"]), refused(r#"위치 인자는 받지 않는다: "--help""#));
    }

    /// 도움말은 만난 자리에서 끝내고(그 앞 인자의 오류는 먼저 난다), `--registry` 값은 붙인 꼴도 띄운 꼴도 OS 문자열 그대로다.
    #[test]
    fn help_and_os_string_values_follow_the_clap_rule() {
        assert_eq!(parsed(&["--help", "--bogus"]), Ok(Command::Help));
        assert_eq!(parsed(&["-h", "--bogus"]), Ok(Command::Help));
        assert_eq!(parsed(&["--help", "--port", "70000"]), Ok(Command::Help));
        assert_eq!(parsed(&["--help", "--"]), Ok(Command::Help));
        // 짧은 인자는 `-h` 하나라 `-h` 로 시작하는 묶음은 도움말이다(clap 과 같다).
        for cluster in ["-hx", "-hh", "-h=x", "-hfoo", "-h-"] {
            assert_eq!(parsed(&[cluster, "--bogus"]), Ok(Command::Help), "{cluster}");
        }
        assert_eq!(parsed(&["--bogus", "-hx"]), refused("모르는 인자: --bogus"));
        assert_eq!(parsed(&["--port", "70000", "--help"]), refused(r#"--port 는 0~65535 십진수다: "70000""#));
        assert_eq!(parsed(&["--bogus", "--help"]), refused("모르는 인자: --bogus"));
        assert_eq!(parsed(&["extra", "--help"]), refused(r#"위치 인자는 받지 않는다: "extra""#));
        assert_eq!(parsed(&["--registry=", "--help"]), refused("--registry 의 값이 비었다"));

        let path = non_utf8("/x");
        let mut attached = OsString::from("--registry=");
        attached.push(&path);
        let expected = Ok(Command::Open(Options { registry: Some(PathBuf::from(&path)), port: 0, log: None }));
        assert_eq!(parse(&[attached]), expected);
        assert_eq!(parse(&[OsString::from("--registry"), path.clone()]), expected);
        let flag_like = non_utf8("-");
        assert_eq!(parse(&[OsString::from("--registry"), flag_like]), refused("--registry 의 값이 없다"));
        let unknown = non_utf8("--");
        assert_eq!(parse(&[unknown.clone()]), refused(&format!("모르는 인자: {unknown:?}")));
        let mut port = OsString::from("--port=");
        port.push(&path);
        assert_eq!(parse(&[port]), refused(&format!("--port 는 0~65535 십진수다: {path:?}")));
    }
}

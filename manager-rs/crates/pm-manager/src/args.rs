//! 인자 해석 (Python `__main__.main` 의 argparse). 인자는 `--registry <경로>`(`--registry=<경로>` 꼴도), `--port <번호>`, `--smoke`,
//! `--version`, `-h`/`--help` 다섯이다. 모르는 인자, 값 없는 인자, 같은 인자 두 번, 위치 인자(`--` 뒤 포함), 빈 `--registry`,
//! `u16` 밖 `--port` 는 사용법 오류(종료 코드 2)다. 해석은 GTK·WebView2·포트·파일을 건드리지 않는다.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

pub const USAGE: &str = "사용법: pm-manager [--registry <경로>] [--port <번호>] [--smoke] [--version]

PM 프로젝트 관리자 (창 하나)

  --registry <경로>  등록부(projects.json) 위치 덮어쓰기 (기본: 사용자 설정 폴더)
  --port <번호>      창과 브라우저가 함께 붙는 로컬 서버 포트 (기본: 빈 포트 자동)
  --smoke            창을 열어 화면·뒤쪽을 한 번 확인하고 닫는다 (사람 없이, 종료 코드 0=정상)
  --version          판을 찍고 끝낸다
  -h, --help         이 도움말을 찍고 끝낸다";

const REGISTRY: &str = "--registry";
const PORT: &str = "--port";
const SMOKE: &str = "--smoke";
const VERSION: &str = "--version";
const HELP_SHORT: &str = "-h";
const HELP_LONG: &str = "--help";
const OPTIONS_END: &str = "--";
const VALUE_SEPARATOR: char = '=';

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
}

/// 사용법 오류의 설명(표준 오류에 `error: <설명>` 으로 나간다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageError(pub String);

#[derive(Default)]
struct Seen {
    registry: Option<OsString>,
    port: Option<OsString>,
    smoke: bool,
    version: bool,
    help: bool,
}

fn shown(value: &OsStr) -> String {
    format!("{value:?}")
}

fn twice(flag: &str) -> UsageError {
    UsageError(format!("{flag} 를 두 번 받았다"))
}

/// 값 칸 하나를 채운다. 이미 찼으면 두 번 받은 것이다.
fn fill(slot: &mut Option<OsString>, flag: &str, value: OsString) -> Result<(), UsageError> {
    if slot.is_some() {
        return Err(twice(flag));
    }
    *slot = Some(value);
    Ok(())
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
        .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or_else(|| UsageError(format!("{PORT} 는 0~65535 십진수다: {}", shown(value))))
}

pub fn parse(argv: &[OsString]) -> Result<Command, UsageError> {
    let mut seen = Seen::default();
    let mut rest = argv.iter();
    while let Some(argument) = rest.next() {
        let Some(text) = argument.to_str() else {
            return Err(UsageError(format!("모르는 인자: {}", shown(argument))));
        };
        if let Some((name, value)) = text.split_once(VALUE_SEPARATOR).filter(|(name, _)| *name == REGISTRY) {
            fill(&mut seen.registry, name, OsString::from(value))?;
            continue;
        }
        match text {
            REGISTRY | PORT => {
                let value = rest.next().ok_or_else(|| UsageError(format!("{text} 의 값이 없다")))?;
                let slot = if text == REGISTRY { &mut seen.registry } else { &mut seen.port };
                fill(slot, text, value.clone())?;
            }
            SMOKE => flag(&mut seen.smoke, SMOKE)?,
            VERSION => flag(&mut seen.version, VERSION)?,
            HELP_SHORT | HELP_LONG => flag(&mut seen.help, HELP_LONG)?,
            OPTIONS_END => {
                return Err(match rest.next() {
                    Some(positional) => UsageError(format!("위치 인자는 받지 않는다: {}", shown(positional))),
                    None => UsageError(format!("{OPTIONS_END} 뒤에 받을 인자가 없다")),
                })
            }
            _ if text.starts_with('-') => return Err(UsageError(format!("모르는 인자: {text}"))),
            _ => return Err(UsageError(format!("위치 인자는 받지 않는다: {}", shown(argument)))),
        }
    }
    command(seen)
}

fn command(seen: Seen) -> Result<Command, UsageError> {
    if seen.registry.as_ref().is_some_and(|value| value.is_empty()) {
        return Err(UsageError(format!("{REGISTRY} 의 값이 비었다")));
    }
    let port = match &seen.port {
        None => 0,
        Some(value) => port_value(value)?,
    };
    if seen.help {
        return Ok(Command::Help);
    }
    if seen.version {
        return Ok(Command::Version);
    }
    let options = Options { registry: seen.registry.map(PathBuf::from), port };
    Ok(if seen.smoke { Command::Smoke(options) } else { Command::Open(options) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(argv: &[&str]) -> Result<Command, UsageError> {
        parse(&argv.iter().map(OsString::from).collect::<Vec<_>>())
    }

    fn options(registry: Option<&str>, port: u16) -> Options {
        Options { registry: registry.map(PathBuf::from), port }
    }

    /// 정상 넷과 `--registry=<경로>` 꼴, 도움말.
    #[test]
    fn the_four_flags_and_the_help_are_read() {
        assert_eq!(parsed(&[]), Ok(Command::Open(options(None, 0))));
        assert_eq!(parsed(&["--registry", "/r/p.json", "--port", "8765"]), Ok(Command::Open(options(Some("/r/p.json"), 8765))));
        assert_eq!(parsed(&["--registry=/r/p.json", "--smoke"]), Ok(Command::Smoke(options(Some("/r/p.json"), 0))));
        assert_eq!(parsed(&["--port", "0", "--smoke"]), Ok(Command::Smoke(options(None, 0))));
        assert_eq!(parsed(&["--port", "65535"]), Ok(Command::Open(options(None, 65535))));
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--smoke", "--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["-h"]), Ok(Command::Help));
        assert_eq!(parsed(&["--help", "--version"]), Ok(Command::Help));
        // 값 자리의 글은 인자 이름이어도 값이다(argparse 와 같다).
        assert_eq!(parsed(&["--registry", "--smoke"]), Ok(Command::Open(options(Some("--smoke"), 0))));
    }

    /// 오류 갈래: 범위 밖·수 아닌 포트, 빈 등록부, 모르는 인자, 값 없음, 두 번, 위치 인자. 어느 것도 명령을 돌려주지 않는다.
    #[test]
    fn every_usage_error_is_refused_with_its_reason() {
        let cases: [(&[&str], &str); 14] = [
            (&["--port", "70000"], r#"--port 는 0~65535 십진수다: "70000""#),
            (&["--port", "-1"], r#"--port 는 0~65535 십진수다: "-1""#),
            (&["--port", "abc"], r#"--port 는 0~65535 십진수다: "abc""#),
            (&["--port", "+80"], r#"--port 는 0~65535 십진수다: "+80""#),
            (&["--port", ""], r#"--port 는 0~65535 십진수다: """#),
            (&["--port", "70000", "--version"], r#"--port 는 0~65535 십진수다: "70000""#),
            (&["--registry", ""], "--registry 의 값이 비었다"),
            (&["--registry="], "--registry 의 값이 비었다"),
            (&["--window"], "모르는 인자: --window"),
            (&["--port"], "--port 의 값이 없다"),
            (&["--registry"], "--registry 의 값이 없다"),
            (&["--smoke", "--smoke"], "--smoke 를 두 번 받았다"),
            (&["--registry", "a", "--registry=b"], "--registry 를 두 번 받았다"),
            (&["extra"], r#"위치 인자는 받지 않는다: "extra""#),
        ];
        for (argv, reason) in cases {
            assert_eq!(parsed(argv), Err(UsageError(reason.to_string())), "{argv:?}");
        }
        assert_eq!(parsed(&["--", "x"]), Err(UsageError(r#"위치 인자는 받지 않는다: "x""#.to_string())));
        assert_eq!(parsed(&["--version", "--version"]), Err(UsageError("--version 를 두 번 받았다".to_string())));
        assert_eq!(parsed(&["--port=80"]), Err(UsageError("모르는 인자: --port=80".to_string())));
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_argument_is_an_unknown_argument_not_a_lossy_one() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(vec![b'-', b'-', 0xff]);
        assert_eq!(parse(&[raw]), Err(UsageError(r#"모르는 인자: "--\xFF""#.to_string())));
        // 등록부 값은 OS 문자열 그대로 받는다.
        let path = OsString::from_vec(vec![b'/', 0xff]);
        let parsed = parse(&[OsString::from("--registry"), path.clone()]).expect("명령");
        assert_eq!(parsed, Command::Open(Options { registry: Some(PathBuf::from(path)), port: 0 }));
    }
}

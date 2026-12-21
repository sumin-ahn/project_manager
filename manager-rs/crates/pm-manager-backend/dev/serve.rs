//! 개발용 관리자 서버 `pm-manager-serve` — Rust 화면 산출물 폴더를 창 없이 낸다(옛 `tools/uidev/serve.py` 자리).
//!
//! `pm-manager-serve --dist <화면 산출물 폴더> --registry <등록부 파일> --pm <실행 파일> [--port <번호>]`. 셋은 필수다(사용자 등록부를
//! 쓰지 않는다). `--pm` 은 모든 홈과 새 프로젝트를 부르는 pm 이다(개발 빌드 폴더에는 옆 pm 이 없다).
//! 시작하면 표준 출력에 주소 줄 한 줄을 쓰고 신호로 끝날 때까지 돈다. 폴더 고르기 대화는 없다.

use pm_manager_backend::{Assets, Limits, Server, ServerOptions};
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "사용법: pm-manager-serve --dist <화면 산출물 폴더> --registry <등록부 파일> --pm <실행 파일> [--port <번호>]";
const USAGE_EXIT: u8 = 2;
const START_EXIT: u8 = 1;

struct Arguments {
    dist: PathBuf,
    registry: PathBuf,
    pm: PathBuf,
    port: u16,
}

fn parse(mut raw: impl Iterator<Item = OsString>) -> Result<Arguments, String> {
    let (mut dist, mut registry, mut pm, mut port) = (None, None, None, None);
    while let Some(flag) = raw.next() {
        let flag = flag.into_string().map_err(|flag| format!("모르는 인자: {}", flag.to_string_lossy()))?;
        let slot = match flag.as_str() {
            "--dist" => &mut dist,
            "--registry" => &mut registry,
            "--pm" => &mut pm,
            "--port" => &mut port,
            _ => return Err(format!("모르는 인자: {flag}")),
        };
        if slot.is_some() {
            return Err(format!("{flag} 를 두 번 받았다"));
        }
        *slot = Some(raw.next().ok_or_else(|| format!("{flag} 의 값이 없다"))?);
    }
    let port = match port {
        None => 0,
        Some(value) => value.to_str().and_then(|text| text.parse::<u16>().ok())
            .ok_or_else(|| format!("--port 는 0~65535 정수다: {}", value.to_string_lossy()))?,
    };
    Ok(Arguments {
        dist: dist.ok_or("--dist 가 없다")?.into(),
        registry: registry.ok_or("--registry 가 없다")?.into(),
        pm: pm.ok_or("--pm 이 없다")?.into(),
        port,
    })
}

fn main() -> ExitCode {
    let arguments = match parse(std::env::args_os().skip(1)) {
        Ok(arguments) => arguments,
        Err(reason) => {
            eprintln!("{USAGE}\n{reason}");
            return ExitCode::from(USAGE_EXIT);
        }
    };
    let assets = match Assets::read_dir(&arguments.dist) {
        Ok(assets) => assets,
        Err(error) => {
            eprintln!("[중단] {error}");
            return ExitCode::from(START_EXIT);
        }
    };
    let options = ServerOptions {
        port: arguments.port,
        registry: Some(arguments.registry),
        assets,
        folder_picker: None,
        env: pm_infra::env::Env::capture(),
        limits: Limits::DEFAULT,
        observer: None,
        pm: arguments.pm,
    };
    let server = match Server::start(options) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("[중단] {error}");
            return ExitCode::from(START_EXIT);
        }
    };
    let mut stdout = std::io::stdout();
    if let Err(error) = writeln!(stdout, "{}", server.address_line()).and_then(|()| stdout.flush()) {
        eprintln!("[중단] 주소 줄을 쓰지 못했다 ({error})");
        return ExitCode::from(START_EXIT);
    }
    loop {
        std::thread::park();
    }
}

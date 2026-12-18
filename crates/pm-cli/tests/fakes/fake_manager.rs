//! 시험 전용 가짜 관리자 `pm-fake-manager` (`pm config manager` 시험, T-1159 설계 9.3절). 출하 자산이 아니다.
//!
//! 할 일은 자기 실행 파일 끝의 꼬리 `\n#pm-fake-manager-mode=<모드>\n` 에서 읽는다(WMI 로 만든 프로세스는 시험 환경 변수를 물려받지
//! 않고, 자산 바이트마다 모드가 달라 sha256 도 다르다). 시작하면 작업 폴더의 `fake-manager.started` 에 pid 한 줄을 덧붙인다. 기다리는
//! 모드는 작업 폴더에 `fake-manager.stop` 이 생기거나 300초가 지나면 끝난다.
//!
//! 모드: `ready`(주소 줄 뒤 기다림, 0), `ready-exit`(주소 줄 뒤 곧바로 0), `rc <n> <줄|줄…>`(줄들을 내고 n), `early0`(한 줄 뒤 0),
//! `silent`(아무것도 내지 않고 기다림), `loader`(표준 오류에 로더 줄, 127), `ctrlc-rc <n> <줄|줄…>`(줄들을 내고 부모 `pm` 에 SIGINT 를 보낸
//! 뒤 곧바로 n, Unix). 인자는 없거나 `--log <파일>` 하나다. `--log` 가 있으면 줄을
//! 그 파일에 덧붙여 쓰고(표준 오류 줄 포함) 없으면 표준 출력·오류에 쓴다.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

const TAIL_MARK: &[u8] = b"\n#pm-fake-manager-mode=";
const STARTED: &str = "fake-manager.started";
const STOP: &str = "fake-manager.stop";
const ADDRESS_LINE: &str = "관리자 주소: http://127.0.0.1:9/fake";
const WAIT_LIMIT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(50);
const LOADER_LINE: &str =
    "pm-manager: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open shared object file: No such file or directory";
const LINE_SEPARATOR: char = '|';
const LOADER_EXIT: i32 = 127;
const USAGE_EXIT: i32 = 2;

fn mode() -> String {
    let exe = std::env::current_exe().expect("자기 실행 파일 자리");
    let bytes = std::fs::read(exe).expect("자기 실행 파일 읽기");
    let start = bytes.windows(TAIL_MARK.len()).rposition(|window| window == TAIL_MARK).map(|at| at + TAIL_MARK.len());
    let tail = start.map(|at| &bytes[at..]).unwrap_or_default();
    let end = tail.iter().position(|byte| *byte == b'\n').unwrap_or(tail.len());
    String::from_utf8_lossy(&tail[..end]).into_owned()
}

struct Output {
    log: Option<std::fs::File>,
}

impl Output {
    fn line(&mut self, text: &str) {
        match &mut self.log {
            Some(file) => {
                writeln!(file, "{text}").and_then(|()| file.flush()).expect("기록 쓰기");
            }
            None => {
                let mut out = std::io::stdout().lock();
                writeln!(out, "{text}").and_then(|()| out.flush()).expect("표준 출력 쓰기");
            }
        }
    }

    fn error_line(&mut self, text: &str) {
        match &mut self.log {
            Some(_) => self.line(text),
            None => eprintln!("{text}"),
        }
    }
}

fn wait_for_stop() {
    let started = Instant::now();
    while !Path::new(STOP).exists() && started.elapsed() < WAIT_LIMIT {
        std::thread::sleep(POLL);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--log" => Some(std::fs::OpenOptions::new().create(true).append(true).open(path).expect("기록 열기")),
        _ => {
            eprintln!("가짜 관리자: 모르는 인자 {args:?}");
            std::process::exit(USAGE_EXIT);
        }
    };
    let mut started = std::fs::OpenOptions::new().create(true).append(true).open(STARTED).expect("시작 기록 열기");
    writeln!(started, "{}", std::process::id()).expect("시작 기록 쓰기");
    drop(started);
    let mut out = Output { log };
    let mode = mode();
    let words: Vec<&str> = mode.splitn(3, ' ').collect();
    let code = match words.as_slice() {
        ["ready"] => {
            out.line(ADDRESS_LINE);
            wait_for_stop();
            0
        }
        ["ready-exit"] => {
            out.line(ADDRESS_LINE);
            0
        }
        ["early0"] => {
            out.line("아무 말");
            0
        }
        ["silent"] => {
            wait_for_stop();
            0
        }
        ["loader"] => {
            out.error_line(LOADER_LINE);
            LOADER_EXIT
        }
        ["rc", code, lines @ ..] => {
            for line in lines.iter().flat_map(|text| text.split(LINE_SEPARATOR)) {
                out.line(line);
            }
            code.parse().expect("rc 값")
        }
        #[cfg(unix)]
        ["ctrlc-rc", code, lines @ ..] => {
            for line in lines.iter().flat_map(|text| text.split(LINE_SEPARATOR)) {
                out.line(line);
            }
            let parent = std::os::unix::process::parent_id().to_string();
            let signalled = std::process::Command::new("kill").args(["-INT", &parent]).status().expect("kill 띄우기");
            assert!(signalled.success(), "부모에 SIGINT 를 보내지 못함");
            code.parse().expect("rc 값")
        }
        _ => {
            eprintln!("가짜 관리자: 모르는 모드 {mode:?}");
            USAGE_EXIT
        }
    };
    std::process::exit(code);
}

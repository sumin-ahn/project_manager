//! 실행 파일 `pm` — 이 조각은 `pm board list`·`pm board show` 만 옮겼다 (Python `board.py`·`cli/board_cmd.py`·
//! `cli/board_list.py`·`cli/board_dispatch.py` 대응).
//!
//! 홈은 현재 폴더다(Python `board.py` 의 `REPO` = 설치 위치 대신). 출력 문구·종료 코드는 Python 판과 같다.

mod board;
mod out;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("board") => board::main(&args[1..]),
        _ => {
            out::err_line("usage: pm board {list,show} ...");
            out::err_line("pm: error: 이 시작품은 `pm board list`·`pm board show` 만 지원한다");
            2
        }
    };
    out::flush();
    ExitCode::from(code as u8)
}

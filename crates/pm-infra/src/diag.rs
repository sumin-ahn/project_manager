//! 표준 출력·오류 쓰기 — 읽는 쪽이 닫혀도 멈추지 않는다(Python `console._drop_output_after_reader_closes`).

use std::io::Write;

/// stderr 에 한 줄(끝 개행 포함)을 쓴다. 쓰기 실패는 무시한다(파이프가 닫힌 경우).
pub fn eprint_line(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.write_all(b"\n");
}

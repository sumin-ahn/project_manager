//! 표준 출력 — 버퍼에 모아 쓰고, 읽는 쪽이 닫히면 이후 출력을 버린다(Python 의 BrokenPipe 처리 대응).
//! 줄 끝은 언제나 `\n` 이다(Python 텍스트 stdout 은 Windows 에서 `\r\n` 으로 바꾼다 — 알려진 차이).

use std::io::{BufWriter, Stdout, Write};
use std::sync::{Mutex, OnceLock};

struct Out {
    w: BufWriter<Stdout>,
    closed: bool,
}

fn out() -> &'static Mutex<Out> {
    static OUT: OnceLock<Mutex<Out>> = OnceLock::new();
    OUT.get_or_init(|| Mutex::new(Out { w: BufWriter::with_capacity(64 * 1024, std::io::stdout()), closed: false }))
}

/// `print(text)`.
pub fn line(text: &str) {
    let mut o = out().lock().unwrap();
    if o.closed {
        return;
    }
    if o.w.write_all(text.as_bytes()).and_then(|_| o.w.write_all(b"\n")).is_err() {
        o.closed = true;
    }
}

pub fn flush() {
    let mut o = out().lock().unwrap();
    if !o.closed && o.w.flush().is_err() {
        o.closed = true;
    }
}

/// `print(text, file=sys.stderr)`.
pub fn err_line(text: &str) {
    pm_infra::diag::eprint_line(text);
}

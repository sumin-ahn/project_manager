//! 출력기 — 표준 출력·표준 오류 쓰기 (Python `print`·`console.write_machine_line`·`_PipeOutput` 대응).
//!
//! - 줄 끝은 모든 OS 에서 `\n` 이다.
//! - 표준 출력은 단말이면 줄마다, 아니면 64KB 버퍼에 모았다가 `flush`·`machine_line`·`finish` 때 비운다.
//!   표준 오류는 줄마다 비운다.
//! - 읽는 쪽이 닫힌 파이프(`BrokenPipe`)면 그 스트림을 닫힘으로 두고 뒤 출력을 버린다. 그 밖의 쓰기 실패는 그
//!   스트림의 첫 실패로 두고 뒤 출력을 버리며 `finish` 가 엔진 오류로 돌려준다.
//! - 기계 판독 줄은 언제나 UTF-8 이고 앞서 모아 둔 사람 출력을 먼저 비운다.

use crate::console;
use crate::env::Env;
use pm_core::exit::EngineError;
use std::cell::RefCell;
use std::io::{self, Write};

const STDOUT_BUFFER_BYTES: usize = 64 * 1024;
const HINT_SETTING: &str = "PM_CONSOLE_HINT";

/// 코드페이지 변환 함수. 못 바꾼 글자가 있으면 None.
type ExactEncoder = fn(u32, &str) -> io::Result<Option<Vec<u8>>>;

/// 스트림 하나의 바이트 인코딩.
pub enum Encoding {
    Utf8,
    /// 받아 가는 쪽 코드페이지로 변환. `exact` 는 못 바꾼 글자가 있으면 None 을 돌려준다.
    CodePage { cp: u32, exact: fn(u32, &str) -> io::Result<Option<Vec<u8>>> },
}

/// 쓰기 대상 하나.
pub struct Sink {
    pub writer: Box<dyn Write>,
    pub terminal: bool,
    pub encoding: Encoding,
}

struct Stream {
    sink: Sink,
    /// 표준 출력이 단말이 아니면 모아 쓴다.
    buffered: bool,
    pending: Vec<u8>,
    closed: bool,
    failure: Option<io::Error>,
    name: &'static str,
}

impl Stream {
    fn new(sink: Sink, buffered: bool, name: &'static str) -> Stream {
        Stream { sink, buffered, pending: Vec::new(), closed: false, failure: None, name }
    }

    fn dropping(&self) -> bool {
        self.closed || self.failure.is_some()
    }

    fn encode(&self, text: &str) -> io::Result<Vec<u8>> {
        match &self.sink.encoding {
            Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
            Encoding::CodePage { cp, exact } => console::encode_translit(text, &|part| exact(*cp, part)),
        }
    }

    fn record(&mut self, error: io::Error) {
        self.pending.clear();
        if console::reader_closed(&error) {
            self.closed = true;
        } else {
            self.failure = Some(error);
        }
    }

    /// 사람 출력 한 줄(`text + "\n"` 을 그 스트림의 인코딩으로).
    fn line(&mut self, text: &str) {
        if self.dropping() {
            return;
        }
        match self.encode(&format!("{text}\n")) {
            Ok(bytes) => self.pending.extend(bytes),
            Err(error) => return self.record(error),
        }
        if !self.buffered || self.pending.len() >= STDOUT_BUFFER_BYTES {
            self.drain();
        }
    }

    /// 인코딩을 타지 않는 바이트(기계 판독 줄). 앞서 모은 것을 먼저 비운다.
    fn raw(&mut self, bytes: &[u8]) {
        self.drain();
        if self.dropping() {
            return;
        }
        self.pending.extend_from_slice(bytes);
        self.drain();
    }

    fn drain(&mut self) {
        if self.dropping() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let result = self.sink.writer.write_all(&pending).and_then(|()| self.sink.writer.flush());
        if let Err(error) = result {
            self.record(error);
        }
    }

    fn take_failure(&mut self) -> Option<EngineError> {
        self.failure.take().map(|error| EngineError::new("출력", format!("{}에 쓰지 못했다: {error}", self.name)))
    }
}

/// 한 실행의 출력. 한 스레드에서 `&Out` 으로 빌려 쓴다.
pub struct Out {
    stdout: RefCell<Stream>,
    stderr: RefCell<Stream>,
}

impl Out {
    /// 실제 표준 스트림. 단말 여부와 콘솔 판정으로 스트림별 인코딩을 정하고, 변환하면 안내 줄을 한 번 쓴다.
    /// Windows 프로세스 목록을 읽지 못하면 엔진 오류다.
    pub fn console(env: &Env) -> Result<Out, EngineError> {
        use std::io::IsTerminal;
        let stdout_terminal = io::stdout().is_terminal();
        let stderr_terminal = io::stderr().is_terminal();
        let capture = capture_codepage(stdout_terminal && stderr_terminal)?;
        Ok(Out::assemble(
            (Box::new(io::stdout()), stdout_terminal),
            (Box::new(io::stderr()), stderr_terminal),
            capture,
            EXACT_ENCODER,
            env,
        ))
    }

    /// 스트림별 인코딩을 정하고, 변환하는 스트림이 있으면 안내 줄을 한 번 쓴다.
    fn assemble(
        stdout: (Box<dyn Write>, bool),
        stderr: (Box<dyn Write>, bool),
        capture: Option<u32>,
        exact: ExactEncoder,
        env: &Env,
    ) -> Out {
        let codepages = console::stream_codepages(capture, stdout.1, stderr.1);
        let sink = |(writer, terminal): (Box<dyn Write>, bool), cp: Option<u32>| Sink {
            writer,
            terminal,
            encoding: cp.map_or(Encoding::Utf8, |cp| Encoding::CodePage { cp, exact }),
        };
        let out = Out::new(sink(stdout, codepages[0]), sink(stderr, codepages[1]));
        if let Some(cp) = console::hint_wanted(codepages, env.get_os(HINT_SETTING)) {
            out.err_line(&console::hint_line(cp));
        }
        out
    }

    /// 시험·조립용.
    pub fn new(stdout: Sink, stderr: Sink) -> Out {
        let buffered = !stdout.terminal;
        Out {
            stdout: RefCell::new(Stream::new(stdout, buffered, "표준 출력")),
            stderr: RefCell::new(Stream::new(stderr, false, "표준 오류")),
        }
    }

    /// `print(text)`.
    pub fn line(&self, text: &str) {
        self.stdout.borrow_mut().line(text);
    }

    /// `print(text, file=sys.stderr)`.
    pub fn err_line(&self, text: &str) {
        self.stderr.borrow_mut().line(text);
    }

    /// `print(..., flush=True)` 자리 — 모아 둔 표준 출력을 비운다.
    pub fn flush(&self) {
        self.stdout.borrow_mut().drain();
    }

    /// 기계 판독 한 줄 — 언제나 UTF-8, 변환 없음.
    pub fn machine_line(&self, text: &str) {
        self.stdout.borrow_mut().raw(format!("{text}\n").as_bytes());
    }

    /// 두 스트림을 비우고 첫 쓰기 실패(표준 출력 먼저)를 돌려준다.
    pub fn finish(&self) -> Result<(), EngineError> {
        self.stdout.borrow_mut().drain();
        self.stderr.borrow_mut().drain();
        let stdout_failure = self.stdout.borrow_mut().take_failure();
        let stderr_failure = self.stderr.borrow_mut().take_failure();
        match stdout_failure.or(stderr_failure) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// 받아 가는 쪽 코드페이지. 두 스트림이 모두 단말이면 부모 목록을 읽지 않는다(판정 결과는 같다).
#[cfg(windows)]
fn capture_codepage(all_terminal: bool) -> Result<Option<u32>, EngineError> {
    use pm_core::platform::Os;
    const ANY_POWERSHELL: Option<&str> = Some("powershell.exe");
    let cp = console::win::output_cp();
    if all_terminal || console::capture_codepage(Os::Windows, ANY_POWERSHELL, cp).is_none() {
        return Ok(None);
    }
    let table = console::win::processes()
        .map_err(|error| EngineError::new("콘솔", "프로세스 목록을 읽지 못했다").caused_by(error))?;
    let parent = console::parent_name(&table, std::process::id());
    Ok(console::capture_codepage(Os::CURRENT, parent.as_deref(), cp))
}

#[cfg(not(windows))]
fn capture_codepage(_all_terminal: bool) -> Result<Option<u32>, EngineError> {
    Ok(None)
}

#[cfg(windows)]
const EXACT_ENCODER: ExactEncoder = console::win::encode_exact;

/// Windows 밖에서는 받아 가는 쪽 코드페이지가 없어(`capture_codepage` 가 언제나 None) 불리지 않는다.
#[cfg(not(windows))]
const EXACT_ENCODER: ExactEncoder = |_cp, _text| unreachable!("Windows 밖에서는 코드페이지로 바꾸지 않는다");

#[cfg(test)]
mod tests {
    //! 메모리 쓰기 대역 시험. Python `test_console_encoding.py` 24번(쓰기 층)과 `test_machine_output_encoding.py` 의
    //! 출력기 시험 2개를 옮겼다.
    use super::*;
    use std::rc::Rc;

    /// 쓴 바이트와 비운 횟수를 기록하고, 정한 오류를 n 번째 쓰기부터 낸다.
    #[derive(Clone, Default)]
    struct Recorder {
        bytes: Rc<RefCell<Vec<u8>>>,
        flushes: Rc<RefCell<usize>>,
        writes: Rc<RefCell<usize>>,
        fail_from_write: Option<usize>,
        fail_kind: Option<io::ErrorKind>,
    }

    impl Recorder {
        fn failing(kind: io::ErrorKind, from_write: usize) -> Recorder {
            Recorder { fail_from_write: Some(from_write), fail_kind: Some(kind), ..Recorder::default() }
        }
        fn text(&self) -> String {
            String::from_utf8(self.bytes.borrow().clone()).unwrap()
        }
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            *self.writes.borrow_mut() += 1;
            if let (Some(from), Some(kind)) = (self.fail_from_write, self.fail_kind) {
                if *self.writes.borrow() >= from {
                    return Err(io::Error::from(kind));
                }
            }
            self.bytes.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            *self.flushes.borrow_mut() += 1;
            Ok(())
        }
    }

    fn sink(recorder: &Recorder, terminal: bool, encoding: Encoding) -> Sink {
        Sink { writer: Box::new(recorder.clone()), terminal, encoding }
    }

    /// 시험용 코드페이지: ASCII 는 그대로, `한` 은 `0xC7 0xD1`, 나머지는 못 바꿈.
    fn fake_exact(_cp: u32, text: &str) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = Vec::new();
        for ch in text.chars() {
            match ch {
                '한' => bytes.extend([0xC7, 0xD1]),
                c if c.is_ascii() => bytes.push(c as u8),
                _ => return Ok(None),
            }
        }
        Ok(Some(bytes))
    }

    fn fake_codepage() -> Encoding {
        Encoding::CodePage { cp: 949, exact: fake_exact }
    }

    #[test]
    fn encodings_are_per_stream() {
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = Out::new(sink(&stdout, false, fake_codepage()), sink(&stderr, false, Encoding::Utf8));
        out.line("한 — ok");
        out.err_line("한 — ok");
        out.finish().unwrap();
        assert_eq!(*stdout.bytes.borrow(), [0xC7, 0xD1, b' ', b'-', b' ', b'o', b'k', b'\n']);
        assert_eq!(stderr.text(), "한 — ok\n");
    }

    #[test]
    fn buffered_stdout_waits_but_terminal_and_stderr_flush_per_line() {
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&stderr, false, Encoding::Utf8));
        out.line("a");
        out.line("b");
        out.err_line("e");
        assert!(stdout.bytes.borrow().is_empty());
        assert_eq!(stderr.text(), "e\n");
        out.flush();
        assert_eq!(stdout.text(), "a\nb\n");

        let terminal = Recorder::default();
        let out = Out::new(sink(&terminal, true, Encoding::Utf8), sink(&Recorder::default(), true, Encoding::Utf8));
        out.line("a");
        assert_eq!(terminal.text(), "a\n");
        assert_eq!(*terminal.flushes.borrow(), 1);
    }

    #[test]
    fn closed_pipe_drops_later_output_and_finishes_ok() {
        let stdout = Recorder::failing(io::ErrorKind::BrokenPipe, 1);
        let stderr = Recorder::default();
        let out = Out::new(sink(&stdout, true, Encoding::Utf8), sink(&stderr, false, Encoding::Utf8));
        out.line("first");
        out.line("second");
        out.machine_line("{}");
        out.err_line("err");
        assert_eq!(*stdout.writes.borrow(), 1);
        assert!(out.finish().is_ok());
        assert_eq!(stderr.text(), "err\n");
    }

    #[test]
    fn other_write_failure_is_an_engine_error_at_finish() {
        let stdout = Recorder::failing(io::ErrorKind::StorageFull, 1);
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&Recorder::default(), false, Encoding::Utf8));
        out.line("x");
        let error = out.finish().unwrap_err();
        assert!(error.lines()[0].starts_with("[엔진 오류] 출력: 표준 출력에 쓰지 못했다:"), "{:?}", error.lines());
        out.line("y");
        assert_eq!(*stdout.writes.borrow(), 1);

        let stderr = Recorder::failing(io::ErrorKind::StorageFull, 1);
        let out = Out::new(sink(&Recorder::default(), false, Encoding::Utf8), sink(&stderr, false, Encoding::Utf8));
        out.err_line("x");
        assert!(out.finish().unwrap_err().lines()[0].starts_with("[엔진 오류] 출력: 표준 오류에 쓰지 못했다:"));
    }

    #[test]
    fn console_writer_writes_utf8_bytes_under_a_codepage_stream() {
        let stdout = Recorder::default();
        let out = Out::new(sink(&stdout, false, fake_codepage()), sink(&Recorder::default(), false, Encoding::Utf8));
        let payload = r#"{"systemMessage": "한글 — ⚠ 완료", "suppressOutput": false}"#;
        out.machine_line(payload);
        out.finish().unwrap();
        assert_eq!(stdout.text(), format!("{payload}\n"));
    }

    #[test]
    fn machine_line_keeps_the_human_output_order() {
        let stdout = Recorder::default();
        let out = Out::new(sink(&stdout, false, fake_codepage()), sink(&Recorder::default(), false, Encoding::Utf8));
        out.line("한 before");
        out.machine_line("{\"k\": \"기계\"}");
        out.line("한 after");
        out.finish().unwrap();
        let mut expected = vec![0xC7, 0xD1];
        expected.extend(b" before\n{\"k\": \"");
        expected.extend("기계".as_bytes());
        expected.extend(b"\"}\n");
        expected.extend([0xC7, 0xD1]);
        expected.extend(b" after\n");
        assert_eq!(*stdout.bytes.borrow(), expected);
    }

    fn assembled(stdout: &Recorder, stdout_terminal: bool, stderr: &Recorder, stderr_terminal: bool, env: &Env) -> Out {
        Out::assemble(
            (Box::new(stdout.clone()), stdout_terminal),
            (Box::new(stderr.clone()), stderr_terminal),
            Some(949),
            fake_exact,
            env,
        )
    }

    #[test]
    fn hint_line_once_when_a_stream_converts() {
        let hint = console::hint_line(949);
        let no_setting = Env::from_pairs::<&str, &str>([]);
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = assembled(&stdout, false, &stderr, false, &no_setting);
        out.line("한");
        out.finish().unwrap();
        assert_eq!(*stdout.bytes.borrow(), [0xC7, 0xD1, b'\n']);
        // 표준 오류도 변환 스트림이라 안내 줄이 그 인코딩을 탄다(— 는 대체 표의 -).
        let expected = console::encode_translit(&format!("{hint}\n"), &|s| fake_exact(949, s)).unwrap();
        assert_eq!(*stderr.bytes.borrow(), expected);

        let stderr = Recorder::default();
        assembled(&Recorder::default(), false, &stderr, true, &no_setting);
        assert_eq!(stderr.text(), format!("{hint}\n"));

        let stderr = Recorder::default();
        assembled(&Recorder::default(), true, &stderr, true, &no_setting);
        assert_eq!(stderr.text(), "");

        let stderr = Recorder::default();
        assembled(&Recorder::default(), false, &stderr, false, &Env::from_pairs([("PM_CONSOLE_HINT", "0")]));
        assert_eq!(stderr.text(), "");
    }

    #[test]
    fn large_buffered_output_drains_at_the_limit() {
        let stdout = Recorder::default();
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&Recorder::default(), false, Encoding::Utf8));
        let line = "x".repeat(1023);
        for _ in 0..STDOUT_BUFFER_BYTES / 1024 {
            out.line(&line);
        }
        assert_eq!(stdout.bytes.borrow().len(), STDOUT_BUFFER_BYTES);
    }
}

//! 출력기 — 표준 출력·표준 오류 쓰기 (Python `print`·`console.write_machine_line`·`_PipeOutput` 대응).
//!
//! - 줄 끝은 모든 OS 에서 `\n` 이다.
//! - 표준 출력은 단말이면 줄마다, 아니면 64KB 버퍼에 모았다가 `flush`·`machine_line`·`finish` 때 비운다.
//!   표준 오류는 줄마다 비운다.
//! - 읽는 쪽이 닫힌 파이프(`BrokenPipe`)면 그 스트림을 닫힘으로 두고 뒤 출력을 버린다. 그 밖의 쓰기 실패는 그
//!   스트림의 첫 실패로 두고 뒤 출력을 버리며 `finish` 가 엔진 오류로 한 번 돌려준다. 돌려준 뒤에도 그 스트림은 버림 상태로 남아
//!   다음 `finish` 가 같은 실패를 다시 내지 않는다(훅 진입이 정한 종료 코드를 바깥 비우기가 바꾸지 않게).
//! - 기계 판독 줄은 언제나 UTF-8 이고 앞서 모아 둔 사람 출력을 먼저 비운다.

use crate::console;
use crate::env::Env;
use crate::fs::{io_type_name, os_error_text};
use crate::git::{ChildStream, ChildStreams};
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
        self.text(&format!("{text}\n"));
    }

    /// 줄바꿈을 붙이지 않은 사람 출력(그 스트림의 인코딩으로). 모으는 규칙은 `line` 과 같다.
    fn text(&mut self, text: &str) {
        if self.dropping() {
            return;
        }
        match self.encode(text) {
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

    /// 대화형 git 에 줄 이 스트림 — 닫힘을 기록했으면 null 장치. `probe` 가 읽는 쪽이 사라졌다고 하면 닫힘을 기록하고(뒤 출력은
    /// 버린다) null 장치를 준다. 모아 둔 출력은 비우지 않는다.
    fn child_stream(&mut self, probe: Option<&dyn Fn() -> io::Result<bool>>) -> Result<ChildStream, EngineError> {
        if self.closed {
            return Ok(ChildStream::Null);
        }
        if let Some(probe) = probe {
            let gone = probe().map_err(|error| {
                EngineError::new(io_type_name(&error), format!("{}의 읽는 쪽을 살피지 못했다: {}", self.name, os_error_text(&error)))
            })?;
            if gone {
                self.pending.clear();
                self.closed = true;
                return Ok(ChildStream::Null);
            }
        }
        Ok(ChildStream::Inherit)
    }

    /// 첫 쓰기 실패를 꺼낸다. 꺼낸 뒤 그 스트림은 닫힘(버림)으로 둔다 — 쓰지 못한 바이트가 표준 라이브러리 버퍼에 남아 다시 비우면
    /// 같은 실패가 또 나기 때문이다.
    fn take_failure(&mut self) -> Option<EngineError> {
        let error = self.failure.take()?;
        self.pending.clear();
        self.closed = true;
        Some(EngineError::new("출력", format!("{}에 쓰지 못했다: {error}", self.name)))
    }
}

/// 한 실행의 출력. 한 스레드에서 `&Out` 으로 빌려 쓴다.
pub struct Out {
    stdout: RefCell<Stream>,
    stderr: RefCell<Stream>,
    /// 대화형 git 을 띄우기 전에 fd 1·2 의 읽는 쪽을 살피는가(Unix 의 `Out::console` 만).
    probe_fds: bool,
    /// 받아 가는 쪽 코드페이지(이 프로세스가 고른 값, 완료 자식에게 물려준다).
    capture: Option<u32>,
    /// 대화형 자식에게 두 스트림 모두 null 장치를 주는가(모으는 출력기).
    null_children: bool,
}

impl Out {
    /// 실제 표준 스트림. 단말 여부와 콘솔 판정으로 스트림별 인코딩을 정하고, 변환하면 안내 줄을 한 번 쓴다.
    /// Windows 프로세스 목록을 읽지 못하면 엔진 오류다.
    pub fn console(env: &Env) -> Result<Out, EngineError> {
        use std::io::IsTerminal;
        let stdout_terminal = io::stdout().is_terminal();
        let stderr_terminal = io::stderr().is_terminal();
        let (capture, inherited) = capture_codepage(stdout_terminal && stderr_terminal, env)?;
        let mut out = Out::assemble(
            (Box::new(io::stdout()), stdout_terminal),
            (Box::new(io::stderr()), stderr_terminal),
            capture,
            EXACT_ENCODER,
            env,
            !inherited,
        );
        out.probe_fds = cfg!(unix);
        out.capture = capture;
        Ok(out)
    }

    /// 스트림별 인코딩을 정하고, 변환하는 스트림이 있으면 안내 줄을 한 번 쓴다.
    fn assemble(
        stdout: (Box<dyn Write>, bool),
        stderr: (Box<dyn Write>, bool),
        capture: Option<u32>,
        exact: ExactEncoder,
        env: &Env,
        hint: bool,
    ) -> Out {
        let codepages = console::stream_codepages(capture, stdout.1, stderr.1);
        let sink = |(writer, terminal): (Box<dyn Write>, bool), cp: Option<u32>| Sink {
            writer,
            terminal,
            encoding: cp.map_or(Encoding::Utf8, |cp| Encoding::CodePage { cp, exact }),
        };
        let out = Out::new(sink(stdout, codepages[0]), sink(stderr, codepages[1]));
        if let Some(cp) = console::hint_wanted(codepages, env.get_os(HINT_SETTING)).filter(|_| hint) {
            out.err_line(&console::hint_line(cp));
        }
        out
    }

    /// 하네스 훅 진입의 출력기 — 두 스트림 모두 UTF-8(코드페이지 변환과 안내 줄 없음). 단말 여부만 본다. 하네스가 읽는 바이트가
    /// 콘솔 판정(Windows 프로세스 목록)에 기대지 않는다.
    pub fn plain() -> Out {
        use std::io::IsTerminal;
        let sink = |writer: Box<dyn Write>, terminal: bool| Sink { writer, terminal, encoding: Encoding::Utf8 };
        Out::new(sink(Box::new(io::stdout()), io::stdout().is_terminal()), sink(Box::new(io::stderr()), io::stderr().is_terminal()))
    }

    /// 시험·조립용.
    pub fn new(stdout: Sink, stderr: Sink) -> Out {
        let buffered = !stdout.terminal;
        Out {
            stdout: RefCell::new(Stream::new(stdout, buffered, "표준 출력")),
            stderr: RefCell::new(Stream::new(stderr, false, "표준 오류")),
            probe_fds: false,
            capture: None,
            null_children: false,
        }
    }

    /// 모으는 출력기 — 두 스트림의 줄을 메모리에 쓴 차례대로 모은다(모아 쓰기 없음, 단말 아님, UTF-8). 대화형 자식의 두 스트림은 null
    /// 장치다. 맞춤 갈래의 자동 맞추기가 표준 출력에 쓰지 않게 쓴다.
    pub fn capture() -> (Out, Captured) {
        let captured = Captured::default();
        let sink = |stderr: bool| Sink { writer: Box::new(CaptureWriter { stderr, log: captured.clone() }), terminal: false, encoding: Encoding::Utf8 };
        let out = Out {
            stdout: RefCell::new(Stream::new(sink(false), false, "표준 출력")),
            stderr: RefCell::new(Stream::new(sink(true), false, "표준 오류")),
            probe_fds: false,
            capture: None,
            null_children: true,
        };
        (out, captured)
    }

    /// 표준 출력이 단말인가(콘솔 들어가기 판정).
    pub fn out_terminal(&self) -> bool {
        self.stdout.borrow().sink.terminal
    }

    /// 이 프로세스가 고른 받아 가는 쪽 코드페이지.
    pub fn capture_codepage(&self) -> Option<u32> {
        self.capture
    }

    /// 대화형 git 에 줄 표준 출력·오류. 닫힘을 기록한 스트림은 null 장치다. Unix 에서 `Out::console` 이 만든 출력기는 fd 1·2 의
    /// 읽는 쪽이 사라졌는지 살펴(`unix_sys::reader_gone`) 사라졌으면 그 스트림의 닫힘을 기록하고 null 장치를 준다. Windows 는
    /// 살피지 않는다(git 이 닫힌 파이프에서도 끝까지 돈다, 설계 실측). 모아 둔 표준 출력은 비우지 않는다. 살피기 실패는 엔진 오류다.
    pub fn child_streams(&self) -> Result<ChildStreams, EngineError> {
        if self.null_children {
            return Ok(ChildStreams { stdout: ChildStream::Null, stderr: ChildStream::Null });
        }
        let stdout = self.stdout.borrow_mut().child_stream(fd_probe(self.probe_fds, STDOUT_FD).as_ref().map(|probe| probe as _))?;
        let stderr = self.stderr.borrow_mut().child_stream(fd_probe(self.probe_fds, STDERR_FD).as_ref().map(|probe| probe as _))?;
        Ok(ChildStreams { stdout, stderr })
    }

    /// `print(text)`.
    pub fn line(&self, text: &str) {
        self.stdout.borrow_mut().line(text);
    }

    /// `print(text, file=sys.stderr)`.
    pub fn err_line(&self, text: &str) {
        self.stderr.borrow_mut().line(text);
    }

    /// `print(text, end="")` — 줄바꿈을 붙이지 않는다(하위 프로세스 출력 되비추기).
    pub fn text(&self, text: &str) {
        self.stdout.borrow_mut().text(text);
    }

    /// `print(text, end="", file=sys.stderr)`.
    pub fn err_text(&self, text: &str) {
        self.stderr.borrow_mut().text(text);
    }

    /// 입력을 기다리는 자리의 안내(`print(text, end="")` 뒤 `readline`) — 줄바꿈 없이 쓰고 모아 둔 표준 출력을 비운다(Python 은
    /// 비우지 않아 모아 쓰는 출력에서 안내가 늦게 보였다, R6-04 설계 6.2절).
    pub fn prompt(&self, text: &str) {
        let mut stdout = self.stdout.borrow_mut();
        stdout.text(text);
        stdout.drain();
    }

    /// `print(..., flush=True)` 자리 — 모아 둔 표준 출력을 비운다.
    pub fn flush(&self) {
        self.stdout.borrow_mut().drain();
    }

    /// 기계 판독 한 줄 — 언제나 UTF-8, 변환 없음.
    pub fn machine_line(&self, text: &str) {
        self.stdout.borrow_mut().raw(format!("{text}\n").as_bytes());
    }

    /// 기계 판독 글 — `machine_line` 과 같고 줄바꿈을 붙이지 않는다(Claude 훅 응답처럼 끝 줄바꿈이 없는 꼴).
    pub fn machine_text(&self, text: &str) {
        self.stdout.borrow_mut().raw(text.as_bytes());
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

/// 모은 출력 — (표준 오류인가, 쓴 바이트)를 쓴 차례대로.
#[derive(Clone, Default)]
pub struct Captured(std::rc::Rc<RefCell<Vec<(bool, Vec<u8>)>>>);

impl Captured {
    /// (표준 오류인가, 줄)을 줄이 끝난 차례대로. 끝 줄바꿈이 없는 마지막 조각도 한 줄이다.
    pub fn lines(&self) -> Vec<(bool, String)> {
        let mut lines = Vec::new();
        let mut pending: [Vec<u8>; 2] = Default::default();
        for (stderr, bytes) in self.0.borrow().iter() {
            let open = &mut pending[usize::from(*stderr)];
            for byte in bytes {
                if *byte == b'\n' {
                    lines.push((*stderr, String::from_utf8_lossy(&std::mem::take(open)).into_owned()));
                } else {
                    open.push(*byte);
                }
            }
        }
        for (index, rest) in pending.into_iter().enumerate() {
            if !rest.is_empty() {
                lines.push((index == 1, String::from_utf8_lossy(&rest).into_owned()));
            }
        }
        lines
    }
}

/// 모으는 출력기의 쓰기 대상 하나.
struct CaptureWriter {
    stderr: bool,
    log: Captured,
}

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.log.0.borrow_mut().push((self.stderr, buf.to_vec()));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 표준 출력·오류의 파일 기술자 번호.
const STDOUT_FD: i32 = 1;
const STDERR_FD: i32 = 2;

/// 기술자 하나의 읽는 쪽 살피기(살피지 않는 출력기는 None).
#[cfg(unix)]
fn fd_probe(enabled: bool, fd: i32) -> Option<impl Fn() -> io::Result<bool>> {
    enabled.then_some(move || crate::unix_sys::reader_gone(fd))
}

#[cfg(not(unix))]
fn fd_probe(_enabled: bool, _fd: i32) -> Option<fn() -> io::Result<bool>> {
    None
}

/// 받아 가는 쪽 코드페이지와 그것이 바로 위 부모에게서 물려받은 값인가. 물려받은 값(`PM_CONSOLE_CAPTURE_ENCODING`, 값의 pid 가 자기
/// 부모)이 있으면 그 코드페이지이고 안내 줄을 내지 않는다(R6-07 설계 12장). 아니면 두 스트림이 모두 단말일 때 부모 목록을 읽지 않는다
/// (판정 결과는 같다).
#[cfg(windows)]
fn capture_codepage(all_terminal: bool, env: &Env) -> Result<(Option<u32>, bool), EngineError> {
    use pm_core::platform::Os;
    const ANY_POWERSHELL: Option<&str> = Some("powershell.exe");
    let read_table = || console::win::processes().map_err(|error| EngineError::new("콘솔", "프로세스 목록을 읽지 못했다").caused_by(error));
    if let Some(value) = env.get(console::INHERITED_CAPTURE_ENV)? {
        let table = read_table()?;
        let me = std::process::id();
        let parent = table.iter().find(|(pid, _, _)| *pid == me).map_or(0, |(_, parent, _)| *parent);
        if let Some(cp) = console::inherited_capture(Some(value), parent, Os::Windows)? {
            return Ok((Some(cp), true));
        }
    }
    let cp = console::win::output_cp();
    if all_terminal || console::capture_codepage(Os::Windows, ANY_POWERSHELL, cp).is_none() {
        return Ok((None, false));
    }
    let table = read_table()?;
    let parent = console::parent_name(&table, std::process::id());
    Ok((console::capture_codepage(Os::CURRENT, parent.as_deref(), cp), false))
}

#[cfg(not(windows))]
fn capture_codepage(_all_terminal: bool, _env: &Env) -> Result<(Option<u32>, bool), EngineError> {
    Ok((None, false))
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


    /// AT-006: 모으는 출력기 — 두 스트림의 쓴 차례를 지키고, 실제 표준 출력에 쓰지 않으며, 대화형 자식의 스트림은 null 장치다.
    #[test]
    fn capture_keeps_order_and_gives_children_null() {
        let (out, captured) = Out::capture();
        assert!(!out.out_terminal());
        out.line("하나");
        out.err_line("둘");
        out.line("셋");
        out.text("넷 ");
        out.err_line("다섯");
        out.text("끝");
        out.machine_line("{}");
        assert_eq!(
            captured.lines(),
            [
                (false, "하나".to_string()),
                (true, "둘".to_string()),
                (false, "셋".to_string()),
                (true, "다섯".to_string()),
                (false, "넷 끝{}".to_string()),
            ]
        );
        assert_eq!(out.child_streams().unwrap(), ChildStreams { stdout: ChildStream::Null, stderr: ChildStream::Null });
        out.finish().unwrap();
        // 보통 출력기의 자식 스트림은 물려준다.
        let plain = Out::new(Sink { writer: Box::new(io::sink()), terminal: false, encoding: Encoding::Utf8 }, Sink { writer: Box::new(io::sink()), terminal: false, encoding: Encoding::Utf8 });
        assert_eq!(plain.child_streams().unwrap(), ChildStreams { stdout: ChildStream::Inherit, stderr: ChildStream::Inherit });
    }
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

    /// 입력 안내는 줄바꿈 없이 쓰고 그 자리에서 비운다(모아 쓰는 표준 출력이어도 앞 줄과 함께 나간다).
    #[test]
    fn prompt_writes_without_newline_and_flushes() {
        let stdout = Recorder::default();
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&Recorder::default(), false, Encoding::Utf8));
        out.line("목록");
        out.prompt("  번호 입력 (1-2, 빈 입력 = 건너뜀): ");
        assert_eq!(stdout.text(), "목록\n  번호 입력 (1-2, 빈 입력 = 건너뜀): ");
        assert_eq!(*stdout.flushes.borrow(), 1);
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
            true,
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

    /// `text` 는 줄바꿈을 붙이지 않고, 단말 아닌 표준 출력에서는 앞서 모은 줄 뒤에 모인다(비울 때 차례 그대로). 표준 오류는 바로 쓴다.
    #[test]
    fn text_without_newline_keeps_buffered_order() {
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&stderr, false, Encoding::Utf8));
        out.line("앞 줄");
        out.text("조각 ");
        out.text("이어짐\n");
        out.err_text("오류 조각");
        assert!(stdout.bytes.borrow().is_empty());
        assert_eq!(stderr.text(), "오류 조각");
        out.flush();
        assert_eq!(stdout.text(), "앞 줄\n조각 이어짐\n");
        let terminal = Recorder::default();
        let out = Out::new(sink(&terminal, true, Encoding::Utf8), sink(&Recorder::default(), true, Encoding::Utf8));
        out.text("x");
        assert_eq!(terminal.text(), "x");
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

    #[test]
    fn child_streams_follow_recorded_closure_without_draining() {
        let stdout = Recorder::failing(io::ErrorKind::BrokenPipe, 1);
        let stderr = Recorder::default();
        let out = Out::new(sink(&stdout, false, Encoding::Utf8), sink(&stderr, false, Encoding::Utf8));
        out.line("모아 둔 줄");
        let both_open = ChildStreams { stdout: ChildStream::Inherit, stderr: ChildStream::Inherit };
        assert_eq!(out.child_streams().unwrap(), both_open);
        assert_eq!(*stdout.writes.borrow(), 0, "띄우기 전에 모아 둔 출력을 비우지 않는다");
        out.flush();
        assert_eq!(
            out.child_streams().unwrap(),
            ChildStreams { stdout: ChildStream::Null, stderr: ChildStream::Inherit },
            "쓰기로 알게 된 닫힘은 null 장치"
        );
        let stderr_closed = Recorder::failing(io::ErrorKind::BrokenPipe, 1);
        let out = Out::new(sink(&Recorder::default(), true, Encoding::Utf8), sink(&stderr_closed, true, Encoding::Utf8));
        out.err_line("x");
        assert_eq!(out.child_streams().unwrap(), ChildStreams { stdout: ChildStream::Inherit, stderr: ChildStream::Null });
    }

    /// 살피기 함수가 사라짐을 알리면 그 스트림의 닫힘을 기록하고(모아 둔 출력은 버린다) null 장치, 살피기 실패는 엔진 오류.
    #[test]
    fn probed_stream_records_closure_and_probe_failure_is_an_engine_error() {
        let stdout = Recorder::default();
        let mut stream = Stream::new(sink(&stdout, false, Encoding::Utf8), true, "표준 출력");
        stream.line("버릴 줄");
        assert_eq!(stream.child_stream(Some(&|| Ok(false))).unwrap(), ChildStream::Inherit);
        assert_eq!(stream.child_stream(Some(&|| Ok(true))).unwrap(), ChildStream::Null);
        stream.line("닫힌 뒤 줄");
        stream.drain();
        assert!(stdout.bytes.borrow().is_empty());
        let mut failing = Stream::new(sink(&Recorder::default(), true, Encoding::Utf8), false, "표준 오류");
        let error = failing.child_stream(Some(&|| Err(io::Error::from_raw_os_error(9)))).unwrap_err();
        assert!(error.lines()[0].starts_with("[엔진 오류] "), "{:?}", error.lines());
        assert!(error.detail.starts_with("표준 오류의 읽는 쪽을 살피지 못했다"), "{}", error.detail);
    }

    #[cfg(unix)]
    const READER_GONE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
    #[cfg(unix)]
    const READER_GONE_POLL: std::time::Duration = std::time::Duration::from_millis(1);

    /// `unix_sys::reader_gone` — 읽는 쪽을 닫기 전에는 거짓, 닫은 뒤에는 참, 열려 있지 않은 기술자는 거짓.
    #[cfg(unix)]
    #[test]
    fn reader_gone_follows_the_pipe_reader() {
        use std::os::fd::AsRawFd;
        let (reader, writer) = io::pipe().unwrap();
        let fd = writer.as_raw_fd();
        assert!(!crate::unix_sys::reader_gone(fd).unwrap());
        drop(reader);
        // 같은 실행 파일의 다른 시험이 프로세스를 띄우는 중(fork 와 exec 사이)이면 자식이 읽는 쪽 사본을 잠깐 쥐고 있어 닫힘이
        // 늦게 보인다. 곧 참이 되므로 정해진 시간 안에 되풀이해 본다.
        let deadline = std::time::Instant::now() + READER_GONE_WAIT;
        while !crate::unix_sys::reader_gone(fd).unwrap() {
            assert!(std::time::Instant::now() < deadline, "읽는 쪽을 닫았는데 {READER_GONE_WAIT:?} 안에 닫힘이 보이지 않았다");
            std::thread::sleep(READER_GONE_POLL);
        }
        assert!(!crate::unix_sys::reader_gone(i32::MAX - 1).unwrap());
    }
}

//! 명령 실행의 끝 — 결과와 패닉을 출력과 종료 코드로 바꾼다.
//!
//! 패닉 훅은 `run_guarded` 가 돌고 있는 스레드에서는 문구와 위치를 기록만 하고(Rust 기본 문구를 내지 않는다), 그 밖의
//! 스레드에서는 원래 훅을 부른다.

use crate::out::Out;
use pm_core::exit::{exit_code, panic_line, Exit, PmError};
use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::sync::Once;

const NO_PANIC_MESSAGE: &str = "(문구 없음)";
/// 훅이 기록하지 못한 패닉(다른 코드가 훅을 바꾼 경우)의 위치 표시.
const UNKNOWN_LOCATION: &str = "위치 모름";

type Hook = Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

thread_local! {
    static GUARDED: Cell<bool> = const { Cell::new(false) };
    static RECORDED: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

static INSTALL: Once = Once::new();

fn install_hook() {
    INSTALL.call_once(|| {
        let original: Hook = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if GUARDED.with(Cell::get) {
                let location = info
                    .location()
                    .map_or_else(|| UNKNOWN_LOCATION.to_string(), |at| format!("{}:{}:{}", at.file(), at.line(), at.column()));
                RECORDED.with(|slot| *slot.borrow_mut() = Some((payload_text(info.payload()), location)));
            } else {
                original(info);
            }
        }));
    });
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        NO_PANIC_MESSAGE.to_string()
    }
}

/// 패닉 하나의 문구와 위치.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanicText {
    pub message: String,
    pub location: String,
}

/// `run` 을 돌리고 패닉은 문구·위치로 돌려준다(기본 문구를 쓰지 않는다). `run_guarded` 와 훅 진입의 실패 경계가 함께 쓴다.
pub fn catch_guarded<T>(run: impl FnOnce() -> T) -> Result<T, PanicText> {
    install_hook();
    let outer = GUARDED.with(|flag| flag.replace(true));
    let outcome = panic::catch_unwind(AssertUnwindSafe(run));
    GUARDED.with(|flag| flag.set(outer));
    outcome.map_err(|payload| {
        let (message, location) =
            RECORDED.with(|slot| slot.borrow_mut().take()).unwrap_or_else(|| (payload_text(&*payload), UNKNOWN_LOCATION.to_string()));
        PanicText { message, location }
    })
}

/// `run` 을 돌리고 종료 코드를 돌려준다. 거절은 문구 그대로, 엔진 오류는 표준 출력을 비운 뒤 그 줄들, 패닉은 표준
/// 출력을 비운 뒤 `[엔진 오류] 패닉:` 줄을 표준 오류에 쓴다. 마지막에 출력기를 비우고 쓰기 실패가 있으면 1 이다.
pub fn run_guarded(out: &Out, run: impl FnOnce() -> Result<Exit, PmError>) -> u8 {
    let code = match catch_guarded(run) {
        Ok(result) => {
            report(out, &result);
            exit_code(&result)
        }
        Err(PanicText { message, location }) => {
            out.flush();
            out.err_line(&panic_line(&message, &location));
            Exit::Rejected.code()
        }
    };
    match out.finish() {
        Ok(()) => code,
        Err(error) => {
            for line in error.lines() {
                out.err_line(&line);
            }
            Exit::Rejected.code()
        }
    }
}

/// `run_guarded` 가 찍는 것과 같은 줄(거절 글 또는 엔진 오류 줄). 깃발이 선 뒤의 오류를 130 앞에 찍는 명령 흐름도 쓴다.
pub(crate) fn report(out: &Out, result: &Result<Exit, PmError>) {
    match result {
        Ok(_) => {}
        Err(PmError::Reject(text)) => out.err_line(text),
        Err(PmError::Engine(error)) => {
            out.flush();
            for line in error.lines() {
                out.err_line(&line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::out::{Encoding, Sink};
    use pm_core::exit::EngineError;
    use std::io::{self, Write};
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Memory(Rc<RefCell<Vec<u8>>>);

    impl Write for Memory {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// (종료 코드, 표준 출력, 표준 오류).
    fn guarded(run: impl FnOnce(&Out) -> Result<Exit, PmError>) -> (u8, String, String) {
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&stdout), sink(&stderr));
        let code = run_guarded(&out, || run(&out));
        let text = |memory: &Memory| String::from_utf8(memory.0.borrow().clone()).unwrap();
        (code, text(&stdout), text(&stderr))
    }

    #[test]
    fn string_panic_becomes_the_engine_error_line_and_1() {
        let (code, stdout, stderr) = guarded(|out| {
            out.line("앞선 출력");
            panic!("시험 패닉");
        });
        assert_eq!(code, 1);
        assert_eq!(stdout, "앞선 출력\n");
        let prefix = format!("[엔진 오류] 패닉: 시험 패닉 ({}:", file!());
        assert!(stderr.starts_with(&prefix), "{stderr}");
        assert!(stderr.ends_with(")\n") && stderr.lines().count() == 1, "{stderr}");
        assert!(!stderr.contains("panicked"));
    }

    #[test]
    fn formatted_and_non_string_panics_are_1() {
        let (code, _, stderr) = guarded(|_| panic!("값 {}", 7));
        assert_eq!(code, 1);
        assert!(stderr.starts_with("[엔진 오류] 패닉: 값 7 ("), "{stderr}");
        let (code, _, stderr) = guarded(|_| std::panic::panic_any(42_u8));
        assert_eq!(code, 1);
        assert!(stderr.starts_with("[엔진 오류] 패닉: (문구 없음) ("), "{stderr}");
    }

    #[test]
    fn reject_writes_the_text_as_is_and_1() {
        let (code, stdout, stderr) = guarded(|_| Err(PmError::Reject("[중단] 거절 문구".into())));
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (1, "", "[중단] 거절 문구\n"));
    }

    #[test]
    fn engine_error_writes_its_lines_and_1() {
        let (code, _, stderr) =
            guarded(|_| Err(EngineError::new("KeyError", "'id'").caused_by("원인 하나").into()));
        assert_eq!((code, stderr.as_str()), (1, "[엔진 오류] KeyError: 'id'\n  원인: 원인 하나\n"));
    }

    #[test]
    fn plain_exits_map_to_their_codes() {
        for (exit, expected) in [(Exit::Success, 0), (Exit::Rejected, 1), (Exit::UsageError, 2), (Exit::Unsuccessful, 3)] {
            assert_eq!(guarded(|_| Ok(exit)).0, expected);
        }
    }

    #[test]
    fn panics_outside_the_guard_keep_the_original_hook() {
        guarded(|_| Ok(Exit::Success));
        let joined = std::thread::spawn(|| panic!("밖의 패닉")).join();
        assert!(joined.is_err());
        assert!(!GUARDED.with(Cell::get));
    }
}

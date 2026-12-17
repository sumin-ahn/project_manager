//! Rust 판 완료 기록 구동기 (Python 쪽은 `tools/twoway/finrec_drive.py`, 인자와 결과 꼴이 같다. R4-12 설계 10.7절).
//!
//! 사용: finrec_drive --home <홈 뿌리> --tree <코드 트리> --cluster <묶음> --task <task> --ticket <T> --action <preflight|plans|run|run-dry>
//!     --out <결과 파일>
//!
//! 명령 줄 진입(`pm finish`)은 R4-13 몫이라 공개 함수(`FinishRecord`)를 직접 부른다. 시계는 2026-12-10T00:00:00Z·현지 +09:00 으로
//! 고정한다. 결과 파일은 JSON 한 줄 `{"action", "exit" | "raise"+"text", "value", "stdout", "stderr"}`(키 정렬, Python `json.dumps` 기본
//! 꼴)이다. 엔진 오류는 `raise` 에 종류, `text` 에 글이고, 관측 실패는 `raise` 가 `CloseObservationFailure` 다.

use pm_cli::finish_record::{CodeTree, FinishError, FinishRecord};
use pm_core::exit::{EngineError, PmError};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;

/// 2026-12-10T00:00:00Z 와 현지 +09:00.
const NOW_SECS: i64 = 1_796_860_800;
const LOCAL_OFFSET_SECS: i32 = 9 * 3600;

struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: NOW_SECS, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(LOCAL_OFFSET_SECS)
    }
}

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

fn sink(buffer: &Buffer) -> Sink {
    Sink { writer: Box::new(buffer.clone()), terminal: false, encoding: Encoding::Utf8 }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

struct Arguments {
    home: PathBuf,
    tree: PathBuf,
    cluster: String,
    task: String,
    ticket: String,
    action: String,
    out: PathBuf,
}

fn parse() -> Arguments {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let value = args.next().unwrap_or_else(|| fail(&format!("{name} 의 값이 없다")));
        values.insert(name, value);
    }
    let mut take = |name: &str| values.remove(name).unwrap_or_else(|| fail(&format!("{name} 가 없다")));
    Arguments {
        home: PathBuf::from(take("--home")),
        tree: PathBuf::from(take("--tree")),
        cluster: take("--cluster"),
        task: take("--task"),
        ticket: take("--ticket"),
        action: take("--action"),
        out: PathBuf::from(take("--out")),
    }
}

fn fail(message: &str) -> ! {
    eprintln!("finrec_drive: {message}");
    std::process::exit(1)
}

/// 실패를 (종류, 글) 로 — Python 구동기의 `type(exc).__name__`, `str(exc)` 자리.
fn raised(error: FinishError) -> (String, String) {
    match error {
        FinishError::Observation(failure) => ("CloseObservationFailure".into(), failure.0),
        FinishError::Pm(PmError::Engine(error)) => (error.kind, error.detail),
        FinishError::Pm(other) => ("PmError".into(), format!("{other:?}")),
    }
}

fn main() {
    let arguments = parse();
    let env = Env::capture();
    let git = RealGit::new(&env).unwrap_or_else(|error| fail(&format!("git: {error:?}")));
    let (stdout, stderr) = (Buffer::default(), Buffer::default());
    let out = Out::new(sink(&stdout), sink(&stderr));
    let home = home_at(&arguments.home, None, None).unwrap_or_else(|error| fail(&error.detail));
    let ctx = Ctx { home, cwd: &arguments.home, env: &env, git: &git, out: &out, clock: &Fixed };
    let mut row: Vec<(String, JValue)> = vec![("action".into(), s(&arguments.action))];
    let interrupted = || false;
    let outcome: Result<JValue, FinishError> = (|| {
        let tree = CodeTree::checked(arguments.tree.clone())?;
        let record = FinishRecord::new(&ctx, tree, &arguments.task, &arguments.cluster, &interrupted);
        match arguments.action.as_str() {
            "preflight" => Ok(JValue::Arr(record.preflight_blocks(&arguments.ticket)?.iter().map(|block| s(block)).collect())),
            "plans" => Ok(JValue::Arr(
                record
                    .stage_plans(&arguments.ticket)?
                    .into_iter()
                    .map(|plan| {
                        JValue::Arr(vec![
                            s(plan.label),
                            s(&display(&plan.cwd)),
                            JValue::Arr(plan.scope.pathspec.iter().map(|path| s(path)).collect()),
                            plan.scope.error.as_deref().map_or(JValue::Null, s),
                        ])
                    })
                    .collect(),
            )),
            "run" | "run-dry" => {
                let exit = record.run(&arguments.ticket, arguments.action == "run-dry")?;
                row.push(("exit".into(), JValue::Int(i128::from(exit.code()))));
                Ok(JValue::Null)
            }
            other => fail(&format!("모르는 action {other}")),
        }
    })();
    match outcome {
        Ok(value) => row.push(("value".into(), value)),
        Err(error) => {
            let (kind, text) = raised(error);
            row.push(("raise".into(), s(&kind)));
            row.push(("text".into(), s(&text)));
        }
    }
    out.finish().unwrap_or_else(|error| fail(&format!("출력: {error:?}")));
    row.push(("stdout".into(), s(&stdout.text())));
    row.push(("stderr".into(), s(&stderr.text())));
    let sorted: BTreeMap<String, JValue> = row.into_iter().collect();
    let line = dumps(&JValue::Obj(sorted.into_iter().collect()), JsonLayout::OneLine);
    std::fs::write(&arguments.out, format!("{line}\n")).unwrap_or_else(|error| fail(&format!("결과 파일: {error}")));
}

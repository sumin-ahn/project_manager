//! raw 출력 기록에 여러 프로세스가 동시에 덧붙여도 기록을 잃지 않는다(T-1160 R9-04, Python
//! `tests/test_raw_output_records.py::test_parallel_processes_append_without_record_loss`).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 넷 띄운다(`conf_write_process.rs` 와 같은 꼴). 기록 파일
//! 경로와 번호는 자식 환경 변수로 넘기고, 자식은 준비 표지를 찍은 뒤 표준 입력 한 줄을 받으면 기록을 연다.

use pm_infra::clock::SystemClock;
use pm_infra::raw_output::{raw_records, start_raw_record, RawStart};
use pm_pycompat::pyjson::JValue;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const RECORD_VARIABLE: &str = "PM_RAW_PROCESS_RECORD";
const INDEX_VARIABLE: &str = "PM_RAW_PROCESS_INDEX";
const READY_MARK: &str = "PM_RAW_PROCESS_READY";
/// 동시에 기록을 여는 프로세스 수.
const WRITERS: usize = 4;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 작업 폴더 — 끝나면(실패 길 포함) 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Scratch {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("raw-process-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

/// 도우미: 준비 표지를 찍고 표준 입력 한 줄을 받으면 자기 번호의 모델로 raw 기록을 하나 연다.
#[test]
#[ignore]
fn child_start_raw_record() {
    let (Some(record), Some(index)) = (std::env::var_os(RECORD_VARIABLE), std::env::var(INDEX_VARIABLE).ok()) else { return };
    let record = PathBuf::from(record);
    println!("{READY_MARK}");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let model = format!("model-{index}");
    let raw_path = record.parent().unwrap().join(format!("raw-{index}.txt"));
    let start = RawStart { surface: "delegate", harness: "codex", model: &model, role: "developer", raw_path: &raw_path, attempt: "primary", extra: &[] };
    start_raw_record(&record, &start, &SystemClock).unwrap();
}

fn spawn_writer(record: &Path, index: usize) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "raw_output_process::child_start_raw_record", "--nocapture", "--test-threads", "1"])
        .env(RECORD_VARIABLE, record)
        .env(INDEX_VARIABLE, index.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    (child, stdout)
}

fn wait_ready(stdout: &mut BufReader<ChildStdout>) {
    let mut line = String::new();
    loop {
        line.clear();
        assert!(stdout.read_line(&mut line).unwrap() > 0, "자식이 준비 표지 전에 끝났다");
        if line.contains(READY_MARK) {
            return;
        }
    }
}

/// 프로세스 넷이 같은 raw 기록 파일에 동시에 기록을 열어도 넷 모두 남는다.
#[test]
fn parallel_processes_append_without_record_loss() {
    let dir = scratch();
    let record = dir.0.join("raw_outputs.json");
    let mut writers: Vec<(Child, BufReader<ChildStdout>)> = (0..WRITERS).map(|index| spawn_writer(&record, index)).collect();
    for (_, stdout) in writers.iter_mut() {
        wait_ready(stdout);
    }
    for (child, _) in writers.iter_mut() {
        let stdin = child.stdin.as_mut().unwrap();
        stdin.write_all(b"go\n").unwrap();
        stdin.flush().unwrap();
    }
    for (mut child, _) in writers {
        assert!(child.wait().unwrap().success());
    }
    let rows = raw_records(&record, false, true).unwrap();
    let mut models: Vec<String> = rows.iter().map(|row| row.get("model").and_then(JValue::as_str).unwrap().to_string()).collect();
    models.sort();
    assert_eq!(models, (0..WRITERS).map(|index| format!("model-{index}")).collect::<Vec<_>>());
}

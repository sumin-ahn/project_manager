//! 여러 프로세스가 같은 기록을 함께 쓸 때 (다시 띄우기 시험).
//!
//! 부모 시험이 자기 시험 실행 파일을 무시 표시된 도우미 시험 하나만 돌도록 넷 띄운다. 도우미는 보드 잠금 안 라운드 순번 예약을
//! 25번, 또는 raw 기록 시작을 15번 한다. 작업 폴더와 역할은 환경 변수로 넘긴다(시험 실행 파일 안에서만 읽는다).
//! 상대 경로 기록 쓰기 시험은 도우미 하나를 시험 폴더를 현재 폴더로 정해 띄운다(부모 시험의 현재 폴더는 바꾸지 않는다).

use pm_core::home::Home;
use pm_infra::clock::SystemClock;
use pm_infra::raw_output::{finish_raw_record, start_raw_record, RawFinish, RawStart, RAW_RECORD_FILENAME};
use pm_infra::regression_store::write_regression_flag;
use pm_infra::review_rounds::write_records;
use pm_infra::round_store::reserve_round;
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const DIR_VARIABLE: &str = "DRECORDS_TEST_DIR";
const ROLE_VARIABLE: &str = "DRECORDS_TEST_ROLE";
/// 함께 띄우는 프로세스 수.
const PROCESSES: usize = 4;
/// 프로세스마다의 라운드 예약 수.
const RESERVATIONS: usize = 25;
/// 프로세스마다의 raw 시작 수.
const RAW_STARTS: usize = 15;
const ROUND_ROLES: [&str; PROCESSES] = ["developer", "architect", "code-reviewer", "developer"];
const TICKET: &str = "T-0002";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험이 끝나면(실패 길 포함) 지우는 작업 폴더.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> WorkDir {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("drecords-{tag}-{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        WorkDir(dir)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn home_at(root: &Path) -> Home {
    Home {
        root: root.to_path_buf(),
        board_root: root.join("board"),
        local_dir: root.join(".project_manager").join(".local"),
        local_conf: root.join(".project_manager").join("local.conf"),
    }
}

fn spawn_helper(helper: &str, dir: &Path, role: &str) -> Child {
    helper_command(helper, dir, role).spawn().unwrap()
}

fn helper_command(helper: &str, dir: &Path, role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", &format!("drecords_process::{helper}"), "--test-threads", "1"])
        .env(DIR_VARIABLE, dir)
        .env(ROLE_VARIABLE, role)
        // 도우미의 시험 요약 줄이 부모 결과 줄과 섞이지 않게 표준 출력은 버린다(실패 글은 표준 오류로 남는다).
        .stdout(Stdio::null());
    command
}

fn wait_all(children: Vec<Child>) {
    for mut child in children {
        assert!(child.wait().unwrap().success(), "도우미 프로세스가 실패했다");
    }
}

fn helper_inputs() -> (PathBuf, String) {
    (PathBuf::from(std::env::var_os(DIR_VARIABLE).unwrap()), std::env::var(ROLE_VARIABLE).unwrap())
}

#[test]
#[ignore = "drecords_process 부모 시험이 띄우는 도우미"]
fn child_reserve_rounds() {
    let (dir, role) = helper_inputs();
    let home = home_at(&dir);
    let tickets = dir.join("board").join("tickets");
    for index in 0..RESERVATIONS {
        reserve_round(&home, &tickets, TICKET, &role, &format!("{role}{index}")).unwrap_or_else(|_| panic!("엔진 오류")).unwrap();
    }
}

#[test]
#[ignore = "drecords_process 부모 시험이 띄우는 도우미"]
fn child_start_raw() {
    let (dir, role) = helper_inputs();
    let record = dir.join(RAW_RECORD_FILENAME);
    for index in 0..RAW_STARTS {
        let model = format!("{role}-{index}");
        let start = RawStart { surface: "delegate", harness: "codex", model: &model, role: "developer", raw_path: &dir.join("r.txt"), attempt: "primary", extra: &[] };
        start_raw_record(&record, &start, &SystemClock).unwrap();
    }
}

/// 보드 잠금 안 훑기와 배타 생성 — 네 프로세스의 예약 100개가 모두 다른 순번이고 최대는 100 이다.
#[test]
fn concurrent_round_reservations_get_unique_ordinals() {
    let work = WorkDir::new("rounds");
    let children = ROUND_ROLES.iter().map(|role| spawn_helper("child_reserve_rounds", &work.0, role)).collect();
    wait_all(children);
    let folder = work.0.join("board").join("tickets").join("rounds").join(TICKET);
    let names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    let ordinals: BTreeSet<u64> = names.iter().map(|name| name.split('-').next().unwrap().parse().unwrap()).collect();
    assert_eq!(names.len(), PROCESSES * RESERVATIONS);
    assert_eq!(ordinals.len(), PROCESSES * RESERVATIONS);
    assert_eq!(ordinals.iter().max(), Some(&((PROCESSES * RESERVATIONS) as u64)));
}

/// raw 기록 잠금 안 읽기·고치기·쓰기 — 네 프로세스의 시작 60행이 모두 남고 임시 파일은 남지 않는다.
#[test]
fn concurrent_raw_starts_keep_every_row() {
    let work = WorkDir::new("raw");
    let children = (0..PROCESSES).map(|index| spawn_helper("child_start_raw", &work.0, &format!("p{index}"))).collect();
    wait_all(children);
    let text = std::fs::read_to_string(work.0.join(RAW_RECORD_FILENAME)).unwrap();
    let Some(JValue::Arr(rows)) = loads(&text).unwrap().get("records").cloned() else { panic!("records 없음") };
    let models: BTreeSet<String> = rows.iter().filter_map(|row| row.get("model").and_then(JValue::as_str).map(str::to_string)).collect();
    assert_eq!((rows.len(), models.len()), (PROCESSES * RAW_STARTS, PROCESSES * RAW_STARTS));
    let mut left: Vec<String> = std::fs::read_dir(&work.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["raw_outputs.json", "raw_outputs.json.lock"]);
}

/// 상대 경로 기록 자리(현재 폴더 기준, 도우미가 쓴다).
const RELATIVE_DIR: &str = "rel";

#[test]
#[ignore = "drecords_process 부모 시험이 띄우는 도우미"]
fn child_relative_paths() {
    let folder = Path::new(RELATIVE_DIR);
    let record = folder.join(RAW_RECORD_FILENAME);
    let raw_path = folder.join("r.txt");
    let start = RawStart { surface: "delegate", harness: "codex", model: "m", role: "developer", raw_path: &raw_path, attempt: "primary", extra: &[] };
    let id = start_raw_record(&record, &start, &SystemClock).unwrap();
    let finish = RawFinish { rc: 0, elapsed_sec: 1.0, silence_sec: None, finish_note: None, extra: &[] };
    finish_raw_record(&record, &id, &finish, &SystemClock).unwrap();
    let rounds = JValue::Obj(vec![("T-1".into(), JValue::Obj(vec![("count".into(), JValue::Int(1))]))]);
    write_records(&folder.join("review_rounds.json"), &rounds).unwrap();
    write_regression_flag(&folder.join("regression.json"), &JValue::Obj(vec![("rc".into(), JValue::Int(0))])).unwrap();
}

/// 기록 경로가 상대 경로여도(현재 폴더 기준) 쓰기 다섯 길이 panic 없이 쓰고 `.tmp` 를 남기지 않는다(Python 판과 같다).
#[test]
fn relative_record_paths_are_written_without_panic() {
    let work = WorkDir::new("relative");
    let status = helper_command("child_relative_paths", &work.0, "rel").current_dir(&work.0).status().unwrap();
    assert!(status.success(), "도우미 프로세스가 실패했다");
    let folder = work.0.join(RELATIVE_DIR);
    let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["raw_outputs.json", "raw_outputs.json.lock", "regression.json", "review_rounds.json"]);
    assert_eq!(std::fs::read_to_string(folder.join("regression.json")).unwrap(), r#"{"rc": 0}"#);
    assert_eq!(std::fs::read_to_string(folder.join("review_rounds.json")).unwrap(), "{\n  \"T-1\": {\n    \"count\": 1\n  }\n}");
    let Some(JValue::Arr(rows)) = loads(&std::fs::read_to_string(folder.join(RAW_RECORD_FILENAME)).unwrap()).unwrap().get("records").cloned() else { panic!("records 없음") };
    assert_eq!(rows.len(), 1);
    assert!(rows[0].get("finished_at").and_then(JValue::as_str).is_some());
}

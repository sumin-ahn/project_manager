//! 실제 실행 파일 `pm --home <홈> config task …` 시험(R3-06 설계 6.2절): 실제 git 슬롯에서 task 한 생애, dirty 슬롯의 종료 거절, 보관
//! 폴더 이름, board 원격이 없는 홈. 출력 글과 거절 갈래는 `config_tasks::tests` 가 본다.

use crate::common;
use crate::slot_home;

use slot_home::{Layout, SlotHome};

/// 실행 시각의 UTC 날짜 8자리(보관 폴더 이름의 뒤). 시험이 자정을 넘기면 앞뒤 날짜를 함께 받는다.
fn archive_names(name: &str, before: &str, after: &str) -> [String; 2] {
    [format!("{name}-{before}"), format!("{name}-{after}")]
}

fn utc_day() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let days = secs.div_euclid(86_400);
    // 1970-01-01 부터의 날 수 → 그레고리력(Howard Hinnant civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}")
}

/// `test_task_new_real_cli_creates_identity_and_refuses_rerun`(실행 파일 몫) 과 task 한 생애 — 만들기(다시는 1, 기록 그대로), 대여, 새
/// 브랜치, 할 일, 닫기, dirty 슬롯 종료 거절(반납하지 않음), 종료(반납과 `<이름>-YYYYMMDD` 보관), 되살리기. 홈 N(board 원격 없음)에서 rc 0.
#[test]
fn task_life_cycle_on_a_remote_less_home() {
    let home = SlotHome::new("task-life", Layout::N);
    home.registered("code");
    home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    let run = home.ok(&["config", "task", "new", "t1"]);
    assert!(run.out.starts_with("✓ task 생성: 't1' (닫힘 · 슬롯 0)"), "{}", run.out);
    let before = home.leases();
    let run = home.pm(&["config", "task", "new", "t1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("이미 있다"), "{}", run.err);
    assert_eq!(home.leases(), before);
    home.ok(&["config", "alloc", "code", "--task", "t1"]);
    home.ok(&["config", "task", "branch", "t1", "code_1", "feat-t1", "--from", "main"]);
    assert_eq!(home.git(&home.slot("work/code_1"), &["symbolic-ref", "--short", "HEAD"]), "feat-t1\n");
    home.ok(&["config", "task", "todo", "add", "t1", "할 일"]);
    let run = home.ok(&["config", "task", "todo", "list", "t1"]);
    assert!(run.out.starts_with("task t1 열린 todo 1건:\n  #1 할 일 (등록 "), "{}", run.out);
    home.ok(&["config", "task", "close", "t1"]);
    std::fs::write(home.slot("work/code_1/dirty.txt"), "x\n").unwrap();
    let run = home.pm(&["config", "task", "end", "t1"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("dirty") && run.err.contains("work/code_1"), "{}", run.err);
    assert!(home.leases().contains("\"leased\""));
    std::fs::remove_file(home.slot("work/code_1/dirty.txt")).unwrap();
    let day_before = utc_day();
    let run = home.ok(&["config", "task", "end", "t1"]);
    let day_after = utc_day();
    assert!(run.out.contains("idle 반납") && run.out.contains("아카이브 이동"), "{}", run.out);
    let ended = home.home.join(".project_manager/.local/tasks/_ended");
    let names: Vec<String> = std::fs::read_dir(&ended).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.len() == 1 && archive_names("t1", &day_before, &day_after).contains(&names[0]), "{names:?}");
    let run = home.ok(&["config", "task", "reopen", "t1"]);
    assert!(run.out.starts_with("✓ task 't1' 동일 정체성 복원: "), "{}", run.out);
    assert!(home.home.join(".project_manager/.local/tasks/t1").is_dir());
}

/// 그룹 도움말: 하위 동작이 빠진 `task`·`task todo` 는 홈을 찾기 전에 도움말과 rc 0(홈이 없는 폴더에서도).
#[test]
fn task_group_help_needs_no_home() {
    let tmp = common::Tmp::new("task-help");
    for args in [&["config", "task"][..], &["config", "task", "todo"]] {
        let output = common::hermetic(env!("CARGO_BIN_EXE_pm"), &tmp).args(args).current_dir(&tmp.0).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert!(String::from_utf8(output.stdout).unwrap().contains("todo"), "{args:?}");
    }
}

// ── R5-04: task close·new·todo 의 실행 파일 몫(Python `test_pm_config_task_close.py`·`_new.py`·`_todo.py` 바꿔 옮김) ──

/// 세션이 연 채 끝난 상태 — Rust `bind_task` 로 열고 종료 기록을 남기지 않는다.
fn open_task(home: &SlotHome, name: &str) {
    let env = common::engine_env(&home.tmp);
    let out = common::null_out();
    let engine = pm_infra::paths::home_at(&home.home, None, None).unwrap();
    let real = pm_infra::git::RealGit::new(&env).unwrap();
    let ctx = pm_infra::ctx::Ctx { home: engine, cwd: &home.home, env: &env, git: &real, out: &out, clock: &pm_infra::clock::SystemClock };
    pm_infra::task_lifecycle::bind_task(&ctx, name, &common::pm_claim(name, "s-test"), &[], false).unwrap().unwrap();
}

fn records(home: &SlotHome) -> pm_infra::pool_store::Records {
    pm_infra::pool_store::read_records(&pm_infra::paths::home_at(&home.home, None, None).unwrap()).unwrap()
}

fn todo_file(home: &SlotHome, name: &str) -> std::path::PathBuf {
    home.home.join(format!(".project_manager/.local/tasks/{name}/todo.json"))
}

fn todo_texts(home: &SlotHome, name: &str) -> Vec<(i64, String)> {
    let text = std::fs::read_to_string(todo_file(home, name)).unwrap();
    let pm_pycompat::pyjson::JValue::Obj(top) = pm_pycompat::pyjson::loads(&text).unwrap() else { panic!("{text}") };
    let Some((_, pm_pycompat::pyjson::JValue::Arr(rows))) = top.iter().find(|(key, _)| key == "todos") else { panic!("{text}") };
    rows.iter()
        .map(|row| {
            let pm_pycompat::pyjson::JValue::Obj(pairs) = row else { panic!() };
            let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap();
            let pm_pycompat::pyjson::JValue::Int(id) = get("id") else { panic!() };
            let pm_pycompat::pyjson::JValue::Str(text) = get("text") else { panic!() };
            assert!(pairs.iter().all(|(key, _)| key != "done" && key != "status"), "완료 표시 칸: {pairs:?}");
            (id.to_string().parse().unwrap(), text)
        })
        .collect()
}

fn task_home(tag: &str) -> SlotHome {
    let home = SlotHome::new(tag, Layout::N);
    home.ok(&["config", "task", "new", "job"]);
    home
}

/// `test_close_flips_the_open_record_of_a_real_session` — 열림에서 닫힘으로, 그 행 하나만.
#[test]
fn close_flips_the_open_record_of_a_real_session() {
    let home = SlotHome::new("close-flip", Layout::N);
    home.ok(&["config", "task", "new", "sibling"]);
    open_task(&home, "job");
    assert!(records(&home).task_open("job"));
    home.ok(&["config", "task", "close", "job"]);
    assert!(!records(&home).task_open("job"), "{}", home.leases());
}

/// `test_close_does_not_report_what_the_session_was_doing` — 닫기는 복원 정보를 내지 않는다.
#[test]
fn close_does_not_report_what_the_session_was_doing() {
    let home = SlotHome::new("close-quiet", Layout::N);
    open_task(&home, "job");
    let run = home.ok(&["config", "task", "close", "job"]);
    for forbidden in ["claim 중인 티켓", "마지막 기록"] {
        assert!(!run.out.contains(forbidden), "{forbidden}: {}", run.out);
    }
}

/// `test_close_touches_nothing_but_that_row` — 서술·log·슬롯 행은 1바이트도 바뀌지 않는다.
#[test]
fn close_touches_nothing_but_that_row() {
    let home = task_home("close-only");
    open_task(&home, "job");
    let state = home.home.join(".project_manager/.local/tasks/job/note.md");
    std::fs::write(&state, "서술\n").unwrap();
    let before = std::fs::read(&state).unwrap();
    let mut expected = records(&home);
    expected.sessions[0].leave(None);
    home.ok(&["config", "task", "close", "job"]);
    assert_eq!(std::fs::read(&state).unwrap(), before);
    let after = records(&home);
    assert_eq!((after.leases, after.tasks, after.sessions), (expected.leases, expected.tasks, expected.sessions));
}

/// `test_task_new_open_task_record_is_not_touched_by_duplicate_refusal` — 열린 행이 있는 이름도 1 이고 그 행을 만지지 않는다.
#[test]
fn task_new_open_task_record_is_not_touched_by_duplicate_refusal() {
    let home = SlotHome::new("new-busy", Layout::N);
    open_task(&home, "busy");
    let before = home.leases();
    assert_eq!(home.pm(&["config", "task", "new", "busy"]).code, 1);
    assert_eq!(home.leases(), before);
}

/// `test_todo_add_writes_the_task_file_and_shows_the_id_line`.
#[test]
fn todo_add_writes_the_task_file_and_shows_the_id_line() {
    let home = task_home("todo-add");
    let run = home.ok(&["config", "task", "todo", "add", "job", "todo 저장소 만들기"]);
    assert_eq!(todo_texts(&home, "job"), [(1, "todo 저장소 만들기".to_string())]);
    assert!(run.out.contains("열린 todo 1건") && run.out.contains("#1 todo 저장소 만들기") && run.out.contains("등록 "), "{}", run.out);
}

/// `test_todo_add_accumulates_in_order` — 같은 내용도 막지 않고 넣은 순서대로 쌓인다.
#[test]
fn todo_add_accumulates_in_order() {
    let home = task_home("todo-order");
    let mut last = None;
    for text in ["첫째", "둘째", "첫째"] {
        last = Some(home.ok(&["config", "task", "todo", "add", "job", text]));
    }
    let ids: Vec<(i64, String)> = ["첫째", "둘째", "첫째"].iter().enumerate().map(|(n, t)| (n as i64 + 1, t.to_string())).collect();
    assert_eq!(todo_texts(&home, "job"), ids);
    assert!(last.unwrap().out.contains("열린 todo 3건"));
}

/// `test_todo_add_empty_text_is_rc1_without_write`.
#[test]
fn todo_add_empty_text_is_rc1_without_write() {
    let home = task_home("todo-empty");
    let run = home.pm(&["config", "task", "todo", "add", "job", "   "]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("비어 있다") && !todo_file(&home, "job").exists(), "{}", run.err);
}

/// `test_todo_list_shows_id_date_and_age` — ID·내용·등록일·묵은 일수.
#[test]
fn todo_list_shows_id_date_and_age() {
    let home = task_home("todo-list");
    std::fs::write(todo_file(&home, "job"), "{\"next_id\": 2, \"todos\": [{\"id\": 1, \"text\": \"묵은 일\", \"created\": \"2026-01-02T00:00:00+00:00\"}]}\n").unwrap();
    let run = home.ok(&["config", "task", "todo", "list", "job"]);
    assert!(run.out.contains("#1 묵은 일 (등록 2026-01-02 · ") && run.out.contains("일째)"), "{}", run.out);
}

/// `test_todo_list_empty_points_at_add`.
#[test]
fn todo_list_empty_points_at_add() {
    let home = task_home("todo-none");
    assert!(home.ok(&["config", "task", "todo", "list", "job"]).out.contains("task todo add job"));
}

/// `test_todo_done_removes_by_id_and_leaves_no_marker` — 지운 줄 말고 ID 가 밀리지 않는다.
#[test]
fn todo_done_removes_by_id_and_leaves_no_marker() {
    let home = task_home("todo-done");
    home.ok(&["config", "task", "todo", "add", "job", "첫째"]);
    home.ok(&["config", "task", "todo", "add", "job", "둘째"]);
    let run = home.ok(&["config", "task", "todo", "done", "job", "1"]);
    assert_eq!(todo_texts(&home, "job"), [(2, "둘째".to_string())]);
    assert!(run.out.contains("완료: 첫째") && run.out.contains("열린 todo 1건"), "{}", run.out);
}

/// `test_todo_done_last_one_warns_writes_are_flagged`.
#[test]
fn todo_done_last_one_warns_writes_are_flagged() {
    let home = task_home("todo-last");
    home.ok(&["config", "task", "todo", "add", "job", "하나"]);
    let run = home.ok(&["config", "task", "todo", "done", "job", "1"]);
    assert!(run.out.contains("열린 todo 없음") && run.out.contains("경고"), "{}", run.out);
}

/// `test_todo_done_unknown_id_is_rc1_without_write` — 0·2·-1 은 1 이고 파일이 그대로다.
#[test]
fn todo_done_unknown_id_is_rc1_without_write() {
    let home = task_home("todo-unknown");
    home.ok(&["config", "task", "todo", "add", "job", "하나"]);
    let before = std::fs::read(todo_file(&home, "job")).unwrap();
    for bad in ["0", "2", "-1"] {
        let run = home.pm(&["config", "task", "todo", "done", "job", bad]);
        assert_eq!(run.code, 1, "{bad}: {}", run.err);
        assert!(run.err.contains("없다"), "{}", run.err);
    }
    assert_eq!(std::fs::read(todo_file(&home, "job")).unwrap(), before);
}

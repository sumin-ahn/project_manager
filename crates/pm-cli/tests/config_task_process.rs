//! 실제 실행 파일 `pm --home <홈> config task …` 시험(R3-06 설계 6.2절): 실제 git 슬롯에서 task 한 생애, dirty 슬롯의 종료 거절, 보관
//! 폴더 이름, board 원격이 없는 홈. 출력 글과 거절 갈래는 `config_tasks::tests` 가 본다.

mod common;
mod slot_home;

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

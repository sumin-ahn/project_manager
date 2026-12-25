//! 도는 일이 있는 홈에서 이름과 번호를 바꾼 뒤의 한 바퀴와, 도는 제출과의 차례(AT-013).

use crate::common::Run;
use crate::session_support::{SessionLab, CLUSTER, PM_SESSION, SLOT, TASK};
use std::process::Child;

fn finish(child: Child) -> Run {
    let output = child.wait_with_output().unwrap();
    Run { code: output.status.code().unwrap_or(-1), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

fn ok(run: Run) -> String {
    assert_eq!(run.code, 0, "{run:?}");
    run.out
}

/// 맡긴 뒤 task, 모듈, 번호, 접두를 차례로 바꾸어도 그 세션이 제출하고, 메시지가 오가고, 묶음이 종결되고, 인계한다.
#[test]
fn a_working_session_carries_on_under_the_new_names() {
    let lab = SessionLab::new("rename-cycle");
    lab.module("order", &["a/**"], &[], "git --version");
    lab.add_remote();
    lab.open_pm();
    let developer = lab.assigned("developer-order", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();

    ok(lab.rename(&["config", "task", "rename", TASK, "coupon"]));
    ok(lab.rename(&["session", "rename", "developer-order", "developer-sales"]));
    let moved = ok(lab.rename(&["board", "reid", "T-0001=T-0101", "T-0002=T-0102"]));
    assert!(moved.contains("  티켓 2, 라운드 폴더 1, 묶음 C-coupon 의 멤버\n  도는 세션의 이름이나 맡은 일: developer-sales (T-0001)\n"), "{moved}");
    ok(lab.rename(&["board", "prefix", "rename", "none", "mall", "--user-ack", "mall"]));

    let row = lab.records().by_session(&developer).unwrap().clone();
    assert_eq!((row.task.as_str(), row.name.as_str(), row.work[0].round.as_deref()), ("coupon", "developer-sales", Some("T-mall-101/01-developer.md")));
    assert_eq!(lab.mails()[0].tickets, ["T-mall-101"]);
    lab.fill_round(&developer, "T-mall-101/01-developer.md", "한 일");
    lab.shell(&developer, "pm session send pm '물음'").exits(1);
    lab.shell(PM_SESSION, "pm session send developer-sales '답'").ok();
    assert!(lab.shell(&developer, "pm session inbox").ok().contains("답"));
    let submitted = lab.shell(&developer, "pm session submit").ok();
    assert!(submitted.contains("제출: T-mall-101 → pm"), "{submitted}");
    assert_eq!(lab.slot_commits()[0].split(' ').next(), Some("T-mall-101"));

    lab.shell(PM_SESSION, "pm session assign developer-sales T-mall-102 '둘째'").ok();
    lab.shell(&developer, "pm session inbox").ok();
    lab.edit(&developer, &lab.slot().join("a/y.txt"), "둘\n").ok();
    lab.fill_round(&developer, "T-mall-102/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    let reviewer = {
        lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok();
        if lab.records().leases.iter().any(|lease| lease.waiting.is_some()) {
            lab.watch_tests().ok();
        }
        let session = lab.launches().last().unwrap().session.clone();
        lab.join(&session);
        session
    };
    for ticket in ["T-mall-101", "T-mall-102"] {
        lab.write_review(&reviewer, &format!("{ticket}/02-code-reviewer.md"), &[], &[]);
    }
    lab.submit_review(&reviewer);
    for ticket in ["T-mall-101", "T-mall-102"] {
        let path = lab.board().join(format!("tickets/claimed/{ticket}-x.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("- [ ] 구현", "- [x] 구현")).unwrap();
    }
    let integration = lab.slots.tmp.0.join("integration").display().to_string();
    lab.slots.git(&lab.slot(), &["worktree", "add", "-q", &integration, "main"]);
    let closed = lab.pm(Some(PM_SESSION), &["finish", "--cluster", CLUSTER, "--task", "coupon"]).ok();
    assert!(closed.contains("T-mall-101"), "{closed}");
    assert!(lab.board().join("tickets/done/T-mall-101-x.md").is_file(), "{closed}");
    let handed = lab.pm(Some(PM_SESSION), &["handoff", "--task", "coupon", "--user-ack", "coupon", "다음: 없음. 사용자가 정할 것: 없음."]).ok();
    assert!(handed.contains("인계 기록: 1차 (task coupon)"), "{handed}");
}

/// 두 번호를 맞바꾸면 본문, 라운드, 묶음, 맡은 일, 편지가 서로 바뀐다.
#[test]
fn a_swap_exchanges_everything() {
    let lab = SessionLab::new("rename-swap");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.fill_round(&developer, "T-0001/01-developer.md", "T-0001 뒤에 T-0002");
    ok(lab.rename(&["board", "reid", "T-0001=T-0002", "T-0002=T-0001"]));
    assert!(std::fs::read_to_string(lab.round("T-0002/01-developer.md")).unwrap().contains("T-0002 뒤에 T-0001"));
    assert!(!lab.round("T-0001").exists());
    let title = |id: &str| std::fs::read_to_string(lab.board().join(format!("tickets/claimed/{id}-x.md"))).unwrap();
    assert!(title("T-0002").contains("title: 쿠폰 칸 T-0002\n") && title("T-0002").contains("formerly: [T-0001]\n"), "{}", title("T-0002"));
    assert_eq!((lab.row("developer").work[0].ticket.as_deref(), lab.mails()[0].tickets.as_slice()), (Some("T-0002"), &["T-0002".to_string()][..]));
    // 옛 번호로 내면 그것은 지금 다른 티켓이다.
    assert!(lab.shell(&developer, "pm session submit T-0001 '글'").exits(1).contains("T-0001 는 이 세션이 맡은 일이 아니다. 맡은 일: T-0002"));
}

/// 도는 제출은 옛 번호로 끝나고 번호는 그 뒤에 바뀐다. 다른 슬롯의 이름 잠금은 기다리지 않고, 기다리는 동안의 Ctrl+C 는 아무것도 바꾸지 않는다.
#[cfg(unix)]
#[test]
fn renumbering_waits_for_a_running_submission() {
    let lab = SessionLab::new("rename-wait");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    let (began, go) = (lab.slots.tmp.0.join("began"), lab.slots.tmp.0.join("go"));
    lab.git_hook("pre-commit", &format!(": > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done\n", began.display(), go.display()));
    let submit = lab.spawn_pm(&developer, &["session", "submit"]);
    lab.until("제출의 커밋", || began.exists());

    // 상관없는 슬롯의 제출은 기다리지 않는다. 그 슬롯의 잠금을 시험이 쥐고 있다.
    let other = pm_infra::fs::hold_now(&pm_infra::paths::names_lock_file(&lab.engine_home(), Some("work/shop_9")), true).unwrap().unwrap();
    let mut stopped = lab.spawn_pm(PM_SESSION, &["board", "reid", "T-0001=T-0101"]);
    let told = wait_line(&mut stopped);
    assert_eq!(told, format!("{SLOT} 의 제출이나 종결이 끝나기를 기다린다"));
    assert!(std::process::Command::new("kill").args(["-INT", &stopped.id().to_string()]).status().unwrap().success());
    assert_eq!(finish(stopped).code, 130);
    assert!(lab.round("T-0001").is_dir());

    let mut waits = lab.spawn_pm(PM_SESSION, &["board", "reid", "T-0001=T-0101"]);
    wait_line(&mut waits);
    std::fs::write(&go, "").unwrap();
    assert!(ok(finish(submit)).contains("제출: T-0001 → pm"));
    ok(finish(waits));
    drop(other);
    assert!(lab.round("T-0101/01-developer.md").is_file() && !lab.round("T-0001").exists());
    assert_eq!(lab.mails().last().unwrap().tickets, ["T-0101"]);
}

/// 표준 오류의 첫 줄.
#[cfg(unix)]
fn wait_line(child: &mut Child) -> String {
    use std::io::Read;
    let error = child.stderr.as_mut().unwrap();
    let mut line = Vec::new();
    let mut byte = [0];
    while error.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    String::from_utf8(line).unwrap()
}

/// 함께 바꾸는 두 명령은 한 줄로 선다. 뒤의 것은 앞의 것이 바꾼 기록에서 정한다.
#[test]
fn two_renames_run_one_after_the_other() {
    let lab = SessionLab::new("rename-two");
    lab.open_pm();
    let both = [&["board", "reid", "T-0001=T-0101"][..], &["board", "reid", "T-0002=T-0101"]].map(|args| lab.spawn_pm(PM_SESSION, args));
    let codes = both.map(|child| finish(child).code);
    let mut sorted = codes;
    sorted.sort_unstable();
    assert_eq!(sorted, [0, 1], "하나만 그 번호를 쓴다");
    let moved = if codes[0] == 0 { "T-0002" } else { "T-0001" };
    assert!(lab.board().join(format!("tickets/claimed/{moved}-x.md")).is_file());
    assert!(lab.board().join("tickets/claimed/T-0101-x.md").is_file());
}

/// 이름을 바꾸는 동안 부른 제출, 종결, 인계는 끝나기를 기다린다. 기다리는 동안의 Ctrl+C 는 아무것도 하지 않고 종료 130 이다.
#[cfg(unix)]
#[test]
fn submit_finish_and_handoff_wait_for_a_rename() {
    let lab = SessionLab::new("rename-share");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    let held = pm_infra::fs::hold_now(&pm_infra::paths::names_lock_file(&lab.engine_home(), Some(SLOT)), false).unwrap().unwrap();
    for (session, args) in [
        (developer.as_str(), &["session", "submit"][..]),
        (PM_SESSION, &["finish", "--cluster", CLUSTER, "--task", TASK]),
        (PM_SESSION, &["handoff", "--task", TASK, "--user-ack", TASK, "다음: 없음"]),
    ] {
        let mut waits = lab.spawn_pm(session, args);
        assert_eq!(wait_line(&mut waits), "이름을 바꾸는 명령이 끝나기를 기다린다", "{args:?}");
        assert!(std::process::Command::new("kill").args(["-INT", &waits.id().to_string()]).status().unwrap().success());
        assert_eq!(finish(waits).code, 130, "{args:?}");
    }
    drop(held);
    assert_eq!(lab.row("developer").work.len(), 1);
}

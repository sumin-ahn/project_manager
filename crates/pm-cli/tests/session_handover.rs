//! 하던 일을 다른 세션에 넘기기(AT-015).

use crate::common::fake_exec::write_executable;
use crate::session_support::{write, SessionLab, CLUSTER, TASK};
use pm_core::session_rules::submit_records;
use pm_infra::pool_store::edit_records;

const ROUND: &str = "T-0001/01-developer.md";

fn status(lab: &SessionLab, session: &str, status: &str) {
    lab.set_status(session, Some(status));
}

/// `name` 이 T-0001 의 파일 둘을 고치고 라운드에 까닭을 적은 뒤 쉬는 홈. 앞의 커밋이 하나 있다.
fn halfway(harness: &str, tag: &str, name: &str) -> (SessionLab, String) {
    let lab = SessionLab::of(harness, &format!("{tag}-{harness}"));
    lab.module("order", &["a/**"], &[], "");
    lab.open_pm();
    let session = lab.assigned(name, "T-0001");
    lab.edit(&session, &lab.slot().join("a/first.txt"), "첫 것\n").ok();
    lab.shell(&session, "pm session submit T-0001 '첫 것' --commit-only").ok();
    lab.edit(&session, &lab.slot().join("a/x.txt"), "반쯤\n").ok();
    lab.edit(&session, &lab.slot().join("a/new.txt"), "새 것\n").ok();
    lab.fill_round(&session, ROUND, "빈 칸의 규칙을 몰라 멈췄다.");
    status(&lab, &session, "idle");
    (lab, session)
}

fn round_text(lab: &SessionLab) -> String {
    std::fs::read_to_string(lab.round(ROUND)).unwrap()
}

fn handover_lines(lab: &SessionLab) -> Vec<String> {
    round_text(lab).lines().filter(|line| line.starts_with("<!-- pm {\"handover\"")).map(str::to_string).collect()
}

/// 일, 라운드, 표시, 커밋이 새 세션으로 가고 앞 세션은 더 쓰지 못한다. 새 세션은 `join` 의 출력만으로 이어서 낸다.
#[test]
fn the_work_moves_with_its_round_files_and_commits() {
    for (harness, former, tier, latter) in [
        ("claude", "developer", "hard", "developer-hard"),
        ("codex", "developer", "hard", "developer-hard"),
        ("opencode", "developer", "hard", "developer-hard"),
        ("claude", "developer-order", "normal", "developer"),
    ] {
        let (lab, old) = halfway(harness, &format!("move-{former}"), former);
        let pm = lab.pm_session;
        // 같은 슬롯에서 다른 세션이 고치던 파일.
        let other = lab.row("pm").id;
        edit_records(&lab.engine_home(), |records| {
            records.leases[0].editing.push(("b/other.txt".into(), other));
            Ok(())
        })
        .unwrap();
        lab.shell(pm, &format!("pm board edit T-0001 --tier {tier}")).ok();
        let out = lab.shell(pm, "pm session assign developer T-0001 '빈 칸은 거절한다'").ok();
        assert!(out.starts_with(&format!("맡김: {latter} ← T-0001 (tier: {tier}, 메시지 2)\n넘김: T-0001 {former} → {latter} (이어받은 파일 2개)\n  라운드 .project_manager/board/tickets/rounds/{ROUND}\n")), "{out}");

        assert!(!lab.round("T-0001/02-developer.md").exists(), "라운드를 새로 열었다");
        let [line] = &handover_lines(&lab)[..] else { panic!("{}", round_text(&lab)) };
        assert!(line.contains(&format!("\"from\": \"{former}\", \"to\": \"{latter}\"")), "{line}");
        let recorded = lab.slots.git(&lab.board(), &["show", &format!("HEAD:tickets/rounds/{ROUND}")]);
        assert_eq!(recorded, round_text(&lab), "앞 세션이 쓴 글이 board 에 커밋됐다");
        let new_id = lab.row(latter).id;
        let mut editing = lab.editing();
        editing.sort();
        assert_eq!(editing, [("a/new.txt".to_string(), new_id), ("a/x.txt".to_string(), new_id), ("b/other.txt".to_string(), other)]);
        assert!(lab.row(former).work.is_empty());
        assert_eq!(lab.row(latter).work.iter().map(|work| (work.message, work.commits.len())).collect::<Vec<_>>(), [(2, 1)]);

        // 앞 세션의 쓰기, 제출, 지우기는 막히고 이 일로 깨어나지 않는다.
        let sent = lab.launches().into_iter().filter(|launch| launch.session == old).count();
        for path in [lab.slot().join("a/x.txt"), lab.slot().join("a/late.txt"), lab.round(ROUND)] {
            let text = lab.edit(&old, &path, "늦은 것\n").denial();
            assert!(text.contains("맡은"), "{harness} {}\n{text}", path.display());
        }
        lab.shell(&old, "pm session submit T-0001").exits(1);
        lab.shell(&old, "pm session remove a/new.txt").exits(1);
        assert!(lab.shell(&old, "pm session inbox").ok().starts_with("새 메시지 없음"));
        assert_eq!(lab.launches().into_iter().filter(|launch| launch.session == old).count(), sent);

        let session = lab.launched();
        let joined = lab.join(&session);
        let first = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]);
        for part in ["  고치던 파일: a/x.txt, a/new.txt\n", &format!("  이미 한 커밋: {}", &first[..7]), "  글: 빈 칸은 거절한다\n", "빈 칸의 규칙을 몰라 멈췄다."] {
            assert!(joined.contains(part), "{part}\n{joined}");
        }
        lab.edit(&session, &lab.slot().join("a/x.txt"), "다 함\n").ok();
        lab.fill_round(&session, ROUND, "빈 칸을 거절했다.");
        lab.shell(&session, "pm session submit T-0001 '쿠폰 칸'").ok();
        assert_eq!(lab.files_of("HEAD"), ["a/new.txt", "a/x.txt"]);
        let records = submit_records(&round_text(&lab));
        assert_eq!((records.len(), records[0].by.as_str(), records[0].commits.len()), (1, latter, 2));
    }
}

/// 앞 세션이 쉬고 있지 않거나 고친 파일을 나눌 수 없으면 아무것도 쓰지 않는다.
#[test]
fn refused_handovers_write_nothing() {
    for harness in ["claude", "opencode"] {
        let (lab, old) = halfway(harness, "move-refuse", "developer");
        lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
        lab.shell(lab.pm_session, "pm board edit T-0002 --tier hard").ok();
        let refuse = |arguments: &str, hint: &str| {
            let state = || (lab.slots.leases(), lab.mails().len(), round_text(&lab), lab.slots.board_commits());
            let before = state();
            let text = lab.shell(lab.pm_session, &format!("pm session assign developer {arguments}")).exits(1);
            assert!(text.contains(hint), "{arguments}\n{text}");
            assert_eq!(state(), before, "{arguments}");
        };
        status(&lab, &old, "busy");
        refuse("T-0001 '글'", "지금 일하고 있다");
        status(&lab, &old, "waiting");
        refuse("T-0001 '글'", "사용자를 기다린다");
        status(&lab, &old, "idle");
        let asked = if harness == "claude" { "agents" } else { "status" };
        lab.fail_harness(asked, Some("깨짐\n"));
        refuse("T-0001 '글'", "상태를 모른다");
        lab.fail_harness(asked, None);
        refuse("T-0001 '글' --fork", "`--fork` 는 함께 하지 않는다");

        // 그 슬롯에서 맡은 일이 둘이면 고친 파일을 나눌 수 없다.
        lab.shell(lab.pm_session, "pm board edit T-0002 --tier normal").ok();
        lab.shell(lab.pm_session, "pm session assign developer T-0002 '둘째'").ok();
        lab.shell(&old, "pm session inbox").ok();
        status(&lab, &old, "idle");
        refuse("T-0001 '글'", "같은 슬롯에서 맡은 일이 여럿이라 (T-0001, T-0002)");
        let text = lab.shell(lab.pm_session, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
        assert!(text.contains("developer 가 구현 하는 중이다"), "{text}");
    }
}

/// 새 세션을 띄우지 못하거나 새 대화로 바꾸지 못하면 일과 표시가 앞 세션에 돌아가고 앞 세션이 이어서 낸다.
#[test]
fn a_failed_handover_gives_the_work_back() {
    for harness in ["claude", "opencode"] {
        let (lab, old) = halfway(harness, "move-back", "developer");
        lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
        let (work, editing, mail_to) = (lab.row("developer").work, lab.editing(), lab.row("developer").mail_to);
        let launch = if harness == "claude" { "bg" } else { "create" };
        lab.fail_harness(launch, Some("띄우지 못함\n"));
        let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").exits(1);
        assert!(text.contains("developer-hard 를 띄우지 못했다") && text.contains("넘기려던 일은 앞 세션에 되돌렸다"), "{text}");
        lab.fail_harness(launch, None);
        assert!(lab.records().named(TASK, "developer-hard").is_none());
        assert_eq!((lab.row("developer").work, lab.editing(), lab.row("developer").mail_to), (work, editing, mail_to));
        let [there, back] = &handover_lines(&lab)[..] else { panic!("{}", round_text(&lab)) };
        assert!(there.contains("\"to\": \"developer-hard\"") && back.contains("\"to\": \"developer\""), "{there}\n{back}");
        lab.edit(&old, &lab.slot().join("a/x.txt"), "이어서\n").ok();
        lab.shell(&old, "pm session submit T-0001 '쿠폰 칸'").ok();
    }

    let (lab, _) = halfway("claude", "move-renew", "developer");
    lab.ticket("T-0002", "hard", "n/a");
    let hard = lab.assigned("developer", "T-0002");
    lab.fill_round(&hard, "T-0002/01-developer.md", "한 일");
    status(&lab, &hard, "idle");
    lab.shell(&hard, "pm session submit --leave a/x.txt --leave a/new.txt").ok();
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    lab.fail_harness("stop", Some("멈추지 못함\n"));
    let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글' --new").exits(1);
    assert!(text.contains("developer-hard 의 앞 대화를 끄려 했으나"), "{text}");
    assert_eq!((handover_lines(&lab).len(), lab.row("developer").work.len(), lab.row("developer-hard").work.len()), (2, 1, 0));
}

/// 넘긴 줄은 쓴 글이 아니다. 앞 세션이 아무것도 적지 않은 라운드는 그대로 낼 수 없다.
#[test]
fn a_handover_line_does_not_fill_the_round() {
    let (lab, old) = SessionLab::developing("claude", "move-empty");
    let pm = lab.pm_session.to_string();
    status(&lab, &old, "idle");
    lab.shell(&pm, "pm board edit T-0001 --tier hard").ok();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let session = lab.launched();
    lab.join(&session);
    assert_eq!(handover_lines(&lab).len(), 1);
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("빈 양식 그대로다"), "{text}");
}

/// 앞 세션을 끝낸 뒤 맡기면 넘긴 줄 없이 같은 라운드를 이어 쓴다.
#[test]
fn an_ended_session_leaves_its_round_to_the_next() {
    let (lab, _) = halfway("claude", "move-ended", "developer");
    lab.shell(lab.pm_session, "pm session end developer --force").ok();
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    let out = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").ok();
    assert!(out.contains(&format!("rounds/{ROUND}")) && !out.contains("넘김:"), "{out}");
    assert!(handover_lines(&lab).is_empty() && !lab.round("T-0001/02-developer.md").exists());
}

/// 넘긴 줄이 원격에 닿지 못하거나 원격이 거절하면 넘기지 않은 것이다. 앞 세션의 글도 그대로이고, 원격이 돌아오면 같은 명령이 넘긴다.
#[test]
fn a_handover_that_cannot_be_pushed_leaves_the_work() {
    for refused in [false, true] {
        if refused && cfg!(windows) {
            continue;
        }
        let (lab, _) = halfway("claude", if refused { "move-refused" } else { "move-away" }, "developer");
        lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
        let state = || (lab.slots.leases(), lab.mails().len(), round_text(&lab), lab.slots.board_commits(), lab.launches().len());
        let before = state();
        let (remote, hook) = (lab.board_remote(), lab.board_remote().join("hooks/pre-receive"));
        if refused {
            write_executable(&hook, b"#!/bin/sh\necho no-more >&2\nexit 1\n");
        } else {
            std::fs::rename(&remote, remote.with_extension("away")).unwrap();
        }
        let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").exits(1);
        assert!(text.contains(if refused { "no-more" } else { "원격에 닿지 못했다. 바뀐 것은 없다" }) && text.contains("맡기지 않았다"), "{text}");
        assert_eq!(state(), before);
        if refused {
            std::fs::remove_file(&hook).unwrap();
        } else {
            std::fs::rename(remote.with_extension("away"), &remote).unwrap();
        }
        lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").ok();
        assert_eq!((handover_lines(&lab).len(), lab.row("developer").work.len(), lab.row("developer-hard").work.len()), (1, 0, 1));
        assert_eq!(lab.slots.git(&remote, &["show", &format!("main:tickets/rounds/{ROUND}")]), round_text(&lab));
    }
}

/// 원격이 받았는데 답이 오지 않으면 일은 앞 세션에 남고, 올라갔는지 모른다고 말한다. 다시 부르면 올라간 줄을 이 PC 에 놓고 넘기며, 줄은 하나다.
#[cfg(unix)]
#[test]
fn a_handover_without_an_answer_is_continued() {
    let (lab, _) = halfway("claude", "move-unknown", "developer");
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    let before = (lab.slots.leases(), lab.mails().len(), round_text(&lab), lab.launches().len());
    let (remote, away) = (lab.board_remote(), lab.board_remote().with_extension("away"));
    // 올린 뒤 원격이 사라지고 git 은 실패로 끝난다.
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|folder| folder.join("git")).find(|path| path.is_file()).unwrap();
    let git = lab.bin.join("git");
    let script = format!("#!/bin/sh\nfor word in \"$@\"; do [ \"$word\" = push ] && pushing=1; done\n'{0}' \"$@\" || exit $?\n[ -z \"$pushing\" ] || {{ mv '{1}' '{2}'; exit 1; }}\n", real.display(), remote.display(), away.display());
    write_executable(&git, script.as_bytes());
    let assign = "pm session assign developer T-0001 '글'";
    let text = lab.shell(lab.pm_session, assign).exits(1);
    assert!(text.contains("올라갔는지 모른다: session assign developer-hard T-0001") && !text.contains("바뀐 것은 없다"), "{text}");
    assert_eq!((lab.slots.leases(), lab.mails().len(), round_text(&lab), lab.launches().len()), before);
    std::fs::remove_file(&git).unwrap();
    std::fs::rename(&away, &remote).unwrap();
    let text = lab.shell(lab.pm_session, assign).exits(1);
    assert!(text.contains("그 사이 T-0001 이 바뀌었다"), "{text}");
    assert_eq!((handover_lines(&lab).len(), lab.row("developer").work.len()), (1, 1), "올라간 줄이 이 PC 에 놓였다");
    lab.shell(lab.pm_session, assign).ok();
    assert_eq!((handover_lines(&lab).len(), lab.row("developer").work.len(), lab.row("developer-hard").work.len()), (1, 0, 1));
}

/// 넘긴 줄을 올린 뒤 새 세션을 띄우지 못했고 되돌린 줄도 올리지 못하면, 일은 앞 세션에 있고 줄이 남았다고 말한다. 다시 맡겨도 줄은 하나다.
#[test]
fn a_reversal_that_cannot_be_pushed_is_told() {
    let (lab, _) = halfway("claude", "move-stuck", "developer");
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    let (work, editing) = (lab.row("developer").work, lab.editing());
    lab.fail_harness("bg", Some("띄우지 못함\n"));
    lab.hold_harness("bg");
    let known = lab.harness_calls("began", "bg");
    let assigning = lab.spawn_pm(lab.pm_session, &["session", "assign", "developer", "T-0001", "글"]);
    lab.until("띄우기", || lab.harness_calls("began", "bg") > known);
    let (remote, away) = (lab.board_remote(), lab.board_remote().with_extension("away"));
    std::fs::rename(&remote, &away).unwrap();
    lab.release_harness("bg");
    let output = assigning.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("라운드에 넘긴 줄이 남았다. 일은 앞 세션에 있다.") && text.contains("넘기려던 일은 앞 세션에 되돌렸다"), "{text}");
    assert_eq!((lab.row("developer").work, lab.editing(), handover_lines(&lab).len()), (work, editing, 1));
    std::fs::rename(&away, &remote).unwrap();
    lab.fail_harness("bg", None);
    lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").ok();
    assert_eq!((handover_lines(&lab).len(), lab.row("developer").work.len()), (1, 0));
}

/// 다른 PC 가 먼저 올린 것 때문에 다시 짤 때, 넘길 티켓이나 라운드가 바뀌었으면 멈춘다.
#[test]
fn a_handover_checks_again_after_receiving() {
    let (lab, _) = halfway("claude", "move-behind", "developer");
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    let other = lab.slots.tmp.0.join("other-pc");
    lab.slots.git(&lab.home, &["clone", "-q", "-b", "main", &lab.board_remote().display().to_string(), &other.display().to_string()]);
    let push = |rel: &str, change: &dyn Fn(String) -> String| {
        let path = other.join(rel);
        write(&path, &change(std::fs::read_to_string(&path).unwrap_or_default()));
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
            lab.slots.git(&other, args);
        }
    };
    push("tickets/claimed/T-0001-x.md", &|text| format!("{text}\n더한 조건\n"));
    let before = round_text(&lab);
    let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").exits(1);
    assert!(text.contains("그 사이 T-0001 이 바뀌었다") && text.contains("맡기지 않았다"), "{text}");
    assert_eq!((round_text(&lab), lab.row("developer").work.len()), (before.clone(), 1));
    // 같은 라운드를 다른 PC 가 고쳤으면 어느 쪽 글도 잃지 않고 멈춘다.
    push(&format!("tickets/rounds/{ROUND}"), &|_| "다른 PC 의 글\n".to_string());
    lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").exits(1);
    assert_eq!((round_text(&lab), lab.row("developer").work.len()), (before, 1));
}

/// 넘긴 줄을 올린 직후의 Ctrl+C 는 되돌린 줄을 올리고 일이 어느 세션에 있는지 말한 뒤 130 으로 끝난다.
#[cfg(unix)]
#[test]
fn a_ctrl_c_after_the_push_takes_the_line_back() {
    let (lab, _) = halfway("claude", "move-interrupt", "developer");
    lab.shell(lab.pm_session, "pm board edit T-0001 --tier hard").ok();
    let before = (lab.slots.leases(), lab.mails().len(), lab.launches().len());
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|folder| folder.join("git")).find(|path| path.is_file()).unwrap();
    // 첫 push 를 마친 뒤 부모인 `pm` 에 INT 를 보낸다.
    let script = format!("#!/bin/sh\nfor word in \"$@\"; do [ \"$word\" = push ] && pushing=1; done\n'{0}' \"$@\" || exit $?\n[ -z \"$pushing\" ] || [ -e '{1}' ] || {{ : > '{1}'; kill -INT $PPID; }}\n", real.display(), lab.state.join("interrupted").display());
    write_executable(&lab.bin.join("git"), script.as_bytes());
    let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글'").exits(130);
    assert!(text.contains("Ctrl+C 로 멈췄다. 맡기지 않았다. T-0001 는 그대로 developer 에게 있다"), "{text}");
    assert_eq!((lab.slots.leases(), lab.mails().len(), lab.launches().len()), before);
    let [there, back] = &handover_lines(&lab)[..] else { panic!("{}", round_text(&lab)) };
    assert!(there.contains("\"to\": \"developer-hard\"") && back.contains("\"to\": \"developer\""), "{there}\n{back}");
    assert_eq!(lab.slots.git(&lab.board_remote(), &["show", &format!("main:tickets/rounds/{ROUND}")]), round_text(&lab));
}

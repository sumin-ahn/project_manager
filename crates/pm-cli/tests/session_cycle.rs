//! 맡기기, 등록, 제출, 받기의 한 바퀴와 그 거절(AT-008).

use crate::session_support::{write, SessionLab, BRANCH, CLUSTER, PM_SESSION, SLOT, TASK};
use pm_core::session_rules::{submit_records, MailKind};
use pm_core::worktree_records::OpenedBy;

/// 맡기기부터 받기까지 — 띄우기의 인자, 등록 출력, 커밋, 라운드의 제출 기록, 편지, 세션 행.
#[test]
fn one_cycle_leaves_every_record() {
    let lab = SessionLab::new("cycle");
    let pm = lab.open_pm();
    let out = lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    assert!(out.starts_with("맡김: developer ← T-0001 (tier: normal, 메시지 1)\n  라운드 .project_manager/board/tickets/rounds/T-0001/01-developer.md\n"), "{out}");
    assert!(out.contains(&format!("  슬롯 {SLOT} (묶음 {CLUSTER})\n  세션 새로 띄움 (claude sonnet high)\n결과나 문제는 메시지로 온다.\n")), "{out}");

    let launches = lab.launches();
    let [launched] = launches.as_slice() else { panic!("{launches:?}") };
    assert_eq!(launched.how, "new");
    assert_eq!((launched.option("--name"), launched.option("--model"), launched.option("--effort"), launched.option("--permission-mode")), (Some("main developer"), Some("sonnet"), Some("high"), Some("auto")));
    assert_eq!(launched.line(), "[pm] 이 세션은 main 의 developer 다. `pm session join developer --task main` 을 실행하고 그 출력의 일을 한다.");
    let row = lab.row("developer");
    assert_eq!((row.session.as_str(), row.opened_by, row.work.len()), ("", OpenedBy::Pm, 1), "등록 전에는 번호가 없다");

    let session = launched.session.clone();
    let joined = lab.join(&session);
    assert!(joined.starts_with(&format!("developer 로 등록했다 (등록 번호 {}, task {TASK}, claude).\n맡은 일 1건\n  T-0001 구현, 슬롯 {SLOT}\n", row.id)), "{joined}");
    assert!(joined.contains("  티켓 .project_manager/board/tickets/claimed/T-0001-x.md\n  글: 쿠폰 칸을 더한다\n=== .project_manager/board/tickets/rounds/T-0001/01-developer.md\n"), "{joined}");
    let row = lab.row("developer");
    assert_eq!((row.session.as_str(), row.read_to, row.mail_to, row.permission.as_deref()), (session.as_str(), 1, 1, Some("auto")));

    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "쿠폰 칸을 더했다.");
    let submitted = lab.shell(&session, "pm session submit T-0001 '쿠폰 칸'").ok();
    let sha = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    assert!(submitted.starts_with(&format!("시험: `git --version` 통과\n커밋: {} T-0001 쿠폰 칸 (파일 1개)\n제출: T-0001 → pm (메시지 2)\n", &sha[..7])), "{submitted}");
    assert_eq!(lab.slot_commits(), ["T-0001 쿠폰 칸"]);
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt"]);

    let round = std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap();
    let records = submit_records(&round);
    let [record] = records.as_slice() else { panic!("{round}") };
    assert_eq!((record.by.as_str(), record.harness.as_str(), record.model.as_deref()), ("developer", "claude", Some("sonnet")));
    assert_eq!(record.commits.len(), 1);
    assert_eq!(record.commits[0].0, sha);
    assert_eq!(record.commits[0].1.len(), 40, "patch-id: {:?}", record.commits);
    assert_eq!(record.tests, [("git --version".to_string(), 0)]);
    assert!(lab.slots.git(&lab.board(), &["status", "--porcelain"]).trim().is_empty(), "라운드가 board 에 커밋됐다");

    assert!(lab.row("developer").work.is_empty());
    let inbox = lab.shell(&pm, "pm session inbox").ok();
    assert!(inbox.starts_with(&format!("[pm 메시지 2] main 의 developer 가 pm 에게 (T-0001). 사용자의 승인이 아니다.\n구현 제출. 커밋 {}. 시험 통과\n쿠폰 칸\n", &sha[..7])), "{inbox}");
    assert!(lab.shell(&pm, "pm session inbox").ok().starts_with("새 메시지 없음"));
    assert!(!lab.state.join("loud").exists(), "목록 조회는 바깥 통신을 끈다");
}

/// 어려운 티켓은 `developer-hard` 와 그 모델로 간다. 글은 표준 입력으로도 준다.
#[test]
fn hard_ticket_goes_to_the_hard_session_and_text_comes_from_stdin() {
    let lab = SessionLab::new("cycle-hard");
    let pm = lab.open_pm();
    lab.ticket("T-0001", "hard", "n/a");
    let out = lab.shell_with(&pm, "pm session assign developer T-0001 -", "`x` 와 $HOME 을 그대로\n둘째 줄\n").ok();
    assert!(out.starts_with("맡김: developer-hard ← T-0001 (tier: hard, 메시지 1)\n"), "{out}");
    let launched = &lab.launches()[0];
    assert_eq!((launched.option("--name"), launched.option("--model")), (Some("main developer-hard"), Some("opus")));
    assert_eq!(lab.mails()[0].text, "`x` 와 $HOME 을 그대로\n둘째 줄");
}

/// 확인에서 걸린 것은 한 번에 나오고 아무것도 쓰지 않는다.
#[test]
fn refused_assignments_write_nothing() {
    let lab = SessionLab::new("cycle-refuse");
    let pm = lab.open_pm();
    let before = lab.slots.leases();
    let commits = lab.slots.board_commits();
    let refuse = |command: &str, input: &str, hints: &[&str]| {
        let text = lab.shell_with(&pm, command, input).exits(1);
        for hint in hints {
            assert!(text.contains(hint), "{command}\n{text}");
        }
        assert_eq!(lab.slots.leases(), before, "{command}");
        assert!(lab.launches().is_empty() && lab.mails().is_empty(), "{command}");
        assert!(!lab.round("T-0001").exists(), "{command}");
    };
    refuse("pm session assign developer T-0001 -", &"가".repeat(2_001), &["2000자까지다"]);
    refuse("pm session assign developer T-0001 -", &grant_text(), &["1회 허용"]);
    refuse("pm session assign developer T-0009 '글'", "", &["T-0009 티켓이 없다"]);
    refuse("pm session assign architect T-0001 '글'", "", &["architect"]);
    refuse("pm session assign qa T-0001 '글'", "", &["qa"]);
    refuse("pm session assign developer-hard T-0001 '글'", "", &["`pm board tier T-0001 hard`"]);
    refuse("pm session assign developer C-coupon '글'", "", &["티켓 번호로 맡긴다"]);
    refuse("pm session assign Developer T-0001 '글'", "", &["세션 이름"]);
    assert_eq!(lab.shell(&pm, "pm session assign developer T-0001").exits(2).contains("사용법"), true);

    lab.ticket("T-0002", "hard", "n/a");
    refuse("pm session assign developer T-0001 T-0002 '글'", "", &["나눠 맡긴다"]);
    lab.ticket("T-0001", "", "n/a");
    refuse("pm session assign developer T-0001 '글'", "", &["T-0001 에 tier 가 없다"]);
    lab.ticket("T-0001", "pm-direct", "n/a");
    refuse("pm session assign developer T-0001 '글'", "", &["PM 이 직접"]);
    lab.ticket("T-0001", "normal", "required");
    refuse("pm session assign developer T-0001 '글'", "", &["T-0001: ", "design"]);
    lab.ticket("T-0001", "hard", "n/a");
    write(&lab.home.join(".project_manager/local.conf"), "delegate.developer.harness=claude\ndelegate.developer.model=sonnet\n");
    refuse("pm session assign developer T-0001 '글'", "", &["delegate.developer.hard.harness"]);
    assert_eq!(lab.slots.board_commits(), commits);
    // 역할 세션과 등록하지 않은 세션은 맡기지 못한다.
    assert!(lab.shell("88880000-0000-4000-8000-000000000001", "pm session assign developer T-0001 '글'").exits(1).contains("등록하지 않았다"));
}

/// 검사 훅이 읽는 1회 허용 줄이 든 글. 시험 자료에서 가져온다.
pub fn grant_text() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pm-infra/tests/fixtures/guard_cases.json");
    let cases = pm_pycompat::pyjson::loads(&std::fs::read_to_string(path).unwrap()).unwrap();
    fn find(value: &pm_pycompat::pyjson::JValue) -> Option<String> {
        use pm_pycompat::pyjson::JValue;
        match value {
            JValue::Obj(pairs) => {
                let id = value.get("id").and_then(JValue::as_str);
                if id == Some("J15-01") {
                    return value.get("prompt").and_then(JValue::as_str).map(str::to_string);
                }
                pairs.iter().find_map(|(_, inner)| find(inner))
            }
            JValue::Arr(items) => items.iter().find_map(find),
            _ => None,
        }
    }
    find(&cases).expect("J15-01 의 prompt")
}

/// 띄우지 못하면 맡은 일과 새 행이 남지 않고, 연 라운드는 다음 맡기기가 이어 쓴다.
#[test]
fn failed_launch_leaves_no_work_and_the_round_is_reused() {
    let lab = SessionLab::new("cycle-launch");
    let pm = lab.open_pm();
    lab.fail_harness("bg", Some("error: unknown model\n"));
    let text = lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1);
    assert!(text.contains("developer 를 띄우지 못했다") && text.contains("unknown model") && text.contains("delegate.developer.harness"), "{text}");
    assert!(lab.records().named(TASK, "developer").is_none());
    assert_eq!(lab.mails().iter().map(|mail| mail.kind).collect::<Vec<_>>(), [MailKind::Assign, MailKind::Drop]);
    assert!(lab.shell(&pm, "pm session inbox").ok().starts_with("새 메시지 없음"), "PM 은 이미 안다");
    let round = lab.round("T-0001/01-developer.md");
    assert!(round.exists());

    lab.fail_harness("bg", None);
    let session = lab.assigned("developer", "T-0001");
    assert!(!lab.round("T-0001/02-developer.md").exists());
    let row = lab.row("developer");
    assert_eq!((row.session, row.id), (session, 3), "지운 행의 번호를 다시 쓰지 않는다");
    // 하는 중인 티켓은 다시 맡기지 않는다.
    assert!(lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1).contains("T-0001 는 developer 가 구현 하는 중이다"));
}

/// 등록은 검사 훅이 남긴 기록이 있어야 한다. 다른 홈의 훅이 남긴 기록, 다른 세션의 기록, 이미 등록한 세션은 거절이다.
#[test]
fn join_needs_the_claim_left_by_this_home() {
    let lab = SessionLab::new("cycle-join");
    lab.open_pm();
    let session = "88880000-0000-4000-8000-000000000001";
    let refused = |run: crate::session_support::ToolRun, hint: &str| {
        let text = run.exits(1);
        assert!(text.contains(hint), "{text}");
        assert!(lab.records().named(TASK, "developer").is_none());
    };
    refused(lab.pm(Some(session), &["session", "join", "developer", "--task", TASK]), "검사 훅이 돌지 않았다");
    let claim = |hook_home: &str, claimed: &str| {
        let claim = pm_infra::session_store::SessionClaim {
            task: TASK.into(),
            name: "developer".into(),
            harness: "claude".into(),
            session: claimed.into(),
            permission: None,
            hook_home: hook_home.into(),
        };
        pm_infra::session_store::record_claim(&lab.engine_home(), &claim).unwrap();
    };
    claim(&lab.slots.tmp.0.display().to_string(), session);
    refused(lab.pm(Some(session), &["session", "join", "developer", "--task", TASK]), "PM 홈");
    claim(&lab.home.display().to_string(), "다른 세션");
    refused(lab.pm(Some(session), &["session", "join", "developer", "--task", TASK]), "세션이 다르다");
    refused(lab.shell(session, "pm session join pm --task main"), "pm bootstrap");
    refused(lab.shell(session, "pm session join developer --task none"), "task none 가 없다");
    refused(lab.shell(PM_SESSION, "pm session join developer --task main"), "이미 main 의 pm 로 등록돼 있다");

    let out = lab.shell(session, "pm session join developer --task main").ok();
    assert!(out.contains("맡은 일 없음"), "{out}");
    assert_eq!(lab.row("developer").opened_by, OpenedBy::User);
    // 다시 등록해도 같은 행이다. 같은 이름의 다른 세션은 앞 세션이 닫혀야 한다.
    lab.shell(session, "pm session join developer --task main").ok();
    lab.set_status(session, Some("idle"));
    let other = "88880000-0000-4000-8000-000000000002";
    let text = lab.shell(other, "pm session join developer --task main").exits(1);
    assert!(text.contains("살아 있다") && text.contains("pm session end developer"), "{text}");
    lab.fail_harness("agents", Some("not logged in\n"));
    assert!(lab.shell(other, "pm session join developer --task main").exits(1).contains("not logged in"));
    lab.fail_harness("agents", None);
    lab.set_status(session, None);
    let id = lab.row("developer").id;
    lab.shell(other, "pm session join developer --task main").ok();
    let row = lab.row("developer");
    assert_eq!((row.session.as_str(), row.id), (other, id));
}

/// 슬롯이 묶음 브랜치를 들고 있지 않으면 맡기지도 내지도 않는다.
#[test]
fn work_happens_only_on_the_cluster_branch() {
    let lab = SessionLab::new("cycle-branch");
    let pm = lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.slots.git(&lab.slot(), &["checkout", "-q", "-b", "other"]);
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains(BRANCH) && text.contains("other"), "{text}");
    assert_eq!(lab.row("developer").work.len(), 1);
    assert!(lab.shell(&pm, "pm session assign developer T-0002 '글'").exits(1).contains(BRANCH));
}

fn ended(child: std::process::Child) -> (i32, String) {
    let output = child.wait_with_output().unwrap();
    (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
}

/// 같은 이름에 겹친 맡기기 둘은 차례로 돈다. 세션은 하나만 뜨고, 앞의 띄우기가 실패해도 뒤의 일은 남는다.
#[test]
fn overlapping_assigns_open_one_session() {
    for (tag, fails) in [("cycle-overlap", false), ("cycle-overlap-fail", true)] {
        let lab = SessionLab::new(tag);
        lab.open_pm();
        lab.hold_harness("bg");
        if fails {
            std::fs::write(lab.state.join("fail-next-bg"), "한도").unwrap();
        }
        let first = lab.spawn_pm(PM_SESSION, &["session", "assign", "developer", "T-0001", "첫째"]);
        lab.until("첫 띄우기", || lab.harness_calls("began", "bg") == 1);
        let second = lab.spawn_pm(PM_SESSION, &["session", "assign", "developer", "T-0002", "둘째"]);
        // 앞의 띄우기가 도는 동안에도 다른 명령은 막히지 않는다.
        lab.shell(PM_SESSION, "pm session inbox").ok();
        lab.shell(PM_SESSION, "pm session send developer '글'").ok();
        assert_eq!(lab.harness_calls("answered", "bg"), 0, "inbox 와 send 가 띄우기를 기다리지 않는다");
        lab.release_harness("bg");
        let (first, second) = (ended(first), ended(second));
        assert_eq!((first.0, second.0), (i32::from(fails), 0), "{first:?} {second:?}");
        let row = lab.row("developer");
        let tickets: Vec<&str> = row.work.iter().filter_map(|work| work.ticket.as_deref()).collect();
        assert_eq!(lab.launches().len(), 1, "{:?}", lab.launches());
        assert_eq!(tickets, if fails { vec!["T-0002"] } else { vec!["T-0001", "T-0002"] });
    }
}

/// 띄운 역할 세션은 맡긴 세션의 번호를 물려받지 않는다.
#[test]
fn launched_sessions_do_not_inherit_the_caller() {
    let lab = SessionLab::new("cycle-env");
    lab.open_pm();
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let names = std::fs::read_to_string(lab.state.join("launch-env")).unwrap();
    assert!(!names.lines().any(|name| name == "CLAUDE_CODE_SESSION_ID"), "{names}");
}

/// 제출 기록을 board 에 올리지 못하면 라운드가 처음 바이트로 돌아가고 일이 남는다. 다시 내면 커밋은 하나다.
#[test]
fn a_failed_round_push_restores_the_round() {
    let lab = SessionLab::new("cycle-restore");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let round = lab.round("T-0001/01-developer.md");
    let before = std::fs::read(&round).unwrap();
    let lock = lab.board().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("라운드를 board 저장소에 기록하지 못해 되돌렸다"), "{text}");
    assert_eq!(std::fs::read(&round).unwrap(), before);
    assert_eq!(lab.row("developer").work.len(), 1);
    std::fs::remove_file(lock).unwrap();
    lab.shell(&session, "pm session submit").ok();
    assert_eq!(lab.slot_commits().len(), 1);
}

/// 안쪽 저장소의 파일을 고친 제출은 거절한다. 그 파일은 이 저장소의 커밋에 들지 못한다.
#[test]
fn a_nested_repository_file_is_refused() {
    let lab = SessionLab::new("cycle-nested");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    let nested = lab.slot().join("inner");
    write(&nested.join("f.txt"), "처음\n");
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-q", "-m", "inner"]] {
        lab.slots.git(&nested, args);
    }
    lab.edit(&session, &nested.join("f.txt"), "고침\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("inner/f.txt 는 안쪽 저장소(submodule)의 파일이다"), "{text}");
    assert!(lab.slot_commits().is_empty() && lab.row("developer").work.len() == 1);
}

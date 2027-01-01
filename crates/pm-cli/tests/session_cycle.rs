//! 맡기기, 등록, 제출, 받기의 한 바퀴와 그 거절(AT-008).

use crate::session_review::{finish_as_shown, shown_command};
use crate::session_support::{write, SessionLab, BRANCH, CLUSTER, PM_SESSION, SLOT, TASK};
use pm_core::session_rules::{submit_records, MailKind};
use pm_core::worktree_records::OpenedBy;

/// 맡기기부터 받기까지 — 띄우기의 인자, 등록 출력, 커밋, 라운드의 제출 기록, 편지, 세션 행.
#[test]
fn one_cycle_leaves_every_record() {
    let lab = SessionLab::opened("claude", "cycle");
    let pm = lab.pm_session.to_string();
    let out = lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
    assert!(out.starts_with("맡김: developer ← T-0001 (tier: normal, 메시지 1)\n  라운드 .project_manager/board/tickets/rounds/T-0001/01-developer.md\n"), "{out}");
    assert!(out.contains(&format!("  슬롯 {SLOT} (묶음 {CLUSTER})\n  임시 폴더 .project_manager/.local/tmp/T-0001 (묶음을 닫을 때 지운다)\n  세션 새로 띄움 (claude sonnet high)\n결과나 문제는 메시지로 온다.\n")), "{out}");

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
    assert!(joined.contains("  티켓 .project_manager/board/tickets/claimed/T-0001-x.md\n  임시 폴더 .project_manager/.local/tmp/T-0001 (묶음을 닫을 때 지운다)\n  글: 쿠폰 칸을 더한다\n=== .project_manager/board/tickets/rounds/T-0001/01-developer.md\n"), "{joined}");
    let row = lab.row("developer");
    assert_eq!((row.session.as_str(), row.read_to, row.mail_to, row.permission.as_deref()), (session.as_str(), 1, 1, Some("auto")));

    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "쿠폰 칸을 더했다.");
    let submitted = lab.shell(&session, "pm session submit T-0001 '쿠폰 칸'").ok();
    let sha = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    assert!(submitted.starts_with(&format!("시험 시작: 전체\n시험: 전체 통과\n커밋: {} T-0001 쿠폰 칸 (파일 1개)\n제출: T-0001 → pm (메시지 2)\n", &sha[..7])), "{submitted}");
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

/// 설계가 필요한 초안 하나를 `pm session` 이 보인 명령만으로 설계, 설계 리뷰, 구현, 리뷰, 종결까지 끝낸다.
#[test]
fn a_required_design_goes_from_draft_to_the_close() {
    let lab = SessionLab::new("cycle-design");
    lab.cluster(&["T-0001"]);
    lab.ticket("T-0001", "normal", "required");
    let (claimed, draft) = (lab.board().join("tickets/claimed/T-0001-x.md"), lab.board().join("tickets/draft/T-0001-x.md"));
    let text = std::fs::read_to_string(&claimed).unwrap();
    write(&draft, &text.replace("status: claimed", "status: draft").replace(&format!("claimed_by: t@t/{TASK}"), "claimed_by: null").replace("claimed_at: '2026-12-01T00:00:00+00:00'", "claimed_at: null"));
    std::fs::remove_file(&claimed).unwrap();
    std::fs::remove_file(lab.board().join("tickets/claimed/T-0002-x.md")).unwrap();
    lab.commit_board("설계가 필요한 초안");
    lab.open_pm();

    let assigned = |command: &str| {
        lab.shell(PM_SESSION, &shown_command(&lab, command)).ok();
        let session = lab.launched();
        lab.join(&session);
        session
    };
    let architect = assigned("pm session assign architect T-0001");
    let path = lab.round("T-0001/01-architect.md");
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &path, &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    lab.shell(&architect, "pm session submit").ok();
    let reviewer = assigned("pm session assign code-reviewer T-0001 --design");
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    let developer = assigned("pm session assign developer T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/03-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign code-reviewer C-")).ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    lab.write_review(&reviewer, "T-0001/04-code-reviewer.md", &[], &[]);
    lab.submit_review(&reviewer);
    finish_as_shown(&lab, &["T-0001"]);
}

/// 어려운 티켓은 `developer-hard` 와 그 모델로 간다. 글은 표준 입력으로도 준다.
#[test]
fn hard_ticket_goes_to_the_hard_session_and_text_comes_from_stdin() {
    let lab = SessionLab::opened("claude", "cycle-hard");
    let pm = lab.pm_session.to_string();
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
    let lab = SessionLab::opened("claude", "cycle-refuse");
    let pm = lab.pm_session.to_string();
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
    refuse("pm session assign qa T-0001 '글'", "", &["qa"]);
    refuse("pm session assign developer-hard T-0001 '글'", "", &["`pm board edit T-0001 --tier hard`"]);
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
    refuse("pm session assign developer T-0001 '글'", "", &["T-0001 에 설계 라운드가 없다 (design: required). 먼저 맡긴다: `pm session assign architect T-0001 '<글>'`"]);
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
    let lab = SessionLab::opened("claude", "cycle-launch");
    let pm = lab.pm_session.to_string();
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
    let lab = SessionLab::opened("claude", "cycle-join");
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
    let (lab, session) = SessionLab::developing("claude", "cycle-branch");
    let pm = lab.pm_session.to_string();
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
        let lab = SessionLab::opened("claude", tag);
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
    let lab = SessionLab::opened("claude", "cycle-env");
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let names = std::fs::read_to_string(lab.state.join("launch-env")).unwrap();
    assert!(!names.lines().any(|name| name == "CLAUDE_CODE_SESSION_ID"), "{names}");
}

/// 제출 기록을 올리지 못하면 종료 1 이고 라운드는 처음 바이트 그대로이며 일이 남는다. 다시 내면 슬롯의 커밋은 하나다.
#[test]
fn a_failed_round_push_leaves_the_round_and_the_work() {
    let lab = SessionLab::new("cycle-restore");
    let remote = lab.board_remote();
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let round = lab.round("T-0001/01-developer.md");
    let (before, commits, mails) = (std::fs::read(&round).unwrap(), lab.slots.board_commits(), lab.mails().len());
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("board 저장소의 원격에 닿지 못했다. 바뀐 것은 없다") && text.contains("맡은 일은 그대로다"), "{text}");
    assert_eq!((std::fs::read(&round).unwrap(), lab.slots.board_commits(), lab.mails().len()), (before, commits, mails));
    assert_eq!((lab.row("developer").work.len(), lab.slot_commits().len()), (1, 1));
    std::fs::rename(&away, &remote).unwrap();
    lab.shell(&session, "pm session submit").ok();
    assert_eq!(lab.slot_commits().len(), 1);
    let shared = lab.slots.git(&remote, &["show", "main:tickets/rounds/T-0001/01-developer.md"]);
    assert_eq!(submit_records(&shared).len(), 1, "{shared}");
    assert!(lab.row("developer").work.is_empty());
}

/// 라운드를 올리지 못하면 맡기지 않은 것이다. 세션, 일, 편지, 라운드 파일이 없다.
#[test]
fn an_assignment_that_cannot_be_shared_leaves_nothing() {
    let lab = SessionLab::new("cycle-unshared");
    let remote = lab.board_remote();
    let pm = lab.open_pm();
    let commits = lab.slots.board_commits();
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    let text = lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1);
    assert!(text.contains("원격에 닿지 못했다. 바뀐 것은 없다") && text.contains("맡기지 않았다"), "{text}");
    assert!(lab.records().named(TASK, "developer").is_none() && lab.launches().is_empty() && lab.mails().is_empty());
    assert!(!lab.round("T-0001").exists());
    assert_eq!(lab.slots.board_commits(), commits);
    std::fs::rename(&away, &remote).unwrap();
    lab.assigned("developer", "T-0001");
    assert!(lab.slots.git(&remote, &["ls-tree", "-r", "--name-only", "main"]).contains("tickets/rounds/T-0001/01-developer.md"));
}

/// 다른 PC 가 먼저 올린 board 위에도 맡긴다. 같은 티켓에 라운드가 열렸으면 멈추고, 다시 부르면 그 라운드를 이어 쓴다.
#[test]
fn an_assignment_follows_what_another_pc_pushed() {
    let lab = SessionLab::new("cycle-behind");
    let remote = lab.board_remote();
    let pm = lab.open_pm();
    let other = lab.slots.tmp.0.join("other-pc");
    lab.slots.git(&lab.home, &["clone", "-q", "-b", "main", &remote.display().to_string(), &other.display().to_string()]);
    let push = |rel: &str, text: &str| {
        write(&other.join(rel), text);
        for args in [&["pull", "-q", "--rebase", "--autostash"][..], &["add", "-A"], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
            lab.slots.git(&other, args);
        }
    };
    push("note.md", "다른 PC\n");
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    assert!(lab.board().join("note.md").exists());
    push("tickets/rounds/T-0002/01-developer.md", "## 구현 (developer · 2026-12-01)\n");
    let text = lab.shell(&pm, "pm session assign developer T-0002 '글'").exits(1);
    assert!(text.contains("그 사이 T-0002 이 바뀌었다") && text.contains("맡기지 않았다"), "{text}");
    assert_eq!(lab.row("developer").work.len(), 1);
    lab.shell(&pm, "pm session assign developer T-0002 '글'").ok();
    assert_eq!(lab.row("developer").work[1].round.as_deref(), Some("T-0002/01-developer.md"));
    assert!(!lab.round("T-0002/02-developer.md").exists());
    // 제출하는 라운드가 원격의 글과 겹치면 두 글을 모두 남기고 멈춘다. 일은 남는다.
    let session = lab.launches()[0].session.clone();
    lab.join(&session);
    lab.fill_round(&session, "T-0001/01-developer.md", "이 PC 의 글");
    let round = lab.round("T-0001/01-developer.md");
    let ours = std::fs::read_to_string(&round).unwrap();
    push("tickets/rounds/T-0001/01-developer.md", &ours.replace("이 PC 의 글", "다른 PC 의 글"));
    let text = lab.shell(&session, "pm session submit T-0001").exits(1);
    let marked = std::fs::read_to_string(&round).unwrap();
    assert!(text.contains("맡은 일은 그대로다") && marked.contains("이 PC 의 글") && marked.contains("다른 PC 의 글") && marked.contains("<<<<<<<"), "{text}\n{marked}");
    assert!(submit_records(&marked).is_empty() && lab.row("developer").work.len() == 2);
    std::fs::write(&round, &ours).unwrap();
    lab.shell(&session, "pm session submit T-0001").ok();
    assert_eq!(lab.row("developer").work.len(), 1);
}

/// 맡기기와 제출이 원격을 기다리는 동안 `send`, `inbox`, 훅은 막히지 않고, 같은 슬롯의 다른 제출은 커밋까지 간다.
#[test]
fn waiting_for_the_remote_blocks_only_the_records() {
    use pm_infra::fs::{exclusive_file_lock, DEFAULT_LOCK_MODE};
    let lab = SessionLab::new("cycle-waiting");
    lab.ticket("T-0002", "hard", "n/a");
    lab.ticket("T-0003", "hard", "n/a");
    lab.cluster(&["T-0001", "T-0002", "T-0003"]);
    lab.commit_board("셋");
    lab.open_pm();
    let normal = lab.assigned("developer", "T-0001");
    let hard = lab.assigned("developer-hard", "T-0002");
    lab.edit(&normal, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.edit(&hard, &lab.slot().join("a/y.txt"), "칸\n").ok();
    lab.fill_round(&normal, "T-0001/01-developer.md", "한 일");
    lab.fill_round(&hard, "T-0002/01-developer.md", "한 일");
    let home = lab.engine_home();
    let running = exclusive_file_lock(&pm_infra::paths::record_lock_file(&home, true), DEFAULT_LOCK_MODE, || {
        let assigning = lab.spawn_pm(PM_SESSION, &["session", "assign", "developer-hard", "T-0003", "글"]);
        lab.until("맡기기의 잠금", || pm_infra::fs::lock_is_held(&pm_infra::paths::assign_lock_file(&home)).unwrap());
        let first = lab.spawn_pm(&normal, &["session", "submit"]);
        lab.until("첫 커밋", || lab.slot_commits().len() == 1);
        let second = lab.spawn_pm(&hard, &["session", "submit"]);
        lab.until("둘째 커밋", || lab.slot_commits().len() == 2);
        lab.shell(PM_SESSION, "pm session send developer '글'").ok();
        lab.shell(&normal, "pm session inbox").ok();
        lab.edit(&normal, &lab.slot().join("a/z.txt"), "다음\n").ok();
        assert_eq!(lab.row("developer").work.len(), 1, "올리기 전에는 일이 끝나지 않는다");
        Ok::<_, pm_core::exit::PmError>([assigning, first, second])
    })
    .unwrap();
    for child in running {
        let (code, text) = ended(child);
        assert_eq!(code, 0, "{text}");
    }
    assert!(lab.row("developer").work.is_empty());
    let open: Vec<_> = lab.row("developer-hard").work.iter().map(|work| work.ticket.clone().unwrap()).collect();
    assert_eq!(open, ["T-0003"]);
}

/// submodule 로 등록하지 않은 안쪽 저장소는 커밋에 넣지 않는다. 넣으면 다른 곳에서 받을 수 없는 커밋을 가리킨다.
#[test]
fn a_nested_repository_file_is_refused() {
    let (lab, session) = SessionLab::developing("claude", "cycle-nested");
    let nested = lab.slot().join("inner");
    write(&nested.join("f.txt"), "처음\n");
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-q", "-m", "inner"]] {
        lab.slots.git(&nested, args);
    }
    lab.edit(&session, &nested.join("f.txt"), "고침\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("inner/ 는 submodule 로 등록하지 않은 git 저장소라"), "{text}");
    assert!(lab.slot_commits().is_empty() && lab.row("developer").work.len() == 1);
}

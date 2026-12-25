//! 대화를 나눈 세션과 종결 뒤의 정리(AT-014).

use crate::session_review::finish_as_shown;
use crate::session_support::{Launched, SessionLab, CLUSTER, TASK};
use pm_core::session_rules::MailKind;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::clock::SystemClock;
use pm_infra::pool_store::edit_records;
use pm_infra::session_store::{post, NewMail};

const MEMBERS: [&str; 5] = ["T-0001", "T-0002", "T-0003", "T-0004", "T-0005"];

/// T-0001 을 내고 쉬는 `developer` 세션.
fn rested(harness: &str, tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::of(harness, &format!("{tag}-{harness}"));
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    lab.set_status(&session, Some("idle"));
    (lab, session)
}

/// 원래 세션의 번호로 나누고, 이름은 비어 있는 가장 작은 번호이고, 설정이 바뀌었어도 원래의 값으로 뜬다.
#[test]
fn a_fork_takes_the_conversation_and_values() {
    for harness in ["claude", "codex", "opencode"] {
        let (lab, session) = rested(harness, "fork");
        for id in &MEMBERS[2..] {
            lab.ticket(id, "normal", "n/a");
        }
        lab.cluster(&MEMBERS);
        lab.commit_board("티켓 다섯");
        let source = lab.row("developer");
        let conf = lab.home.join(".project_manager/local.conf");
        let changed = std::fs::read_to_string(&conf).unwrap().replace("sonnet", "other").replace("gpt-5.5\n", "other\n").replace("ollama/glm\n", "ollama/other\n");
        std::fs::write(&conf, changed).unwrap();
        let pm = lab.pm_session;
        let out = lab.shell(pm, "pm session assign developer T-0002 '둘째' --fork").ok();
        assert!(out.starts_with("맡김: developer#2 ← T-0002 (tier: normal, 메시지 "), "{out}");
        let values = format!("{harness} {} {}", source.model.as_deref().unwrap(), source.reasoning.as_deref().unwrap());
        assert!(out.contains(&format!("  세션 developer 의 대화를 나눠 띄움 ({values})\n")), "{out}");
        let row = lab.row("developer#2");
        assert_eq!((row.forked_from, row.opened_by, &row.model, &row.permission), (Some(source.id), OpenedBy::Pm, &source.model, &source.permission));
        if harness != "codex" {
            let launched = lab.launches().pop().unwrap();
            assert_eq!((launched.how.as_str(), launched.from.as_str()), ("copy", session.as_str()));
            assert!(launched.line().contains("`pm session join developer#2 --task main`"), "{launched:?}");
        }
        let copied = lab.launched();
        assert_ne!(copied, session);
        assert!(lab.join(&copied).starts_with("developer#2 로 등록했다"));
        assert_eq!(lab.row("developer").session, session, "원래 세션은 그대로다");

        // 원래 세션에 열린 일이 있어도 쉬고 있으면 나눈다.
        lab.shell(pm, "pm session assign developer T-0003 '셋째'").ok();
        lab.shell(&session, "pm session inbox").ok();
        lab.set_status(&session, Some("idle"));
        let out = lab.shell(pm, "pm session assign developer T-0004 '넷째' --fork").ok();
        assert!(out.starts_with("맡김: developer#3 ← T-0004"), "{out}");
        let third = lab.launched();
        lab.join(&third);
        // 번호가 붙은 세션도 이름으로 이어 맡긴다.
        lab.fill_round(&third, "T-0004/01-developer.md", "한 일");
        lab.shell(&third, "pm session submit").ok();
        let out = lab.shell(pm, "pm session assign developer#3 T-0005 '이어서'").ok();
        assert!(out.starts_with("맡김: developer#3 ← T-0005") && out.contains("  세션 이어 씀 ("), "{out}");
        assert_eq!(lab.row("developer#3").forked_from, Some(source.id));
    }
}

/// 어려운 티켓은 `developer-hard` 를 나눈다. 새 대화로 바꾼 세션은 나눈 세션이 아니다.
#[test]
fn hard_tickets_fork_the_hard_session() {
    let lab = SessionLab::new("fork-hard");
    for id in ["T-0001", "T-0002", "T-0003"] {
        lab.ticket(id, "hard", "n/a");
    }
    lab.cluster(&MEMBERS[..3]);
    lab.commit_board("어려운 티켓");
    let pm = lab.open_pm();
    let refused = lab.shell(&pm, "pm session assign developer T-0002 '글' --fork").exits(1);
    assert!(refused.contains("나눌 developer-hard 세션이 없다"), "{refused}");
    let session = lab.assigned("developer", "T-0001");
    lab.set_status(&session, Some("idle"));
    lab.shell(&pm, "pm session assign developer T-0002 '글' --fork").ok();
    let copied = lab.launched();
    lab.join(&copied);
    lab.fill_round(&copied, "T-0002/01-developer.md", "한 일");
    lab.shell(&copied, "pm session submit").ok();
    assert!(lab.shell(&pm, "pm session assign developer-hard#2 T-0003 '글' --new").ok().contains("새 대화로 바꿈"));
    assert_eq!(lab.row("developer-hard#2").forked_from, None);
}

/// 나눌 수 없으면 까닭을 내고 아무것도 쓰지 않는다.
#[test]
fn refused_forks_write_nothing() {
    for harness in ["claude", "opencode"] {
        let (lab, session) = rested(harness, "fork-refuse");
        let refuse = |arguments: &str, hint: &str| {
            let (before, mails) = (lab.slots.leases(), lab.mails().len());
            let text = lab.shell(lab.pm_session, &format!("pm session assign {arguments}")).exits(1);
            assert!(text.contains(hint), "{arguments}\n{text}");
            assert_eq!((lab.slots.leases(), lab.mails().len()), (before, mails), "{arguments}");
            assert!(!lab.round("T-0002").exists(), "{arguments}");
        };
        let fork = "developer T-0002 '글' --fork";
        lab.set_status(&session, Some("busy"));
        refuse(fork, "지금 일하고 있다");
        lab.set_status(&session, Some("waiting"));
        refuse(fork, "사용자를 기다린다");
        lab.set_status(&session, Some("idle"));
        let asked = if harness == "claude" { "agents" } else { "status" };
        lab.fail_harness(asked, Some("깨짐\n"));
        refuse(fork, "상태를 모른다");
        lab.fail_harness(asked, None);
        for other in [" --new", " --harness claude --model x", " --model x"] {
            refuse(&format!("{fork}{other}"), "함께 쓰지 않는다");
        }
        refuse("developer#2 T-0002 '글' --fork", "번호가 없는 developer 세션이다");
        refuse(&format!("code-reviewer {CLUSTER} '글' --fork"), "번호가 없는 developer 세션이다");
        refuse("developer-order T-0002 '글' --fork", "나눌 developer-order 세션이 없다");

        // 하네스가 나누지 못하면 원래 세션은 그대로이고 새 행이 없다.
        let copy = if harness == "claude" { "bg" } else { "fork" };
        lab.fail_harness(copy, Some("나누지 못함\n"));
        let text = lab.shell(lab.pm_session, &format!("pm session assign {fork}")).exits(1);
        assert!(text.contains("developer#2 를 띄우지 못했다") && text.contains("원래 세션은 그대로다"), "{text}");
        assert!(lab.records().named(TASK, "developer#2").is_none());
        assert_eq!(lab.row("developer").session, session);
        lab.fail_harness(copy, None);
        lab.shell(lab.pm_session, &format!("pm session assign {fork}")).ok();
        // 등록하지 않은 세션은 나눌 대화가 없다.
        lab.shell(lab.pm_session, "pm session end developer#2 --force").ok();
        lab.shell(lab.pm_session, "pm session end developer --force").ok();
        lab.shell(lab.pm_session, "pm session assign developer T-0002 '글'").ok();
        let text = lab.shell(lab.pm_session, "pm session assign developer T-0001 '글' --fork").exits(1);
        assert!(text.contains("아직 등록하지 않아"), "{text}");
    }
}

/// agy 의 대화는 나눌 수 없다. 이어서 맡기는 길과 새로 시작하는 길을 보이고 아무것도 쓰지 않는다.
#[test]
fn an_agy_conversation_is_not_forked() {
    let lab = SessionLab::of("agy", "fork-agy");
    lab.open_pm();
    lab.assigned("developer", "T-0001");
    let before = (lab.slots.leases(), lab.mails().len());
    let text = lab.shell(lab.pm_session, "pm session assign developer T-0002 '글' --fork").exits(1);
    assert!(text.contains("agy 세션의 대화는 나눌 수 없다. 이어서 맡기려면 `pm session assign developer T-0002 '<글>'`. 끝에 `--new` 를 붙이면"), "{text}");
    assert_eq!((lab.slots.leases(), lab.mails().len()), before);
    assert!(!lab.round("T-0002").exists());
}

/// 진짜로 뜬 지켜보는 프로세스가 원래 대화의 번호로 나눈다. 도는 턴이 있으면 나누지 않는다.
#[test]
fn a_codex_fork_is_started_by_its_watcher() {
    let mut lab = SessionLab::of("codex", "fork-turn");
    lab.allow_watchers();
    let pm = lab.open_pm();
    let turns = || lab.launches().into_iter().enumerate().filter(|(_, launch)| launch.how != "queue").collect::<Vec<(usize, Launched)>>();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    lab.until("첫 턴", || turns().len() == 1);
    let (at, first) = turns().pop().unwrap();
    lab.join(&first.session);
    let fork = "pm session assign developer T-0002 '글' --fork";
    assert!(lab.shell(&pm, fork).exits(1).contains("지금 일하고 있다"));
    std::fs::write(lab.state.join(format!("turn-{}.end", at + 1)), "0\n\n").unwrap();
    let lock = lab.home.join(format!(".project_manager/.local/sessions/{}.turn.lock", lab.row("developer").id));
    lab.until("턴의 끝", || !pm_infra::fs::lock_is_held(&lock).unwrap());
    lab.shell(&pm, fork).ok();
    lab.until("나눈 턴", || turns().len() == 2);
    let (_, copy) = turns().pop().unwrap();
    assert_eq!((copy.how.as_str(), copy.from.as_str()), ("copy", first.session.as_str()));
    assert!(copy.args.join(" ").contains(&format!("exec fork --json --skip-git-repo-check -m gpt-5.5 {} -", first.session)), "{copy:?}");
}

/// 종결은 그 묶음의 일을 맡았던 나눈 세션만 끝낸다. 끝내지 못해도 종결은 성공이다.
#[test]
fn the_close_ends_the_forks_of_its_cluster() {
    for stuck in [false, true] {
        let (lab, source) = rested("claude", if stuck { "fork-stuck" } else { "fork-close" });
        let pm = lab.pm_session;
        lab.shell(pm, "pm session assign developer T-0002 '둘째' --fork").ok();
        let copied = lab.launched();
        lab.join(&copied);
        lab.fill_round(&copied, "T-0002/01-developer.md", "한 일");
        lab.edit(&copied, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
        lab.shell(&copied, "pm session submit").ok();
        lab.set_status(&copied, Some("idle"));
        let reviewer = lab.assigned_review(CLUSTER);
        for id in ["T-0001", "T-0002"] {
            lab.write_review(&reviewer, &format!("{id}/02-code-reviewer.md"), &[], &[]);
        }
        lab.submit_review(&reviewer);

        // 이 묶음의 일도 맡았으나 다른 묶음의 열린 일이 있는 세션과, 이 묶음의 일을 맡은 적이 없는 세션.
        let first = lab.row("developer").id;
        let home = lab.engine_home();
        edit_records(&home, |records| {
            for (name, session) in [("developer#8", "88880000-0000-4000-8000-000000000008"), ("developer#9", "88880000-0000-4000-8000-000000000009")] {
                let mut row = SessionRow::new(TASK, name, "claude", OpenedBy::Pm, "2026-12-24T00:00:00+09:00".into());
                (row.forked_from, row.session) = (Some(first), session.into());
                records.add_session(row);
            }
            let busy = records.named(TASK, "developer#8").unwrap().id;
            let mail = post(&home, &SystemClock, records, NewMail { kind: MailKind::Assign, from: None, to: busy, tickets: vec!["T-0002".into()], rounds: Vec::new(), text: "글".into() })?;
            records.by_id_mut(busy).unwrap().work.push(Work {
                message: mail.n,
                ticket: Some("T-0077".into()),
                cluster: None,
                doc: None,
                role: "developer".into(),
                module: None,
                covers: Vec::new(),
                slot: Some("work/other_1".into()),
                round: Some("T-0077/01-developer.md".into()),
                approved: None,
                commits: Vec::new(),
                since: "2026-12-24T00:00:00+09:00".into(),
                notice: None,
                extra: Vec::new(),
            });
            Ok(())
        })
        .unwrap();
        let seen = pm_infra::paths::session_seen_file(&home, &copied);
        std::fs::write(&seen, "{\"pct\": 1, \"model\": null, \"permission\": null}").unwrap();

        lab.pm(Some(pm), &["finish", "--cluster", CLUSTER, "--task", TASK, "--dry-run"]);
        assert!(lab.records().named(TASK, "developer#2").is_some(), "미리 보기가 끝냈다");
        if stuck {
            lab.fail_harness("stop", Some("멈추지 못함\n"));
        }
        let out = finish_as_shown(&lab, &["T-0001", "T-0002"]);
        assert_eq!(out.contains("나눈 세션을 끝냄: developer#2"), !stuck, "{out}");
        assert_eq!(out.matches("나눈 세션을 끝내지 못했다: ").count(), usize::from(stuck), "{out}");
        let records = lab.records();
        assert_eq!(records.named(TASK, "developer#2").is_some(), stuck);
        assert_eq!(seen.exists(), stuck);
        for kept in ["developer", "developer#8", "developer#9", "code-reviewer"] {
            assert!(records.named(TASK, kept).is_some(), "{kept} 를 끝냈다");
        }
        assert_eq!(records.named(TASK, "developer").unwrap().session, source);
    }
}

/// 실패한 Codex 세션에 새 글을 보낸 직후는 곧 턴이 도는 때다. 나누지도 넘기지도 않는다. 그 글로 턴을 돌린 뒤에는 나눈다.
#[test]
fn a_codex_session_about_to_retry_is_not_forked() {
    let lab = SessionLab::of("codex", "fork-retry");
    let pm = lab.open_pm();
    lab.assigned("developer", "T-0001");
    let id = lab.row("developer").id;
    std::fs::write(lab.home.join(format!(".project_manager/.local/sessions/{id}.turn")), "{\"running\": false, \"error\": \"종료 1. 한도 초과\"}").unwrap();
    lab.shell(&pm, "pm session send developer '이어서'").ok();
    let before = (lab.slots.leases(), lab.mails().len());
    let fork = "pm session assign developer T-0002 '둘째' --fork";
    lab.pm(None, &["board", "tier", "T-0001", "hard"]).ok();
    for command in [fork, "pm session assign developer T-0001 '글'"] {
        let text = lab.shell(&pm, command).exits(1);
        assert!(text.contains("곧 턴이 시작된다"), "{command}\n{text}");
        assert_eq!((lab.slots.leases(), lab.mails().len()), before, "{command}");
    }
    edit_records(&lab.engine_home(), |records| {
        let row = records.by_id_mut(id).unwrap();
        row.woke_to = row.mail_to;
        Ok(())
    })
    .unwrap();
    lab.shell(&pm, fork).ok();
}

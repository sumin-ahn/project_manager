//! 리뷰 앞의 전체 시험(AT-012). 기다리는 리뷰, 한 번만 도는 시험, 실패의 알림, 거두기, 제출을 거치지 않은 커밋, 완료 조건의 답.
//!
//! 검증 명령은 부를 때마다 저장소 밖의 파일에 한 줄을 더한다. 모듈 문서가 있는 저장소라 제출은 모듈의 시험만 돌린다.

use crate::common::saved::Stage;
use crate::common::ISOLATED_USER_HOME;
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, SLOT, TASK};
use std::path::PathBuf;

const MODULE_TEST: &str = "git --version";

pub struct Rig {
    pub lab: SessionLab,
    developer: String,
    ran: PathBuf,
    pub red: PathBuf,
}

impl Rig {
    /// 티켓 하나를 제출한 홈. 제출은 모듈의 시험만 돌려 전체 시험의 기록이 없다.
    pub fn submitted(tag: &str) -> Rig {
        static STAGE: Stage<()> = Stage::new();
        Rig::staged(&STAGE, tag, || Rig::built(tag))
    }

    pub fn staged(stage: &Stage<()>, tag: &str, build: impl FnOnce() -> Rig) -> Rig {
        Rig::at(SessionLab::staged(stage, "claude", tag, || (build().lab, ())).0)
    }

    fn at(lab: SessionLab) -> Rig {
        let folder = lab.slots.tmp.0.join(ISOLATED_USER_HOME);
        let developer = lab.records().named(TASK, "developer").map(|row| row.session.clone()).unwrap_or_default();
        Rig { lab, developer, ran: folder.join("ran.txt"), red: folder.join("red") }
    }

    fn built(tag: &str) -> Rig {
        let mut rig = Rig::at(SessionLab::new(tag));
        let lab = &rig.lab;
        // 명령은 board 에 커밋되어 사본에서 고칠 수 없으므로, 파일의 자리는 사용자 홈으로 적는다.
        let command = if cfg!(windows) {
            let script = "@echo off\r\necho x>>\"%USERPROFILE%\\ran.txt\"\r\nif exist \"%USERPROFILE%\\red\" exit /b 101\r\nexit /b 0\r\n";
            write(&rig.ran.with_file_name("count.cmd"), script);
            "\"%USERPROFILE%\\count.cmd\""
        } else {
            "echo x>>\"$HOME/ran.txt\"; if test -e \"$HOME/red\"; then exit 101; fi"
        };
        lab.pm(None, &["config", "verify", "shop", &format!("command: {command}")]).ok();
        lab.module("order", &["a/**"], &[], MODULE_TEST);
        lab.cluster(&["T-0001"]);
        lab.commit_board("티켓 하나");
        lab.open_pm();
        rig.developer = lab.assigned("developer", "T-0001");
        rig.submit("쿠폰\n", "T-0001/01-developer.md");
        rig
    }

    fn submit(&self, content: &str, round: &str) {
        self.lab.edit(&self.developer, &self.lab.slot().join("a/x.txt"), content).ok();
        self.lab.fill_round(&self.developer, round, "한 일");
        self.lab.shell(&self.developer, "pm session submit").ok();
    }

    pub fn runs(&self) -> usize {
        std::fs::read_to_string(&self.ran).unwrap_or_default().lines().count()
    }

    fn waiting(&self) -> Option<String> {
        self.lab.records().leases.into_iter().find(|lease| lease.slot == SLOT).unwrap().waiting.into_iter().next().map(|waiting| waiting.name)
    }

    fn assign(&self) -> String {
        self.lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok()
    }

    fn reviewers(&self) -> usize {
        self.lab.launches().iter().filter(|launch| launch.option("--name") == Some("code-reviewer")).count()
    }
}

/// 기록이 없으면 리뷰는 기다리고, 시험이 통과하면 열린다. 같은 내용의 리뷰와 보호 브랜치의 시험은 다시 돌지 않는다.
#[test]
fn a_review_waits_for_the_tests_and_opens() {
    let rig = Rig::submitted("full-wait");
    assert_eq!(rig.runs(), 0);
    let out = rig.assign();
    assert!(out.starts_with(&format!("맡김: code-reviewer ← {CLUSTER} (전체 시험을 먼저 돌린다)\n  시험 `")) && out.contains("통과하면 리뷰를 열고, 실패하면 메시지로 알린다."), "{out}");
    assert_eq!((rig.runs(), rig.reviewers(), rig.waiting().as_deref()), (0, 0, Some("code-reviewer")));
    assert!(!rig.lab.round("T-0001/02-code-reviewer.md").exists());
    // 기다리는 묶음에는 다른 일을 맡기지 못한다.
    let refused = rig.lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").exits(1);
    assert!(refused.contains(&format!("{CLUSTER} 의 리뷰를 맡겨 전체 시험이 도는 중이다. 거두려면 `pm session end code-reviewer --force`")), "{refused}");
    assert!(rig.lab.shell(PM_SESSION, "pm session").ok().contains(&format!("{CLUSTER}. 리뷰 앞의 전체 시험이 도는 중")));
    let listed = rig.lab.shell(PM_SESSION, "pm session list --json").ok();
    assert!(listed.contains("\"waiting\": [{\"slot\": \"work/shop_1\", \"cluster\": \"C-coupon\", \"name\": \"code-reviewer\"") || listed.contains("\"waiting\":[{\"slot\":\"work/shop_1\""), "{listed}");
    assert!(rig.lab.shell(PM_SESSION, "pm session list").ok().contains("전체 시험을 기다리는 리뷰: C-coupon → code-reviewer"));

    rig.lab.watch_tests().ok();
    assert_eq!((rig.runs(), rig.reviewers(), rig.waiting()), (1, 1, None));
    let mails = rig.lab.mails();
    assert!(mails.iter().all(|mail| !mail.text.contains("맡기지 않았다")), "통과는 따로 알리지 않는다: {mails:?}");
    let reviewer = rig.lab.launched();
    let joined = rig.lab.join(&reviewer);
    assert!(joined.contains("  전체 시험: 통과: `") && !joined.contains("제출을 거치지 않은 커밋"), "{joined}");
    // 보호 브랜치 push 훅이 부르는 명령도 같은 기록을 본다.
    let slot = rig.lab.slot().display().to_string();
    rig.lab.pm(None, &["board", "regression", "run", "--cwd", &slot]).ok();
    assert_eq!(rig.runs(), 1);
    rig.lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    rig.lab.submit_review(&reviewer);
    let next = rig.lab.shell(PM_SESSION, "pm session").ok();
    let close = next.lines().find(|line| line.contains("pm finish --cluster")).unwrap_or_else(|| panic!("{next}"));
    assert!(close.contains(" (전체 시험이 돌면 끝날 때까지 기다린다. 지난번 ") && close.ends_with("초. 시험이 길면 이 명령의 시간 한도를 늘린다)"), "{close}");
    let out = rig.assign();
    assert!(out.contains("(티켓 1건, 메시지 "), "기록이 있으면 바로 맡긴다: {out}");
    assert_eq!(rig.runs(), 1);
}

/// 실패하면 리뷰 세션이 뜨지 않고 PM 이 까닭을 받고 깨어난다. 다시 맡겨도 돌지 않고, QA 가 까닭을 적어 통과하면 맡길 수 있다.
#[test]
fn a_failure_wakes_the_pm_and_blocks_the_review() {
    let rig = Rig::submitted("full-red");
    write(&rig.red, "");
    rig.lab.shell(PM_SESSION, "pm session inbox").ok();
    let waiter = rig.lab.waiting(PM_SESSION);
    rig.assign();
    rig.lab.watch_tests().ok();
    assert_eq!((rig.runs(), rig.reviewers(), rig.waiting()), (1, 0, None));
    let (code, woken) = waiter.end();
    assert_eq!(code, 2, "{woken}");
    let mail = rig.lab.mails().pop().unwrap();
    assert!(mail.text.starts_with(&format!("{CLUSTER} 의 리뷰를 맡기지 않았다. 전체 시험이 실패했다: `")) && mail.text.contains("종료 101. 출력 ") && mail.text.contains(&format!("  pm session assign qa {CLUSTER} '<글>'")), "{}", mail.text);
    let refused = rig.lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
    assert!(refused.contains("같은 내용이라 다시 돌리지 않는다."), "{refused}");
    std::fs::remove_file(&rig.red).unwrap();
    let refused = rig.lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
    assert!(refused.contains("실패: `") && rig.runs() == 1, "{refused}");
    // 등록한 세션이 없는 터미널은 사용자의 것이다.
    let slot = rig.lab.slot().display().to_string();
    rig.lab.pm(None, &["board", "regression", "run", "--cwd", &slot, "--after-failure", "디스크가 찼다"]).ok();
    rig.assign();
    let joined = rig.lab.join(&rig.lab.launched());
    assert!(joined.contains("  다시 돌린 까닭: 디스크가 찼다 (") && joined.contains("  전체 시험이 실패한 적: 커밋 ") && joined.contains("커밋할 때의 시험은 통과했다"), "{joined}");
}

/// 거두면 도는 시험이 자손까지 멎고 리뷰는 열리지 않는다. `--force` 가 없으면 거두지 않는다.
#[test]
fn withdrawing_stops_the_running_tests() {
    let rig = Rig::submitted("full-withdraw");
    let folder = rig.lab.slots.tmp.0.clone();
    let (beat, started) = (folder.join("beat.txt"), folder.join("started"));
    let command = if cfg!(windows) {
        let script = folder.join("long.cmd");
        write(&script, &format!("@echo off\r\necho x>\"{}\"\r\n:again\r\necho x>>\"{}\"\r\nping -n 2 127.0.0.1 >nul\r\ngoto again\r\n", started.display(), beat.display()));
        format!("\"{}\"", script.display())
    } else {
        format!("(while :; do echo x >> '{}'; sleep 0.05; done) & touch '{}'; wait", beat.display(), started.display())
    };
    rig.lab.pm(None, &["config", "verify", "shop", &format!("command: {command}")]).ok();
    rig.assign();
    rig.lab.allow_tests();
    let child = rig.lab.pm_command(None, &["session", "watch-tests", SLOT]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    rig.lab.until("시험의 시작", || started.exists());
    assert!(rig.lab.shell(PM_SESSION, "pm session end code-reviewer").exits(1).contains("`pm session end code-reviewer --force`"));
    assert!(rig.lab.shell(PM_SESSION, "pm session end code-reviewer --force").ok().contains(&format!("거둠: {CLUSTER} 의 리뷰를 맡기지 않는다")));
    let ended = child.wait_with_output().unwrap();
    assert_eq!(ended.status.code(), Some(0), "{}", String::from_utf8_lossy(&ended.stderr));
    let count = || std::fs::read_to_string(&beat).unwrap_or_default().lines().count();
    let before = count();
    std::thread::sleep(std::time::Duration::from_millis(if cfg!(windows) { 2_500 } else { 500 }));
    assert_eq!(count(), before, "시험의 자손이 남았다");
    assert_eq!((rig.waiting(), rig.reviewers()), (None, 0));
    assert!(!rig.lab.mails().iter().any(|mail| mail.text.contains("맡기지 않았다")), "PM 이 거둔 것은 알리지 않는다");
}

/// 떼어 낸 채 끝까지 간다.
#[test]
fn the_detached_tests_open_the_review() {
    let rig = Rig::submitted("full-detached");
    rig.lab.allow_tests();
    rig.assign();
    rig.lab.until("리뷰의 띄우기", || rig.reviewers() == 1 && rig.waiting().is_none());
    assert_eq!(rig.runs(), 1);
}

/// 커밋하지 않은 변경이 생겼으면 돌리지 않고 알린다. 원격에 닿지 못해도 줄을 남기지 않는다.
#[test]
fn a_changed_slot_drops_the_waiting_review() {
    let rig = Rig::submitted("full-dirty");
    rig.assign();
    write(&rig.lab.slot().join("stray.txt"), "남은 것\n");
    rig.lab.watch_tests().ok();
    assert_eq!((rig.runs(), rig.waiting()), (0, None));
    assert!(rig.lab.mails().pop().unwrap().text.contains("커밋하지 않은 변경이 있다: stray.txt"));
}

/// 검증하지 않기로 한 저장소는 기다리지 않고, 입력에 시험이 없음을 보인다.
#[test]
fn a_repository_without_tests_is_reviewed_at_once() {
    let rig = Rig::submitted("full-none");
    rig.lab.pm(None, &["config", "verify", "shop", "none"]).ok();
    rig.assign();
    let joined = rig.lab.join(&rig.lab.launched());
    assert!(joined.contains("  전체 시험: 시험 없음: 저장소 shop 은 검증하지 않기로 했다"), "{joined}");
}

/// 리뷰 앞에 손으로 한 커밋은 막지 않고 PM 의 출력, 리뷰의 입력, 리뷰의 제출 기록에 남긴다.
#[test]
fn hand_made_commits_are_shown_to_the_reviewer() {
    let rig = Rig::submitted("full-loose");
    write(&rig.lab.slot().join("a/hand.txt"), "손으로\n");
    rig.lab.slots.git(&rig.lab.slot(), &["add", "-A"]);
    rig.lab.slots.git(&rig.lab.slot(), &["commit", "-q", "-m", "문구 수정"]);
    let sha = rig.lab.slots.git(&rig.lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    let line = format!("  제출을 거치지 않은 커밋: {} 문구 수정 (", &sha[..8]);
    let out = rig.assign();
    assert!(out.contains(&line), "{out}");
    rig.lab.watch_tests().ok();
    let reviewer = rig.lab.launched();
    let joined = rig.lab.join(&reviewer);
    assert!(joined.contains(&line), "{joined}");
    rig.lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    rig.lab.submit_review(&reviewer);
    let round = std::fs::read_to_string(rig.lab.round("T-0001/02-code-reviewer.md")).unwrap();
    let record = pm_core::session_rules::submit_records(&round).pop().unwrap();
    assert_eq!(record.unsubmitted().iter().map(|(sha, _)| sha.as_str()).collect::<Vec<_>>(), [sha.as_str()]);
    assert_eq!((record.head(), record.tests.len(), record.tests[0].1), (Some(sha.as_str()), 1, 0));
}

/// 커밋하기 전에 전체 시험이 실패한 내용을 다시 내면 커밋되지만 리뷰는 막힌다.
#[test]
fn a_content_that_failed_before_is_committed_but_not_reviewed() {
    let rig = Rig::submitted("full-before");
    // 모듈 밖의 파일이라 전체 시험이 돈다.
    write(&rig.red, "");
    rig.lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").ok();
    rig.lab.shell(&rig.developer, "pm session inbox").ok();
    rig.lab.edit(&rig.developer, &rig.lab.slot().join("shared.txt"), "공용\n").ok();
    rig.lab.fill_round(&rig.developer, "T-0001/02-developer.md", "한 일");
    assert!(rig.lab.shell(&rig.developer, "pm session submit").exits(1).contains("시험이 실패해 커밋하지 않았다"));
    std::fs::remove_file(&rig.red).unwrap();
    let out = rig.lab.shell(&rig.developer, "pm session submit").ok();
    assert!(out.contains("앞에서 실패했다. 커밋은 했으나"), "{out}");
    let refused = rig.lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
    assert!(refused.contains("실패: `") && refused.contains("커밋하기 전"), "{refused}");
}

/// 완료 조건은 라운드의 양식으로 옮겨지고, 답이 없으면 제출하지 못한다. 맡긴 뒤 더한 조건도 답해야 한다.
#[test]
fn finish_items_need_an_answer() {
    let rig = Rig::submitted("full-items");
    rig.lab.shell(PM_SESSION, "pm session assign developer T-0001 '더'").ok();
    rig.lab.shell(&rig.developer, "pm session inbox").ok();
    let ticket = rig.lab.board().join("tickets/claimed/T-0001-x.md");
    let text = std::fs::read_to_string(&ticket).unwrap();
    std::fs::write(&ticket, text.replace("- [ ] 구현\n", "- [ ] 구현\n- [ ] 빈 칸의 시험\n- [>] 표 (이월: T-0009)\n")).unwrap();
    let round = "T-0001/02-developer.md";
    assert!(std::fs::read_to_string(rig.lab.round(round)).unwrap().contains("## DoD evidence\n- 구현: <충족 근거>\n"));
    rig.lab.fill_round(&rig.developer, round, "한 일");
    let text = rig.lab.shell(&rig.developer, "pm session submit").exits(1);
    assert!(text.contains(&format!("{round} 의 \"## DoD evidence\" 에 답이 없는 항목이 있다. 다음 줄을 채운다\n  - 빈 칸의 시험: <충족 근거>\n")), "{text}");
    let path = rig.lab.round(round);
    let answered = std::fs::read_to_string(&path).unwrap().replace("- 구현: 했다\n", "- 구현: 했다\n- 빈 칸의 시험: a/x.txt\n");
    rig.lab.edit(&rig.developer, &path, &answered).ok();
    rig.lab.shell(&rig.developer, "pm session submit").ok();
}

/// 전체 시험이 도는 중에 번호를 바꾸어도 시험은 끊기지 않고, 새 번호의 묶음으로 리뷰를 맡긴다.
#[cfg(unix)]
#[test]
fn renumbering_while_the_tests_run_keeps_them() {
    let lab = SessionLab::new("full-rename");
    let folder = lab.slots.tmp.0.clone();
    let (ran, go) = (folder.join("ran"), folder.join("go"));
    // 묶음의 이름이 티켓의 번호인 티켓 하나짜리 묶음이다.
    let ticket = lab.board().join("tickets/claimed/T-0001-x.md");
    write(&ticket, &std::fs::read_to_string(&ticket).unwrap().replace("cluster: C-coupon", "cluster: C-T-0001"));
    let clusters = lab.board().join("tickets/clusters");
    let record = std::fs::read_to_string(clusters.join(format!("{CLUSTER}.md"))).unwrap().replace("id: C-coupon", "id: C-T-0001").replace("- T-0002\n", "");
    write(&clusters.join("C-T-0001.md"), &record);
    write(&clusters.join(format!("{CLUSTER}.md")), &record.replace("T-0001", "T-0002").replace("id: C-T-0002", "id: C-coupon").replace("task/coupon", "task/other"));
    lab.commit_board("티켓 하나짜리 묶음");
    lab.pm(None, &["config", "verify", "shop", &format!("command: echo x>>'{0}'; while [ -e '{0}' ] && [ ! -e '{1}' ]; do sleep 0.02; done", ran.display(), go.display())]).ok();
    lab.module("order", &["a/**"], &[], MODULE_TEST);
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session assign code-reviewer C-T-0001 '전체를 본다'").ok();
    lab.allow_tests();
    let tests = lab.spawn_pm(PM_SESSION, &["session", "watch-tests", SLOT]);
    lab.until("전체 시험", || ran.exists());
    assert_eq!(lab.rename(&["board", "reid", "T-0001=T-0101"]).code, 0);
    write(&go, "");
    let ended = tests.wait_with_output().unwrap();
    assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stderr));
    assert_eq!(std::fs::read_to_string(&ran).unwrap().lines().count(), 1, "한 번만 돌았다");
    let row = lab.row("code-reviewer");
    assert_eq!((row.work[0].ticket.as_deref(), row.work[0].cluster.as_deref()), (Some("T-0101"), Some("C-T-0101")));
    assert!(lab.round("T-0101/02-code-reviewer.md").is_file());
}

//! push 뒤의 CI(AT-017). 저장소에 적은 명령을 떼어 낸 프로세스가 돌리고, 실패와 시간 초과는 PM 을 깨운다. 성공은 릴리즈일 때만 깨운다.

use crate::session_support::{write, SessionLab, Waiting, PM_SESSION, TASK};
use pm_core::session_rules::MailKind;
use pm_core::release_flow_rules::CiState;
use pm_infra::ci_watch::{ci_state, run_ci, start_ci, CiEnd, CI_LIMIT};
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::Out;
use pm_infra::pool_store::{edit_records, Records};
use pm_infra::session_store::{post, NewMail};
use std::path::{Path, PathBuf};
use std::time::Duration;

const COMMIT: &str = "8d64c1b0000000000000000000000000000000ab";
/// 그 커밋과 브랜치의 출력 파일.
fn log_of(branch: &str) -> String {
    format!(".project_manager/.local/ci/shop-8d64c1b-{}.log", &pm_core::sha256::sha256_hex(branch.as_bytes())[..8])
}

struct Rig {
    lab: SessionLab,
    /// CI 명령이 받은 환경과 폴더를 적는 파일.
    seen: PathBuf,
}

impl Rig {
    /// CI 명령이 `rc` 로 끝나는 홈. 메시지를 다 읽은 PM 이 있다.
    fn new(tag: &str, rc: u8) -> Rig {
        let lab = SessionLab::new(tag);
        let rig = Rig { seen: lab.slots.tmp.0.join("seen.txt"), lab };
        rig.command(rc);
        rig.lab.open_pm();
        rig.lab.shell(PM_SESSION, "pm session inbox").ok();
        rig
    }

    fn command(&self, rc: u8) {
        let seen = self.seen.display();
        let command = if cfg!(windows) {
            let script = self.lab.slots.tmp.0.join("ci.cmd");
            write(&script, &format!("@echo off\r\necho %PM_CI_COMMIT% %PM_CI_BRANCH%>\"{seen}\"\r\ncd>>\"{seen}\"\r\necho ci-output\r\nexit /b {rc}\r\n"));
            format!("\"{}\"", script.display())
        } else {
            format!("echo \"$PM_CI_COMMIT $PM_CI_BRANCH\" > '{seen}'; pwd -P >> '{seen}'; echo ci-output; exit {rc}")
        };
        self.lab.pm(None, &["config", "verify", "shop", "--ci", &command]).ok();
    }

    fn watch(&self, extra: &[&str]) {
        self.lab.pm(None, &[&["session", "watch-ci", TASK, "shop", COMMIT, "task/v2.0.0"][..], extra].concat()).ok();
    }

    fn last_mail(&self) -> String {
        self.lab.mails().pop().unwrap().text
    }

    fn log(&self, branch: &str) -> PathBuf {
        self.lab.home.join(log_of(branch))
    }

    fn with_ctx<R>(&self, body: impl FnOnce(&Ctx) -> R) -> R {
        let command = self.lab.command("pm", None);
        // Windows 가 프로세스를 띄우는 데 쓰는 변수는 시험이 바꾸지 않아 명령에 적혀 있지 않다.
        let system = ["SystemRoot", "ComSpec", "PATHEXT"].into_iter().filter_map(|name| Some((name.into(), std::env::var_os(name)?)));
        let env = Env::from_pairs(command.get_envs().filter_map(|(name, value)| Some((name.to_os_string(), value?.to_os_string()))).chain(system));
        let git = RealGit::new(&env).unwrap();
        let out = Out::plain();
        body(&Ctx { home: self.lab.engine_home(), cwd: &self.lab.home, env: &env, git: &git, out: &out, clock: &SystemClock })
    }

    /// 기다리던 훅이 깨어난 글. PM 은 메시지를 다 읽는다.
    fn woken(&self, waiter: Waiting) -> String {
        let (code, text) = waiter.end();
        assert_eq!(code, 2, "{text}");
        self.lab.shell(PM_SESSION, "pm session inbox").ok();
        text
    }
}

/// 실패는 PM 을 깨우고 출력 파일을 남긴다. 명령은 공용 저장소에서 커밋과 브랜치를 받아 돈다.
#[test]
fn a_failure_wakes_the_pm() {
    let rig = Rig::new("ci-red", 1);
    let waiter = rig.lab.waiting(PM_SESSION);
    rig.watch(&[]);
    rig.woken(waiter);
    let mail = rig.last_mail();
    assert!(mail.starts_with("CI 실패: shop task/v2.0.0 8d64c1b") && mail.contains(&format!("` 종료 1. 출력 {}", log_of("task/v2.0.0"))), "{mail}");
    assert!(std::fs::read_to_string(rig.log("task/v2.0.0")).unwrap().contains("ci-output"));
    let seen = std::fs::read_to_string(&rig.seen).unwrap();
    let mut lines = seen.lines();
    assert_eq!(lines.next().unwrap().trim(), format!("{COMMIT} task/v2.0.0"));
    assert!(Path::new(lines.next().unwrap().trim()).ends_with(".repos/shop.git"), "{seen}");
}

/// 성공은 메시지로만 남고 깨우지 않는다. 릴리즈의 성공은 깨운다. 출력 파일은 남지 않는다.
#[test]
fn a_success_wakes_the_pm_only_for_a_release() {
    let rig = Rig::new("ci-green", 0);
    let waiter = rig.lab.waiting(PM_SESSION);
    rig.watch(&[]);
    assert!(rig.last_mail().starts_with("CI 통과: shop task/v2.0.0 8d64c1b"));
    assert!(!rig.log("task/v2.0.0").exists());
    let pm = rig.lab.row("pm");
    assert!(pm.mail_to > pm.read_to && pm.mail_to <= pm.woke_to, "편지는 와 있고 깨울 것은 없다: {pm:?}");
    // 앞의 성공이 깨웠으면 훅은 그 편지로 끝났을 것이다.
    rig.watch(&["--release"]);
    let text = rig.woken(waiter);
    assert!(text.contains(&format!("메시지 {}", rig.lab.mails().last().unwrap().n)), "{text}");

    // 아직 깨우지 않은 다른 편지가 있으면 성공의 편지가 그 깨우기를 없애지 않는다.
    let pm = rig.lab.row("pm");
    rig.with_ctx(|ctx| {
        let mail = |records: &mut Records| post(&ctx.home, ctx.clock, records, NewMail { kind: MailKind::Notice, from: None, to: pm.id, tickets: Vec::new(), rounds: Vec::new(), text: "먼저 온 글".into() });
        edit_records(&ctx.home, mail).unwrap();
    });
    rig.watch(&[]);
    rig.woken(rig.lab.stop_hook(PM_SESSION));
}

/// 명령이 없으면 띄우지 않는다. 있으면 떼어 낸 프로세스가 돌려 알린다. PM 이 없는 task 의 결과는 출력 파일로만 남는다.
#[test]
fn start_ci_launches_a_detached_watcher() {
    let rig = Rig::new("ci-start", 1);
    let program = PathBuf::from(rig.lab.pm_command(None, &[]).get_program());
    let start = |repo: &str| rig.with_ctx(|ctx| start_ci(ctx, TASK, repo, COMMIT, "main", false, &program).unwrap());
    assert!(!start("ghost"));
    let before = rig.lab.mails().len();
    assert!(start("shop"));
    rig.lab.until("CI 의 편지", || rig.lab.mails().len() > before);
    assert!(rig.last_mail().starts_with("CI 실패: shop main 8d64c1b"));
    rig.lab.pm(None, &["session", "watch-ci", "other", "shop", COMMIT, "main"]).ok();
    assert_eq!(rig.lab.mails().len(), before + 1);
    assert!(rig.log("main").is_file());
    rig.lab.pm(None, &["config", "verify", "shop", "--ci", "none"]).ok();
    assert!(!start("shop"));
}

/// 한도가 지나면 끊고 시간 초과다. 부른 쪽이 멈추면 결과가 없다. 실제 한도는 여섯 시간이다.
#[test]
fn a_command_that_never_ends_times_out() {
    let rig = Rig::new("ci-slow", 0);
    assert_eq!(CI_LIMIT, Duration::from_secs(21_600));
    let command = if cfg!(windows) { "ping -n 600 127.0.0.1" } else { "sleep 600" };
    rig.lab.pm(None, &["config", "verify", "shop", "--ci", command]).ok();
    rig.with_ctx(|ctx| {
        let (end, log) = run_ci(ctx, "shop", COMMIT, "main", Duration::ZERO, &|| false).unwrap();
        assert!(end == CiEnd::TimedOut && log.is_file());
        assert_eq!(run_ci(ctx, "shop", COMMIT, "main", CI_LIMIT, &|| true).unwrap().0, CiEnd::Stopped);
    });
}

/// 같은 커밋과 브랜치는 한 프로세스만 본다. 이미 보고 있으면 새것은 명령을 돌리지 않고 편지도 남기지 않은 채 0 으로 끝나고, 물음의 답은 도는 중이다. 같은 커밋의
/// 태그는 따로 본다.
#[test]
fn one_watcher_for_each_commit_and_branch() {
    let rig = Rig::new("ci-one", 0);
    let mails = rig.lab.mails().len();
    let lock = rig.log("task/v2.0.0").with_extension("lock");
    write(&lock, "");
    let held = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
    held.lock().unwrap();
    rig.watch(&["--release"]);
    let ask = |branch: &str| rig.with_ctx(|ctx| ci_state(ctx, "shop", COMMIT, branch, &|| false).unwrap());
    assert_eq!(ask("task/v2.0.0"), CiState::Running);
    assert_eq!((rig.lab.mails().len(), rig.seen.exists()), (mails, false));
    assert_eq!(ask("v2.0.0"), CiState::Passed);
    assert!(std::fs::read_to_string(&rig.seen).unwrap().starts_with(&format!("{COMMIT} v2.0.0")));
    drop(held);
    // 다른 시험이 띄우는 중인 자식이 잠깐 물려받아 쥘 수 있다.
    rig.lab.until("풀린 잠금", || ask("task/v2.0.0") == CiState::Passed);
    rig.command(3);
    assert_eq!(ask("task/v2.0.0"), CiState::Failed(log_of("task/v2.0.0")));
    rig.lab.pm(None, &["config", "verify", "shop", "--ci", "none"]).ok();
    assert_eq!(ask("task/v2.0.0"), CiState::NoCommand);
}

/// CI 를 기다리는 동안 task 의 이름을 바꾸어도 그 PM 이 결과를 받는다.
#[test]
fn a_renamed_task_still_gets_the_result() {
    let rig = Rig::new("ci-rename", 1);
    assert_eq!(rig.lab.rename(&["config", "task", "rename", TASK, "coupon"]).code, 0);
    rig.watch(&[]);
    assert!(rig.last_mail().starts_with("CI 실패: shop task/v2.0.0"), "{}", rig.last_mail());
}

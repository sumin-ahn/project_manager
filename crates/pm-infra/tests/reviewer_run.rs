//! 추가 리뷰어 실행의 실제 프로세스 시험 — 가짜 하네스 실행 파일(Unix `sh` 스크립트, Windows `.cmd`)을 PATH 앞에 두고 제품 실행기
//! (`RealLaunchers`)로 `run_review` 를 돌린다. 설계 표 6-6 의 1~11·15·16 행(정상 세 하네스, rc ≠ 0, quota 출력, 빈·JSON 아닌 출력,
//! 무진행, 손자가 출력을 쥔 무진행, 벽시계, 첫 이벤트 멈춤, 실행 파일 없음, 실행 권한 없음, 네 종류 밖 기동 실패, 준비 설정 실패 둘)을
//! 보고, 끝난 뒤 시험이 띄운 프로세스와 opencode 전달 폴더가 남지 않았는지 본다.
//!
//! 시간 값은 1~3초로 짧게 잡는다. 한도가 가짜의 일(출력, pid)과 겨루는 시험은 빠른 시계(실제 1초 = 10 초)를 가짜가 준비 표지를 만든
//! 때부터 흐르게 하고(띄울 때마다 다시 멈춘다, `ready_gate`), 가짜는 느리게 떠서 결과가 기동 시간과 무관함을 본다. 손자는 가짜
//! 하네스가 적은 pid 로만 찾고, 시험이 실패해도 그 pid 만 끊는다. 실제 하네스(claude, codex, opencode)는 띄우지 않는다.

use crate::ready_gate::{CountingFactory, ReadyClock, SLOW_START_UNIX, SLOW_START_WINDOWS};
use pm_infra::clock::SystemClock as WallClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::harness::delegate_run::{LauncherFactory, RealLaunchers, Runtime};
use pm_infra::harness::reviewer_run::{reviewer_settings, ReviewerSettings};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::{MonotonicClock, SystemClock};
use pm_infra::raw_output::raw_records;
use pm_infra::reviewer_run::{run_review, ReviewOutcome, ReviewRequest, ReviewRunError};
use pm_infra::reviewer_target::{resolve_reviewer_target, ReviewerTarget};
use pm_pycompat::pyjson::JValue;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
/// 무진행·벽시계 시험의 상한(초).
const SHORT_SECONDS: u64 = 2;
/// 표지 시계의 배수(실제 1초 = 10 초).
const FAST: f64 = 10.0;
/// 시간 초과 시험이 넘지 않아야 할 실제 시간(느린 VM 여유 포함).
const TIMEOUT_CEILING: Duration = Duration::from_secs(40);
const PASS_REPLY: &str = "판정: 통과\\n\\n**must-fix**:\\n- 없음\\n";
const CODEX_WIRE: &str = "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"판정: 통과\\n\\n**must-fix**:\\n- 없음\\n\"}}";
const CLAUDE_WIRE: &str = "{\"type\":\"result\",\"result\":\"판정: 통과\\n\\n**must-fix**:\\n- 없음\\n\"}";
const OPENCODE_WIRE: &str = "{\"type\":\"text\",\"sessionID\":\"ses-1\",\"part\":{\"type\":\"text\",\"text\":\"판정: 통과\\n\\n**must-fix**:\\n- 없음\\n\"}}";

/// 시험 작업 폴더. 끝날 때(실패 포함) 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let started = Instant::now();
        loop {
            match std::fs::remove_dir_all(&self.0) {
                Err(_) if cfg!(windows) && started.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(100)),
                other => {
                    if !std::thread::panicking() {
                        other.unwrap();
                    }
                    break;
                }
            }
        }
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

fn work(tag: &str) -> Scratch {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reviewer-run-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 시험이 띄운 하네스·손자 pid. 끝날 때 살아 있으면 끊는다.
#[cfg(unix)]
#[derive(Default)]
struct Leftovers(Vec<u32>);

#[cfg(unix)]
impl Leftovers {
    fn read_all(&mut self, file: &Path) -> Vec<u32> {
        let pids: Vec<u32> = std::fs::read_to_string(file).unwrap_or_default().lines().filter_map(|line| line.trim().parse().ok()).collect();
        self.0.extend(&pids);
        pids
    }
}

#[cfg(unix)]
impl Drop for Leftovers {
    fn drop(&mut self) {
        for pid in &self.0 {
            if alive(*pid) {
                let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
            }
        }
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[cfg(unix)]
fn wait_dead(pid: u32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// 임시 PM 홈, 가짜 하네스 폴더, 리뷰 작업 폴더.
struct Home {
    dir: Scratch,
    root: PathBuf,
    bin: PathBuf,
    cwd: PathBuf,
    raw: PathBuf,
    pids: PathBuf,
    env: Env,
    out: Out,
}

impl Home {
    fn new(tag: &str, knobs: &[(&str, &str)]) -> Home {
        let dir = work(tag);
        let root = dir.join("home");
        let bin = dir.join("bin");
        let cwd = dir.join("repo");
        for path in [root.join(".project_manager/.local"), bin.clone(), cwd.clone(), dir.join("user"), dir.join("tmp")] {
            std::fs::create_dir_all(&path).unwrap();
        }
        let env = child_parent_env(&dir, &bin, knobs);
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(std::io::sink())), sink(Box::new(std::io::sink())));
        let raw = dir.join("raw");
        let pids = dir.join("pids");
        Home { dir, root, bin, cwd, raw, pids, env, out }
    }

    /// 가짜 하네스 `name` — Unix 는 `sh`, Windows 는 `.cmd`.
    fn harness(&self, name: &str, unix: &str, windows: &str) {
        if cfg!(windows) {
            std::fs::write(self.bin.join(format!("{name}.cmd")), format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n"))).unwrap();
        } else {
            let path = self.bin.join(name);
            crate::fake_exec::write_executable(&path, format!("#!/bin/sh\n{unix}\n"));
        }
    }

    /// 표준 입력을 다 읽고 `stdout`·`stderr` 를 내고 `rc` 로 끝나는 가짜 하네스.
    fn replying(&self, name: &str, stdout: &str, stderr: &str, rc: i32) {
        let unix = format!("cat > /dev/null\ncat <<'OUT'\n{stdout}\nOUT\nprintf '%s' '{stderr}' >&2\nexit {rc}");
        // cmd.exe 의 `echo` 는 줄마다 CRLF 를 낸다. stderr 줄은 앞에 둔 `>&2` 로 보낸다(뒤에 두면 앞 공백이 글에 붙는다).
        let windows: String = stdout.lines().map(|line| format!("echo {line}\n")).collect::<String>()
            + &stderr.lines().map(|line| format!(">&2 echo {line}\n")).collect::<String>()
            + &format!("exit /b {rc}");
        let unix = if stdout.is_empty() { unix.replace("cat <<'OUT'\n\nOUT\n", "") } else { unix };
        self.harness(name, &unix, &windows);
    }

    fn settings(&self, target: &ReviewerTarget, timeout: Option<u64>, idle: Option<f64>) -> ReviewerSettings {
        reviewer_settings(&self.env, &[], target, timeout, idle).unwrap()
    }

    fn review(&self, target: &ReviewerTarget, settings: &ReviewerSettings) -> Result<ReviewOutcome, ReviewRunError> {
        let pathext = std::env::var("PATHEXT").ok();
        let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &self.root, clock: Arc::new(SystemClock) };
        self.review_on(target, settings, &launchers, &SystemClock)
    }

    /// 표지 시계(`dir/ready`, 빠른 시계). 띄울 때마다 표지 한 줄을 기다린다.
    fn ready_clock(&self) -> Arc<ReadyClock> {
        ReadyClock::counted(&self.dir.join("ready"), FAST)
    }

    /// `review` 를 표지 시계로 돈다. 끝에 띄운 수만큼 표지가 생겼는지 본다.
    fn timed_review(&self, target: &ReviewerTarget, settings: &ReviewerSettings, ready: &Arc<ReadyClock>) -> Result<ReviewOutcome, ReviewRunError> {
        let pathext = std::env::var("PATHEXT").ok();
        let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &self.root, clock: Arc::clone(ready) as Arc<dyn MonotonicClock> };
        let outcome = self.review_on(target, settings, &CountingFactory::new(ready, &launchers), ready.as_ref());
        ready.assert_marked();
        outcome
    }

    fn review_on(
        &self,
        target: &ReviewerTarget,
        settings: &ReviewerSettings,
        launchers: &dyn LauncherFactory,
        clock: &dyn MonotonicClock,
    ) -> Result<ReviewOutcome, ReviewRunError> {
        let git = RealGit::new(&self.env).unwrap();
        let home = pm_infra::paths::home_at(&self.root, None, None).unwrap();
        let ctx = Ctx { home, cwd: &self.root, env: &self.env, git: &git, out: &self.out, clock: &WallClock };
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers, clock, interrupt: None, log: &mut log };
        let req = ReviewRequest {
            target,
            settings,
            prompt: "리뷰 프롬프트",
            cwd: &self.cwd,
            pm_home: &self.root,
            output_dir: Some(&self.raw),
            local_conf_path: None,
            resolved_profile: None,
        };
        run_review(&ctx, &req, &mut rt, &mut || {})
    }

    fn rc(&self) -> Option<i128> {
        raw_records(&self.raw.join("raw_outputs.json"), false, true).unwrap()[0].get("rc").and_then(JValue::as_int)
    }

    /// 띄운 pid 가 모두 끝났고 전달 폴더가 남지 않았다.
    fn assert_clean(&self) -> usize {
        assert!(!self.cwd.join(".project_manager").exists(), "전달 폴더가 남았다");
        #[cfg(unix)]
        {
            let mut leftovers = Leftovers::default();
            let pids = leftovers.read_all(&self.pids);
            for pid in &pids {
                assert!(wait_dead(*pid), "프로세스 {pid} 가 남았다");
            }
            pids.len()
        }
        #[cfg(not(unix))]
        0
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// 이 시험 부모 환경 — 가짜 하네스 폴더를 PATH 맨 앞에 둔다. git 은 격리한 설정 파일만 읽는다. Windows 는 cmd.exe 가 요구하는 키를
/// 이 프로세스 환경에서 가져온다.
fn child_parent_env(dir: &Path, bin: &Path, knobs: &[(&str, &str)]) -> Env {
    // 시험 git 설정은 홈(`dir/user`)의 `.gitconfig` 다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    let user_home = dir.join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::write(user_home.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@t\n").unwrap();
    let mut pairs: Vec<(OsString, OsString)> = Vec::new();
    if cfg!(windows) {
        for (name, value) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if !upper.starts_with("GIT_") && !upper.starts_with("PM_") && !["PATH", "HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str()) {
                pairs.push((name, value));
            }
        }
        let joined = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        pairs.push(("PATH".into(), joined));
    } else {
        pairs.push(("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()).into()));
        pairs.push(("LANG".into(), "C.UTF-8".into()));
        pairs.push(("TMPDIR".into(), dir.join("tmp").into_os_string()));
    }
    pairs.push(("HOME".into(), user_home.into_os_string()));
    pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
    pairs.extend(knobs.iter().map(|(name, value)| (OsString::from(name), OsString::from(value))));
    Env::from_pairs(pairs)
}

fn target(harness: &str) -> ReviewerTarget {
    resolve_reviewer_target(&[
        ("additional_reviewer.harness".to_string(), harness.to_string()),
        ("additional_reviewer.model".to_string(), "m".to_string()),
    ])
    .unwrap()
}

/// 1행 — 세 하네스 정상: 통과, 자식 있었음, rc 0 마감, 전달 폴더 없음.
#[test]
fn normal_runs_for_the_three_harnesses() {
    for (harness, wire) in [("codex", CODEX_WIRE), ("claude", CLAUDE_WIRE), ("opencode", OPENCODE_WIRE)] {
        let home = Home::new(harness, &[]);
        home.replying(harness, wire, "", 0);
        let resolved = target(harness);
        let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
        assert!(outcome.all_pass() && outcome.started, "{harness}: {outcome:?}");
        assert_eq!(outcome.answer, PASS_REPLY.replace("\\n", "\n"));
        assert_eq!((home.rc(), outcome.transport_residue.clone()), (Some(0), None));
        home.assert_clean();
    }
}

/// 2·3행 — rc 2(표시 글은 `\n[stderr]\nboom\n`), quota 출력과 rc 1. 둘 다 실패이되 자식 있었음.
#[test]
fn nonzero_exit_and_quota_output() {
    let home = Home::new("rc2", &[]);
    home.replying("codex", "", "boom\n", 2);
    let resolved = target("codex");
    let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
    // 제품은 자식 출력의 줄 끝을 그대로 둔다. Windows 가짜 하네스(`echo`)는 CRLF 를 낸다.
    let log_line = if cfg!(windows) { "boom\r\n" } else { "boom\n" };
    assert_eq!((outcome.failed(), outcome.started, outcome.output.as_str()), (true, true, format!("\n[stderr]\n{log_line}").as_str()));
    assert_eq!(home.rc(), Some(2));
    let home = Home::new("quota", &[]);
    home.replying("codex", "{\"type\":\"error\",\"message\":\"quota exceeded\"}", "", 1);
    let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
    assert!(outcome.failed() && outcome.started && !outcome.reply_extraction_failed);
    assert_eq!(home.rc(), Some(1));
}

/// 4행 — 빈 출력과 JSON 아닌 출력(rc 0): 회신을 뽑지 못해 실패, rc 0 마감.
#[test]
fn empty_and_garbage_output_fail_reply_extraction() {
    for (tag, stdout) in [("empty", ""), ("garbage", "not json at all\n판정: 통과")] {
        let home = Home::new(tag, &[]);
        home.replying("codex", stdout, "", 0);
        let resolved = target("codex");
        let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
        assert!(outcome.reply_extraction_failed && outcome.failed() && outcome.started, "{tag}");
        assert_eq!((outcome.answer.as_str(), home.rc()), ("", Some(0)));
    }
}

/// 5행 — 무진행(2초): 진단과 부분 출력, rc 1, 하네스 끝남.
#[test]
fn idle_harness_is_killed_with_partial_output() {
    let home = Home::new("idle", &[]);
    let ready = home.ready_clock();
    home.harness(
        "codex",
        &format!(
            "{SLOW_START_UNIX}\necho $$ >> '{}'\ncat > /dev/null\nprintf '%s\\n' 'REVIEW SO FAR'\n{}\nexec sleep 30",
            home.pids.display(),
            ready.mark_unix()
        ),
        &format!("{SLOW_START_WINDOWS}\necho REVIEW SO FAR\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let resolved = target("codex");
    let started = Instant::now();
    let outcome = home.timed_review(&resolved, &home.settings(&resolved, None, Some(SHORT_SECONDS as f64)), &ready).unwrap();
    assert!(started.elapsed() < TIMEOUT_CEILING, "{:?}", started.elapsed());
    assert!(outcome.output.starts_with(&format!("[리뷰어 타임아웃 — 무진행 임계 {SHORT_SECONDS}초 넘음 · 실측 침묵 ")), "{}", outcome.output);
    assert!(outcome.output.contains("REVIEW SO FAR") && outcome.started && outcome.failed());
    assert_eq!(home.rc(), Some(1));
    assert_eq!(home.assert_clean(), if cfg!(unix) { 1 } else { 0 });
}

/// 6행 — 하네스는 끝났지만 손자가 출력을 쥐면 무진행으로 끊고 손자도 남지 않는다.
#[cfg(unix)]
#[test]
fn grandchild_holding_the_output_is_cut_and_removed() {
    let home = Home::new("grandchild", &[]);
    let ready = home.ready_clock();
    home.harness(
        "codex",
        &format!(
            "{SLOW_START_UNIX}\ncat > /dev/null\nsleep 30 &\necho $! >> '{}'\nprintf '%s\\n' '{CODEX_WIRE}'\n{}\nexit 0",
            home.pids.display(),
            ready.mark_unix()
        ),
        "",
    );
    let resolved = target("codex");
    let outcome = home.timed_review(&resolved, &home.settings(&resolved, None, Some(SHORT_SECONDS as f64)), &ready).unwrap();
    assert!(outcome.output.starts_with("[리뷰어 타임아웃 — 무진행 임계"), "{}", outcome.output);
    assert_eq!(home.assert_clean(), 1);
}

/// 7행 — 벽시계(2초): 벽시계 진단, rc 1.
#[test]
fn wall_clock_backstop_is_labelled_apart() {
    let home = Home::new("wall", &[]);
    home.harness(
        "codex",
        &format!("echo $$ >> '{}'\ncat > /dev/null\nwhile :; do printf '%s\\n' '{{\"type\":\"tick\"}}'; sleep 0.2; done", home.pids.display()),
        "ping -n 30 127.0.0.1 >nul",
    );
    let resolved = target("codex");
    let settings = ReviewerSettings { idle_timeout: None, ..home.settings(&resolved, Some(SHORT_SECONDS), None) };
    let outcome = home.review(&resolved, &settings).unwrap();
    assert!(outcome.output.starts_with(&format!("[리뷰어 타임아웃 — 벽시계 백스톱 {SHORT_SECONDS}초 초과 · 중단 시 실측 침묵 ")), "{}", outcome.output);
    assert_eq!(home.rc(), Some(1));
    home.assert_clean();
}

/// 8행 — opencode 첫 이벤트 창 1초·재시도 1: 두 번 띄우고 실행 오류, 침묵 없음, 전달 폴더 없음. 표지 시계는 띄울 때마다 다시 멈춰
/// 두 시도 모두 pid 를 적은 뒤에 첫 이벤트 창이 시작된다.
#[cfg(unix)]
#[test]
fn opencode_first_event_stall_retries_then_fails() {
    let home = Home::new("stall", &[("PM_OC_FIRST_EVENT_TIMEOUT", "1"), ("PM_OC_STALL_RETRIES", "1")]);
    let ready = home.ready_clock();
    home.harness("opencode", &format!("{SLOW_START_UNIX}\necho $$ >> '{}'\n{}\nexec sleep 30", home.pids.display(), ready.mark_unix()), "");
    let resolved = target("opencode");
    let outcome = home.timed_review(&resolved, &home.settings(&resolved, None, None), &ready).unwrap();
    assert!(outcome.output.starts_with("[리뷰어 실행 오류: startup stall 이 2회 연속 발생"), "{}", outcome.output);
    assert!(outcome.started);
    let row = raw_records(&home.raw.join("raw_outputs.json"), false, true).unwrap().remove(0);
    assert_eq!(row.get("silence_sec"), Some(&JValue::Null));
    assert_eq!(home.assert_clean(), 2);
}

/// 9·10행 — 실행 파일 없음, PATH 의 실행 권한 없는 파일: 자식 없음, rc 127, 해소 실패 글.
#[test]
fn missing_or_non_executable_harness_is_not_started() {
    for tag in ["not_found", "permission"] {
        let home = Home::new(tag, &[]);
        if tag == "permission" {
            std::fs::write(home.bin.join("codex"), "#!/bin/sh\nexit 0\n").unwrap();
            set_mode(&home.bin.join("codex"), 0o644);
        }
        let resolved = target("codex");
        let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
        assert!(!outcome.started && outcome.failed(), "{tag}");
        assert!(outcome.output.starts_with("[리뷰어 실행 파일 해소 실패: 'codex' 로 자식을 띄우지 못했습니다"), "{tag}: {}", outcome.output);
        assert_eq!(home.rc(), Some(127));
    }
}

/// 11행 — 실행 권한이 있는 ELF 아닌 파일(Python 은 ENOEXEC). Linux 의 Rust 실행기(R4-05, glibc `execvp`)는 이 파일을 `/bin/sh` 로 다시
/// 돌려 자식이 뜬다 — Python 과 다른 R4-05 동작이라 보고했고, 이 시험은 지금 동작(자식 있었음, sh 의 rc 127, sh 진단이 log 칸)을 고정한다.
/// D10 의 126 글 갈래는 가짜 실행기 단위 시험(`harness::reviewer_run::tests::launch_failures_have_no_child`)이 덮는다.
#[cfg(target_os = "linux")]
#[test]
fn exec_format_file_is_run_by_the_shell_on_linux() {
    let home = Home::new("enoexec", &[]);
    crate::fake_exec::write_executable(&home.bin.join("codex"), b"\x7fELF\x01");
    let resolved = target("codex");
    let outcome = home.review(&resolved, &home.settings(&resolved, None, None)).unwrap();
    assert!(outcome.started && outcome.failed(), "{}", outcome.output);
    assert!(outcome.log.contains("not found"), "{}", outcome.log);
    assert_eq!(home.rc(), Some(127));
}

/// 15·16행 — 준비 설정 실패(무진행 0.4, opencode 첫 이벤트 환경 값 깨짐)는 raw 앞 엔진 오류이고 아무것도 남기지 않는다(D8, D9).
#[test]
fn broken_preparation_settings_stop_before_raw() {
    let home = Home::new("settings", &[("PM_OC_FIRST_EVENT_TIMEOUT", "soon")]);
    let error = reviewer_settings(&home.env, &[], &target("codex"), None, Some(0.4)).unwrap_err();
    assert_eq!(error.detail, "idle_timeout=0.4: 유한한 정수 초(최소 1) 필요");
    let error = reviewer_settings(&home.env, &[], &target("opencode"), None, None).unwrap_err();
    assert!(error.detail.starts_with("PM_OC_FIRST_EVENT_TIMEOUT"), "{}", error.detail);
    assert!(!home.raw.exists());
    let _ = &home.dir;
}

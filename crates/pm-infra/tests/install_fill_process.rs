//! 자동 채우기·모델 목록 조회·실행 파일 찾기의 실제 프로세스 시험 — 가짜 하네스 스크립트(Unix `sh`, Windows `.cmd`)만 띄운다.
//!
//! 실제 하네스(claude, codex, opencode)는 띄우지 않는다: 가짜 하네스를 띄우는 사례의 자식 PATH 는 가짜 폴더와 시스템 폴더(Unix
//! `/usr/bin:/bin`, Windows `System32`, 가짜 스크립트가 쓰는 `sh`·`cat`·`ping` 자리)뿐이고, 실행 파일이 없어야 하는 사례는 가짜 폴더
//! 하나만 PATH 로 쓴다(시스템 폴더에 하네스가 깔린 기계에서도 실제 하네스에 닿지 않게). 홈 폴더 환경 변수는 시험 폴더다. 시간 상한 시험은 빠른 시계(실제 1초 = 10 시계 초)로 잰다. 그 시계는
//! 가짜가 준비 표지를 만든 때부터 흐르고, 가짜는 느리게 떠서 결과가 기동 시간과 무관함을 본다(`ready_gate`). 끝난 뒤 프롬프트
//! 파일과 하네스 프로세스(Unix pid 파일)가 남지 않는지 본다.

use crate::fake_exec;
use crate::ready_gate::{ReadyClock, SLOW_START_UNIX, SLOW_START_WINDOWS};

use pm_core::fill_rules::FillReport;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::harness::contract::{ListingCtx, ModelListings};
use pm_infra::install_files::DestRoot;
use pm_infra::install_fill::{harness_binary_available, installed_harnesses, list_install_models, run_auto_fill, AutoFill};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::{child_env_of, MonotonicClock};
use pm_core::exit::EngineError;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const MANIFEST: &str = ".project_manager/wiki/pm_role.md\n";
const COPIED: &str = "CLAUDE.md";
const COPIED_TEXT: &str = "제약: {{PROJECT_CONSTRAINTS}}\n보호: {{PROTECTED_PATHS}}\n";
/// 빠른 시계의 배수(실제 1초 = 10 시계 초).
const FAST: f64 = 10.0;
/// 가짜 하네스가 단언이 기대는 일(출력, pid 파일)을 마친 뒤 줄을 더하는 표지 파일(가짜 폴더 안).
const READY: &str = "ready";

/// 실제 시간 × 배수의 단조 시계.
struct ScaledClock {
    origin: Instant,
    factor: f64,
}

impl MonotonicClock for ScaledClock {
    fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * self.factor
    }
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64((seconds / self.factor).max(0.0)));
    }
}

fn clock(factor: f64) -> Arc<dyn MonotonicClock> {
    Arc::new(ScaledClock { origin: Instant::now(), factor })
}

/// 시간 한도 시험의 시계 — 빠른 시계(`FAST`)이고 가짜 하네스가 표지(`bin/ready`)에 줄을 더한 때부터 흐른다.
fn ready_clock(scratch: &Scratch) -> Arc<ReadyClock> {
    ReadyClock::single(&scratch.bin().join(READY), FAST)
}

/// 고정 현지 시각(raw 파일 이름).
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: 1_765_430_000, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 시험 폴더 — 끝날 때(실패 길 포함) 지운다. `inst` 가 설치 대상, `bin` 이 가짜 하네스 폴더다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let started = Instant::now();
        let removed = loop {
            match std::fs::remove_dir_all(&self.0) {
                Err(_) if cfg!(windows) && started.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(100)),
                other => break other,
            }
        };
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("install-fill-{tag}-{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        for part in [Path::new("inst").join(".project_manager"), PathBuf::from("bin"), PathBuf::from("home")] {
            std::fs::create_dir_all(dir.join(part)).unwrap();
        }
        // Windows 의 canonicalize 는 `\\?\` 붙은 경로를 주고 cmd.exe 는 그것을 작업 폴더로 받지 않는다.
        let dir = if cfg!(windows) { dir } else { dir.canonicalize().unwrap() };
        std::fs::write(dir.join("inst").join(".project_manager").join("engine.manifest"), MANIFEST).unwrap();
        std::fs::write(dir.join("inst").join(COPIED), COPIED_TEXT).unwrap();
        Scratch(dir)
    }
    fn inst(&self) -> PathBuf {
        self.0.join("inst")
    }
    fn bin(&self) -> PathBuf {
        self.0.join("bin")
    }
    fn fill_files(&self) -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(self.inst().join(".project_manager").join(".local").join("fill")) {
            Ok(entries) => entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    }
    fn record(&self, name: &str) -> String {
        String::from_utf8_lossy(&std::fs::read(self.bin().join(name)).unwrap_or_default()).into_owned()
    }
}

/// 가짜 하네스 `name`(Windows 는 `.cmd`)을 가짜 폴더에 쓴다.
fn fake(scratch: &Scratch, name: &str, unix: &str, windows: &str) {
    let bin = scratch.bin();
    if cfg!(windows) {
        std::fs::write(bin.join(format!("{name}.cmd")), format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n"))).unwrap();
    } else {
        fake_exec::write_executable(&bin.join(name), &format!("#!/bin/sh\n{unix}\n"));
    }
}

/// 가짜 하네스를 띄우는 자식 환경 — PATH 는 가짜 폴더와 시스템 폴더뿐(실제 하네스가 든 사용자 폴더를 넣지 않는다).
fn env_for(scratch: &Scratch, extra: &[(&str, &str)]) -> Env {
    env_with(scratch, extra, true)
}

/// 실행 파일이 없어야 하는 사례의 환경 — PATH 는 가짜 폴더 하나뿐이다(시스템 폴더도 붙이지 않는다).
fn env_fake_only(scratch: &Scratch) -> Env {
    env_with(scratch, &[], false)
}

/// 홈 폴더 변수는 시험 폴더. Windows 는 하네스 필수 키(`SystemRoot`·`ComSpec`)와 `PATHEXT` 를 이 프로세스 환경에서 넘긴다.
fn env_with(scratch: &Scratch, extra: &[(&str, &str)], system_folders: bool) -> Env {
    let home = scratch.0.join("home");
    let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
        ("HOME".into(), home.clone().into_os_string()),
        ("USERPROFILE".into(), home.into_os_string()),
    ];
    if cfg!(windows) {
        let wanted: Vec<&str> = pm_core::delegate_run_rules::REQUIRED_CHILD_ENV_KEYS_WINDOWS.iter().copied().filter(|key| *key != "PATH").chain(["PATHEXT"]).collect();
        for (name, value) in Env::capture().iter() {
            if wanted.iter().any(|key| name.eq_ignore_ascii_case(key)) {
                pairs.push((name.to_os_string(), value.to_os_string()));
            }
        }
    }
    let mut folders = vec![scratch.bin()];
    if system_folders {
        if cfg!(windows) {
            folders.push(Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32"));
        } else {
            folders.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        }
    }
    pairs.push(("PATH".into(), std::env::join_paths(folders).unwrap()));
    pairs.extend(extra.iter().map(|(name, value)| (name.into(), value.into())));
    Env::from_pairs(pairs)
}

#[derive(Clone, Default)]
struct Capture(Rc<RefCell<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn memory_out() -> (Out, Capture) {
    let stderr = Capture::default();
    let sink = |capture: Capture| Sink { writer: Box::new(capture), terminal: false, encoding: Encoding::Utf8 };
    (Out::new(sink(Capture::default()), sink(stderr.clone())), stderr)
}

struct Filled {
    report: Result<FillReport, EngineError>,
    stderr: String,
}

/// 가짜 하네스로 자동 채우기 한 번.
fn fill(scratch: &Scratch, harness: &'static str, env: &Env, clock: Arc<dyn MonotonicClock>) -> Filled {
    let dest = DestRoot::pin(&scratch.inst()).unwrap();
    let copied = vec![COPIED.to_string()];
    let base = scratch.0.clone();
    let auto = AutoFill { dest: &dest, harness, copied: &copied, env, base: &base, clock, wall: &FixedClock, interrupt: None };
    let (out, stderr) = memory_out();
    let report = run_auto_fill(&auto, &out);
    let stderr = String::from_utf8(stderr.0.borrow().clone()).unwrap();
    Filled { report, stderr }
}

/// 시간 한도 시험의 채우기 — 표지 뒤에 흐르는 시계로 돌리고, 가짜가 표지를 만들었는지 본다(표지 없이 `READY_WAIT` 로 흐른 실행은 실패다).
fn timed_fill(scratch: &Scratch, harness: &'static str, env: &Env, ready: &Arc<ReadyClock>) -> Filled {
    let filled = fill(scratch, harness, env, Arc::clone(ready) as Arc<dyn MonotonicClock>);
    ready.assert_marked();
    filled
}

fn suggested(filled: &Filled) -> (&[String], &str) {
    match filled.report.as_ref().unwrap() {
        FillReport::Suggested { argv, reply, tokens, .. } => {
            assert_eq!(tokens, &["{{PROJECT_CONSTRAINTS}}", "{{PROTECTED_PATHS}}"]);
            (argv, reply)
        }
        other => panic!("제안이 아니다: {other:?}\n{}", filled.stderr),
    }
}

/// 채우기 실패의 raw 원문(파일 하나만 남는다).
fn failed_raw(scratch: &Scratch, filled: &Filled) -> String {
    let FillReport::Failed { raw_shown, .. } = filled.report.as_ref().unwrap() else { panic!("실패가 아니다: {:?}", filled.report) };
    assert_eq!(scratch.fill_files().len(), 1, "프롬프트 파일이 남았다: {:?}", scratch.fill_files());
    String::from_utf8(std::fs::read(scratch.inst().join(raw_shown)).unwrap()).unwrap()
}

/// 하네스가 남지 않았는가(Unix pid 파일, 좀비는 끝난 것).
#[cfg(unix)]
fn assert_gone(scratch: &Scratch) {
    // 가짜는 pid 를 표지 전에 쓴다(시계가 표지 뒤에 흐르므로 끊기 전에 있다).
    let pid = std::fs::read_to_string(scratch.bin().join("pid")).expect("pid 파일").trim().to_string();
    let alive = || {
        let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap();
        let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
        !stat.is_empty() && !stat.starts_with('Z')
    };
    let started = Instant::now();
    while alive() && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if alive() {
        let _ = std::process::Command::new("kill").args(["-9", &pid]).status();
        panic!("하네스 프로세스가 남았다: {pid}");
    }
}

#[cfg(not(unix))]
fn assert_gone(_scratch: &Scratch) {}

/// claude 정상 — 프롬프트 전문을 표준 입력으로 쓰고 닫으며(EOF), 대상 폴더에서 돌고, 회신은 stdout 그대로다. 정상 끝 stderr 는
/// 회신에 넣지 않는다(D15). 상한 줄이 먼저 나오고 파일은 바뀌지 않는다(Python `test_real_harness_runner_delivers_prompt_by_declared_transport`,
/// `test_real_harness_runner_runs_in_dest_cwd`, `test_runner_argv_claude_branch`, `test_fill_auto_stub_resolves_free_form`,
/// `test_fill_prints_effective_limits_before_spawn`).
#[test]
fn claude_reads_stdin_in_dest_and_replies_from_stdout() {
    let scratch = Scratch::new("claude");
    let bin = scratch.bin();
    fake(
        &scratch,
        "claude",
        &format!("cat > '{0}/stdin'\nprintf '%s' \"$PWD\" > '{0}/cwd'\nprintf '%s ' \"$@\" > '{0}/args'\nprintf 'proposal A\\nsecond\\n'\nprintf 'warn-line\\n' >&2", bin.display()),
        &format!("findstr \"^\" > \"{0}\\stdin\"\ncd > \"{0}\\cwd\"\necho %* > \"{0}\\args\"\necho proposal A\necho second\n>&2 echo warn-line", bin.display()),
    );
    let filled = fill(&scratch, "claude", &env_for(&scratch, &[]), clock(1.0));
    let (argv, reply) = suggested(&filled);
    assert_eq!(argv, ["claude", "-p"]);
    assert_eq!(reply.replace("\r\n", "\n"), "proposal A\nsecond\n");
    assert!(filled.stderr.starts_with("[fill auto] 실행 상한: idle=비활성(증분 신호 없음) · wall=3600초 (중단: Ctrl-C)\n"), "{}", filled.stderr);
    let stdin = scratch.record("stdin");
    assert!(stdin.starts_with(&format!("이 저장소({})를 분석해", scratch.inst().display())), "{stdin}");
    assert!(stdin.contains("  - {{PROJECT_CONSTRAINTS}}\n") || stdin.contains("  - {{PROJECT_CONSTRAINTS}}\r\n"));
    if cfg!(unix) {
        assert!(stdin.ends_with("TODO 를 남겨라."), "표준 입력을 닫아 EOF 를 준다");
    }
    assert_eq!(scratch.record("cwd").trim_end(), scratch.inst().display().to_string());
    assert_eq!(std::fs::read_to_string(scratch.inst().join(COPIED)).unwrap(), COPIED_TEXT);
    assert!(scratch.fill_files().is_empty());
}

/// codex 는 JSONL 의 마지막 agent_message 를 회신으로 읽고 `-C <대상>` 으로 띄운다(Python
/// `test_run_fill_codex_uses_codex_parser_and_labels_codex`, `test_parse_codex_json_extracts_agent_message` 를 바꿔 옮김).
#[test]
fn codex_reply_is_the_last_agent_message() {
    let scratch = Scratch::new("codex");
    let lines = [
        r#"{"type":"thread.started","thread_id":"t1"}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"first"}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"codex proposal"}}"#,
        r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#,
    ];
    let unix: Vec<String> = lines.iter().map(|line| format!("printf '%s\\n' '{line}'")).collect();
    let windows: Vec<String> = lines.iter().map(|line| format!("echo {line}")).collect();
    fake(&scratch, "codex", &format!("cat > /dev/null\n{}", unix.join("\n")), &format!("findstr \"^\" > nul\n{}", windows.join("\n")));
    let filled = fill(&scratch, "codex", &env_for(&scratch, &[]), clock(1.0));
    let (argv, reply) = suggested(&filled);
    assert_eq!(reply, "codex proposal");
    let dest = scratch.inst().display().to_string();
    assert_eq!(argv, ["codex", "exec", "--json", "-s", "workspace-write", "--skip-git-repo-check", "-C", dest.as_str()]);
    assert!(filled.stderr.starts_with("[fill auto] 실행 상한: idle=900초 · wall=3600초 (중단: Ctrl-C)\n"), "{}", filled.stderr);
}

/// opencode 는 `--file` 프롬프트 파일로 받고(실행 뒤 그 파일은 없다) 사건 줄의 text 조각을 회신으로 읽는다(D3, Python
/// `test_opencode_json_text_extracted` 를 바꿔 옮김, `test_runner_argv_opencode_branch`, `test_pm_import_opencode_fill_routes_watchdog`).
#[test]
fn opencode_reads_the_prompt_file_and_event_lines() {
    let scratch = Scratch::new("opencode");
    let bin = scratch.bin();
    fake(
        &scratch,
        "opencode",
        &format!(
            "cat \"$4\" > '{0}/prompt'\nprintf '%s\\n' '{{\"type\":\"text\",\"sessionID\":\"s\",\"part\":{{\"text\":\"oc \"}}}}' '{{\"type\":\"text\",\"part\":{{\"text\":\"proposal\"}}}}'",
            bin.display()
        ),
        &format!("type \"%~4\" > \"{0}\\prompt\"\necho {{\"type\":\"text\",\"sessionID\":\"s\",\"part\":{{\"text\":\"oc \"}}}}\necho {{\"type\":\"text\",\"part\":{{\"text\":\"proposal\"}}}}", bin.display()),
    );
    let filled = fill(&scratch, "opencode", &env_for(&scratch, &[]), clock(1.0));
    let (argv, reply) = suggested(&filled);
    assert_eq!(reply, "oc proposal");
    assert_eq!(&argv[..3], ["opencode", "run", "첨부된 프롬프트 파일(--file)의 지시를 그대로 수행하라."]);
    assert!(argv[4].starts_with(&scratch.inst().join(".project_manager").join(".local").join("fill").join("pm_import_fill_prompt_20251211_051320_").display().to_string()), "{argv:?}");
    assert_eq!(&argv[5..], ["--format", "json", "--standalone"]);
    assert!(scratch.record("prompt").starts_with("이 저장소("), "{}", scratch.record("prompt"));
    assert!(scratch.fill_files().is_empty(), "프롬프트 파일이 남았다: {:?}", scratch.fill_files());
    assert!(filled.stderr.starts_with("[fill auto] 실행 상한: idle=5400초 · wall=14400초 (중단: Ctrl-C)\n"), "{}", filled.stderr);
}

/// 종료 3 은 채우기 실패 — raw 에 stdout 과 `[stderr]` 뒤 stderr 를 그대로 남긴다(폴더 0700, 파일 0600). 파일은 바뀌지 않는다(Python
/// `test_fill_runner_failure_is_soft`·`test_fill_runner_failure_saves_complete_private_raw`).
#[test]
fn exit_three_keeps_the_full_output_in_a_private_raw() {
    let scratch = Scratch::new("exit3");
    fake(&scratch, "claude", "cat > /dev/null\nprintf 'partial-out\\n'\nprintf 'err-line\\n' >&2\nexit 3", "findstr \"^\" > nul\necho partial-out\n>&2 echo err-line\nexit /b 3");
    let filled = fill(&scratch, "claude", &env_for(&scratch, &[]), clock(1.0));
    let raw = failed_raw(&scratch, &filled);
    assert_eq!(raw.replace("\r\n", "\n"), "partial-out\n\n[stderr]\nerr-line\n");
    let FillReport::Failed { raw_shown, .. } = filled.report.as_ref().unwrap() else { unreachable!() };
    assert!(Path::new(raw_shown).starts_with(Path::new(".project_manager").join(".local").join("fill")), "{raw_shown}");
    assert!(Path::new(raw_shown).file_name().unwrap().to_string_lossy().starts_with("pm_import_fill_claude_20251211_051320_"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(scratch.inst().join(".project_manager").join(".local").join("fill")), 0o700);
        assert_eq!(mode(scratch.inst().join(raw_shown)), 0o600);
    }
    assert_eq!(std::fs::read_to_string(scratch.inst().join(COPIED)).unwrap(), COPIED_TEXT);
}

/// 빈 회신·공백뿐인 회신·판독 못 하는 회신은 제안이 아니라 채우기 실패다(D1·D2). 원문은 raw 에 남는다.
#[test]
fn empty_blank_or_unparsed_replies_are_fill_failures() {
    let cases: [(&'static str, &str, &str); 4] = [
        ("claude", "cat > /dev/null", "findstr \"^\" > nul"),
        ("claude", "cat > /dev/null\nprintf '  \\n\\n'", "findstr \"^\" > nul\necho.\necho."),
        ("codex", "cat > /dev/null\nprintf '{not json\\n'", "findstr \"^\" > nul\necho {not json"),
        ("opencode", "printf '{\"result\": \"x\"}\\n'", "echo {\"result\": \"x\"}"),
    ];
    for (harness, unix, windows) in cases {
        let scratch = Scratch::new("noreply");
        fake(&scratch, harness, unix, windows);
        let filled = fill(&scratch, harness, &env_for(&scratch, &[]), clock(1.0));
        let raw = failed_raw(&scratch, &filled);
        assert!(raw.starts_with("[하니스 회신 없음 — 출력에서 제안 글을 찾지 못함]"), "{harness}: {raw}");
    }
}

/// 하네스가 UTF-8 이 아닌 바이트를 내면 대체 문자로 읽는다(Python `test_pm_import_harness_runner_uses_utf8_watchdog` 를 동작으로 바꿔
/// 옮김).
#[cfg(unix)]
#[test]
fn non_utf8_output_is_replaced() {
    let scratch = Scratch::new("bytes");
    fake(&scratch, "claude", "cat > /dev/null\nprintf 'ok\\377\\376\\n'", "");
    let filled = fill(&scratch, "claude", &env_for(&scratch, &[]), clock(1.0));
    assert_eq!(suggested(&filled).1, "ok\u{fffd}\u{fffd}\n");
}

/// 무진행(local.conf idle 1)은 부분 stdout 과 함께 채우기 실패이고 하네스는 남지 않는다(Python
/// `test_fill_timeout_preserves_partial_stdout_and_stderr`, `test_fill_reads_target_repo_profile_overrides` 의 실행 부분).
#[test]
fn idle_timeout_keeps_partial_output() {
    let scratch = Scratch::new("idle");
    let ready = ready_clock(&scratch);
    std::fs::write(scratch.inst().join(".project_manager").join("local.conf"), "harness.codex.idle_timeout=1\n").unwrap();
    fake(
        &scratch,
        "codex",
        &format!(
            "{SLOW_START_UNIX}\ncat > /dev/null\necho $$ > '{}'\nprintf 'started\\n'\n{}\nexec sleep 30",
            scratch.bin().join("pid").display(),
            ready.mark_unix()
        ),
        &format!("{SLOW_START_WINDOWS}\nfindstr \"^\" > nul\necho started\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let filled = timed_fill(&scratch, "codex", &env_for(&scratch, &[]), &ready);
    let raw = failed_raw(&scratch, &filled);
    assert!(raw.starts_with("[하니스 타임아웃 — 무진행 임계 1초 도달 · 실측 침묵 "), "{raw}");
    assert!(raw.contains("; 자동 재시도 안 함 — 출력 확인 후 수동 재시도]\n[중단 시점까지의 stdout — "), "{raw}");
    assert!(raw.contains("started"), "{raw}");
    assert!(filled.stderr.starts_with("[fill auto] 실행 상한: idle=1초 · wall=3600초 (중단: Ctrl-C)\n"), "{}", filled.stderr);
    assert!(filled.stderr.contains("[pm-orch] idle watchdog: "), "{}", filled.stderr);
    assert_gone(&scratch);
}

/// 벽시계(local.conf wall 2)는 채우기 실패다(Python `test_fill_stall_error_reports_wall_kind` 의 실행 갈래, `test_fill_routes_every_driver_through_shared_watchdog`).
#[test]
fn wall_timeout_is_a_fill_failure() {
    let scratch = Scratch::new("wall");
    let ready = ready_clock(&scratch);
    std::fs::write(scratch.inst().join(".project_manager").join("local.conf"), "harness.claude.wall_timeout=2\n").unwrap();
    fake(
        &scratch,
        "claude",
        &format!(
            "{SLOW_START_UNIX}\ncat > /dev/null\necho $$ > '{}'\nprintf 'started\\n'\n{}\nexec sleep 30",
            scratch.bin().join("pid").display(),
            ready.mark_unix()
        ),
        &format!("{SLOW_START_WINDOWS}\nfindstr \"^\" > nul\necho started\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let filled = timed_fill(&scratch, "claude", &env_for(&scratch, &[]), &ready);
    let raw = failed_raw(&scratch, &filled);
    assert!(raw.starts_with("[하니스 타임아웃 — 벽시계 백스톱 2초 도달 · 실측 침묵 "), "{raw}");
    assert!(filled.stderr.starts_with("[fill auto] 실행 상한: idle=비활성(증분 신호 없음) · wall=2초 (중단: Ctrl-C)\n"), "{}", filled.stderr);
    assert_gone(&scratch);
}

/// 첫 이벤트 stall(`PM_OC_FIRST_EVENT_TIMEOUT=1`, 재시도 0)은 채우기 실패이고 감시 기록 줄이 표준 오류에 나온다(Python
/// `test_fill_startup_stall_preserves_partial_output`).
#[test]
fn startup_stall_is_a_fill_failure() {
    let scratch = Scratch::new("stall");
    let ready = ready_clock(&scratch);
    fake(
        &scratch,
        "opencode",
        &format!(
            "{SLOW_START_UNIX}\necho $$ > '{}'\nprintf 'boot\\n' >&2\n{}\nexec sleep 30",
            scratch.bin().join("pid").display(),
            ready.mark_unix()
        ),
        &format!("{SLOW_START_WINDOWS}\n>&2 echo boot\n{}\nping -n 30 127.0.0.1 >nul", ready.mark_windows()),
    );
    let env = env_for(&scratch, &[("PM_OC_FIRST_EVENT_TIMEOUT", "1"), ("PM_OC_STALL_RETRIES", "0")]);
    let filled = timed_fill(&scratch, "opencode", &env, &ready);
    let raw = failed_raw(&scratch, &filled);
    assert!(raw.starts_with("[하니스 첫-이벤트 stall 1초 — 재시도 소진: startup stall 이 1회 연속 발생(실제 작동: 첫 이벤트 임계 1s 초과"), "{raw}");
    assert!(raw.contains("[중단 시점까지의 stderr — "), "{raw}");
    assert!(filled.stderr.contains("[pm-orch] stall watchdog: 첫 이벤트 임계 1s 초과 kill·재시도 1/1"), "{}", filled.stderr);
    assert_gone(&scratch);
}

/// 실행 파일 찾기는 띄우는 자리와 같다 — 가짜 폴더의 하네스만 있음이다(Python `test_harness_binary_available_is_the_launch_lookup`).
#[test]
fn binary_lookup_uses_the_launch_search() {
    let scratch = Scratch::new("lookup");
    fake(&scratch, "codex", "exit 0", "exit /b 0");
    // 찾기만 하고 띄우지 않으므로 가짜 폴더 하나만 둔다(claude 없음 단언이 시스템 폴더의 하네스에 기대지 않게).
    let env = env_fake_only(&scratch);
    assert!(harness_binary_available("codex", &env, &scratch.0).unwrap());
    assert!(!harness_binary_available("claude", &env, &scratch.0).unwrap());
    assert_eq!(installed_harnesses(&env, &scratch.0).unwrap(), ["codex"]);
}

fn listing(scratch: &Scratch, env: &Env) -> (Result<Option<Vec<String>>, EngineError>, String) {
    let mut listings = ModelListings::new();
    let base = scratch.0.clone();
    let ctx = ListingCtx { listings: RefCell::new(&mut listings), env, base: &base, clock: clock(1.0), interrupt: None };
    let (out, stderr) = memory_out();
    let result = list_install_models(&scratch.inst(), &child_env_of(env), &ctx, &out);
    let text = String::from_utf8(stderr.0.borrow().clone()).unwrap();
    (result, text)
}

/// 모델 목록 조회 — 설치 대상 폴더에서 opencode 를 `api GET /api/model --standalone` 로 한 번 띄우고 목록을 돌려준다. 표준 오류는
/// 조용하다(Python `test_real_models_runner_returns_the_listed_models`·`test_real_models_runner_lists_models_in_the_install_target_not_the_calling_folder`·
/// `test_resolve_opencode_model_real_runner_gets_the_opencode_source`).
#[test]
fn model_listing_runs_in_the_install_target() {
    let scratch = Scratch::new("models");
    let data = r#"{"data":[{"providerID":"ollama","id":"m-one","variants":[],"limit":{}},{"providerID":"ollama","id":"m-two","variants":[],"limit":{}}]}"#;
    fake(
        &scratch,
        "opencode",
        &format!("printf '%s\\t%s\\n' \"$PWD\" \"$*\" >> '{}'\nprintf '%s' '{data}'", scratch.bin().join("calls").display()),
        &format!("cd >> \"{}\"\necho {data}", scratch.bin().join("calls").display()),
    );
    let (result, stderr) = listing(&scratch, &env_for(&scratch, &[]));
    assert_eq!(result.unwrap().unwrap(), ["ollama/m-one", "ollama/m-two"]);
    assert_eq!(stderr, "");
    let calls = scratch.record("calls");
    assert!(calls.starts_with(&scratch.inst().display().to_string()), "{calls}");
    if cfg!(unix) {
        assert_eq!(calls, format!("{}\tapi GET /api/model --standalone\n", scratch.inst().display()));
    }
}

/// 조회 실패(종료 4)와 판독 실패는 사유 줄 뒤 `None` 이다(R4-05 계약 실패, Python `test_real_models_runner_turns_a_lookup_failure_into_a_skip_line`).
/// PATH 에 opencode 가 없어도 같다.
#[test]
fn model_listing_failure_is_a_skip_line() {
    let scratch = Scratch::new("models-fail");
    fake(&scratch, "opencode", "printf 'boom' >&2\nexit 4", ">&2 echo boom\nexit /b 4");
    let (result, stderr) = listing(&scratch, &env_for(&scratch, &[]));
    assert_eq!(result.unwrap(), None);
    assert_eq!(stderr.replace("boom\r\n", "boom").replace("boom\n", "boom"), "opencode api GET /api/model --standalone 실패 rc=4 (opencode 2.x 가 있어야 합니다): boom — 모델 자동해소 skip\n");
    let broken = Scratch::new("models-broken");
    fake(&broken, "opencode", "printf 'not json'", "echo not json");
    let (result, stderr) = listing(&broken, &env_for(&broken, &[]));
    assert_eq!(result.unwrap(), None, "판독 실패도 계약 실패");
    assert!(stderr.ends_with(" — 모델 자동해소 skip\n") && stderr.lines().count() == 1, "{stderr}");
    let empty = Scratch::new("models-none");
    let (result, stderr) = listing(&empty, &env_fake_only(&empty));
    assert_eq!(result.unwrap(), None);
    assert!(stderr.starts_with("opencode 실행 파일 PATH 부재"), "{stderr}");
}

//! 하네스 훅 진입 명령(R7-07) — 실행 파일 `pm --home <임시 홈> hook claude|codex …`·`board hook-tool|hook-context|git-grant` 를
//! 띄워 종료 코드·표준 출력·표준 오류·홈 파일을 본다.
//!
//! 옮긴 Python 시험: `test_codex_hook_dispatch.py::test_hung_feature_is_bounded_by_the_dispatch_budget`(감시 스레드),
//! `…::test_side_effect_only_child_runs_but_never_answers`·`…_failure_becomes_a_fallback_warning`(부작용 기능 둘),
//! `test_machine_output_encoding.py::test_claude_adapter_git_anchor_hook_writes_utf8_under_strict_cp949`(UTF-8 출력),
//! `test_git_check_guard.py::test_claude_hook_keeps_emitting_when_membership_io_fails`(1회 기록 실패 때 출력 유지),
//! `test_ctx_wrapper_smoke.py` 의 깨진 입력 둘(K2·Q-04, 종료 코드 1 로 바꿔 옮김), `test_claude_compaction_hook.py::test_exit_zero_always`,
//! `test_s10_context_api.py::test_principle_markers_and_errors_are_visible`(`recall_error` 칸). 나머지는 설계의 I-1~I-11·D4.
//!
//! 하네스는 띄우지 않는다. 시험의 `HOME`·`USERPROFILE` 은 임시 폴더이고 `PATH` 는 git 이 있는 폴더 하나뿐이다.

use crate::common;

use common::{hermetic, Tmp};
use pm_core::hook_rules::{ADAPTER_FALLBACK_MARKER, DISPATCH_TIMEOUT_DETAIL};
use pm_infra::log_store::log_lock_path;
use pm_infra::paths::display;
use pm_pycompat::pyjson::{loads, JValue};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const NO_VERDICT_TAIL: &str = ". 같은 호출을 한 번 다시 실행하라. 다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.\n";
const SESSION: &str = "S-main";
const TASK: &str = "t1";
const SLOT: &str = "work/code_1";
const FIXTURE_MODEL: &str = "fixture-model";
/// 감시 스레드 예산(12초)에 띄우고 끝내는 몫을 더한 상한.
const WATCHDOG_LIMIT: Duration = Duration::from_secs(13);
const CODEX_EVENTS: [&str; 7] = ["PreToolUse", "UserPromptSubmit", "PostToolUse", "SubagentStart", "PreCompact", "PostCompact", "Stop"];
/// 세 하네스 한도 200,000·비율 70/80/90 기록(`pm-infra` 의 시험 기록과 같은 꼴).
pub const BUDGET_RECORD: &str = r#"{"applied_at": "2026-12-10T20:00:00+00:00", "harnesses": {
  "claude": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
    "models": [{"C": 200000, "basis": {"auto_compact_threshold": 200000, "model_window": 200000}, "id": "fixture-model", "provider": "firstParty"}],
    "precompact": 160000, "settings": {"autoCompactWindow": 180000, "idleCompaction": false}},
  "codex": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
    "models": [{"C": 200000, "basis": {"context_window": 1000000, "max_context_window": null, "model_context_window": null, "percent": 100}, "id": "fixture-model", "provider": "openai"}],
    "precompact": 160000, "settings": {"model_auto_compact_token_limit": 180000}},
  "opencode": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
    "models": [{"C": 200000, "basis": {"context": 1000000, "output": 32000, "source": "fixture"}, "id": "fixture-model", "provider": "ollama"}],
    "precompact": 160000, "settings": {"compaction.reserved": 20000}}},
  "inputs": {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
    "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000", "harness.opencode.ctx_window_tokens": "200000"},
  "schema": 5}"#;

#[derive(Debug)]
struct Output {
    code: i32,
    stdout: Vec<u8>,
    stderr: String,
}

impl Output {
    fn out(&self) -> String {
        String::from_utf8(self.stdout.clone()).expect("표준 출력은 UTF-8")
    }

    fn json(&self) -> JValue {
        loads(&self.out()).unwrap_or_else(|error| panic!("JSON 아님: {error:?} {self:?}"))
    }
}

/// 시험 홈 — `.project_manager`(설치 기록, 대여 기록, 압축 한도 기록)와 git 작업 폴더인 슬롯 하나.
struct Hk {
    tmp: Tmp,
    root: PathBuf,
    user_home: PathBuf,
}

impl Hk {
    fn new(tag: &str) -> Hk {
        let tmp = Tmp::new(tag);
        let root = tmp.0.join("H");
        let user_home = tmp.0.join("user-home");
        std::fs::create_dir_all(&user_home).unwrap();
        let hk = Hk { tmp, root, user_home };
        hk.write(".project_manager/install.json", "{}");
        // 홈을 읽는 명령은 판 고정을 본다(R6-07).
        common::write_engine_pin(&hk.root);
        hk.write(".project_manager/wiki/log/current.md", "# log\n");
        hk.write(".project_manager/.local/ctx-budget.json", BUDGET_RECORD);
        hk.write(
            ".project_manager/.local/worktree-leases.json",
            &format!(
                r#"{{"leases": [{{"slot": "{SLOT}", "repo": "code", "session": "", "started": "", "state": "leased", "task": "{TASK}"}}], {}}}"#,
                common::open_tasks(&[(TASK, SESSION)])
            ),
        );
        let slot = hk.path(SLOT);
        std::fs::create_dir_all(&slot).unwrap();
        common::git(&hk.tmp, &slot, &["init", "-q"]);
        hk
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn home(&self) -> String {
        display(&self.root)
    }

    /// `pm --home <홈> <args…>` 를 `cwd` 에서, 표준 입력 `stdin`(None 이면 닫힌 입력)으로 띄운다.
    fn command(&self, cwd: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Command {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(home).args(args).current_dir(cwd);
        cmd.env("HOME", &self.user_home).env("USERPROFILE", &self.user_home).env("PATH", git_only_path());
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd
    }

    fn run_in(&self, cwd: &Path, home: &Path, args: &[&str], stdin: Option<&[u8]>, env: &[(&str, &str)]) -> Output {
        let mut cmd = self.command(cwd, home, args, env);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = match stdin {
            None => cmd.stdin(Stdio::null()).output().unwrap(),
            Some(bytes) => {
                cmd.stdin(Stdio::piped());
                let mut child = cmd.spawn().unwrap();
                let mut pipe = child.stdin.take().unwrap();
                // 큰 입력을 다 읽기 전에 답하고 끝나는 진입도 있다(닫힌 파이프는 시험 결과가 아니다).
                let _ = pipe.write_all(bytes);
                drop(pipe);
                child.wait_with_output().unwrap()
            }
        };
        Output { code: output.status.code().expect("종료 코드"), stdout: output.stdout, stderr: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    /// 표준 출력이나 표준 오류 하나를 쓰기 실패하는 자리로 돌려 띄운다. 나머지 스트림은 받아 온다.
    fn run_streams(&self, args: &[&str], stdin: &[u8], streams: Streams) -> Output {
        let mut cmd = self.command(&self.root, &self.root, args, &[]);
        cmd.stdin(Stdio::piped());
        match streams {
            #[cfg(unix)]
            Streams::StdoutFull => cmd.stdout(full_device()).stderr(Stdio::piped()),
            #[cfg(unix)]
            Streams::StderrFull => cmd.stdout(Stdio::piped()).stderr(full_device()),
            Streams::StdoutClosed => cmd.stdout(Stdio::piped()).stderr(Stdio::piped()),
        };
        let mut child = cmd.spawn().unwrap();
        if matches!(streams, Streams::StdoutClosed) {
            // 입력을 주기 전에 읽는 쪽을 닫는다 — 응답을 쓰는 때에는 언제나 닫혀 있다.
            drop(child.stdout.take());
        }
        let mut pipe = child.stdin.take().unwrap();
        let _ = pipe.write_all(stdin);
        drop(pipe);
        let output = child.wait_with_output().unwrap();
        Output { code: output.status.code().expect("종료 코드"), stdout: output.stdout, stderr: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    fn run(&self, args: &[&str], stdin: &[u8]) -> Output {
        self.run_in(&self.root, &self.root, args, Some(stdin), &[])
    }

    fn claude(&self, name: &str, stdin: &[u8]) -> Output {
        self.run(&["hook", "claude", name], stdin)
    }

    fn codex(&self, event: &str, stdin: &[u8]) -> Output {
        self.run(&["hook", "codex", event], stdin)
    }

    /// 홈 아래 파일(상대 `/` 경로)과 바이트(`.git` 밖).
    fn tree(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap()).collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == ".git" {
                    continue;
                }
                let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    walk(&entry.path(), &relative, out);
                } else {
                    out.push((relative, std::fs::read(entry.path()).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, "", &mut out);
        out
    }

    fn transcript(&self, name: &str, tokens: u64) -> String {
        let line = format!(r#"{{"type":"assistant","message":{{"model":"{FIXTURE_MODEL}","usage":{{"input_tokens":{tokens}}}}}}}"#);
        display(&self.write(&format!("fixtures/{name}"), &format!("{line}\n")))
    }
}

/// 쓰기 실패 자리(F-001). 가득 찬 장치는 Unix 에만 있다.
#[derive(Clone, Copy, Debug)]
enum Streams {
    #[cfg(unix)]
    StdoutFull,
    #[cfg(unix)]
    StderrFull,
    StdoutClosed,
}

/// 쓰면 언제나 `ENOSPC` 인 장치.
#[cfg(unix)]
fn full_device() -> Stdio {
    Stdio::from(std::fs::OpenOptions::new().write(true).open("/dev/full").expect("/dev/full"))
}

/// git 이 있는 폴더 하나만 든 PATH(하네스 실행 파일을 찾지 못하게). Windows 는 그 폴더가 속한 설치 뿌리의 `cmd` 를 준다(sh 를 찾게).
fn git_only_path() -> std::ffi::OsString {
    let names: &[&str] = if cfg!(windows) { &["git.exe", "git.cmd"] } else { &["git"] };
    let found = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|folder| names.iter().any(|name| folder.join(name).is_file()))
        .expect("git 이 PATH 에 없다");
    let found = if cfg!(windows) { common::git_cmd_folder(&found) } else { found };
    std::env::join_paths([found]).unwrap()
}

fn json_text(value: &str) -> String {
    pm_pycompat::pyjson::dumps_str(value)
}

fn claude_payload(home: &str, tool: &str, tool_input: &str, extra: &str) -> Vec<u8> {
    format!(
        r#"{{"session_id": "{SESSION}", "hook_event_name": "PreToolUse", "cwd": {}, "tool_name": "{tool}", "tool_input": {tool_input}{extra}}}"#,
        json_text(home)
    )
    .into_bytes()
}

fn bash(home: &str, command: &str) -> Vec<u8> {
    claude_payload(home, "Bash", &format!(r#"{{"command": {}}}"#, json_text(command)), "")
}

fn deny_command(hk: &Hk) -> String {
    format!("git -C {} branch -D main", display(&hk.path(SLOT)))
}

fn nested(depth: usize) -> Vec<u8> {
    format!("{}{}", "[".repeat(depth), "]".repeat(depth)).into_bytes()
}

fn assert_no_verdict(output: &Output, guard: &str) {
    assert_eq!(output.code, 2, "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let head = format!("[{guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(");
    assert!(output.stderr.starts_with(&head) && output.stderr.ends_with(NO_VERDICT_TAIL), "{output:?}");
    assert_eq!(output.stderr.lines().count(), 1, "{output:?}");
}

fn no_verdict_line(guard: &str, reason: &str) -> String {
    format!("[{guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다({reason}){NO_VERDICT_TAIL}")
}

fn assert_codex_line(output: &Output) {
    assert_eq!(output.code, 0, "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(output.stdout.is_ascii() && output.stdout.ends_with(b"\n"), "{output:?}");
    assert_eq!(output.stdout.iter().filter(|byte| **byte == b'\n').count(), 1, "{output:?}");
}

// ── Claude 가드 진입(I-1·I-5·I-9) ───────────────────────────────────────

#[test]
fn claude_git_check_outside_a_pm_home_exits_2_with_the_no_verdict_line() {
    let hk = Hk::new("hook-nohome");
    let other = hk.tmp.0.join("not-home");
    std::fs::create_dir_all(&other).unwrap();
    for guard in ["git-check", "delegate-channel"] {
        let output = hk.run_in(&hk.root, &other, &["hook", "claude", guard], Some(b"{}"), &[]);
        let reason = format!("거절: [중단] PM 홈이 아니다: {} 에 .project_manager 가 없다. --home 에는 PM 홈을 지정하라", display(&other));
        assert_eq!((output.code, output.stdout.as_slice(), output.stderr.as_str()), (2, &b""[..], no_verdict_line(guard, &reason).as_str()));
    }
}

#[test]
fn claude_guards_refuse_unreadable_inputs_with_exit_2() {
    let hk = Hk::new("hook-badinput");
    for guard in ["git-check", "delegate-channel"] {
        for input in [&b""[..], b"[]", b"\xff\xfe", b"{", &nested(129)] {
            assert_no_verdict(&hk.claude(guard, input), guard);
        }
        assert_no_verdict(&hk.run_in(&hk.root, &hk.root, &["hook", "claude", guard], None, &[]), guard);
    }
    assert_eq!(hk.claude("git-check", b"").stderr, no_verdict_line("git-check", "JSON 오류: Expecting value: line 1 column 1 (char 0)"));
    assert_eq!(hk.claude("git-check", b"[]").stderr, no_verdict_line("git-check", "형식 오류: 훅 입력이 JSON 객체가 아님"));
    assert_eq!(hk.claude("delegate-channel", b"[]").stderr, no_verdict_line("delegate-channel", "형식 오류: hook input JSON must be an object"));
    // 판정 실패 뒤 고친 입력은 판정을 받는다.
    let fixed = hk.claude("git-check", &bash(&hk.home(), "git status"));
    assert_eq!((fixed.code, fixed.stdout.as_slice(), fixed.stderr.as_str()), (0, &b""[..], ""));
}

#[test]
fn claude_git_check_repeats_a_deny_byte_for_byte_and_writes_utf8() {
    let hk = Hk::new("hook-deny");
    let input = bash(&hk.home(), &deny_command(&hk));
    let first = hk.claude("git-check", &input);
    let second = hk.claude("git-check", &input);
    assert_eq!(first.code, 0);
    assert_eq!(first.stdout, second.stdout, "같은 거부를 줄이지 않는다");
    let text = first.out();
    assert!(text.starts_with(r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "[git-check/deny] "#), "{text}");
    assert!(text.contains("다른 명령으로 같은 일을 하지 마라") && !text.contains("\\u") && !text.ends_with('\n'), "{text}");
}

#[test]
fn claude_git_check_advisory_is_emitted_once_per_session_even_when_the_marker_cannot_be_written() {
    let hk = Hk::new("hook-advisory");
    // `cd` 대상은 모든 OS 에 있는 폴더여야 한다(없는 폴더로 가는 `cd` 는 실패로 읽혀 경고가 없다. Windows 에는 `/tmp` 가 없다).
    let input = bash(&hk.home(), "cd .project_manager && git status");
    let first = hk.claude("git-check", &input);
    assert!(first.out().contains("[git-check/warn]"), "{first:?}");
    assert!(hk.claude("git-check", &input).stdout.is_empty(), "같은 세션 두 번째는 조용하다");
    // 1회 기록 자리를 쓸 수 없어도(폴더 자리에 파일) 경고는 나간다.
    let broken = Hk::new("hook-advisory-io");
    broken.write(".project_manager/.local/ctx-stop", "file");
    let output = broken.claude("git-check", &input);
    assert_eq!(output.code, 0, "{output:?}");
    assert!(output.out().contains("[git-check/warn]"), "{output:?}");
}

#[test]
fn home_flag_wins_over_the_current_folder() {
    let hk = Hk::new("hook-cwd");
    let elsewhere = hk.tmp.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let transcript = hk.transcript("t150k.jsonl", 150_000);
    let input = claude_payload(&display(&elsewhere), "Read", r#"{"file_path": "/x"}"#, &format!(r#", "transcript_path": {}"#, json_text(&transcript)));
    let output = hk.run_in(&elsewhere, &hk.root, &["hook", "claude", "ctx"], Some(&input), &[]);
    assert_eq!(output.code, 0, "{output:?}");
    assert!(output.out().contains("[ctx-warn]"), "{output:?}");
    assert!(hk.path(&format!(".project_manager/.local/ctx-stop/{SESSION}.warn")).is_file(), "1회 기록 파일은 --home 의 홈에 쓴다");
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none(), "현재 폴더에는 쓰지 않는다");
}

#[test]
fn machine_entries_print_no_console_hint() {
    let hk = Hk::new("hook-hint");
    let output = hk.run_in(&hk.root, &hk.root, &["hook", "claude", "git-check"], Some(&bash(&hk.home(), "git status")), &[("PM_CONSOLE_HINT", "1")]);
    assert_eq!((output.code, output.stderr.as_str()), (0, ""));
    let features = hk.run_in(&hk.root, &hk.root, &["hook", "codex", "features"], Some(b""), &[("PM_CONSOLE_HINT", "1")]);
    assert_eq!((features.code, features.stderr.as_str()), (0, ""));
}

// ── Claude ctx·상태줄(I-3·I-7·Q-04·Q-08) ────────────────────────────────

#[test]
fn unknown_claude_name_and_broken_ctx_or_statusline_input_exit_1() {
    let hk = Hk::new("hook-exit1");
    let unknown = hk.claude("nope", b"{}");
    assert_eq!((unknown.code, unknown.stderr.as_str()), (1, "[중단] 모르는 Claude 훅 이름: nope (ctx·git-check·delegate-channel·statusline·stop)\n"));
    for name in ["ctx", "statusline"] {
        for input in [&b"{"[..], b"[1]", b"\xff"] {
            let output = hk.claude(name, input);
            assert_eq!(output.code, 1, "{name} {output:?}");
            assert!(output.stdout.is_empty() && output.stderr.starts_with("[엔진 오류] "), "{name} {output:?}");
        }
    }
    assert_eq!(hk.claude("ctx", b"{}").code, 0, "대화 기록 없는 입력은 조용히 통과");
}

#[test]
fn ctx_warns_once_and_keeps_the_guidance_when_the_principle_registry_is_unreadable() {
    let hk = Hk::new("hook-ctx");
    let transcript = hk.transcript("t150k.jsonl", 150_000);
    let input = format!(
        r#"{{"session_id": "{SESSION}", "hook_event_name": "UserPromptSubmit", "prompt": "릴리즈", "transcript_path": {}}}"#,
        json_text(&transcript)
    );
    std::fs::create_dir_all(hk.path(".project_manager/wiki/pm_principles.local.md")).unwrap();
    let first = hk.claude("ctx", input.as_bytes());
    assert_eq!(first.code, 0, "{first:?}");
    let value = first.json();
    let context = value.get("hookSpecificOutput").and_then(|hook| hook.get("additionalContext")).and_then(JValue::as_str).unwrap();
    assert!(context.contains("[ctx-warn]") && context.contains("[principle-recall] 판정 실패("), "{context}");
    assert!(first.stdout.is_ascii() && !first.stdout.ends_with(b"\n"));
    let second = hk.claude("ctx", input.as_bytes());
    assert!(!second.out().contains("[ctx-warn]"), "{second:?}");
}

#[test]
fn statusline_writes_nothing() {
    let hk = Hk::new("hook-status");
    let before = hk.tree();
    for tokens in [10_000, 150_000, 195_000] {
        let input = format!(r#"{{"model": {{"id": "{FIXTURE_MODEL}"}}, "context_window": {{"current_usage": {{"input_tokens": {tokens}}}}}}}"#);
        let output = hk.claude("statusline", input.as_bytes());
        assert_eq!(output.code, 0, "{output:?}");
        assert!(output.out().starts_with('\x1b') && !output.out().ends_with('\n'), "{output:?}");
    }
    assert_eq!(hk.tree(), before);
}

/// 상태줄은 하네스가 주는 물리 `used_percentage` 를 읽지 않고 `current_usage` 와 예산 분모만 쓴다(Python
/// `test_claude_ctx_guard.py::test_statusline_ignores_native_physical_pct`).
#[test]
fn statusline_ignores_native_physical_pct() {
    let hk = Hk::new("hook-status-native");
    let line = |window: &str| {
        let output = hk.claude("statusline", format!(r#"{{"model": {{"id": "{FIXTURE_MODEL}"}}, "context_window": {window}}}"#).as_bytes());
        assert_eq!(output.code, 0, "{output:?}");
        output.out()
    };
    let budget_only = line(r#"{"current_usage": {"input_tokens": 100000}}"#);
    let with_native = line(r#"{"used_percentage": 73, "current_usage": {"input_tokens": 100000}}"#);
    assert_eq!(with_native, budget_only);
    assert!(!with_native.contains("ctx 73%"), "{with_native}");
    let native_only = line(r#"{"used_percentage": 73}"#);
    assert!(native_only.contains("ctx 0%"), "{native_only}");
    assert_eq!(native_only, line("{}"));
}

// ── Codex(I-2·감시 스레드·K3) ───────────────────────────────────────────

#[test]
fn codex_events_always_answer_one_ascii_line_with_exit_0() {
    let hk = Hk::new("hook-codex");
    for event in CODEX_EVENTS {
        for input in [&b""[..], b"{", b"[1]", b"\xff", b"{}"] {
            let output = hk.codex(event, input);
            assert_codex_line(&output);
            if event == "PreToolUse" {
                assert!(output.out().contains(r#""decision":"block""#), "{event} {output:?}");
            }
        }
        assert_codex_line(&hk.run_in(&hk.root, &hk.root, &["hook", "codex", event], None, &[]));
    }
    let stop = hk.codex("Stop", b"{}").json();
    let message = stop.get("systemMessage").and_then(JValue::as_str).unwrap();
    assert!(message.contains("adapter-fallback: dispatch:Stop 판정 불가"), "{message}");
    let deny = hk.codex("PreToolUse", &bash(&hk.home(), &deny_command(&hk)));
    assert_codex_line(&deny);
    assert!(deny.out().starts_with(r#"{"decision":"block","reason":"[git-check/deny] "#), "{deny:?}");
}

#[test]
fn codex_subagent_compaction_runs_no_feature() {
    let hk = Hk::new("hook-codex-sub");
    let before = hk.tree();
    for event in ["PreCompact", "PostCompact"] {
        let input = format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "{event}", "trigger": "auto", "agent_id": "sa-1"}}"#);
        assert_eq!(hk.codex(event, input.as_bytes()).stdout, b"{}\n");
    }
    assert_eq!(hk.tree(), before);
}

#[test]
fn codex_side_effect_features_answer_nothing_and_their_failure_is_a_fallback_warning() {
    let hk = Hk::new("hook-codex-side");
    // 세션 task 가 없으면 압축 기록(부작용 기능)이 실패하고 경고가 된다(D4).
    let lost = hk.codex("PreCompact", br#"{"session_id": "S-none", "hook_event_name": "PreCompact", "trigger": "auto"}"#);
    assert_codex_line(&lost);
    let message = lost.json().get("systemMessage").and_then(JValue::as_str).unwrap().to_string();
    assert!(message.starts_with(&format!("[hook-dispatch/warn] {ADAPTER_FALLBACK_MARKER}: compaction-checkpoint-pre 판정 불가(")), "{message}");
    assert!(message.contains("[ctx-checkpoint] compaction 경계가 감지됐다."), "안내 기능의 답은 남는다: {message}");
    // 세션 task 가 있으면 기록만 하고 답에는 안내 하나다.
    let ok = hk.codex("PreCompact", format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "PreCompact", "trigger": "auto"}}"#).as_bytes());
    let message = ok.json().get("systemMessage").and_then(JValue::as_str).unwrap().to_string();
    assert!(!message.contains(ADAPTER_FALLBACK_MARKER) && message.starts_with("[ctx-checkpoint] compaction 경계가 감지됐다."), "{message}");
    assert!(std::fs::read_to_string(hk.path(".project_manager/wiki/log/current.md")).unwrap().len() > "# log\n".len(), "checkpoint 를 남긴다");
}

fn hold_lock(path: &Path) -> std::fs::File {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).unwrap();
    file.lock().unwrap();
    file
}

#[test]
fn codex_pretooluse_blocks_within_the_budget_while_the_lease_lock_is_held() {
    let hk = Hk::new("hook-watchdog-pre");
    let lock = hold_lock(&hk.path(".project_manager/.local/worktree-leases.lock"));
    let command = format!("pm --home {} bootstrap --task {TASK}", hk.home());
    let started = Instant::now();
    let output = hk.codex("PreToolUse", &bash(&hk.home(), &command));
    let elapsed = started.elapsed();
    drop(lock);
    assert_codex_line(&output);
    assert!(elapsed < WATCHDOG_LIMIT, "{elapsed:?}");
    let reason = output.json().get("reason").and_then(JValue::as_str).unwrap().to_string();
    assert_eq!(
        reason,
        format!("[hook-dispatch/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(git-check 판정 불가: {DISPATCH_TIMEOUT_DETAIL}){}", NO_VERDICT_TAIL.trim_end())
    );
}

#[test]
fn codex_precompact_warns_within_the_budget_while_the_log_lock_is_held() {
    let hk = Hk::new("hook-watchdog-compact");
    let lock = hold_lock(&log_lock_path(&hk.path(".project_manager/wiki/log/current.md")));
    let started = Instant::now();
    let output = hk.codex("PreCompact", format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "PreCompact", "trigger": "auto"}}"#).as_bytes());
    let elapsed = started.elapsed();
    drop(lock);
    assert_codex_line(&output);
    assert!(elapsed < WATCHDOG_LIMIT, "{elapsed:?}");
    let message = output.json().get("systemMessage").and_then(JValue::as_str).unwrap().to_string();
    assert!(message.contains(&format!("{ADAPTER_FALLBACK_MARKER}: compaction-checkpoint-pre 판정 불가({DISPATCH_TIMEOUT_DETAIL})")), "{message}");
}

// ── OpenCode 기계 입력(I-6·I-11) ────────────────────────────────────────

fn hook_tool_input(hk: &Hk, command: &str, context_tokens: Option<u64>) -> Vec<u8> {
    let context = context_tokens.map_or_else(
        || "null".to_string(),
        |tokens| format!(r#"{{"session": "O-main", "tokens": {tokens}, "model": "{FIXTURE_MODEL}", "main_thread": true, "boundary": null}}"#),
    );
    format!(
        r#"{{"version": 1, "cwd": {}, "tool_name": "bash", "tool_input": {{"command": {}}}, "shell_command": {}, "shell": "bash", "main_thread": true, "context": {context}, "recall": null}}"#,
        json_text(&hk.home()),
        json_text(command),
        json_text(command)
    )
    .into_bytes()
}

#[test]
fn hook_tool_wire_errors_exit_2_and_leave_the_tree_unchanged() {
    let hk = Hk::new("hook-wire");
    let before = hk.tree();
    for input in [&b""[..], b"[1]", br#"{"version": 1}"#, b"\xff"] {
        let output = hk.run(&["board", "hook-tool", "--session", "O-main"], input);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.stdout.is_empty() && output.stderr.starts_with("[hook-tool] 입력 형식 오류: "), "{output:?}");
    }
    let context = hk.run(&["board", "hook-context", "--harness", "opencode", "--session", "O-main"], br#"{"version": 1, "tokens": -1, "model": null, "main_thread": true, "boundary": null}"#);
    assert_eq!(context.code, 2, "{context:?}");
    assert_eq!(hk.tree(), before);
}

#[test]
fn hook_tool_deny_skips_the_ctx_marker() {
    let hk = Hk::new("hook-tool-deny");
    let output = hk.run(&["board", "hook-tool", "--session", "O-main"], &hook_tool_input(&hk, &deny_command(&hk), Some(150_000)));
    assert_eq!(output.code, 0, "{output:?}");
    let value = output.json();
    assert_eq!(value.get("git").and_then(|git| git.get("verdict")).and_then(JValue::as_str), Some("deny"), "{value:?}");
    assert_eq!(value.get("context"), Some(&JValue::Null), "{value:?}");
    assert!(!hk.path(".project_manager/.local/ctx-stop/O-main.warn").exists(), "거부면 ctx 판정을 돌리지 않는다");
    let allowed = hk.run(&["board", "hook-tool", "--session", "O-main"], &hook_tool_input(&hk, "git status", Some(150_000)));
    assert_eq!(allowed.code, 0, "{allowed:?}");
    assert!(hk.path(".project_manager/.local/ctx-stop/O-main.warn").exists());
}

#[test]
fn hook_tool_recall_error_field_carries_the_registry_read_failure() {
    let hk = Hk::new("hook-tool-recall");
    std::fs::create_dir_all(hk.path(".project_manager/wiki/pm_principles.local.md")).unwrap();
    let input = String::from_utf8(hook_tool_input(&hk, "git status", None))
        .unwrap()
        .replace(r#""recall": null"#, r#""recall": {"session": "O-main", "on": "shell", "text": "git push", "main_thread": true}"#);
    let output = hk.run(&["board", "hook-tool", "--session", "O-main"], input.as_bytes());
    assert_eq!(output.code, 0, "{output:?}");
    let error = output.json().get("recall_error").and_then(JValue::as_str).map(str::to_string);
    assert!(error.as_deref().is_some_and(|text| !text.is_empty()), "{output:?}");
}

#[test]
fn malformed_grant_line_records_nothing() {
    let hk = Hk::new("hook-grant");
    let before = hk.tree();
    let line = format!("{} git status; rm -rf x\n", concat!("git ", "허용:"));
    let output = hk.run(&["board", "git-grant", "--session", SESSION, "--cwd", &hk.home()], line.as_bytes());
    assert_eq!(output.code, 1, "{output:?}");
    assert!(output.stdout.is_empty() && output.stderr.starts_with("[중단] `git status; rm -rf x`: 셸 연산자"), "{output:?}");
    assert_eq!(hk.tree(), before);
}

// ── 큰 입력 ─────────────────────────────────────────────────────────────

#[test]
fn huge_and_deep_inputs_end_with_a_verdict_or_a_no_verdict_line() {
    let hk = Hk::new("hook-huge");
    let big = bash(&hk.home(), &format!("echo {}", "x".repeat(8 * 1024 * 1024)));
    let output = hk.claude("git-check", &big);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_codex_line(&hk.codex("PreToolUse", &nested(129)));
    assert_codex_line(&hk.codex("PreToolUse", &big));
}

// ── 쓰기 실패와 종료 코드(F-001) ─────────────────────────────────────────

/// 쓰기 실패 표의 한 행 — 진입, 표준 입력, 표준 출력 가득 참·표준 오류 가득 참·표준 출력 읽는 쪽 닫힘 때의 종료 코드.
struct WriteCase {
    name: &'static str,
    args: Vec<String>,
    stdin: Vec<u8>,
    codes: [i32; 3],
}

#[cfg(unix)]
const STDOUT_FULL: usize = 0;
const STDERR_FULL: usize = 1;
const STDOUT_CLOSED: usize = 2;

fn write_cases(hk: &Hk) -> Vec<WriteCase> {
    let strings = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    let home = hk.home();
    let transcript = hk.transcript("t150k.jsonl", 150_000);
    let ctx_input = claude_payload(&home, "Read", r#"{"file_path": "x"}"#, &format!(r#", "transcript_path": {}"#, json_text(&transcript)));
    let status = format!(r#"{{"model": {{"id": "{FIXTURE_MODEL}"}}, "context_window": {{"current_usage": {{"input_tokens": 150000}}}}}}"#);
    let compact = format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "PreCompact", "trigger": "auto"}}"#);
    let subagent = format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "SubagentStart", "agent_type": "default", "agent_id": "sa-1"}}"#);
    let wire_context = br#"{"version": 1, "tokens": 150000, "model": "fixture-model", "main_thread": true, "boundary": null}"#.to_vec();
    // 막는 진입: Claude 가드는 2 가 막음, 0 은 출력의 판정을 읽음. OpenCode·board 기계 입력은 0 밖이 막음. Codex 는 언제나 0.
    vec![
        WriteCase { name: "Claude git-check 거부", args: strings(&["hook", "claude", "git-check"]), stdin: bash(&home, &deny_command(hk)), codes: [2, 0, 0] },
        WriteCase { name: "Claude git-check 판정 실패", args: strings(&["hook", "claude", "git-check"]), stdin: b"[]".to_vec(), codes: [2, 2, 2] },
        WriteCase { name: "Claude delegate-channel 판정 실패", args: strings(&["hook", "claude", "delegate-channel"]), stdin: b"[]".to_vec(), codes: [2, 2, 2] },
        WriteCase { name: "Codex PreToolUse 거부", args: strings(&["hook", "codex", "PreToolUse"]), stdin: bash(&home, &deny_command(hk)), codes: [0, 0, 0] },
        WriteCase { name: "Codex PreToolUse 판정 실패", args: strings(&["hook", "codex", "PreToolUse"]), stdin: Vec::new(), codes: [0, 0, 0] },
        WriteCase { name: "Codex PreCompact 압축 기록", args: strings(&["hook", "codex", "PreCompact"]), stdin: compact.into_bytes(), codes: [0, 0, 0] },
        WriteCase { name: "Codex SubagentStart 관측", args: strings(&["hook", "codex", "SubagentStart"]), stdin: subagent.into_bytes(), codes: [0, 0, 0] },
        WriteCase { name: "Codex features", args: strings(&["hook", "codex", "features"]), stdin: Vec::new(), codes: [0, 0, 0] },
        WriteCase {
            name: "OpenCode delegate-channel 판정",
            args: strings(&["hook", "opencode", "delegate-channel", "--role", "developer", "--cwd", &home]),
            stdin: Vec::new(),
            codes: [1, 0, 0],
        },
        WriteCase {
            name: "OpenCode delegate-channel 상대 cwd 거절",
            args: strings(&["hook", "opencode", "delegate-channel", "--role", "developer", "--cwd", "rel"]),
            stdin: Vec::new(),
            codes: [1, 1, 1],
        },
        WriteCase { name: "board hook-tool 거부", args: strings(&["board", "hook-tool", "--session", "O-main"]), stdin: hook_tool_input(hk, &deny_command(hk), None), codes: [1, 0, 0] },
        WriteCase { name: "board hook-tool 입력 형식 오류", args: strings(&["board", "hook-tool", "--session", "O-main"]), stdin: b"[1]".to_vec(), codes: [2, 1, 2] },
        WriteCase {
            name: "board hook-context",
            args: strings(&["board", "hook-context", "--harness", "opencode", "--session", "O-main"]),
            stdin: wire_context,
            codes: [1, 0, 0],
        },
        // 막지 않는 진입: 0·1 만(2 는 Claude Code 가 도구 호출을 막는다).
        WriteCase { name: "Claude ctx 안내", args: strings(&["hook", "claude", "ctx"]), stdin: ctx_input, codes: [1, 0, 0] },
        WriteCase { name: "Claude statusline", args: strings(&["hook", "claude", "statusline"]), stdin: status.into_bytes(), codes: [1, 0, 0] },
    ]
}

fn check_write_case(hk: &Hk, case: &WriteCase, streams: Streams, column: usize) {
    let args: Vec<&str> = case.args.iter().map(String::as_str).collect();
    let output = hk.run_streams(&args, &case.stdin, streams);
    assert_eq!(output.code, case.codes[column], "{} {streams:?}: {output:?}", case.name);
    if args[..2] == ["hook", "codex"] {
        assert!(output.stderr.is_empty(), "Codex 는 표준 오류 0바이트: {} {output:?}", case.name);
    }
    if output.code == 2 && args[..2] == ["hook", "claude"] {
        assert_eq!(output.stderr.lines().count(), usize::from(column != STDERR_FULL), "가드 판정 실패 글은 한 줄: {} {output:?}", case.name);
    }
}

/// 표준 출력 쓰기가 실패해도(가득 찬 장치) 진입이 정한 종료 코드가 그대로다 — Claude 가드는 2, Codex 는 0 과 표준 오류 0바이트, 그 밖은 1.
#[cfg(unix)]
#[test]
fn stdout_write_failure_keeps_the_guard_and_codex_exit_codes() {
    let hk = Hk::new("hook-stdout-full");
    for case in write_cases(&hk) {
        check_write_case(&hk, &case, Streams::StdoutFull, STDOUT_FULL);
    }
    let deny = hk.run_streams(&["hook", "claude", "git-check"], &bash(&hk.home(), &deny_command(&hk)), Streams::StdoutFull);
    assert!(deny.stderr.starts_with("[git-check/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(출력: 표준 출력에 쓰지 못했다: "), "{deny:?}");
}

/// 표준 오류 쓰기가 실패해도 막는 진입은 허용(Claude 0, 그 밖 0)으로 읽히는 종료 코드를 내지 않는다.
#[cfg(unix)]
#[test]
fn stderr_full_device_keeps_every_entry_exit_code() {
    let hk = Hk::new("hook-stderr-full");
    for case in write_cases(&hk) {
        check_write_case(&hk, &case, Streams::StderrFull, STDERR_FULL);
    }
    // 한도 기록 없는 PreToolUse 는 표준 오류에만 쓴다 — 쓰지 못하면 막지 않는 1.
    let no_budget = Hk::new("hook-stderr-full-budget");
    std::fs::remove_file(no_budget.path(".project_manager/.local/ctx-budget.json")).unwrap();
    let transcript = no_budget.transcript("t.jsonl", 1_000);
    let input = claude_payload(&no_budget.home(), "Read", r#"{"file_path": "x"}"#, &format!(r#", "transcript_path": {}"#, json_text(&transcript)));
    assert_eq!(no_budget.run_streams(&["hook", "claude", "ctx"], &input, Streams::StderrFull).code, 1);
}

/// 표준 출력의 읽는 쪽이 먼저 끝나면(닫힌 파이프) 출력을 버리고 진입의 종료 코드로 끝난다(설계 D10).
#[test]
fn closed_stdout_reader_keeps_every_entry_exit_code() {
    let hk = Hk::new("hook-stdout-closed");
    for case in write_cases(&hk) {
        check_write_case(&hk, &case, Streams::StdoutClosed, STDOUT_CLOSED);
    }
}

// ── OpenCode 위임 채널(F-004) ────────────────────────────────────────────

#[test]
fn opencode_delegate_channel_refuses_a_relative_cwd() {
    let hk = Hk::new("hook-oc-cwd");
    let relative = hk.run(&["hook", "opencode", "delegate-channel", "--role", "developer", "--cwd", "rel"], b"");
    assert_eq!((relative.code, relative.stdout.as_slice(), relative.stderr.as_str()), (1, &b""[..], "[중단] --cwd 는 절대경로여야 한다\n"));
    let absolute = hk.run(&["hook", "opencode", "delegate-channel", "--role", "developer", "--cwd", &hk.home()], b"");
    assert_eq!((absolute.code, absolute.stderr.as_str()), (0, ""), "{absolute:?}");
    assert_eq!(absolute.stdout.iter().filter(|byte| **byte == b'\n').count(), 1, "{absolute:?}");
    assert!(absolute.json().get("verdict").is_some(), "{absolute:?}");
}

// ── 조립하는 글의 바깥 값(F-003 전수) ────────────────────────────────────

/// 하네스 설정이 준 인자(Claude 진입 이름, Codex 이벤트)가 글에 들어갈 때 줄 나눔·제어 문자가 그대로 나가지 않는다.
#[test]
fn argument_values_in_assembled_text_are_folded() {
    let hk = Hk::new("hook-fold");
    let unknown = hk.claude("x\x1b[31m\ny", b"{}");
    assert_eq!(unknown.code, 1, "{unknown:?}");
    assert_eq!(unknown.stderr, "[중단] 모르는 Claude 훅 이름: x [31m y (ctx·git-check·delegate-channel·statusline·stop)\n");
    let codex = hk.codex("St\nop\x1b", b"{}");
    assert_codex_line(&codex);
    let message = codex.json().get("systemMessage").and_then(JValue::as_str).unwrap().to_string();
    assert!(message.contains("adapter-fallback: dispatch:St op\\u001b 판정 불가("), "{message}");
}

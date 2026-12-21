//! 맞춘 판 기록이 이 pm 과 다른 홈의 훅 진입(T-1162, T-1181 AT-014) — 기록이 새 판이거나, 없거나, 꼴이 틀려도 훅 진입은 멈추지 않고
//! 평소 판정을 돌린다(사용자 결정 2026-12-16, PM 확인 T2-1). 경고는 보이는 통로에만 낸다: Claude `git-check` 응답의 `systemMessage`(세션
//! 1회), 상태줄 꼬리(매번), Codex `UserPromptSubmit`·`PreToolUse` 응답(세션 1회), OpenCode `board hook-tool` 의 표준 오류(세션 1회), git
//! 훅의 표준 오류(매번). 사람이 부르는 명령은 `[중단]` 과 1 이다. 기록이 옛 판이면 훅은 경고도 맞추기도 하지 않는다(다음 사람 명령이
//! 맞춘다).
//!
//! 같은 홈에서 판이 맞을 때(세션 A)와 어긋났을 때(세션 B)를 견준다. 경고를 뺀 출력은 같아야 한다. 하네스는 띄우지 않는다(PATH 는
//! 실제 하네스 폴더를 뺀 것).

use crate::common;

use common::verify_home::{Fake, VerifyHome};
use common::{hermetic, Run};
use pm_core::hook_rules::{statusline_with_notice, PIN_DRIFT_STATUSLINE};
use pm_infra::engine_pin_store::hook_record_warning;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// 기록을 이 pm 과 다르게 하는 넷.
#[derive(Clone, Copy, Debug)]
enum Drift {
    /// 판이 같고 커밋만 다르다(옛 판).
    Behind,
    /// 주 번호가 하나 높다(새 판).
    Ahead,
    Missing,
    Malformed,
}

/// `pm --home <홈> <args…>` 를 홈 뿌리(git 훅은 슬롯)에서 표준 입력 `stdin` 으로 띄운다.
fn pm(v: &VerifyHome, cwd: &Path, args: &[&str], stdin: &[u8]) -> Run {
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &v.home.tmp);
    cmd.arg("--home").arg(&v.home.root).args(args).current_dir(cwd);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    // 입력을 다 읽기 전에 답하고 끝나는 진입도 있다(닫힌 파이프는 시험 결과가 아니다).
    let _ = pipe.write_all(stdin);
    drop(pipe);
    let output = child.wait_with_output().unwrap();
    Run {
        code: output.status.code().expect("종료 코드"),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn home_text(v: &VerifyHome) -> String {
    dumps_str(&v.home.root.display().to_string())
}

fn prompt(v: &VerifyHome, session: &str) -> Vec<u8> {
    format!(r#"{{"session_id": "{session}", "hook_event_name": "UserPromptSubmit", "prompt": "hi", "cwd": {}}}"#, home_text(v)).into_bytes()
}

fn bash(v: &VerifyHome, session: &str, event: &str) -> Vec<u8> {
    format!(r#"{{"session_id": "{session}", "hook_event_name": "{event}", "cwd": {}, "tool_name": "Bash", "tool_input": {{"command": "git status"}}}}"#, home_text(v))
        .into_bytes()
}

fn statusline() -> &'static [u8] {
    br#"{"model": {"id": "fixture-model"}, "context_window": {"current_usage": {"input_tokens": 1000}}}"#
}

fn hook_tool(v: &VerifyHome) -> Vec<u8> {
    format!(
        r#"{{"version": 1, "cwd": {}, "tool_name": "bash", "tool_input": {{"command": "git status"}}, "shell_command": "git status", "shell": "bash", "main_thread": true, "context": null, "recall": null}}"#,
        home_text(v)
    )
    .into_bytes()
}

const HOOK_CONTEXT: &[u8] = br#"{"version": 1, "tokens": 1000, "model": null, "main_thread": true, "boundary": null}"#;

fn pin_path(v: &VerifyHome) -> std::path::PathBuf {
    v.home.root.join(".project_manager").join("engine.pin")
}

/// 기록을 `drift` 대로 바꾼다.
fn drift_pin(v: &VerifyHome, drift: Drift) {
    let path = pin_path(v);
    let pinned = std::fs::read_to_string(&path).unwrap();
    let running = pm_cli::engine_identity();
    match drift {
        Drift::Behind => std::fs::write(&path, pinned.replace(&format!("commit={}", running.commit), &format!("commit={}", "e".repeat(40)))).unwrap(),
        Drift::Ahead => {
            let major: u64 = running.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
            std::fs::write(&path, pinned.replace(&format!("version={}", running.version), &format!("version=v{}.0.0", major + 1))).unwrap();
        }
        Drift::Missing => std::fs::remove_file(&path).unwrap(),
        Drift::Malformed => std::fs::write(&path, format!("{pinned}extra=1\n")).unwrap(),
    }
}

/// JSON 응답에서 경고 줄을 뺀 값 — `systemMessage` 가 경고 하나면 그 키를, 경고로 시작하면 그 줄을 뺀다. `suppressOutput` 은 견주지
/// 않는다(경고 봉투가 더한다).
fn without_warning(text: &str, warning: &str) -> JValue {
    let JValue::Obj(pairs) = loads(text.trim_end()).unwrap_or_else(|error| panic!("{error:?}: {text}")) else { panic!("JSON 객체가 아니다: {text}") };
    let mut kept = Vec::new();
    for (key, value) in pairs {
        match (key.as_str(), value.as_str()) {
            ("suppressOutput", _) => {}
            ("systemMessage", Some(message)) if message == warning => {}
            ("systemMessage", Some(message)) if message.starts_with(&format!("{warning}\n")) => {
                kept.push((key, JValue::Str(message[warning.len() + 1..].to_string())));
            }
            _ => kept.push((key, value)),
        }
    }
    JValue::Obj(kept)
}

/// 빈 출력은 빈 객체로 본다(Claude 가드가 낼 것이 없으면 0바이트다).
fn json_or_empty(text: &str) -> JValue {
    if text.is_empty() { JValue::Obj(Vec::new()) } else { without_warning(text, "\u{0}") }
}

/// 판이 맞는 홈의 기준 출력(세션 A).
struct Baseline {
    claude_prompt: Run,
    claude_bash: Run,
    claude_ctx: Run,
    statusline: Run,
    codex_prompt: Run,
    codex_tool: Run,
    codex_post: Run,
    hook_tool: Run,
    hook_context: Run,
    pre_commit: Run,
}

fn baseline(v: &VerifyHome) -> Baseline {
    let root = v.home.root.clone();
    Baseline {
        claude_prompt: pm(v, &root, &["hook", "claude", "git-check"], &prompt(v, "A")),
        claude_bash: pm(v, &root, &["hook", "claude", "git-check"], &bash(v, "A", "PreToolUse")),
        claude_ctx: pm(v, &root, &["hook", "claude", "ctx"], &prompt(v, "A")),
        statusline: pm(v, &root, &["hook", "claude", "statusline"], statusline()),
        codex_prompt: pm(v, &root, &["hook", "codex", "UserPromptSubmit"], &prompt(v, "A")),
        codex_tool: pm(v, &root, &["hook", "codex", "PreToolUse"], &bash(v, "A", "PreToolUse")),
        codex_post: pm(v, &root, &["hook", "codex", "PostToolUse"], &bash(v, "A", "PostToolUse")),
        hook_tool: pm(v, &root, &["board", "hook-tool", "--session", "A"], &hook_tool(v)),
        hook_context: pm(v, &root, &["board", "hook-context", "--harness", "opencode", "--session", "A"], HOOK_CONTEXT),
        pre_commit: pm(v, &v.slot, &["hook", "git", "pre-commit", "--repo", "app"], b""),
    }
}

/// 가드 훅 셋(Claude `git-check`, OpenCode `hook-tool`, git `pre-commit`)은 어긋남 셋 모두에서 판정대로 끝나고 경고를 낸다.
fn check_guards(v: &VerifyHome, base: &Baseline, warning: &str, session: &str) {
    let root = v.home.root.clone();
    let first = pm(v, &root, &["hook", "claude", "git-check"], &prompt(v, session));
    assert_eq!((first.code, first.err.as_str()), (base.claude_prompt.code, base.claude_prompt.err.as_str()), "{first:?}");
    let message = loads(first.out.trim_end()).unwrap().get("systemMessage").and_then(JValue::as_str).map(str::to_string);
    assert!(message.as_deref().is_some_and(|message| message.starts_with(warning)), "{first:?}");
    assert_eq!(without_warning(&first.out, warning), json_or_empty(&base.claude_prompt.out), "{first:?}");
    let again = pm(v, &root, &["hook", "claude", "git-check"], &bash(v, session, "PreToolUse"));
    assert_eq!((again.code, again.out.as_str(), again.err.as_str()), (base.claude_bash.code, base.claude_bash.out.as_str(), base.claude_bash.err.as_str()));

    let tool_session = format!("{session}-tool");
    let tool = pm(v, &root, &["board", "hook-tool", "--session", &tool_session], &hook_tool(v));
    assert_eq!((tool.code, tool.out.as_str()), (base.hook_tool.code, base.hook_tool.out.as_str()), "{tool:?}");
    assert_eq!(tool.err, format!("{warning}\n{}", base.hook_tool.err));
    let tool_again = pm(v, &root, &["board", "hook-tool", "--session", &tool_session], &hook_tool(v));
    assert_eq!((tool_again.code, tool_again.out.as_str(), tool_again.err.as_str()), (base.hook_tool.code, base.hook_tool.out.as_str(), base.hook_tool.err.as_str()));

    for _every_time in 0..2 {
        let commit = pm(v, &v.slot, &["hook", "git", "pre-commit", "--repo", "app"], b"");
        assert_eq!((commit.code, commit.out.as_str()), (base.pre_commit.code, base.pre_commit.out.as_str()), "{commit:?}");
        assert_eq!(commit.err, format!("{warning}\n{}", base.pre_commit.err));
    }
}

/// 옛 판 기록 홈: 훅 출력은 기준과 바이트가 같고(경고 없음) 기록과 홈 파일을 바꾸지 않는다.
fn check_behind(v: &VerifyHome, base: &Baseline) {
    let root = v.home.root.clone();
    let pinned = std::fs::read(pin_path(v)).unwrap();
    let same = |run: Run, expected: &Run| assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (expected.code, expected.out.as_str(), expected.err.as_str()));
    same(pm(v, &root, &["hook", "claude", "git-check"], &prompt(v, "B")), &base.claude_prompt);
    same(pm(v, &root, &["hook", "claude", "statusline"], statusline()), &base.statusline);
    same(pm(v, &root, &["board", "hook-tool", "--session", "B-tool"], &hook_tool(v)), &base.hook_tool);
    same(pm(v, &v.slot, &["hook", "git", "pre-commit", "--repo", "app"], b""), &base.pre_commit);
    assert_eq!(std::fs::read(pin_path(v)).unwrap(), pinned, "훅은 맞추지 않는다");
}

#[test]
fn hooks_warn_and_keep_judging_when_the_pin_drifts() {
    for drift in [Drift::Behind, Drift::Ahead, Drift::Missing, Drift::Malformed] {
        let v = VerifyHome::new(&format!("pin-drift-{drift:?}").to_lowercase(), Fake::Pass);
        let root = v.home.root.clone();
        let base = baseline(&v);
        for run in [&base.claude_prompt, &base.claude_bash, &base.codex_prompt, &base.codex_tool, &base.hook_tool, &base.hook_context, &base.statusline] {
            assert_eq!(run.code, 0, "{run:?}");
        }
        drift_pin(&v, drift);
        if matches!(drift, Drift::Behind) {
            assert_eq!(hook_record_warning(&root, &pm_cli::engine_identity()).unwrap(), None);
            check_behind(&v, &base);
            continue;
        }
        let warning = hook_record_warning(&root, &pm_cli::engine_identity()).unwrap().expect("경고");
        assert!(warning.starts_with("[경고] "), "{warning}");
        check_guards(&v, &base, &warning, "B");
        if !matches!(drift, Drift::Ahead) {
            continue;
        }

        // Claude `ctx` 는 경고하지 않는다(`git-check` 가 같은 사용자 글에서 낸다).
        let ctx = pm(&v, &root, &["hook", "claude", "ctx"], &prompt(&v, "C"));
        assert_eq!((ctx.code, ctx.out.as_str(), ctx.err.as_str()), (base.claude_ctx.code, base.claude_ctx.out.as_str(), base.claude_ctx.err.as_str()));
        // 상태줄은 매번 꼬리를 단다.
        for _every_time in 0..2 {
            let line = pm(&v, &root, &["hook", "claude", "statusline"], statusline());
            assert_eq!((line.code, line.out.clone()), (0, statusline_with_notice(&base.statusline.out, PIN_DRIFT_STATUSLINE)), "{line:?}");
        }
        // Codex: 사용자 글에서 세션 1회, 같은 세션의 도구 호출에는 없다. 사후 이벤트는 첫 호출이어도 없다.
        let codex_prompt = pm(&v, &root, &["hook", "codex", "UserPromptSubmit"], &prompt(&v, "D"));
        assert_eq!((codex_prompt.code, codex_prompt.err.as_str()), (0, ""), "{codex_prompt:?}");
        let message = loads(codex_prompt.out.trim_end()).unwrap().get("systemMessage").and_then(JValue::as_str).map(str::to_string);
        assert!(message.as_deref().is_some_and(|message| message.starts_with(&warning)), "{codex_prompt:?}");
        assert_eq!(without_warning(&codex_prompt.out, &warning), without_warning(&base.codex_prompt.out, &warning));
        let codex_tool = pm(&v, &root, &["hook", "codex", "PreToolUse"], &bash(&v, "D", "PreToolUse"));
        assert_eq!(codex_tool.out, base.codex_tool.out);
        let codex_post = pm(&v, &root, &["hook", "codex", "PostToolUse"], &bash(&v, "E", "PostToolUse"));
        assert_eq!(codex_post.out, base.codex_post.out);
        // OpenCode `hook-context` 는 경고하지 않는다.
        let context = pm(&v, &root, &["board", "hook-context", "--harness", "opencode", "--session", "F"], HOOK_CONTEXT);
        assert_eq!((context.code, context.out.as_str(), context.err.as_str()), (base.hook_context.code, base.hook_context.out.as_str(), ""), "{context:?}");
        // 사람 명령은 멈춘다.
        let human = pm(&v, &root, &["board", "list"], b"");
        assert!(human.code == 1 && human.err.starts_with("[중단] 이 프로젝트는 pm ") && human.out.is_empty(), "{human:?}");
    }
}

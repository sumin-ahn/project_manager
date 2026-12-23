//! `pm log ctx-guidance|snapshot` 와 압축 경계 `pm log checkpoint` 명령 시험(T-1146 설계 5장·표 10-2·11장).
//!
//! Python `test_pm_log.py`·`test_ctx_continuity_guidance.py`·`test_machine_output_encoding.py` 의 명령 쪽 옮김·바꿔 옮김과 다른 동작
//! 1·3·5~8·10·15 의 명령 시험이다. 프로세스 안 실행은 언제나 `--home <임시 홈>` 이고, 실행 파일을 띄우는 시험도 `--home` 과 지운
//! 환경으로 띄운다. git 은 작업 폴더 안 설정만 읽는다.

use crate::common;
use crate::logadr_support;

use common::{engine_env, Run};
use logadr_support::*;
use pm_core::ctx_recovery::{
    build_ctx_guard_guidance, hook_envelope, GuidanceLevel, CTX_GUARD_REQUIRED_EXPRESSIONS, PRECOMPACT_BREADCRUMB, SNAPSHOT_HEARSAY_WARNING,
    SNAPSHOT_IDENTITY_HEADING,
};
use pm_core::log_entries::split_entries;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_pycompat::pyjson::{loads, JValue};
use std::ffi::OsString;
use std::io::Write;
use std::sync::{Arc, Mutex};

const LOG: &str = ".project_manager/wiki/log/current.md";
const CTX_STOP: &str = ".project_manager/.local/ctx-stop";
const LEASES: &str = ".project_manager/.local/worktree-leases.json";
const LEVELS: [&str; 4] = ["warn", "warn2", "final", "precompact"];
/// Python 시험의 끝맺음 낱말(금지).
const FORBIDDEN: [&str; 3] = ["마무리", "새 작업을 시작하지", "현재 서사 기록을 우선"];
/// 옛 명령 표기(다른 동작 1).
const LEGACY_NOTATION: [&str; 5] = ["python3", "pm_log.py", "pm_delegate.py", "py -3", "pm-config"];
const UNRESOLVED_TAIL: &str = ". 재주입 생략. 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.\n";

fn level(name: &str) -> GuidanceLevel {
    name.parse().unwrap()
}

fn entries(h: &LHome) -> usize {
    split_entries(&h.log()).1.len()
}

fn markers(h: &LHome, prefix: &str) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(h.path(CTX_STOP)) else { return Vec::new() };
    let mut names: Vec<String> = read.map(|entry| entry.unwrap().file_name().into_string().unwrap()).filter(|name| name.starts_with(prefix)).collect();
    names.sort();
    names
}

/// 세션 `s-<이름>` 이 연 task 들과 그 pm_state 를 둔 홈.
fn session_home(tag: &str, tasks: &[&str]) -> LHome {
    let h = LHome::new(tag);
    let sessions: Vec<String> = tasks.iter().map(|task| format!("s-{task}")).collect();
    let rows: Vec<(&str, &str)> = tasks.iter().copied().zip(sessions.iter().map(String::as_str)).collect();
    h.write(LEASES, &format!(r#"{{"leases": [], {}}}"#, common::open_tasks(&rows)));
    for task in tasks {
        h.write(&format!(".project_manager/.local/tasks/{task}/pm_state.md"), &format!("# {task}\n"));
    }
    h
}

/// snapshot 용 — 세션 홈을 git 저장소로(PM 홈 작업 중 변경 조회 대상).
fn snapshot_home(tag: &str) -> LHome {
    let h = session_home(tag, &["main"]);
    h.git_init();
    h
}

fn checkpoint(h: &LHome, extra: &[&str]) -> Run {
    let mut args = vec!["log", "checkpoint", "--trigger", "compaction"];
    args.extend_from_slice(extra);
    h.run(&args)
}

/// 표준 출력 sink 를 고른 프로세스 안 실행(코드 페이지 시험).
fn run_with_stdout_encoding(h: &LHome, args: &[&str], encoding: Encoding) -> (i32, Vec<u8>) {
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let stdout = Shared::default();
    let out = Out::new(
        Sink { writer: Box::new(stdout.clone()), terminal: true, encoding },
        Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 },
    );
    let mut argv: Vec<OsString> = vec!["pm".into(), "--home".into(), h.root.as_os_str().to_os_string()];
    argv.extend(args.iter().map(OsString::from));
    let code = pm_cli::main_with(argv, &h.root, &engine_env(&h.tmp), &out, pm_cli::Input::closed(), &CLOCK, &real_git);
    out.flush();
    let code = format!("{code:?}").chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
    let bytes = stdout.0.lock().unwrap().clone();
    (code, bytes)
}

fn real_git(real: RealGit<'_>) -> Box<dyn GitRunner + '_> {
    Box::new(real)
}

/// 코드 페이지 흉내 — ASCII 밖 글자를 `?` 로 바꾼다.
fn fake_code_page(_cp: u32, text: &str) -> std::io::Result<Option<Vec<u8>>> {
    Ok(Some(text.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect()))
}

// ── ctx-guidance ──

/// `test_required_expression_matrix_matches_direct_renderer_and_raw_cli`(4) — 명령 글이 엔진 글과 같고 필수 표현이 있고 금지 표현이 없다.
#[test]
fn ctx_guidance_matches_direct_renderer_for_each_level() {
    let h = LHome::new("ctxg-levels");
    for name in LEVELS {
        let run = h.ok(&["log", "ctx-guidance", "--level", name, "--used-pct", "82", "--precompact-at-pct", "80"]);
        let direct = build_ctx_guard_guidance(level(name), Some(82), Some(80));
        assert_eq!(run.out, format!("{direct}\n"));
        assert!(CTX_GUARD_REQUIRED_EXPRESSIONS.iter().all(|required| direct.contains(required)), "{name}");
        assert!(FORBIDDEN.iter().all(|forbidden| !run.out.contains(forbidden)), "{name}");
        assert!(run.err.is_empty());
    }
}

/// `test_codex_json_payload_is_engine_owned_shared_value` — `--json` 은 봉투 한 줄(UTF-8 그대로).
#[test]
fn ctx_guidance_json_is_single_envelope_line() {
    let h = LHome::new("ctxg-json");
    let run = h.ok(&["log", "ctx-guidance", "--level", "precompact", "--json"]);
    let text = build_ctx_guard_guidance(GuidanceLevel::Precompact, None, None);
    assert_eq!(run.out, format!("{}\n", hook_envelope(&text, false)));
    assert_eq!(run.out.matches('\n').count(), 1);
    let payload = loads(run.out.trim_end()).unwrap();
    assert_eq!(payload.get("systemMessage").and_then(JValue::as_str), Some(text.as_str()));
    assert_eq!(payload.get("suppressOutput"), Some(&JValue::Bool(false)));
    assert!(run.out.contains("컨텍스트"), "ensure_ascii 거짓 — 한글이 그대로");
}

/// `test_ctx_guidance_takes_used_and_precompact_at` 바꿔 옮김 — 실행 파일로. final 만 비율을 싣고, 없앤 인자는 2.
#[test]
fn ctx_guidance_binary_takes_used_and_precompact_at() {
    let h = LHome::new("ctxg-bin");
    let run = h.run_bin(&["log", "ctx-guidance", "--level", "final", "--used-pct", "82", "--precompact-at-pct", "80"], &[], None);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("컨텍스트 사용 82% (압축 임박 경고 80% 이상)"));
    assert_eq!(run.out.trim_end_matches('\n'), build_ctx_guard_guidance(GuidanceLevel::Final, Some(82), Some(80)));
    assert!(!build_ctx_guard_guidance(GuidanceLevel::Warn, Some(72), Some(80)).contains("압축 임박 경고"));
    for retired in [["--remaining-pct", "18"], ["--stop-pct", "20"]] {
        let refused = h.run_bin(&["log", "ctx-guidance", "--level", "final", "--used-pct", "82", retired[0], retired[1]], &[], None);
        assert_eq!(refused.code, 2, "{refused:?}");
        assert!(refused.err.contains(retired[0]), "{refused:?}");
    }
}

/// `test_pm_log_ctx_guidance_json_payload_is_utf8`·`test_human_text_path_of_the_same_command_is_not_utf8` 바꿔 옮김 — 표준 출력이 코드
/// 페이지여도 `--json` 은 UTF-8 바이트, 글 경로는 코드 페이지로 바뀐다.
#[test]
fn ctx_guidance_json_is_utf8_and_text_path_follows_code_page() {
    let h = LHome::new("ctxg-cp");
    let code_page = || Encoding::CodePage { cp: 949, exact: fake_code_page };
    let (code, json) = run_with_stdout_encoding(&h, &["log", "ctx-guidance", "--level", "warn", "--json"], code_page());
    assert_eq!(code, 0);
    let text = build_ctx_guard_guidance(GuidanceLevel::Warn, None, None);
    assert_eq!(String::from_utf8(json).unwrap(), format!("{}\n", hook_envelope(&text, false)));
    let (code, human) = run_with_stdout_encoding(&h, &["log", "ctx-guidance", "--level", "warn"], code_page());
    assert_eq!(code, 0);
    assert!(std::str::from_utf8(&human).unwrap().contains('?') && !std::str::from_utf8(&human).unwrap().contains("컨텍스트"));
}

/// 틀린 값은 2 — 모르는 구간, 구간 없음, 정수 아님, i64 밖(다른 동작 15). 음수와 Python `int()` 꼴은 받는다.
#[test]
fn ctx_guidance_value_errors_are_usage_errors() {
    let h = LHome::new("ctxg-bad");
    for args in [
        &["log", "ctx-guidance", "--level", "stop"][..],
        &["log", "ctx-guidance"],
        &["log", "ctx-guidance", "--level", "warn", "--used-pct", "8.5"],
        &["log", "ctx-guidance", "--level", "final", "--precompact-at-pct", "x"],
        &["log", "ctx-guidance", "--level", "warn", "--used-pct", "99999999999999999999"],
    ] {
        assert_usage_error(&h.run(args));
    }
    let negative = h.ok(&["log", "ctx-guidance", "--level", "warn", "--used-pct", "-5"]);
    assert_eq!(negative.out, format!("{}\n", build_ctx_guard_guidance(GuidanceLevel::Warn, Some(-5), None)));
    let spaced = h.ok(&["log", "ctx-guidance", "--level", "warn", "--used-pct", " +7_5 "]);
    assert_eq!(spaced.out, format!("{}\n", build_ctx_guard_guidance(GuidanceLevel::Warn, Some(75), None)));
}

/// 안내는 아무것도 쓰지 않고 옛 명령 표기가 없다(다른 동작 1).
#[test]
fn ctx_guidance_writes_nothing_and_has_no_legacy_notation() {
    let h = LHome::new("ctxg-zero");
    let before = h.tree();
    for name in LEVELS {
        for json in [false, true] {
            let mut args = vec!["log", "ctx-guidance", "--level", name, "--used-pct", "92", "--precompact-at-pct", "80"];
            if json {
                args.push("--json");
            }
            let run = h.ok(&args);
            assert!(LEGACY_NOTATION.iter().all(|old| !run.out.contains(old)), "{name}: {}", run.out);
        }
    }
    assert_eq!(h.tree(), before);
}

// ── checkpoint (압축 경계) ──

/// `test_cmd_checkpoint_appends_explicit_compaction_trigger` — `--task` 와 압축 계기로 빈 양식 한 건.
#[test]
fn checkpoint_appends_explicit_compaction_trigger() {
    let h = LHome::new("cp-explicit");
    h.set_log(&format!("{LOG_HEADER}## [2026-06-10] ticket | T-0001 첫 작업\n본문 A\n"));
    let run = checkpoint(&h, &["--task", "orch-dev-T0547"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.out, "✓ checkpoint append: task=orch-dev-T0547 · trigger=compaction\n");
    assert_eq!(run.err, "[pm-checkpoint] boundary/phase 식별자 없음 — dedup 없이 durable checkpoint를 기록합니다.\n");
    let log = h.log();
    assert!(log.contains("본문 A") && log.contains("checkpoint | (task:orch-dev-T0547) — compaction"));
    assert!(log.contains("- 구간: <직전 기록 경계 이후>") && log.contains("- 서사: <PM 손>"));
    assert_eq!(entries(&h), 2);
}

/// Claude 꼴(세션·경계·breadcrumb) 첫 번째는 덧붙임, 같은 경계 두 번째는 dedup skip.
#[test]
fn checkpoint_claude_shape_then_dedup_skip() {
    let h = session_home("cp-claude", &["main"]);
    let args = ["--session-id", "s-main", "--boundary-id", "claude-s-main-1", "--breadcrumb"];
    let first = checkpoint(&h, &args);
    assert_eq!((first.code, first.out.as_str(), first.err.as_str()), (0, "✓ checkpoint append: task=main · trigger=compaction\n", ""));
    assert!(h.log().ends_with(&format!("{PRECOMPACT_BREADCRUMB}\n## [2026-12-11] checkpoint | (task:main) — compaction\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n")));
    let log = h.log();
    let second = checkpoint(&h, &args);
    assert_eq!((second.code, second.out.as_str()), (0, "✓ checkpoint dedup skip: task=main · trigger=compaction\n"));
    assert_eq!(h.log(), log);
    assert_eq!(markers(&h, "compact-checkpoint."), ["compact-checkpoint.s-main.claude-s-main-1"]);
}

/// OpenCode 꼴(post 와 경계 ID) — 한 건, phase 가 표식 내용에 남는다.
#[test]
fn checkpoint_opencode_shape_post_with_boundary() {
    let h = session_home("cp-opencode", &["main"]);
    let run = checkpoint(&h, &["--session-id", "s-main", "--boundary-id", "20261027T000000Z-uuid/ses_1", "--phase", "post"]);
    assert_eq!((run.code, run.err.as_str()), (0, ""));
    let names = markers(&h, "compact-checkpoint.");
    assert_eq!(names, ["compact-checkpoint.s-main.20261027T000000Z-uuidses_1"]);
    assert_eq!(h.read(&format!("{CTX_STOP}/{}", names[0])), "compaction checkpoint claimed\nphase=post\n");
}

/// 공백뿐인 경계는 없음 — 경고 뒤 표식 없이 덧붙인다.
#[test]
fn checkpoint_blank_boundary_is_none() {
    let h = LHome::new("cp-blank");
    let run = checkpoint(&h, &["--task", "t1", "--boundary-id", "   "]);
    assert_eq!(run.code, 0);
    assert!(run.err.starts_with("[pm-checkpoint] boundary/phase 식별자 없음"));
    assert!(markers(&h, "").is_empty());
}

/// `--task` 명시 경계는 `task-<이름>` 범위, 세션이 있으면 세션 범위. 공백 세션과 `--task` 는 task 범위.
#[test]
fn checkpoint_scope_key_follows_session_or_task() {
    let h = LHome::new("cp-scope");
    assert_eq!(checkpoint(&h, &["--task", "t1", "--boundary-id", "b10"]).code, 0);
    assert_eq!(checkpoint(&h, &["--task", "t1", "--session-id", "  ", "--boundary-id", "b10"]).out, "✓ checkpoint dedup skip: task=t1 · trigger=compaction\n");
    assert_eq!(checkpoint(&h, &["--task", "t1", "--session-id", "other", "--boundary-id", "b10"]).code, 0);
    assert_eq!(markers(&h, "compact-checkpoint."), ["compact-checkpoint.other.b10", "compact-checkpoint.task-t1.b10"]);
    assert_eq!(entries(&h), 2);
}

/// manual 은 breadcrumb 을 싣고 경계·phase·세션 인자를 보지 않는다.
#[test]
fn checkpoint_manual_breadcrumb_ignores_compaction_args() {
    let h = LHome::new("cp-manual");
    let run = h.run(&["log", "checkpoint", "--task", "t1", "--breadcrumb", "--boundary-id", "b", "--phase", "pre", "--session-id", "x"]);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (0, "✓ checkpoint append: task=t1 · trigger=manual\n", ""));
    assert_eq!(h.log(), format!("{LOG_HEADER}{PRECOMPACT_BREADCRUMB}\n## [2026-12-11] checkpoint | (task:t1) — manual\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n"));
    assert!(!h.exists(CTX_STOP));
}

/// `test_t0953_checkpoint_unresolved_session_fails_loud`(명령 쪽) — 미해소 사유 셋은 표준 오류 한 줄과 1, 쓰기 없음.
#[test]
fn checkpoint_unresolved_session_fails_loud() {
    let h = session_home("cp-unresolved", &["main"]);
    h.write(LEASES, &format!(r#"{{"leases": [], {}}}"#, common::open_tasks(&[("main", "s-main"), ("x", "s-main")])));
    let before = h.tree();
    for (args, reason) in [
        (&[][..], "세션 ID 없음"),
        (&["--session-id", "s-zzz"][..], "이 세션이 연 task 없음 (세션 s-zzz)"),
        (&["--session-id", "s-main"][..], "이 세션이 연 task 여럿 (세션 s-main: main, x)"),
    ] {
        let run = checkpoint(&h, args);
        assert_eq!(run.code, 1, "{run:?}");
        assert_eq!(run.out, "");
        assert_eq!(run.err, format!("[중단] checkpoint 세션 task 미해소: {reason}. --task 이름 을 주거나 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.\n"));
    }
    assert_eq!(h.tree(), before);
}

/// `test_cmd_checkpoint_dedup_io_failure_warns_but_appends`(명령 쪽, 다른 동작 3) — `ctx-stop` 자리가 파일이면 원인을 담은 경고 뒤 덧붙인다.
#[test]
fn checkpoint_ctx_stop_file_warns_and_appends() {
    let h = LHome::new("cp-iofail");
    h.write(CTX_STOP, "x");
    let run = checkpoint(&h, &["--task", "main", "--session-id", "s-1", "--boundary-id", "b-1", "--phase", "post"]);
    assert_eq!((run.code, run.out.as_str()), (0, "✓ checkpoint append: task=main · trigger=compaction\n"));
    assert!(run.err.starts_with("[pm-checkpoint] dedup 기록 I/O 실패 (") && run.err.ends_with(") — durable checkpoint 기록은 계속합니다.\n"), "{run:?}");
    assert_eq!(entries(&h), 1);
}

/// `current.md` 가 없으면 엔진 오류 1(다른 동작 6), 표식도 쓰지 않는다.
#[test]
fn checkpoint_missing_log_is_engine_error() {
    let h = LHome::new("cp-nolog");
    std::fs::remove_file(h.path(LOG)).unwrap();
    let run = checkpoint(&h, &["--task", "main", "--boundary-id", "b"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("기록 파일 없음: ") && run.out.is_empty(), "{run:?}");
    assert!(!h.exists(CTX_STOP));
}

/// UTF-8 아닌 `current.md` 에도 덧붙인다(읽지 않는다, 다른 동작 5).
#[test]
fn checkpoint_non_utf8_log_appends() {
    let h = LHome::new("cp-badutf8");
    h.write_bytes(LOG, b"# Log\n\xff\n");
    let run = checkpoint(&h, &["--task", "main", "--boundary-id", "b"]);
    assert_eq!(run.code, 0, "{run:?}");
    let bytes = std::fs::read(h.path(LOG)).unwrap();
    assert!(bytes.starts_with(b"# Log\n\xff\n\n") && bytes.ends_with("- 서사: <PM 손>\n".as_bytes()));
}

/// `test_cmd_checkpoint_implicit_boundaries_preserve_two_overlapping_sessions` — 경계 없는 pre 둘은 대기 기록 둘, post 둘이 하나씩
/// 소비해 두 건만 남는다.
#[test]
fn checkpoint_implicit_boundaries_preserve_two_overlapping_sessions() {
    let h = LHome::new("cp-implicit");
    for phase in ["pre", "pre"] {
        assert_eq!(checkpoint(&h, &["--task", "main", "--phase", phase]).code, 0);
    }
    assert_eq!(markers(&h, "compact-boundary.task-main.").len(), 2);
    for phase in ["post", "post"] {
        let run = checkpoint(&h, &["--task", "main", "--phase", phase]);
        assert_eq!(run.out, "✓ checkpoint dedup skip: task=main · trigger=compaction\n");
    }
    assert_eq!(entries(&h), 2);
    assert_eq!(markers(&h, "compact-checkpoint.task-main.").len(), 2);
    assert!(markers(&h, "compact-boundary.").is_empty());
}

/// `test_implicit_compaction_boundary_is_not_reused_after_log_archive`(명령 쪽) — `pm log archive` 뒤에도 새 경계는 옛 표식과 겹치지
/// 않아 한 건 덧붙인다. 새 경계 ID 는 UTC 마이크로초 꼴이다.
#[test]
fn implicit_boundary_is_not_reused_after_log_archive() {
    let h = LHome::new("cp-archive");
    checkpoint(&h, &["--task", "main", "--session-id", "session-archive", "--phase", "pre"]);
    checkpoint(&h, &["--task", "main", "--session-id", "session-archive", "--phase", "post"]);
    assert_eq!(h.ok(&["log", "archive", "--keep-last", "1"]).code, 0);
    h.ok(&["log", "archive", "--before", "2100-01-01"]);
    assert_eq!(entries(&h), 0);
    let run = checkpoint(&h, &["--task", "main", "--session-id", "session-archive", "--phase", "pre"]);
    assert_eq!(run.out, "✓ checkpoint append: task=main · trigger=compaction\n");
    assert_eq!(entries(&h), 1);
    let names = markers(&h, "compact-checkpoint.session-archive.");
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|name| name.starts_with("compact-checkpoint.session-archive.implicit-20261210T200000000000Z-")), "{names:?}");
}

/// 같은 명시 경계의 pre 와 post 는 한 건(표식은 pre 가 차지하고 post 는 dedup skip).
#[test]
fn checkpoint_pre_and_post_with_same_boundary_are_one_entry() {
    let h = session_home("cp-prepost", &["main"]);
    let pre = checkpoint(&h, &["--session-id", "s-main", "--boundary-id", "b-7", "--phase", "pre"]);
    let post = checkpoint(&h, &["--session-id", "s-main", "--boundary-id", "b-7", "--phase", "post"]);
    assert_eq!(pre.out, "✓ checkpoint append: task=main · trigger=compaction\n");
    assert_eq!(post.out, "✓ checkpoint dedup skip: task=main · trigger=compaction\n");
    assert_eq!(entries(&h), 1);
    assert_eq!(h.read(&format!("{CTX_STOP}/compact-checkpoint.s-main.b-7")), "compaction checkpoint claimed\nphase=pre\n");
}

/// 실행 파일 두 번(별도 프로세스)도 같은 경계는 한 건이다.
#[test]
fn checkpoint_binary_twice_same_boundary_is_one_entry() {
    let h = session_home("cp-bin", &["main"]);
    let args = ["log", "checkpoint", "--trigger", "compaction", "--session-id", "s-main", "--boundary-id", "b-bin"];
    let first = h.run_bin(&args, &[], None);
    let second = h.run_bin(&args, &[], None);
    assert_eq!((first.code, second.code), (0, 0), "{first:?} {second:?}");
    assert!(first.out.starts_with("✓ checkpoint append") && second.out.starts_with("✓ checkpoint dedup skip"));
    assert_eq!(entries(&h), 1);
}

/// 압축 checkpoint 의 날짜는 그 시계의 현지 날짜(UTC+14·UTC−11).
#[test]
fn compaction_checkpoint_date_is_local_date() {
    for (offset, date) in [(KIRITIMATI, "2026-12-11"), (PAGO_PAGO, "2026-12-10")] {
        let h = LHome::new("cp-date");
        let run = h.run_with(&h.root, &["log", "checkpoint", "--trigger", "compaction", "--task", "t", "--boundary-id", "b"], &Fixed { at: MEASURED_AT, offset });
        assert_eq!(run.code, 0);
        assert!(h.log().contains(&format!("## [{date}] checkpoint | (task:t) — compaction")), "{date}");
    }
}

/// 틀린 `--trigger`·`--phase` 는 2.
#[test]
fn checkpoint_bad_choice_is_usage_error() {
    let h = LHome::new("cp-usage");
    for args in [&["log", "checkpoint", "--trigger", "auto"][..], &["log", "checkpoint", "--trigger", "compaction", "--phase", "mid"]] {
        assert_usage_error(&h.run(args));
    }
    assert_eq!(h.log(), LOG_HEADER);
}

// ── snapshot ──

/// 해소되면 복구 글 그대로(끝 줄바꿈 하나), 절 차례와 명령 표기.
#[test]
fn snapshot_text_has_sections_in_order() {
    let h = snapshot_home("snap-text");
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    assert!(run.out.starts_with(&format!("{SNAPSHOT_IDENTITY_HEADING}\n- task: main\n- 세션: s-main\n")), "{}", run.out);
    assert!(run.out.ends_with("\n") && !run.out.ends_with("\n\n"));
    let headings: Vec<&str> = run.out.lines().filter(|line| line.starts_with("## ")).collect();
    assert_eq!(headings, [SNAPSHOT_IDENTITY_HEADING, "## 전언 경고 (요약 속 단언은 미검증)", "## 기록 위치", "## 진행 중 작업 (기록 실측)", "## 열린 todo (파일 실측)", "## 복구 포인터"]);
    assert!(run.out.contains(SNAPSHOT_HEARSAY_WARNING.trim_end()));
    assert!(run.out.contains("`pm bootstrap --task main`") && run.out.contains("`pm config task todo add main <할 일 한 줄>`"));
    assert!(LEGACY_NOTATION.iter().all(|old| !run.out.contains(old)), "{}", run.out);
    assert!(run.err.is_empty());
}

/// 기록 위치 절 — 활성 task·대여 상태 수·이 task 슬롯·티켓 수와 자리.
#[test]
fn snapshot_record_section_lists_tasks_leases_and_tickets() {
    let h = snapshot_home("snap-record");
    h.write(".project_manager/.local/tasks/doc/pm_state.md", "# doc\n");
    h.write(
        LEASES,
        &format!(r#"{{"leases": [{{"slot": "work/product_1", "state": "leased", "session": "main"}}, {{"slot": "work/product_2", "state": "idle", "session": ""}}], {}}}"#, common::open_tasks(&[("main", "s-main")])),
    );
    std::fs::create_dir_all(h.path("work/product_1")).unwrap();
    std::fs::write(h.path("work/product_1/.git"), "gitdir: x\n").unwrap();
    h.write(".project_manager/wiki/tickets/done/T-0001-a.md", "x\n");
    let section = |out: &str| out.split_once("## 기록 위치\n").unwrap().1.split("\n## ").next().unwrap().to_string();
    // 슬롯 `.git` 이 가짜라 작업 중 변경 조회는 실패한다 — 기록 위치 절은 그 전에 만든다는 것만 본다.
    let run = h.run(&["log", "snapshot", "--session-id", "s-main"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    std::fs::remove_dir_all(h.path("work/product_1")).unwrap();
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    let tickets = pm_infra::paths::display(&h.path(".project_manager/wiki/tickets"));
    assert_eq!(
        section(&run.out),
        format!("- 활성 tasks (2): doc, main\n- worktree leases: idle 1, leased 1\n- 현재 task 슬롯: work/product_1\n- board tickets: draft 0 / open 0 / claimed 0 / blocked 0 / done 1 / discarded 0\n- tickets 경로: {tickets}\n")
    );
}

/// `test_cmd_snapshot_reads_records_without_subprocess_and_json_envelope_is_single_object`·`test_pm_log_snapshot_json_payload_is_utf8`
/// 바꿔 옮김 — `--json` 은 ASCII 봉투 한 줄이고 그 안 글은 글 경로와 같다.
#[test]
fn snapshot_json_is_single_ascii_envelope() {
    let h = snapshot_home("snap-json");
    let text = h.ok(&["log", "snapshot", "--session-id", "s-main"]).out;
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main", "--json"]);
    assert_eq!(run.out.matches('\n').count(), 1);
    assert!(run.out.is_ascii());
    assert_eq!(run.out, format!("{}\n", hook_envelope(&text, true)));
    let payload = loads(run.out.trim_end()).unwrap();
    assert!(payload.get("systemMessage").and_then(JValue::as_str).unwrap().starts_with(SNAPSHOT_IDENTITY_HEADING));
    assert_eq!(payload.get("suppressOutput"), Some(&JValue::Bool(false)));
}

/// `test_cmd_snapshot_unresolved_identity_returns_one`·`test_snapshot_missing_all_records_is_fail_soft_one_line_warning` 바꿔 옮김 —
/// 미해소 사유 셋(빈 홈 포함)은 글·`--json` 모두 표준 출력 0바이트, 표준 오류 한 줄, 1.
#[test]
fn snapshot_unresolved_identity_returns_one() {
    let empty = LHome::new("snap-empty");
    let multi = session_home("snap-multi", &["main"]);
    multi.write(LEASES, &format!(r#"{{"leases": [], {}}}"#, common::open_tasks(&[("main", "s-main"), ("x", "s-main")])));
    for (h, args, reason) in [
        (&empty, &["--session-id", "s-main"][..], "이 세션이 연 task 없음 (세션 s-main)"),
        (&empty, &[][..], "세션 ID 없음"),
        (&multi, &["--session-id", "s-main"][..], "이 세션이 연 task 여럿 (세션 s-main: main, x)"),
    ] {
        let before = h.tree();
        for json in [false, true] {
            let mut full = vec!["log", "snapshot"];
            full.extend_from_slice(args);
            if json {
                full.push("--json");
            }
            let run = h.run(&full);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
            assert_eq!(run.err, format!("[pm-snapshot] 세션 task 미해소: {reason}{UNRESOLVED_TAIL}"));
        }
        assert_eq!(h.tree(), before);
    }
}

/// 할 일 열 개(등록 날짜 고정) — 보이는 수 상한 뒤 접는 줄은 `pm config task todo list`.
#[test]
fn snapshot_todo_section_folds_with_pm_config_notation() {
    let h = snapshot_home("snap-todo");
    let todos: Vec<String> = (1..=10).map(|id| format!(r#"{{"id": {id}, "text": "일 {id}", "created": "2026-12-01T00:00:00+00:00"}}"#)).collect();
    h.write(".project_manager/.local/tasks/main/todo.json", &format!(r#"{{"next_id": 11, "todos": [{}]}}"#, todos.join(", ")));
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    assert!(run.out.contains("- #1 일 1 (등록 2026-12-01 · 9일째)\n"), "{}", run.out);
    assert!(run.out.contains("`pm config task todo list main`"), "{}", run.out);
}

/// 진행 중 작업 — 돌려받지 않은 라운드 2·미마감 raw 2·claimed 3, 명령 꼬리는 `pm delegate …`.
#[test]
fn snapshot_inflight_section_reads_records() {
    let h = snapshot_home("snap-inflight");
    // `copy` 는 그 OS 의 절대 경로여야 읽힌다(Windows 에서 `/c/…` 는 절대 경로가 아니라 행을 건너뛴다).
    let round = |ticket: &str| {
        let copy = h.path(&format!("c/{ticket}.md"));
        format!(
            r#"{{"ticket": "{ticket}", "cluster": "C-{ticket}", "role": "architect", "ordinal": 1, "run_id": "{}", "copy": {}, "board_rel": "wiki/tickets/rounds/{ticket}/architect-1.md", "prepared_at": "2026-08-21T00:00:00.000000+00:00", "collected_at": null}}"#,
            "a".repeat(32),
            pm_pycompat::pyjson::dumps_str(&pm_infra::paths::display(&copy))
        )
    };
    h.write(".project_manager/.local/delegate-rounds.jsonl", &format!("{}\n{}\n", round("T-0001"), round("T-0002")));
    let raw = |id: &str, at: &str| {
        format!(r#"{{"id": "{id}", "surface": "delegate", "harness": "codex", "model": "m", "role": "architect", "attempt": "1", "pid": 999999, "started_at": "{at}", "raw_path": "/r/{id}", "finished_at": null}}"#)
    };
    h.write(".project_manager/.local/raw_outputs.json", &format!(r#"{{"version": 1, "records": [{}, {}]}}"#, raw("r1", "2026-08-21T00:00:00.000000+00:00"), raw("r2", "2026-08-22T00:00:00.000000+00:00")));
    for id in ["T-0101-a", "T-0102-b", "T-0103-c"] {
        h.write(&format!(".project_manager/wiki/tickets/claimed/{id}.md"), "x\n");
    }
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    assert!(run.out.contains("- 돌려받지 않은 라운드 준비 2건: T-0001 architect#1 · T-0002 architect#1 → `pm delegate ticket copies --uncollected`\n"), "{}", run.out);
    assert!(run.out.contains("- 미마감 위임 raw 2건: ") && run.out.contains("`pm delegate raw --unfinished`"), "{}", run.out);
    assert!(run.out.contains("- claimed 티켓 3건: T-0101-a · T-0102-b · T-0103-c\n"), "{}", run.out);
    assert!(run.out.contains("- 슬롯 WIP: PM 홈 staged 0 / 미staged 0 / untracked "), "{}", run.out);
}

/// `.git` 없는 대여 슬롯은 git 0회 엔진 오류(다른 동작 7).
#[test]
fn snapshot_slot_without_git_is_engine_error() {
    let h = snapshot_home("snap-nogit");
    h.write(LEASES, &format!(r#"{{"leases": [{{"slot": "work/product_1", "state": "leased", "session": "main"}}], {}}}"#, common::open_tasks(&[("main", "s-main")])));
    std::fs::create_dir_all(h.path("work/product_1")).unwrap();
    let run = h.run(&["log", "snapshot", "--session-id", "s-main"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("work/product_1") && run.err.contains(".git"), "{run:?}");
}

/// 폴더 없는 대여 슬롯은 `폴더 없음` 줄(다른 동작 8).
#[test]
fn snapshot_slot_folder_missing_is_named() {
    let h = snapshot_home("snap-missing");
    h.write(LEASES, &format!(r#"{{"leases": [{{"slot": "work/product_1", "state": "leased", "session": "main"}}], {}}}"#, common::open_tasks(&[("main", "s-main")])));
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    assert!(run.out.contains("- 슬롯 WIP: work/product_1 폴더 없음 · PM 홈 staged 0"), "{}", run.out);
    assert!(run.out.contains("- 현재 task 슬롯: work/product_1\n"));
}

/// 빈 `board/` 폴더로 티켓 자리·수가 바뀌지 않는다(다른 동작 10).
#[test]
fn snapshot_empty_board_dir_keeps_tickets() {
    let h = snapshot_home("snap-board");
    h.write(".project_manager/wiki/tickets/open/T-0001-x.md", "x\n");
    std::fs::create_dir_all(h.path(".project_manager/board")).unwrap();
    let run = h.ok(&["log", "snapshot", "--session-id", "s-main"]);
    assert!(run.out.contains("- board tickets: draft 0 / open 1 / claimed 0 / blocked 0 / done 0 / discarded 0\n"), "{}", run.out);
    let tickets = h.path(".project_manager/wiki/tickets");
    assert!(run.out.contains(&format!("- tickets 경로: {}\n", pm_infra::paths::display(&tickets))), "{}", run.out);
}

/// snapshot 은 아무것도 쓰지 않고(raw 기록 잠금 파일도), 깨진 대여 기록은 엔진 오류 1.
#[test]
fn snapshot_writes_nothing_and_damaged_record_fails() {
    let h = snapshot_home("snap-zero");
    h.write(".project_manager/.local/raw_outputs.json", r#"{"version": 1, "records": []}"#);
    let before = h.tree();
    h.ok(&["log", "snapshot", "--session-id", "s-main", "--json"]);
    assert_eq!(h.tree(), before);
    h.write(LEASES, "{broken");
    let run = h.run(&["log", "snapshot", "--session-id", "s-main"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
}

/// 글 경로는 코드 페이지로 바뀌고 `--json` 은 ASCII 이스케이프라 그대로다(`test_pm_log_snapshot_json_payload_is_utf8` 의 짝).
#[test]
fn snapshot_text_path_follows_code_page_and_json_stays_ascii() {
    let h = snapshot_home("snap-cp");
    let code_page = || Encoding::CodePage { cp: 949, exact: fake_code_page };
    let (code, human) = run_with_stdout_encoding(&h, &["log", "snapshot", "--session-id", "s-main"], code_page());
    assert_eq!(code, 0);
    assert!(String::from_utf8(human).unwrap().starts_with("## PM ??? (compaction ??)\n"));
    let (code, json) = run_with_stdout_encoding(&h, &["log", "snapshot", "--session-id", "s-main", "--json"], code_page());
    assert_eq!(code, 0);
    let json = String::from_utf8(json).unwrap();
    assert!(json.is_ascii() && json.contains(r"\u"), "{json}");
}

/// 두 홈은 같은 세션 ID 를 각자 task 로 푼다(`test_package_identity_uses_home_data_without_target_engine` 명령 쪽).
#[test]
fn snapshot_two_homes_resolve_own_task() {
    for task in ["alpha", "beta"] {
        let h = LHome::new("snap-homes");
        h.write(LEASES, &format!(r#"{{"leases": [], {}}}"#, common::open_tasks(&[(task, "same-harness")])));
        h.git_init();
        let run = h.ok(&["log", "snapshot", "--session-id", "same-harness"]);
        assert!(run.out.contains(&format!("- task: {task}\n")), "{}", run.out);
    }
}

/// snapshot·ctx-guidance 의 남는 인자와 없앤 진단 인자는 2(`--cwd` 는 R5-02 가 T5 로 뺐다).
#[test]
fn snapshot_usage_errors() {
    let h = LHome::new("snap-usage");
    for args in [&["log", "snapshot", "x"][..], &["log", "snapshot", "--task", "main"], &["log", "ctx-guidance", "--level", "warn", "--remaining-pct", "1"]] {
        assert_usage_error(&h.run(args));
    }
}

//! `pm additional-reviewer` 실행 파일 시험(설계 13.3절 U7) — 실행 파일 `pm` 을 `--home <시험 홈>` 으로 띄우고, 리뷰어는 R4-09 가짜 하네스다.
//! PATH 는 가짜 하네스 폴더 + 실제 하네스가 든 폴더를 뺀 목록이고, 시험마다 그 PATH 에서 가짜가 아닌 `codex` 를 찾을 수 없음을 단언한다.
//! 종료 코드 0·1·2·4·130, 두 프로세스 동시 예약, 닫힌 표준 출력, 남은 프로세스를 본다.

mod delegate_support;

use delegate_support::{harness_free_path, DelegateHome, Run};
use pm_pycompat::pyjson::{loads, JValue};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CONF: &str = "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-test\nadditional_reviewer.paths=x.py\n";
const REJECT: &str = "판정: 반려\\n\\n**must-fix** (반드시 수정):\\n- 첫 지적\\n";

struct ReviewHome {
    inner: DelegateHome,
}

impl ReviewHome {
    fn new(tag: &str) -> ReviewHome {
        let inner = DelegateHome::new(tag);
        inner.conf(CONF);
        std::fs::write(inner.flow.tree.join("x.py"), "x = 2\n").unwrap();
        let made = ReviewHome { inner };
        made.assert_path_has_only_the_fake_codex();
        made
    }

    fn env(&self) -> Vec<(OsString, OsString)> {
        let mut pairs = self.inner.env();
        let home = self.inner.flow.tmp.join("userhome");
        std::fs::create_dir_all(&home).unwrap();
        pairs.push(("HOME".into(), home.into_os_string()));
        pairs
    }

    /// 자식 PATH 에서 처음 찾히는 `codex` 는 가짜 감싸개이고, 가짜 폴더를 빼면 `codex` 가 없다.
    fn assert_path_has_only_the_fake_codex(&self) {
        let path = self.env().into_iter().find(|(name, _)| name == "PATH").unwrap().1;
        let names: Vec<String> = ["codex", "codex.exe", "codex.cmd", "codex.bat", "codex.ps1"].iter().map(|name| name.to_string()).collect();
        let found: Vec<PathBuf> = std::env::split_paths(&path).flat_map(|dir| names.iter().map(move |name| dir.join(name))).filter(|path| path.exists()).collect();
        assert!(!found.is_empty() && found.iter().all(|path| path.starts_with(&self.inner.bin)), "가짜가 아닌 codex: {found:?}");
        assert!(harness_free_path().iter().all(|dir| !names.iter().any(|name| dir.join(name).exists())));
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_with(args, self.env())
    }

    /// 가짜 하네스 폴더도 뺀 PATH 의 명령(실행 파일 없음).
    fn command_without_harness(&self, args: &[&str]) -> Command {
        let mut env = self.env();
        let free = std::env::join_paths(harness_free_path()).unwrap();
        env.retain(|(name, _)| name != "PATH");
        env.push(("PATH".into(), free));
        self.command_with(args, env)
    }

    fn command_with(&self, args: &[&str], env: Vec<(OsString, OsString)>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pm"));
        command.env_clear().envs(env).current_dir(&self.inner.flow.home);
        command.arg("--home").arg(&self.inner.flow.home).arg("additional-reviewer").args(args);
        command
    }

    fn pm(&self, args: &[&str]) -> Run {
        let output = self.command(args).output().unwrap();
        Run {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    fn records(&self) -> JValue {
        let path = self.inner.flow.home.join(".project_manager/.local/review_rounds.json");
        std::fs::read_to_string(path).map_or(JValue::Obj(Vec::new()), |text| loads(&text).unwrap())
    }

    fn count(&self, review_ticket: &str) -> i128 {
        self.records().get(review_ticket).and_then(|entry| entry.get("count")).and_then(JValue::as_int).unwrap_or(0)
    }

    fn calls(&self) -> usize {
        self.inner.calls()
    }

    #[cfg(unix)]
    fn no_leftover_processes(&self) {
        assert!(self.inner.live_pids().is_empty(), "{:?}", self.inner.live_pids());
    }
}

fn state(home: &ReviewHome) -> &Path {
    &home.inner.state
}

/// 종료 0 — 통과 회신, 리뷰어는 슬롯에서 한 번, 예약 행 하나.
#[test]
fn pass_exits_0_with_one_fake_call() {
    let home = ReviewHome::new("arx-pass");
    let run = home.pm(&["--review-ticket", "R-1"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("종합 판정: 통과\n"), "{}", run.out);
    assert_eq!((home.calls(), home.count("R-1")), (1, 1));
    let calls = std::fs::read_to_string(state(&home).join("calls.jsonl")).unwrap();
    let call = loads(calls.lines().next().unwrap()).unwrap();
    assert_eq!(call.get("harness").and_then(JValue::as_str), Some("codex"));
    let cwd = PathBuf::from(call.get("cwd").and_then(JValue::as_str).unwrap());
    assert_eq!(std::fs::canonicalize(cwd).unwrap(), std::fs::canonicalize(&home.inner.flow.tree).unwrap());
}

/// 종료 1 — 반려 회신과 하네스 실패(rc 2).
#[test]
fn reject_and_harness_failure_exit_1() {
    let home = ReviewHome::new("arx-reject");
    home.inner.actions(&[&format!("fill_review\t{REJECT}")]);
    let run = home.pm(&["--review-ticket", "R-1"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.out.contains("종합 판정: 비-통과 (must-fix 감지 — PM 검토 필요)"), "{}", run.out);
    home.inner.state_file("actions", "");
    home.inner.modes(&["fail"]);
    let failed = home.pm(&["--no-review-ticket"]);
    assert_eq!(failed.code, 1, "{}", failed.err);
    assert!(failed.out.contains("FALLBACK_INTERNAL\n"));
    #[cfg(unix)]
    home.no_leftover_processes();
}

/// 종료 2 — 없앤 인자·잘못된 시간 값은 해석 오류이고 아무것도 띄우지 않는다.
#[test]
fn usage_errors_exit_2() {
    let home = ReviewHome::new("arx-usage");
    for args in [&["--ack-rounds"][..], &["--timeout", "0"], &["--idle-timeout", "1.5"]] {
        let run = home.pm(args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.err);
    }
    assert_eq!(home.calls(), 0);
}

/// 종료 4 — 세션 호출 예산 1 을 쓴 뒤 다음 실행은 호출 없이 거절.
#[test]
fn budget_refusal_exits_4() {
    let home = ReviewHome::new("arx-four");
    std::fs::write(home.inner.flow.home.join(".project_manager/local.conf"), format!("{CONF}additional_reviewer.session_budget=1\n")).unwrap();
    assert_eq!(home.pm(&["--review-ticket", "R-1"]).code, 0);
    let run = home.pm(&["--review-ticket", "R-2"]);
    assert_eq!(run.code, 4, "{}", run.err);
    assert!(run.err.contains("오류: 세션 호출 예산 소진 — `--reset-session-budget` 으로 재개(예산 리셋)"), "{}", run.err);
    assert_eq!(home.calls(), 1);
}

/// 엔진 오류는 종료 1 의 `[엔진 오류]` 한 줄(손상된 세션 예산 절).
#[test]
fn damaged_record_is_an_engine_error() {
    let home = ReviewHome::new("arx-damaged");
    let path = home.inner.flow.home.join(".project_manager/.local/review_rounds.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{\"wave\": \"x\"}").unwrap();
    let run = home.pm(&["--review-ticket", "R-1"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: "), "{}", run.err);
    assert_eq!(home.calls(), 0);
}

/// F-001(D19) — 리뷰 집계 티켓 항목 값이 객체가 아니면 첫 기록 쓰기 앞 엔진 오류(종료 1). 리뷰어 호출 0, 기록 바이트 그대로.
#[test]
fn damaged_review_ticket_entry_stops_before_the_call() {
    let home = ReviewHome::new("arx-entry");
    let path = home.inner.flow.home.join(".project_manager").join(".local").join("review_rounds.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{\"R-1\": \"garbage\"}").unwrap();
    let before = std::fs::read(&path).unwrap();
    let run = home.pm(&["--review-ticket", "R-1"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: ") && run.err.contains("R-1 — 리뷰 집계 티켓 항목 형식 오류(str)"), "{}", run.err);
    assert_eq!((home.calls(), std::fs::read(&path).unwrap() == before), (0, true));
}

/// 종료 130 — 리뷰어 실행 중 부모에 SIGINT. 예약은 미완으로 남고 남은 프로세스는 없다.
#[cfg(unix)]
#[test]
fn sigint_during_the_reviewer_exits_130() {
    let home = ReviewHome::new("arx-sigint");
    home.inner.modes(&["hang"]);
    home.inner.actions(&["sigint_parent\t-"]);
    let run = home.pm(&["--review-ticket", "R-1"]);
    assert_eq!(run.code, 130, "{}", run.err);
    assert!(run.err.contains("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 리뷰어 실행 중(raw "), "{}", run.err);
    assert_eq!(home.count("R-1"), 1);
    home.no_leftover_processes();
}

/// 두 프로세스 동시 예약(Python `test_reserve_check_save_under_single_lock` 을 바꿔 옮김) — 예산 1 을 두 실행이 다투면 하나만 리뷰어를 부르고 다른 하나는 종료 4 다(예약은 기록 잠금 안).
#[test]
fn two_processes_race_for_one_budget() {
    let home = ReviewHome::new("arx-race");
    std::fs::write(home.inner.flow.home.join(".project_manager/local.conf"), format!("{CONF}additional_reviewer.session_budget=1\n")).unwrap();
    home.inner.actions(&["sleep\t2"]);
    let first = home.command(&["--review-ticket", "R-a"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let second = home.command(&["--review-ticket", "R-b"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut codes = vec![first.wait_with_output().unwrap().status.code(), second.wait_with_output().unwrap().status.code()];
    codes.sort();
    assert_eq!(codes, vec![Some(0), Some(4)]);
    assert_eq!(home.calls(), 1);
    assert_eq!(home.records().get("wave").and_then(|wave| wave.get("spent")).and_then(JValue::as_int), Some(1));
}

/// 닫힌 표준 출력 — 요약을 못 써도 끝까지 가서 기록을 마감하고 판정 종료 코드다(D15).
#[test]
fn closed_stdout_still_finishes_the_round() {
    let home = ReviewHome::new("arx-closed");
    let mut child = home.command(&["--review-ticket", "R-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let rounds = home.records().get("R-1").and_then(|entry| entry.get("rounds")).cloned();
    assert!(matches!(rounds, Some(JValue::Arr(rows)) if rows.len() == 1));
}

/// Python `test_a_proven_no_spawn_refunds_even_if_the_summary_dies` 를 바꿔 옮김(D15) — 실행 파일이 없어(가짜 폴더도 뺀 PATH) 자식이 없고 표준 출력이
/// 닫혀도 요약을 버리고 끝까지 가서 환불한다.
#[test]
fn closed_stdout_with_no_spawn_still_refunds() {
    let home = ReviewHome::new("arx-closed-127");
    let mut child = home.command_without_harness(&["--review-ticket", "R-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{err}");
    assert!(err.contains("라운드 환불: 리뷰 집계 티켓 R-1 — "), "{err}");
    assert_eq!((home.count("R-1"), home.calls()), (0, 0));
}

/// dry-run 은 가짜 하네스도 띄우지 않는다.
#[test]
fn dry_run_spawns_nothing() {
    let home = ReviewHome::new("arx-dry");
    let run = home.pm(&["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.ends_with("=== [dry-run] 리뷰어 호출 생략 ===\n"));
    assert_eq!(home.calls(), 0);
}

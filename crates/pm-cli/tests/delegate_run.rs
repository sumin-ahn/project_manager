//! `pm delegate` 평면 실행의 명령 시험(설계 표 5-2 의 끝 갈래, Ctrl+C 밖은 여기, Ctrl+C 는 `delegate_interrupt.rs`). 실행 파일 `pm` 을
//! 임시 홈에서 가짜 하네스로 돌린다. 끝날 때마다 가짜 하네스가 모두 끝났는지 본다.

use crate::delegate_support;

use delegate_support::copy_flow::{Counting, Flow, Memory};
use delegate_support::{DelegateHome, Run};
use pm_core::delegate_run_rules::NO_SILENT_SUBSTITUTE_NOTE;
use pm_pycompat::pyjson::JValue;

fn attempts(home: &DelegateHome) -> Vec<String> {
    let rows: Vec<String> = home.raw_rows().iter().map(|row| row.get("attempt").and_then(JValue::as_str).unwrap_or("").to_string()).collect();
    rows
}

fn no_leftovers(home: &DelegateHome) {
    assert_eq!(home.live_harnesses(), Vec::<String>::new(), "남은 가짜 하네스");
}

fn assert_loud(run: &Run, head: &str) {
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains(head), "{head}\n{}", run.err);
    assert!(run.err.ends_with(&format!("{NO_SILENT_SUBSTITUTE_NOTE}\n")), "{}", run.err);
}

/// R01·R03 — 정상: 회신은 표준 출력, architect 사본 채움은 돌려받고(board 커밋 `ticket-collect`) run-dir 을 지운다.
/// Python `test_successful_delegation_stdout_reply`·`test_cross_delegation_collects_the_filled_copy` 를 바꿔 옮김.
#[test]
fn normal_run_replies_and_collects_the_filled_copy() {
    let home = DelegateHome::new("normal");
    home.actions(&["fill_copy\t설계 산출."]);
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, "판정: 통과\n- 없음\n");
    assert!(run.err.contains("하네스 claude(model=opus) 실행 중 (유료 호출).\n[pm-delegate] raw: "), "{}", run.err);
    assert!(run.err.contains("[pm-delegate] ticket collect: applied · sync_ready=true · copy="));
    assert_eq!(attempts(&home), ["primary"]);
    assert!(home.flow.board_log().iter().any(|subject| subject.contains("ticket-collect")), "{:?}", home.flow.board_log());
    assert_eq!(home.flow.copies(), Vec::<String>::new());
    assert!(home.flow.board_round("T-0001", "01-architect.md").unwrap().contains("설계 산출."));
    no_leftovers(&home);
}

/// R04 — 산출 없음: 종료 0, 빈 양식 그대로, run-dir 유지.
#[test]
fn empty_copy_is_reported_unchanged() {
    let home = DelegateHome::new("unchanged");
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("[pm-delegate] ticket collect: unchanged · "), "{}", run.err);
    assert!(!home.flow.copies().is_empty());
    no_leftovers(&home);
}

/// R05·R10·R11·`garbage` — 하네스 실패, 빈 출력, 기동 실패, JSON 아닌 출력은 모두 `fail_loud` 종료 1, raw 마감.
#[test]
fn harness_failures_fail_loud() {
    for (mode, head, rc) in [
        ("fail", "오류: 위임 하네스 실패(rc=2). raw: ", Some(2)),
        ("empty", "오류: 위임 reply 미추출(빈 출력·파싱 실패). raw: ", Some(0)),
        ("garbage", "오류: 위임 reply 미추출(빈 출력·파싱 실패). raw: ", Some(0)),
        ("auth", "오류: 위임 하네스 실패(rc=1). raw: ", Some(1)),
    ] {
        let home = DelegateHome::new(mode);
        home.modes(&[mode]);
        let run = home.run("developer", &[]);
        assert_loud(&run, head);
        let rows = home.raw_rows();
        assert_eq!(rows[0].get("rc").and_then(JValue::as_int).map(|rc| rc as i32), rc, "{mode}");
        no_leftovers(&home);
    }
    let home = DelegateHome::new("launch");
    std::fs::remove_file(home.bin.join(if cfg!(windows) { "claude.cmd" } else { "claude" })).unwrap();
    assert!(delegate_support::harness_free_path().iter().all(|dir| !dir.join("claude").exists()), "실제 하네스가 PATH 에 남음");
    let run = home.run("developer", &[]);
    assert_loud(&run, "오류: 위임 하네스 실패(rc=127). raw: ");
}

/// R06 — 한도 → 대체 하네스 1회: 시도 둘, 표준 출력 첫 줄 실행 출처.
#[test]
fn quota_runs_the_configured_fallback_once() {
    let home = DelegateHome::new("fallback");
    home.add_conf("delegate.developer.fallback.harness=codex\ndelegate.developer.fallback.model=gpt-x");
    home.modes(&["quota", "ok"]);
    let run = home.run("developer", &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("[pm-delegate] 실행 provenance: fallback=codex(model=gpt-x) · primary=claude(model=opus) · 사유=한도/레이트리밋\n"), "{}", run.out);
    assert!(run.err.contains("대체 동작: claude→codex(gpt-x) — 사유: 한도/레이트리밋"));
    assert_eq!(attempts(&home), ["primary", "fallback-from-claude:한도/레이트리밋"]);
    no_leftovers(&home);
}

/// R07·R08·R09 — 무진행, 손자가 출력을 쥠, 벽시계: 종료 1, 트리를 끊고 남은 프로세스 0.
#[test]
fn timeouts_kill_the_tree_and_fail_loud() {
    let home = DelegateHome::new("idle");
    home.add_conf("harness.claude.idle_timeout=2");
    home.modes(&["idle"]);
    assert_loud(&home.run("developer", &[]), "오류: 위임 turn 타임아웃(무진행 임계 2s · 실측 침묵 ");
    no_leftovers(&home);
    let home = DelegateHome::new("wall");
    home.add_conf("harness.claude.idle_timeout=600");
    home.modes(&["hang"]);
    assert_loud(&home.run("developer", &["--timeout", "2"]), "오류: 위임 turn 타임아웃(벽시계 백스톱 2s");
    no_leftovers(&home);
    let home = DelegateHome::new("child");
    home.add_conf("harness.claude.idle_timeout=600");
    home.modes(&["child"]);
    assert_loud(&home.run("developer", &["--timeout", "3"]), "오류: 위임 turn 타임아웃(");
    no_leftovers(&home);
}

/// R16 — cold 재투입 거부(완료 기록이 있는 쓰기 역할), 새 예약 없음. `--fresh` 는 우회.
#[test]
fn cold_reinjection_is_refused_and_fresh_bypasses() {
    let home = DelegateHome::new("cold");
    home.flow.architect_done("T-0002");
    home.actions(&["fill_copy\t산출."]);
    assert_eq!(home.run("developer", &["--ticket", "T-0002"]).code, 0);
    let before = home.flow.round_names("T-0002");
    let run = home.run("developer", &["--ticket", "T-0002"]);
    assert_loud(&run, "오류: cold 재투입 거부 — ticket=T-0002 · role=developer의 완료 레코드가 이미 있습니다(id=");
    assert_eq!(home.flow.round_names("T-0002"), before);
    assert_eq!(home.calls(), 1);
    let fresh = home.run("developer", &["--ticket", "T-0002", "--fresh", "다시"]);
    assert_eq!(fresh.code, 1, "{}", fresh.err);
    // `--fresh` 는 cold 확인을 건너뛴다(다음 단계인 고정 수열 확인이 code-reviewer 차례라 준비에서 멈춘다).
    assert!(!fresh.err.contains("cold 재투입 거부") && fresh.err.contains("오류: 위임 티켓 라운드 준비 실패: 묶음 라운드 순서 밖 역할"), "{}", fresh.err);
}

/// R17·R18·R19 — 재개: 같은 세션은 `resume` 시도 하나, 쓰는 역할의 id 불일치는 멈춤, 세션 없음은 새로 다시 1회.
#[test]
fn resume_rounds_follow_the_session_identity() {
    let home = DelegateHome::new("resume");
    home.actions(&["fill_copy\t산출."]);
    assert_eq!(home.run("architect", &["--ticket", "T-0001"]).code, 0);
    home.actions(&[]);
    assert_eq!(home.run("architect", &["--resume-from", "T-0001"]).code, 0);
    assert_eq!(attempts(&home), ["primary", "resume"]);
    home.modes(&["mismatch"]);
    let run = home.run("architect", &["--resume-from", "T-0001"]);
    assert_loud(&run, "오류: 세션 재사용 실패(architect·회신 세션 id 불일치) — 요청 ");
    home.state_file("count", "0");
    home.modes(&["missing", "ok"]);
    let run = home.run("architect", &["--resume-from", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("세션 재사용 실패(재개 대상 세션 없음): 요청 "));
    assert_eq!(attempts(&home)[3..], ["resume", "fresh-after-resume-mismatch"]);
    no_leftovers(&home);
}

/// R02·R30·R36 — 준비 거절: `fail_loud`, raw·예약 없음.
#[test]
fn prepare_refusal_leaves_nothing() {
    let home = DelegateHome::new("refusal");
    let before = home.flow.state();
    let run = home.run("architect", &["--ticket", "T-0003"]);
    assert_loud(&run, "오류: 위임 티켓 라운드 준비 실패: ");
    assert_eq!(home.flow.state(), before);
    assert_eq!((home.calls(), home.raw_rows().len()), (0, 0));
}

/// R23 — 묶음 리뷰 준비 거절(리뷰 트리 조건), 예약 없음.
#[test]
fn cluster_review_prepare_refusal_leaves_nothing() {
    let home = DelegateHome::new("cluster-refusal");
    let before = home.flow.state();
    let tree = home.flow.tree.display().to_string();
    let run = home.pm(&["--role", "code-reviewer", "--cwd", &tree, "--cluster", "C-gen"]);
    assert_loud(&run, "오류: 묶음 리뷰 준비 실패: ");
    assert_eq!(home.flow.state(), before);
    assert_eq!(home.calls(), 0);
}

/// R31·D15 — 범위 감시 시작 실패(touches 꼴 오류): 환불(board `ticket-abandon`, run-dir 지움) 뒤 엔진 오류 종료 1, 하네스 0.
#[test]
fn scope_audit_start_failure_refunds_then_fails() {
    let home = DelegateHome::new("scope-start");
    let ticket = home.flow.board.join("tickets/open/T-0001-t.md");
    let text = std::fs::read_to_string(&ticket).unwrap().replace("cluster: C-gen\n", "cluster: C-gen\ntouches: 5\n");
    std::fs::write(&ticket, text).unwrap();
    home.flow.git(&home.flow.board, &["commit", "-qam", "touches"]);
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("[pm-delegate] 위임 이탈(거부/예외) 후 ticket 예약 환불: board_removed=true"), "{}", run.err);
    assert!(run.err.contains("[엔진 오류] "), "{}", run.err);
    assert_eq!(home.calls(), 0);
    assert!(home.flow.board_log()[0].contains("ticket-abandon"), "{:?}", home.flow.board_log());
}

/// R34·R35 — 돌려받기 거부(사본을 링크로 바꿈): board 라운드·run-dir 보존, 복구 글 종료 1. 하네스도 실패하면 두 글.
#[cfg(unix)]
#[test]
fn collect_refusal_keeps_the_round_and_fails_loud() {
    let home = DelegateHome::new("collect-refusal");
    home.actions(&["symlink_copy\t-"]);
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert_loud(&run, "오류: 위임 종료 ticket collect 실패 — board 라운드와 slot run-dir 을 그대로 보존했습니다.");
    assert!(!home.flow.copies().is_empty());
    let home = DelegateHome::new("collect-and-fail");
    home.actions(&["symlink_copy\t-"]);
    home.modes(&["fail"]);
    let run = home.run("architect", &["--ticket", "T-0001"]);
    assert!(run.err.contains("오류: 위임 하네스 실패(rc=2). raw: ") && run.err.contains("오류: 위임 종료 ticket collect 실패 — "), "{}", run.err);
    assert_eq!(run.code, 1);
}

/// 범위 경고 — 쓰는 역할이 touches 밖을 고치면 경고(종료는 회신대로). Python `test_out_of_scope_write_warns_after_delegation` 바꿔 옮김.
#[test]
fn out_of_scope_change_is_warned() {
    let home = DelegateHome::new("scope-warn");
    home.flow.architect_done("T-0002");
    home.actions(&["write\tstray.txt=x"]);
    let run = home.run("developer", &["--ticket", "T-0002"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("stray.txt"), "{}", run.err);
}

/// S01 — 스위치 꺼짐 종료 3, dry-run 은 통과(S02).
#[test]
fn disabled_switch_exits_3_and_dry_run_passes() {
    let home = DelegateHome::new("switch");
    home.add_conf("delegate.enabled=false");
    let run = home.run("developer", &[]);
    assert_eq!(run.code, 3, "{}", run.err);
    assert!(run.err.starts_with("위임이 꺼져 있습니다 — 채널(native/cross) 무관 (local.conf: "));
    assert_eq!(home.run("developer", &["--dry-run"]).code, 0);
    assert_eq!(home.calls(), 0);
}

/// D1 — 모르는 `delegate.enabled` 값은 dry-run 에서도 오류 종료 1(Python 은 꺼짐으로 보고 종료 3).
#[test]
fn unknown_enabled_value_is_an_error() {
    let home = DelegateHome::new("enabled");
    home.add_conf("delegate.enabled=flase");
    for extra in [&[][..], &["--dry-run"][..]] {
        let run = home.run("developer", extra);
        assert_eq!(run.code, 1, "{}", run.err);
        assert!(run.err.starts_with("오류: ") && run.err.contains("\n  · local.conf: "), "{}", run.err);
    }
}

/// S04·S05·S06·A22 — 설정 읽기 실패와 매핑 없음은 종료 1.
#[test]
fn config_failures_exit_1() {
    let home = DelegateHome::new("conf");
    home.conf("");
    let run = home.run("developer", &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("오류: 역할 developer 의 모델을 정하지 않았다: pm config apply --set delegate.developer.harness=<하네스> --set delegate.developer.model=<모델>"), "{}", run.err);
    let run = home.run("developer", &["--tier", "hard"]);
    assert!(run.err.starts_with("오류: 역할 developer 의 어려운 일에 쓸 모델을 정하지 않았다: pm config apply --set delegate.developer.hard.harness=<하네스> --set delegate.developer.hard.model=<모델>"), "{}", run.err);
    let conf = home.flow.home.join(".project_manager/local.conf");
    std::fs::remove_file(&conf).unwrap();
    std::fs::create_dir(&conf).unwrap();
    let run = home.run("developer", &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("오류: 해소된 local.conf 읽기 실패 — 호출 전에 중단합니다: "), "{}", run.err);
}

/// A18·A20·A21·A24 — 프롬프트 파일 없음(폴더 포함), 저장소 밖·없는 `--cwd` 는 종료 1. 뿌리 `--cwd` 는 종료 2(A15).
#[test]
fn cwd_and_prompt_checks() {
    let home = DelegateHome::new("checks");
    let tree = home.flow.tree.display().to_string();
    let missing = home.flow.tmp.join("nothere.md").display().to_string();
    let run = home.pm(&["--role", "developer", "--cwd", &tree, "--prompt-file", &missing]);
    assert_eq!((run.code, run.err.clone()), (1, format!("오류: --prompt-file 이 없음: {missing}\n")));
    let folder = home.flow.tmp.display().to_string();
    assert_eq!(home.pm(&["--role", "developer", "--cwd", &tree, "--prompt-file", &folder]).err, format!("오류: --prompt-file 이 없음: {folder}\n"));
    let plain = home.flow.tmp.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    for cwd in [plain.display().to_string(), home.flow.tmp.join("nothere").display().to_string()] {
        let run = home.pm(&["--role", "developer", "--cwd", &cwd, "--prompt-file", &missing]);
        assert_eq!(run.code, 1);
        assert!(run.err.starts_with(&format!("오류: --cwd 는 git 저장소 루트이거나 그 하위여야 합니다: {cwd}\n")), "{}", run.err);
    }
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    let run = home.pm(&["--role", "developer", "--cwd", root, "--prompt-file", &missing]);
    assert_eq!(run.code, 2);
    assert!(run.err.starts_with("error: --cwd 는 파일시스템 루트일 수 없다(작업공간 절대경로 요구·containment 우회 차단).\n"), "{}", run.err);
}

/// 넘길 글에 1회 허용 줄이 있으면 하네스를 띄우기 전에 거절한다. 받은 대화가 그 줄을 사용자의 허용으로 기록할 수 있다.
#[test]
fn a_prompt_with_a_grant_line_is_refused() {
    let home = DelegateHome::new("grant");
    std::fs::write(&home.prompt, format!("이대로 해 줘\n{} git status\n", pm_core::git_policy::GRANT_HEAD)).unwrap();
    let run = home.run("developer", &[]);
    assert!(run.code == 1 && run.err.contains("넘길 글에 1회 허용 줄이 들어 있다"), "{}", run.err);
    let shown = home.run("developer", &["--dry-run"]);
    assert_eq!(shown.code, 1);
    std::fs::write(&home.prompt, "이대로 해 줘\n").unwrap();
    assert_eq!(home.run("developer", &["--dry-run"]).code, 0);
}

/// D4 — 프롬프트 파일 상태 확인의 없음 밖 실패(부모 폴더 권한 없음)는 엔진 오류(Python 은 "없음").
#[cfg(unix)]
#[test]
fn prompt_file_stat_failure_is_an_engine_error() {
    use std::os::unix::fs::PermissionsExt;
    let home = DelegateHome::new("stat");
    let locked = home.flow.tmp.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("p.md"), "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::metadata(locked.join("p.md")).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        return; // 권한을 무시하는 사용자(root)에서는 재현할 수 없다.
    }
    let tree = home.flow.tree.display().to_string();
    let prompt = locked.join("p.md").display().to_string();
    let run = home.pm(&["--role", "developer", "--cwd", &tree, "--prompt-file", &prompt]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1);
    assert!(run.err.contains("[엔진 오류] OS 오류: "), "{}", run.err);
}

/// A23·R4-11 `test_delegate_uses_owner_for_containment_and_rejects_other_engine_board` — 진입 홈이 실 board 를 가졌고 `--cwd` 소유
/// 홈과 다르면 `--ticket` 실행을 멈춘다. 티켓이 없으면 소유 홈의 설정으로 간다.
#[test]
fn other_engine_board_is_refused_for_a_ticket_and_owner_config_is_used() {
    let owner = DelegateHome::new("owner");
    let engine = Flow::pool("engine");
    delegate_support::engine_pin::write_engine_pin(&engine.home);
    let tree = owner.flow.tree.display().to_string();
    let prompt = owner.prompt.display().to_string();
    let args: Vec<std::ffi::OsString> = vec!["--home".into(), engine.home.clone().into(), "delegate".into(), "--role".into(), "developer".into(), "--cwd".into(), tree.clone().into(), "--prompt-file".into(), prompt.clone().into(), "--ticket".into(), "T-0001".into()];
    let output = delegate_support::pm_cleared(owner.env()).current_dir(&engine.home).args(&args).output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{err}");
    assert!(err.starts_with("오류: 실행 엔진 board와 --cwd 소유 PM 홈이 다릅니다 — "), "{err}");
    assert!(err.contains(&format!("owner={}", owner.flow.home.display())));
    let dry: Vec<std::ffi::OsString> = args[..9].iter().cloned().chain(["--dry-run".into()]).collect();
    let output = delegate_support::pm_cleared(owner.env()).current_dir(&engine.home).args(&dry).output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{err}");
    assert!(err.contains(&format!("local_conf={}", owner.flow.home.join(".project_manager").join("local.conf").display())), "{err}");
}

/// D2 — `.git` 없는 대여 슬롯을 `--cwd` 로 주면 git 앞에서 엔진 오류(git 0), PM 홈·board·기록·사본 전후 같음. dry-run 도 같다.
/// 같은 자리에서 정상 슬롯의 `CopyCwd::resolve` 와 `--cwd` 저장소 확인이 git 을 한 번만 띄우는지 센다.
#[test]
fn slot_without_git_is_an_engine_error_before_any_git() {
    let home = DelegateHome::new("nogit");
    let slot = home.flow.home.join("work/code_2");
    std::fs::create_dir_all(&slot).unwrap();
    let leases = home.flow.home.join(".project_manager/.local/worktree-leases.json");
    std::fs::write(&leases, "{\"leases\": [{\"slot\": \"work/code_1\", \"repo\": \"code\", \"session\": \"t1\", \"state\": \"leased\", \"role\": \"work\", \"verify\": \"none\"}, {\"slot\": \"work/code_2\", \"repo\": \"code\", \"session\": \"t1\", \"state\": \"leased\", \"role\": \"work\"}], \"tasks\": [{\"name\": \"t1\"}]}").unwrap();
    let before = home.flow.state();
    for extra in [&[][..], &["--dry-run"][..]] {
        let (code, err, calls) = in_process(&home, &slot, extra);
        assert_eq!((code, calls), (1, 0), "{err}");
        assert!(err.starts_with("[엔진 오류] 실행 오류: "), "{err}");
    }
    assert_eq!(home.flow.state(), before);
    let (code, err, calls) = in_process(&home, &home.flow.tree, &["--dry-run"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(calls, 1, "rev-parse --show-toplevel 한 번(같은 답을 다시 씀)");
}

/// `main_with` 를 이 프로세스에서 부르고 `--cwd` 아래에서 띄운 git 을 센다. (종료 코드, 표준 오류, git 수).
fn in_process(home: &DelegateHome, cwd: &std::path::Path, extra: &[&str]) -> (u8, String, usize) {
    use pm_infra::git::GitRunner;
    use pm_infra::out::{Encoding, Out, Sink};
    let (out, err) = (Memory::default(), Memory::default());
    let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
    let printer = Out::new(sink(&out), sink(&err));
    let env = pm_infra::env::Env::from_pairs(home.env());
    let calls = std::rc::Rc::new(std::cell::RefCell::new(0usize));
    let counted = std::rc::Rc::clone(&calls);
    let slot = cwd.to_path_buf();
    let wrap = coerce(move |real| -> Box<dyn GitRunner + '_> {
        Box::new(Shared { inner: Counting { inner: real, slot: slot.clone(), calls: std::cell::RefCell::new(0) }, total: std::rc::Rc::clone(&counted) })
    });
    let mut argv: Vec<std::ffi::OsString> = vec!["pm".into(), "--home".into(), home.flow.home.clone().into(), "delegate".into(), "--role".into(), "developer".into(), "--cwd".into(), cwd.into(), "--prompt-file".into(), home.prompt.clone().into()];
    argv.extend(extra.iter().map(std::ffi::OsString::from));
    let code = pm_cli::main_with(argv, &home.flow.home, &env, &printer, pm_cli::Input::closed(), &pm_infra::clock::SystemClock, &wrap);
    printer.flush();
    let code = (0..=255u8).find(|value| std::process::ExitCode::from(*value) == code).unwrap();
    let total = *calls.borrow();
    (code, err.text(), total)
}

fn coerce<F: for<'a> Fn(pm_infra::git::RealGit<'a>) -> Box<dyn pm_infra::git::GitRunner + 'a>>(wrap: F) -> F {
    wrap
}

/// 센 수를 바깥과 나누는 감싸개.
struct Shared<'a> {
    inner: Counting<'a>,
    total: std::rc::Rc<std::cell::RefCell<usize>>,
}

impl pm_infra::git::GitRunner for Shared<'_> {
    fn run(&self, cwd: &std::path::Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<std::time::Duration>) -> Result<pm_infra::git::GitOutput, pm_infra::git::GitError> {
        if cwd.starts_with(&self.inner.slot) {
            *self.total.borrow_mut() += 1;
        }
        self.inner.inner.run(cwd, args, env_add, timeout)
    }
}

/// 묶음 리뷰 홈 — 묶음 기록에 통합 브랜치 좌표, 살아 있는 두 멤버의 architect·developer 라운드, 슬롯에 커밋 하나.
fn review_home(tag: &str) -> DelegateHome {
    let home = review_home_without_change(tag);
    std::fs::write(home.flow.tree.join("x.py"), "x = 2\n").unwrap();
    home.flow.git(&home.flow.tree, &["commit", "-qam", "change"]);
    home
}

/// 묶음 리뷰 홈에서 슬롯 커밋만 뺀 것(리뷰할 diff 없음).
fn review_home_without_change(tag: &str) -> DelegateHome {
    let home = DelegateHome::new(tag);
    let record = home.flow.board.join("tickets/clusters/C-gen.md");
    let text = std::fs::read_to_string(&record).unwrap().replace("id: C-gen\n", "id: C-gen\nbranch: task/t1\nbase_branch: main\n")
        .replace("- T-0003\n- T-0005\n- T-0006\n", "");
    std::fs::write(&record, text).unwrap();
    home.flow.git(&home.flow.board, &["commit", "-qam", "branch"]);
    for ticket in ["T-0001", "T-0002"] {
        home.flow.architect_done(ticket);
        let plan = home.flow.prepare(ticket, "developer").value.unwrap();
        home.flow.fill(&plan.path, "\n구현.\n");
        home.flow.collect(&plan.path).value.unwrap();
    }
    home
}

/// D01·R38 — 묶음 리뷰: dry-run 은 리뷰 대상·입력 줄을 내고 자리를 만들지 않는다. 정상 실행은 종료 0, 자리마다 `applied`, board 리뷰
/// 라운드에 리뷰 블록, 사본 0. 리뷰가 트리를 바꾸면 자리마다 거부되어 `묶음 돌려받기 거부 2건` 복구 글로 종료 1, run-dir 유지.
/// Python `test_cluster_review_runs_and_collects_every_seat`·`test_a_refused_seat_collect_does_not_pass_as_success` 를 바꿔 옮김.
#[test]
fn cluster_review_reports_every_seat() {
    let home = review_home("review");
    let tree = home.flow.tree.display().to_string();
    let args = ["--role", "code-reviewer", "--cwd", tree.as_str(), "--cluster", "C-gen"];
    let before = home.flow.state();
    let dry = home.pm(&[&args[..], &["--dry-run"]].concat());
    assert_eq!(dry.code, 0, "{}", dry.err);
    assert!(dry.out.contains("리뷰 대상: C-gen 멤버 2건 (T-0001, T-0002)\n리뷰 입력: main 와 task/t1 의 merge-base("), "{}", dry.out);
    assert_eq!(home.flow.state(), before);
    let payload = format!("{{\"version\":{},\"findings\":[],\"confirmations\":[]}}", pm_core::review::PM_REVIEW_VERSION);
    let review = format!("\\n## must-fix\\n- 없음\\n\\n## 판정\\n판정: 통과 · finding 0건\\n\\n```{}\\n{payload}\\n```", pm_core::review::PM_REVIEW_BLOCK);
    home.actions(&[&format!("fill_review\t{review}")]);
    let run = home.pm(&args);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.err.matches("[pm-delegate] ticket collect: applied · ").count(), 2, "{}", run.err);
    for ticket in ["T-0001", "T-0002"] {
        let round = home.flow.board_round(ticket, "03-code-reviewer.md").unwrap();
        assert!(round.contains(&format!("```{}\n{payload}\n```", pm_core::review::PM_REVIEW_BLOCK)), "{round}");
    }
    assert_eq!(home.flow.copies(), Vec::<String>::new());
    let home = review_home("review-refused");
    home.actions(&["write\tstray.txt=x"]);
    let tree = home.flow.tree.display().to_string();
    let run = home.pm(&["--role", "code-reviewer", "--cwd", tree.as_str(), "--cluster", "C-gen"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("묶음 돌려받기 거부 2건: T-0001, T-0002"), "{}", run.err);
    assert!(run.err.contains("오류: 위임 종료 ticket collect 실패 — "));
    assert!(!home.flow.copies().is_empty(), "run-dir 유지");
    no_leftovers(&home);
}

/// R4-11 이 넘긴 `test_delegate_anchor_handles_symlink_standalone_and_missing_inputs` — 슬롯을 가리키는 링크 `--cwd` 는 같은 소유 홈으로,
/// 없는 `--cwd` 는 저장소 확인에서 종료 1.
#[cfg(unix)]
#[test]
fn delegate_anchor_handles_symlink_and_missing_inputs() {
    let home = DelegateHome::new("anchor");
    let link = home.flow.tmp.join("worktree-link");
    std::os::unix::fs::symlink(&home.flow.tree, &link).unwrap();
    let prompt = home.prompt.display().to_string();
    let run = home.pm(&["--role", "developer", "--prompt-file", &prompt, "--cwd", &link.display().to_string(), "--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(&format!("pm_home={}", home.flow.home.display())), "{}", run.err);
    let missing = home.flow.tmp.join("missing").display().to_string();
    let run = home.pm(&["--role", "developer", "--prompt-file", &prompt, "--cwd", &missing, "--dry-run"]);
    assert!(run.code == 1 && run.err.contains("git 저장소"), "{}", run.err);
}

/// R4-11 이 넘긴 `test_delegate_config_anchor_follows_registered_worktree_from_both_shell_dirs` — 셸 현재 폴더가 PM 홈이든 슬롯이든
/// 출처 줄(소유 홈 local.conf)이 같다.
#[test]
fn delegate_config_anchor_follows_the_slot_from_both_shell_dirs() {
    let home = DelegateHome::new("shell-dirs");
    let args = home.base_args("developer");
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    args.push("--dry-run");
    let mut observed = Vec::new();
    for shell_dir in [&home.flow.home, &home.flow.tree] {
        let output = home.command(&args, &[]).current_dir(shell_dir).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        observed.push(String::from_utf8_lossy(&output.stderr).lines().next().unwrap().to_string());
    }
    assert_eq!(observed[0], observed[1]);
    assert!(observed[0].contains(&format!("local_conf={}", home.flow.home.join(".project_manager").join("local.conf").display())), "{}", observed[0]);
}

/// R4-11 이 넘긴 `test_unregistered_delegate_stops_at_anchor_before_profile_diagnostics`(인자 둘) — 소유 PM 홈을 정하지 못하는
/// 작업 트리는 프로필·매핑 진단보다 먼저 종료 1.
#[test]
fn unregistered_delegate_stops_at_anchor_before_profile_diagnostics() {
    let home = DelegateHome::new("unregistered");
    let bare = home.flow.tmp.join("other.git");
    let source = home.flow.tmp.join("src");
    home.flow.git(&home.flow.tmp, &["clone", "-q", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
    let worktree = home.flow.tmp.join("wt");
    home.flow.git(&bare, &["worktree", "add", "-q", "-b", "task/x", worktree.to_str().unwrap(), "main"]);
    let prompt = home.prompt.display().to_string();
    let cwd = worktree.display().to_string();
    for extra in [&[][..], &["--tier", "hard"][..]] {
        let args = [&["--role", "developer", "--prompt-file", prompt.as_str(), "--cwd", cwd.as_str()][..], extra].concat();
        let run = home.pm(&args);
        assert_eq!(run.code, 1, "{}", run.err);
        assert!(run.err.starts_with("오류: --cwd 소유 PM 홈 해소 실패 — "), "{}", run.err);
        assert!(!run.err.contains("정하지 않았다"));
    }
}

/// dry-run 미리보기(D01·D04·D05·D06·D07) — 부작용 없음(raw·사본·board 같음), argv 와 합성 프롬프트, 대체 동작 줄 셋(없음·건너뜀·있음과
/// 시간 예산), opencode 예산 꼬리말과 전달 안내, 재개 요청 줄. Python `test_dry_run_outputs_argv_and_prompt`·`test_dry_run_skips_scope_audit`·
/// `test_dry_run_displays_configured_fallback_mapping`·`test_dry_run_shows_fallback_time_budget`·`test_dry_run_reports_fallback_skip_reason`·
/// `test_fallback_identical_to_primary_is_loud_skip`·`test_dry_run_budget_reflects_opencode_watchdog_retries`·
/// `test_dry_run_previews_the_resume_round_without_sending` 를 바꿔 옮김.
#[test]
fn dry_run_previews_without_side_effects() {
    let home = DelegateHome::new("dry");
    let before = home.flow.state();
    let run = home.run("developer", &["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("=== [dry-run] pm delegate 미리보기 (미실행) ===\nrole: developer · tier: normal · 권한 기준: write\n해소: harness=claude model=opus reasoning=None\n대체 하네스·모델: 미설정 (인프라 실패 시 기존 fail-loud)\n"), "{}", run.out);
    assert!(run.out.contains("\nargv: claude -p --output-format stream-json") && run.out.contains("--- 합성 프롬프트 ---\n너는 이 프로젝트의 developer"));
    assert!(run.out.ends_with("TASK 본문\n\n=== [dry-run] 위임 호출 생략 ===\n"), "{}", run.out);
    assert_eq!((home.flow.state(), home.calls(), home.raw_rows().len()), (before, 0, 0));
    home.add_conf("delegate.developer.fallback.harness=opencode\ndelegate.developer.fallback.model=prov/m");
    let run = home.run("developer", &["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("대체 하네스·모델: harness=opencode model=prov/m reasoning=None (인프라 실패에만 1회)\n대체 동작 시간 예산: 최악 primary "), "{}", run.out);
    assert!(run.out.contains("(두 번째 대체 동작 없음 · opencode 는 첫-이벤트 워치독 재시도분 포함)"));
    let run = home.run("developer", &["--dry-run", "--harness", "claude", "--model", "opus"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("대체 동작: 안 함 — CLI 완전지정(--harness/--model)은 설정 미참조 원자 override"), "{}", run.out);
    home.add_conf("delegate.developer.fallback.harness=claude\ndelegate.developer.fallback.model=opus");
    let run = home.run("developer", &["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("대체 동작: 안 함 — 대체 하네스·모델 tuple 이 primary 와 동일(claude/opus) — 한도 소진된 같은 채널 재타격 금지"), "{}", run.out);
    let run = home.run("researcher", &["--dry-run", "--harness", "opencode", "--model", "prov/m", "--resume-from", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("\n  (opencode: 실행 시 합성 프롬프트를 작업 폴더 하위"), "{}", run.out);
    assert!(run.out.contains("세션 재사용: 미적용 — fresh + full payload (사유는 stderr 안내)"));
    assert_eq!(home.calls(), 0);
}

/// codex dry-run 의 권한 좌표 — 쓰는 역할은 git 메타데이터 쓰기 뿌리를 `--add-dir` 로 내고, 읽는 역할은 원 저장소 뿌리를 숨기고 실행과
/// 같은 다시 잡기 안내를 붙인다. Python `test_dry_run_write_shows_git_root`·`test_dry_run_read_hides_source_git_root_and_keeps_preamble`·
/// `test_real_execution_prompt_carries_reanchor_preamble`(실행 쪽은 가짜 하네스 프롬프트로) 을 바꿔 옮김.
#[test]
fn codex_dry_run_states_the_permission_coordinates() {
    let home = DelegateHome::new("codex-dry");
    let git_dir = home.flow.home.join(".repos").join("code.git").display().to_string();
    let write = home.run("developer", &["--dry-run", "--harness", "codex", "--model", "gpt-x"]);
    assert_eq!(write.code, 0, "{}", write.err);
    assert!(write.out.lines().any(|line| line.starts_with("argv: codex ") && line.contains(&git_dir)), "{}", write.out);
    let read = home.run("researcher", &["--dry-run", "--harness", "codex", "--model", "gpt-x"]);
    assert_eq!(read.code, 0, "{}", read.err);
    assert!(read.out.lines().any(|line| line.starts_with("argv: codex ") && !line.contains(&git_dir)), "{}", read.out);
    assert!(read.out.contains("[격리 실행 좌표 — 엔진 값]\n검토 대상(diff·git 상태·회귀 소스) 절대경로: "), "{}", read.out);
    let run = home.run("researcher", &["--harness", "codex", "--model", "gpt-x"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(home.prompt_of(0).contains("[격리 실행 좌표 — 엔진 값]"));
}

/// opencode 전달 파일 — 합성 프롬프트를 `--file` 로 받고 실행 뒤 임시 파일이 남지 않는다. Python `test_opencode_prompt_file_channel`·
/// `test_opencode_prompt_tempfile_cleaned_up` 을 바꿔 옮김.
#[test]
fn opencode_receives_the_prompt_file_and_it_is_cleaned_up() {
    let home = DelegateHome::new("opencode");
    let run = home.run("researcher", &["--harness", "opencode", "--model", "prov/m"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let calls = std::fs::read_to_string(home.state.join("calls.jsonl")).unwrap();
    assert!(calls.contains("\"--file\"") && calls.contains("\"file\": {\"len\": "), "{calls}");
    assert!(home.prompt_of(0).contains("TASK 본문"));
    let wire = home.flow.tree.join(".project_manager/.local/delegate");
    let left: Vec<_> = std::fs::read_dir(&wire).map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect()).unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
}

/// raw 파일 머리의 출처 줄 — 설정 해소는 `local-conf`, CLI 완전 지정은 `cli-override` 와 해소 묶음. Python
/// `test_delegate_primary_raw_records_conf_and_profile`·`test_delegate_cli_override_raw_records_override_source` 를 바꿔 옮김(분기 경고 단언은
/// 뺌, D11).
#[test]
fn raw_record_carries_the_profile_source() {
    let home = DelegateHome::new("provenance");
    assert_eq!(home.run("developer", &[]).code, 0);
    assert_eq!(home.run("developer", &["--harness", "codex", "--model", "gpt-x"]).code, 0);
    let rows = home.raw_rows();
    let header = |index: usize| std::fs::read_to_string(rows[index].get("raw_path").and_then(JValue::as_str).unwrap()).unwrap();
    let conf = home.flow.home.join(".project_manager").join("local.conf").display().to_string();
    assert!(header(0).contains(&format!("# local_conf: {conf}\n# profile_source: local-conf\n# resolved_profile: (harness=claude, model=opus, reasoning=None)\n")), "{}", header(0));
    assert!(header(1).contains("# profile_source: cli-override\n# resolved_profile: (harness=codex, model=gpt-x, reasoning=None)\n"), "{}", header(1));
}

/// `--attach-raw` — 지목 티켓의 최근 완료 회신을 프롬프트 끝 절에 싣고, 없는 지목은 `fail_loud`. Python
/// `test_t0650_attach_raw_selects_latest_completed_and_preserves_reply_in_prompt`·`test_t0650_attach_raw_missing_or_unfinished_is_fail_loud` 를
/// 바꿔 옮김.
#[test]
fn attach_raw_carries_the_reply_or_fails_loud() {
    let home = DelegateHome::new("attach");
    home.actions(&["fill_review\t첨부할 회신 원문"]);
    assert_eq!(home.run("architect", &["--ticket", "T-0001"]).code, 0);
    home.actions(&[]);
    let run = home.run("researcher", &["--attach-raw", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(home.prompt_of(1).contains("첨부할 회신 원문"), "{}", home.prompt_of(1));
    let run = home.run("researcher", &["--attach-raw", "T-0099"]);
    assert_eq!(run.code, 1);
    assert!(run.err.ends_with(&format!("{NO_SILENT_SUBSTITUTE_NOTE}\n")), "{}", run.err);
}

/// 어댑터 편집 경고 — 위임이 등록된 어댑터 폴더를 고치면 끝에 경고(종료는 회신대로). Python
/// `test_adapter_roots_are_snapshotted_with_preamble_before_delegation` 을 바꿔 옮김.
#[test]
fn adapter_edit_is_warned_after_the_run() {
    let home = DelegateHome::new("adapter");
    home.actions(&["write\t.codex/a.md=changed"]);
    let run = home.run("developer", &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains(".codex/a.md"), "{}", run.err);
}

/// 묶음 기록에 통합 브랜치 좌표가 없으면 묶음 리뷰 준비가 멈춘다. Python `test_review_input_refuses_a_record_without_branch_coordinates`.
#[test]
fn cluster_review_needs_branch_coordinates() {
    let home = DelegateHome::new("no-branch");
    let tree = home.flow.tree.display().to_string();
    let run = home.pm(&["--role", "code-reviewer", "--cwd", &tree, "--cluster", "C-gen", "--dry-run"]);
    assert_loud(&run, "오류: 묶음 리뷰 준비 실패: 묶음 기록에 통합 브랜치 좌표가 없습니다: C-gen (branch=— · base_branch=—)");
}

/// 범위 판정은 위임 전체에 한 번이고 실패 끝 갈래에서도 돈다 — 하네스 실패 뒤에도, 대체 하네스까지 간 뒤에도 범위 밖 경고가 한 번.
/// Python `test_scope_audit_reports_on_fail_loud_path`·`test_scope_audit_covers_whole_delegation_once_including_fallback` 을 바꿔 옮김.
#[test]
fn scope_audit_runs_once_on_failure_and_fallback_paths() {
    let home = DelegateHome::new("scope-fail");
    home.flow.architect_done("T-0002");
    home.actions(&["write\tstray.txt=x"]);
    home.modes(&["fail"]);
    let run = home.run("developer", &["--ticket", "T-0002"]);
    assert_eq!(run.code, 1);
    assert_eq!(run.err.matches("stray.txt").count(), 1, "{}", run.err);
    let home = DelegateHome::new("scope-fallback");
    home.flow.architect_done("T-0002");
    home.add_conf("delegate.developer.fallback.harness=codex\ndelegate.developer.fallback.model=gpt-x");
    home.actions(&["write\tstray.txt=x"]);
    home.modes(&["quota", "ok"]);
    let run = home.run("developer", &["--ticket", "T-0002"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.err.matches("stray.txt").count(), 1, "{}", run.err);
}

/// 자식 환경 허용 목록 — `pm` 에 준 임의 변수는 가짜 하네스에 닿지 않는다. Python `test_env_allowlist_applied_in_main` 을 바꿔 옮김.
#[test]
fn child_environment_is_allowlisted() {
    let home = DelegateHome::new("allowlist");
    let args = home.base_args("developer");
    let run = home.pm_with(&args.iter().map(String::as_str).collect::<Vec<_>>(), &[("SECRET_TOKEN_X", "v")]);
    assert_eq!(run.code, 0, "{}", run.err);
    let calls = std::fs::read_to_string(home.state.join("calls.jsonl")).unwrap();
    assert!(!calls.contains("SECRET_TOKEN_X") && calls.contains("\"PATH\""), "{calls}");
}

/// touches 겹침 사전 경고는 dry-run 에도 나온다(쓰는 역할, 같은 주체가 잡은 다른 티켓과 겹침). Python `test_dry_run_still_shows_pre_warning`.
#[test]
fn touch_overlap_warning_shows_in_dry_run() {
    let home = DelegateHome::new("overlap");
    let tickets = home.flow.board.join("tickets");
    let mine = tickets.join("open/T-0001-t.md");
    std::fs::write(&mine, std::fs::read_to_string(&mine).unwrap().replace("cluster: C-gen\n", "cluster: C-gen\nclaimed_by: s1\ntouches:\n- x.py\n")).unwrap();
    let other = std::fs::read_to_string(tickets.join("open/T-0002-t.md")).unwrap().replace("status: open\n", "status: claimed\n").replace("cluster: C-gen\n", "cluster: C-gen\nclaimed_by: s1\ntouches:\n- x.py\n");
    std::fs::write(tickets.join("claimed/T-0002-t.md"), other).unwrap();
    std::fs::remove_file(tickets.join("open/T-0002-t.md")).unwrap();
    home.flow.git(&home.flow.board, &["add", "-A"]);
    home.flow.git(&home.flow.board, &["commit", "-qm", "claim"]);
    let run = home.run("architect", &["--ticket", "T-0001", "--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("T-0002") && run.err.contains("x.py"), "{}", run.err);
}


fn review_args(home: &DelegateHome) -> Vec<String> {
    ["--role", "code-reviewer", "--cwd", &home.flow.tree.display().to_string(), "--cluster", "C-gen"].iter().map(|value| value.to_string()).collect()
}

fn pm_owned(home: &DelegateHome, args: &[String]) -> Run {
    home.pm(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// 리뷰할 diff 가 없으면 묶음 리뷰 준비가 멈춘다. Python `test_review_input_refuses_an_empty_span`.
#[test]
fn cluster_review_refuses_an_empty_span() {
    let home = review_home_without_change("empty-span");
    let run = pm_owned(&home, &review_args(&home));
    assert_loud(&run, "오류: 묶음 리뷰 준비 실패: ");
    assert!(run.err.contains("리뷰할 diff 가 없습니다"), "{}", run.err);
    assert_eq!(home.calls(), 0);
}

/// 변경 파일 이름은 NUL 구분으로 받아 줄바꿈·따옴표가 든 이름도 그대로 프롬프트 JSON 목록에 싣고, 이름 조회 git 이 실패하면 준비가
/// 멈춘다. Python `test_cluster_input_preserves_nul_paths_and_rejects_name_query_failure` 를 바꿔 옮김(가짜 git 감싸개).
#[cfg(unix)]
#[test]
fn cluster_review_keeps_nul_paths_and_refuses_a_name_query_failure() {
    let home = review_home_without_change("nul-paths");
    let odd = " 한글 '파일'\n.py";
    std::fs::write(home.flow.tree.join(odd), "x\n").unwrap();
    home.flow.git(&home.flow.tree, &["add", "-A"]);
    home.flow.git(&home.flow.tree, &["commit", "-qm", "odd"]);
    let run = pm_owned(&home, &review_args(&home));
    assert_eq!(run.out, "판정: 통과\n- 없음\n", "{}", run.err);
    let line = home.prompt_of(0).lines().find(|line| line.starts_with("- 변경 파일")).unwrap().to_string();
    assert!(line.ends_with(&format!(": [{}]", pm_pycompat::pyjson::dumps_str(odd))), "{line}");
    let home = review_home("name-query");
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("git")).find(|path| path.is_file()).unwrap();
    let wrapper = home.bin.join("git");
    crate::common::fake_exec::write_executable(&wrapper, format!("#!/bin/sh\ncase \"$*\" in *--name-only*) echo 'name query failed' >&2; exit 128 ;; esac\nexec '{}' \"$@\"\n", git.display()));
    let run = pm_owned(&home, &review_args(&home));
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("name query failed"), "{}", run.err);
    assert_eq!(home.calls(), 0);
}

/// 호출층 상한 안내의 요구치는 최악 스폰 수를 센다 — 재사용 미요청은 primary + 대체, 재사용 라운드는 primary 둘 + 대체(여유 10초
/// 더함). Python `test_declared_execution_budget_matches_worst_case_spawn_count` 를 바꿔 옮김(요구치를 안내 글에서 읽음).
#[test]
fn cap_advisory_counts_the_worst_case_spawns() {
    let home = DelegateHome::new("cap-budget");
    home.add_conf("delegate.architect.fallback.harness=codex\ndelegate.architect.fallback.model=gpt-x");
    home.actions(&["fill_copy\t산출."]);
    assert_eq!(home.run("architect", &["--ticket", "T-0001"]).code, 0);
    home.actions(&[]);
    let cap = [("CLAUDECODE", "1"), ("BASH_MAX_TIMEOUT_MS", "1000")];
    let required = |extra: &[&str]| {
        let mut args = home.base_args("architect");
        args.extend(["--dry-run", "--timeout", "100000"].iter().chain(extra).map(|value| value.to_string()));
        let run = home.pm_with(&args.iter().map(String::as_str).collect::<Vec<_>>(), &cap);
        assert_eq!(run.code, 0, "{}", run.err);
        let budgets: Vec<u64> = run.out.lines().find(|line| line.starts_with("대체 동작 시간 예산: 최악 primary ")).unwrap()
            .split(|ch: char| !ch.is_ascii_digit()).filter(|part| !part.is_empty()).map(|part| part.parse().unwrap()).collect();
        let shown: u64 = run.err.split("최소 ").nth(1).unwrap().split("ms").next().unwrap().parse().unwrap();
        (budgets[0], budgets[1], shown / 1000)
    };
    let (primary, fallback, plain) = required(&[]);
    assert_eq!(plain, primary + fallback + 10);
    let (primary, fallback, resumed) = required(&["--resume-from", "T-0001"]);
    assert_eq!(resumed, primary * 2 + fallback + 10);
}

/// 재개 라운드의 티켓은 이어받은 기록의 티켓이고 명시 `--ticket` 이 이긴다. 리뷰 라운드 기록은 만들지 않는다. Python
/// `test_explicit_ticket_wins_over_the_inherited_one`·`test_review_round_record_is_never_touched` 를 바꿔 옮김.
#[test]
fn resume_inherits_the_ticket_and_explicit_ticket_wins() {
    let home = DelegateHome::new("inherit");
    assert_eq!(home.run("researcher", &["--ticket", "T-0001"]).code, 0);
    assert_eq!(home.run("researcher", &["--resume-from", "T-0001"]).code, 0);
    assert_eq!(home.run("researcher", &["--resume-from", "T-0001", "--ticket", "T-0002"]).code, 0);
    let tickets: Vec<String> = home.raw_rows().iter().map(|row| row.get("ticket").and_then(JValue::as_str).unwrap_or("").to_string()).collect();
    assert_eq!(tickets, ["T-0001", "T-0001", "T-0002"]);
    assert_eq!(attempts(&home), ["primary", "resume", "resume"]);
    assert!(!home.flow.home.join(".project_manager/.local").join(pm_infra::review_rounds::REVIEW_ROUNDS_RECORD_NAME).exists());
}

/// codex 재개는 재개 argv 에 세션 id 를 싣고, 바뀐 부분 표준 입력에 `--attach-raw` 원문을 함께 싣는다. Python
/// `test_t0650_codex_resume_and_attach_raw_share_json_stdin_pipeline` 을 바꿔 옮김.
#[test]
fn codex_resume_carries_the_attached_reply_on_stdin() {
    let home = DelegateHome::new("codex-resume");
    home.conf(&delegate_support::BASE_CONF.replace("delegate.architect.harness=claude\ndelegate.architect.model=opus", "delegate.architect.harness=codex\ndelegate.architect.model=gpt-x"));
    home.actions(&["fill_review\t직전 라운드 원문"]);
    assert_eq!(home.run("architect", &["--ticket", "T-0001"]).code, 0);
    home.actions(&[]);
    let run = home.run("architect", &["--resume-from", "T-0001", "--attach-raw", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let calls: Vec<String> = std::fs::read_to_string(home.state.join("calls.jsonl")).unwrap().lines().map(str::to_string).collect();
    assert!(calls[1].contains("\"resume\"") && calls[1].contains("0199a0b0-0000-7000-8000-00000000c0de"), "{}", calls[1]);
    assert!(home.prompt_of(1).contains("직전 라운드 원문"), "{}", home.prompt_of(1));
}

/// opencode 추론 값은 실행과 같은 작업 폴더에서 그 모델의 variants 를 조회해 확인한다(dry-run 포함, 조회 한 번). Python
/// `test_opencode_reasoning_checked_with_run_cwd_and_env` 를 바꿔 옮김.
#[cfg(unix)]
#[test]
fn opencode_reasoning_is_checked_in_the_run_folder() {
    let home = DelegateHome::new("oc-reasoning");
    let listing = r#"{"location": {"directory": "."}, "data": [{"id": "glm-5.2:cloud", "providerID": "ollama", "variants": [], "limit": {"context": 200000, "output": 32000}}]}"#;
    std::fs::write(home.flow.tmp.join("listing.txt"), listing).unwrap();
    let log = home.flow.tmp.join("listing-calls.txt");
    let script = format!("#!/bin/sh\npwd >> '{}'\nif [ \"$*\" = \"api GET /api/model --standalone\" ]; then cat '{}'; exit 0; fi\nexit 2\n", log.display(), home.flow.tmp.join("listing.txt").display());
    crate::common::fake_exec::write_executable(&home.bin.join("opencode"), script);
    home.add_conf("delegate.researcher.harness=opencode\ndelegate.researcher.model=ollama/glm-5.2:cloud\ndelegate.researcher.reasoning=high");
    let run = home.run("researcher", &["--dry-run"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("허용집합") && run.err.contains("ollama/glm-5.2:cloud"), "{}", run.err);
    let folders = std::fs::read_to_string(&log).unwrap();
    assert_eq!(folders.lines().collect::<Vec<_>>(), [home.flow.tree.display().to_string()]);
}

/// opencode 전달 파일 자리가 작업 폴더 밖(링크)이면 traceback 없이 종료 1, 하네스 0. 대체 하네스로 가서 만나도 같다. Python
/// `test_opencode_external_symlink_prepare_is_main_rc1_without_traceback`·`test_opencode_external_symlink_fallback_prepare_is_main_rc1_without_traceback`.
#[cfg(unix)]
#[test]
fn opencode_wire_outside_the_sandbox_is_refused() {
    let home = DelegateHome::new("oc-outside");
    let outside = home.flow.tmp.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, home.flow.tree.join(".project_manager")).unwrap();
    let run = home.run("researcher", &["--harness", "opencode", "--model", "prov/m"]);
    assert_loud(&run, "sandbox 밖");
    assert!(!run.err.contains("Traceback"));
    assert_eq!(home.calls(), 0);
    home.add_conf("delegate.developer.fallback.harness=opencode\ndelegate.developer.fallback.model=prov/m");
    home.modes(&["quota"]);
    let run = home.run("developer", &[]);
    assert_loud(&run, "sandbox 밖");
    assert_eq!(home.calls(), 1);
}

/// 전달 파일 삭제가 실패하면 경로와 오류를 경고하되 성공 회신과 종료 0 은 그대로다. Python
/// `test_opencode_cleanup_failure_warns_and_preserves_main_result` 를 바꿔 옮김(가짜 하네스가 전달 파일 폴더를 읽기 전용으로).
#[cfg(unix)]
#[test]
fn opencode_wire_cleanup_failure_warns_and_keeps_the_reply() {
    let home = DelegateHome::new("oc-cleanup");
    home.actions(&["lock_prompt_dir\t-"]);
    let run = home.run("researcher", &["--harness", "opencode", "--model", "prov/m"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, "판정: 통과\n- 없음\n");
    assert!(run.err.contains("삭제 실패"), "{}", run.err);
}

/// `test_dry_run_prompt_carries_three_absolute_values`, `test_dry_run_developer_role_has_no_reanchor_preamble`(R4-10 이 더함) — codex
/// 읽기 역할의 dry-run 프롬프트에 검토 대상·실행 root·쓰기 경로 절대값과 `git -C <절대경로>` 예시가 실리고, developer 에는 그 머리말이
/// 없다.
#[test]
fn dry_run_read_role_prompt_carries_the_reanchor_values() {
    let home = DelegateHome::new("dry-reanchor");
    let tree = home.flow.tree.display().to_string();
    let prompt = home.flow.tree.join("prompt.md");
    std::fs::write(&prompt, "임의 프롬프트 본문").unwrap();
    let prompt = prompt.display().to_string();
    let run = |role: &str| home.pm(&["--role", role, "--harness", "codex", "--model", "gpt-x", "--prompt-file", &prompt, "--cwd", &tree, "--dry-run"]);
    let read = run("researcher");
    assert_eq!(read.code, 0, "{}", read.err);
    // 제품은 `--cwd` 를 `std::path::absolute` 로 풀어 찍고(Windows 에서는 구분자가 `\` 로 맞춰진다) 안내 명령의 자리를 실행 셸 규칙으로 채운다.
    let shown = std::path::absolute(&home.flow.tree).unwrap().display().to_string();
    let token = pm_core::shell_render::render_shell_token(pm_core::platform::Os::CURRENT, &shown);
    assert!(read.out.contains(&shown), "{}", read.out);
    assert!(read.out.contains("검토 대상이 아니다") && read.out.contains("이 프로세스의 실행 root(-C):") && read.out.contains("쓰기 가능 임시 경로:"), "{}", read.out);
    assert!(read.out.contains(&format!("git -C {token} diff --cached")) && read.out.contains(&format!("git -C {token} rev-parse HEAD")), "{}", read.out);
    let write = run("developer");
    assert_eq!(write.code, 0, "{}", write.err);
    assert!(!write.out.contains("검토 대상이 아니다") && !write.out.contains("[격리 실행 좌표 — 엔진 값]"), "{}", write.out);
}

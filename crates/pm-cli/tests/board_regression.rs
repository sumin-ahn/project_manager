//! `regression run|check` 의 대상, 다시 돌리지 않기, 까닭.
use crate::common;

use common::verify_home::{Fake, VerifyHome, SLOT, TASK};
use common::Run;
use pm_core::regression_rules::Verdict;

fn ok(run: &Run) {
    code(run, 0);
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

/// 슬롯 하나와 돈 수를 세는 검증 명령.
fn counting(tag: &str) -> (VerifyHome, common::verify_home::Counted) {
    let v = VerifyHome::new(tag, Fake::Pass);
    let counted = v.counted("tests");
    v.areas(None, Some(&counted.command));
    (v, counted)
}

// ── 다시 돌리지 않기 ──────────────────────────────────────────────────

/// 통과한 내용은 다시 돌리지 않는다. 커밋 번호가 달라도 내용이 같으면 그 기록을 쓰고, 내용이 바뀌면 돈다. 명령이 바뀌어도 돈다.
#[test]
fn a_passed_tree_is_not_run_again() {
    let (v, counted) = counting("reg-once");
    let missing = v.pm(&["regression", "check", "--task", TASK]);
    code(&missing, 1);
    assert!(missing.err.contains(&format!("기록 없음: `{}`", counted.command)) && missing.err.contains("pm board regression run --cwd "), "{missing:?}");
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    let started = format!("시험 시작: `{}` (work/app_1)\n통과: `{}` (커밋 {}, ", counted.command, counted.command, &v.head(&v.slot)[..7]);
    assert!(run.out.contains(&started), "{run:?}");
    v.commit(&v.slot);
    for action in ["run", "check"] {
        let again = v.pm(&["regression", action, "--task", TASK]);
        ok(&again);
        assert!(again.out.contains("통과: ") && !again.out.contains("시험 시작"), "{again:?}");
    }
    assert_eq!((counted.runs(), v.rows().len()), (1, 1));
    std::fs::write(v.slot.join("new.txt"), "x").unwrap();
    v.home.git(&v.slot, &["add", "-A"]);
    v.home.git(&v.slot, &["commit", "-qm", "바뀜"]);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert!(run.out.contains("(work/app_1, 지난번 "), "{run:?}");
    let other = v.counted("other");
    v.areas(None, Some(&other.command));
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert_eq!((counted.runs(), other.runs()), (2, 1));
}

/// 실패한 내용은 까닭이 없으면 다시 돌리지 않는다. 사용자의 터미널은 까닭을 적을 수 있고, 통과하면 풀린다.
#[test]
fn a_failed_tree_needs_a_reason() {
    let (v, counted) = counting("reg-reason");
    counted.fail(true);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with(&format!("실패: `{}` 종료 3 (커밋 ", counted.command)) && run.err.contains("--after-failure '<까닭>'"), "{run:?}");
    counted.fail(false);
    for action in ["run", "check"] {
        let again = v.pm(&["regression", action, "--task", TASK]);
        code(&again, 1);
        assert!(again.err.contains("같은 내용이라 다시 돌리지 않는다.") && again.err.contains("  pm session assign qa <묶음> '<글>'\n"), "{again:?}");
    }
    assert_eq!(counted.runs(), 1);
    let blank = v.pm(&["regression", "run", "--task", TASK, "--after-failure", " "]);
    code(&blank, 1);
    assert!(blank.err.contains("까닭이 비어 있다"), "{blank:?}");
    code(&v.pm(&["regression", "check", "--task", TASK, "--after-failure", "원격"]), 2);
    let reasoned = v.pm(&["regression", "run", "--task", TASK, "--after-failure", "원격이 멎음"]);
    ok(&reasoned);
    assert_eq!(v.rows().last().unwrap().after_failure.as_deref(), Some("원격이 멎음"));
    ok(&v.pm(&["regression", "check", "--task", TASK]));
    let none = v.pm(&["regression", "run", "--task", TASK, "--after-failure", "또"]);
    code(&none, 1);
    assert!(none.err.contains("실패한 기록이 없어"), "{none:?}");
    assert_eq!(counted.runs(), 2);
}

/// 까닭은 QA 세션과 터미널만 적는다. PM 과 등록하지 않은 세션은 돌리지 않고 거절한다. QA 는 맡은 일의 슬롯이 대상이다.
#[test]
fn only_qa_and_the_terminal_give_a_reason() {
    let (v, counted) = counting("reg-who");
    v.sessions(&[("pm", "s-pm", None), ("qa", "s-qa", None), ("developer", "s-dev", None)]);
    counted.fail(true);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    counted.fail(false);
    for session in ["s-pm", "s-unknown"] {
        let run = v.pm_in(session, &["regression", "run", "--task", TASK, "--after-failure", "원격"]);
        code(&run, 1);
        assert_eq!(run.err, "멈춤: 까닭은 QA 세션이나 사용자의 터미널에서만 적는다. `pm session assign qa <묶음> '<글>'`\n");
    }
    code(&v.pm_in("s-dev", &["regression", "run", "--after-failure", "원격"]), 1);
    assert_eq!(counted.runs(), 1);
    ok(&v.pm_in("s-qa", &["regression", "run", "--after-failure", "원격"]));
    assert_eq!((counted.runs(), v.rows().last().unwrap().place.as_str()), (2, SLOT));
    ok(&v.pm_in("s-dev", &["regression", "check"]));
}

/// 커밋하지 않은 변경이 있으면 돌지만 적지 않는다. 도는 동안 커밋이 바뀌면 적지 않고 거절한다.
#[test]
fn an_unclean_or_moving_tree_leaves_no_row() {
    let (v, counted) = counting("reg-dirty");
    std::fs::write(v.slot.join("draft.txt"), "x").unwrap();
    let run = v.pm(&["regression", "run", "--task", TASK]);
    ok(&run);
    assert!(run.err.contains("커밋하지 않은 변경이 있어 결과를 적지 않았다. 시험은 종료 0. 변경: draft.txt"), "{run:?}");
    counted.fail(true);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    std::fs::remove_file(v.slot.join("draft.txt")).unwrap();
    v.areas(None, Some(&v.fake(Fake::CommitFile)));
    let moved = v.pm(&["regression", "run", "--task", TASK]);
    code(&moved, 1);
    assert!(moved.err.starts_with("멈춤: 시험하는 동안 바뀌었다: during-run.txt."), "{moved:?}");
    assert!(v.rows().is_empty());
}

/// 도는 동안 세션이 만든 새 파일(고치는 중 표시가 있다)에 기댄 결과는 적지 않는다. 표시 없는 새 파일은 시험이 남긴 것이라 막지 않는다.
#[test]
fn a_new_file_of_a_session_leaves_no_row() {
    let v = VerifyHome::new("reg-new-file", Fake::Pass);
    v.areas(None, Some("git config -f a/half.txt a.b c"));
    std::fs::create_dir_all(v.slot.join("a")).unwrap();
    let leases = |editing: &str| v.leases(&format!(r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"{editing}}}], "tasks": [{{"name": "{TASK}"}}]}}"#));
    leases(r#", "editing": {"a/half.txt": 3}"#);
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("멈춤: 시험하는 동안 바뀌었다: a/half.txt."), "{run:?}");
    assert!(v.rows().is_empty());
    std::fs::remove_file(v.slot.join("a/half.txt")).unwrap();
    leases("");
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert!(v.slot.join("a/half.txt").exists() && v.rows().len() == 1);
}

// ── 검증 값 ───────────────────────────────────────────────────────────

/// 슬롯의 값이 저장소의 값을 가린다. `none` 은 돌리지 않고 통과이고, 틀린 값과 정하지 않은 값은 정하는 명령을 알리고 거절이다.
#[test]
fn the_slot_value_hides_the_repository_value() {
    let v = VerifyHome::new("reg-values", Fake::Fail);
    let lease = |verify: &str| v.leases(&format!(
        r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work", "verify": "{verify}"}}], "tasks": [{{"name": "{TASK}"}}]}}"#
    ));
    for action in ["run", "check"] {
        lease("none");
        let none = v.pm(&["regression", action, "--task", TASK]);
        ok(&none);
        assert!(none.out.ends_with("시험 없음: 저장소 app 은 검증하지 않기로 했다\n"), "{none:?}");
        lease("user");
        let bad = v.pm(&["regression", action, "--task", TASK]);
        code(&bad, 1);
        assert!(bad.err.starts_with("멈춤: ") && bad.err.contains(&format!("pm config verify {SLOT} <값>")), "{bad:?}");
    }
    assert!(v.rows().is_empty());
    lease(&format!("command: {}", v.fake(Fake::Pass)));
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    lease("");
    v.areas(None, None);
    let unset = v.pm(&["regression", "run", "--task", TASK]);
    code(&unset, 1);
    assert!(unset.err.contains("저장소 app 의 검증 방법을 정하지 않았다. `pm config verify app none`"), "{unset:?}");
}

// ── 대상 ──────────────────────────────────────────────────────────────

/// 대상을 적지 않으면 PM 홈이다. 홈이 담은 등록 저장소가 있으면 그것을 시험하고, 기록 폴더만 바뀐 커밋은 같은 내용이다.
#[test]
fn an_embedded_home_ignores_its_records() {
    let v = VerifyHome::new("reg-embedded", Fake::Fail);
    let counted = v.counted("home");
    v.areas(Some(&counted.command), None);
    ok(&v.pm(&["regression", "run"]));
    v.home.git(&v.home.root, &["add", "-A"]);
    v.home.git(&v.home.root, &["commit", "-qm", "기록만"]);
    ok(&v.pm(&["regression", "run"]));
    let row = v.rows().remove(0);
    assert_eq!((counted.runs(), row.place.as_str(), row.tree.len()), (1, ".", 64));
    std::fs::write(v.home.root.join("code.txt"), "x").unwrap();
    v.home.git(&v.home.root, &["add", "-A"]);
    v.home.git(&v.home.root, &["commit", "-qm", "코드"]);
    ok(&v.pm(&["regression", "run"]));
    assert_eq!(counted.runs(), 2);
}

/// 등록한 코드가 없는 홈에서 대상을 적지 않으면, 빌린 슬롯이 있을 때는 그 목록과 거절이고 없을 때는 할 일이 없다.
#[test]
fn a_split_home_asks_for_the_folder() {
    let v = VerifyHome::new("reg-split", Fake::Fail);
    let text = std::fs::read_to_string(v.home.pm_dir().join("areas.md")).unwrap();
    let without: String = text.split_inclusive('\n').filter(|line| !line.starts_with("| proj ")).collect();
    std::fs::write(v.home.pm_dir().join("areas.md"), without).unwrap();
    for action in ["run", "check"] {
        let asked = v.pm(&["regression", action]);
        code(&asked, 1);
        assert_eq!(asked.err, "멈춤: PM 홈에 등록한 코드가 없다. 시험할 폴더를 적는다: `pm board regression run --cwd <폴더>`. 빌린 슬롯: work/app_1\n");
    }
    v.leases(r#"{"leases": []}"#);
    let run = v.pm(&["regression", "run"]);
    ok(&run);
    assert_eq!(run.out, "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다). 실행·기록하지 않는다.\n");
}

/// 대여 행이 없는 폴더, 빈 `--cwd`, `--task` 와 섞은 `--cwd`, 슬롯이 여럿인 task 는 돌리지 않고 거절한다.
#[test]
fn unclear_targets_are_refused() {
    let (v, counted) = counting("reg-unclear");
    let other = v.home.root.join("elsewhere");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let run = v.pm(&["regression", "run", "--cwd", other.to_str().unwrap()]);
    code(&run, 1);
    assert!(run.err.contains("는 검증 대상 트리가 아니다"), "{run:?}");
    let run = v.pm(&["regression", "run", "--cwd", ""]);
    code(&run, 1);
    assert_eq!(run.err, "[중단] regression 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.\n");
    let run = v.pm(&["regression", "run", "--task", TASK, "--cwd", v.slot.to_str().unwrap()]);
    code(&run, 1);
    assert!(run.err.starts_with("[중단] --cwd 는 --task, --repo, --slot 과 함께 쓸 수 없다."), "{run:?}");
    v.add_slot("app", 2, TASK);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    assert_eq!(counted.runs(), 0);
    ok(&v.pm(&["regression", "run", "--task", TASK, "--repo", "app", "--slot", "2"]));
    std::fs::write(v.slot.join("other.txt"), "x").unwrap();
    v.home.git(&v.slot, &["add", "-A"]);
    v.home.git(&v.slot, &["commit", "-qm", "다른 내용"]);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    let places: Vec<String> = v.rows().into_iter().map(|row| row.place).collect();
    assert_eq!(places, ["work/app_2", SLOT]);
}

/// 읽기 전용 슬롯은 task 로 고르지 못한다.
#[test]
fn a_readonly_slot_is_not_a_target() {
    let (v, counted) = counting("reg-readonly");
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Pass)));
    v.leases(r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "t1", "state": "leased", "role": "readonly"}], "tasks": [{"name": "t1"}]}"#);
    for args in [["regression", "run"], ["live-test", "record"]] {
        let run = v.pm(&[&args[..], &["--task", TASK, "--repo", "app", "--slot", "1"]].concat());
        code(&run, 1);
        assert!(run.err.contains("readonly"), "{run:?}");
    }
    assert_eq!(counted.runs(), 0);
}

/// `.git` 이 없는 대여 슬롯에서는 PM 홈의 커밋을 시험한 것으로 적지 않는다.
#[test]
fn a_gitless_slot_never_records_the_home() {
    let (v, counted) = counting("reg-gitless");
    std::fs::remove_dir_all(v.slot.join(".git")).unwrap();
    for action in ["run", "check"] {
        let run = v.pm(&["regression", action, "--cwd", v.slot.to_str().unwrap()]);
        code(&run, 1);
        assert!(run.err.starts_with("[엔진 오류] 실행 오류: "), "{run:?}");
        code(&v.pm(&["regression", action, "--task", TASK]), 1);
    }
    assert_eq!(counted.runs(), 0);
}

/// 슬롯에 `.project_manager` 가 있는 저장소에서 불러도 PM 홈의 기록을 쓴다.
#[test]
fn a_copy_of_the_home_uses_the_records_of_the_owner() {
    let (v, counted) = counting("reg-owner");
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    assert_eq!((counted.runs(), v.rows().len()), (1, 1));
    assert!(!v.slot.join(".project_manager/.local").exists());
}

// ── 환경과 출력 ───────────────────────────────────────────────────────

/// 시험은 UTF-8 환경과 나머지 환경을 받고, 세션 번호는 받지 않는다. 두 출력은 나뉘어 그대로 흐른다.
#[test]
fn the_child_gets_the_environment_without_the_session() {
    let v = VerifyHome::new("reg-env", Fake::Pass);
    v.sessions(&[("qa", "s-qa", None)]);
    let folder = v.home.tmp.0.join("fake");
    #[cfg(unix)]
    let command = {
        let path = folder.join("envprint");
        common::fake_exec::write_executable(&path, "#!/bin/sh\necho \"U=$PYTHONUTF8 E=$PYTHONIOENCODING K=$KEEP_ME S=$CLAUDE_CODE_SESSION_ID.\"\necho err-line >&2\n");
        path
    };
    #[cfg(windows)]
    let command = {
        let path = folder.join("envprint.cmd");
        std::fs::write(&path, "@echo off\r\necho U=%PYTHONUTF8% E=%PYTHONIOENCODING% K=%KEEP_ME% S=%CLAUDE_CODE_SESSION_ID%.\r\n>&2 echo err-line\r\n").unwrap();
        path
    };
    v.areas(None, Some(command.to_str().unwrap()));
    let env = [("KEEP_ME", "kept"), ("PYTHONIOENCODING", "latin-1"), ("CLAUDE_CODE_SESSION_ID", "s-qa")];
    let run = v.home.pm_env(&["regression", "run", "--task", TASK], &env);
    ok(&run);
    assert!(run.out.contains("U=1 E=utf-8 K=kept S=.") && run.err.contains("err-line"), "{run:?}");
}

/// 읽지 못하는 기록의 줄은 파일과 줄 번호를 적은 엔진 오류이고 시험은 돌지 않는다.
#[test]
fn a_broken_row_stops_before_the_tests() {
    let (v, counted) = counting("reg-broken");
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    let path = v.local().join("regression.jsonl");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}{{broken\n")).unwrap();
    let run = v.pm(&["regression", "run", "--task", TASK]);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] 시험 기록: ") && run.err.contains("regression.jsonl 2번째 줄: "), "{run:?}");
    assert_eq!(counted.runs(), 1);
}

/// 인계와 시작 출력이 읽는 판정도 같은 기록이다.
#[test]
fn the_slot_verdict_reads_the_same_record() {
    let (v, counted) = counting("reg-verdict");
    let state = || {
        let env = common::engine_env(&v.home.tmp);
        let git = pm_infra::git::RealGit::new(&env).unwrap();
        let out = common::null_out();
        let ctx = pm_infra::ctx::Ctx { home: v.home.engine_home(), cwd: &v.home.root, env: &env, git: &git, out: &out, clock: &pm_infra::clock::SystemClock };
        pm_infra::regression::slot_state(&ctx, &v.slot).unwrap()
    };
    assert_eq!(state().verdict, Ok(Verdict::Missing));
    counted.fail(true);
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    let failed = state();
    assert!(matches!(failed.verdict, Ok(Verdict::Failed(row)) if row.rc == 3));
    assert!(failed.text.starts_with("실패: "), "{}", failed.text);
    // 검증 방법을 정하지 않았으면 판정하지 않는다.
    v.areas(None, None);
    let unset = state();
    assert!(unset.text.starts_with("알 수 없음. 저장소 app 의 검증 방법을 정하지 않았다"), "{}", unset.text);
    assert!(unset.verdict.unwrap_err().starts_with("멈춤: 저장소 app 의 검증 방법을 정하지 않았다"));
}

/// 귀속 쓰기 명령은 저장소와 슬롯의 번호로 정체성을 받지 않는다.
#[test]
fn provenance_commands_reject_slot_coordinates() {
    let v = VerifyHome::new("reg-provenance", Fake::Pass);
    code(&v.pm(&["reid", "T-0001=T-0002", "--repo", "A", "--slot", "1"]), 2);
    code(&v.pm(&["complete", "T-0001", "--task", "job", "--repo", "A", "--slot", "1"]), 2);
}

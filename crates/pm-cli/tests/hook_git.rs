//! `pm hook git pre-push|pre-commit|home-pre-push` 판정을 실제 실행 파일로 돌린다(R7-06 설계 5·6장, 표 6-1·6-2).
//!
//! 임시 홈(R4-04 `VerifyHome`: 홈 뿌리 git, 슬롯 `work/app_1`, 저장소 `app` 의 보호 목록은 기본 `main`·`master`·`develop`)에서
//! 표준 입력에 ref 줄을 주고 `pm --home <홈> hook git …` 를 직접 부른다. 가짜 검증 명령은 셸 스크립트다. git 은 임시 저장소에만
//! 쓴다. 허용·우회 변수는 이 시험이 띄운 `pm` 프로세스의 환경에만 준다.

use crate::common;
use crate::slot_home::{Layout, SlotHome};

use common::verify_home::{Fake, VerifyHome, SLOT};
use common::{hermetic, Run};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const ZERO: &str = "0000000000000000000000000000000000000000";
const A1_HEAD: &str = "[pm 보호 가드] 보호 브랜치 'main' 로의 push 거부.";

/// `pm --home <홈> hook git <args>` 를 `cwd` 에서, 표준 입력 `stdin` 과 덧붙인 환경으로 돌린다.
fn hook(v: &VerifyHome, cwd: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Run {
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &v.home.tmp);
    cmd.arg("--home").arg(&v.home.root).arg("hook").arg("git").args(args).current_dir(cwd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    Run {
        code: output.status.code().expect("종료 코드"),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

fn push(v: &VerifyHome, stdin: &str, env: &[(&str, &str)]) -> Run {
    hook(v, &v.slot, &["pre-push", "--repo", "app"], stdin, env)
}

fn commit(v: &VerifyHome, cwd: &Path, env: &[(&str, &str)]) -> Run {
    hook(v, cwd, &["pre-commit", "--repo", "app"], "", env)
}

/// `refs/heads/<로컬> <sha> refs/heads/<원격> 0…` 한 줄.
fn line(local: &str, sha: &str, remote: &str) -> String {
    format!("refs/heads/{local} {sha} refs/heads/{remote} {ZERO}\n")
}

fn ok(run: &Run) {
    assert_eq!(run.code, 0, "{run:?}");
}

fn rejected(run: &Run) {
    assert_eq!(run.code, 1, "{run:?}");
}

fn err_lines(run: &Run) -> Vec<&str> {
    run.err.lines().collect()
}

const ALLOW: (&str, &str) = ("PM_ALLOW_PROTECTED_PUSH", "1");

/// 빈 폴더 하나만 든 PATH(git 을 찾지 못한다).
fn empty_path(v: &VerifyHome) -> String {
    let empty = v.home.tmp.0.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();
    empty.to_str().unwrap().to_string()
}

/// release 검사 방식 홈 — upstream 이 이 홈의 `work/app_1` 슬롯이다.
fn release_home(tag: &str) -> VerifyHome {
    let v = VerifyHome::new(tag, Fake::Pass);
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Pass)));
    v.conf(&format!("upstream.path={SLOT}"));
    v
}

fn marker(v: &VerifyHome) -> PathBuf {
    v.local().join("release-must-fix")
}

/// 보호 훅 폴더(우회 기록 자리).
fn hook_dir(v: &VerifyHome) -> PathBuf {
    let dir = v.home.pm_dir().join(".local").join("repo-hooks").join("app");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ── 막지 않을 것(표 6-2) ──

/// 바꿔 옮김 `test_generated_hook_allows_feature_push`(P01) — 비보호 브랜치 push 는 목록만 읽고 git 을 부르지 않는다(PATH 에 git 이
/// 없어도 통과).
#[test]
fn feature_push_passes_without_calling_git() {
    let v = VerifyHome::new("hook-feature", Fake::Fail);
    let head = v.head(&v.slot);
    let path = empty_path(&v);
    let run = push(&v, &line("t1", &head, "t1"), &[("PATH", &path)]);
    ok(&run);
    assert_eq!((run.out.as_str(), run.err.as_str()), ("", ""));
}

/// 바꿔 옮김 `test_generated_hook_tag_push_unaffected`(P02·P20), `test_generated_hook_loads_damaged_registry_only_for_branch_refs`(2) —
/// 태그만 push 하면 보호 목록을 읽지 않는다. 브랜치 ref 가 있으면 읽고, 읽기 오류는 엔진 오류다(`generated_hook_rejects_when_protected_registry_is_unavailable`).
#[test]
fn tag_push_never_reads_the_protected_list() {
    let v = VerifyHome::new("hook-tag", Fake::Pass);
    let head = v.head(&v.slot);
    let areas = v.home.pm_dir().join("areas.md");
    std::fs::remove_file(&areas).unwrap();
    std::fs::create_dir_all(&areas).unwrap();
    ok(&push(&v, &format!("refs/tags/v1 {head} refs/tags/v1 {ZERO}\n"), &[]));
    let run = push(&v, &format!("refs/tags/v1 {head} refs/tags/v1 {ZERO}\n{}", line("t1", &head, "t1")), &[]);
    rejected(&run);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(!run.err.contains("보호 가드"), "{run:?}");
}

/// F-002 새 시험 — `areas.md` 의 보호 목록 칸이 목록 규칙(빈 토큰·공백·`|`)을 어기면 기본 목록으로도 쓰지 않고 엔진 오류(rc 1)다. 브랜치
/// ref 가 있는 push(보호·비보호)와 commit 이 모두 그 오류로 끝나고 글에 칸 값과 사유가 있다. 태그만 push 는 목록을 읽지 않아 통과한다.
#[test]
fn malformed_protected_cell_is_an_engine_error() {
    let v = VerifyHome::new("hook-cell", Fake::Pass);
    let head = v.head(&v.slot);
    let areas = v.home.pm_dir().join("areas.md");
    let original = std::fs::read_to_string(&areas).unwrap();
    assert!(original.contains("| main |  | me |\n"), "{original}");
    for (cell, reason) in [("main release", "에 공백이 있다"), ("main,,develop", "에 빈 토큰이 있다")] {
        std::fs::write(&areas, original.replace("| main |  | me |\n", &format!("| main | {cell} | me |\n"))).unwrap();
        for run in [push(&v, &line("main", &head, "main"), &[]), push(&v, &line("t1", &head, "t1"), &[]), commit(&v, &v.slot, &[])] {
            rejected(&run);
            assert!(run.err.starts_with("[엔진 오류] 값 오류: "), "{cell}: {run:?}");
            assert!(run.err.contains(&format!("'{cell}'")) && run.err.contains(reason), "{cell}: {run:?}");
            assert!(!run.err.contains("보호 가드"), "{cell}: {run:?}");
        }
        ok(&push(&v, &format!("refs/tags/v1 {head} refs/tags/v1 {ZERO}\n"), &[]));
    }
}

/// 새 시험 — 빈 표준 입력은 통과다.
#[test]
fn empty_input_passes() {
    let v = VerifyHome::new("hook-empty", Fake::Pass);
    let run = push(&v, "", &[]);
    ok(&run);
    assert_eq!(run.err, "");
}

/// 바꿔 옮김 `test_generated_hook_adopter_self_test_passes_without_release_marker_or_skip`(2)·P10, 새 시험 D2(낮춤 경고는 허용된 보호
/// push 때) — 검증 green 이면 통과하고 기록을 쓴다. 표식·우회가 없어도 된다.
#[test]
fn self_test_green_passes_and_warns_about_the_downgrade() {
    let v = VerifyHome::new("hook-green", Fake::Pass);
    let head = v.head(&v.slot);
    let run = push(&v, &line("main", &head, "main"), &[ALLOW]);
    ok(&run);
    let lines = err_lines(&run);
    assert_eq!(
        lines[0],
        "⚠ 보호 push 통과 조건 수준 낮춤(app): local.conf upstream.path 값을 해소하지 못함 — release 대신 self-test를 사용한다; upstream을 설정하라."
    );
    // 경로는 `git rev-parse --show-toplevel` 의 답 그대로다(Python 훅의 `$repo_root`. Windows 의 git 은 `/` 로 적는다).
    let toplevel = v.home.git(&v.slot, &["rev-parse", "--show-toplevel"]);
    assert_eq!(lines[1], format!("[pm 보호 가드] 채택자 자기 검증: pm board regression check --cwd {}", toplevel.trim_end()));
    assert!(v.record("regression.jsonl").is_some());
    assert!(!marker(&v).exists());
    // 비보호 push 에서는 경고를 내지 않는다(설치 때도 내지 않는다).
    let quiet = push(&v, &line("t1", &head, "t1"), &[ALLOW]);
    ok(&quiet);
    assert_eq!(quiet.err, "");
}

/// 바꿔 옮김 `test_generated_hook_pm_allow_with_skip_passes_protected` — 같은 sha 의 green 기록이 있으면 check 만으로 통과한다(P11).
#[test]
fn self_test_reuses_a_green_record_of_the_same_head() {
    let v = VerifyHome::new("hook-reuse", Fake::Pass);
    let counted = v.counted("tests");
    v.areas(None, Some(&counted.command));
    let head = v.head(&v.slot);
    ok(&push(&v, &line("main", &head, "main"), &[ALLOW]));
    ok(&push(&v, &line("main", &head, "develop"), &[ALLOW]));
    assert_eq!(counted.runs(), 1, "두 번째 push 는 check 만으로 통과");
}

/// 바꿔 옮김 `test_generated_hook_adopter_multi_ref_same_sha_runs_self_test_once`(P12), P12b — 같은 sha 의 보호 ref 둘은 검증 한 번이고,
/// 비보호 ref 가 섞여도 통과한다.
#[test]
fn same_sha_protected_refs_run_the_verification_once() {
    let v = VerifyHome::new("hook-once", Fake::Pass);
    let counted = v.counted("tests");
    v.areas(None, Some(&counted.command));
    let head = v.head(&v.slot);
    let run = push(&v, &format!("{}{}{}", line("main", &head, "main"), line("main", &head, "develop"), line("t1", &head, "t1")), &[ALLOW]);
    ok(&run);
    assert_eq!(counted.runs(), 1);
    assert_eq!(run.err.matches("채택자 자기 검증: pm board regression check").count(), 1);
}

/// 바꿔 옮김 `test_protected_set_updates_areas_then_sidecar`, `test_generated_hook_reads_sidecar_protected_list` — 보호 목록은 push 때
/// areas.md 에서 읽는다(D1). 칸을 바꾸면 다음 push 판정이 그 목록을 쓴다.
#[test]
fn protected_list_comes_from_areas_at_push_time() {
    let v = VerifyHome::new("hook-areas", Fake::Pass);
    let head = v.head(&v.slot);
    rejected(&push(&v, &line("main", &head, "main"), &[]));
    let areas = v.home.pm_dir().join("areas.md");
    let text = std::fs::read_to_string(&areas).unwrap().replace("| main |  | me |\n", "| main | release | me |\n");
    std::fs::write(&areas, text).unwrap();
    ok(&push(&v, &line("main", &head, "main"), &[]));
    let run = push(&v, &line("main", &head, "release"), &[]);
    rejected(&run);
    assert_eq!(err_lines(&run)[0], "[pm 보호 가드] 보호 브랜치 'release' 로의 push 거부.");
}

/// 새 시험 D1 — 등록부 행이 없는 저장소는 기본 목록으로 판정한다(sidecar 없음 거절이 없다).
#[test]
fn unregistered_repo_uses_the_default_list() {
    let v = VerifyHome::new("hook-unreg", Fake::Pass);
    let head = v.head(&v.slot);
    ok(&hook(&v, &v.slot, &["pre-push", "--repo", "other"], &line("t1", &head, "t1"), &[]));
    let run = hook(&v, &v.slot, &["pre-push", "--repo", "other"], &line("t1", &head, "master"), &[]);
    rejected(&run);
    assert_eq!(err_lines(&run)[0], "[pm 보호 가드] 보호 브랜치 'master' 로의 push 거부.");
}

// ── 막을 것(표 6-1) ──

/// 바꿔 옮김 `test_generated_hook_rejects_protected_push`(P03·P04·P06·P18), `test_generated_hook_multi_ref_rejects_if_any_protected`(P05),
/// `test_generated_hook_skip_alone_without_pm_allow_hard_blocks` — 허용 변수가 정확히 `1` 이 아니면 A1 이고 git·검증을 부르지 않는다.
#[test]
fn protected_push_without_allow_is_refused() {
    let v = VerifyHome::new("hook-a1", Fake::Pass);
    let head = v.head(&v.slot);
    let path = empty_path(&v);
    let a1 = [
        A1_HEAD,
        "  PM 은 보호 브랜치에 자율 commit/push 하지 않는다 — feature 브랜치로 작업하고",
        "  main 갱신은 사용자에게 맡긴다(PR/머지). 사용자 명시 OK 면:",
        "    PM_ALLOW_PROTECTED_PUSH=1 git push ...",
    ];
    for (stdin, env) in [
        (line("main", &head, "main"), vec![]),
        (format!("{}{}", line("t1", &head, "t1"), line("t1", &head, "main")), vec![]),
        (format!("(delete) {ZERO} refs/heads/main {head}\n"), vec![]),
        (line("main", &head, "main"), vec![("PM_ALLOW_PROTECTED_PUSH", "true")]),
        (line("main", &head, "main"), vec![("PM_SKIP_SELF_TEST", "1"), ("PM_SELF_TEST_BYPASS_REASON", "급함")]),
    ] {
        let mut env = env;
        env.push(("PATH", &path));
        let run = push(&v, &stdin, &env);
        rejected(&run);
        assert_eq!(err_lines(&run), a1, "{stdin}");
        assert_eq!(run.out, "");
    }
    let run = push(&v, &line("x", &head, "develop"), &[]);
    assert_eq!(err_lines(&run)[0], "[pm 보호 가드] 보호 브랜치 'develop' 로의 push 거부.");
    assert!(v.record("regression.jsonl").is_none());
}

/// 바꿔 옮김 `test_generated_hook_adopter_self_test_red_blocks_even_with_live_skip`(P13·P17), P07·P18b — 검증 red 면 C4·회귀 줄·C5 이고
/// 라이브 우회는 self-test 에 듣지 않는다. `PM_SKIP_SELF_TEST=yes` 는 우회가 아니다.
#[test]
fn self_test_red_is_refused_even_with_the_live_skip() {
    let v = VerifyHome::new("hook-red", Fake::Fail);
    let head = v.head(&v.slot);
    for env in [vec![ALLOW], vec![ALLOW, ("PM_SKIP_LIVE_TEST", "1")], vec![ALLOW, ("PM_SKIP_SELF_TEST", "yes"), ("PM_SELF_TEST_BYPASS_REASON", "x")]] {
        let run = push(&v, &line("main", &head, "main"), &env);
        rejected(&run);
        let lines = err_lines(&run);
        let tail = &lines[lines.len() - 3..];
        assert_eq!(
            tail,
            [
                "[pm 보호 가드] 채택자 자기 검증 통과 못 함(rc=1) — 보호 push 거부. 사유는 위 regression 출력.",
                "  검증 방법 보기·정하기: pm config verify app",
                "  긴급 우회(감사 기록 필수): PM_SKIP_SELF_TEST=1 PM_SELF_TEST_BYPASS_REASON='사유' PM_ALLOW_PROTECTED_PUSH=1 git push ...",
            ],
            "{env:?}"
        );
        assert!(run.err.contains("채택자 자기 검증: pm board regression check --cwd "), "{run:?}");
    }
    // 검증 값을 정하지 않은 트리(P07) — check·run 이 같은 안내 줄을 내고 C5.
    v.areas(None, None);
    let run = push(&v, &line("main", &head, "main"), &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains("통과 못 함(rc=1)"), "{run:?}");
}

/// 실패가 적힌 내용의 push 는 다시 돌리지 않고 막힌다. 내용이 다르면 돌고, 까닭을 적은 통과 뒤에는 돌지 않고 지나간다.
#[test]
fn a_failed_tree_is_blocked_without_running_again() {
    let v = VerifyHome::new("hook-failed", Fake::Pass);
    let counted = v.counted("tests");
    v.areas(None, Some(&counted.command));
    counted.fail(true);
    let send = || push(&v, &line("main", &v.head(&v.slot), "main"), &[ALLOW]);
    rejected(&send());
    counted.fail(false);
    let run = send();
    rejected(&run);
    assert!(run.err.contains("같은 내용이라 다시 돌리지 않는다."), "{run:?}");
    assert_eq!(counted.runs(), 1);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap(), "--after-failure", "원격이 멎음"]));
    ok(&send());
    assert_eq!(counted.runs(), 2);
    std::fs::write(v.slot.join("new.txt"), "x").unwrap();
    v.home.git(&v.slot, &["add", "-A"]);
    v.home.git(&v.slot, &["commit", "-qm", "다른 내용"]);
    ok(&send());
    assert_eq!(counted.runs(), 3);
}

/// 바꿔 옮김 `test_generated_hook_adopter_self_test_requires_checkout_at_push_sha`(P09), 새 시험 D8 — HEAD 고정을 모든 보호 ref 에 먼저
/// 본다. 앞 ref 가 HEAD 와 같아도 뒤 ref 가 다르면 검증을 돌리지 않고(기록 없음) C1 이다.
#[test]
fn self_test_pins_every_ref_before_running() {
    let v = VerifyHome::new("hook-pin", Fake::Pass);
    let head = v.head(&v.slot);
    let other = "1111111111111111111111111111111111111111";
    let run = push(&v, &format!("{}{}", line("main", &head, "main"), line("x", other, "develop")), &[ALLOW]);
    rejected(&run);
    let lines = err_lines(&run);
    assert_eq!(
        &lines[1..],
        [
            "[pm 보호 가드] 채택자 자기 검증 기준을 push SHA에 고정할 수 없어 거부.",
            "  push 대상 브랜치를 checkout한 뒤 같은 HEAD에서 다시 push하라.",
            &format!("  checkout HEAD={head} · push={other}"),
        ]
    );
    assert!(v.record("regression.jsonl").is_none(), "HEAD 고정 거부는 회귀 실행(기록 쓰기) 앞이다");
    // 저장소 밖에서 부르면 HEAD 는 미해소다.
    let plain = v.home.tmp.0.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let run = hook(&v, &plain, &["pre-push", "--repo", "app"], &line("main", &head, "main"), &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains(&format!("  checkout HEAD=미해소 · push={head}")), "{run:?}");
}

/// 바꿔 옮김 `test_generated_hook_adopter_dirty_worktree_is_rejected_with_exact_reason`(P08).
#[test]
fn dirty_tree_is_refused_before_running() {
    let v = VerifyHome::new("hook-dirty", Fake::Pass);
    let head = v.head(&v.slot);
    std::fs::write(v.slot.join("untracked.txt"), "x").unwrap();
    let run = push(&v, &line("main", &head, "main"), &[ALLOW]);
    rejected(&run);
    assert_eq!(
        &err_lines(&run)[1..],
        [
            "[pm 보호 가드] push SHA와 다른 dirty 워킹트리에서는 자기 검증할 수 없어 거부.",
            "  tracked/staged/untracked 변경을 commit·stash·정리한 clean checkout에서 다시 push하라.",
        ]
    );
    assert!(v.record("regression.jsonl").is_none());
}

// ── self-test 우회 ──

/// 바꿔 옮김 `test_generated_hook_adopter_bypass_requires_approval_reason_and_audits`(P14·P15·P16) — 사유가 없거나 공백뿐이면 C6, 있으면
/// 더러운 트리에서도 감사 줄을 덧붙이고 통과한다(HEAD 고정·clean·검증을 하지 않는다).
#[test]
fn bypass_requires_a_reason_and_audits() {
    let v = VerifyHome::new("hook-bypass", Fake::Fail);
    let head = v.head(&v.slot);
    let dir = hook_dir(&v);
    let skip = ("PM_SKIP_SELF_TEST", "1");
    for reason in [None, Some(" \t"), Some("\n\r\t")] {
        let mut env = vec![ALLOW, skip];
        if let Some(reason) = reason {
            env.push(("PM_SELF_TEST_BYPASS_REASON", reason));
        }
        let run = push(&v, &line("main", &head, "main"), &env);
        rejected(&run);
        assert_eq!(err_lines(&run)[1..], ["[pm 보호 가드] 채택자 자기 검증 우회 거부 — PM_SELF_TEST_BYPASS_REASON 사유가 필요하다."], "{reason:?}");
    }
    assert!(!dir.join("self-test-bypass.log").exists(), "거절은 덧붙이기 앞이다");
    std::fs::write(v.slot.join("dirty.txt"), "x").unwrap();
    let run = push(&v, &line("main", &head, "main"), &[ALLOW, skip, ("PM_SELF_TEST_BYPASS_REASON", "긴급\n수정\t건")]);
    ok(&run);
    let log = dir.join("self-test-bypass.log");
    assert_eq!(
        &err_lines(&run)[1..],
        [
            &format!("[pm 보호 가드·감사] 채택자 자기 검증 우회 사용: branch=main sha={head} dirty=true"),
            "  사유: 긴급 수정 건",
            &format!("  기록: {}", log.display()),
        ]
    );
    let text = std::fs::read_to_string(&log).unwrap();
    let fields: Vec<&str> = text.trim_end_matches('\n').split('\t').collect();
    assert_eq!(fields[1..], ["repo=app", "branch=main", &format!("sha={head}"), "dirty=true", "reason=긴급 수정 건"]);
    assert!(fields[0].len() == 20 && fields[0].ends_with('Z') && fields[0].as_bytes()[10] == b'T', "{}", fields[0]);
    assert!(v.record("regression.jsonl").is_none(), "우회는 검증을 돌리지 않는다");
    // 덧붙이기만 한다.
    ok(&push(&v, &line("main", &head, "main"), &[ALLOW, skip, ("PM_SELF_TEST_BYPASS_REASON", "둘째")]));
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2);
}

/// 바꿔 옮김 `test_generated_hook_adopter_bypass_status_failure_is_quiet_unknown`(14장 P3) — 우회 중 `git status` 가 실패하면
/// `dirty=unknown` 으로 적고 계속한다. git 의 표준 오류는 내지 않는다.
#[test]
fn bypass_status_failure_is_quiet_unknown() {
    let v = VerifyHome::new("hook-unknown", Fake::Pass);
    let head = v.head(&v.slot);
    let dir = hook_dir(&v);
    let plain = v.home.tmp.0.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let run = hook(&v, &plain, &["pre-push", "--repo", "app"], &line("main", &head, "main"), &[ALLOW, ("PM_SKIP_SELF_TEST", "1"), ("PM_SELF_TEST_BYPASS_REASON", "r")]);
    ok(&run);
    assert!(run.err.contains("dirty=unknown"), "{run:?}");
    assert!(!run.err.contains("fatal"), "{run:?}");
    assert!(std::fs::read_to_string(dir.join("self-test-bypass.log")).unwrap().contains("\tdirty=unknown\t"));
}

/// 바꿔 옮김 `test_generated_hook_adopter_bypass_rejects_symlink_audit_log`, `test_generated_hook_adopter_bypass_rejects_unwritable_audit_log`
/// — 기록 자리가 링크·폴더면 C7, 덧붙이기가 실패하면 C8.
#[test]
fn bypass_log_must_be_a_writable_regular_file() {
    let v = VerifyHome::new("hook-log", Fake::Pass);
    let head = v.head(&v.slot);
    let dir = hook_dir(&v);
    let log = dir.join("self-test-bypass.log");
    let env = [ALLOW, ("PM_SKIP_SELF_TEST", "1"), ("PM_SELF_TEST_BYPASS_REASON", "r")];
    std::fs::create_dir_all(&log).unwrap();
    let run = push(&v, &line("main", &head, "main"), &env);
    rejected(&run);
    assert_eq!(err_lines(&run)[1..], ["[pm 보호 가드] 채택자 자기 검증 우회 감사 로그가 일반 파일이 아님 — 보호 push 거부."]);
    std::fs::remove_dir(&log).unwrap();
    #[cfg(unix)]
    {
        let target = v.home.tmp.0.join("elsewhere.log");
        std::os::unix::fs::symlink(&target, &log).unwrap();
        let run = push(&v, &line("main", &head, "main"), &env);
        rejected(&run);
        assert!(run.err.contains("감사 로그가 일반 파일이 아님"), "{run:?}");
        assert!(!target.exists(), "링크를 따라 쓰지 않는다");
        std::fs::remove_file(&log).unwrap();
    }
    // 훅 폴더가 없으면 덧붙이기가 실패한다.
    std::fs::remove_dir_all(&dir).unwrap();
    let run = push(&v, &line("main", &head, "main"), &env);
    rejected(&run);
    assert_eq!(err_lines(&run)[1..], ["[pm 보호 가드] 채택자 자기 검증 우회 감사 로그 기록 실패 — 보호 push 거부."]);
}

// ── release ──

/// 바꿔 옮김 `test_hook_body_shares_engine_root_live_test_convention`(R04·R05·R01·R06) — `live-test record --cwd <슬롯>` 이 쓴 기록을
/// release 판정이 읽는다. 기록 없음·다른 sha 는 B1.
#[test]
fn release_reads_the_live_test_record() {
    let v = release_home("hook-release");
    let head = v.head(&v.slot);
    let run = push(&v, &line("main", &head, "main"), &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains("기록 없음: `"), "{run:?}");
    let b1 = [
        "[pm 라이브 시험 통과 조건] 보호 브랜치 'main' push 거부 — 라이브 시험 통과 조건 미충족(green 아님).",
        "  릴리즈(main 머지)는 릴리즈 라이브 시험 묶음이 이 커밋에서 green 이어야 한다(위 사유 참조).",
        "  - 환경 문제(오프라인·LLM 서비스 장애/한도·통과 조건 검사 오작동)면 — 우회 아님·환경 복구 후 재실행:",
        "      pm board live-test record",
        "  - 라이브-무관 변경(docs 등)·긴급 hotfix 면 — 우회(현행 남은 must-fix 없음 표시 clear 필요·부재면 record 1회 선행):",
        "      PM_SKIP_LIVE_TEST=1 PM_ALLOW_PROTECTED_PUSH=1 git push ...",
    ];
    let lines = err_lines(&run);
    assert_eq!(lines[lines.len() - 6..], b1);
    assert!(!run.err.contains("수준 낮춤"), "release 판정은 경고가 없다");
    for command in [["regression", "run"], ["live-test", "record"]] {
        ok(&v.pm(&[&command[..], &["--cwd", v.slot.to_str().unwrap()]].concat()));
    }
    let run = push(&v, &line("main", &head, "main"), &[ALLOW]);
    ok(&run);
    assert!(run.out.contains("live-test: green @"), "{run:?}");
    v.commit(&v.slot);
    let next = v.head(&v.slot);
    let run = push(&v, &line("main", &next, "main"), &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains("기록 없음: `"), "{run:?}");
    // 보호 ref 여럿 — 하나라도 green 이 아니면 전체 거절(all-or-nothing).
    let run = push(&v, &format!("{}{}", line("main", &head, "main"), line("x", &next, "develop")), &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains("보호 브랜치 'develop' push 거부 — 라이브 시험 통과 조건 미충족"), "{run:?}");
}

/// 바꿔 옮김 `test_generated_hook_rejects_crlf_must_fix_marker`(R02·R03, 표 5-1 의 프로세스 몫) — 라이브 우회는 표식이 정확히
/// `clear\n` 일 때만 지나간다.
#[test]
fn live_skip_follows_the_must_fix_marker() {
    let v = release_home("hook-marker");
    let head = v.head(&v.slot);
    let env = [ALLOW, ("PM_SKIP_LIVE_TEST", "1")];
    let run = push(&v, &line("main", &head, "main"), &env);
    rejected(&run);
    assert_eq!(err_lines(&run)[0], "[pm 라이브 시험 통과 조건] 보호 브랜치 'main' push 거부 — 남은 must-fix 판정 표시를 읽을 수 없음.");
    for (bytes, first) in [
        (&b"clear"[..], "남은 must-fix 판정 표시를 읽을 수 없음."),
        (b"clear\nclear\n", "남은 must-fix 판정 표시를 읽을 수 없음."),
        (b"clear\n\n", "남은 must-fix 판정 표시를 읽을 수 없음."),
        (b"blocked\n", "남은 must-fix 있음."),
        (b"maybe\n", "남은 must-fix 판정 표시 형식 오류('maybe')."),
        (b"clear\r\n", "남은 must-fix 판정 표시 형식 오류('clear\r')."),
    ] {
        std::fs::write(marker(&v), bytes).unwrap();
        let run = push(&v, &line("main", &head, "main"), &env);
        rejected(&run);
        assert_eq!(err_lines(&run)[0], format!("[pm 라이브 시험 통과 조건] 보호 브랜치 'main' push 거부 — {first}"), "{bytes:?}");
    }
    std::fs::write(marker(&v), "clear\n").unwrap();
    ok(&push(&v, &line("main", &head, "main"), &env));
    // 표식 읽기 오류(폴더)는 엔진 오류다.
    std::fs::remove_file(marker(&v)).unwrap();
    std::fs::create_dir_all(marker(&v)).unwrap();
    let run = push(&v, &line("main", &head, "main"), &env);
    rejected(&run);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
}

/// 새 시험 D9 — release 의 라이브 시험 확인은 저장소 지시 변수를 뺀 환경으로 돈다. 훅 환경의 `GIT_DIR` 이 다른 곳을 가리켜도 홈의
/// 기록 자리를 읽는다.
#[test]
fn release_check_runs_with_clean_env() {
    let v = release_home("hook-clean");
    let head = v.head(&v.slot);
    for command in [["regression", "run"], ["live-test", "record"]] {
        ok(&v.pm(&[&command[..], &["--cwd", v.slot.to_str().unwrap()]].concat()));
    }
    let bogus = v.home.tmp.0.join("not-a-repo");
    std::fs::create_dir_all(&bogus).unwrap();
    let run = push(&v, &line("main", &head, "main"), &[ALLOW, ("GIT_DIR", bogus.to_str().unwrap())]);
    ok(&run);
    assert!(run.out.contains("live-test: green @"), "{run:?}");
}

// ── 바깥 입력 ──

/// 새 시험(9-1 표 15번) — 넷이 아닌 ref 줄과 규칙을 어긴 `--repo` 는 엔진 오류다.
#[test]
fn malformed_input_and_repo_are_engine_errors() {
    let v = VerifyHome::new("hook-input", Fake::Pass);
    for stdin in ["refs/heads/a sha refs/heads/main\n", "a b c d e\n", "\n\n"] {
        let run = push(&v, stdin, &[ALLOW]);
        rejected(&run);
        assert!(run.err.starts_with("[엔진 오류] 값 오류: pre-push 표준 입력 줄이 "), "{stdin:?}: {run:?}");
    }
    let run = hook(&v, &v.slot, &["pre-push", "--repo", "../x"], "", &[]);
    rejected(&run);
    assert!(run.err.starts_with("[엔진 오류] 값 오류: hook git --repo 값이 저장소 이름 규칙을 어긴다: '../x'"), "{run:?}");
    let run = hook(&v, &v.slot, &["pre-push"], "", &[]);
    assert_eq!(run.code, 2, "{run:?}");
}

// ── pre-commit ──

/// 바꿔 옮김 `test_generated_commit_hook_rejects_protected_branch`(C02·C03b), `test_generated_commit_hook_allows_feature_branch`(C01),
/// `test_generated_commit_hook_pm_allow_passes_protected`(C03), `test_generated_commit_hook_reads_sidecar_protected_list`(areas 목록).
#[test]
fn commit_on_a_protected_branch_needs_the_allow() {
    let v = VerifyHome::new("hook-commit", Fake::Pass);
    let run = commit(&v, &v.slot, &[]);
    rejected(&run);
    assert_eq!(
        err_lines(&run),
        [
            "[pm 보호 가드] 보호 브랜치 'main' 에서의 commit 거부.",
            "  PM 은 보호 브랜치에 자율 commit/push 하지 않는다 — 작업 브랜치로 옮겨 커밋하라:",
            "    git switch -c <작업-브랜치>      # 새로 파거나",
            "    git switch <기존-작업-브랜치>    # 이미 있으면 그리로",
            "  릴리즈도 같다 — 릴리즈 커밋은 release 브랜치에서 하고 'main' 은 그 커밋을 빨리 감기로 받는다",
            "  (빨리 감기와 merge 는 이 훅이 안 보므로 escape 불요).",
            "  사용자 명시 OK 면:",
            "    PM_ALLOW_PROTECTED_COMMIT=1 git commit ...",
        ]
    );
    rejected(&commit(&v, &v.slot, &[("PM_ALLOW_PROTECTED_COMMIT", "true")]));
    ok(&commit(&v, &v.slot, &[("PM_ALLOW_PROTECTED_COMMIT", "1")]));
    v.home.git(&v.slot, &["switch", "-q", "-c", "feature"]);
    ok(&commit(&v, &v.slot, &[]));
    let areas = v.home.pm_dir().join("areas.md");
    let text = std::fs::read_to_string(&areas).unwrap().replace("| main |  | me |\n", "| main | feature | me |\n");
    std::fs::write(&areas, text).unwrap();
    rejected(&commit(&v, &v.slot, &[]));
    // F-001(Python 판 결함) — 보호 브랜치와 같은 이름의 태그가 있으면 짧은 HEAD 이름이 `heads/feature` 가 된다. 전체 ref 로
    // 판정해 태그가 있어도 보호 `feature` 의 commit 은 D1 거절이다.
    v.home.git(&v.slot, &["tag", "feature"]);
    let run = commit(&v, &v.slot, &[]);
    rejected(&run);
    assert_eq!(err_lines(&run)[0], "[pm 보호 가드] 보호 브랜치 'feature' 에서의 commit 거부.", "{run:?}");
}

/// 바꿔 옮김 `test_generated_commit_hook_refuses_branchless_head`(C06), `test_generated_commit_hook_branchless_head_passes_with_user_ack`(C06b).
#[test]
fn branchless_commit_needs_the_allow() {
    let v = VerifyHome::new("hook-detached", Fake::Pass);
    v.home.git(&v.slot, &["checkout", "-q", "--detach"]);
    let run = commit(&v, &v.slot, &[]);
    rejected(&run);
    assert_eq!(
        err_lines(&run),
        [
            "[pm 보호 가드] 브랜치 없는 HEAD 에서의 commit 거부 — 이 커밋은 어느 브랜치에도 남지 않는다.",
            "  새 작업 브랜치: pm config task branch <task> <슬롯> <브랜치> --from <부모-브랜치>",
            "  기존 브랜치로: pm worktree switch <슬롯> <브랜치>",
            "  사용자 명시 OK 면: PM_ALLOW_PROTECTED_COMMIT=1 git commit ...",
        ]
    );
    ok(&commit(&v, &v.slot, &[("PM_ALLOW_PROTECTED_COMMIT", "1")]));
}

/// 새 시험 D4 — 등록부 행이 없어도(옛 sidecar 없음 통과 자리) 기본 목록으로 판정해 `main` 을 막는다.
#[test]
fn commit_on_main_without_areas_row_is_refused() {
    let v = VerifyHome::new("hook-commit-norow", Fake::Pass);
    let run = hook(&v, &v.slot, &["pre-commit", "--repo", "unregistered"], "", &[]);
    rejected(&run);
    assert_eq!(err_lines(&run)[0], "[pm 보호 가드] 보호 브랜치 'main' 에서의 commit 거부.");
}

/// 새 시험(안전 경계) — 허용된 보호 push 의 self-test 가 git 을 띄우지 못하면 엔진 오류(rc 1)이고, git 저장소 밖에서 돌면 HEAD 를
/// 얻지 못해 C1 로 거절한다. 둘 다 검증 기록을 쓰지 않는다.
#[test]
fn self_test_without_git_or_outside_a_repository_is_refused() {
    let v = VerifyHome::new("hook-nogit", Fake::Pass);
    let head = v.head(&v.slot);
    let stdin = line("main", &head, "main");
    let path = empty_path(&v);
    let run = push(&v, &stdin, &[ALLOW, ("PATH", &path)]);
    rejected(&run);
    assert!(run.err.contains("[엔진 오류] OS 오류"), "{run:?}");
    let plain = v.home.tmp.0.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let run = hook(&v, &plain, &["pre-push", "--repo", "code"], &stdin, &[ALLOW]);
    rejected(&run);
    assert!(run.err.contains(&format!("  checkout HEAD=미해소 · push={head}\n")), "{run:?}");
    assert!(v.record("regression.jsonl").is_none());
}

/// 바꿔 옮김 `test_generated_commit_hook_missing_git_fails_closed`, `test_generated_commit_hook_real_git_rc128_fails_closed`,
/// `test_generated_commit_hook_empty_branch_name_fails_closed`(가짜 git 셸 스크립트) — 판정 불가는 엔진 오류(rc 1)다. rc 0 인데 빈 출력,
/// `refs/heads/` 접두 없음, 뗀 이름이 빔도 엔진 오류다(F-001 전체 ref 판정).
#[test]
fn commit_judgement_failures_are_engine_errors() {
    let v = VerifyHome::new("hook-commit-fail", Fake::Pass);
    let path = empty_path(&v);
    let run = commit(&v, &v.slot, &[("PATH", &path)]);
    rejected(&run);
    assert!(run.err.starts_with("[엔진 오류] OS 오류"), "{run:?}");
    let plain = v.home.tmp.0.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let run = commit(&v, &plain, &[]);
    rejected(&run);
    assert!(run.err.starts_with("[엔진 오류] 명령 실패:"), "{run:?}");
    assert!(run.err.contains("returned non-zero exit status 128."), "{run:?}");
    #[cfg(unix)]
    {
        let bin = v.home.tmp.0.join("fake-git");
        std::fs::create_dir_all(&bin).unwrap();
        common::fake_exec::write_executable(&bin.join("git"), "#!/bin/sh\nexit 0\n");
        let run = commit(&v, &v.slot, &[("PATH", bin.to_str().unwrap())]);
        rejected(&run);
        assert!(run.err.starts_with("[엔진 오류] 값 오류: git symbolic-ref -q HEAD 가 브랜치 ref 가 아닌 값을 냈다: ''"), "빈 출력: {run:?}");
        common::fake_exec::write_executable(&bin.join("git"), "#!/bin/sh\necho refs/tags/main\n");
        let run = commit(&v, &v.slot, &[("PATH", bin.to_str().unwrap())]);
        rejected(&run);
        assert!(run.err.contains("브랜치 ref 가 아닌 값을 냈다: 'refs/tags/main'"), "접두 없음: {run:?}");
        common::fake_exec::write_executable(&bin.join("git"), "#!/bin/sh\necho refs/heads/\n");
        let run = commit(&v, &v.slot, &[("PATH", bin.to_str().unwrap())]);
        rejected(&run);
        assert!(run.err.contains("브랜치 ref 가 아닌 값을 냈다: 'refs/heads/'"), "뗀 이름이 빔: {run:?}");
    }
}

// ── PM 홈 pre-push ──

/// 바꿔 옮김 `test_a_green_engine_judgement_then_lint_lets_the_push_through`, `test_a_red_engine_judgement_blocks_the_push`,
/// `test_the_lint_check_still_blocks_the_push`.
#[test]
fn home_pre_push_runs_regression_then_lint() {
    let v = VerifyHome::new("hook-home", Fake::Pass);
    let run = hook(&v, &v.home.root, &["home-pre-push"], "", &[]);
    ok(&run);
    assert!(run.out.contains("통과: `") && run.out.contains("(0 blocking 차단)"), "{run:?}");
    assert!(v.record("regression.jsonl").is_some());
    v.areas(Some(&v.fake(Fake::Fail)), None);
    rejected(&hook(&v, &v.home.root, &["home-pre-push"], "", &[]));
    v.areas(Some(&v.fake(Fake::Pass)), None);
    v.home.write(".project_manager/hooks/lint_demo.py", "def check(home):\n    return ['x']\n");
    let run = hook(&v, &v.home.root, &["home-pre-push"], "", &[]);
    rejected(&run);
    assert!(run.out.contains("lint-hook-removed"), "{run:?}");
}

/// `pm` 이 만든 기록은 lint 가 막는 홈에서도 올라간다(다른 세션이 쓰던 문서 하나가 모든 기록을 막지 않는다). 같은 훅이 사람의 push 는
/// 그대로 막고, 사용자가 표식을 흉내 내도 커밋이 다르면 막는다.
#[test]
fn own_records_pass_the_home_hook_and_hand_pushes_do_not() {
    let home = SlotHome::new("hook-own", Layout::A);
    home.ok(&["board", "init"]);
    std::fs::create_dir_all(home.home.join(".project_manager/wiki/log")).unwrap();
    std::fs::write(home.home.join(".project_manager/wiki/log/current.md"), "# log\n").unwrap();
    let server = home.tmp.0.join("server.git");
    home.git(&home.tmp.0, &["init", "-q", "--bare", server.to_str().unwrap()]);
    home.git(&home.home, &["add", "-A", "--", ".", ":!.project_manager/board"]);
    home.git(&home.home, &["commit", "-q", "--allow-empty", "-m", "home"]);
    home.git(&home.home, &["remote", "add", "origin", server.to_str().unwrap()]);
    home.git(&home.home, &["push", "-q", "-u", "origin", "HEAD:main"]);
    // 손 push 를 막는 것: 지운 lint 훅이 남아 있다.
    std::fs::create_dir_all(home.home.join(".project_manager/hooks")).unwrap();
    std::fs::write(home.home.join(".project_manager/hooks/lint_demo.py"), "def check(home):\n    return ['x']\n").unwrap();
    let on_server = || home.git(&server, &["rev-parse", "main"]);
    let push = || {
        let output = hermetic("git", &home.tmp).arg("-C").arg(&home.home).args(["push", "-q", "origin", "HEAD:main"]).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let before = on_server();
    home.ok(&["log", "add", "note", "제목", "글"]);
    assert_ne!(on_server(), before, "기록이 올라갔다");
    assert_eq!(on_server(), home.git(&home.home, &["rev-parse", "HEAD"]));

    home.git(&home.home, &["commit", "-q", "--allow-empty", "-m", "hand"]);
    let before = on_server();
    let marker = home.home.join(".project_manager/.local/record-home.json");
    let (pushed, err) = push();
    assert!(!pushed && !marker.exists(), "{err}");
    std::fs::write(&marker, format!("{{\"commit\": \"{0}\", \"base\": \"{0}\", \"needs\": \"\"}}", before.trim())).unwrap();
    let (pushed, err) = push();
    assert!(!pushed, "{err}");
    assert_eq!(on_server(), before);
}

/// 시험 기록을 읽지 못하면 시험을 돌리지 않고 그 오류로 막는다.
#[test]
fn an_unreadable_test_record_stops_the_push() {
    let v = VerifyHome::new("hook-home-error", Fake::Pass);
    let counted = v.counted("tests");
    v.areas(Some(&counted.command), None);
    std::fs::create_dir_all(v.local().join("regression.jsonl")).unwrap();
    let run = hook(&v, &v.home.root, &["home-pre-push"], "", &[]);
    rejected(&run);
    assert!(run.err.contains("[엔진 오류] "), "{run:?}");
    assert_eq!(counted.runs(), 0);
}

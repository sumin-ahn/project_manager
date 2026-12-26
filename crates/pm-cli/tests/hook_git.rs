//! `pm hook git pre-push|pre-commit|home-pre-push` 판정을 실제 실행 파일로 돌린다(R7-06 설계 5·6장, 표 6-1·6-2).
//!
//! 임시 홈(R4-04 `VerifyHome`: 홈 뿌리 git, 슬롯 `work/app_1`, 저장소 `app` 의 보호 목록은 기본 `main`·`master`·`develop`)에서
//! 표준 입력에 ref 줄을 주고 `pm --home <홈> hook git …` 를 직접 부른다. 가짜 검증 명령은 셸 스크립트다. git 은 임시 저장소에만
//! 쓴다. 허용 변수는 이 시험이 띄운 `pm` 프로세스의 환경에만 준다.

use crate::common;
use crate::slot_home::{Layout, SlotHome};

use common::verify_home::{Fake, VerifyHome};
use common::{hermetic, Run};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

const ZERO: &str = "0000000000000000000000000000000000000000";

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

/// 빈 폴더 하나만 든 PATH(git 을 찾지 못한다).
fn empty_path(v: &VerifyHome) -> String {
    let empty = v.home.tmp.0.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();
    empty.to_str().unwrap().to_string()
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
    assert_eq!(err_lines(&run)[1], format!("  pm release push release --repo app --commit {}", &head[..8]));
}

/// 새 시험 D1 — 등록부 행이 없는 저장소는 기본 목록으로 판정한다(sidecar 없음 거절이 없다).
#[test]
fn unregistered_repo_uses_the_default_list() {
    let v = VerifyHome::new("hook-unreg", Fake::Pass);
    let head = v.head(&v.slot);
    ok(&hook(&v, &v.slot, &["pre-push", "--repo", "other"], &line("t1", &head, "t1"), &[]));
    let run = hook(&v, &v.slot, &["pre-push", "--repo", "other"], &line("t1", &head, "master"), &[]);
    rejected(&run);
    assert_eq!(err_lines(&run)[1], format!("  pm release push master --repo other --commit {}", &head[..8]));
}

// ── 막을 것(표 6-1) ──

/// 보호 브랜치의 손 push 는 언제나 막힌다. 여러 ref 가운데 하나여도, 옛 허용 변수를 모두 줘도, 시험이 통과한 기록이 있어도 같다. git 을 부르지 않는다.
#[test]
fn protected_push_is_always_refused() {
    let v = VerifyHome::new("hook-protected", Fake::Pass);
    let head = v.head(&v.slot);
    ok(&v.pm(&["regression", "run", "--cwd", v.slot.to_str().unwrap()]));
    let path = empty_path(&v);
    let refused = [
        "[pm] 보호 브랜치 `main` 에는 손으로 push 하지 않는다. 사용자의 확인을 받아 올린다:".to_string(),
        format!("  pm release push main --repo app --commit {}", &head[..8]),
    ];
    let every: Vec<(&str, &str)> = [
        "PM_ALLOW_PROTECTED_PUSH", "PM_ALLOW_PROTECTED_COMMIT", "PM_SKIP_LIVE_TEST", "PM_SKIP_SELF_TEST", "PM_SELF_TEST_BYPASS_REASON",
    ]
    .map(|name| (name, "1"))
    .to_vec();
    for stdin in [line("main", &head, "main"), format!("{}{}", line("t1", &head, "t1"), line("t1", &head, "main"))] {
        for mut env in [vec![], every.clone()] {
            env.push(("PATH", &path));
            let run = push(&v, &stdin, &env);
            rejected(&run);
            assert_eq!(err_lines(&run), refused, "{stdin} {env:?}");
            assert_eq!(run.out, "");
        }
    }
    let run = push(&v, &format!("(delete) {ZERO} refs/heads/main {head}\n"), &every);
    rejected(&run);
    assert_eq!(err_lines(&run), ["[pm] 보호 브랜치 `main` 은 push 로 지우지 않는다."]);
}

// ── 바깥 입력 ──

/// 새 시험(9-1 표 15번) — 넷이 아닌 ref 줄과 규칙을 어긴 `--repo` 는 엔진 오류다.
#[test]
fn malformed_input_and_repo_are_engine_errors() {
    let v = VerifyHome::new("hook-input", Fake::Pass);
    for stdin in ["refs/heads/a sha refs/heads/main\n", "a b c d e\n", "\n\n"] {
        let run = push(&v, stdin, &[]);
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
            "    pm config task branch <task> <슬롯> <브랜치> --from <부모-브랜치>      # 새로 파거나",
            "    pm worktree switch <슬롯> <브랜치>    # 이미 있으면 그리로",
            "  릴리즈도 같다 — 릴리즈 커밋은 release 브랜치에서 하고 'main' 은 그 커밋을 빨리 감기로 받는다",
            "  (빨리 감기와 merge 는 이 훅이 안 보므로 escape 불요).",
            "  사용자가 자기 터미널에서 직접 커밋할 때:",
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
            "  사용자가 자기 터미널에서 직접 커밋할 때: PM_ALLOW_PROTECTED_COMMIT=1 git commit ...",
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

/// 실패가 적힌 내용의 PM 홈 push 는 다시 돌리지 않고 막힌다. 내용이 다르면 돌고, 까닭을 적은 통과 뒤에는 돌지 않고 지나간다.
#[test]
fn a_failed_tree_is_blocked_without_running_again() {
    let v = VerifyHome::new("hook-failed", Fake::Pass);
    let counted = v.counted("tests");
    v.areas(Some(&counted.command), None);
    counted.fail(true);
    let send = || hook(&v, &v.home.root, &["home-pre-push"], "", &[]);
    rejected(&send());
    counted.fail(false);
    let run = send();
    rejected(&run);
    assert!(run.err.contains("같은 내용이라 다시 돌리지 않는다."), "{run:?}");
    assert_eq!(counted.runs(), 1);
    ok(&v.pm(&["regression", "run", "--cwd", v.home.root.to_str().unwrap(), "--after-failure", "원격이 멎음"]));
    ok(&send());
    assert_eq!(counted.runs(), 2);
    std::fs::write(v.home.root.join("new.txt"), "x").unwrap();
    v.home.git(&v.home.root, &["add", "new.txt"]);
    v.home.git(&v.home.root, &["commit", "-qm", "다른 내용"]);
    ok(&send());
    assert_eq!(counted.runs(), 3);
}

/// git 이 훅에 넣은 저장소 지시 변수는 PM 홈 훅의 시험과 판정에 닿지 않는다.
#[test]
fn the_home_hook_runs_with_a_clean_environment() {
    let v = VerifyHome::new("hook-clean", Fake::Pass);
    let bogus = v.home.tmp.0.join("not-a-repo");
    std::fs::create_dir_all(&bogus).unwrap();
    let bogus = bogus.to_str().unwrap();
    let run = hook(&v, &v.home.root, &["home-pre-push"], "", &[("GIT_DIR", bogus), ("GIT_INDEX_FILE", bogus)]);
    ok(&run);
    assert!(v.record("regression.jsonl").is_some());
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

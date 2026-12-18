//! 끝까지 시험(R7-06 설계 15.1절 e2e): 빌드된 `pm` 을 임시 홈의 `.project_manager/bin/pm` 으로 두고, 실제 `git push`·`git commit` 이
//! 짧은 훅 파일을 거쳐 막히고 통과하는지와 서버 ref 가 바뀌지 않는지를 본다. 원격은 임시 폴더의 bare 저장소뿐이고 git 설정은 임시
//! 폴더 안 파일만 읽는다. 허용·우회 변수는 이 시험이 띄운 git 프로세스의 환경에만 준다.

use crate::common;
use crate::slot_home;

use common::{hermetic, Run};
use slot_home::{Layout, SlotHome};
use std::path::{Path, PathBuf};

/// 훅을 거치는 git(꾸미기 git 과 달리 훅 자리를 덮지 않는다).
fn real_git(home: &SlotHome, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut cmd = hermetic("git", &home.tmp);
    cmd.arg("-C").arg(cwd).args(args);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let output = cmd.output().unwrap();
    Run {
        code: output.status.code().expect("종료 코드"),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// 끝까지 시험 홈 — 등록 저장소 `code`, 슬롯 `work/code_1`(bare 의 linked worktree), 홈 표지, `bin/pm`, 서버 bare `server.git`.
struct E2e {
    s: SlotHome,
    slot: PathBuf,
    server: PathBuf,
}

impl E2e {
    fn new(tag: &str) -> E2e {
        E2e::at(SlotHome::new(tag, Layout::A))
    }

    fn at(s: SlotHome) -> E2e {
        std::fs::write(s.home.join(".project_manager/install.json"), "{}").unwrap();
        let bin = s.home.join(".project_manager/bin");
        std::fs::create_dir_all(&bin).unwrap();
        common::fake_exec::copy_executable(Path::new(env!("CARGO_BIN_EXE_pm")), &bin.join(format!("pm{}", std::env::consts::EXE_SUFFIX)));
        s.registered("code");
        s.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
        let server = s.tmp.0.join("server.git");
        s.git(&s.tmp.0, &["init", "-q", "--bare", server.to_str().unwrap()]);
        let slot = s.slot("work/code_1");
        E2e { s, slot, server }
    }

    fn push(&self, refspecs: &[&str], env: &[(&str, &str)]) -> Run {
        let mut args = vec!["push", "-q", self.server.to_str().unwrap()];
        args.extend_from_slice(refspecs);
        real_git(&self.s, &self.slot, &args, env)
    }

    fn commit(&self, env: &[(&str, &str)]) -> Run {
        real_git(&self.s, &self.slot, &["commit", "-q", "--allow-empty", "-m", "c"], env)
    }

    fn server_ref(&self, branch: &str) -> Option<String> {
        let run = common::git_run(&self.s.tmp, &self.server, &["rev-parse", "-q", "--verify", &format!("refs/heads/{branch}")]);
        (run.code == 0).then(|| run.out.trim().to_string())
    }

    fn head(&self) -> String {
        self.s.git(&self.slot, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// 가짜 검증 명령(Unix `sh`, Windows `.cmd`)을 쓰고 저장소 검증 값으로 정한다.
    fn verify_script(&self, name: &str, unix: &str, windows: &str) -> PathBuf {
        let folder = self.s.tmp.0.join("fake");
        std::fs::create_dir_all(&folder).unwrap();
        #[cfg(unix)]
        let path = {
            let path = folder.join(name);
            common::fake_exec::write_executable(&path, &format!("#!/bin/sh\n{unix}\n"));
            let _ = windows;
            path
        };
        #[cfg(windows)]
        let path = {
            let path = folder.join(format!("{name}.cmd"));
            std::fs::write(&path, format!("@echo off\r\n{windows}\r\n")).unwrap();
            let _ = unix;
            path
        };
        self.s.ok(&["config", "verify", "code", &format!("command: {}", path.display())]);
        path
    }
}

const ALLOW: (&str, &str) = ("PM_ALLOW_PROTECTED_PUSH", "1");

/// 옮김 `test_real_git_protected_push_blocked_via_hookspath`, `test_real_git_feature_push_allowed_via_hookspath` — 보호 `main` 은 막히고 서버
/// ref 가 생기지 않는다. feature 브랜치는 통과한다.
#[test]
fn protected_push_is_blocked_and_feature_push_passes() {
    let e = E2e::new("e2e-push");
    let run = e.push(&["HEAD:refs/heads/main"], &[]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains("[pm 보호 가드] 보호 브랜치 'main' 로의 push 거부."), "{run:?}");
    assert_eq!(e.server_ref("main"), None);
    let run = e.push(&["HEAD:refs/heads/feat"], &[]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(e.server_ref("feat"), Some(e.head()));
}

/// 옮김 `test_real_git_protected_push_pm_allow_with_skip_allowed` — 허용과 자기 검증 우회(사유)로 보호 push 가 통과하고 감사 줄이 남는다.
#[test]
fn allow_with_self_test_bypass_passes_and_audits() {
    let e = E2e::new("e2e-bypass");
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW, ("PM_SKIP_SELF_TEST", "1"), ("PM_SELF_TEST_BYPASS_REASON", "긴급")]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(e.server_ref("main"), Some(e.head()));
    let log = std::fs::read_to_string(e.s.home.join(".project_manager/.local/repo-hooks/code/self-test-bypass.log")).unwrap();
    assert!(log.contains("\trepo=code\tbranch=main\t") && log.ends_with("\tdirty=false\treason=긴급\n"), "{log}");
}

/// 옮김 `test_real_git_adopter_self_test_judges_by_engine_verify_value`(정하지 않음·green·red), `test_real_git_adopter_self_test_reuses_a_green_record_of_the_same_head`.
#[test]
fn self_test_judges_by_the_verify_value() {
    let e = E2e::new("e2e-verify");
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_ne!(run.code, 0, "정하지 않음: {run:?}");
    assert!(run.err.contains("채택자 자기 검증 통과 못 함(rc=1)"), "{run:?}");
    e.verify_script("red", "exit 3", "exit /b 3");
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_ne!(run.code, 0, "red: {run:?}");
    assert_eq!(e.server_ref("main"), None);
    let runs = e.s.tmp.0.join("runs.log");
    e.verify_script("green", &format!("echo run >> '{}'\nexit 0", runs.display()), &format!("echo run>> \"{}\"\r\nexit /b 0", runs.display()));
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_eq!(run.code, 0, "green: {run:?}");
    assert_eq!(e.server_ref("main"), Some(e.head()));
    let run = e.push(&["HEAD:refs/heads/develop"], &[ALLOW]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1, "같은 HEAD 의 green 기록을 다시 쓴다");
}

/// 옮김 `test_real_git_adopter_self_test_unsets_hook_git_environment`, 바꿔 옮김 `test_generated_hook_derives_and_unsets_git_local_env_for_status_and_test`
/// 의 끝까지 몫 — linked worktree 슬롯의 push 에서 git 이 넣은 `GIT_DIR` 등은 검증 명령에 닿지 않고, 검증 명령의 git 은 슬롯 index 를
/// 건드리지 않는다.
#[test]
fn verification_does_not_inherit_the_hook_git_environment() {
    let e = E2e::new("e2e-env");
    let seen = e.s.tmp.0.join("seen.txt");
    let scratch = e.s.tmp.0.join("scratch");
    e.verify_script(
        "env",
        &format!(
            "printf '%s|%s\\n' \"${{GIT_DIR:-none}}\" \"${{GIT_INDEX_FILE:-none}}\" > '{}'\ngit init -q '{}' && git -C '{}' add -A\nexit 0",
            seen.display(),
            scratch.display(),
            scratch.display()
        ),
        // 배치 파일의 `%이름%` 은 없는 변수를 빈 글로 펼친다. sh 의 `${이름:-none}` 과 같게 `if defined` 로 없음을 `none` 으로 적는다.
        &format!(
            "if defined GIT_DIR (set \"seen_dir=%GIT_DIR%\") else (set \"seen_dir=none\")\r\n\
             if defined GIT_INDEX_FILE (set \"seen_index=%GIT_INDEX_FILE%\") else (set \"seen_index=none\")\r\n\
             echo %seen_dir%^|%seen_index%> \"{}\"\r\nexit /b 0",
            seen.display()
        ),
    );
    let index_before = std::fs::read(e.s.git(&e.slot, &["rev-parse", "--git-path", "index"]).trim()).ok();
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_eq!(run.code, 0, "{run:?}");
    let seen = std::fs::read_to_string(&seen).unwrap();
    // cmd 의 `echo` 는 CRLF 로 끝난다.
    assert_eq!(seen, if cfg!(windows) { "none|none\r\n" } else { "none|none\n" });
    assert_eq!(std::fs::read(e.s.git(&e.slot, &["rev-parse", "--git-path", "index"]).trim()).ok(), index_before);
    assert_eq!(e.s.git(&e.slot, &["status", "--porcelain"]), "");
}

/// 옮김 `test_real_git_protected_commit_blocked_via_hookspath`, `test_real_git_feature_commit_allowed_via_hookspath`,
/// `test_real_git_protected_commit_allowed_with_escape`, `test_real_git_merge_into_protected_branch_not_checked`.
#[test]
fn commits_follow_the_protected_list_and_merges_are_not_checked() {
    let e = E2e::new("e2e-commit");
    let run = e.commit(&[]);
    assert_ne!(run.code, 0, "새 슬롯은 브랜치 없는 HEAD: {run:?}");
    assert!(run.err.contains("브랜치 없는 HEAD 에서의 commit 거부"), "{run:?}");
    e.s.git(&e.slot, &["switch", "-q", "-c", "feat"]);
    assert_eq!(e.commit(&[]).code, 0);
    e.s.git(&e.slot, &["switch", "-q", "main"]);
    let before = e.head();
    let run = e.commit(&[]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains("[pm 보호 가드] 보호 브랜치 'main' 에서의 commit 거부."), "{run:?}");
    assert_eq!(e.head(), before, "커밋이 생기지 않았다");
    assert_eq!(e.commit(&[("PM_ALLOW_PROTECTED_COMMIT", "1")]).code, 0);
    let run = real_git(&e.s, &e.slot, &["merge", "-q", "--no-ff", "--no-edit", "feat"], &[]);
    assert_eq!(run.code, 0, "merge 커밋은 pre-commit 이 보지 않는다: {run:?}");
}

/// 옮김 `test_real_git_live_test_green_allows_protected_push`, `test_real_git_live_test_record_absent_blocks_protected_push`,
/// `test_real_git_live_test_rev_mismatch_blocks_protected_push`, `test_real_git_live_test_multi_protected_ref_all_or_nothing`.
#[test]
fn release_push_follows_the_live_test_record() {
    let e = E2e::new("e2e-release");
    e.s.git(&e.slot, &["switch", "-q", "-c", "rel"]);
    let live = e.verify_script("live", "exit 0", "exit /b 0");
    let conf = e.s.home.join(".project_manager/local.conf");
    let mut text = std::fs::read_to_string(&conf).unwrap_or_default();
    text.push_str(&format!("upstream.path=work/code_1\nqa.live.cmd={}\n", live.display()));
    std::fs::write(&conf, text).unwrap();
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains("live-test: 기록 없음") && run.err.contains("라이브 시험 통과 조건 미충족"), "{run:?}");
    e.s.ok(&["board", "live-test", "record", "--cwd", e.slot.to_str().unwrap()]);
    let run = e.push(&["HEAD:refs/heads/main"], &[ALLOW]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(e.server_ref("main"), Some(e.head()));
    let green = e.head();
    e.s.git(&e.slot, &["commit", "-q", "--allow-empty", "-m", "next"]);
    let run = e.push(&["HEAD:refs/heads/develop", &format!("{green}:refs/heads/master")], &[ALLOW]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains("rev 불일치"), "{run:?}");
    assert_eq!((e.server_ref("develop"), e.server_ref("master")), (None, None), "하나라도 green 이 아니면 전체 거절");
}

/// 새 시험 D10 — `bin/pm` 이 없으면 그 bare 를 쓰는 모든 push·commit 이 막힌다(U2 A 가정).
#[test]
fn missing_pm_blocks_every_push_and_commit() {
    let e = E2e::new("e2e-nopm");
    std::fs::remove_file(e.s.home.join(format!(".project_manager/bin/pm{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let run = e.push(&["HEAD:refs/heads/feat"], &[]);
    assert_ne!(run.code, 0, "{run:?}");
    assert_eq!(e.server_ref("feat"), None);
    e.s.git(&e.slot, &["switch", "-q", "-c", "feat"]);
    let before = e.head();
    assert_ne!(e.commit(&[]).code, 0);
    assert_eq!(e.head(), before);
}

/// 새 시험 — 홈 경로에 공백·작은따옴표·한글이 있어도 짧은 훅 파일이 `pm` 을 바르게 부른다(보호 push 거절, 비보호 push 통과).
#[test]
fn quoted_home_path_still_reaches_pm() {
    let s = SlotHome::new("e2e-quote", Layout::A);
    let quoted = s.tmp.0.join("홈 it's");
    std::fs::rename(&s.home, &quoted).unwrap();
    let s = SlotHome { home: quoted, ..s };
    let e = E2e::at(s);
    let run = e.push(&["HEAD:refs/heads/main"], &[]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains("보호 브랜치 'main' 로의 push 거부"), "{run:?}");
    assert_eq!(e.push(&["HEAD:refs/heads/feat"], &[]).code, 0);
}

/// 옮김 `test_embedded_home_is_verified_with_its_own_row`(8 펼침 가운데 정하지 않음·green·red, 나머지 값은 R4-04 시험) — PM 홈 pre-push
/// 훅(`board init` 이 씀)이 자기 행의 검증 값으로 홈 push 를 판정한다(등록 저장소가 홈 자신뿐인 임베드 형상). lint 차단도 push 를 막는다.
#[test]
fn embedded_home_is_verified_with_its_own_row() {
    let s = SlotHome::new("e2e-home", Layout::A);
    let home = s.home.clone();
    std::fs::write(home.join(".gitignore"), "/work/\n/.repos/\n/.project_manager/.local/\n/.project_manager/bin/\n").unwrap();
    std::fs::write(home.join(".project_manager/install.json"), "{}").unwrap();
    let bin = home.join(".project_manager/bin");
    std::fs::create_dir_all(&bin).unwrap();
    common::fake_exec::copy_executable(Path::new(env!("CARGO_BIN_EXE_pm")), &bin.join(format!("pm{}", std::env::consts::EXE_SUFFIX)));
    s.git(&home, &["init", "-q"]);
    s.git(&home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    s.ok(&["board", "init"]);
    s.git(&home, &["add", "-A"]);
    s.git(&home, &["commit", "-q", "-m", "home"]);
    let server = s.tmp.0.join("home-server.git");
    s.git(&s.tmp.0, &["init", "-q", "--bare", server.to_str().unwrap()]);
    let push_home = || real_git(&s, &home, &["push", "-q", server.to_str().unwrap(), "HEAD:refs/heads/main"], &[]);
    let run = push_home();
    assert_ne!(run.code, 0, "정하지 않음: {run:?}");
    assert_eq!(common::git_run(&s.tmp, &server, &["rev-parse", "-q", "--verify", "refs/heads/main"]).code, 1, "서버 ref 가 생기지 않았다");
    #[cfg(unix)]
    let (green, red) = ("command: true", "command: false");
    #[cfg(windows)]
    let (green, red) = ("command: cmd /c exit 0", "command: cmd /c exit 1");
    for (value, passes) in [(red, false), (green, true)] {
        s.ok(&["config", "verify", "home", value]);
        s.git(&home, &["commit", "-q", "-am", value]);
        let run = push_home();
        assert_eq!(run.code == 0, passes, "{value}: {run:?}");
    }
    std::fs::create_dir_all(home.join(".project_manager/hooks")).unwrap();
    std::fs::write(home.join(".project_manager/hooks/lint_demo.py"), "def check(home):\n    return ['x']\n").unwrap();
    s.git(&home, &["add", "-A"]);
    s.git(&home, &["commit", "-q", "-m", "lint hook"]);
    let run = push_home();
    assert_ne!(run.code, 0, "lint 차단: {run:?}");
}

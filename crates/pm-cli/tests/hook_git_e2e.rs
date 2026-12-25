//! 끝까지 시험(R7-06 설계 15.1절 e2e, T-1181 AT-017): 빌드된 `pm` 을 시험 설치본(격리 사용자 홈 아래 설치 폴더, `common::Tmp` 가 둔다)으로
//! 두고 홈에는 실행 파일을 두지 않은 채, 실제 `git push`·`git commit` 이
//! 짧은 훅 파일을 거쳐 막히고 통과하는지와 서버 ref 가 바뀌지 않는지를 본다. 원격은 임시 폴더의 bare 저장소뿐이고 git 설정은 임시
//! 폴더 안 파일만 읽는다. 허용 변수는 이 시험이 띄운 git 프로세스의 환경에만 준다.

use crate::common;
use crate::release_lab::ReleaseLab;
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

/// 끝까지 시험 홈 — 등록 저장소 `code`, 슬롯 `work/code_1`(bare 의 linked worktree), 홈 표지, 서버 bare `server.git`.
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
}

/// 옮김 `test_real_git_protected_push_blocked_via_hookspath`, `test_real_git_feature_push_allowed_via_hookspath` — 보호 `main` 은 막히고 서버
/// ref 가 생기지 않는다. feature 브랜치는 통과한다.
#[test]
fn protected_push_is_blocked_and_feature_push_passes() {
    let e = E2e::new("e2e-push");
    let run = e.push(&["HEAD:refs/heads/main"], &[]);
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.err.contains(&format!("  pm release push main --repo code --commit {}", &e.head()[..8])), "{run:?}");
    assert_eq!(e.server_ref("main"), None);
    let run = e.push(&["HEAD:refs/heads/feat"], &[]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(e.server_ref("feat"), Some(e.head()));
}

/// 훅이 걸린 저장소에서 `pm release push` 는 올라가고, 손 push 는 옛 허용 변수를 모두 줘도, 강제로 올려도, 지워도 막힌다. 태그는 지나간다.
#[test]
fn only_the_release_command_reaches_a_protected_branch() {
    let lab = ReleaseLab::new("e2e-only");
    lab.lab.pm(None, &["config", "repo", "protected", "shop", "main,develop"]).ok();
    let head = lab.merged("a.txt");
    lab.lab.pm(None, &["board", "regression", "run", "--cwd", &lab.slot().display().to_string()]).ok();
    assert_eq!(lab.live().code, 0);
    let old = ["PM_ALLOW_PROTECTED_PUSH", "PM_SKIP_SELF_TEST", "PM_SELF_TEST_BYPASS_REASON", "PM_SKIP_LIVE_TEST"].map(|name| (name, "1"));
    let before = lab.refs();
    for refspec in ["HEAD:refs/heads/main", "+HEAD:refs/heads/main", "HEAD:refs/heads/develop", ":refs/heads/main"] {
        for env in [&[][..], &old] {
            let run = real_git(&lab.lab.slots, &lab.slot(), &["push", "-q", "origin", refspec], env);
            assert!(run.code != 0 && run.err.contains("[pm] 보호 브랜치 `"), "{refspec}: {run:?}");
        }
    }
    assert_eq!(lab.refs(), before);
    assert_eq!(real_git(&lab.lab.slots, &lab.slot(), &["push", "-q", "origin", "HEAD:refs/tags/x1"], &[]).code, 0);
    let run = lab.terminal(&["release", "push", "main", "--repo", "shop", "--commit", &head[..8], "--user-ack", "shop"], &[]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(lab.main(), head);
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

/// 새 시험 D10 — `bin/pm` 이 없으면 그 bare 를 쓰는 모든 push·commit 이 막힌다(U2 A 가정).
#[test]
fn missing_pm_blocks_every_push_and_commit() {
    let e = E2e::new("e2e-nopm");
    let hook = std::fs::read_to_string(e.s.home.join(".project_manager/.local/repo-hooks/code/pre-push")).unwrap();
    assert!(hook.contains(&common::isolated_install(&e.s.tmp.0).display().to_string().replace('\\', "/")) && !hook.contains(".project_manager/bin"), "{hook}");
    assert!(!e.s.home.join(".project_manager/bin").exists());
    std::fs::remove_file(common::isolated_install(&e.s.tmp.0)).unwrap();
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
    assert!(run.err.contains("  pm release push main --repo code --commit "), "{run:?}");
    assert_eq!(e.push(&["HEAD:refs/heads/feat"], &[]).code, 0);
}

/// 옮김 `test_embedded_home_is_verified_with_its_own_row`(8 펼침 가운데 정하지 않음·green·red, 나머지 값은 R4-04 시험) — PM 홈 pre-push
/// 훅(`board init` 이 씀)이 자기 행의 검증 값으로 홈 push 를 판정한다(등록 저장소가 홈 자신뿐인 임베드 형상). lint 차단도 push 를 막는다.
#[test]
fn embedded_home_is_verified_with_its_own_row() {
    let s = SlotHome::new("e2e-home", Layout::A);
    let home = s.home.clone();
    std::fs::write(home.join(".gitignore"), "/work/\n/.repos/\n/.project_manager/.local/\n").unwrap();
    std::fs::write(home.join(".project_manager/install.json"), "{}").unwrap();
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

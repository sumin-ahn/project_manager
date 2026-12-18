//! 보호 훅·PM 홈 훅을 쓰는 자리(R7-06 설계 7장)를 실제 실행 파일로 돌린다: `config repo add`·`worktree add` 의 설치, `repo protected`
//! 보기의 훅 줄 다섯(7.6절), 보호 목록 쓰기가 훅을 건드리지 않음(D2), 설치 실패가 등록·슬롯을 되돌리지 않음, 부트스트랩의 보호 훅
//! 맞추기(D11)와 PM 홈 훅 다시 쓰기. 홈은 임시 폴더이고 `pm` 은 언제나 `--home <임시 홈>` 으로 띄운다.

use crate::common;
use crate::slot_home;

use common::git_run;
use slot_home::{Layout, SlotHome};
use std::path::PathBuf;

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";
const SESSION: &str = "sess-A";

fn hook_dir(home: &SlotHome) -> PathBuf {
    home.home.join(".project_manager").join(".local").join("repo-hooks").join("code")
}

/// 훅 폴더의 (이름, 바이트, 수정 시각).
fn hook_files(home: &SlotHome) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
    let mut files: Vec<_> = std::fs::read_dir(hook_dir(home))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            (path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap(), modified)
        })
        .collect();
    files.sort();
    files
}

/// bare `core.hooksPath`(설정 파일에서 직접 읽는다).
fn wired(home: &SlotHome) -> Option<String> {
    let bare = home.bare("code");
    let run = git_run(&home.tmp, &bare, &["config", "--file", bare.join("config").to_str().unwrap(), "--get", "core.hooksPath"]);
    (run.code == 0).then(|| run.out.trim_end().to_string())
}

/// `repo protected code` 보기의 셋째 줄부터.
fn status_tail(home: &SlotHome) -> String {
    let run = home.ok(&["config", "repo", "protected", "code"]);
    run.out.lines().skip(2).map(|line| format!("{line}\n")).collect()
}

/// 홈 뿌리를 git 저장소로(부트스트랩 시험).
fn home_git(home: &SlotHome) {
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home init"]);
}

fn engine_home(home: &SlotHome) -> pm_core::home::Home {
    pm_infra::paths::home_at(&home.home, None, None).unwrap()
}

fn boot(home: &SlotHome, task: &str) -> common::Run {
    pm_infra::task_store::record_task_session_claim(&engine_home(home), task, SESSION).unwrap();
    home.pm(&["bootstrap", "--task", task])
}

/// 옮김 `test_repo_add_installs_protected_hook`, 바꿔 옮김 `test_protected_get_missing_sidecar_is_surfaced`,
/// `test_protected_get_drift_surfaces_old_list_and_fix`, `test_protected_get_flags_unwired_hook_despite_fresh_sidecar`,
/// `test_protected_get_wiring_unknown_is_honest`, `test_protected_get_explicit_value_with_matching_sidecar` — 셋째 줄 다섯 상태(설계 7.6절).
#[test]
fn status_line_follows_the_five_hook_states() {
    let home = SlotHome::new("inst-status", Layout::A);
    let folder = hook_dir(&home);
    let shown = folder.display().to_string();
    let remote = home.code_remote("code-remote");
    let run = home.ok(&["config", "repo", "add", "code", "--git", remote.to_str().unwrap()]);
    assert!(run.out.ends_with("✓ 보호 브랜치 pre-push + pre-commit 훅 설치: code.\n"), "{}", run.out);
    assert_eq!(wired(&home).as_deref(), Some(shown.as_str()));
    assert_eq!(status_tail(&home), format!("  훅: {shown} → ✓ 일치 (훅 파일·hooksPath 등록)\n"));
    std::fs::write(folder.join("pre-push"), "#!/bin/sh\nexit 0\n").unwrap();
    assert_eq!(
        status_tail(&home),
        format!(
            "  훅: {shown} → ⚠ 훅 파일이 지금 pm 이 쓸 내용과 다르다\n    → 일치시키려면:  pm-config repo add code   (또는 `/pm-bootstrap` 이 세션 시작에 \
             자동으로 일치시킴)\n"
        )
    );
    home.ok(&["config", "repo", "add", "code"]);
    let bare = home.bare("code");
    home.git(&bare, &["--git-dir", bare.to_str().unwrap(), "config", "--unset", "core.hooksPath"]);
    assert_eq!(
        status_tail(&home),
        format!(
            "  훅: {shown} → ⚠ 훅 미등록, bare `core.hooksPath` 가 이 폴더를 가리키지 않아 pre-push·pre-commit 훅이 실행되지 않는다(보호 꺼짐)\n    → \
             다시 등록:  pm-config repo add code   (멱등·hooksPath 재설정)\n"
        )
    );
    std::fs::rename(&bare, home.tmp.0.join("moved.git")).unwrap();
    assert_eq!(status_tail(&home), format!("  훅: {shown} → ✓ 훅 파일 일치 (등록 확인 불가, bare 부재)\n"));
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(
        status_tail(&home),
        format!("  훅: {shown} → (미설치) ⚠ 이 clone 엔 보호 훅이 아직 없다\n    → 설치:  pm-config repo add code  (멱등·bare 존재 전제)\n")
    );
}

/// 새 시험 D2 — 보호 목록 쓰기(`repo protected <이름> <값>`)는 훅을 다시 쓰지 않고 성공 줄도 없다. 바뀐 목록은 다음 push 판정이 읽는다
/// (`hook_git::protected_list_comes_from_areas_at_push_time`). 옮김 `test_repo_add_already_registered_reinstalls_hook` 의 재설치 줄.
#[test]
fn repo_protected_write_leaves_hooks_alone() {
    let home = SlotHome::new("inst-d2", Layout::A);
    home.registered("code");
    let before = (hook_files(&home), wired(&home));
    let run = home.ok(&["config", "repo", "protected", "code", "main,release"]);
    assert!(!run.out.contains("훅"), "{}", run.out);
    assert_eq!((hook_files(&home), wired(&home)), before);
    let run = home.ok(&["config", "repo", "add", "code"]);
    assert!(run.out.ends_with("✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n"), "{}", run.out);
}

/// 바꿔 옮김 `test_ordinary_hook_install_error_does_not_abort_repo_or_worktree_add`(2) — 설치 실패는 엔진 오류(rc 1)로 알리고(Python 은
/// 경고 뒤 rc 0, D12) 이미 한 등록·슬롯 만들기는 되돌리지 않는다. 옮김 `test_worktree_add_installs_protected_hook`.
#[test]
fn install_failure_is_loud_and_keeps_the_registration_and_slot() {
    let home = SlotHome::new("inst-fail", Layout::A);
    let hooks_root = home.home.join(".project_manager/.local/repo-hooks");
    std::fs::write(&hooks_root, "막는 파일").unwrap();
    let remote = home.code_remote("code-remote");
    let run = home.pm(&["config", "repo", "add", "code", "--git", remote.to_str().unwrap()]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(std::fs::read_to_string(home.areas()).unwrap().contains("| code |"));
    let run = home.pm(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.out.contains("✓ worktree 슬롯 생성: work/code_1"), "{run:?}");
    assert!(home.slot("work/code_1").join(".git").exists(), "슬롯은 남는다");
    std::fs::remove_file(&hooks_root).unwrap();
    let run = home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    assert!(run.out.contains("✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code."), "{}", run.out);
    assert!(hook_dir(&home).join("pre-commit").is_file());
}

/// 옮김 `test_task_entry_invokes_sidecar_reconcile`, 새 시험 D11 `bootstrap_reinstalls_on_hook_file_difference` — 부트스트랩은 보유 슬롯
/// 저장소의 훅 파일 바이트를 보고 다르면 다시 설치한다.
#[test]
fn bootstrap_reinstalls_on_hook_file_difference() {
    let home = SlotHome::new("inst-boot", Layout::B);
    home_git(&home);
    std::fs::write(home.home.join(".project_manager/install.json"), "{}").unwrap();
    home.registered("code");
    home.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
    home.ok(&["config", "task", "new", "t1"]);
    home.ok(&["config", "alloc", "code", "--task", "t1"]);
    let installed = hook_files(&home);
    let run = boot(&home, "t1");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!run.err.contains("보호 훅의"), "일치하면 조용하다: {}", run.err);
    std::fs::write(hook_dir(&home).join("pre-commit"), "#!/bin/sh\nexit 0\n").unwrap();
    let run = boot(&home, "t1");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.err.contains("[알림·0단계] code 보호 훅의 훅 파일이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.\n"),
        "{}",
        run.err
    );
    let healed: Vec<_> = hook_files(&home).into_iter().map(|(name, bytes, _)| (name, bytes)).collect();
    assert_eq!(healed, installed.into_iter().map(|(name, bytes, _)| (name, bytes)).collect::<Vec<_>>());
}

/// 옮김 `test_task_without_slots_does_not_reconcile` — 보유 슬롯이 없는 task 는 보호 훅을 보지 않는다.
#[test]
fn task_without_slots_does_not_reconcile() {
    let home = SlotHome::new("inst-noslot", Layout::B);
    home_git(&home);
    home.registered("code");
    home.ok(&["config", "task", "new", "t1"]);
    std::fs::write(hook_dir(&home).join("pre-push"), "x").unwrap();
    let run = boot(&home, "t1");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!run.err.contains("보호 훅의"), "{}", run.err);
    assert_eq!(std::fs::read(hook_dir(&home).join("pre-push")).unwrap(), b"x");
}

/// 옮김 `test_bootstrap_rewrites_a_signed_non_utf8_pm_hook` — 서명 있는 PM 홈 훅이 지금 내용과 다르면(UTF-8 이 아니어도) 부트스트랩이
/// 다시 쓰고 한 줄 알린다. 서명 없는 남의 훅은 두고, 지금 내용과 같으면 조용하다.
#[test]
fn bootstrap_rewrites_a_signed_non_utf8_pm_hook() {
    let home = SlotHome::new("inst-g3", Layout::B);
    home_git(&home);
    home.ok(&["config", "task", "new", "t1"]);
    let hook = home.home.join(".git/hooks/pre-push");
    std::fs::write(&hook, b"#!/bin/sh\n# pm pre-push gate \xff\xfe old\n").unwrap();
    let run = boot(&home, "t1");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("✓ PM 홈 pre-push 훅을 다시 썼다(설치된 훅이 지금 pm 이 쓸 내용과 달랐다).\n"), "{}", run.err);
    let written = std::fs::read_to_string(&hook).unwrap();
    assert!(written.ends_with(" hook git home-pre-push\n"), "{written}");
    let run = boot(&home, "t1");
    assert!(!run.err.contains("다시 썼다"), "{}", run.err);
    std::fs::write(&hook, "#!/bin/sh\necho 남의 훅\n").unwrap();
    let run = boot(&home, "t1");
    assert!(!run.err.contains("다시 썼다"), "{}", run.err);
    assert_eq!(std::fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho 남의 훅\n");
}

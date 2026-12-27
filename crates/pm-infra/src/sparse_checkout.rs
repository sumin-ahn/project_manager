//! 슬롯 폴더 제한(sparse-checkout cone)과 gitlink 표시 (Python `infra/sparse_checkout.py`).
//!
//! 거부는 모두 `SlotFoldersRefused`(부르는 쪽이 `[중단]` 이나 경고로 낸다). 폴더를 꺼내는 `checkout` 은 작업 폴더 더하기와 같은
//! 대화형 git(`PM_GIT_TIMEOUT`, 닫힌 스트림만 null 장치)이다.

use crate::ctx::Ctx;
use crate::git::{env_git_timeout, limited_by, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT};
use crate::paths::slot_path;
use crate::worktree_git::{is_dirty, received, SlotGit, SlotGitError};
use pm_core::slot_git_rules::{
    check_tree_folder, config_bool as config_bool_rule, excerpt, gitlink_tags, gitlink_tags_argv,
    not_cone_refused, require_sparse_version, sparse_list,
};
use pm_core::worktree_records::SlotFoldersRefused;
use std::path::Path;

/// `_require_sparse_git` — `version` 이 2.36 이상인지(아니면 거부).
pub fn require_sparse_git(git: &SlotGit, target: &str) -> Result<(), SlotGitError> {
    let output = git.run(&["version"])?;
    Ok(require_sparse_version(output.code, &output.stdout, &received(&output), target)?)
}

/// `_require_tree_folders` — 폴더마다 `ls-tree -z -- <ref> <폴더>`(등록부 base 가 옵션으로 읽히지 않게 `--` 를 ref 앞에) 로 그 경로 그대로의 tree 가 있는지(없음·파일·submodule 거부).
pub fn require_tree_folders(git: &SlotGit, folders: &[String], git_ref: &str, target: &str) -> Result<(), SlotGitError> {
    for folder in folders {
        let output = git.run(&["ls-tree", "-z", "--", git_ref, folder])?;
        check_tree_folder(folder, git_ref, output.code, &output.stdout, &received(&output), target)?;
    }
    Ok(())
}

/// `_config_bool` — `config --type=bool --get <key>`(값 없음 None, 조회 실패는 거부).
fn config_bool(git: &SlotGit, key: &str, target: &str) -> Result<Option<bool>, SlotGitError> {
    let output = git.run(&["config", "--type=bool", "--get", key])?;
    Ok(config_bool_rule(key, output.code, &output.stdout, &received(&output), target)?)
}

/// `_run_sparse_checkout` — `sparse-checkout <args>`, 종료 코드가 0 이 아니면 거부.
pub fn run_sparse_checkout(git: &SlotGit, args: &[&str], target: &str) -> Result<(), SlotGitError> {
    let mut argv = vec!["sparse-checkout"];
    argv.extend_from_slice(args);
    let output = git.run(&argv)?;
    if output.code != 0 {
        return Err(SlotFoldersRefused::new(
            target,
            format!("`git sparse-checkout {}` 실패 (rc={}): {}", args.join(" "), output.code, excerpt(&received(&output))),
        )
        .into());
    }
    Ok(())
}

/// `_require_clean_for_folders` — 커밋 안 한 변경이 있으면 폴더 규칙을 바꾸지 않는다(거부). dirty 조회 실패는 엔진 오류(F5).
pub fn require_clean_for_folders(git: &SlotGit, slot: &str) -> Result<(), SlotGitError> {
    if is_dirty(git)? {
        return Err(SlotFoldersRefused::new(slot, "커밋 안 한 변경이 있어 꺼낼 폴더를 바꾸지 않는다. 고친 세션이 `pm session submit` 으로 낸 뒤 다시 대여한다").into());
    }
    Ok(())
}

/// `_checkout_folders` — `--no-checkout` 으로 만든 슬롯에 `sparse-checkout set --cone -- <폴더…>`(갇힌 git) 뒤 대화형
/// `checkout --no-recurse-submodules` 로 그 폴더만 꺼낸다.
pub fn checkout_folders(ctx: &Ctx, slot: &str, path: &Path, folders: &[String]) -> Result<(), SlotGitError> {
    let git = SlotGit::new(ctx.git, ctx.env, path)?;
    let mut args = vec!["set", "--cone", "--"];
    args.extend(folders.iter().map(String::as_str));
    run_sparse_checkout(&git, &args, slot)?;
    let timeout = env_git_timeout(ctx.env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT)?;
    let code = ctx.git.run_interactive(path, &["checkout", "--no-recurse-submodules"], ctx.out.child_streams()?, timeout).map_err(|error| limited_by(error, GIT_TIMEOUT_VAR))?;
    if code != 0 {
        return Err(SlotFoldersRefused::new(slot, format!("`git checkout` 실패 (rc={code}): ")).into());
    }
    Ok(())
}

/// `slot_folders` — 슬롯에 꺼낸 폴더(cone 목록, git 이 정규화한 뒤). 제한이 없으면 None, cone 이 아닌 제한은 거부.
pub fn slot_folders(ctx: &Ctx, slot: &str) -> Result<Option<Vec<String>>, SlotGitError> {
    let git = SlotGit::new(ctx.git, ctx.env, &slot_path(&ctx.home, slot))?;
    if config_bool(&git, "core.sparseCheckout", slot)? != Some(true) {
        return Ok(None);
    }
    if config_bool(&git, "core.sparseCheckoutCone", slot)? != Some(true) {
        return Err(not_cone_refused(slot).into());
    }
    let output = git.run(&["-c", "core.quotePath=false", "sparse-checkout", "list"])?;
    Ok(Some(sparse_list(slot, output.code, &output.stdout, &received(&output))?))
}

/// `_index_gitlink_tags` — 인덱스의 gitlink 항목 (경로, `ls-files -t` 태그). `paths` 를 주면 그 경로만 literal pathspec 으로 묻는다.
pub fn index_gitlink_tags(git: &SlotGit, target: &str, paths: Option<&[String]>) -> Result<Vec<(String, String)>, SlotGitError> {
    let argv = gitlink_tags_argv(paths);
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    let output = git.run(&args)?;
    Ok(gitlink_tags(target, output.code, &output.stdout, &received(&output))?)
}

#[cfg(test)]
mod tests {
    //! 실제 저장소에서 설계 5.2절 sparse 조작(작업 폴더 더하기 --no-checkout, git 판, 트리 폴더, 폴더 꺼내기, gitlink 표시,
    //! 폴더 읽기, 바꾸기 전 확인, 다시 걸기, 폴더 밖 submodule 조회, 제한 없음)의 호출 순서와 끝 상태, git C 인용 해석.
    use super::*;
    use crate::git::{GitRunner, RealGit};
    use crate::paths::display;
    use crate::submodule_git::submodule_statuses;
    use crate::worktree_git::slot_fixture::*;
    use crate::git::scripted::{ok, ScriptedGit};

    fn refused(result: Result<(), SlotGitError>) -> String {
        match result {
            Err(SlotGitError::Refused(refused)) => refused.to_string(),
            other => panic!("거부가 아니다: {other:?}"),
        }
    }

    #[test]
    fn checkout_folders_failure_is_a_refusal() {
        // 대화형 checkout 이 0 아니면 거부(R3-04 가 폴더 제한 슬롯 만들기를 되돌리는 근거). 가짜 실행기의 기본 `run_interactive` 는
        // `run` 의 종료 코드를 준다. 글은 Python `_checkout_folders` 와 같다(끝 공백 포함).
        let home = SlotHome::bare_only();
        let (out, _) = home.out();
        let git = ScriptedGit::new()
            .answer(&["sparse-checkout", "set", "--cone", "--", "a"], || ok(0, "", ""))
            .answer(&["checkout", "--no-recurse-submodules"], || ok(1, "", "error: x\n"));
        let result = checkout_folders(&home.ctx(&git, &out), "work/R_2", &home.slot, &["a".to_string()]);
        assert_eq!(refused(result), "work/R_2 폴더 제한 거부. `git checkout` 실패 (rc=1): ");
        assert_eq!(git.count(&["checkout", "--no-recurse-submodules"]), 1);
        // 앞 단계 `sparse-checkout set` 의 실패도 거부이고 checkout 을 부르지 않는다.
        let set_fails = ScriptedGit::new().answer(&["sparse-checkout", "set", "--cone", "--", "a"], || ok(1, "", "fatal: x\n"));
        let result = checkout_folders(&home.ctx(&set_fails, &out), "work/R_2", &home.slot, &["a".to_string()]);
        assert_eq!(refused(result), "work/R_2 폴더 제한 거부. `git sparse-checkout set --cone -- a` 실패 (rc=1): fatal: x");
    }

    #[test]
    fn sparse_slot_follows_measured_calls_and_end_state() {
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let slot2 = "work/R_2";
        let slot2_path = slot_path(&home.home, slot2);
        let add = ["worktree", "add", "--no-checkout", "--detach", &display(&slot2_path), "origin/main"].map(String::from);
        let add: Vec<&str> = add.iter().map(String::as_str).collect();
        let timeout = env_git_timeout(&home.env, GIT_TIMEOUT_VAR, WORKTREE_GIT_TIMEOUT_DEFAULT).unwrap();
        assert_eq!(recorder.run_interactive(&home.bare, &add, out.child_streams().unwrap(), timeout).unwrap(), 0);
        let bare = SlotGit::new(&recorder, &home.env, &home.bare).unwrap();
        require_sparse_git(&bare, slot2).unwrap();
        let folders: Vec<String> = ["a", "한글 폴더", "sp ace"].map(String::from).to_vec();
        require_tree_folders(&bare, &folders, "origin/main", slot2).unwrap();
        let reasons: Vec<String> = ["top.txt", "vendor/sub", "nope"]
            .iter()
            .map(|folder| refused(require_tree_folders(&bare, &[folder.to_string()], "origin/main", slot2)))
            .collect();
        assert_eq!(
            reasons,
            [
                "work/R_2 폴더 제한 거부. 'top.txt': 파일 경로다(폴더만 받는다)",
                "work/R_2 폴더 제한 거부. 'vendor/sub': submodule 경로다(폴더만 받는다)",
                "work/R_2 폴더 제한 거부. 'nope': origin/main 에 없는 폴더다",
            ]
        );
        checkout_folders(&ctx, slot2, &slot2_path, &folders).unwrap();
        let slot2_git = SlotGit::new(&recorder, &home.env, &slot2_path).unwrap();
        let tags = index_gitlink_tags(&slot2_git, slot2, None).unwrap();
        assert_eq!(tags, [("libs/한 글".to_string(), "S".to_string()), ("vendor/sub".to_string(), "S".to_string())]);
        assert_eq!(slot_folders(&ctx, slot2).unwrap().unwrap(), ["a", "sp ace", "한글 폴더"]);
        require_clean_for_folders(&slot2_git, slot2).unwrap();
        run_sparse_checkout(&slot2_git, &["set", "--cone", "--", "b"], slot2).unwrap();
        assert!(submodule_statuses(&slot2_git, slot2).unwrap().is_empty(), "폴더 밖 submodule 은 뺀다");
        assert_eq!(slot_folders(&ctx, SLOT).unwrap(), None, "제한 없는 슬롯");
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "int {bare} | worktree add --no-checkout --detach {slot2} origin/main | 1800",
                "cap {bare} | version | 1800",
                "cap {bare} | ls-tree -z -- origin/main a | 1800",
                "cap {bare} | ls-tree -z -- origin/main 한글 폴더 | 1800",
                "cap {bare} | ls-tree -z -- origin/main sp ace | 1800",
                "cap {bare} | ls-tree -z -- origin/main top.txt | 1800",
                "cap {bare} | ls-tree -z -- origin/main vendor/sub | 1800",
                "cap {bare} | ls-tree -z -- origin/main nope | 1800",
                "cap {slot2} | sparse-checkout set --cone -- a 한글 폴더 sp ace | 1800",
                "int {slot2} | checkout --no-recurse-submodules | 1800",
                "cap {slot2} | ls-files -t -s -z | 1800",
                "cap {slot2} | config --type=bool --get core.sparseCheckout | 1800",
                "cap {slot2} | config --type=bool --get core.sparseCheckoutCone | 1800",
                "cap {slot2} | -c core.quotePath=false sparse-checkout list | 1800",
                "cap {slot2} | status --porcelain | 1800",
                "cap {slot2} | sparse-checkout set --cone -- b | 1800",
                "cap {slot2} | ls-files -s -z --full-name -- :/ | 1800",
                "cap {slot2} | submodule status | 1800",
                "cap {slot2} | ls-files -t -s -z -- :(literal)libs/한 글 :(literal)vendor/sub | 1800",
                "cap {slot} | config --type=bool --get core.sparseCheckout | 1800",
            ]
        );
        // 끝 상태: 꺼낸 폴더는 b 와 최상위 파일뿐.
        assert!(slot2_path.join("b/y.txt").is_file() && slot2_path.join("top.txt").is_file());
        assert!(!slot2_path.join("a").exists() && !slot2_path.join("한글 폴더").exists());
        std::fs::write(slot2_path.join("b/y.txt"), "changed\n").unwrap();
        assert_eq!(
            refused(require_clean_for_folders(&slot2_git, slot2)),
            "work/R_2 폴더 제한 거부. 커밋 안 한 변경이 있어 꺼낼 폴더를 바꾸지 않는다. 고친 세션이 `pm session submit` 으로 낸 뒤 다시 대여한다"
        );
    }

    /// git C 인용(따옴표·역사선·탭)과 비ASCII 폴더 이름을 실제 git 출력에서 푼다(Windows 는 그런 이름을 만들 수 없어 Unix 만).
    #[cfg(unix)]
    #[test]
    fn sparse_list_decodes_real_c_quoting() {
        let home = SlotHome::bare_only();
        let repo = home.home.root.join("work/q");
        std::fs::create_dir_all(&repo).unwrap();
        home.git(&repo, &["init", "-q"]);
        home.git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let names = ["quo\"te", "back\\slash", "tab\there", "한 글"];
        for name in names {
            std::fs::create_dir_all(repo.join(name)).unwrap();
            std::fs::write(repo.join(name).join("f"), "x\n").unwrap();
        }
        home.git(&repo, &["add", "-A"]);
        home.git(&repo, &["commit", "-q", "-m", "q"]);
        let mut args = vec!["sparse-checkout", "set", "--cone", "--"];
        args.extend(names);
        home.git(&repo, &args);
        let raw = home.git(&repo, &["-c", "core.quotePath=false", "sparse-checkout", "list"]);
        assert!(raw.contains("\"quo\\\"te\"") && raw.contains("\"tab\\there\""), "전제: git 이 C 인용으로 낸다: {raw:?}");
        let real = RealGit::new(&home.env).unwrap();
        let (out, _) = home.out();
        let ctx = home.ctx(&real, &out);
        let mut expected: Vec<String> = names.map(String::from).to_vec();
        expected.sort();
        let mut folders = slot_folders(&ctx, "work/q").unwrap().unwrap();
        folders.sort();
        assert_eq!(folders, expected);
    }

    #[test]
    fn config_and_list_failures_are_refusals() {
        let home = SlotHome::bare_only();
        let (out, _) = home.out();
        let not_cone = ScriptedGit::new()
            .answer(&["config", "--type=bool", "--get", "core.sparseCheckout"], || ok(0, "true\n", ""))
            .answer(&["config", "--type=bool", "--get", "core.sparseCheckoutCone"], || ok(0, "false\n", ""));
        let error = slot_folders(&home.ctx(&not_cone, &out), SLOT).unwrap_err();
        assert!(error.to_string().starts_with("work/R_1 폴더 제한 거부. cone 이 아닌 폴더 제한"), "{error}");
        let broken = ScriptedGit::new().answer(&["config", "--type=bool", "--get", "core.sparseCheckout"], || ok(128, "", "fatal: bad config\n"));
        assert_eq!(
            slot_folders(&home.ctx(&broken, &out), SLOT).unwrap_err().to_string(),
            "work/R_1 폴더 제한 거부. `git config --get core.sparseCheckout` 실패 (rc=128): fatal: bad config"
        );
        let old_git = ScriptedGit::new().answer(&["version"], || ok(0, "git version 2.35.1\n", ""));
        let error = require_sparse_git(&SlotGit::new(&old_git, &home.env, &home.bare).unwrap(), "R").unwrap_err();
        assert_eq!(error.to_string(), "R 폴더 제한 거부. git 2.35 은 bare 공용 저장소의 슬롯에 폴더 제한을 바르게 걸지 못한다. git 2.36 이상이 필요하다");
        let failing = ScriptedGit::new().answer(&["ls-files", "-t", "-s", "-z"], || ok(128, "", "fatal: x\n"));
        let error = index_gitlink_tags(&SlotGit::new(&failing, &home.env, &home.slot).unwrap(), "t", None).unwrap_err();
        assert_eq!(error.to_string(), "t 폴더 제한 거부. `git ls-files -t -s` 실패 (rc=128): fatal: x");
    }
}

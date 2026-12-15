//! 보호 push 의 검사 방식 (Python `app/repo_protection.py` 의 `_protected_push_check_config`·`_repo_registry_git`·`_local_conf_value`).
//!
//! 검사 방식은 허용된 보호 push 때 홈 설정(`local.conf` 의 `upstream.path`, areas.md 의 `git` 칸)에서 계산한다. 설치 때 복사한
//! 사본(sidecar)은 두지 않는다(사용자 결정 U6 의 K7 가정). 낮춤 경고는 허용된 보호 push 때 낸다(R7-06 설계 D2, 14장 P4).

use crate::ctx::Ctx;
use crate::paths::{resolve_lenient, work_dir};
use crate::stores::{areas_rows, local_config};
use crate::user_home::{expanded_user_path, UserPathError};
use pm_core::areas_rules::row_get;
use pm_core::exit::EngineError;
use pm_core::git_hook_rules::{
    downgrade_without_registry_git, downgrade_without_upstream, is_release_slot, upstream_path_unresolvable, CheckMode,
};
use pm_core::home::Home;
use pm_core::slot_git_rules::git_remote_identity;
use pm_core::upstream_rules::{classify_upstream, UpstreamKind};

/// `local.conf` 의 upstream 키.
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// pathlib 이 홈을 정하지 못할 때의 예외(Python `RuntimeError("Could not determine home directory.")`).
const RUNTIME_ERROR: &str = "RuntimeError";
const NO_HOME_TEXT: &str = "Could not determine home directory.";
/// `urlsplit` 이 거절한 주소의 예외 이름.
const VALUE_ERROR: &str = "ValueError";

/// 검사 방식과 낮춤 경고(있으면 한 줄).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckModeDecision {
    pub mode: CheckMode,
    pub warning: Option<String>,
}

impl CheckModeDecision {
    fn quiet(mode: CheckMode) -> CheckModeDecision {
        CheckModeDecision { mode, warning: None }
    }
}

/// `_repo_registry_git` — 그 저장소 행들 가운데 처음 나오는 비지 않은 `git` 칸.
pub fn repo_registry_git(home: &Home, repo: &str) -> Result<Option<String>, EngineError> {
    Ok(areas_rows(home)?
        .iter()
        .filter(|row| row_get(row, "repo") == Some(repo))
        .find_map(|row| row_get(row, "git").filter(|git| !git.is_empty()).map(str::to_string)))
}

/// `local.conf` 한 키의 마지막 값(빈 마지막 값은 해제, `upstream show` 와 같은 규칙). 읽기 실패·막는 구표기 키는 엔진 오류다.
fn local_conf_value(home: &Home, key: &str) -> Result<Option<String>, EngineError> {
    Ok(local_config(home)?.into_iter().filter(|(name, _)| name == key).map(|(_, value)| value).next_back())
}

fn remote_identity(value: &str) -> Result<pm_core::slot_git_rules::RemoteIdentity, EngineError> {
    git_remote_identity(value).map_err(|text| EngineError::new(VALUE_ERROR, text))
}

/// `_protected_push_check_config` — 이 홈의 upstream 이 그 저장소 자신(같은 원격 정체, 또는 `work/<저장소>_<번호>` 슬롯)이면
/// release, 아니면 self-test. upstream·등록부 git 값을 얻지 못하면 self-test 와 경고. 경로 해소 실패는 입력 값을 실은 엔진 오류다.
pub fn protected_push_check_mode(ctx: &Ctx, repo: &str) -> Result<CheckModeDecision, EngineError> {
    let home = &ctx.home;
    let Some(upstream) = local_conf_value(home, UPSTREAM_PATH_KEY)?.filter(|value| !value.is_empty()) else {
        return Ok(CheckModeDecision { mode: CheckMode::SelfTest, warning: Some(downgrade_without_upstream(repo)) });
    };
    if classify_upstream(&upstream) == UpstreamKind::Url {
        let Some(registry_git) = repo_registry_git(home, repo)? else {
            return Ok(CheckModeDecision { mode: CheckMode::SelfTest, warning: Some(downgrade_without_registry_git(repo)) });
        };
        let same = remote_identity(&upstream)? == remote_identity(&registry_git)?;
        return Ok(CheckModeDecision::quiet(if same { CheckMode::Release } else { CheckMode::SelfTest }));
    }
    let unresolvable = |kind: &str, detail: &str| EngineError::new(RUNTIME_ERROR, upstream_path_unresolvable(&upstream, kind, detail));
    let expanded = match expanded_user_path(ctx.env, &upstream) {
        Ok(path) => path,
        Err(UserPathError::NoHome) => return Err(unresolvable(RUNTIME_ERROR, NO_HOME_TEXT)),
        Err(UserPathError::MissingUserHome { first, home: user_home }) => {
            return Err(unresolvable(
                RUNTIME_ERROR,
                &format!("`{first}` 사용자 홈을 해소하지 못했다(없는 사용자 또는 홈 부재): {user_home}"),
            ))
        }
        Err(UserPathError::Engine(error)) => return Err(unresolvable(&error.kind, &error.detail)),
    };
    let joined = if expanded.is_absolute() { expanded } else { home.root.join(expanded) };
    let candidate = resolve_lenient(&joined).map_err(|error| unresolvable(&error.kind, &error.detail))?;
    let work_root = resolve_lenient(&work_dir(home))?;
    Ok(CheckModeDecision::quiet(if is_release_slot(&work_root, &candidate, repo) { CheckMode::Release } else { CheckMode::SelfTest }))
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_facade.py` 의 `protected_push_check_config` 여덟(옮김), `install_protected_hook_check_resolution_error_is_fail_soft`
    //! (바꿔 옮김: push 때 엔진 오류, 입력 이름이 글에 남음), `test_repo_protection_package.py::test_registry_first_match_and_first_nonempty_are_distinct`.
    use super::*;
    use crate::board_git::testhome::captured;
    use crate::env::Env;
    use crate::git::{GitError, GitOutput, GitRunner};
    use crate::paths::home_at;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use crate::tempdir::TempDir;
    use std::path::Path;
    use std::time::Duration;

    struct NoGit;
    impl GitRunner for NoGit {
        fn run(&self, _: &Path, args: &[&str], _: &[(&str, &str)], _: Option<Duration>) -> Result<GitOutput, GitError> {
            panic!("검사 방식 계산은 git 을 부르지 않는다: {args:?}")
        }
    }

    struct Kit {
        dir: TempDir,
        home: Home,
    }

    impl Kit {
        fn new(areas_rows: &[&str]) -> Kit {
            let dir = TempDir::new();
            let root = dir.path().join("홈");
            std::fs::create_dir_all(root.join(".project_manager").join(".local")).unwrap();
            std::fs::create_dir_all(root.join("work").join("code_3")).unwrap();
            let mut areas = String::from("# Area Registry\n\n| repo | prefix | git | owner | protected |\n|---|---|---|---|---|\n");
            for row in areas_rows {
                areas.push_str(row);
                areas.push('\n');
            }
            std::fs::write(root.join(".project_manager").join("areas.md"), areas).unwrap();
            let root = resolve_lenient(&root).unwrap();
            let home = home_at(&root, None, None).unwrap();
            Kit { dir, home }
        }

        fn conf(&self, text: &str) {
            std::fs::write(&self.home.local_conf, text).unwrap();
        }

        fn mode(&self, repo: &str) -> Result<CheckModeDecision, EngineError> {
            let env = Env::from_pairs([("HOME", self.dir.path().to_str().unwrap())]);
            let (out, _stderr) = captured();
            let ctx = Ctx { home: self.home.clone(), cwd: &self.home.root, env: &env, git: &NoGit, out: &out, clock: &FIXED_CLOCK };
            protected_push_check_mode(&ctx, repo)
        }
    }

    const FRAMEWORK_ROW: &str = "| code | | https://github.com/example/code.git | o | |";

    #[test]
    fn keeps_framework_self_repo_release_check() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        kit.conf("upstream.path=work/code_3\n");
        assert_eq!(kit.mode("code").unwrap(), CheckModeDecision::quiet(CheckMode::Release));
        kit.conf(&format!("upstream.path={}\n", kit.home.root.join("work").join("code_3").display()));
        assert_eq!(kit.mode("code").unwrap().mode, CheckMode::Release);
    }

    #[test]
    fn routes_adopter_to_self_test() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        kit.conf("upstream.path=../elsewhere\n");
        assert_eq!(kit.mode("code").unwrap(), CheckModeDecision::quiet(CheckMode::SelfTest));
        kit.conf("upstream.path=work/code_3\n");
        assert_eq!(kit.mode("other").unwrap().mode, CheckMode::SelfTest, "다른 저장소의 슬롯 이름");
        kit.conf("upstream.path=work/sub/code_3\n");
        assert_eq!(kit.mode("code").unwrap().mode, CheckMode::SelfTest, "work 바로 아래가 아님");
    }

    #[test]
    fn url_identity_keeps_framework_release() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        kit.conf("upstream.path=https://github.com/example/code\n");
        assert_eq!(kit.mode("code").unwrap(), CheckModeDecision::quiet(CheckMode::Release));
        kit.conf("upstream.path=https://github.com/example/other.git\n");
        assert_eq!(kit.mode("code").unwrap().mode, CheckMode::SelfTest);
    }

    #[test]
    fn file_transport_collision_is_adopter_self_test() {
        let kit = Kit::new(&["| code | | /srv/code.git | o | |"]);
        kit.conf("upstream.path=file:///srv/code.git\n");
        assert_eq!(kit.mode("code").unwrap().mode, CheckMode::SelfTest, "file:// 주소와 등록부 경로는 같은 원격 정체가 아니다");
    }

    #[test]
    fn scp_without_user_keeps_framework_release() {
        let kit = Kit::new(&["| code | | ssh://github.com/example/code.git | o | |"]);
        kit.conf("upstream.path=github.com:example/code.git\n");
        assert_eq!(kit.mode("code").unwrap().mode, CheckMode::Release);
    }

    #[test]
    fn missing_upstream_downgrades_to_self_test() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        let decision = kit.mode("code").unwrap();
        assert_eq!(decision.mode, CheckMode::SelfTest);
        assert_eq!(decision.warning.as_deref(), Some(downgrade_without_upstream("code").as_str()));
        assert!(decision.warning.unwrap().starts_with("⚠ 보호 push 통과 조건 수준 낮춤(code): local.conf upstream.path"));
    }

    #[test]
    fn url_without_registry_git_downgrades_to_self_test() {
        let kit = Kit::new(&["| code | | | o | |"]);
        kit.conf("upstream.path=https://github.com/example/code.git\n");
        let decision = kit.mode("code").unwrap();
        assert_eq!(decision.mode, CheckMode::SelfTest);
        assert_eq!(decision.warning.as_deref(), Some(downgrade_without_registry_git("code").as_str()));
    }

    #[test]
    fn trailing_empty_upstream_downgrades_like_upstream_show() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        kit.conf("upstream.path=work/code_3\nupstream.path=\n");
        let decision = kit.mode("code").unwrap();
        assert_eq!(decision.mode, CheckMode::SelfTest);
        assert!(decision.warning.is_some());
        kit.conf("upstream.path=\nupstream.path=work/code_3\n");
        assert_eq!(kit.mode("code").unwrap(), CheckModeDecision::quiet(CheckMode::Release), "마지막 값이 이긴다");
    }

    #[test]
    fn check_resolution_error_is_an_engine_error_naming_the_input() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        kit.conf("upstream.path=~nosuchuser-r706/code_3\n");
        let error = kit.mode("code").unwrap_err();
        assert_eq!(error.kind, "RuntimeError");
        assert!(error.detail.starts_with("upstream 경로 해소 실패(~nosuchuser-r706/code_3) — RuntimeError: "), "{error:?}");
        #[cfg(unix)]
        {
            let loop_root = kit.home.root.join("고리");
            std::os::unix::fs::symlink(&loop_root, &loop_root).unwrap();
            kit.conf("upstream.path=고리/x\n");
            let error = kit.mode("code").unwrap_err();
            assert!(error.detail.starts_with("upstream 경로 해소 실패(고리/x) — RuntimeError: Symlink loop"), "{error:?}");
        }
    }

    #[test]
    fn registry_first_match_and_first_nonempty_are_distinct() {
        let kit = Kit::new(&["| code | | | o | |", "| other | | https://x/other | o | |", "| code | | https://x/second | o | |", "| code | | https://x/third | o | |"]);
        assert_eq!(repo_registry_git(&kit.home, "code").unwrap().as_deref(), Some("https://x/second"));
        assert_eq!(repo_registry_git(&kit.home, "none").unwrap(), None);
    }

    #[test]
    fn unreadable_local_conf_is_an_engine_error_not_a_downgrade() {
        let kit = Kit::new(&[FRAMEWORK_ROW]);
        std::fs::create_dir_all(&kit.home.local_conf).unwrap();
        assert!(kit.mode("code").is_err());
    }
}

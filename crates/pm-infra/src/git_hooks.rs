//! git 훅 파일의 설치·상태·다시 쓰기와 훅 환경 (Python `infra/protected_hooks.py` 의 설치·`protected_hook_wired`,
//! `infra/pre_push_hook.py` 의 `install_pre_push_hook`·`_hooks_dir_resolution`·`pm_hook_to_rewrite`, `app/repo_protection.py` 의
//! 설치 보고, `app/update_adapters.py` 의 `reinstall_protected_hooks`, `app/bootstrap_slots.py` 의 `_reconcile_protected_sidecar`).
//!
//! 훅 파일은 판정을 담지 않는 세 줄 sh 파일이다(사용자 결정 U4 B 가정, 바이트는 `git_hook_rules::hook_file_bytes`). 일치는 바이트와
//! 실행 비트(Unix)로만 본다. 보호 훅 설치는 훅 폴더의 파일 둘을 쓴 뒤 bare `core.hooksPath` 를 잇는다. sidecar 는 쓰지 않는다(U6 의
//! K7 가정). 쓰는 곳은 훅 폴더와 bare 설정 한 줄뿐이다(회사 저장소·원격은 바꾸지 않는다). 실패는 엔진 오류로 올린다.

use crate::ctx::Ctx;
use crate::env::Env;
use crate::fs::{is_absent, is_dir, is_file, read_bytes, write_hook_atomic, FsError};
use crate::git::called_process_error;
use crate::out::Out;
use crate::paths::{bare_repo_path, display, path_from_text, repo_hooks_dir, resolve_lenient, sh_path_text};
use crate::pc_install::{pc_places_of, INSTALL_PURPOSE};
use crate::stores::areas_rows;
use pm_core::areas_rules::registered_repos;
use pm_core::exit::{EngineError, PmError};
use pm_core::git_hook_rules::{
    home_hook_foreign_kept, home_hook_no_own_git_dir, home_hook_outside, hook_file_bytes, is_home_hook, protected_hooks_installed,
    reconcile_notice, refuse_env_list, reinstall_no_bare, reinstall_planned, HookFile, ReconcileCause,
};
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_strip;
use std::path::{Path, PathBuf};

/// 보호 훅 파일 이름.
const PRE_PUSH: &str = "pre-push";
const PRE_COMMIT: &str = "pre-commit";
/// `core.hooksPath` 설정 키.
const HOOKS_PATH_KEY: &str = "core.hooksPath";
/// `git config --get` 의 "키 없음".
const CONFIG_KEY_ABSENT: i32 = 1;
/// PM 홈 자기 `.git`.
const OWN_GIT_DIR: &str = ".git";
/// git 이 훅 환경에 넣지만 `--local-env-vars` 목록에 없는 격리 변수.
const QUARANTINE_VAR: &str = "GIT_QUARANTINE_PATH";
/// 위로 올라가지 않게 하는 git 변수.
const CEILING_VAR: &str = "GIT_CEILING_DIRECTORIES";
/// 실행 비트(Unix `mode & 0o111`).
#[cfg(unix)]
const EXEC_BITS: u32 = 0o111;

/// 설치가 쓰는 훅 파일 하나 — 경로와 바이트(둘 다 실행 파일).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookArtifact {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// 저장소 하나의 보호 훅 폴더 `<홈 .local>/repo-hooks/<저장소>`.
pub fn protected_hook_dir(home: &Home, repo: &str) -> PathBuf {
    repo_hooks_dir(home).join(repo)
}

/// 훅 본문이 부르는 실행 파일 — 이 PC 의 설치본(절대 경로). 자리를 정하지 못하면 `[중단]` 거절.
pub fn installed_pm(env: &Env) -> Result<PathBuf, PmError> {
    Ok(pc_places_of(env, INSTALL_PURPOSE)?.install)
}

/// 설치·일치 판정이 함께 보는 훅 파일 둘(pre-push, pre-commit 차례). 본문은 설치본 `pm` 의 절대 경로를 부른다. 경로가 UTF-8 이 아니면
/// 엔진 오류다.
pub fn protected_hook_artifacts(home: &Home, repo: &str, pm: &Path) -> Result<[HookArtifact; 2], EngineError> {
    let pm = sh_path_text(pm)?;
    let root = sh_path_text(&home.root)?;
    let dir = protected_hook_dir(home, repo);
    Ok([
        HookArtifact { path: dir.join(PRE_PUSH), bytes: hook_file_bytes(HookFile::ProtectedPrePush, &pm, &root, repo) },
        HookArtifact { path: dir.join(PRE_COMMIT), bytes: hook_file_bytes(HookFile::ProtectedPreCommit, &pm, &root, repo) },
    ])
}

/// PM 홈 pre-push 훅의 지금 바이트(설치본 `pm` 을 부른다).
fn home_hook_bytes(home: &Home, pm: &Path) -> Result<Vec<u8>, EngineError> {
    Ok(hook_file_bytes(HookFile::HomePrePush, &sh_path_text(pm)?, &sh_path_text(&home.root)?, ""))
}

fn fs_error(error: FsError) -> EngineError {
    error.into()
}

/// bare `--git-dir` 로 묶은 git(감싼 저장소 설정으로 올라가지 않는다).
fn bare_git(ctx: &Ctx, bare: &Path, args: &[&str]) -> Result<crate::git::GitOutput, EngineError> {
    let bare_text = display(bare);
    let mut argv = vec!["--git-dir", bare_text.as_str()];
    argv.extend_from_slice(args);
    Ok(ctx.git.run_fresh(bare, &argv, &[], None)?)
}

fn bare_argv(bare: &Path, args: &[&str]) -> Vec<String> {
    let mut argv = vec!["--git-dir".to_string(), display(bare)];
    argv.extend(args.iter().map(|arg| arg.to_string()));
    argv
}

/// 보호 훅 설치 — bare 가 폴더가 아니면 엔진 오류. 훅 폴더를 만들고 pre-push·pre-commit 을 차례로 쓴 뒤 bare `core.hooksPath` 를 훅
/// 폴더(풀린 절대 경로)로 잇는다. 연결이 파일 뒤라 첫 설치 중 반쯤 쓴 훅이 돌지 않는다.
pub fn install_protected_hooks(ctx: &Ctx, repo: &str) -> Result<(), PmError> {
    let bare = bare_repo_path(&ctx.home, repo);
    if !is_dir(&bare).map_err(fs_error)? {
        return Err(EngineError::new("FileNotFoundError", format!("보호 훅을 이을 bare 저장소가 없다: {}", display(&bare))).into());
    }
    let artifacts = protected_hook_artifacts(&ctx.home, repo, &installed_pm(ctx.env)?)?;
    let dir = protected_hook_dir(&ctx.home, repo);
    std::fs::create_dir_all(&dir).map_err(|error| fs_error(FsError::io(error, &dir)))?;
    for artifact in &artifacts {
        write_hook_atomic(&artifact.path, &artifact.bytes).map_err(fs_error)?;
    }
    let hooks_text = display(&resolve_lenient(&dir)?);
    let args = ["config", HOOKS_PATH_KEY, hooks_text.as_str()];
    let output = bare_git(ctx, &bare, &args)?;
    if output.code != 0 {
        let argv = bare_argv(&bare, &args);
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        return Err(called_process_error(&bare, &argv, &output).into());
    }
    Ok(())
}

/// 설치와 성공 줄(표준 출력 `✓ 보호 브랜치 pre-push + pre-commit 훅 <동작>: <저장소>.`). 실패는 엔진 오류로 올라간다.
pub fn install_protected_hooks_reporting(ctx: &Ctx, repo: &str, action: &str) -> Result<(), PmError> {
    install_protected_hooks(ctx, repo)?;
    ctx.out.line(&protected_hooks_installed(action, repo));
    Ok(())
}

/// 보호 훅 상태(7.2절).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedHookState {
    /// 훅 파일 둘 다 없다.
    Absent,
    /// 하나만 있거나 바이트가 다르거나 실행 비트가 없다.
    Different,
    /// 파일은 같은데 bare `core.hooksPath` 가 이 폴더를 가리키지 않는다.
    Unwired,
    /// 파일은 같은데 bare 가 없어 연결을 볼 수 없다.
    CurrentWiringUnknown,
    Current,
}

/// 훅 파일 둘의 일치.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Files {
    Absent,
    Different,
    Same,
}

/// bare 연결.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wiring {
    Unknown,
    Unwired,
    Current,
}

/// 없으면 None, 그 밖의 읽기 오류는 엔진 오류.
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, EngineError> {
    match read_bytes(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<bool, EngineError> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = std::fs::metadata(path).map_err(|error| fs_error(FsError::io(error, path)))?;
    Ok(metadata.permissions().mode() & EXEC_BITS != 0)
}

/// Windows 는 실행 비트를 보지 않는다(Git for Windows 는 훅을 sh 로 돌리고 실행 비트를 요구하지 않는다).
#[cfg(not(unix))]
fn executable(_path: &Path) -> Result<bool, EngineError> {
    Ok(true)
}

fn hook_files(home: &Home, repo: &str, pm: &Path) -> Result<Files, EngineError> {
    let artifacts = protected_hook_artifacts(home, repo, pm)?;
    let mut present = 0;
    let mut same = true;
    for artifact in &artifacts {
        match read_optional(&artifact.path)? {
            None => same = false,
            Some(bytes) => {
                present += 1;
                same &= bytes == artifact.bytes && executable(&artifact.path)?;
            }
        }
    }
    Ok(match (present, same) {
        (0, _) => Files::Absent,
        (_, true) => Files::Same,
        _ => Files::Different,
    })
}

fn hook_wiring(ctx: &Ctx, repo: &str) -> Result<Wiring, EngineError> {
    let bare = bare_repo_path(&ctx.home, repo);
    if !is_dir(&bare).map_err(fs_error)? {
        return Ok(Wiring::Unknown);
    }
    let args = ["config", "--get", HOOKS_PATH_KEY];
    let output = bare_git(ctx, &bare, &args)?;
    let value = match output.code {
        0 => py_strip(&output.stdout).to_string(),
        CONFIG_KEY_ABSENT => return Ok(Wiring::Unwired),
        _ => {
            let argv = bare_argv(&bare, &args);
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            return Err(called_process_error(&bare, &argv, &output));
        }
    };
    let configured = Path::new(&value);
    // 설치는 절대 경로를 쓴다. 빈 값·상대 값은 이 폴더를 가리키는 연결이 아니다.
    if value.is_empty() || !configured.is_absolute() {
        return Ok(Wiring::Unwired);
    }
    let same = resolve_lenient(configured)? == resolve_lenient(&protected_hook_dir(&ctx.home, repo))?;
    Ok(if same { Wiring::Current } else { Wiring::Unwired })
}

/// 보호 훅 상태 — 파일 둘을 바이트로 읽고(없음 밖의 읽기 오류는 엔진 오류), 같을 때만 bare 연결을 본다.
pub fn protected_hook_state(ctx: &Ctx, repo: &str) -> Result<ProtectedHookState, PmError> {
    Ok(match hook_files(&ctx.home, repo, &installed_pm(ctx.env)?)? {
        Files::Absent => ProtectedHookState::Absent,
        Files::Different => ProtectedHookState::Different,
        Files::Same => match hook_wiring(ctx, repo)? {
            Wiring::Unknown => ProtectedHookState::CurrentWiringUnknown,
            Wiring::Unwired => ProtectedHookState::Unwired,
            Wiring::Current => ProtectedHookState::Current,
        },
    })
}

/// 갱신의 다시 설치 결과(등록 저장소 이름 순).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reinstall {
    pub targets: Vec<String>,
    pub in_sync: Vec<String>,
    pub drifted: Vec<String>,
    pub no_bare: Vec<String>,
}

/// 등록 저장소 전부의 보호 훅 일치 확인과 다시 설치(`write` 면). bare 없음은 `no_bare`, `Current` 는 `in_sync`, 그 밖(`Absent` 포함 —
/// 지워진 훅 폴더를 되살린다)은 `drifted`. 설치 실패는 엔진 오류다.
pub fn reinstall_protected_hooks(ctx: &Ctx, write: bool) -> Result<Reinstall, PmError> {
    let mut result = Reinstall::default();
    for repo in registered_repos(&areas_rows(&ctx.home)?) {
        if !is_dir(&bare_repo_path(&ctx.home, &repo)).map_err(fs_error)? {
            result.no_bare.push(repo);
            continue;
        }
        result.targets.push(repo.clone());
        if protected_hook_state(ctx, &repo)? == ProtectedHookState::Current {
            result.in_sync.push(repo);
            continue;
        }
        if write {
            install_protected_hooks_reporting(ctx, &repo, "(재)설치")?;
        }
        result.drifted.push(repo);
    }
    Ok(result)
}

/// 다시 설치 결과 요약 — 등록 저장소가 없거나 모두 일치하면 조용하다. dry-run 의 예정 줄과 bare 없음 줄(표준 출력).
pub fn print_reinstall_finding(out: &Out, result: &Reinstall, dry_run: bool) {
    if dry_run && !result.drifted.is_empty() {
        out.line(&reinstall_planned(&result.drifted));
    }
    if !result.no_bare.is_empty() {
        out.line(&reinstall_no_bare(&result.no_bare));
    }
}

/// 부트스트랩 맞추기 — 훅 파일이 없으면 아무것도 하지 않는다(설치는 `repo add`·`worktree add` 몫). 파일이 다르거나 연결이 끊겼으면
/// 다시 설치하고 알림(표준 오류)을 낸 뒤 true. 설치 실패는 엔진 오류로 올린다.
pub fn reconcile_protected_hooks(ctx: &Ctx, repo: &str) -> Result<bool, PmError> {
    let files = hook_files(&ctx.home, repo, &installed_pm(ctx.env)?)?;
    if files == Files::Absent {
        return Ok(false);
    }
    let unwired = hook_wiring(ctx, repo)? == Wiring::Unwired;
    let cause = match (files == Files::Different, unwired) {
        (false, false) => return Ok(false),
        (true, false) => ReconcileCause::HookFiles,
        (false, true) => ReconcileCause::Wiring,
        (true, true) => ReconcileCause::Both,
    };
    install_protected_hooks(ctx, repo)?;
    ctx.out.err_line(&reconcile_notice(repo, cause));
    Ok(true)
}

/// PM 홈 pre-push 훅 자리.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeHookPlace {
    /// git 이 답한 훅 폴더(자기 `.git` 안).
    Hooks(PathBuf),
    /// 자기 `.git` 이 폴더가 아니다(git 0회).
    NoOwnGitDir(PathBuf),
    /// 풀린 훅 폴더가 자기 `.git` 밖이다(풀린 두 경로).
    Outside { hooks: PathBuf, own: PathBuf },
}

/// 대소문자를 가리지 않는 OS(Windows)의 경로 비교 글.
fn comparable(path: &Path) -> String {
    let text = display(path);
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn is_within(inner: &Path, outer: &Path) -> bool {
    let (inner, outer) = (comparable(inner), comparable(outer));
    let inner = Path::new(&inner);
    inner.starts_with(Path::new(&outer))
}

/// PM 홈 pre-push 훅 자리 — 자기 `.git` 이 폴더가 아니면 git 0회. `GIT_CEILING_DIRECTORIES=<홈의 부모>` 로
/// `git rev-parse --git-path hooks` 를 묻고(종료 코드가 0 이 아니면 엔진 오류) 상대 답은 홈 뿌리에 붙인다. 링크를 푼 경로가 자기
/// `.git` 밖이면 `Outside`.
pub fn home_hook_place(ctx: &Ctx) -> Result<HomeHookPlace, EngineError> {
    let root = &ctx.home.root;
    let own = root.join(OWN_GIT_DIR);
    if !is_dir(&own).map_err(fs_error)? {
        return Ok(HomeHookPlace::NoOwnGitDir(own));
    }
    let parent = root.parent().map(display).unwrap_or_default();
    let args = ["rev-parse", "--git-path", "hooks"];
    let output = ctx.git.run_fresh(root, &args, &[(CEILING_VAR, parent.as_str())], None)?;
    if output.code != 0 {
        return Err(called_process_error(root, &args, &output));
    }
    let answer = path_from_text(py_strip(&output.stdout));
    let hooks = if answer.is_absolute() { answer } else { root.join(answer) };
    let (hooks_resolved, own_resolved) = (resolve_lenient(&hooks)?, resolve_lenient(&own)?);
    if !is_within(&hooks_resolved, &own_resolved) {
        return Ok(HomeHookPlace::Outside { hooks: hooks_resolved, own: own_resolved });
    }
    Ok(HomeHookPlace::Hooks(hooks))
}

/// PM 홈 pre-push 훅 설치(`board init`·다시 쓰기). 자기 `.git` 없음·밖 자리·서명 없는 남의 훅은 생략 줄(표준 오류) 뒤 false. 읽기
/// 오류는 엔진 오류. 쓰면 true.
pub fn install_home_hook(ctx: &Ctx) -> Result<bool, PmError> {
    let dir = match home_hook_place(ctx)? {
        HomeHookPlace::NoOwnGitDir(own) => {
            ctx.out.err_line(&home_hook_no_own_git_dir(&display(&own)));
            return Ok(false);
        }
        HomeHookPlace::Outside { hooks, own } => {
            ctx.out.err_line(&home_hook_outside(&display(&hooks), &display(&own)));
            return Ok(false);
        }
        HomeHookPlace::Hooks(dir) => dir,
    };
    let hook = dir.join(PRE_PUSH);
    if is_file(&hook).map_err(fs_error)? && !is_home_hook(&read_bytes(&hook).map_err(fs_error)?) {
        ctx.out.err_line(&home_hook_foreign_kept(&display(&hook)));
        return Ok(false);
    }
    std::fs::create_dir_all(&dir).map_err(|error| fs_error(FsError::io(error, &dir)))?;
    write_hook_atomic(&hook, &home_hook_bytes(&ctx.home, &installed_pm(ctx.env)?)?).map_err(fs_error)?;
    Ok(true)
}

/// 다시 쓸 PM 홈 훅인가 — 자리가 자기 `.git` 안이고 `pre-push` 가 있고 서명이 있고 바이트가 지금 내용과 다를 때만 true.
pub fn home_hook_needs_rewrite(ctx: &Ctx) -> Result<bool, PmError> {
    let HomeHookPlace::Hooks(dir) = home_hook_place(ctx)? else { return Ok(false) };
    let hook = dir.join(PRE_PUSH);
    if !is_file(&hook).map_err(fs_error)? {
        return Ok(false);
    }
    let bytes = read_bytes(&hook).map_err(fs_error)?;
    Ok(is_home_hook(&bytes) && bytes != home_hook_bytes(&ctx.home, &installed_pm(ctx.env)?)?)
}

/// 깨끗한 Env — `git rev-parse --local-env-vars`(프로세스 현재 폴더)의 이름과 `GIT_QUARANTINE_PATH` 를 뺀 표. 종료 코드가 0 이 아니거나
/// 빈 목록이면 E1 거절, git 을 띄우지 못하면 엔진 오류다(대체 목록은 두지 않는다).
pub fn hook_env(ctx: &Ctx) -> Result<Env, PmError> {
    let output = ctx.git.run_fresh(ctx.cwd, &["rev-parse", "--local-env-vars"], &[], None).map_err(EngineError::from)?;
    let mut names: Vec<String> = output.stdout.lines().map(py_strip).filter(|name| !name.is_empty()).map(str::to_string).collect();
    if output.code != 0 || names.is_empty() {
        return Err(PmError::Reject(refuse_env_list(output.code)));
    }
    names.push(QUARANTINE_VAR.to_string());
    Ok(ctx.env.without(&names))
}

#[cfg(test)]
mod tests {
    //! 대응표(구현 라운드)의 hooks 대상. 실제 git 은 임시 폴더의 저장소에서만 돈다.
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, Memory, PlainDir};
    use crate::git::scripted::{ok, Intercept, ScriptedGit};
    use crate::git::{CachingGit, GitError, GitRunner, RealGit};
    use crate::out::{Encoding, Sink};
    use crate::paths::home_at;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use std::time::Duration;

    /// 시험 홈 — `<임시>/홈`(PM 홈 표지·areas.md), `.repos/code.git`(실제 bare), 자기 `.git`(git init).
    struct Kit {
        dir: PlainDir,
        env: Env,
        home: Home,
        out: Out,
        stdout: Memory,
        stderr: Memory,
    }

    impl Kit {
        fn new() -> Kit {
            let dir = PlainDir::new();
            let env = hermetic_env(dir.path());
            let root = dir.path().join("홈");
            std::fs::create_dir_all(root.join(".project_manager").join(".local")).unwrap();
            std::fs::create_dir_all(root.join(".repos")).unwrap();
            std::fs::write(root.join(".project_manager").join("install.json"), "{}").unwrap();
            std::fs::write(
                root.join(".project_manager").join("areas.md"),
                "# Area Registry\n\n| repo | prefix | git | owner | protected |\n|---|---|---|---|---|\n| code | | x | o | |\n| zeta | | x | o | |\n",
            )
            .unwrap();
            let root = resolve_lenient(&root).unwrap();
            sh(&env, &root, &["init", "--bare", "--quiet", ".repos/code.git"]);
            let home = home_at(&root, None, None).unwrap();
            let (stdout, stderr) = (Memory::default(), Memory::default());
            let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
            let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(stderr.clone())));
            Kit { dir, env, home, out, stdout, stderr }
        }

        fn with<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
            let real = RealGit::new(&self.env).unwrap();
            let git = CachingGit::new(&real);
            body(&Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git: &git, out: &self.out, clock: &FIXED_CLOCK })
        }

        fn with_git<T>(&self, git: &dyn GitRunner, body: impl FnOnce(&Ctx) -> T) -> T {
            body(&Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git, out: &self.out, clock: &FIXED_CLOCK })
        }

        fn bare(&self) -> PathBuf {
            bare_repo_path(&self.home, "code")
        }

        fn hooks_path(&self) -> Option<String> {
            let output = RealGit::new(&self.env)
                .unwrap()
                .run(&self.bare(), &["--git-dir", &display(&self.bare()), "config", "--get", HOOKS_PATH_KEY], &[], None)
                .unwrap();
            (output.code == 0).then(|| py_strip(&output.stdout).to_string())
        }

        fn install(&self) {
            self.with(|ctx| install_protected_hooks(ctx, "code")).unwrap();
        }

        fn state(&self) -> ProtectedHookState {
            self.with(|ctx| protected_hook_state(ctx, "code")).unwrap()
        }

        fn hook(&self, name: &str) -> PathBuf {
            protected_hook_dir(&self.home, "code").join(name)
        }

        fn own_git(&self) {
            sh(&self.env, &self.home.root, &["init", "--quiet"]);
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    // ── 설치 ──

    /// 옮김 `test_installed_files_match_artifact_spec`, `test_installed_artifact_contents_and_modes_match_spec`,
    /// `test_hook_artifact_bytes_and_paths_match`, 바꿔 옮김 `test_install_protected_hook_writes_hook_sidecar_and_sets_hookspath`
    /// (sidecar 없음).
    #[test]
    fn install_writes_two_short_hooks_and_wires_hookspath() {
        let kit = Kit::new();
        kit.install();
        let dir = protected_hook_dir(&kit.home, "code");
        let mut names = crate::fs::listed_names(&dir).unwrap();
        names.sort();
        assert_eq!(names, ["pre-commit", "pre-push"], "sidecar 를 쓰지 않는다");
        let installed = installed_pm(&kit.env).unwrap();
        let artifacts = protected_hook_artifacts(&kit.home, "code", &installed).unwrap();
        // 훅 본문은 sh(Windows 는 Git for Windows 의 sh)가 읽으므로 Windows 는 구분자를 `/` 로 적는다.
        let sh_text = |path: &Path| if cfg!(windows) { display(path).replace('\\', "/") } else { display(path) };
        let root = sh_text(&kit.home.root);
        // 본문은 이 PC 의 설치본(격리 홈 아래)을 부르고 홈의 `.project_manager/bin` 을 부르지 않는다.
        assert_eq!(installed, pc_places_of(&kit.env, INSTALL_PURPOSE).unwrap().install);
        assert!(!installed.starts_with(&kit.home.root));
        let pm = sh_text(&installed);
        assert_eq!(
            String::from_utf8(artifacts[0].bytes.clone()).unwrap(),
            format!(
                "#!/bin/sh\n# pm 보호 브랜치 pre-push 훅 (pm 이 쓴 파일. 고치지 말 것)\nexec '{pm}' --home '{root}' hook git pre-push --repo 'code'\n"
            )
        );
        for artifact in &artifacts {
            assert!(!String::from_utf8_lossy(&artifact.bytes).contains(".project_manager/bin"));
            assert_eq!(std::fs::read(&artifact.path).unwrap(), artifact.bytes);
            #[cfg(unix)]
            assert_eq!(mode(&artifact.path), 0o755);
        }
        assert_eq!(artifacts[0].path, dir.join("pre-push"));
        assert_eq!(artifacts[1].path, dir.join("pre-commit"));
        assert_eq!(kit.hooks_path().as_deref(), Some(display(&resolve_lenient(&dir).unwrap()).as_str()));
        assert_eq!(kit.state(), ProtectedHookState::Current);
    }

    /// 옮김 `test_install_protected_hook_no_company_repo_mutation`, `test_hook_wiring_does_not_climb_to_an_enclosing_repo`.
    /// bare 설정 한 줄 밖은 바꾸지 않고, bare 자리가 저장소가 아니면 감싼 저장소(홈)의 설정으로 올라가지 않고 실패한다.
    #[test]
    fn install_touches_only_the_hook_folder_and_one_bare_config_line() {
        let kit = Kit::new();
        kit.own_git();
        let before_config = std::fs::read_to_string(kit.bare().join("config")).unwrap();
        let before_home = std::fs::read_to_string(kit.home.root.join(".git").join("config")).unwrap();
        kit.install();
        let after_config = std::fs::read_to_string(kit.bare().join("config")).unwrap();
        let added: Vec<&str> = after_config.lines().filter(|line| !before_config.lines().any(|old| old == *line)).collect();
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(added[0].trim_start().starts_with("hooksPath = "), "{added:?}");
        assert_eq!(std::fs::read_to_string(kit.home.root.join(".git").join("config")).unwrap(), before_home);
        // bare 자리가 저장소가 아닌 폴더 — 감싼 홈 저장소로 올라가지 않는다.
        std::fs::create_dir_all(kit.home.root.join(".repos").join("plain.git")).unwrap();
        let error = kit.with(|ctx| install_protected_hooks(ctx, "plain")).unwrap_err();
        assert!(matches!(error, PmError::Engine(ref e) if e.kind == "CalledProcessError"), "{error:?}");
        assert_eq!(std::fs::read_to_string(kit.home.root.join(".git").join("config")).unwrap(), before_home);
    }

    /// 바꿔 옮김 `test_install_protected_hook_bare_absent_is_noop`(엔진 오류, 쓴 파일·git 0), `test_install_protected_hook_helper_fail_soft_on_exception`
    /// (설치 오류는 올라감), `test_install_reporting_funnel_success_and_failure`.
    #[test]
    fn install_without_bare_is_an_engine_error_with_no_files_and_no_git() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        let error = kit.with_git(&git, |ctx| install_protected_hooks_reporting(ctx, "zeta", "설치")).unwrap_err();
        assert!(matches!(error, PmError::Engine(ref e) if e.kind == "FileNotFoundError" && e.detail.contains(".repos")), "{error:?}");
        assert!(!repo_hooks_dir(&kit.home).exists());
        assert!(git.calls.borrow().is_empty());
        assert_eq!(kit.stdout.text(), "");
        kit.with(|ctx| install_protected_hooks_reporting(ctx, "code", "(재)설치")).unwrap();
        assert_eq!(kit.stdout.text(), "✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n");
    }

    /// 바꿔 옮김 `test_install_protected_hook_config_failure_returns_false`(엔진 오류).
    #[test]
    fn hookspath_write_failure_is_an_engine_error_after_the_files() {
        let kit = Kit::new();
        let real = RealGit::new(&kit.env).unwrap();
        let git = Intercept::new(&real).on(&["--git-dir"], |_, _, args| {
            if args.contains(&"--get") {
                ok(1, "", "")
            } else {
                ok(255, "", "error: could not lock config file")
            }
        });
        let error = kit.with_git(&git, |ctx| install_protected_hooks(ctx, "code")).unwrap_err();
        let PmError::Engine(error) = error else { panic!("엔진 오류") };
        assert_eq!(error.kind, "CalledProcessError");
        assert_eq!(error.causes, ["error: could not lock config file"]);
        assert!(kit.hook("pre-push").exists(), "파일은 연결 앞에 쓴다");
        assert_eq!(kit.hooks_path(), None);
    }

    /// 바꿔 옮김 `test_install_protected_hook_atomically_replaces_every_hook_and_sidecar`, `test_install_protected_hook_idempotent_updates_sidecar`.
    /// 다시 설치는 새 파일(다른 inode)로 바꿔 끼우고, 결과 바이트는 같으며 임시 파일을 남기지 않는다.
    #[test]
    fn reinstall_replaces_files_atomically_and_is_idempotent() {
        let kit = Kit::new();
        kit.install();
        std::fs::write(kit.hook("pre-push"), "옛 본문").unwrap();
        #[cfg(unix)]
        let before = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(kit.hook("pre-commit")).unwrap().ino()
        };
        kit.install();
        kit.install();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_ne!(std::fs::metadata(kit.hook("pre-commit")).unwrap().ino(), before);
        }
        let artifacts = protected_hook_artifacts(&kit.home, "code", &installed_pm(&kit.env).unwrap()).unwrap();
        assert_eq!(std::fs::read(kit.hook("pre-push")).unwrap(), artifacts[0].bytes);
        // 실행 파일 경로가 다른 옛 본문(홈의 `bin/pm` 을 부르던 꼴)은 다른 파일이다 — 맞추기가 다시 쓴다.
        let old_pm = kit.home.root.join(".project_manager").join("bin").join("pm");
        let old = protected_hook_artifacts(&kit.home, "code", &old_pm).unwrap();
        std::fs::write(kit.hook("pre-push"), &old[0].bytes).unwrap();
        std::fs::write(kit.hook("pre-commit"), &old[1].bytes).unwrap();
        assert_eq!(kit.state(), ProtectedHookState::Different);
        assert!(kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
        assert_eq!(std::fs::read(kit.hook("pre-push")).unwrap(), artifacts[0].bytes);
        let mut names = crate::fs::listed_names(&protected_hook_dir(&kit.home, "code")).unwrap();
        names.sort();
        assert_eq!(names, ["pre-commit", "pre-push"]);
        assert_eq!(kit.state(), ProtectedHookState::Current);
    }

    // ── 상태 ──

    /// 옮김 `test_protected_hook_wired_true_when_hookspath_matches`, `test_protected_hook_wired_false_when_unset_or_foreign`,
    /// 바꿔 옮김 `test_protected_hook_wired_none_when_undeterminable`(bare 없음만 모름).
    #[test]
    fn wiring_is_current_unwired_or_unknown() {
        let kit = Kit::new();
        kit.install();
        assert_eq!(kit.state(), ProtectedHookState::Current);
        let bare = display(&kit.bare());
        let git = |args: &[&str]| sh(&kit.env, &kit.bare(), &[&["--git-dir", bare.as_str()][..], args].concat());
        git(&["config", HOOKS_PATH_KEY, "/somewhere/else"]);
        assert_eq!(kit.state(), ProtectedHookState::Unwired);
        git(&["config", HOOKS_PATH_KEY, "relative/hooks"]);
        assert_eq!(kit.state(), ProtectedHookState::Unwired);
        git(&["config", "--unset", HOOKS_PATH_KEY]);
        assert_eq!(kit.state(), ProtectedHookState::Unwired);
        crate::fs::force_rmtree(&kit.bare()).unwrap();
        assert_eq!(kit.state(), ProtectedHookState::CurrentWiringUnknown);
    }

    /// 새 시험 — 연결 조회의 그 밖 종료 코드(128)는 엔진 오류다(Python 은 None, D12 9-1 표 12번).
    #[test]
    fn wiring_query_failure_is_an_engine_error() {
        let kit = Kit::new();
        kit.install();
        let real = RealGit::new(&kit.env).unwrap();
        let git = Intercept::new(&real).on(&["--git-dir"], |_, _, _| ok(128, "", "fatal: bad config line 1"));
        let Err(PmError::Engine(error)) = kit.with_git(&git, |ctx| protected_hook_state(ctx, "code")) else { panic!("엔진 오류가 아니다") };
        assert_eq!(error.kind, "CalledProcessError");
    }

    /// 옮김 `test_reinstall_protected_hooks_missing_exec_bit_is_drift`(2 펼침의 Unix 몫), 새 시험(D6): CRLF 훅, 실행 비트만 빠진 훅,
    /// 한쪽만 있는 훅은 `Different` 다.
    #[test]
    fn crlf_hook_is_different() {
        let kit = Kit::new();
        kit.install();
        let bytes = std::fs::read(kit.hook("pre-push")).unwrap();
        let crlf = String::from_utf8(bytes.clone()).unwrap().replace('\n', "\r\n");
        std::fs::write(kit.hook("pre-push"), crlf).unwrap();
        assert_eq!(kit.state(), ProtectedHookState::Different);
        kit.install();
        #[cfg(unix)]
        {
            set_mode(&kit.hook("pre-commit"), 0o644);
            assert_eq!(kit.state(), ProtectedHookState::Different);
            kit.install();
            assert_eq!(mode(&kit.hook("pre-commit")), 0o755);
        }
        std::fs::remove_file(kit.hook("pre-commit")).unwrap();
        assert_eq!(kit.state(), ProtectedHookState::Different);
        std::fs::remove_file(kit.hook("pre-push")).unwrap();
        assert_eq!(kit.state(), ProtectedHookState::Absent);
    }

    /// 바꿔 옮김 `test_protected_hook_in_sync_never_raises_on_unreadable`(권한 없는 훅은 엔진 오류, D6),
    /// `test_reinstall_protected_hooks_unreadable_artifact_is_drift_not_unavailable`(UTF-8 아닌 훅 바이트는 다름).
    #[test]
    fn unreadable_hook_file_is_engine_error() {
        let kit = Kit::new();
        kit.install();
        std::fs::write(kit.hook("pre-push"), b"\xff\xfe not utf-8").unwrap();
        assert_eq!(kit.state(), ProtectedHookState::Different, "UTF-8 이 아닌 바이트는 다름");
        std::fs::remove_file(kit.hook("pre-push")).unwrap();
        std::fs::create_dir(kit.hook("pre-push")).unwrap();
        let Err(PmError::Engine(error)) = kit.with(|ctx| protected_hook_state(ctx, "code")) else { panic!("엔진 오류가 아니다") };
        // 폴더를 파일로 열면 Linux 는 `IsADirectoryError`, Windows 는 접근 거부(`PermissionError`)다.
        assert_eq!(error.kind, if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" });
    }

    // ── 갱신의 다시 설치 ──

    /// 옮김 `test_reinstall_protected_hooks_dry_run_writes_nothing`, `_bare_absent_is_not_failure`, `_skips_when_in_sync`,
    /// `_heals_wiped_hook_dir`, `_detects_stale_hook_body`, `test_drift_kinds_are_derived_from_install_artifact_spec`,
    /// 바꿔 옮김 `test_reinstall_protected_hooks_installs_both_hooks`(sidecar 없음).
    #[test]
    fn reinstall_reports_in_sync_drifted_and_no_bare() {
        let kit = Kit::new();
        let dry = kit.with(|ctx| reinstall_protected_hooks(ctx, false)).unwrap();
        assert_eq!(dry, Reinstall { targets: vec!["code".into()], in_sync: vec![], drifted: vec!["code".into()], no_bare: vec!["zeta".into()] });
        assert!(!repo_hooks_dir(&kit.home).exists(), "dry-run 은 쓰지 않는다");
        kit.with(|ctx| print_reinstall_finding(ctx.out, &dry, true));
        assert_eq!(
            kit.stdout.text(),
            "→ 보호 브랜치 훅 (재)설치 예정: code (설치된 훅이 현 엔진과 불일치·적용 안 함)\n\
             → 보호 훅 대상 아님(bare `.repos/<repo>.git` 부재): zeta — 미러를 만들면(`pm-config repo add <repo>`) 훅이 걸린다.\n"
        );
        let wrote = kit.with(|ctx| reinstall_protected_hooks(ctx, true)).unwrap();
        assert_eq!(wrote.drifted, ["code"]);
        assert!(kit.stdout.text().ends_with("✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n"));
        assert_eq!(kit.state(), ProtectedHookState::Current);
        let again = kit.with(|ctx| reinstall_protected_hooks(ctx, true)).unwrap();
        assert_eq!(again.in_sync, ["code"]);
        assert!(again.drifted.is_empty());
        // 지워진 훅 폴더를 되살리고, 바뀐 본문을 다시 쓴다.
        crate::fs::force_rmtree(&repo_hooks_dir(&kit.home)).unwrap();
        assert_eq!(kit.with(|ctx| reinstall_protected_hooks(ctx, true)).unwrap().drifted, ["code"]);
        std::fs::write(kit.hook("pre-commit"), "#!/bin/sh\nexit 0\n").unwrap();
        assert_eq!(kit.with(|ctx| reinstall_protected_hooks(ctx, true)).unwrap().drifted, ["code"]);
        assert_eq!(kit.state(), ProtectedHookState::Current);
    }

    /// 옮김 `test_reinstall_protected_hooks_no_registered_repos_is_quiet`.
    #[test]
    fn reinstall_without_registered_repos_is_quiet() {
        let kit = Kit::new();
        std::fs::write(
            kit.home.root.join(".project_manager").join("areas.md"),
            "# Area Registry\n\n| repo | prefix | git | owner | protected |\n|---|---|---|---|---|\n",
        )
        .unwrap();
        let result = kit.with(|ctx| reinstall_protected_hooks(ctx, true)).unwrap();
        assert_eq!(result, Reinstall::default());
        kit.with(|ctx| print_reinstall_finding(ctx.out, &result, true));
        assert_eq!(kit.stdout.text(), "");
    }

    // ── 부트스트랩 맞추기 ──

    /// 바꿔 옮김 `test_bootstrap_reconcile_skips_when_sidecar_absent`(훅 없음), `test_bootstrap_silent_when_content_and_wiring_both_ok`,
    /// `test_bootstrap_wiring_unknown_keeps_current_behaviour`, `test_bootstrap_reconciles_when_sidecar_fresh_but_unwired`,
    /// `test_bootstrap_reconciles_sidecar_on_drift`(훅 파일 다름).
    #[test]
    fn reconcile_reinstalls_only_on_difference_or_broken_wiring() {
        let kit = Kit::new();
        let git = ScriptedGit::new();
        assert!(!kit.with_git(&git, |ctx| reconcile_protected_hooks(ctx, "code")).unwrap(), "훅 없음은 조용하다");
        assert!(git.calls.borrow().is_empty());
        kit.install();
        assert!(!kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
        assert_eq!(kit.stderr.text(), "");
        let bare = display(&kit.bare());
        sh(&kit.env, &kit.bare(), &["--git-dir", &bare, "config", "--unset", HOOKS_PATH_KEY]);
        assert!(kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
        assert_eq!(kit.stderr.text(), "[알림·0단계] code 보호 훅의 bare core.hooksPath 등록이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.\n");
        std::fs::write(kit.hook("pre-push"), "x").unwrap();
        assert!(kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
        assert!(kit.stderr.text().ends_with("code 보호 훅의 훅 파일이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.\n"));
        std::fs::write(kit.hook("pre-push"), "x").unwrap();
        sh(&kit.env, &kit.bare(), &["--git-dir", &bare, "config", HOOKS_PATH_KEY, "/x"]);
        assert!(kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
        assert!(kit.stderr.text().ends_with("code 보호 훅의 훅 파일·bare core.hooksPath 등록이 지금 값과 달라 이 clone 의 훅을 다시 설치했습니다.\n"));
        assert_eq!(kit.state(), ProtectedHookState::Current);
        // bare 가 없으면 연결을 모른다 — 파일이 같으면 조용하다.
        crate::fs::force_rmtree(&kit.bare()).unwrap();
        assert!(!kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).unwrap());
    }

    /// 바꿔 옮김 `test_bootstrap_reconcile_failure_is_loud_and_not_reported_as_success`(엔진 오류, 성공 알림 없음).
    #[test]
    fn reconcile_failure_is_an_engine_error_without_a_success_notice() {
        let kit = Kit::new();
        kit.install();
        std::fs::write(kit.hook("pre-push"), "x").unwrap();
        crate::fs::force_rmtree(&kit.bare()).unwrap();
        assert!(kit.with(|ctx| reconcile_protected_hooks(ctx, "code")).is_err());
        assert_eq!(kit.stderr.text(), "");
    }

    // ── PM 홈 훅(G3) ──

    /// 옮김 `test_hook_installs_under_own_git_dir`, `test_pre_push_hook_idempotent`, 바꿔 옮김 `test_a_current_generation_hook_passes_untouched`.
    #[test]
    fn home_hook_installs_under_own_git_dir() {
        let kit = Kit::new();
        kit.own_git();
        assert!(kit.with(install_home_hook).unwrap());
        let hook = kit.home.root.join(".git").join("hooks").join("pre-push");
        let bytes = std::fs::read(&hook).unwrap();
        assert_eq!(bytes, home_hook_bytes(&kit.home, &installed_pm(&kit.env).unwrap()).unwrap());
        assert!(is_home_hook(&bytes));
        #[cfg(unix)]
        assert_eq!(mode(&hook), 0o755);
        assert!(kit.with(install_home_hook).unwrap());
        assert_eq!(std::fs::read(&hook).unwrap(), bytes);
        assert!(!kit.with(home_hook_needs_rewrite).unwrap(), "지금 내용과 같은 훅은 다시 쓰지 않는다");
        assert_eq!(kit.stderr.text(), "");
    }

    /// 옮김 `test_install_leaves_a_hook_without_the_pm_signature`, 새 시험(G3 다시 쓰기가 남의 훅·없는 훅·밖 자리를 건드리지 않음).
    #[test]
    fn home_hook_keeps_a_foreign_hook_and_rewrites_only_signed_ones() {
        let kit = Kit::new();
        kit.own_git();
        let hook = kit.home.root.join(".git").join("hooks").join("pre-push");
        assert!(!kit.with(home_hook_needs_rewrite).unwrap(), "없는 훅");
        std::fs::write(&hook, "#!/bin/sh\necho 남의 훅\n").unwrap();
        assert!(!kit.with(home_hook_needs_rewrite).unwrap());
        assert!(!kit.with(install_home_hook).unwrap());
        assert_eq!(std::fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho 남의 훅\n");
        assert_eq!(
            kit.stderr.text(),
            format!(
                "pre-push 훅: 설치 생략 — 이미 있는 pre-push 가 PM 훅이 아니라 그대로 둡니다({}). 이 상태로는 push 때 PM 의 회귀·lint 검사가 \
                 돌지 않습니다. 검사를 쓰려면 그 파일을 다른 곳으로 옮긴 뒤 pm-config init 을 다시 실행하십시오.\n",
                display(&hook)
            )
        );
        std::fs::write(&hook, b"#!/bin/sh\n# pm pre-push g\xb1\xff\n# pm pre-push gate rev 4\n").unwrap();
        assert!(kit.with(home_hook_needs_rewrite).unwrap(), "서명 있는 옛 본문(UTF-8 아님)");
        assert!(kit.with(install_home_hook).unwrap());
        assert!(!kit.with(home_hook_needs_rewrite).unwrap());
    }

    /// 옮김 `test_hook_refuses_parent_repo_hooks_dir`, 바꿔 옮김 `test_non_git_trees_are_left_alone`(자기 `.git` 없음, git 0회).
    #[test]
    fn home_hook_without_own_git_dir_asks_git_nothing() {
        let kit = Kit::new();
        sh(&kit.env, kit.dir.path(), &["init", "--quiet"]);
        let git = ScriptedGit::new();
        assert_eq!(kit.with_git(&git, home_hook_place).unwrap(), HomeHookPlace::NoOwnGitDir(kit.home.root.join(".git")));
        assert!(!kit.with_git(&git, install_home_hook).unwrap());
        assert!(!kit.with_git(&git, home_hook_needs_rewrite).unwrap());
        assert!(git.calls.borrow().is_empty());
        assert!(!kit.dir.path().join(".git").join("hooks").join("pre-push").exists(), "감싼 저장소의 훅 폴더에 쓰지 않는다");
        assert_eq!(
            kit.stderr.text(),
            format!("pre-push 훅: 설치 생략 — 자기 `.git` 디렉터리가 없습니다 ({}) · 훅은 자기 저장소의 `.git/hooks` 에만 씁니다.\n", display(&kit.home.root.join(".git")))
        );
    }

    /// 옮김 `test_hook_refuses_hooks_path_outside_own_git`, `test_hook_installs_when_hooks_path_points_inside_own_git`.
    #[test]
    fn home_hook_follows_hooks_path_only_inside_own_git() {
        let kit = Kit::new();
        kit.own_git();
        let outside = kit.dir.path().join("밖");
        sh(&kit.env, &kit.home.root, &["config", HOOKS_PATH_KEY, &display(&outside)]);
        assert!(matches!(kit.with(home_hook_place).unwrap(), HomeHookPlace::Outside { .. }));
        assert!(!kit.with(install_home_hook).unwrap());
        assert!(!outside.join("pre-push").exists());
        assert!(kit.stderr.text().starts_with("pre-push 훅: 설치 생략 — 해소된 훅 폴더가 자기 `.git` 밖입니다 (훅 폴더 "));
        let inside = kit.home.root.join(".git").join("my-hooks");
        sh(&kit.env, &kit.home.root, &["config", HOOKS_PATH_KEY, &display(&inside)]);
        assert!(kit.with(install_home_hook).unwrap());
        assert!(inside.join("pre-push").is_file());
        sh(&kit.env, &kit.home.root, &["config", HOOKS_PATH_KEY, ".git/rel-hooks"]);
        assert!(kit.with(install_home_hook).unwrap());
        assert!(kit.home.root.join(".git").join("rel-hooks").join("pre-push").is_file(), "상대 답은 홈 뿌리에 붙인다");
    }

    /// 바꿔 옮김 `test_an_unanswerable_git_hooks_query_is_loud_instead_of_silent`(엔진 오류로).
    /// Python `test_board_regression.py` 의 훅 자리 시험 여섯(`test_a_hooks_path_at_the_default_location_is_covered`,
    /// `test_a_hook_under_a_custom_hooks_path_is_covered`, `test_a_global_hooks_path_is_covered_by_the_authoritative_resolution`,
    /// `test_a_current_hook_under_a_global_hooks_path_passes`, `test_a_leftover_hook_under_a_global_hooks_path_does_not_block`,
    /// `test_a_stale_hook_outside_own_git_names_what_the_user_does`)을 바꿔 옮김 — Rust 판은 옛 훅을 막는 대신 서명 있는 옛 훅을 다시
    /// 쓴다. 자리는 git 의 답(`rev-parse --git-path hooks`)이라 저장소 설정·전역 설정 어느 선언이든 따른다. 자기 `.git` 안이면 그 자리의
    /// 옛 훅을 다시 쓰고 다시 쓴 뒤에는 할 일이 없다. 밖(저장소 안 다른 폴더, 전역 회사 폴더)이면 쓰지 않고 그 까닭을 말하며, git 이
    /// 부르지 않는 `.git/hooks` 의 남은 파일도 건드리지 않는다.
    #[test]
    fn home_hook_place_follows_every_hooks_path_declaration() {
        const OLD_SIGNED: &str = "#!/bin/sh\n# pm pre-push gate rev 1\n";
        const OUTSIDE_NOTICE: &str = "pre-push 훅: 설치 생략 — 해소된 훅 폴더가 자기 `.git` 밖입니다 (훅 폴더 ";
        // 기본 자리를 가리키는 저장소 선언.
        let kit = Kit::new();
        kit.own_git();
        sh(&kit.env, &kit.home.root, &["config", HOOKS_PATH_KEY, ".git/hooks"]);
        let default_hook = kit.home.root.join(".git").join("hooks").join("pre-push");
        std::fs::write(&default_hook, OLD_SIGNED).unwrap();
        assert!(kit.with(home_hook_needs_rewrite).unwrap());
        assert!(kit.with(install_home_hook).unwrap());
        assert!(!kit.with(home_hook_needs_rewrite).unwrap() && std::fs::read_to_string(&default_hook).unwrap() != OLD_SIGNED);
        // 저장소 안 다른 폴더(`.githooks`)는 자기 `.git` 밖이다.
        let kit = Kit::new();
        kit.own_git();
        let custom = kit.home.root.join(".githooks");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("pre-push"), OLD_SIGNED).unwrap();
        sh(&kit.env, &kit.home.root, &["config", HOOKS_PATH_KEY, ".githooks"]);
        assert!(matches!(kit.with(home_hook_place).unwrap(), HomeHookPlace::Outside { .. }));
        assert!(!kit.with(install_home_hook).unwrap());
        assert_eq!(std::fs::read_to_string(custom.join("pre-push")).unwrap(), OLD_SIGNED);
        assert!(kit.stderr.text().starts_with(OUTSIDE_NOTICE), "{}", kit.stderr.text());
        // 전역 선언만 있는 회사 훅 폴더(저장소 설정에는 없다): 쓰지 않고, `.git/hooks` 의 남은 옛 훅도 그대로다.
        let kit = Kit::new();
        kit.own_git();
        let company = kit.dir.path().join("company-hooks");
        std::fs::create_dir_all(&company).unwrap();
        sh(&kit.env, &kit.home.root, &["config", "--global", HOOKS_PATH_KEY, &display(&company)]);
        let leftover = kit.home.root.join(".git").join("hooks").join("pre-push");
        std::fs::write(&leftover, OLD_SIGNED).unwrap();
        assert!(matches!(kit.with(home_hook_place).unwrap(), HomeHookPlace::Outside { .. }));
        assert!(!kit.with(install_home_hook).unwrap());
        assert!(!company.join("pre-push").exists());
        assert_eq!(std::fs::read_to_string(&leftover).unwrap(), OLD_SIGNED);
        assert!(kit.stderr.text().starts_with(OUTSIDE_NOTICE), "{}", kit.stderr.text());
        // 전역 선언이 자기 `.git` 안을 가리키면 git 의 답 그 자리에 쓰고, 지금 판 훅은 다시 쓸 일이 없다.
        let kit = Kit::new();
        kit.own_git();
        let inside = kit.home.root.join(".git").join("company-hooks");
        sh(&kit.env, &kit.home.root, &["config", "--global", HOOKS_PATH_KEY, &display(&inside)]);
        assert!(kit.with(install_home_hook).unwrap());
        assert!(inside.join("pre-push").is_file() && !kit.home.root.join(".git").join("hooks").join("pre-push").exists());
        assert!(!kit.with(home_hook_needs_rewrite).unwrap());
    }

    #[test]
    fn an_unanswerable_hooks_query_is_an_engine_error() {
        let kit = Kit::new();
        kit.own_git();
        let git = ScriptedGit::new().answer(&["rev-parse", "--git-path", "hooks"], || ok(128, "", "fatal: bad config line 3"));
        let error = kit.with_git(&git, home_hook_place).unwrap_err();
        assert_eq!(error.kind, "CalledProcessError");
        assert!(kit.with_git(&git, install_home_hook).is_err());
    }

    // ── 깨끗한 Env ──

    /// 바꿔 옮김 `test_generated_hook_derives_and_unsets_git_local_env_for_status_and_test`(5.6절), 새 시험: 목록 이름과
    /// `GIT_QUARANTINE_PATH` 가 빠지고 그 밖은 남는다. 조회 실패(rc 128·빈 출력)는 E1 거절, git 없음은 엔진 오류다(대체 목록 없음).
    #[test]
    fn hook_env_drops_the_local_env_vars_and_refuses_without_the_list() {
        let kit = Kit::new();
        let env = Env::from_pairs([("GIT_DIR", "/b"), ("GIT_INDEX_FILE", "/i"), ("GIT_QUARANTINE_PATH", "/q"), ("GIT_EDITOR", ":"), ("PATH", "/bin")]);
        let git = ScriptedGit::new().answer(&["rev-parse", "--local-env-vars"], || ok(0, "GIT_DIR\nGIT_INDEX_FILE\n", ""));
        let ctx = Ctx { home: kit.home.clone(), cwd: &kit.home.root, env: &env, git: &git, out: &kit.out, clock: &FIXED_CLOCK };
        let clean = hook_env(&ctx).unwrap();
        let names: Vec<String> = clean.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["GIT_EDITOR", "PATH"]);
        for (stdout, code) in [("", 0), ("GIT_DIR\n", 128)] {
            let git = ScriptedGit::new().answer(&["rev-parse", "--local-env-vars"], move || ok(code, stdout, ""));
            let ctx = Ctx { home: kit.home.clone(), cwd: &kit.home.root, env: &env, git: &git, out: &kit.out, clock: &FIXED_CLOCK };
            match hook_env(&ctx) {
                Err(PmError::Reject(text)) => assert_eq!(text, refuse_env_list(code)),
                other => panic!("E1 거절이어야 한다: {:?}", other.map(|_| ())),
            }
        }
        let git = ScriptedGit::new().answer(&["rev-parse", "--local-env-vars"], || Err(GitError::Missing));
        let ctx = Ctx { home: kit.home.clone(), cwd: &kit.home.root, env: &env, git: &git, out: &kit.out, clock: &FIXED_CLOCK };
        assert!(matches!(hook_env(&ctx), Err(PmError::Engine(_))));
        // 실제 git 의 목록에는 GIT_DIR·GIT_INDEX_FILE 이 있다.
        let real = RealGit::new(&kit.env).unwrap();
        let listed = real.run(&kit.home.root, &["rev-parse", "--local-env-vars"], &[], Some(Duration::from_secs(30))).unwrap();
        assert!(listed.stdout.lines().any(|line| line == "GIT_DIR") && listed.stdout.lines().any(|line| line == "GIT_INDEX_FILE"));
    }
}

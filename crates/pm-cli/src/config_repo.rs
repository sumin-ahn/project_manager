//! `pm config repo add|protected|list` — 저장소 등록·보호 목록·목록 (Python `cli/config_repo.py`, `app/repo_protection.py` 의
//! `_warn_missing_protected_branches`).
//!
//! bare 설정 git 의 0 아닌 종료는 엔진 오류다(설계 W1·W3·W4·W5, Python 은 경고 뒤 계속). `fetch origin` 실패만 U1 함수
//! `fetch_origin_or_warn` 이 경고로 바꾼다(PM 확인 P1). 보호 훅은 `repo add` 가 설치하고(R7-06, 설치 실패는 엔진 오류) `repo protected`
//! 쓰기는 훅을 다시 쓰지 않는다(보호 목록은 push 때 areas.md 에서 읽는다, U6 의 K7 가정).
//! git 은 명령을 부른 폴더에서 `-C <bare>` 로 부르고(상대 경로 주소가 Python 과 같은 자리로 풀린다) 시간 제한은 600초다.

use crate::record::record;
use crate::config_cli::{RepoAddArgs, FACADE_PROG};
use crate::config_cmd::{refuse, unhandled};
use pm_core::areas_rules::{
    registered_repos, row_get, validate_protected_tokens, validate_repo_name, AreasCellError, DEFAULT_PROTECTED, PROTECTED_DEFAULT_LITERAL,
    SYMREF_BRANCH_PREFIX,
};
use pm_core::delegate_rounds::TICKET_COPY_POOL_IGNORE_RULE;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::{hook_status_lines, HookStatusLine};
use pm_infra::areas_store::{append_row, areas_git_url, repo_protected as effective_protected, repo_protected_cell, set_cell, NewAreaRow};
use pm_infra::record_push::{Place, Planned};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{append_atomic, exclusive_file_lock, is_dir, is_file, read_text, FsError, DEFAULT_LOCK_MODE};
use pm_infra::git::{called_process_error, GitOutput, CLONE_GIT_TIMEOUT};
use pm_infra::install_files::{ensure_pool_dir_ignored, DestError};
use pm_infra::git_hooks::{install_protected_hooks_reporting, protected_hook_dir, protected_hook_state, ProtectedHookState};
use pm_infra::lease_store::{runtime_skill_entry, user_name};
use pm_infra::paths::{bare_repo_path, display, repos_dir};
use pm_infra::stores::areas_rows;
use pm_infra::worktree_git::{bare_missing_branches, is_valid_bare, received, SlotGit};
use pm_infra::worktree_pool::{fetch_origin_or_warn, FetchFallback};
use pm_pycompat::pyfmt::{py_repr_str, py_rstrip, py_splitlines, py_strip};
use pm_pycompat::width::{display_width, pad_display};
use std::path::Path;

const TICKET_COPY_EXCLUDE_COMMENT: &str = "# pm delegate ticket copy run-dir (engine-owned)";
/// git 이 쓰는 `*.lock` 과 겹치지 않는 제외 규칙 잠금 이름.
const EXCLUDE_LOCK_NAME: &str = "pm-exclude.lock";
const BARE_FETCH_REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";
/// `git ls-remote --exit-code <원본> HEAD` 가 일치 ref 없음(커밋 0개 원본)에 내는 종료 코드.
const LS_REMOTE_NO_MATCHING_REF: i32 = 2;
/// `git symbolic-ref -q HEAD` 의 분리 HEAD 종료 코드.
const SYMBOLIC_REF_DETACHED_RC: i32 = 1;
/// 받은 글 앞 몇 글자를 경고에 싣는가(Python `out.strip()[:200]`).
const EXCERPT_CHARS: usize = 200;
/// `repo list` 표 칸 — 머리 글은 areas.md 칸 이름 그대로.
pub(crate) const REPO_LIST_COLUMNS: [&str; 7] = ["repo", "prefix", "git", "base", "protected", "verify", "area_owner"];
/// 표 칸 사이.
const COLUMN_GAP: &str = "  ";

fn excerpt(output: &GitOutput) -> String {
    py_strip(&received(output)).chars().take(EXCERPT_CHARS).collect()
}

/// 명령을 부른 폴더에서 600초 제한으로 git 을 부른다.
fn run_git(ctx: &Ctx, args: &[&str]) -> Result<GitOutput, PmError> {
    Ok(ctx.git.run(ctx.cwd, args, &[], Some(CLONE_GIT_TIMEOUT)).map_err(EngineError::from)?)
}

/// 0 아닌 종료면 `CalledProcessError` 꼴 엔진 오류(설계 W1·W3·W4).
fn run_git_checked(ctx: &Ctx, args: &[&str]) -> Result<GitOutput, PmError> {
    let output = run_git(ctx, args)?;
    if output.code != 0 {
        return Err(called_process_error(ctx.cwd, args, &output).into());
    }
    Ok(output)
}

/// 경로의 OS 오류를 엔진 오류로.
fn io_error(error: std::io::Error, path: &Path) -> PmError {
    fs_error(FsError::Io { error, path: Some(display(path)), path2: None })
}

/// 경로에 무엇이 있는가(Python `Path.exists`, 링크는 따라간다). 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
pub(crate) fn exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(false),
        Err(error) => Err(io_error(error, path)),
    }
}

fn fs_error(error: FsError) -> PmError {
    PmError::Engine(error.into())
}

// ── bare 설정 ────────────────────────────────────────────────────────────

/// bare HEAD 가 가리키는 것(설계 7.3절).
enum BareHead {
    Branch(String),
    /// 브랜치가 아닌 ref.
    OtherRef,
    /// 분리 HEAD(`symbolic-ref -q` 종료 코드 1).
    Detached,
}

/// `git -C <bare> symbolic-ref -q HEAD` — 종료 코드 2 이상(git 실패)은 엔진 오류(설계 W5, Python 은 `-q` 없이 모든 실패를 분리
/// HEAD 와 같게 본다).
fn bare_head(ctx: &Ctx, bare: &str) -> Result<BareHead, PmError> {
    let args = ["-C", bare, "symbolic-ref", "-q", "HEAD"];
    let output = run_git(ctx, &args)?;
    match output.code {
        0 => Ok(match py_strip(&received(&output)).strip_prefix(SYMREF_BRANCH_PREFIX) {
            Some(branch) => BareHead::Branch(branch.to_string()),
            None => BareHead::OtherRef,
        }),
        SYMBOLIC_REF_DETACHED_RC => Ok(BareHead::Detached),
        _ => Err(called_process_error(ctx.cwd, &args, &output).into()),
    }
}

/// `_set_bare_fetch_refspec` — refspec 을 쓰고 `fetch origin`. refspec 쓰기 실패는 엔진 오류(W1), fetch 실패는 경고 뒤 계속(W2).
fn set_bare_fetch_refspec(ctx: &Ctx, bare: &Path) -> Result<(), PmError> {
    let bare_text = display(bare);
    run_git_checked(ctx, &["-C", &bare_text, "config", "remote.origin.fetch", BARE_FETCH_REFSPEC])?;
    let git = SlotGit { runner: ctx.git, cwd: bare.to_path_buf(), timeout: CLONE_GIT_TIMEOUT };
    if fetch_origin_or_warn(ctx, &git, FetchFallback::RepoAdd { bare }).map_err(unhandled)? {
        ctx.out.line("✓ bare fetch refspec 설정 + fetch origin — origin/* remote-tracking ref 채움.");
    }
    Ok(())
}

/// `_ensure_bare_branch_tracking` — 기본 브랜치에 origin 추적을 건다. 분리 HEAD 는 Python 과 같은 경고(상태), `rev-parse` 와
/// `config` 의 실패는 엔진 오류(W3·W4).
fn ensure_bare_branch_tracking(ctx: &Ctx, bare: &Path) -> Result<(), PmError> {
    let bare_text = display(bare);
    let branch = match bare_head(ctx, &bare_text)? {
        BareHead::Branch(branch) => branch,
        BareHead::OtherRef | BareHead::Detached => {
            let output = run_git_checked(ctx, &["-C", &bare_text, "rev-parse", "--abbrev-ref", "HEAD"])?;
            let branch = py_strip(&received(&output)).to_string();
            if branch.is_empty() || branch == "HEAD" {
                ctx.out.err_line(&format!(
                    "[경고] bare 기본 브랜치 해소 실패 (rc={}): {}\n  수동으로 `git -C {bare_text} config branch.<d>.remote origin` + `git -C \
                     {bare_text} config branch.<d>.merge refs/heads/<d>` 하라 (기본 브랜치 @{{upstream}} 해소).",
                    output.code,
                    excerpt(&output)
                ));
                return Ok(());
            }
            branch
        }
    };
    run_git_checked(ctx, &["-C", &bare_text, "config", &format!("branch.{branch}.remote"), "origin"])?;
    run_git_checked(ctx, &["-C", &bare_text, "config", &format!("branch.{branch}.merge"), &format!("refs/heads/{branch}")])?;
    ctx.out.line(&format!(
        "✓ bare 기본 브랜치 origin tracking 설정: branch.{branch}.remote=origin + merge=refs/heads/{branch} (슬롯 @{{upstream}} 해소)."
    ));
    Ok(())
}

/// `_ensure_bare_ticket_copy_exclude(bare)` — bare `info/exclude` 에 사본 루트 규칙을 멱등 설치한다. bare 폴더가 없으면 Python 과
/// 같은 경고와 거짓(상태). 잠금·읽기·덧붙이기의 OS 오류는 엔진 오류(설계 W6, Python 은 경고). 반환은 규칙이 설치된 상태인지.
pub(crate) fn ensure_bare_ticket_copy_exclude(ctx: &Ctx, bare: &Path) -> Result<bool, PmError> {
    let exclude = bare.join("info").join("exclude");
    if !is_dir(bare).map_err(fs_error)? {
        ctx.out.err_line(&format!(
            "[경고] 사본 루트 ignore 규칙을 설치하지 못했다 — bare 부재: {}. 이 풀의 슬롯에서 위임 라운드 준비(`ticket prepare`)가 \
             거부된다 — bare 복구 후 `{FACADE_PROG} repo add <repo>` 로 재설치하라 (멱등).",
            display(bare)
        ));
        return Ok(false);
    }
    let wrote = exclusive_file_lock(&exclude.with_file_name(EXCLUDE_LOCK_NAME), DEFAULT_LOCK_MODE, || {
        let existing = if is_file(&exclude).map_err(fs_error)? { read_text(&exclude).map_err(fs_error)? } else { String::new() };
        if py_splitlines(&existing, false).iter().any(|line| py_strip(line) == TICKET_COPY_POOL_IGNORE_RULE) {
            return Ok(false);
        }
        let lead = if existing.is_empty() || existing.ends_with('\n') { "" } else { "\n" };
        append_atomic(&exclude, &format!("{lead}{TICKET_COPY_EXCLUDE_COMMENT}\n{TICKET_COPY_POOL_IGNORE_RULE}\n")).map_err(fs_error)?;
        Ok(true)
    })?;
    if wrote {
        ctx.out.line(&format!("✓ 사본 루트 ignore 규칙 설치: {} (`{TICKET_COPY_POOL_IGNORE_RULE}`).", display(&exclude)));
    }
    Ok(true)
}

/// `_warn_missing_protected_branches` — bare 에 없는 보호 브랜치를 경고 한 줄로(거절 아님). bare 폴더가 없으면 빈 목록, bare 확인
/// git 의 실패는 엔진 오류(설계 W7, Python 은 경고 생략).
pub(crate) fn warn_missing_protected_branches(ctx: &Ctx, repo: &str, branches: &[String]) -> Result<Vec<String>, PmError> {
    let missing = bare_missing_branches(ctx, repo, branches).map_err(|error| unhandled(error.into()))?;
    if !missing.is_empty() {
        ctx.out.err_line(&format!(
            "[경고] `.repos/{repo}.git` 에 없는 브랜치를 보호목록에 넣었다: {} — 아직 없는 브랜치를 미리 보호하는 것은 정상이지만 오타가 \
             아닌지 확인하라(검증하지 않음·수정은 `{FACADE_PROG} repo protected {repo} <목록>`).",
            missing.join(", ")
        ));
    }
    Ok(missing)
}

// ── repo add ─────────────────────────────────────────────────────────────

/// `_resolve_clone_git_url` — bare 를 받을 주소. 못 정하면 안내를 쓰고 None.
fn resolve_clone_git_url(ctx: &Ctx, name: &str, cli_git: Option<&str>, already_registered: bool) -> Result<Option<String>, PmError> {
    let areas_url = if already_registered { areas_git_url(&ctx.home, name)? } else { None };
    if let Some(cli_git) = cli_git.filter(|git| !git.is_empty()) {
        if let Some(areas_url) = areas_url.filter(|url| already_registered && url != cli_git) {
            ctx.out.err_line(&format!(
                "[경고] `--git {cli_git}` 가 areas.md 등록 URL({areas_url}) 과 다르다 — 등록이 단일 진실이므로 areas URL 로 bare mirror 를 \
                 만든다(mirror origin 은 등록과 일치해야 한다). CLI URL 로 바꾸려면 areas.md 를 직접 수정하라."
            ));
            return Ok(Some(areas_url));
        }
        return Ok(Some(cli_git.to_string()));
    }
    if already_registered {
        if let Some(areas_url) = areas_url {
            ctx.out.line(&format!("✓ `--git` 미제공 — areas.md 등록 URL 로 hydrate: {areas_url} (2번째 사용자)."));
            return Ok(Some(areas_url));
        }
        refuse(
            ctx,
            &format!(
                "repo {} 는 areas.md 등록됐으나 `git` 칼럼이 비어 clone 원 URL 을 해소할 수 없다 — `--git <url>` 로 명시하라 (clone/등록 전혀 \
                 하지 않았다).",
                py_repr_str(name)
            ),
        );
        return Ok(None);
    }
    refuse(
        ctx,
        &format!(
            "`--git <url>` 필수 — repo {} 는 areas.md 미등록이라 clone 원 URL 을 areas 에서 해소할 수 없다(신규 repo 등록). multi-user \
             2번째 사용자 hydrate 라면 먼저 등록(areas.md)을 공유받아야 한다 (clone/등록 전혀 하지 않았다).",
            py_repr_str(name)
        ),
    );
    Ok(None)
}

/// 대소문자만 다른 이름이 등록돼 있으면 그 까닭.
fn case_conflict<'r>(registered: impl IntoIterator<Item = &'r String>, name: &str) -> Option<String> {
    let fold = name.to_lowercase();
    let conflict = registered.into_iter().find(|known| known.to_lowercase() == fold)?;
    Some(format!(
        "repo {} 은 이미 등록된 {} 과 대소문자만 다르다 (repo명·prefix 동일성은 case-insensitive). 등록된 case {} 를 그대로 쓰라",
        py_repr_str(name),
        py_repr_str(conflict),
        py_repr_str(conflict)
    ))
}

fn say_already_registered(ctx: &Ctx, args: &RepoAddArgs, protected_cell: &str) {
    let name = &args.name;
    ctx.out.line(&format!("✓ repo {} 이미 areas.md 등록됨 — 등록 건너뜀.", py_repr_str(name)));
    if let Some(protected) = &args.protected {
        ctx.out.err_line(&format!(
            "[경고] `--protected {}` 는 이미 등록된 repo 라 **반영되지 않았다** (등록 줄은 append-only·이 경로는 등록을 건너뛴다). 기존 \
             행의 보호목록을 바꾸려면: `{FACADE_PROG} repo protected {name} \"{protected_cell}\"`.",
            py_repr_str(protected)
        ));
    }
}

/// bare 가 없을 때 원본을 조회하고 받는다. 멈추면 그 종료(안내는 이미 썼다).
fn clone_bare(ctx: &Ctx, name: &str, git_url: &str, bare: &Path) -> Result<Option<Exit>, PmError> {
    let probe = run_git(ctx, &["ls-remote", "--exit-code", "--", git_url, "HEAD"])?;
    if probe.code == LS_REMOTE_NO_MATCHING_REF {
        return Ok(Some(refuse(
            ctx,
            &format!(
                "원본 {git_url} 에 커밋이 없다(또는 원본 HEAD 가 없는 브랜치를 가리킨다). 빈 bare 를 만들지 않는다. 원본 저장소에서 먼저 \
                 커밋하거나 원본 HEAD 를 있는 브랜치로 바꾼 뒤 같은 명령을 다시 실행하라 (clone/등록/훅 전혀 하지 않았다)."
            ),
        )));
    }
    if probe.code != 0 {
        return Ok(Some(refuse(
            ctx,
            &format!(
                "원본 {git_url} 을 조회하지 못했다 (git ls-remote rc={}): {}. 주소·네트워크·권한을 확인한 뒤 다시 실행하라 (clone/등록/훅 \
                 전혀 하지 않았다).",
                probe.code,
                py_strip(&received(&probe))
            ),
        )));
    }
    let pool = repos_dir(&ctx.home);
    std::fs::create_dir_all(&pool).map_err(|error| io_error(error, &pool))?;
    let bare_text = display(bare);
    let cloned = run_git(ctx, &["clone", "--bare", "--", git_url, &bare_text])?;
    if cloned.code != 0 {
        ctx.out.err_line(&format!(
            "[경고] `git clone --bare {git_url}` 실패 (rc={}):\n{}\n  네트워크/URL 확인 후 수동으로 `git clone --bare {git_url} {bare_text}` \
             하거나 재시도하라(등록은 clone 성공 후·멱등).",
            cloned.code,
            received(&cloned)
        ));
        return Ok(Some(Exit::Rejected));
    }
    ctx.out.line(&format!("✓ .repos/{name}.git bare clone 완료."));
    Ok(None)
}

/// `_resolve_base` — `--base` 가 없으면 bare 기본 브랜치(브랜치가 아니면 빈 글), 있으면 로컬 브랜치 확인(아니면 None).
fn resolve_base(ctx: &Ctx, base: Option<&str>, bare: &Path) -> Result<Option<String>, PmError> {
    let bare_text = display(bare);
    let Some(base) = base else {
        return Ok(Some(match bare_head(ctx, &bare_text)? {
            BareHead::Branch(branch) => branch,
            BareHead::OtherRef | BareHead::Detached => String::new(),
        }));
    };
    let probe = run_git(ctx, &["-C", &bare_text, "show-ref", "--verify", "--quiet", &format!("refs/heads/{base}")])?;
    Ok((probe.code == 0).then(|| base.to_string()))
}

/// `cmd_repo_add` — 설계 7.1절의 차례. 부작용(clone·등록) 앞의 검사 다섯, clone(없을 때), bare 설정, 등록.
pub(crate) fn repo_add(ctx: &Ctx, args: &RepoAddArgs) -> Result<Exit, PmError> {
    let name = args.name.as_str();
    if !validate_repo_name(name) {
        return Ok(refuse(
            ctx,
            &format!(
                "repo 이름 {} 형식 위반 — 허용: 영숫자로 시작, 이후 영숫자/`_`/`-` (정규식 `^[A-Za-z0-9][A-Za-z0-9_-]*$`). 경로분리자(`/`)·\
                 `.`·공백·leading `-`·빈 이름은 금지(폴더탈출·areas.md 줄 corruption 방지). clone/등록/훅 전혀 하지 않았다.",
                py_repr_str(name)
            ),
        ));
    }
    let mut protected_tokens = Vec::new();
    let mut protected_cell = String::new();
    if let Some(protected) = &args.protected {
        match validate_protected_tokens(protected) {
            Ok(tokens) => {
                protected_cell = tokens.join(",");
                protected_tokens = tokens;
            }
            Err(reason) => {
                return Ok(refuse(
                    ctx,
                    &format!(
                        "--protected {} 거부 — {reason} (clone/등록/훅 전혀 하지 않았다·부작용 0). 기본값(main/master/develop)이면 \
                         `--protected` 를 생략하라.",
                        py_repr_str(protected)
                    ),
                ))
            }
        }
    }
    let registered = registered_repos(&areas_rows(&ctx.home)?);
    let already_registered = registered.contains(name);
    if !already_registered {
        if let Some(reason) = case_conflict(&registered, name) {
            return Ok(refuse(ctx, &format!("{reason} (clone/등록/훅 전혀 하지 않았다·부작용 0).")));
        }
    }
    let owner = match args.owner.as_deref().filter(|owner| !owner.is_empty()) {
        Some(owner) => Some(owner.to_string()),
        None => user_name(&ctx.home, ctx.git, None)?,
    };
    let Some(owner) = owner else {
        return Ok(refuse(
            ctx,
            "등록 owner 미해소 — `identity.user` 도 git user.email 도 없다. `--owner <id>` 로 등록 식별자를 명시하거나 `local.conf` 에 \
             `identity.user=` 를 적어라 (clone/등록/훅 전혀 하지 않았다).",
        ));
    };
    let area_owner = match args.user.as_deref().filter(|user| !user.is_empty()) {
        Some(user) => Some(user.to_string()),
        None => user_name(&ctx.home, ctx.git, None)?,
    };
    let bare = bare_repo_path(&ctx.home, name);
    let bare_exists = exists(&bare)?;
    if bare_exists && !is_valid_bare(ctx.git, ctx.cwd, &bare, CLONE_GIT_TIMEOUT).map_err(|error| unhandled(error.into()))? {
        return Ok(refuse(
            ctx,
            &format!(
                "`.repos/{name}.git` 경로는 있으나 유효한 bare git repo 가 아니다 — 부분/깨진 bare (중단된 `git clone --bare` 잔존 가능성·\
                 하네스 타임아웃/Ctrl-C). 경로 존재만 보면 재사용으로 조용히 통과하지만 `git worktree add` 의 base 로 못 써 나중 날 git \
                 에러로 죽는다. 자동 삭제는 하지 않는다(사용자 데이터 오판 위험·삭제는 사용자 위임) — `.repos/{name}.git` 를 수동 삭제 후 \
                 `pm config repo add {name}`(--git 불요·areas 등록 URL 로 재hydrate·미등록이면 `--git <url>` 재제공)로 재생성하라 (부작용 \
                 0·clone/등록/훅 전혀 하지 않았다)."
            ),
        ));
    }
    let mut git_url = None;
    if !bare_exists || !already_registered {
        let Some(url) = resolve_clone_git_url(ctx, name, args.git.as_deref(), already_registered)? else { return Ok(Exit::Rejected) };
        git_url = Some(url);
    }
    if bare_exists {
        ctx.out.line(&format!("✓ .repos/{name}.git 이미 존재 — clone 건너뜀 (재사용)."));
    } else if let Some(stopped) = clone_bare(ctx, name, git_url.as_deref().expect("bare 가 없으면 주소를 정했다"), &bare)? {
        return Ok(stopped);
    }
    set_bare_fetch_refspec(ctx, &bare)?;
    ensure_bare_branch_tracking(ctx, &bare)?;
    ensure_bare_ticket_copy_exclude(ctx, &bare)?;
    let pool = repos_dir(&ctx.home);
    let pool_name = pool.file_name().expect("공용 저장소 폴더 이름").to_string_lossy().into_owned();
    match ensure_pool_dir_ignored(&ctx.home.root, &pool_name) {
        Ok(()) => {}
        Err(DestError::Unsafe(text)) => return Ok(refuse(ctx, &format!("repo {} 등록 실패: {text}", py_repr_str(name)))),
        Err(error) => return Err(EngineError::from(error).into()),
    }
    if already_registered {
        say_already_registered(ctx, args, &protected_cell);
        install_protected_hooks_reporting(ctx, name, "(재)설치")?;
        return Ok(Exit::Success);
    }
    let Some(base) = resolve_base(ctx, args.base.as_deref(), &bare)? else {
        let base = args.base.as_deref().unwrap_or_default();
        return Ok(refuse(
            ctx,
            &format!(
                "--base {} 가 `.repos/{name}.git` 에 없다 (`git -C {} show-ref --verify --quiet refs/heads/{base}` 실패). 브랜치명을 확인하거나 \
                 `--base` 를 생략(기본 브랜치 사용)하라.",
                py_repr_str(base),
                display(&bare)
            ),
        ));
    };
    let git_url = git_url.expect("미등록이면 주소를 정했다");
    let area_owner_cell = area_owner.clone().unwrap_or_default();
    let base_shown = if base.is_empty() { "(미해소 — worktree add 가 bare HEAD 사용)" } else { base.as_str() };
    let area_owner_shown = area_owner.as_deref().unwrap_or("(미상 — local.conf identity.user= / git user.email 미설정)");
    let protected_shown = if protected_cell.is_empty() { "(미지정 — main/master/develop 기본값)" } else { protected_cell.as_str() };
    let done = format!(
        "✓ areas.md 등록: {name} | git={git_url} | owner={owner} | base={base_shown} | protected={protected_shown} | area_owner={area_owner_shown}"
    );
    let row = NewAreaRow { repo: name, prefix: "", git: &git_url, owner: &owner, base: &base, protected: &protected_cell, area_owner: &area_owner_cell };
    let exit = record(ctx, Place::Board, &mut |ctx, edits| {
        // 원격이 앞서 다시 불렸으면 다른 PC 가 먼저 등록했을 수 있다.
        let registered = registered_repos(&areas_rows(&ctx.home)?);
        if registered.contains(name) {
            say_already_registered(ctx, args, &protected_cell);
            let theirs = areas_git_url(&ctx.home, name)?.unwrap_or_default();
            if theirs != git_url {
                ctx.out.err_line(&format!(
                    "[경고] 등록된 주소({theirs})가 받은 주소({git_url})와 다르다. 등록된 주소에서 다시 받으려면 `.repos/{name}.git` 를 지우고 `{FACADE_PROG} repo add {name}` 를 다시 부른다."
                ));
            }
            return Ok(Planned::Stop(Exit::Success));
        }
        if let Some(reason) = case_conflict(&registered, name) {
            return Ok(Planned::Stop(refuse(ctx, &format!("{reason}. 등록과 훅은 하지 않았다. 받은 `.repos/{name}.git` 은 남아 있다."))));
        }
        append_row(edits, &ctx.home, &row)?;
        Ok(Planned::Go { message: format!("repo add {name}"), done: done.clone() })
    })?;
    if exit != Exit::Success {
        return Ok(exit);
    }
    install_protected_hooks_reporting(ctx, name, "설치")?;
    warn_missing_protected_branches(ctx, name, &protected_tokens)?;
    Ok(Exit::Success)
}

// ── repo protected ───────────────────────────────────────────────────────

fn invalid_name(ctx: &Ctx, name: &str, tail: &str) -> Exit {
    refuse(
        ctx,
        &format!(
            "repo 이름 {} 형식 위반 — 허용: 영숫자로 시작, 이후 영숫자/`_`/`-` (정규식 `^[A-Za-z0-9][A-Za-z0-9_-]*$`). {tail}",
            py_repr_str(name)
        ),
    )
}

/// `_print_protected_status` — 실효값과 출처 두 줄, 셋째 줄은 이 clone 의 보호 훅 상태(R7-06 설계 7.6절, sidecar 줄 대신).
fn print_protected_status(ctx: &Ctx, name: &str) -> Result<Exit, PmError> {
    ctx.out.line(&format!("{name} · protected = {}", effective_protected(&ctx.home, name)?.join(", ")));
    let source = match repo_protected_cell(&ctx.home, name)? {
        None => "  출처: 미등록 repo (areas.md 에 그 행이 없음) — DEFAULT_PROTECTED 기본값으로 대체",
        Some(cell) if !py_strip(&cell).is_empty() => "  출처: 명시 (areas.md `protected` 칼럼)",
        Some(_) => "  출처: 기본값으로 대체 (areas.md `protected` 칼럼 비어 있음 — DEFAULT_PROTECTED)",
    };
    ctx.out.line(source);
    let state = match protected_hook_state(ctx, name)? {
        ProtectedHookState::Absent => HookStatusLine::Absent,
        ProtectedHookState::Different => HookStatusLine::Different,
        ProtectedHookState::Unwired => HookStatusLine::Unwired,
        ProtectedHookState::CurrentWiringUnknown => HookStatusLine::CurrentWiringUnknown,
        ProtectedHookState::Current => HookStatusLine::Current,
    };
    let folder = display(&protected_hook_dir(&ctx.home, name));
    for line in hook_status_lines(state, &folder, name, &runtime_skill_entry(ctx.env, "pm-bootstrap")) {
        ctx.out.line(&line);
    }
    Ok(Exit::Success)
}

/// `cmd_repo_protected` — 값이 없으면 보기, 있으면 등록부 칸 쓰기 → board 동기 → bare 에 없는 브랜치 경고.
pub(crate) fn repo_protected(ctx: &Ctx, name: &str, value: Option<&str>) -> Result<Exit, PmError> {
    if !validate_repo_name(name) {
        return Ok(invalid_name(ctx, name, "areas.md 는 전혀 건드리지 않았다."));
    }
    let Some(value) = value else { return print_protected_status(ctx, name) };
    let (tokens, new_cell) = if py_strip(value).to_lowercase() == PROTECTED_DEFAULT_LITERAL {
        (Vec::new(), String::new())
    } else {
        match validate_protected_tokens(value) {
            Ok(tokens) => {
                let cell = tokens.join(",");
                (tokens, cell)
            }
            Err(reason) => return Ok(refuse(ctx, &format!("보호목록 거부 (areas.md 미변경) — {reason}"))),
        }
    };
    let exit = record(ctx, Place::Board, &mut |ctx, edits| {
        let old_cell = match set_cell(edits, &ctx.home, name, "protected", &new_cell)? {
            Ok((old, _new)) => old,
            Err(AreasCellError::DuplicateRepo { count, .. }) => {
                return Ok(Planned::Stop(refuse(
                    ctx,
                    &format!(
                        "areas.md 에 repo {} 행이 {count}개 있다(중복) — 어느 행을 고쳐야 하는지 기계가 정할 수 없다(리졸버는 first-match). \
                         추측해서 한쪽만 고치지 않는다(areas.md 미변경·부작용 0). 한 행만 남기고 수동 정리한 뒤 다시 실행하라 (`pm board lint` \
                         의 `areas-duplicate-repo` 권고가 같은 상태를 늘 알린다).",
                        py_repr_str(name)
                    ),
                )))
            }
            Err(AreasCellError::RepoNotFound { .. }) => {
                return Ok(Planned::Stop(refuse(
                    ctx,
                    &format!(
                        "repo {} 이(가) areas.md 에 등록돼 있지 않다 — 보호목록 설정은 *기존* 행의 셀을 고칠 뿐 등록을 만들지 않는다. 먼저 \
                         등록하라: `{FACADE_PROG} repo add {name} --git <url> --protected \"{value}\"`.",
                        py_repr_str(name)
                    ),
                )))
            }
            Err(other) => return Err(EngineError::new(other.type_name(), other.to_string()).into()),
        };
        let old_shown = match py_strip(&old_cell) {
            "" => "(빈 값 — 기본값으로 대체)",
            old => old,
        };
        let new_shown = if new_cell.is_empty() { "(빈 값 — 기본값으로 대체: main/master/develop)" } else { new_cell.as_str() };
        Ok(Planned::Go { message: "repo protected".to_string(), done: format!("✓ areas.md `protected` 갱신: {name}  {old_shown} → {new_shown}") })
    })?;
    if exit != Exit::Success {
        return Ok(exit);
    }
    warn_missing_protected_branches(ctx, name, &tokens)?;
    Ok(Exit::Success)
}

// ── repo list ────────────────────────────────────────────────────────────

/// 칸 하나의 표시 값 — 빈 `protected` 는 기본값, 빈 `verify` 는 `(정하지 않음)`, 그 밖 빈 칸은 `-`.
fn list_cell(row: &[(String, String)], column: &str) -> String {
    let value = py_strip(row_get(row, column).unwrap_or_default());
    match (value, column) {
        ("", "protected") => format!("({} · 기본값)", DEFAULT_PROTECTED.join(",")),
        ("", "verify") => crate::config_verify::UNSET_LABEL.to_string(),
        ("", _) => "-".to_string(),
        (value, _) => value.to_string(),
    }
}

/// `cmd_repo_list` — 등록 저장소 표. 열 폭은 console 폭(넓은 글자 2칸, 결합 글자 0칸)이다.
pub(crate) fn repo_list(ctx: &Ctx) -> Result<Exit, PmError> {
    let rows = match areas_rows(&ctx.home) {
        Ok(rows) => rows,
        Err(error) => return Ok(refuse(ctx, &format!("areas.md 파싱 실패 — {}", error.detail))),
    };
    let mut rows: Vec<_> = rows.into_iter().filter(|row| !row_get(row, "repo").unwrap_or_default().is_empty()).collect();
    if rows.is_empty() {
        ctx.out.line(&format!("등록된 repo 없음 — `{FACADE_PROG} repo add <name> --git <url>` 로 등록하라."));
        return Ok(Exit::Success);
    }
    rows.sort_by(|a, b| row_get(a, "repo").cmp(&row_get(b, "repo")));
    let mut table: Vec<Vec<String>> = vec![REPO_LIST_COLUMNS.iter().map(|column| column.to_string()).collect()];
    table.extend(rows.iter().map(|row| REPO_LIST_COLUMNS.iter().map(|column| list_cell(row, column)).collect()));
    let widths: Vec<usize> =
        (0..REPO_LIST_COLUMNS.len()).map(|i| table.iter().map(|cells| display_width(&cells[i])).max().unwrap_or(0)).collect();
    for (index, cells) in table.iter().enumerate() {
        let padded: Vec<String> = cells.iter().zip(&widths).map(|(cell, width)| pad_display(cell, *width)).collect();
        ctx.out.line(py_rstrip(&padded.join(COLUMN_GAP)));
        if index == 0 {
            ctx.out.line(&widths.iter().map(|width| "-".repeat(*width)).collect::<Vec<_>>().join(COLUMN_GAP));
        }
    }
    ctx.out.line("");
    ctx.out.line(&format!("보호목록 조회/변경: `{FACADE_PROG} repo protected <repo> [<목록>|default]`"));
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_repo_add.py`·`test_pm_config_facade.py` 의 `repo add`·`repo list`, `test_protected_registry_channel.py`
    //! 의 옮김(설계 11.4절). 흐름은 임시 홈과 임시 폴더의 실제 원본 저장소(로컬 경로 주소), 실패 갈래는 대본 실행기다.
    use super::*;
    use crate::test_git::{failed, ok, RecordingGit, ScriptedGit, TestHome};
    use pm_infra::git::RealGit;

    const AREAS: &str = ".project_manager/board/areas.md";
    const CANONICAL_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n\
        |---|---|---|---|---|---|---|---|---|---|---|\n| service-a | PAY | git@x:a.git | command: pytest -q | alice | develop | main | alice |\n\
        | service-b | ACC | git@x:b.git | command: go test | bob | main |  | bob |\n";

    fn add_args(name: &str) -> RepoAddArgs {
        RepoAddArgs { name: name.into(), git: None, owner: None, user: None, base: None, protected: None }
    }

    /// (종료 코드 또는 엔진 오류 줄, 표준 출력, 표준 오류).
    fn outcome(home: &TestHome, result: Result<Exit, PmError>) -> (String, String, String) {
        let code = match result {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    /// 원본 저장소(`code-remote`, 브랜치 main·develop·feat-x)를 둔 홈.
    struct Fixture {
        home: TestHome,
        remote: String,
    }

    impl Fixture {
        fn new() -> Fixture {
            let home = TestHome::new();
            let remote = home.root.join("code-remote");
            std::fs::create_dir_all(&remote).unwrap();
            home.git(&remote, &["init", "-q"]);
            home.git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            std::fs::write(remote.join("a.txt"), "a\n").unwrap();
            home.git(&remote, &["add", "-A"]);
            home.git(&remote, &["commit", "-q", "-m", "first"]);
            home.git(&remote, &["branch", "develop"]);
            home.git(&remote, &["branch", "feat-x"]);
            Fixture { remote: display(&remote), home }
        }

        fn run(&self, args: &RepoAddArgs) -> (String, String, String) {
            let real = RealGit::new(&self.home.env).unwrap();
            outcome(&self.home, repo_add(&self.home.ctx(&real), args))
        }

        fn add(&self, name: &str) -> (String, String, String) {
            self.run(&RepoAddArgs { git: Some(self.remote.clone()), ..add_args(name) })
        }

        fn bare(&self, name: &str) -> std::path::PathBuf {
            bare_repo_path(&self.home.home, name)
        }

        fn areas(&self) -> String {
            std::fs::read_to_string(self.home.path(AREAS)).unwrap_or_default()
        }
    }

    // ── repo list ──

    /// `test_repo_list_renders_registry_columns`, `test_repo_list_marks_empty_protected_as_default`,
    /// `test_repo_list_aligns_columns_by_display_width`(전체 바이트로 고정), `test_repo_list_empty_registry_guides_to_repo_add`.
    #[test]
    fn repo_list_renders_columns_by_display_width() {
        let home = TestHome::new();
        let git = ScriptedGit::new();
        assert_eq!(repo_list(&home.ctx(&git)).unwrap(), Exit::Success);
        assert_eq!(home.take().0, "등록된 repo 없음 — `pm config repo add <name> --git <url>` 로 등록하라.\n");
        home.write(
            AREAS,
            "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n\
             | bb | Q | g |  | o | main | main | ascii |\n| aa | P | g | command: make check | o | develop |  | 한글이름 |\n|  | X | g |  | o |  |  |  |\n",
        );
        assert_eq!(repo_list(&home.ctx(&git)).unwrap(), Exit::Success);
        assert_eq!(
            home.take().0,
            "repo  prefix  git  base     protected                       verify               area_owner\n\
             ----  ------  ---  -------  ------------------------------  -------------------  ----------\n\
             aa    P       g    develop  (main,master,develop · 기본값)  command: make check  한글이름\n\
             bb    Q       g    main     main                            (정하지 않음)        ascii\n\
             \n보호목록 조회/변경: `pm config repo protected <repo> [<목록>|default]`\n"
        );
        assert!(git.argvs().is_empty(), "repo list 는 git 을 부르지 않는다");
        std::fs::write(home.path(AREAS), b"\xff\xfe").unwrap();
        assert_eq!(repo_list(&home.ctx(&git)).unwrap(), Exit::Rejected);
        assert!(home.take().1.starts_with("[중단] areas.md 파싱 실패 — "));
    }

    // ── repo protected ──

    /// 바꿔 옮김 `test_protected_get_empty_column_surfaces_default_fallback`(앞 두 줄, 셋째 줄은 R7-06 의 훅 줄 `(미설치)`),
    /// `test_protected_get_unregistered_repo_says_so`, `test_protected_get_writes_nothing`, `test_protected_bad_repo_name_rejected`.
    #[test]
    fn protected_view_shows_effective_value_and_source() {
        let home = TestHome::new();
        home.write(AREAS, CANONICAL_AREAS);
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        // 셋째 줄(R7-06 설계 7.6절): 훅 파일이 없는 clone 은 `(미설치)` 와 설치 안내. git 은 부르지 않는다.
        let absent = |name: &str| {
            format!(
                "  훅: {} → (미설치) ⚠ 이 clone 엔 보호 훅이 아직 없다\n    → 설치:  pm config repo add {name}  (멱등·bare 존재 전제)\n",
                display(&home.home.local_dir.join("repo-hooks").join(name))
            )
        };
        for (name, expected) in [
            ("service-b", "service-b · protected = main, master, develop\n  출처: 기본값으로 대체 (areas.md `protected` 칼럼 비어 있음 — DEFAULT_PROTECTED)\n"),
            ("service-a", "service-a · protected = main\n  출처: 명시 (areas.md `protected` 칼럼)\n"),
            ("nope", "nope · protected = main, master, develop\n  출처: 미등록 repo (areas.md 에 그 행이 없음) — DEFAULT_PROTECTED 기본값으로 대체\n"),
        ] {
            assert_eq!(repo_protected(&ctx, name, None).unwrap(), Exit::Success);
            assert_eq!(home.take(), (format!("{expected}{}", absent(name)), String::new()), "{name}");
        }
        assert_eq!(repo_protected(&ctx, "../evil", Some("main")).unwrap(), Exit::Rejected);
        assert!(home.take().1.contains("형식 위반") && home.read(AREAS) == CANONICAL_AREAS);
        assert!(git.argvs().is_empty() && !home.path(".project_manager/.local/repo-hooks").exists());
    }

    /// `test_protected_set_bad_value_rejected_before_write`(5), `test_protected_set_empty_value_guides_to_default`,
    /// `test_protected_set_unregistered_repo_fail_loud`, `test_protected_set_duplicate_rows_fail_loud_no_sidecar`,
    /// `test_protected_set_on_a_narrow_header_stops_without_writing` — 거절은 등록부를 바꾸지 않는다. 좁은 머리는 엔진 오류.
    #[test]
    fn protected_set_refusals_write_nothing() {
        let home = TestHome::new();
        home.write(AREAS, CANONICAL_AREAS);
        let git = ScriptedGit::over_real(&home.env);
        let ctx = home.ctx(&git);
        for bad in ["", "  ", "main,", ",main", "main,,develop", "ma in", "a|b"] {
            assert_eq!(repo_protected(&ctx, "service-a", Some(bad)).unwrap(), Exit::Rejected, "{bad:?}");
            assert!(home.take().1.starts_with("[중단] 보호목록 거부 (areas.md 미변경) — "), "{bad:?}");
        }
        assert_eq!(repo_protected(&ctx, "nope", Some("main")).unwrap(), Exit::Rejected);
        assert!(home.take().1.contains("repo 'nope' 이(가) areas.md 에 등록돼 있지 않다"));
        home.write(AREAS, &format!("{CANONICAL_AREAS}| service-a | X | g | | o | main | | o |\n"));
        let duplicated = home.read(AREAS);
        assert_eq!(repo_protected(&ctx, "service-a", Some("main")).unwrap(), Exit::Rejected);
        assert!(home.take().1.contains("행이 2개 있다(중복)"));
        assert_eq!(home.read(AREAS), duplicated);
        let narrow = "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| service-a | PAY | g | command: pytest -q | alice |\n";
        home.write(AREAS, narrow);
        match repo_protected(&ctx, "service-a", Some("main,release")) {
            Err(PmError::Engine(error)) => assert_eq!(error.kind, "AreasHeaderNotCanonical"),
            other => panic!("{other:?}"),
        }
        assert_eq!(home.read(AREAS), narrow);
        assert!(!git.argvs().iter().any(|argv| argv.iter().any(|a| a == "commit-tree")));
    }

    /// `test_protected_set_triggers_board_git_sync`, 바꿔 옮김 `test_protected_set_default_literal_clears_column`,
    /// `test_protected_set_is_idempotent`, `test_protected_set_warns_on_branch_absent_from_bare`,
    /// `test_protected_set_no_warning_when_all_branches_exist`, `test_repo_add_and_protected_set_share_one_warning_funnel` — 쓰기는 커밋
    /// 하나, bare 에 없는 브랜치는 그 뒤 경고 한 줄. 보호 훅을 다시 쓰지 않는다(R7-06 D2, `repo_protected_write_leaves_hooks_alone`).
    #[test]
    fn protected_set_writes_syncs_and_warns() {
        /// 보호 훅 폴더의 (이름, 바이트, 수정 시각).
        fn hook_files(f: &Fixture) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
            let dir = f.home.path(".project_manager/.local/repo-hooks/svc");
            let mut files: Vec<_> = std::fs::read_dir(&dir)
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
        let f = Fixture::new();
        assert_eq!(f.add("svc").0, "0");
        f.home.init_board_git();
        let hooks_before = hook_files(&f);
        assert_eq!(hooks_before.len(), 2);
        let real = RealGit::new(&f.home.env).unwrap();
        let run = |value: &str| {
            let git = RecordingGit::new(&real);
            let result = outcome(&f.home, repo_protected(&f.home.ctx(&git), "svc", Some(value)));
            let commits = git.argvs().iter().filter(|argv| argv.iter().any(|arg| arg == "commit-tree")).count();
            (result, commits)
        };
        let ((code, out, err), commits) = run("main, release");
        assert_eq!((code.as_str(), commits), ("0", 1));
        assert_eq!(out, "✓ areas.md `protected` 갱신: svc  (빈 값 — 기본값으로 대체) → main,release (원격이 없어 커밋까지)\n");
        assert_eq!(
            err,
            "[경고] `.repos/svc.git` 에 없는 브랜치를 보호목록에 넣었다: release — 아직 없는 브랜치를 미리 보호하는 것은 정상이지만 오타가 아닌지 \
             확인하라(검증하지 않음·수정은 `pm config repo protected svc <목록>`).\n"
        );
        let ((code, out, err), _) = run("main,release");
        assert_eq!((code.as_str(), out.as_str()), ("0", "✓ areas.md `protected` 갱신: svc  main,release → main,release\n"));
        assert!(err.contains("release"));
        let ((code, out, err), _) = run("main,develop");
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let ((code, out, err), _) = run("DEFAULT");
        assert_eq!(
            (code.as_str(), out.as_str(), err.as_str()),
            ("0", "✓ areas.md `protected` 갱신: svc  main,develop → (빈 값 — 기본값으로 대체: main/master/develop) (원격이 없어 커밋까지)\n", "")
        );
        assert!(f.areas().contains("| svc |  | "));
        // R7-06 D2: 보호 목록 쓰기는 훅을 다시 쓰지 않는다(목록은 push 때 areas.md 에서 읽는다). `repo add` 가 쓴 훅 바이트 그대로다.
        assert_eq!(hooks_before, hook_files(&f));
    }

    /// 바꿔 옮김 `test_bare_probe_failure_suppresses_branch_warnings`(설계 W7): bare 폴더가 없으면 빈 목록, 폴더가 있고 git 이 실패하면
    /// 엔진 오류(Python 은 경고 생략).
    #[test]
    fn bare_probe_failure_is_an_engine_error() {
        let home = TestHome::new();
        let missing = ScriptedGit::new();
        assert_eq!(warn_missing_protected_branches(&home.ctx(&missing), "svc", &["main".into()]).unwrap(), Vec::<String>::new());
        std::fs::create_dir_all(bare_repo_path(&home.home, "svc")).unwrap();
        let bare = display(&bare_repo_path(&home.home, "svc"));
        let broken = ScriptedGit::new().answer(&["-C", &bare, "rev-parse", "--is-bare-repository"], || failed(128, "fatal: not a git repository"));
        match warn_missing_protected_branches(&home.ctx(&broken), "svc", &["main".into()]) {
            Err(PmError::Engine(error)) => assert_eq!(error.kind, "명령 실패"),
            other => panic!("{other:?}"),
        }
        assert_eq!(home.take().1, "");
    }

    // ── repo add: 부작용 앞의 거절 ──

    /// `test_repo_add_invalid_name_rejected_no_side_effects`(5), `test_repo_add_valid_name_passes_guard`(3),
    /// `test_repo_add_bad_protected_rejected_before_side_effects`(6), `test_repo_add_empty_protected_guides_to_default_literal`,
    /// `test_repo_add_unregistered_without_git_fails_loud_no_side_effects`, `test_repo_add_unbound_session_owner_fail_loud_no_side_effects`,
    /// `test_repo_add_owner_unresolved_hint_omits_nonexistent_session_flag`, `test_repo_add_rejects_case_only_duplicate_repo_name`,
    /// 대소문자만 다른 이름 — git 도 파일도 건드리지 않는다.
    #[test]
    fn refusals_before_side_effects() {
        let home = TestHome::new();
        home.write(AREAS, CANONICAL_AREAS);
        let git = ScriptedGit::new().answer(&["config", "user.email"], || ok(0, "t@t\n"));
        let ctx = home.ctx(&git);
        let run = |args: RepoAddArgs| outcome(&home, repo_add(&ctx, &args));
        for bad in ["../x", "a/b", "a b", "", "-x"] {
            let (code, _, err) = run(add_args(bad));
            assert!(code == "1" && err.contains("형식 위반") && err.contains("clone/등록/훅 전혀 하지 않았다"), "{bad:?}: {err}");
        }
        for bad in ["", " ", "main,", "main,,x", "a b", "a|b"] {
            let (code, _, err) = run(RepoAddArgs { protected: Some(bad.into()), ..add_args("svc") });
            assert!(code == "1" && err.contains(&format!("--protected {} 거부", py_repr_str(bad))), "{bad:?}: {err}");
        }
        let (_, _, err) = run(RepoAddArgs { protected: Some(String::new()), ..add_args("svc") });
        assert!(err.contains("`default` 리터럴을 쓰라"), "{err}");
        let (code, _, err) = run(add_args("SERVICE-A"));
        assert!(code == "1" && err.contains("이미 등록된 'service-a' 과 대소문자만 다르다"), "{err}");
        for good in ["billing", "web_api", "svc-1"] {
            let (code, _, err) = run(add_args(good));
            assert!(code == "1" && err.contains("`--git <url>` 필수"), "{good}: {err}");
        }
        assert!(git.argvs().iter().all(|argv| argv == &["config", "user.email"]), "{:?}", git.argvs());
        let no_email = ScriptedGit::new().answer(&["config", "user.email"], || ok(1, ""));
        let (code, _, err) = outcome(&home, repo_add(&home.ctx(&no_email), &add_args("svc")));
        assert!(code == "1" && err.contains("등록 owner 미해소") && err.contains("--owner") && !err.contains("--session"), "{err}");
        assert_eq!(home.read(AREAS), CANONICAL_AREAS);
        assert!(!home.path(".repos").exists());
    }

    // ── repo add: 실제 git 흐름 ──

    /// `test_repo_add_registers_areas_and_clones`, `test_main_routes_repo_add_to_engine`, `test_repo_add_registers_protected_column_empty`,
    /// `test_repo_add_area_owner_falls_back_to_default_user`, `test_repo_add_base_default_resolves_bare_head`,
    /// `test_repo_add_without_protected_keeps_default_fallback`, verify 의 `test_repo_add_leaves_the_repo_unset`,
    /// `test_repo_add_owner_comes_from_the_user_identity_not_a_slot_session`, `test_repo_add_seeds_empty_prefix_not_repo_name`,
    /// `test_fresh_clone_sets_refspec_and_fetches`, `test_refspec_config_precedes_fetch`, `test_set_bare_fetch_refspec_helper_success`,
    /// `test_fresh_clone_sets_default_branch_tracking`, `test_ensure_bare_branch_tracking_helper_success`,
    /// `test_real_clone_creates_origin_main_tracking_ref`, `test_real_clone_sets_default_branch_upstream_tracking`,
    /// `test_bare_fetch_refspec_constant`(호출 줄의 값), `test_repo_add_installs_the_ticket_copy_exclude_idempotently`(첫 설치) — 출력, 등록 행 8칸,
    /// bare 설정, 제외 규칙, `.repos/.gitignore`. git 호출 차례는 Python 측정과 같고(bare HEAD 읽기에 `-q`, 주소 앞 `--`) 끝에 보호 훅 연결
    /// 한 번(R7-06, `--git-dir` 로 묶음)이 있다. R7-06 옮김 `test_repo_add_installs_protected_hook`.
    #[test]
    fn new_registration_clones_configures_and_registers() {
        let f = Fixture::new();
        let real = RealGit::new(&f.home.env).unwrap();
        let git = RecordingGit::new(&real);
        let (code, out, err) = outcome(&f.home, repo_add(&f.home.ctx(&git), &RepoAddArgs { git: Some(f.remote.clone()), ..add_args("code") }));
        assert_eq!((code.as_str(), err.as_str()), ("0", ""), "{out}");
        let bare = display(&f.bare("code"));
        let exclude = display(&f.bare("code").join("info").join("exclude"));
        assert_eq!(
            out,
            format!(
                "✓ .repos/code.git bare clone 완료.\n✓ bare fetch refspec 설정 + fetch origin — origin/* remote-tracking ref 채움.\n\
                 ✓ bare 기본 브랜치 origin tracking 설정: branch.main.remote=origin + merge=refs/heads/main (슬롯 @{{upstream}} 해소).\n\
                 ✓ 사본 루트 ignore 규칙 설치: {exclude} (`/.project_manager/.local/`).\n\
                 ✓ areas.md 등록: code | git={} | owner=t@t | base=main | protected=(미지정 — main/master/develop 기본값) | area_owner=t@t (원격이 없어 커밋까지)\n\
                 ✓ 보호 브랜치 pre-push + pre-commit 훅 설치: code.\n",
                f.remote
            )
        );
        let hooks_dir = display(&f.home.home.local_dir.join("repo-hooks").join("code"));
        let home_root = display(&f.home.home.root);
        let calls: Vec<String> = git
            .calls
            .borrow()
            .iter()
            .map(|(cwd, argv)| match argv.first().map(String::as_str) {
                Some("-C") => argv.join(" "),
                _ => format!("-C {} {}", display(cwd), argv.join(" ")),
            })
            .collect();
        let remote = &f.remote;
        // 등록 행을 커밋하는 호출은 `record_push` 시험이 본다. 여기서는 그 앞의 차례와 마지막 훅 연결을 본다.
        assert_eq!(calls.last().unwrap(), &format!("-C {bare} --git-dir {bare} config core.hooksPath {hooks_dir}"));
        assert_eq!(
            calls[..10],
            [
                format!("-C {home_root} config user.email"),
                format!("-C {home_root} config user.email"),
                format!("-C {home_root} ls-remote --exit-code -- {remote} HEAD"),
                format!("-C {home_root} clone --bare -- {remote} {bare}"),
                format!("-C {bare} config remote.origin.fetch +refs/heads/*:refs/remotes/origin/*"),
                format!("-C {bare} fetch origin"),
                format!("-C {bare} symbolic-ref -q HEAD"),
                format!("-C {bare} config branch.main.remote origin"),
                format!("-C {bare} config branch.main.merge refs/heads/main"),
                format!("-C {bare} symbolic-ref -q HEAD"),
            ]
        );
        let row = f.areas().lines().find(|line| line.starts_with("| code |")).unwrap().to_string();
        assert_eq!(row, format!("| code |  | {remote} |  | t@t | main |  | t@t |  |  |  |"));
        assert_eq!(
            std::fs::read_to_string(f.bare("code").join("info/exclude")).unwrap().lines().rev().take(2).collect::<Vec<_>>(),
            ["/.project_manager/.local/", "# pm delegate ticket copy run-dir (engine-owned)"]
        );
        assert_eq!(f.home.read(".repos/.gitignore"), "*\n");
        let config = f.home.git(&f.bare("code"), &["config", "--list", "--local"]);
        assert!(config.contains("remote.origin.fetch=+refs/heads/*:refs/remotes/origin/*\n") && config.contains("branch.main.merge=refs/heads/main\n"));
        // R7-06: 등록 뒤 보호 훅 파일 둘과 bare `core.hooksPath` 한 줄(설계 7.1절).
        assert!(config.contains(&format!("core.hookspath={hooks_dir}\n")), "{config}");
        assert!(f.home.path(".project_manager/.local/repo-hooks/code/pre-push").is_file());
        assert!(f.home.path(".project_manager/.local/repo-hooks/code/pre-commit").is_file());
        assert!(f.home.git(&f.bare("code"), &["show-ref"]).contains("refs/remotes/origin/develop"));
    }

    /// `test_repo_add_already_registered_bare_exists_is_noop`, `test_repo_add_skips_clone_if_bare_exists`,
    /// `test_repo_add_already_registered_skips_base_resolution`, `test_repo_add_registered_bare_exists_no_git_empty_areas_is_noop`,
    /// `test_repo_add_protected_on_already_registered_repo_is_loud`, `test_repo_add_idempotent_by_repo_name_not_prefix`,
    /// `test_repo_add_valid_existing_bare_reused_not_fail`, `test_already_registered_bare_exists_still_corrects_refspec`,
    /// `test_already_registered_bare_exists_still_sets_branch_tracking`, `test_existing_bare_reuse_still_corrects_refspec`,
    /// `test_existing_bare_reuse_still_sets_branch_tracking`, `test_refspec_correction_idempotent_on_rerun`,
    /// `test_branch_tracking_idempotent_on_rerun`, `test_repo_add_installs_the_ticket_copy_exclude_idempotently`(다시 실행) — 이미 등록·bare 있음은 주소를 풀지 않고(다른 `--git` 에도 경고 없음)
    /// bare 설정만 다시 맞춘다. 제외 규칙 줄은 하나로 남는다. 보호 훅은 (재)설치한다(R7-06 옮김 `test_repo_add_already_registered_reinstalls_hook`).
    #[test]
    fn already_registered_with_bare_reconfigures_only() {
        let f = Fixture::new();
        assert_eq!(f.add("code").0, "0");
        let areas = f.areas();
        let (code, out, err) = f.run(&RepoAddArgs { git: Some("other-url".into()), protected: Some("main, rel".into()), ..add_args("code") });
        assert_eq!(code, "0");
        assert_eq!(
            out,
            "✓ .repos/code.git 이미 존재 — clone 건너뜀 (재사용).\n✓ bare fetch refspec 설정 + fetch origin — origin/* remote-tracking ref 채움.\n\
             ✓ bare 기본 브랜치 origin tracking 설정: branch.main.remote=origin + merge=refs/heads/main (슬롯 @{upstream} 해소).\n\
             ✓ repo 'code' 이미 areas.md 등록됨 — 등록 건너뜀.\n✓ 보호 브랜치 pre-push + pre-commit 훅 (재)설치: code.\n"
        );
        assert_eq!(
            err,
            "[경고] `--protected 'main, rel'` 는 이미 등록된 repo 라 **반영되지 않았다** (등록 줄은 append-only·이 경로는 등록을 건너뛴다). 기존 행의 \
             보호목록을 바꾸려면: `pm config repo protected code \"main,rel\"`.\n"
        );
        assert_eq!(f.areas(), areas);
        let exclude = std::fs::read_to_string(f.bare("code").join("info/exclude")).unwrap();
        assert_eq!(exclude.matches("/.project_manager/.local/").count(), 1);
        // 등록 git 칸이 빈 옛 행도 bare 가 있으면 주소를 풀지 않는다.
        std::fs::write(f.home.path(AREAS), areas.replace(&format!("| {} |", f.remote), "|  |")).unwrap();
        assert_eq!(f.run(&add_args("code")).0, "0");
    }

    /// `test_repo_add_already_registered_bare_missing_retries_clone`, `test_repo_add_second_user_hydrates_from_areas_url_without_git`,
    /// `test_repo_add_git_mismatch_prefers_areas_url_with_warning`, `test_repo_add_git_provided_new_repo_uses_cli_url`.
    #[test]
    fn registered_without_bare_hydrates_from_the_registry_url() {
        let f = Fixture::new();
        assert_eq!(f.add("code").0, "0");
        std::fs::remove_dir_all(f.bare("code")).unwrap();
        let (code, out, _) = f.run(&add_args("code"));
        assert_eq!(code, "0");
        assert!(out.starts_with(&format!("✓ `--git` 미제공 — areas.md 등록 URL 로 hydrate: {} (2번째 사용자).\n✓ .repos/code.git bare clone 완료.\n", f.remote)), "{out}");
        std::fs::remove_dir_all(f.bare("code")).unwrap();
        let (code, _, err) = f.run(&RepoAddArgs { git: Some("elsewhere".into()), ..add_args("code") });
        assert_eq!(code, "0");
        assert!(err.starts_with(&format!("[경고] `--git elsewhere` 가 areas.md 등록 URL({}) 과 다르다", f.remote)), "{err}");
        assert_eq!(f.areas().matches("| code |").count(), 1);
    }

    /// `test_repo_add_base_explicit_validated_and_recorded`, `test_repo_add_base_local_branch_passes`, `test_repo_add_base_missing_rejected`,
    /// `test_repo_add_base_non_local_branch_rejected`(6) — 없는 브랜치면 bare 는 남고 등록은 없다. 바른 `--base` 로 다시 하면 bare 를
    /// 다시 쓴다(설계 6.3절).
    #[test]
    fn explicit_base_must_be_a_local_branch() {
        let f = Fixture::new();
        f.home.git(std::path::Path::new(&f.remote), &["tag", "v1.0"]);
        for bad in ["v1.0", "deadbeef", "HEAD", "origin/main", "main~0", "main^{}", "nope"] {
            let (code, _, err) = f.run(&RepoAddArgs { git: Some(f.remote.clone()), base: Some(bad.into()), ..add_args("code") });
            assert!(code == "1" && err.contains(&format!("[중단] --base {} 가 `.repos/code.git` 에 없다", py_repr_str(bad))), "{bad}: {err}");
            assert!(f.bare("code").exists() && !f.areas().contains("| code |"), "{bad}");
        }
        let (code, out, _) = f.run(&RepoAddArgs { git: Some(f.remote.clone()), base: Some("develop".into()), ..add_args("code") });
        assert_eq!(code, "0");
        assert!(out.starts_with("✓ .repos/code.git 이미 존재 — clone 건너뜀 (재사용).") && out.contains("| base=develop |"), "{out}");
    }

    /// `test_repo_add_base_default_tag_collision_pure_branch`, `test_ensure_bare_branch_tracking_tag_collision_pure_branch`,
    /// `test_branch_tracking_non_main_default` — 원본 HEAD 가 develop 이고 같은 이름 태그가 있어도 base 는 브랜치 이름.
    #[test]
    fn default_base_follows_the_origin_head() {
        let f = Fixture::new();
        let remote = std::path::Path::new(&f.remote);
        f.home.git(remote, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
        f.home.git(remote, &["tag", "develop"]);
        let (code, out, _) = f.add("code");
        assert_eq!(code, "0");
        assert!(out.contains("branch.develop.remote=origin") && out.contains("| base=develop |"), "{out}");
    }

    /// 분리 HEAD bare(실제 git): `symbolic-ref -q` 종료 1 이라 base 는 빈 값이고 추적은 rev-parse 로 다시 읽어 `HEAD` 라 Python 과 같은
    /// 경고(`test_repo_add_base_head_resolution_failure_falls_back_empty`, `test_ensure_bare_branch_tracking_revparse_fallback`). `-q` 없이 부르면 git 은 128 이라 그 갈래로 가지 않는다(설계 D7, 민감도 S7).
    #[test]
    fn detached_bare_head_registers_an_empty_base() {
        let f = Fixture::new();
        assert_eq!(f.add("seed").0, "0");
        let bare = f.bare("code");
        f.home.git(&f.home.home.root, &["clone", "-q", "--bare", &f.remote, &display(&bare)]);
        let head = f.home.git(&bare, &["rev-parse", "HEAD"]);
        f.home.git(&bare, &["update-ref", "--no-deref", "HEAD", head.trim()]);
        let (code, out, err) = f.add("code");
        assert_eq!(code, "0", "{err}");
        assert_eq!(
            err,
            format!(
                "[경고] bare 기본 브랜치 해소 실패 (rc=0): HEAD\n  수동으로 `git -C {0} config branch.<d>.remote origin` + `git -C {0} config \
                 branch.<d>.merge refs/heads/<d>` 하라 (기본 브랜치 @{{upstream}} 해소).\n",
                display(&bare)
            )
        );
        assert!(out.contains("| base=(미해소 — worktree add 가 bare HEAD 사용) |"), "{out}");
        assert!(f.areas().contains(&format!("| code |  | {} |  | t@t |  |  | t@t |", f.remote)));
    }

    /// 원본 조회: 커밋 없는 원본(종료 2, `test_t0956_repo_add_refuses_zero_commit_source`), 없는 가지를 가리키는 원본 HEAD(종료 2,
    /// `test_t0956_repo_add_refuses_dangling_head_source`), 없는 경로, 깨진 bare(`test_repo_add_broken_bare_fails_loud_no_side_effects`),
    /// HEAD 를 풀지 못하는 빈 bare(`test_repo_add_bare_valid_format_but_no_head_fails_loud`) — 모두 `[중단]` 과 종료 1, 등록 없음.
    #[test]
    fn source_probe_and_broken_bare_stop() {
        let f = Fixture::new();
        let empty = f.home.root.join("empty-remote");
        std::fs::create_dir_all(&empty).unwrap();
        f.home.git(&empty, &["init", "-q"]);
        let (code, _, err) = f.run(&RepoAddArgs { git: Some(display(&empty)), ..add_args("code") });
        assert!(code == "1" && err.contains("에 커밋이 없다") && !f.bare("code").exists(), "{err}");
        let (code, _, err) = f.run(&RepoAddArgs { git: Some(display(&f.home.root.join("absent"))), ..add_args("code") });
        assert!(code == "1" && err.contains("을 조회하지 못했다 (git ls-remote rc=128)"), "{err}");
        let dangling = f.home.root.join("dangling.git");
        std::fs::create_dir_all(&dangling).unwrap();
        f.home.git(&dangling, &["init", "-q", "--bare"]);
        f.home.git(&dangling, &["symbolic-ref", "HEAD", "refs/heads/master"]);
        f.home.git(std::path::Path::new(&f.remote), &["push", "-q", &display(&dangling), "main"]);
        let (code, _, err) = f.run(&RepoAddArgs { git: Some(display(&dangling)), ..add_args("code") });
        assert!(code == "1" && err.contains("에 커밋이 없다") && !f.bare("code").exists(), "{err}");
        std::fs::create_dir_all(f.bare("code")).unwrap();
        let (code, _, err) = f.add("code");
        assert!(code == "1" && err.contains("`.repos/code.git` 경로는 있으나 유효한 bare git repo 가 아니다"), "{err}");
        f.home.git(&f.bare("code"), &["init", "-q", "--bare"]);
        let (code, _, err) = f.add("code");
        assert!(code == "1" && err.contains("`.repos/code.git` 경로는 있으나 유효한 bare git repo 가 아니다"), "빈 bare: {err}");
        assert!(!f.areas().contains("| code |"));
    }

    /// 대본 실행기의 bare 설정 갈래: clone 실패(`test_repo_add_clone_failure_returns_error`, `test_clone_failure_skips_refspec_and_fetch`)는 `[경고]` 와 종료 1, `fetch origin` 실패는
    /// 경고 뒤 계속(PM 확인 P1, `test_fetch_failure_warns_but_repo_add_succeeds`), 바꿔 옮김 셋(`test_refspec_config_failure_skips_fetch_but_repo_add_succeeds`,
    /// `test_branch_tracking_config_failure_warns_but_repo_add_succeeds`, `test_ensure_bare_branch_tracking_failsoft_head_unresolved`,
    /// 설계 W1·W4·W3)과 W5(`symbolic-ref -q` 128)는 엔진 오류다.
    #[test]
    fn scripted_bare_setup_failures() {
        let home = TestHome::new();
        let bare = display(&bare_repo_path(&home.home, "code"));
        let url = "u";
        let base = |extra: &dyn Fn(ScriptedGit) -> ScriptedGit| {
            extra(
                ScriptedGit::over_real(&home.env)
                    .answer(&["config", "user.email"], || ok(0, "t@t\n"))
                    .answer(&["ls-remote", "--exit-code", "--", url, "HEAD"], || ok(0, "abc\tHEAD\n")),
            )
        };
        let clone_failed = base(&|git| git.answer(&["clone", "--bare", "--", url, &bare], || failed(128, "fatal: boom\n")));
        let (code, _, err) = outcome(&home, repo_add(&home.ctx(&clone_failed), &RepoAddArgs { git: Some(url.into()), ..add_args("code") }));
        assert_eq!(code, "1");
        assert_eq!(
            err,
            format!(
                "[경고] `git clone --bare u` 실패 (rc=128):\nfatal: boom\n\n  네트워크/URL 확인 후 수동으로 `git clone --bare u {bare}` 하거나 재시도하라(등록은 \
                 clone 성공 후·멱등).\n"
            )
        );
        let bare_path = bare_repo_path(&home.home, "code");
        let refspec = ["-C", &bare, "config", "remote.origin.fetch", BARE_FETCH_REFSPEC];
        let symref = ["-C", &bare, "symbolic-ref", "-q", "HEAD"];
        let remote_cfg = ["-C", &bare, "config", "branch.main.remote", "origin"];
        let merge_cfg = ["-C", &bare, "config", "branch.main.merge", "refs/heads/main"];
        let cloned = |git: ScriptedGit| {
            let made = bare_path.clone();
            git.answer(&["clone", "--bare", "--", url, &bare], move || {
                std::fs::create_dir_all(&made).unwrap();
                ok(0, "")
            })
        };
        let run = |git: ScriptedGit| {
            if bare_path.exists() {
                std::fs::remove_dir_all(&bare_path).unwrap();
            }
            let result = outcome(&home, repo_add(&home.ctx(&git), &RepoAddArgs { git: Some(url.into()), ..add_args("code") }));
            (result, git.argvs())
        };
        let ((code, _, _), argvs) = run(base(&|git| cloned(git).answer(&refspec, || failed(255, "error: could not lock config file"))));
        assert!(code.starts_with("[엔진 오류] 명령 실패: "), "W1 {code}");
        assert!(!argvs.iter().any(|argv| argv.iter().any(|a| a == "fetch")), "W1 은 fetch 앞에서 멈춘다");
        let fetch_fail = |git: ScriptedGit| cloned(git).answer(&refspec, || ok(0, "")).answer(&["fetch", "origin"], || failed(128, "fatal: offline\n"));
        let hooks_dir = display(&home.home.local_dir.join("repo-hooks").join("code"));
        let wire = ["--git-dir", bare.as_str(), "config", "core.hooksPath", hooks_dir.as_str()];
        let ((code, _, err), _) = run(base(&|git| {
            fetch_fail(git)
                .answer(&symref, || ok(0, "refs/heads/main\n"))
                .answer(&remote_cfg, || ok(0, ""))
                .answer(&merge_cfg, || ok(0, ""))
                .answer(&wire, || ok(0, ""))
        }));
        assert_eq!(code, "0", "{err}");
        assert_eq!(
            err,
            format!(
                "[경고] bare `git -C {bare} fetch origin` 실패 (rc=128): fatal: offline\n  refspec 은 설정됨 — 네트워크 복구 후 `git -C <bare> fetch \
                 origin` 으로 origin/* 채우면 라이브 시험 통과 조건의 baseline(origin/main)이 해소된다.\n"
            )
        );
        let ((code, _, _), _) = run(base(&|git| {
            fetch_fail(git).answer(&symref, || ok(0, "refs/heads/main\n")).answer(&remote_cfg, || failed(255, "error: could not lock"))
        }));
        assert!(code.starts_with("[엔진 오류] 명령 실패: "), "W4 {code}");
        let ((code, _, _), _) = run(base(&|git| {
            fetch_fail(git)
                .answer(&symref, || ok(1, ""))
                .answer(&["-C", &bare, "rev-parse", "--abbrev-ref", "HEAD"], || failed(128, "fatal: bad"))
        }));
        assert!(code.starts_with("[엔진 오류] 명령 실패: "), "W3 {code}");
        let ((code, _, _), _) = run(base(&|git| fetch_fail(git).answer(&symref, || failed(128, "fatal: not a git repository"))));
        assert!(code.starts_with("[엔진 오류] 명령 실패: "), "W5 {code}");
        assert_eq!(home.read(AREAS).matches("| code |").count(), 1, "엔진 오류는 등록 앞에서 멈춘다(행은 fetch 경고 갈래의 하나뿐)");
    }

    /// 제외 규칙(설계 W6, `test_missing_bare_warns_and_keeps_repo_add_green`, `test_repo_add_creates_the_exclude_file_when_the_bare_has_none`):
    /// `info` 가 없는 bare 에는 폴더와 파일을 만들어 쓰고, 이미 있는 규칙 줄은 다시 쓰지 않고, 끝 줄바꿈 없는 파일에는 줄바꿈 뒤에 쓴다. bare 폴더가 없으면 Python 과 같은
    /// 경고와 거짓, `info` 자리가 파일이면 엔진 오류(Python 은 경고, 설계 D4). 다른 프로세스가 잠금을 쥔 동안은 기다린다
    /// (`test_ticket_copy_exclude_append_holds_a_lock` 는 `config_repo_process`).
    #[test]
    fn ticket_copy_exclude_is_idempotent_and_os_errors_are_engine_errors() {
        let home = TestHome::new();
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        let bare = bare_repo_path(&home.home, "code");
        assert!(!ensure_bare_ticket_copy_exclude(&ctx, &bare).unwrap());
        assert!(home.take().1.starts_with("[경고] 사본 루트 ignore 규칙을 설치하지 못했다 — bare 부재: "));
        assert!(!bare.exists(), "없는 bare 자리에 폴더를 만들지 않는다");
        std::fs::create_dir_all(&bare).unwrap();
        assert!(ensure_bare_ticket_copy_exclude(&ctx, &bare).unwrap());
        assert_eq!(std::fs::read_to_string(bare.join("info/exclude")).unwrap(), "# pm delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n");
        home.take();
        std::fs::write(bare.join("info/exclude"), "*.o\n  /.project_manager/.local/  ").unwrap();
        assert!(ensure_bare_ticket_copy_exclude(&ctx, &bare).unwrap());
        assert_eq!(home.take(), (String::new(), String::new()));
        std::fs::write(bare.join("info/exclude"), "*.o").unwrap();
        assert!(ensure_bare_ticket_copy_exclude(&ctx, &bare).unwrap());
        assert_eq!(
            std::fs::read_to_string(bare.join("info/exclude")).unwrap(),
            "*.o\n# pm delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n"
        );
        assert!(home.take().0.starts_with("✓ 사본 루트 ignore 규칙 설치: "));
        std::fs::remove_dir_all(bare.join("info")).unwrap();
        std::fs::write(bare.join("info"), "file in the way").unwrap();
        assert!(matches!(ensure_bare_ticket_copy_exclude(&ctx, &bare), Err(PmError::Engine(_))));
    }

    /// `test_repo_add_protected_flag_lands_in_areas`, `test_repo_add_protected_normalizes_spacing`,
    /// `test_repo_add_protected_warns_on_branch_absent_from_bare`, `test_repo_add_protected_no_warning_when_branches_exist`,
    /// `test_repo_add_passes_explicit_user_as_area_owner`, `test_repo_add_unbound_session_explicit_owner_passes`,
    /// `test_repo_add_owner_explicit_bypasses_unresolved_session`,
    /// `test_main_repo_add_without_test_routes_and_registers`.
    #[test]
    fn protected_owner_and_user_values_land_in_the_row() {
        let f = Fixture::new();
        let (code, out, err) = f.run(&RepoAddArgs {
            git: Some(f.remote.clone()),
            owner: Some("reg".into()),
            user: Some("area".into()),
            protected: Some(" main , release ".into()),
            ..add_args("code")
        });
        assert_eq!(code, "0");
        assert!(out.contains("| owner=reg | base=main | protected=main,release | area_owner=area (원격이 없어 커밋까지)\n"), "{out}");
        assert!(err.starts_with("[경고] `.repos/code.git` 에 없는 브랜치를 보호목록에 넣었다: release — "), "{err}");
        assert!(f.areas().contains(&format!("| code |  | {} |  | reg | main | main,release | area |", f.remote)));
        let (code, _, err) = f.run(&RepoAddArgs { git: Some(f.remote.clone()), protected: Some("main,develop".into()), ..add_args("other") });
        assert_eq!((code.as_str(), err.as_str()), ("0", ""));
    }

    /// 리뷰 F-001: 주소가 `--upload-pack=…` 꼴이어도 git 이 옵션으로 읽지 않는다(`ls-remote`·`clone` 의 주소 앞 `--`). `--git` 값과 등록부
    /// git 칸(두 번째 사용자의 hydrate) 두 길 모두 원본 조회 거절(종료 1)이고, 표식 파일·bare·등록 행이 생기지 않는다. 정상 주소의
    /// git 인자는 `--` 바로 뒤에 주소가 온다.
    #[test]
    fn option_like_clone_url_is_never_a_git_option() {
        let f = Fixture::new();
        let mark = f.home.root.join("MARK");
        let evil = format!("--upload-pack=touch {}", display(&mark));
        let (code, _, err) = f.run(&RepoAddArgs { git: Some(evil.clone()), ..add_args("evil") });
        assert!(code == "1" && err.starts_with("[중단] 원본 ") && err.contains("을 조회하지 못했다"), "{err}");
        assert!(!mark.exists() && !f.bare("evil").exists() && !f.areas().contains("| evil |"));
        assert!(!f.home.root.join("home/HEAD").exists(), "ls-remote 가 옵션으로 읽으면 작업 폴더에 HEAD 가 생긴다");
        f.home.write(
            AREAS,
            &format!("| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| evil2 |  | {evil} |  | t | main |  |  |\n"),
        );
        let (code, out, err) = f.run(&add_args("evil2"));
        assert!(out.starts_with("✓ `--git` 미제공 — areas.md 등록 URL 로 hydrate: "), "{out}");
        assert!(code == "1" && err.contains("을 조회하지 못했다"), "{err}");
        assert!(!mark.exists() && !f.bare("evil2").exists());
        let real = RealGit::new(&f.home.env).unwrap();
        let git = RecordingGit::new(&real);
        let (code, _, _) = outcome(&f.home, repo_add(&f.home.ctx(&git), &RepoAddArgs { git: Some(f.remote.clone()), ..add_args("code") }));
        assert_eq!(code, "0");
        for command in ["ls-remote", "clone"] {
            let argvs = git.argvs();
            let argv = argvs.iter().find(|argv| argv.first().map(String::as_str) == Some(command)).unwrap();
            let at = argv.iter().position(|arg| arg == &f.remote).unwrap();
            assert_eq!(argv[at - 1], "--", "{argv:?}");
        }
    }
}


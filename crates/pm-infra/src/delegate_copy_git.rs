//! 위임 코드 트리 관측과 산출 커밋 (Python `infra/delegate_copy_git.py`).
//!
//! 묶음 브랜치 조회 git(실패는 위임 거절, 빈 값으로 바꾸지 않는다), 슬롯 작업 트리 변경, developer 산출을 커밋할 트리 확인, 리뷰
//! 돌려받기 트리 조건, developer 산출 커밋. 슬롯 폴더를 작업 폴더로 쓰는 호출은 모두 `CopyCwd` 확인 뒤에 온다.
//!
//! Python `_developer_round_changed_paths`(변경 경로 집합)는 옮기지 않는다. 그 값을 읽던 돌려받기 판정 둘("시험 대상·location
//! 파일이 diff 에 있어야 한다")을 사용자 지시(2026-12-11)로 옮기지 않아 부르는 곳이 없다.

use crate::ctx::Ctx;
use crate::delegate_copy_store::{failure_cause, py_str, row_text, CopyError};
use crate::git::GitRunner;
use crate::paths::{display, owning_pm_home, resolve_lenient};
use crate::ticket_store::{find_ticket_exact, load_error, load_ticket};
use pm_core::delegate_rounds::{ABANDON_ASSUME_DEAD_FLAG, ABANDON_DISCARD_REASON_FLAG};
use pm_core::review::{INTERNAL_REVIEW_ROLE, PM_REVIEW_REFUSED_MARKER};
use pm_core::review_state::PREPARE_REOPEN_ORDINAL_FLAG;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const WORKTREE_LINE_PREFIX: &str = "worktree ";
const BARE_SUFFIX: &str = ".git";
const BARE_REPOS_DIR: &str = ".repos";

/// `_cluster_git(repo, *args)` — `repo` 에서 git 을 돌려 표준 출력을 돌려준다. 0 이 아닌 종료는 `git <인자> 실패: <원인>` 거절,
/// git 없음·시간 초과는 엔진 오류다.
pub fn cluster_git(git: &dyn GitRunner, repo: &Path, args: &[&str]) -> Result<String, CopyError> {
    let output = git.run(repo, args, &[], None)?;
    if output.code != 0 {
        return Err(CopyError::delegate(format!("git {} 실패: {}", args.join(" "), failure_cause(&output))));
    }
    Ok(output.stdout)
}

/// `_slot_pending_changes(cwd)` — `git status --porcelain` 의 비지 않은 줄(ignore 대상과 서브모듈 내부 변경 제외).
pub fn slot_pending_changes(git: &dyn GitRunner, cwd: &Path) -> Result<Vec<String>, CopyError> {
    let stdout = cluster_git(git, cwd, &["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=dirty"])?;
    Ok(py_splitlines(&stdout, false).into_iter().filter(|line| !py_strip(line).is_empty()).map(str::to_string).collect())
}

/// `_ticket_commit_message(home, ticket)` — 명세 제목(없으면 티켓 ID). 명세 읽기 실패는 엔진 오류다.
fn ticket_commit_message(ctx: &Ctx, ticket: &str) -> Result<String, CopyError> {
    let Some((_, path)) = find_ticket_exact(&ctx.home, ticket)? else { return Ok(ticket.to_string()) };
    let (fm, _body) = load_ticket(&path).map_err(load_error)?;
    let title = match fm.get("title") {
        Some(Value::Str(text)) => py_strip(text).to_string(),
        Some(Value::Int(number)) if *number != 0 => number.to_string(),
        Some(Value::Bool(true)) => "True".to_string(),
        _ => String::new(),
    };
    Ok(if title.is_empty() { ticket.to_string() } else { title })
}

/// `.repos/*.git` — 이름 차례.
fn pool_bares(cwd: &Path) -> Result<Vec<PathBuf>, CopyError> {
    let mut bares: Vec<PathBuf> = crate::fs::listed_names(&cwd.join(BARE_REPOS_DIR))?
        .into_iter()
        .filter(|name| name.ends_with(BARE_SUFFIX))
        .map(|name| cwd.join(BARE_REPOS_DIR).join(name))
        .collect();
    bares.sort();
    Ok(bares)
}

/// `_assert_developer_commit_tree(cwd)` — developer 산출을 커밋할 트리가 코드 트리인가. 슬롯 풀을 운영하는 PM 홈 뿌리면 거절한다
/// (board·wiki 변경이 티켓 제목 커밋에 함께 실린다). 풀 슬롯과 임베드·단일 clone 은 통과다.
pub fn assert_developer_commit_tree(ctx: &Ctx, cwd: &Path) -> Result<(), CopyError> {
    let tree = resolve_lenient(cwd)?;
    if resolve_lenient(&owning_pm_home(cwd)?)? != tree {
        return Ok(());
    }
    let bares = pool_bares(cwd)?;
    if bares.is_empty() {
        return Ok(());
    }
    let mut pools = Vec::new();
    for bare in &bares {
        let bare_real = resolve_lenient(bare)?;
        let mut slots = Vec::new();
        for line in py_splitlines(&cluster_git(ctx.git, bare, &["worktree", "list", "--porcelain"])?, false) {
            let Some(rest) = line.strip_prefix(WORKTREE_LINE_PREFIX) else { continue };
            let slot = crate::delegate_copy_store::resolve_from(ctx.cwd, Path::new(py_strip(rest)))?;
            if slot != bare_real {
                slots.push(display(&slot));
            }
        }
        let name = bare.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
        pools.push(if slots.is_empty() {
            format!("{} 에는 아직 슬롯이 없습니다 — `pm-config worktree add {name} --user-ack {name}` 로 슬롯을 만드세요", display(bare))
        } else {
            format!("{} 의 슬롯 = {}", display(bare), slots.join(" · "))
        });
    }
    Err(CopyError::delegate(format!(
        "developer 라운드 돌려받기 거부 — --cwd 가 슬롯 풀을 운영하는 PM 홈입니다(기록 루트: {}). 티켓 제목 커밋은 코드 트리에만 만듭니다: {}. board 라운드 파일과 slot run-dir 은 그대로 보존했습니다 — `--cwd` 를 그 슬롯으로 바꿔 같은 돌려받기를 다시 실행하세요.",
        display(&tree),
        pools.join(" / ")
    )))
}

/// `_commit_developer_round_output(cwd, ticket=, home=)` — 슬롯에 변경이 있으면 `add -A` 와 티켓 제목 커밋을 만들고 그 문안을,
/// 없으면 None 을 돌려준다. 실패는 거절이다(커밋하지 않은 산출을 커밋했다고 보고하지 않는다).
pub fn commit_developer_round_output(ctx: &Ctx, cwd: &Path, ticket: &str) -> Result<Option<String>, CopyError> {
    if slot_pending_changes(ctx.git, cwd)?.is_empty() {
        return Ok(None);
    }
    let message = ticket_commit_message(ctx, ticket)?;
    cluster_git(ctx.git, cwd, &["add", "-A"])?;
    cluster_git(ctx.git, cwd, &["commit", "-m", &message])?;
    Ok(Some(message))
}

/// `_assert_review_tree_unchanged(cwd, row, copy=)` — 슬롯 HEAD 가 준비 기록 `base_rev` 와 같고 작업 트리 변경이 없을 때만 통과.
/// `base_rev` 가 없는 행은 HEAD 로 대신하지 않고 거절한다.
pub fn assert_review_tree_unchanged(git: &dyn GitRunner, cwd: &Path, row: &JValue, copy: &Path) -> Result<(), CopyError> {
    let base_rev = row_text(row, "base_rev");
    let ticket = row_text(row, "ticket");
    let ordinal = py_str(row.get("ordinal"));
    let (copy, cwd_shown) = (display(copy), display(cwd));
    if base_rev.is_empty() {
        return Err(CopyError::delegate(format!(
            "리뷰 라운드 돌려받기 거부 — 위임 라운드 기록 행에 base_rev 가 없습니다(이 엔진 이전 준비라 준비 뒤 슬롯 변경을 판정할 수 없음): {ticket} ordinal={ordinal} · copy={copy}. `pm_delegate.py ticket abandon --copy {copy} --cwd {cwd_shown} {ABANDON_ASSUME_DEAD_FLAG}`(사본에 산출이 있으면 `{ABANDON_DISCARD_REASON_FLAG} <사유>` 추가)로 닫은 뒤, board 에 그 순번 라운드가 남아 있으면 `pm_delegate.py ticket prepare --cluster C-<ticket-group> --role {INTERNAL_REVIEW_ROLE} {PREPARE_REOPEN_ORDINAL_FLAG} {ordinal} --cwd {cwd_shown}` (슬롯 사본의 `{PM_REVIEW_REFUSED_MARKER}` 표시 줄은 지운다), 없으면 {PREPARE_REOPEN_ORDINAL_FLAG} 없이 다시 준비하세요"
        )));
    }
    let head = py_strip(&cluster_git(git, cwd, &["rev-parse", "HEAD"])?).to_string();
    let pending = slot_pending_changes(git, cwd)?;
    if head == base_rev && pending.is_empty() {
        return Ok(());
    }
    let changes = if pending.is_empty() { "없음".to_string() } else { pending.iter().map(|line| py_strip(line)).collect::<Vec<_>>().join(" · ") };
    Err(CopyError::delegate(format!(
        "리뷰 라운드 돌려받기 거부 — 준비 뒤 슬롯이 바뀌었습니다: {ticket} ordinal={ordinal} · 준비 HEAD={base_rev} · 현재 HEAD={head} · 작업 트리 변경: {changes}. board 라운드·위임 라운드 기록·run-dir 은 그대로입니다. 리뷰어 산출이 아닌 남은 변경이면 되돌린 뒤 같은 `--copy` 로 다시 돌려받고, 리뷰가 바뀐 트리를 봤으면 `pm_delegate.py ticket abandon --copy {copy} --cwd {cwd_shown} {ABANDON_ASSUME_DEAD_FLAG} {ABANDON_DISCARD_REASON_FLAG} <사유>` 로 폐기한 뒤 `ticket prepare --cluster C-<ticket-group> --role {INTERNAL_REVIEW_ROLE} {PREPARE_REOPEN_ORDINAL_FLAG} {ordinal} --cwd {cwd_shown}` 로 같은 순번을 다시 여세요"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Env;
    use crate::git::RealGit;
    use crate::tempdir::TempDir;
    use std::process::Command;

    /// 격리한 실제 git(사용자·시스템 설정 없음, `GIT_` 변수 지움).
    fn git(cwd: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = command
            .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(cwd)
            .env("HOME", cwd.join("no-gitconfig"))
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn repository(d: &TempDir) -> PathBuf {
        let root = resolve_lenient(d.path()).unwrap().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(root.join("x.py"), "x\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        root
    }

    fn real_env(d: &TempDir) -> Env {
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = Vec::new();
        for name in ["PATH", "SYSTEMROOT", "SystemRoot"] {
            if let Some(value) = std::env::var_os(name) {
                pairs.push((name.into(), value));
            }
        }
        pairs.push(("HOME".into(), d.path().join("no-gitconfig").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        Env::from_pairs(pairs)
    }

    fn review_row(base_rev: &str) -> JValue {
        let mut text = r#"{"ticket":"T-0001","ordinal":3"#.to_string();
        if !base_rev.is_empty() {
            text.push_str(&format!(r#","base_rev":"{base_rev}""#));
        }
        text.push('}');
        pm_pycompat::pyjson::loads(&text).unwrap()
    }

    /// 리뷰 돌려받기 트리 조건 — HEAD 가 같고 변경이 없을 때만 통과, 작업 트리 변경과 HEAD 바뀜은 거절, `base_rev` 없음도 거절.
    #[test]
    fn review_tree_condition_sees_worktree_changes_and_head() {
        let d = TempDir::new();
        let repo = repository(&d);
        let env = real_env(&d);
        let runner = RealGit::new(&env).unwrap();
        let head = py_strip(&git(&repo, &["rev-parse", "HEAD"])).to_string();
        let copy = repo.join("c.md");
        assert_review_tree_unchanged(&runner, &repo, &review_row(&head), &copy).unwrap();
        std::fs::write(repo.join("x.py"), "changed\n").unwrap();
        let error = assert_review_tree_unchanged(&runner, &repo, &review_row(&head), &copy).unwrap_err().to_string();
        assert!(error.contains("작업 트리 변경: M x.py.") && error.contains(&format!("준비 HEAD={head} · 현재 HEAD={head}")), "{error}");
        git(&repo, &["commit", "-qam", "next"]);
        let error = assert_review_tree_unchanged(&runner, &repo, &review_row(&head), &copy).unwrap_err().to_string();
        assert!(error.contains("작업 트리 변경: 없음.") && !error.contains(&format!("현재 HEAD={head}")), "{error}");
        let error = assert_review_tree_unchanged(&runner, &repo, &review_row(""), &copy).unwrap_err().to_string();
        assert!(error.starts_with("리뷰 라운드 돌려받기 거부 — 위임 라운드 기록 행에 base_rev 가 없습니다"), "{error}");
    }

    /// 조회 git 의 실패는 빈 값이 아니라 원인을 실은 거절이다(모르는 기준 커밋).
    #[test]
    fn cluster_git_failure_is_a_refusal_with_the_cause() {
        let d = TempDir::new();
        let repo = repository(&d);
        let env = real_env(&d);
        let runner = RealGit::new(&env).unwrap();
        let error = cluster_git(&runner, &repo, &["rev-parse", "--verify", "deadbeef"]).unwrap_err();
        let text = error.refusal().unwrap().message().to_string();
        assert!(text.starts_with("git rev-parse --verify deadbeef 실패: ") && !text.ends_with("원인 미상"), "{text}");
        assert_eq!(slot_pending_changes(&runner, &repo).unwrap(), Vec::<String>::new());
        std::fs::write(repo.join("new.txt"), "n\n").unwrap();
        assert_eq!(slot_pending_changes(&runner, &repo).unwrap(), vec!["?? new.txt".to_string()]);
    }
}

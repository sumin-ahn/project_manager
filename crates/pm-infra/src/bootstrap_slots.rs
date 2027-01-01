//! 부트스트랩의 보유 슬롯 확인 (Python `app/bootstrap_slots.py` 의 `_fix_branch_*`·`_slot_branch_exists`·`_protected_warning`·
//! `_phase0_main_reference_reason`·`_task_slot_fault`·`_task_slot_row`).
//!
//! 판정만 한다 — 엔진이 브랜치를 만들지 않는다. 브랜치 이름 후보의 git 은 `worktree_git._real_git_runner(home.root)` 꼴
//! (`Captured::worktree`)로 부르고 슬롯 폴더는 `-C <슬롯 경로>` 로 묶는다. 슬롯 결함·행은 슬롯 확인(`slot_worktree`)을 지난 폴더의
//! 갇힌 git(`worktree_git::SlotGit`)으로 읽는다. `state=creating` 갈래는 엄격 조회가 leased 행만 돌려 닿지 않는다(P6).

use crate::areas_store::{repo_base, repo_protected};
use crate::branch_name::normalize_branch_name;
use crate::env::Env;
use crate::git::{run_captured, Captured, GitRunner};
use crate::paths::{display, slot_path};
use crate::ctx::Ctx;
use crate::bootstrap_collect::slot_op_error;
use crate::slot_snapshot::{compare_slot_git, slot_head};
use crate::submodule_git::upstream_status;
use crate::worktree_git::{current_branch_at, is_dirty};
use crate::worktree_pool::slot_worktree;
use pm_core::bootstrap_report::SlotRow;
use pm_core::bootstrap_rules::{phase0_diverge_reason, FIX_BRANCH_PREFIX, FIX_BRANCH_SUFFIX_LIMIT};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::worktree_records::Lease;
use std::path::Path;

/// 첫 번호 후보(`task/<이름>-2`).
const FIRST_SUFFIX: u32 = 2;

/// 슬롯에 묶은 git 실행.
struct SlotGit<'a> {
    home: &'a Home,
    git: &'a dyn GitRunner,
    how: Captured,
    slot_dir: String,
}

impl SlotGit<'_> {
    /// `_fix_branch_ref_ok` — 정규화 결과가 원문과 같은 이름만 받는다.
    fn ref_ok(&self, branch: &str) -> Result<bool, EngineError> {
        Ok(normalize_branch_name(self.git, &self.home.root, &self.how, &self.slot_dir, branch)?.as_deref() == Some(branch))
    }

    /// `_slot_branch_exists` — `show-ref --verify --quiet refs/heads/<branch>` 가 0 이면 있다.
    fn branch_exists(&self, branch: &str) -> Result<bool, EngineError> {
        let reference = format!("refs/heads/{branch}");
        let argv = ["-C", self.slot_dir.as_str(), "show-ref", "--verify", "--quiet", reference.as_str()];
        let (code, _) = run_captured(self.git, &self.home.root, &argv, &self.how).map_err(EngineError::from)?;
        Ok(code == 0)
    }
}

/// `_protected_warning` — 보호 목록에 든 브랜치면 그 이름.
fn protected(home: &Home, repo: &str, branch: &str) -> Result<bool, EngineError> {
    Ok(!branch.is_empty() && repo_protected(home, repo)?.iter().any(|name| name == branch))
}

/// `_fix_branch_name` — 보호 목록 밖이고 git 브랜치 이름으로 유효하며 슬롯에 없는 첫 후보. 다 탈락하면 None.
fn fix_branch_name(home: &Home, slot_git: &SlotGit, repo: &str, preferred: &str) -> Result<Option<String>, EngineError> {
    let prefixed = format!("{FIX_BRANCH_PREFIX}{preferred}");
    let mut candidates = vec![preferred.to_string(), prefixed.clone()];
    candidates.extend((FIRST_SUFFIX..=FIX_BRANCH_SUFFIX_LIMIT).map(|n| format!("{prefixed}-{n}")));
    for candidate in candidates {
        if protected(home, repo, &candidate)? || !slot_git.ref_ok(&candidate)? || slot_git.branch_exists(&candidate)? {
            continue;
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

/// `_fix_branch_command(home, repo, slot, owner)` — 엔진이 브랜치를 만들고 부모를 기록하는 한 줄 명령.
pub fn fix_branch_command(home: &Home, git: &dyn GitRunner, env: &Env, repo: &str, slot: &str, owner: &str) -> Result<String, EngineError> {
    let slot_git = SlotGit { home, git, how: Captured::worktree(env)?, slot_dir: display(&slot_path(home, slot)) };
    let branch = fix_branch_name(home, &slot_git, repo, owner)?;
    let base = repo_base(home, repo)?;
    let command = format!("pm config task branch {owner} {slot}");
    let tail = format!(" --from {}", base.as_deref().filter(|b| !b.is_empty()).unwrap_or("<부모-브랜치>"));
    Ok(match branch {
        None => format!(
            "{command} <새-브랜치명>{tail}  (제안 후보 소진 — `{owner}`·`{FIX_BRANCH_PREFIX}{owner}`·`-2`…`-{FIX_BRANCH_SUFFIX_LIMIT}` 가 모두 보호목록/기존 브랜치와 충돌하거나 git 브랜치명으로 부적합합니다. 브랜치명을 직접 지정하세요.)"
        ),
        Some(branch) => format!("{command} {branch}{tail}"),
    })
}

// ── 보유 슬롯 결함과 행 ──────────────────────────────────────────────────

/// 정체성 절 head 표시의 글자 수.
const HEAD_DISPLAY_CHARS: usize = 12;

/// 슬롯 하나의 결함 — 이름표, 근거, 해소 명령.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotFault {
    pub label: &'static str,
    pub reason: String,
    pub resolve: String,
}

/// `_phase0_main_reference_reason` — 보호 브랜치를 직접 체크아웃했거나 `@{upstream}` 의 브랜치 몫(첫 `/` 뒤)이 보호 목록이면 그
/// 사유. 자기 feature 브랜치 추적과 분리 HEAD 는 통과다.
fn main_reference_reason(home: &Home, git: &crate::worktree_git::SlotGit, repo: &str) -> Result<Option<String>, PmError> {
    if let Some(branch) = current_branch_at(git)? {
        if protected(home, repo, &branch)? {
            return Ok(Some(format!("보호 브랜치 `{branch}` 를 직접 체크아웃한 상태입니다")));
        }
    }
    let (upstream, resolved) = upstream_status(git)?;
    let Some(upstream) = upstream.filter(|_| resolved) else { return Ok(None) };
    let Some((_, tracked)) = upstream.split_once('/') else { return Ok(None) };
    if protected(home, repo, tracked)? {
        return Ok(Some(format!("보호 브랜치 원격(`{upstream}`)을 origin-추적하는 상태입니다")));
    }
    Ok(None)
}

/// `_task_slot_fault(home, lease, task)` — 보유 슬롯 하나의 0단계 결함(앞 것 하나): 폴더 없음(stale), main-참조, 기록↔live 어긋남.
/// `path` 는 슬롯 확인을 지난 폴더(없으면 None)다. 해소 명령의 표기는 `pm`(main-참조는 R2-09 공용 글 그대로).
pub fn slot_fault(ctx: &Ctx, lease: &Lease, task: &str, path: Option<&Path>) -> Result<Option<SlotFault>, PmError> {
    let Some(path) = path else {
        return Ok(Some(SlotFault {
            label: "stale (슬롯 대여 기록에 lease 존재·worktree 폴더 부재)",
            reason: "슬롯 대여 기록엔 이 슬롯의 task 명의 lease 가 있으나 worktree 디렉터리가 없습니다 — 외부 삭제/미생성(클래스·엉뚱한 트리 vacuous 진입 방지).".into(),
            resolve: "pm config worktree prune-stale".into(),
        }));
    };
    let git = crate::worktree_git::SlotGit::new(ctx.git, ctx.env, path)?;
    if let Some(reason) = main_reference_reason(&ctx.home, &git, &lease.repo)? {
        return Ok(Some(SlotFault {
            label: "main-참조 (보호브랜치 직접 checkout / origin-추적)",
            reason: format!("{reason} — 이 슬롯 커밋이 canonical/보호 브랜치로 새면 공유 이력이 오염된다."),
            resolve: fix_branch_command(&ctx.home, ctx.git, ctx.env, &lease.repo, &lease.slot, task)?,
        }));
    }
    let compared = compare_slot_git(ctx, &lease.slot)?;
    if compared.fail_loud() {
        return Ok(Some(SlotFault {
            label: "기록↔live diverged (외부 개입 가능성)",
            reason: phase0_diverge_reason(&compared),
            resolve: format!("pm worktree record {}", lease.slot),
        }));
    }
    Ok(None)
}

/// `_task_slot_row(home, lease, slot)` — 정체성 절 행: branch(없으면 `(detached)`)·head 앞 12글자(없으면 `(미상)`)·dirty 와 기록↔live
/// (`unrecorded`·`diverged`·`ok`). 폴더가 없으면 branch 와 head 가 없고 dirty 가 아니다.
pub fn slot_row(ctx: &Ctx, lease: &Lease) -> Result<SlotRow, PmError> {
    let path = slot_worktree(ctx, &lease.slot).map_err(slot_op_error)?;
    let git = path.map(|path| crate::worktree_git::SlotGit::new(ctx.git, ctx.env, &path)).transpose()?;
    let (branch, head) = match &git {
        Some(git) => (current_branch_at(git)?, slot_head(git)?),
        None => (None, None),
    };
    // `status` 는 앞에서 읽은 답을 잊게 하므로 같은 것을 묻는 대조가 먼저다.
    let compared = compare_slot_git(ctx, &lease.slot)?;
    let record_live = if compared.unrecorded {
        "unrecorded"
    } else if compared.fail_loud() {
        "diverged"
    } else {
        "ok"
    };
    Ok(SlotRow {
        slot: lease.slot.clone(),
        repo: lease.repo.clone(),
        branch: branch.unwrap_or_else(|| "(detached)".into()),
        head: head.map_or_else(|| "(미상)".into(), |head| head.chars().take(HEAD_DISPLAY_CHARS).collect()),
        dirty: git.as_ref().map_or(Ok(false), is_dirty)?,
        record_live,
    })
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_bootstrap.py` 의 `_fix_branch_*` 13함수(펼침 14)와 보유 슬롯 결함·행(설계 18.2절, 19장).
    use super::*;
    use crate::git::{GitError, GitOutput};
    use crate::paths::{areas_file, home_at};
    use crate::tempdir::TempDir;
    use crate::worktree_pool::fake::{lease, ok, FakeGit, PoolHome};
    use pm_core::areas_rules::areas_new_file_text;
    use std::cell::RefCell;
    use std::time::Duration;

    /// `show-ref`(있는 브랜치만 0)와 `check-ref-format --branch`(git 이 거부하는 꼴은 1, `expand` 는 펼친 이름)만 답하는 git.
    struct RefGit {
        existing: Vec<String>,
        expand: Vec<(&'static str, &'static str)>,
        calls: RefCell<Vec<Vec<String>>>,
    }

    fn ref_name_ok(name: &str) -> bool {
        !name.is_empty() && !name.ends_with(".lock") && !name.contains("..") && !name.contains("@{")
            && !name.chars().any(|c| ":~^? *[\\\t".contains(c))
    }

    impl GitRunner for RefGit {
        fn run(&self, _cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push(args.iter().map(|arg| arg.to_string()).collect());
            match &args[2..] {
                ["show-ref", "--verify", "--quiet", reference] => {
                    let name = reference.trim_start_matches("refs/heads/");
                    ok(if self.existing.iter().any(|known| known == name) { 0 } else { 1 }, "")
                }
                ["check-ref-format", "--branch", name] if !ref_name_ok(name) => ok(1, ""),
                ["check-ref-format", "--branch", name] => {
                    let expanded = self.expand.iter().find(|(from, _)| from == name).map_or(*name, |(_, to)| *to);
                    ok(0, &format!("{expanded}\n"))
                }
                other => panic!("표에 없는 git 호출: {other:?}"),
            }
        }
    }

    struct FixHome {
        _dir: TempDir,
        home: Home,
        env: Env,
    }

    fn fix_home() -> FixHome {
        let dir = TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager/.local")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let areas = areas_file(&home).unwrap();
        std::fs::create_dir_all(areas.parent().unwrap()).unwrap();
        std::fs::write(&areas, format!("{}| X |  |  |  |  | main |  |  |\n", areas_new_file_text())).unwrap();
        FixHome { _dir: dir, home, env: Env::from_pairs(Vec::<(&str, &str)>::new()) }
    }

    fn git(existing: &[&str]) -> RefGit {
        RefGit { existing: existing.iter().map(|name| name.to_string()).collect(), expand: Vec::new(), calls: RefCell::new(Vec::new()) }
    }

    fn name(home: &FixHome, git: &RefGit, preferred: &str) -> Option<String> {
        let slot_git = SlotGit { home: &home.home, git, how: Captured::worktree(&home.env).unwrap(), slot_dir: "/s".into() };
        fix_branch_name(&home.home, &slot_git, "X", preferred).unwrap()
    }

    fn command(home: &FixHome, git: &RefGit, owner: &str) -> String {
        fix_branch_command(&home.home, git, &home.env, "X", "work/X_1", owner).unwrap()
    }

    fn exhausted() -> Vec<String> {
        let mut names = vec!["foo".to_string(), "task/foo".to_string()];
        names.extend((2..=FIX_BRANCH_SUFFIX_LIMIT).map(|n| format!("task/foo-{n}")));
        names
    }

    #[test]
    fn fix_branch_prefixes_protected_preferred() {
        assert_eq!(name(&fix_home(), &git(&[]), "main").as_deref(), Some("task/main"));
    }

    #[test]
    fn fix_branch_suffixes_when_prefixed_exists() {
        assert_eq!(name(&fix_home(), &git(&["task/main"]), "main").as_deref(), Some("task/main-2"));
    }

    #[test]
    fn fix_branch_suffix_skips_existing_numbered() {
        assert_eq!(name(&fix_home(), &git(&["task/main", "task/main-2"]), "main").as_deref(), Some("task/main-3"));
    }

    /// 평범한 이름은 그대로이고 존재 확인은 그 슬롯 폴더(`-C <슬롯>`)에서 묻는다.
    #[test]
    fn fix_branch_keeps_plain_preferred() {
        let refs = git(&["main"]);
        assert_eq!(name(&fix_home(), &refs, "foo").as_deref(), Some("foo"));
        let show = refs.calls.borrow().iter().find(|call| call[2] == "show-ref").cloned().unwrap();
        assert_eq!(show, ["-C", "/s", "show-ref", "--verify", "--quiet", "refs/heads/foo"]);
    }

    #[test]
    fn fix_branch_prefixes_existing_plain_name() {
        assert_eq!(name(&fix_home(), &git(&["foo"]), "foo").as_deref(), Some("task/foo"));
    }

    /// 안내는 엔진 한 줄 명령(R2-09 공용 글, raw git·`&&` 아님).
    #[test]
    fn fix_branch_command_is_engine_mediated() {
        let line = command(&fix_home(), &git(&[]), "main");
        assert_eq!(line, "pm config task branch main work/X_1 task/main --from main");
        assert!(!line.contains("&&") && !line.starts_with("git "));
    }

    #[test]
    fn fix_branch_name_returns_none_when_candidates_exhausted() {
        let names = exhausted();
        let refs = git(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(name(&fix_home(), &refs, "foo"), None);
    }

    /// 펼침 2(`fix:bug`, `fix~1`) — 어느 후보 꼴로도 git 브랜치 이름이 아니면 None.
    #[test]
    fn fix_branch_rejects_ref_format_invalid_candidates() {
        for task in ["fix:bug", "fix~1"] {
            assert_eq!(name(&fix_home(), &git(&[]), task), None, "{task}");
        }
    }

    #[test]
    fn fix_branch_skips_invalid_then_takes_valid_variant() {
        assert_eq!(name(&fix_home(), &git(&[]), "a.lock").as_deref(), Some("task/a.lock-2"));
    }

    #[test]
    fn fix_branch_command_invalid_task_name_asks_explicit_branch() {
        let line = command(&fix_home(), &git(&[]), "fix:bug");
        assert!(line.contains("task branch fix:bug work/X_1 <새-브랜치명> --from main") && line.contains("직접 지정"), "{line}");
        assert!(!line.split('(').next().unwrap().contains("task/fix:bug"));
    }

    #[test]
    fn fix_branch_valid_name_unaffected_by_ref_filter() {
        let home = fix_home();
        assert_eq!(name(&home, &git(&[]), "foo").as_deref(), Some("foo"));
        assert_eq!(name(&home, &git(&[]), "main").as_deref(), Some("task/main"));
    }

    #[test]
    fn fix_branch_skips_candidate_that_expands() {
        let refs = RefGit { expand: vec![("weird", "other")], ..git(&[]) };
        assert_eq!(name(&fix_home(), &refs, "weird").as_deref(), Some("task/weird"));
    }

    #[test]
    fn fix_branch_command_exhausted_asks_explicit_branch() {
        let names = exhausted();
        let line = command(&fix_home(), &git(&names.iter().map(String::as_str).collect::<Vec<_>>()), "foo");
        assert!(line.contains("task branch foo work/X_1 <새-브랜치명> --from main") && line.contains("직접 지정"), "{line}");
        assert!(!line.contains(&format!("task/foo-{FIX_BRANCH_SUFFIX_LIMIT} --from")));
    }

    // ── 보유 슬롯 결함·행 ──

    fn pool() -> PoolHome {
        let home = PoolHome::new();
        let areas = areas_file(&home.home).unwrap();
        std::fs::create_dir_all(areas.parent().unwrap()).unwrap();
        std::fs::write(&areas, format!("{}| R |  |  |  |  | main |  |  |\n", areas_new_file_text())).unwrap();
        home
    }

    fn upstream(name: &'static str) -> impl Fn(&[&str]) -> Option<Result<GitOutput, GitError>> {
        move |args| (args == ["rev-parse", "--abbrev-ref", "@{upstream}"]).then(|| ok(0, &format!("{name}\n")))
    }

    /// 폴더 없음은 stale, 보호 브랜치 직접 체크아웃·보호 브랜치 원격 추적은 main-참조(해소는 R2-09 명령), 자기 feature 브랜치 추적은
    /// 통과다(Python `test_protected_upstream_tracking_blocks_entry`·`test_feature_branch_upstream_passes` 의 판정 몫).
    #[test]
    fn slot_fault_stale_and_main_reference() {
        let home = pool();
        let row = lease("work/R_1", "R", "t1", "leased");
        home.seed(std::slice::from_ref(&row));
        let path = home.make_slot("work/R_1");
        let git = FakeGit::new();
        let stale = slot_fault(&home.ctx(&git), &row, "t1", None).unwrap().unwrap();
        assert_eq!((stale.label, stale.resolve.as_str()), ("stale (슬롯 대여 기록에 lease 존재·worktree 폴더 부재)", "pm config worktree prune-stale"));
        assert!(git.calls.borrow().is_empty());
        let checked_out = FakeGit::new().with_head("main").on(|args| (args[0] == "-C").then(|| ok(1, "")));
        let fault = slot_fault(&home.ctx(&checked_out), &row, "t1", Some(&path)).unwrap().unwrap();
        assert_eq!(fault.label, "main-참조 (보호브랜치 직접 checkout / origin-추적)");
        assert!(fault.reason.starts_with("보호 브랜치 `main` 를 직접 체크아웃한 상태입니다 — "), "{}", fault.reason);
        assert!(fault.resolve.starts_with("pm config task branch t1 work/R_1 "), "{}", fault.resolve);
        let tracking = FakeGit::new().with_head("feat").on(upstream("origin/main"));
        let fault = slot_fault(&home.ctx(&tracking), &row, "t1", Some(&path)).unwrap().unwrap();
        assert!(fault.reason.starts_with("보호 브랜치 원격(`origin/main`)을 origin-추적하는 상태입니다"), "{}", fault.reason);
        let feature = FakeGit::new().with_head("feat").on(upstream("origin/feat"));
        assert_eq!(slot_fault(&home.ctx(&feature), &row, "t1", Some(&path)).unwrap(), None);
    }

    /// 기록↔live 어긋남은 대여 기록 복사본 해소 명령 `pm worktree record <슬롯>` 과 R5-01 사유 글이다.
    #[test]
    fn slot_fault_diverged_points_at_record() {
        let home = pool();
        let mut row = lease("work/R_1", "R", "t1", "leased");
        row.git = Some(pm_pycompat::pyjson::loads(r#"{"branch": "old", "head": "abc"}"#).unwrap());
        home.seed(std::slice::from_ref(&row));
        let path = home.make_slot("work/R_1");
        let git = FakeGit::new().with_head("feat");
        let fault = slot_fault(&home.ctx(&git), &row, "t1", Some(&path)).unwrap().unwrap();
        assert_eq!((fault.label, fault.resolve.as_str()), ("기록↔live diverged (외부 개입 가능성)", "pm worktree record work/R_1"));
        assert!(fault.reason.starts_with("기록 branch `old` ≠ live branch `feat`"), "{}", fault.reason);
    }

    /// 정체성 절 행 — 분리 HEAD 는 `(detached)`, head 는 앞 12글자, 기록 없는 행은 `unrecorded`.
    #[test]
    fn slot_row_marks_detached_head_and_record() {
        let home = pool();
        let row = lease("work/R_1", "R", "t1", "leased");
        home.seed(std::slice::from_ref(&row));
        home.make_slot("work/R_1");
        let git = FakeGit::new();
        let shown = slot_row(&home.ctx(&git), &row).unwrap();
        assert_eq!((shown.branch.as_str(), shown.head.as_str(), shown.dirty, shown.record_live), ("(detached)", "abc123000000", false, "unrecorded"));
    }

    /// 보이지 않는 값(stash 목록, 부모 기록)은 읽지 않아 그것이 깨져 있어도 줄이 나온다. 보이는 값을 읽지 못하면 멈춘다. 폴더가 없으면 git 을 부르지 않는다.
    #[test]
    fn a_slot_row_reads_only_what_it_shows() {
        let home = pool();
        let row = lease("work/R_1", "R", "t1", "leased");
        home.seed(std::slice::from_ref(&row));
        let gone = FakeGit::new();
        let shown = slot_row(&home.ctx(&gone), &row).unwrap();
        assert_eq!((shown.branch.as_str(), shown.head.as_str(), shown.dirty), ("(detached)", "(미상)", false));
        assert!(gone.calls.borrow().is_empty());
        home.make_slot("work/R_1");
        let broken = |bad: &'static [&'static str]| FakeGit::new().with_head("feat").on(move |args| args.starts_with(bad).then(|| ok(128, "")));
        for hidden in [&["stash"][..], &["config", "--get-regexp"]] {
            let git = broken(hidden);
            git.dirty.set(true);
            let shown = slot_row(&home.ctx(&git), &row).unwrap();
            assert_eq!((shown.branch.as_str(), shown.dirty), ("feat", true), "{hidden:?}");
            assert!(!git.did(hidden), "{hidden:?}");
        }
        for (read, argv) in [(&["symbolic-ref"][..], "'symbolic-ref', '-q', 'HEAD'"), (&["rev-parse"], "'rev-parse', '-q', '--verify', 'HEAD'"), (&["status"], "'status', '--porcelain'")] {
            let PmError::Engine(error) = slot_row(&home.ctx(&broken(read)), &row).unwrap_err() else { panic!("엔진 오류여야 한다") };
            assert!(error.detail.contains(argv), "{}", error.detail);
        }
    }
}

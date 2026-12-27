//! 슬롯 기록과 git 상태의 조회 결과 (Python `app/worktree_status.py` 의 `slot_git_status`·`status`).
//!
//! 조회만 한다. 대여 기록은 행 읽기(스스로 잠금)뿐이고 잠금 안 git 은 없다. 저장소 공용 값(부모 기록, stash 제목, 부모 이름별 비교
//! ref)은 저장소마다 한 번 읽는다(`RepoReads`).

use crate::branch_store::{shared_parent_records, shared_stash_subjects, slot_parent_status, SharedLookups};
use crate::ctx::Ctx;
use crate::lease_store::session_name;
use crate::paths::normalize_slot;
use crate::pool_store::{read_lease, slot_role, slots_for_task};
use crate::slot_snapshot::slot_head;
use crate::sparse_checkout::slot_folders;
use crate::submodule_git::submodule_statuses;
use crate::worktree_git::{current_branch_at, is_dirty, SlotGit};
use crate::worktree_pool::{slot_worktree, SlotOpError};
use pm_core::slot_git_rules::{branch_stash_count, children_of};
use pm_core::worktree_records::{SubmoduleStatus, LEASE_ROLE_READONLY};
use pm_pycompat::pyjson::JValue;

/// 여러 슬롯을 한 번에 그릴 때 저장소(행이 없으면 슬롯)마다 한 번 읽는 값.
#[derive(Debug, Default)]
pub struct RepoReads(Vec<(String, SharedLookups)>);

impl RepoReads {
    fn shared(&mut self, key: &str) -> &mut SharedLookups {
        if let Some(index) = self.0.iter().position(|(known, _)| known == key) {
            return &mut self.0[index].1;
        }
        self.0.push((key.to_string(), SharedLookups::default()));
        &mut self.0.last_mut().expect("방금 더했다").1
    }
}

fn text(value: Option<String>) -> JValue {
    value.map_or(JValue::Null, JValue::Str)
}

fn count(value: usize) -> JValue {
    JValue::Int(i128::try_from(value).expect("usize 는 i128 안"))
}

fn object(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

/// `SubmoduleStatus` 의 칸(Python 객체 속성 순서).
pub fn submodule_value(status: &SubmoduleStatus) -> JValue {
    object(vec![
        ("path", JValue::Str(status.path.clone())),
        ("kind", JValue::Str(status.kind.clone())),
        ("warning", JValue::Bool(status.warning)),
        ("dirty", JValue::Bool(status.dirty)),
    ])
}

/// `slot_git_status(home, slot, repo_reads=)` — branch·head·parent·children·stashes·folders·dirty. 슬롯 폴더가 없으면 빈 꼴, `.git`
/// 없는 폴더는 엔진 오류(설계 D2).
pub fn slot_git_status(ctx: &Ctx, slot: &str, repo_reads: &mut RepoReads) -> Result<JValue, SlotOpError> {
    let Some(path) = slot_worktree(ctx, slot)? else {
        return Ok(object(vec![
            ("slot", JValue::Str(slot.to_string())),
            ("branch", JValue::Null),
            ("head", JValue::Null),
            ("parent", JValue::Null),
            ("children", JValue::Arr(Vec::new())),
            ("stashes", count(0)),
            ("dirty", JValue::Bool(false)),
            ("folders", JValue::Null),
        ]));
    };
    let git = SlotGit::new(ctx.git, ctx.env, &path)?;
    let lease = read_lease(&ctx.home, slot)?;
    let readonly = lease.as_ref().is_some_and(|lease| lease.role == LEASE_ROLE_READONLY);
    let shared = repo_reads.shared(lease.as_ref().map_or(slot, |lease| lease.repo.as_str()));
    let branch = current_branch_at(&git)?;
    let head = slot_head(&git)?;
    let parent = slot_parent_status(&git, branch.as_deref(), lease.as_ref(), shared)?.map(|parent| {
        let number = |value: Option<u64>| value.map_or(JValue::Null, |n| JValue::Int(i128::from(n)));
        object(vec![
            ("name", JValue::Str(parent.name)),
            ("fork", parent.fork),
            ("ref", text(parent.reference)),
            ("ahead", number(parent.ahead)),
            ("behind", number(parent.behind)),
        ])
    });
    let children = match branch.as_deref().filter(|_| !readonly) {
        Some(work_branch) => children_of(shared_parent_records(shared, &git)?, work_branch),
        None => Vec::new(),
    };
    let stashes = match branch.as_deref() {
        Some(branch) => branch_stash_count(shared_stash_subjects(shared, &git)?, branch),
        None => 0,
    };
    let folders = slot_folders(ctx, slot)?;
    let dirty = is_dirty(&git)?;
    Ok(object(vec![
        ("slot", JValue::Str(slot.to_string())),
        ("branch", text(branch)),
        ("head", text(head)),
        ("parent", parent.unwrap_or(JValue::Null)),
        ("children", JValue::Arr(children.into_iter().map(JValue::Str).collect())),
        ("stashes", count(stashes)),
        ("folders", folders.map_or(JValue::Null, |folders| JValue::Arr(folders.into_iter().map(JValue::Str).collect()))),
        ("dirty", JValue::Bool(dirty)),
    ]))
}

/// `status(home, task=, slot=)` — 슬롯 > task > 기본 세션의 leased 슬롯마다 `slot_git_status` 에 `role`·`submodules` 를 붙인 행.
/// 기본 세션이 정해지지 않으면(설계 D3) 빈 목록이다.
pub fn status(ctx: &Ctx, task: Option<&str>, slot: Option<&str>) -> Result<Vec<JValue>, SlotOpError> {
    let slots: Vec<String> = match (slot, task) {
        (Some(slot), _) => vec![normalize_slot(&ctx.home, slot)?],
        (None, Some(task)) => slots_for_task(&ctx.home, task)?.into_iter().map(|lease| lease.slot).collect(),
        (None, None) => match session_name(&ctx.home, ctx.env, None)? {
            Some(session) => slots_for_task(&ctx.home, &session)?.into_iter().map(|lease| lease.slot).collect(),
            None => Vec::new(),
        },
    };
    let mut repo_reads = RepoReads::default();
    let mut rows = Vec::new();
    for slot in slots {
        let mut row = slot_git_status(ctx, &slot, &mut repo_reads)?;
        let role = slot_role(&ctx.home, &slot)?;
        let submodules = match slot_worktree(ctx, &slot)? {
            Some(path) => submodule_statuses(&SlotGit::new(ctx.git, ctx.env, &path)?, &slot)?.iter().map(submodule_value).collect(),
            None => Vec::new(),
        };
        if let JValue::Obj(pairs) = &mut row {
            pairs.push(("role".to_string(), JValue::Str(role)));
            pairs.push(("submodules".to_string(), JValue::Arr(submodules)));
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py` 의 `slot_git_status`·`status` 시험(설계 시험 대응표 `worktree_status::tests`, submodule 분류
    //! 갈래는 실제 git 시험 `slot_ops_real_git`)과 설계 D3.
    use super::*;
    use crate::env::Env;
    use crate::worktree_pool::fake::*;
    use pm_pycompat::pyjson::{dumps, JsonLayout};

    #[test]
    fn slot_git_status_clean_no_submodules() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        let git = FakeGit::new().with_head("feat");
        git.config.borrow_mut().push(("branch.child.pm-parent".into(), "feat".into()));
        git.config.borrow_mut().push(("branch.child.pm-fork".into(), "f".into()));
        let row = slot_git_status(&home.ctx(&git), "work/R_1", &mut RepoReads::default()).unwrap();
        assert_eq!(
            dumps(&row, JsonLayout::OneLine),
            format!(r#"{{"slot": "work/R_1", "branch": "feat", "head": "{HEAD_SHA}", "parent": null, "children": ["child"], "stashes": 0, "folders": null, "dirty": false}}"#)
        );
        assert!(!git.did(&["submodule"]), "submodule 은 status 가 붙인다");
    }

    #[test]
    fn missing_folder_row_and_shared_reads_once_per_repo() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t1", "leased"), lease("work/R_3", "R", "t1", "leased")]);
        let git = FakeGit::new().with_head("feat");
        let rows = status(&home.ctx(&git), Some("t1"), None).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].get("branch"), Some(&JValue::Null));
        assert_eq!(rows[0].get("role"), Some(&JValue::Str("work".into())));
        let regexp_reads = git.argvs().iter().filter(|args| args.first().map(String::as_str) == Some("config") && args.get(1).map(String::as_str) == Some("--get-regexp")).count();
        assert_eq!(regexp_reads, 1, "부모 기록은 저장소마다 한 번");
        let stash_reads = git.argvs().iter().filter(|args| args.starts_with(&["stash".to_string()])).count();
        assert_eq!(stash_reads, 1);
    }

    /// 바꿔 옮김 아닌 다른 동작 D3: 무인자 status 는 세션이 정해지지 않으면 빈 목록, 정해지면 그 세션의 leased 슬롯.
    #[test]
    fn status_no_arg_uses_session() {
        let mut home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t2", "leased")]);
        let git = FakeGit::new();
        assert!(status(&home.ctx(&git), None, None).unwrap().is_empty());
        assert!(git.calls.borrow().is_empty());
        home.env = Env::from_pairs([("PM_SESSION_NAME", "t1")]);
        let rows = status(&home.ctx(&git), None, None).unwrap();
        assert_eq!(rows.iter().map(|row| row.get("slot").cloned().unwrap()).collect::<Vec<_>>(), [JValue::Str("work/R_1".into())]);
        let single = status(&home.ctx(&git), None, Some("R_1")).unwrap();
        assert_eq!(single.len(), 1);
        assert!(status(&home.ctx(&git), None, Some("../x")).is_err());
    }

    /// Python `test_slot_git_status_failed_shared_read_is_retried_by_the_next_slot`: 저장소 공용 값 읽기가 한 슬롯에서 실패하면 그
    /// 슬롯만 `BranchParentError` 이고, 같은 `RepoReads` 를 쓰는 다음 슬롯이 다시 읽는다(빈 값으로 대신하지 않는다).
    #[test]
    fn failed_shared_read_is_retried_by_the_next_slot() {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.make_slot("work/R_2");
        home.seed(&[lease("work/R_1", "R", "job", "leased"), lease("work/R_2", "R", "job", "leased")]);
        let mut repo_reads = RepoReads::default();
        let parented = |git: FakeGit| {
            git.config.borrow_mut().push(("branch.feat.pm-parent".into(), "main".into()));
            git.config.borrow_mut().push(("branch.feat.pm-fork".into(), "f0".into()));
            git
        };
        let broken = parented(FakeGit::new().with_head("feat").on(|args| args.starts_with(&["config", "--get-regexp"]).then(|| ok(128, "fatal: bad config file\n"))));
        let error = slot_git_status(&home.ctx(&broken), "work/R_1", &mut repo_reads).unwrap_err();
        assert_eq!(error.refusal().map(|refusal| refusal.type_name()), Some("BranchParentError"), "{error}");
        let healthy = parented(FakeGit::new().with_head("feat"));
        let row = slot_git_status(&home.ctx(&healthy), "work/R_2", &mut repo_reads).unwrap();
        assert_eq!(row.get("parent").and_then(|parent| parent.get("name")), Some(&JValue::Str("main".into())));
        assert!(healthy.did(&["config", "--get-regexp"]) && healthy.did(&["stash", "list"]));
    }

    /// Python `test_populated_active_submodules_add_no_classification_probes`: 채워진 submodule(작업 트리 표지 `.git` 이 있다)만 있으면
    /// 분류 조회(`ls-files -t`, `--show-prefix`)가 없고 폴더 제한 설정은 한 번만 묻는다.
    #[test]
    fn populated_active_submodules_add_no_classification_probes() {
        let home = PoolHome::new();
        let sub = home.make_slot("work/R_1").join("a").join("subm");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: x\n").unwrap();
        home.seed(&[lease("work/R_1", "R", "t1", "leased")]);
        let git = FakeGit { submodule_status: format!(" {} a/subm\n", "a".repeat(40)), ..FakeGit::new() };
        let rows = status(&home.ctx(&git), None, Some("work/R_1")).unwrap();
        assert_eq!(rows[0].get("submodules").map(|subs| dumps(subs, JsonLayout::OneLine)).as_deref(), Some(r#"[{"path": "a/subm", "kind": "dev-ahead", "warning": false, "dirty": false}]"#));
        assert!(git.did(&["submodule", "status"]));
        assert!(!git.argvs().iter().any(|args| args.starts_with(&["ls-files".to_string(), "-t".to_string()]) || args.contains(&"--show-prefix".to_string())));
        assert_eq!(git.argvs().iter().filter(|args| *args == &["config", "--type=bool", "--get", "core.sparseCheckout"]).count(), 1);
    }
}

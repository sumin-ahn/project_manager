//! 핸드오프 `[0/7]` 커밋 안 한 변경 확인 (Python `cli/handoff_dirty.py`).
//!
//! 판정 트리는 PM 홈과 보유 슬롯 가운데 폴더가 있는 것(대여 기록 차례, 같은 경로는 한 번)이고, 트리마다 등록된 submodule 작업
//! 트리까지 본다. 슬롯 쪽 변경은 `--force-handoff` 만 넘고, 그 밖(PM 홈 등)은 `--ack-dirty` 사유나 `--auto-trigger` 로 넘는다.
//! 미리보기는 막지 않는다. git 실패는 "판정 불가" 경고가 아니라 엔진 오류다(설계 12.2절, K2). 폴더 없는 보유 슬롯은 판정 트리에서
//! 빼고 "폴더 없음" 줄을 낸다(K1, PM 홈을 대신 판정하지 않는다).

use crate::ctx::Ctx;
use crate::handoff::{HandoffRequest, HeldSlot};
use crate::handoff_git::{tree_dirty_paths, tree_submodule_paths};
use crate::paths::{display, slot_folder};
use pm_core::exit::PmError;
use pm_core::handoff_text::{build_dirty_ack_note, force_handoff_entry_note, format_dirty_paths};
use pm_pycompat::pyfmt::py_repr_str;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// `[0/7]` 결과 — 통과(log 항목에 적을 사유가 있으면 그 글) 또는 막힘(막는 글은 이미 냈다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirtyOutcome {
    Pass { ack_note: Option<String> },
    Blocked,
}

/// 판정 트리 하나와 그 트리가 보유 슬롯이면 슬롯 이름.
struct JudgedTree {
    path: PathBuf,
    slot: Option<String>,
}

/// PM 홈과 폴더 있는 보유 슬롯(같은 경로는 처음 것만). PM 홈과 같은 경로의 슬롯은 슬롯 트리가 아니다.
fn judged_trees(ctx: &Ctx, held: &[HeldSlot]) -> Vec<JudgedTree> {
    let mut trees = vec![JudgedTree { path: ctx.home.root.clone(), slot: None }];
    for slot in held {
        let Some(path) = &slot.worktree else { continue };
        if trees.iter().any(|tree| &tree.path == path) {
            continue;
        }
        trees.push(JudgedTree { path: path.clone(), slot: Some(slot.slot.clone()) });
    }
    trees
}

/// 트리 하나의 남은 변경(submodule 안 경로는 `<submodule>/` 를 붙인다, 처음 차례 중복 제거)과 판정한 트리 수.
fn tree_changes(ctx: &Ctx, tree: &std::path::Path) -> Result<(Vec<String>, usize), PmError> {
    let mut paths = tree_dirty_paths(ctx.git, tree)?;
    let mut judged = 1;
    for submodule in tree_submodule_paths(ctx.git, tree)? {
        let sub_tree = slot_folder(tree, &submodule);
        let sub_paths = tree_dirty_paths(ctx.git, &sub_tree)?;
        judged += 1;
        let prefix = submodule.trim_end_matches('/');
        paths.extend(sub_paths.iter().map(|path| format!("{prefix}/{}", path.trim_start_matches('/'))));
    }
    let mut seen = BTreeSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    Ok((paths, judged))
}

/// `_dirty_tree_check` — 첫 쓰기 전에 남은 변경을 판정한다. 막는 글은 표준 오류, 그 밖의 줄은 표준 출력이다.
pub fn dirty_tree_check(ctx: &Ctx, held: &[HeldSlot], request: &HandoffRequest) -> Result<DirtyOutcome, PmError> {
    let out = ctx.out;
    for slot in held.iter().filter(|slot| slot.worktree.is_none()) {
        out.line(&format!(
            "  · 슬롯 {} 의 폴더가 없다 ({}) — 커밋 안 한 변경을 볼 작업 트리가 없다.",
            py_repr_str(&slot.slot),
            display(&crate::paths::slot_path(&ctx.home, &slot.slot))
        ));
    }
    let ack = request.ack_dirty.as_ref().map(|reason| reason.as_str());
    let mut dirty: Vec<(JudgedTree, Vec<String>)> = Vec::new();
    let mut judged_count = 0;
    for tree in judged_trees(ctx, held) {
        let (paths, judged) = tree_changes(ctx, &tree.path)?;
        judged_count += judged;
        if !paths.is_empty() {
            dirty.push((tree, paths));
        }
    }
    if dirty.is_empty() {
        if ack.is_some() {
            out.line("  --ack-dirty 무시 — 판정 결과 clean(기록할 남은 변경 없음).");
        }
        if request.force_handoff {
            out.line("  --force-handoff 무시 — 판정 결과 clean(유지할 슬롯 없음).");
        }
        out.line(&format!("  ✓ clean — 미커밋/untracked 없음 (판정 트리 {judged_count}개)."));
        return Ok(DirtyOutcome::Pass { ack_note: None });
    }
    let dirty_count: usize = dirty.iter().map(|(_, paths)| paths.len()).sum();
    out.line(&format!("  남은 미커밋 변경 {dirty_count}건 (판정 트리 {judged_count}개):"));
    for (tree, paths) in &dirty {
        out.line(&format!("  ▷ {} — {}건:", display(&tree.path), paths.len()));
        for line in format_dirty_paths(paths) {
            out.line(&line);
        }
    }
    let dirty_slots: Vec<&str> = dirty.iter().filter_map(|(tree, _)| tree.slot.as_deref()).collect();
    let other_count: usize = dirty.iter().filter(|(tree, _)| tree.slot.is_none()).map(|(_, paths)| paths.len()).sum();
    if request.force_handoff && dirty_slots.is_empty() {
        out.line("  --force-handoff 무시 — 커밋 안 한 변경이 있는 슬롯 없음(유지할 슬롯 없음).");
    }
    let kept: &[&str] = if request.force_handoff { &dirty_slots } else { &[] };
    let mut notes = Vec::new();
    if !kept.is_empty() {
        notes.push(force_handoff_entry_note(&kept.join(", ")));
    }
    if other_count > 0 {
        if let Some(reason) = ack {
            notes.push(build_dirty_ack_note(reason, other_count, false));
        } else if request.auto_trigger {
            notes.push(build_dirty_ack_note("", other_count, true));
        }
    }
    let note = (!notes.is_empty()).then(|| notes.join(" · "));
    if request.dry_run {
        out.line("  [dry-run] 판정 결과 미리보기 — 차단하지 않는다.");
        return Ok(DirtyOutcome::Pass { ack_note: note });
    }
    if !dirty_slots.is_empty() && !request.force_handoff {
        out.err_line(&format!(
            concat!(
                "\n[중단] 슬롯 {} 에 커밋 안 한 변경이 있다 — 사용자에게 물어라: 커밋할까요? 강제 핸드오프할까요?\n",
                "  커밋: 그 슬롯에서 커밋한 뒤 핸드오프를 다시 실행한다.\n",
                "  강제 핸드오프: `--force-handoff` 를 붙여 다시 실행한다 — 커밋 없이 핸드오프 기록만 하고 변경은 제자리에 둔다(entry 에 적는다).\n",
                "  log/current.md·pm_state.md 어떤 것도 건드리지 않는다."
            ),
            dirty_slots.join(", ")
        ));
        return Ok(DirtyOutcome::Blocked);
    }
    if !kept.is_empty() {
        out.line(&format!("  ⚠ --force-handoff — 커밋 안 한 변경을 두고 나간다: {}", kept.join(", ")));
    }
    let note_text = note.clone().unwrap_or_default();
    if other_count > 0 && ack.is_some() {
        out.line(&format!("  ⚠ --ack-dirty override — 사유를 handoff entry 에 기록한다: {note_text}"));
    } else if other_count > 0 && request.auto_trigger {
        out.err_line(&format!(
            "  ⚠ 사용자 명시 핸드오프 호환 신호(--auto-trigger) — dirty를 차단하지 않고 사유를 자동 기록한다: {note_text} 다음 세션이 이 남은 변경을 먼저 처리해야 한다."
        ));
    } else if other_count > 0 {
        out.err_line(&format!(
            "\n[중단] 핸드오프 시작 시점에 남은 미커밋 변경 {other_count}건 — 핸드오프 불가. 세션 산출물을 먼저 커밋하라(티켓 산출은 티켓별 커밋이 관례). \
의도적으로 두고 나간다면 `--ack-dirty \"<사유>\"` 로 사유를 남겨라. log/current.md·pm_state.md 어떤 것도 건드리지 않는다."
        ));
        return Ok(DirtyOutcome::Blocked);
    } else if ack.is_some() {
        out.line("  --ack-dirty 무시 — 슬롯 밖 남은 미커밋 변경 없음(슬롯 쪽은 --force-handoff 몫).");
    }
    Ok(DirtyOutcome::Pass { ack_note: note })
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_handoff_dirty_check.py` 의 판정 시험 16함수(설계 18.2절: 옮김 13, 바꿔 옮김 3)와 새 시험 하나(표 12-1 의
    //! git 실패 자리는 모두 엔진 오류).
    use super::*;
    use crate::git::{GitError, GitOutput, GitRunner, RealGit};
    use crate::handoff::testhome::{both, request, HandoffHome, SLOT, TASK};
    use crate::handoff::AckReason;
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    /// 트리 하나의 가짜 답 — (종료 코드, 표준 출력).
    #[derive(Clone)]
    struct Answers {
        tracked: (i32, String),
        untracked: (i32, String),
        head: i32,
        staged: (i32, String),
        submodules: (i32, String),
    }

    fn clean() -> Answers {
        Answers { tracked: (0, String::new()), untracked: (0, String::new()), head: 0, staged: (0, String::new()), submodules: (0, String::new()) }
    }

    fn dirty(paths: &[&str]) -> Answers {
        Answers { untracked: (0, paths.iter().map(|path| format!("{path}\n")).collect()), ..clean() }
    }

    /// 작업 폴더마다 답이 다른 가짜 실행기. 표 밖 작업 폴더·인자는 패닉이다.
    struct TreeGit(HashMap<PathBuf, Answers>);

    impl GitRunner for TreeGit {
        fn run(&self, cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            let answers = self.0.get(cwd).unwrap_or_else(|| panic!("모르는 트리: {}", display(cwd)));
            let (code, stdout) = match args {
                ["diff", "--name-only", "--ignore-submodules=none", "HEAD"] => answers.tracked.clone(),
                ["ls-files", "--others", "--exclude-standard"] => answers.untracked.clone(),
                ["rev-parse", "--verify", "--quiet", "HEAD"] => (answers.head, String::new()),
                ["diff", "--cached", "--name-only"] => answers.staged.clone(),
                ["submodule", "status", "--recursive"] => answers.submodules.clone(),
                other => panic!("모르는 인자: {other:?}"),
            };
            Ok(GitOutput { code, stdout, stderr: "fatal: x\n".into() })
        }
    }

    fn held(home: &HandoffHome) -> Vec<HeldSlot> {
        vec![HeldSlot { slot: SLOT.into(), repo: "code".into(), worktree: Some(home.slot.clone()) }]
    }

    fn with_ack(dry_run: bool, ack: Option<&str>, force: bool, auto: bool) -> HandoffRequest {
        let mut request = request(dry_run);
        request.ack_dirty = ack.and_then(AckReason::new);
        request.force_handoff = force;
        request.auto_trigger = auto;
        request
    }

    struct Checked {
        outcome: Result<DirtyOutcome, PmError>,
        out: String,
        err: String,
    }

    fn check_with(home: &HandoffHome, git: &dyn GitRunner, held: &[HeldSlot], request: &HandoffRequest) -> Checked {
        let (out, stdout, stderr) = both();
        let outcome = dirty_tree_check(&home.ctx(git, &out), held, request);
        Checked { outcome, out: stdout.text(), err: stderr.text() }
    }

    fn check(home: &HandoffHome, request: &HandoffRequest) -> Checked {
        let git = RealGit::new(&home.env).unwrap();
        check_with(home, &git, &held(home), request)
    }

    fn passed(note: Option<&str>) -> DirtyOutcome {
        DirtyOutcome::Pass { ack_note: note.map(str::to_string) }
    }

    fn outcome(checked: &Checked) -> &DirtyOutcome {
        checked.outcome.as_ref().unwrap_or_else(|error| panic!("{error:?}"))
    }

    #[test]
    fn dirty_tree_blocks_with_rc1_and_file_list() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &request(false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert_eq!(checked.out, format!("  남은 미커밋 변경 1건 (판정 트리 2개):\n  ▷ {} — 1건:\n    notes.txt\n", display(home.root())));
        assert!(checked.err.starts_with("\n[중단] 핸드오프 시작 시점에 남은 미커밋 변경 1건 — 핸드오프 불가."), "{}", checked.err);
    }

    #[test]
    fn task_mode_check_covers_held_slots() {
        let home = HandoffHome::new();
        std::fs::write(home.slot.join("work.txt"), "x\n").unwrap();
        let checked = check(&home, &request(false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert!(checked.out.contains(&format!("  ▷ {} — 1건:\n    work.txt\n", display(&home.slot))), "{}", checked.out);
        assert!(checked.err.starts_with("\n[중단] 슬롯 work/code_1 에 커밋 안 한 변경이 있다 — 사용자에게 물어라: 커밋할까요? 강제 핸드오프할까요?\n  커밋: "), "{}", checked.err);
    }

    #[test]
    fn ack_dirty_does_not_pass_slot_changes() {
        let home = HandoffHome::new();
        std::fs::write(home.slot.join("work.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(false, Some("사유"), false, false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert!(checked.err.contains("[중단] 슬롯 work/code_1"));
    }

    #[test]
    fn force_handoff_with_home_ack_stamps_both_notes() {
        let home = HandoffHome::new();
        std::fs::write(home.slot.join("work.txt"), "x\n").unwrap();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(false, Some("사유"), true, false));
        let note = "커밋 안 한 변경 있음, 슬롯 유지: work/code_1 · 사유 (미커밋 1건 — `--ack-dirty` override).";
        assert_eq!(outcome(&checked), &passed(Some(note)));
        assert!(checked.out.contains("  ⚠ --force-handoff — 커밋 안 한 변경을 두고 나간다: work/code_1\n"));
        assert!(checked.out.contains(&format!("  ⚠ --ack-dirty override — 사유를 handoff entry 에 기록한다: {note}\n")));
    }

    #[test]
    fn force_handoff_does_not_pass_pm_home_changes() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(false, None, true, false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert!(checked.out.contains("  --force-handoff 무시 — 커밋 안 한 변경이 있는 슬롯 없음(유지할 슬롯 없음).\n"));
    }

    #[test]
    fn ack_dirty_on_clean_tree_stamps_nothing() {
        let home = HandoffHome::new();
        let checked = check(&home, &with_ack(false, Some("사유"), true, false));
        assert_eq!(outcome(&checked), &passed(None));
        assert_eq!(
            checked.out,
            concat!(
                "  --ack-dirty 무시 — 판정 결과 clean(기록할 남은 변경 없음).\n",
                "  --force-handoff 무시 — 판정 결과 clean(유지할 슬롯 없음).\n",
                "  ✓ clean — 미커밋/untracked 없음 (판정 트리 2개).\n"
            )
        );
    }

    #[test]
    fn auto_trigger_warns_and_stamps_instead_of_blocking() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(false, None, false, true));
        let note = "사용자 명시 핸드오프 호환 신호 — dirty 1건 잔존 (`--auto-trigger`·차단하지 않음).";
        assert_eq!(outcome(&checked), &passed(Some(note)));
        assert!(checked.err.contains(&format!("자동 기록한다: {note} 다음 세션이")), "{}", checked.err);
    }

    #[test]
    fn auto_trigger_ack_reason_wins_over_default() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(false, Some("직접 사유"), false, true));
        assert_eq!(outcome(&checked), &passed(Some("직접 사유 (미커밋 1건 — `--ack-dirty` override).")));
        assert!(checked.err.is_empty());
    }

    /// `test_env_noninteractive_does_not_degrade_check` (4) — `PM_NONINTERACTIVE` 값은 판정을 바꾸지 않는다.
    #[test]
    fn env_noninteractive_does_not_degrade_check() {
        let home = HandoffHome::new();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        for value in ["1", "true", "yes", ""] {
            let pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = home
                .env
                .iter()
                .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
                .chain([("PM_NONINTERACTIVE".into(), value.into())])
                .collect();
            let env = crate::env::Env::from_pairs(pairs);
            let git = RealGit::new(&env).unwrap();
            let (out, _, _) = both();
            let mut ctx = home.ctx(&git, &out);
            ctx.env = &env;
            assert_eq!(dirty_tree_check(&ctx, &held(&home), &request(false)).unwrap(), DirtyOutcome::Blocked, "{value:?}");
        }
    }

    #[test]
    fn dry_run_previews_dirty_without_blocking() {
        let home = HandoffHome::new();
        std::fs::write(home.slot.join("work.txt"), "x\n").unwrap();
        std::fs::write(home.root().join("notes.txt"), "x\n").unwrap();
        let checked = check(&home, &with_ack(true, Some("y"), true, false));
        assert!(matches!(outcome(&checked), DirtyOutcome::Pass { ack_note: Some(_) }));
        assert!(checked.out.contains("  남은 미커밋 변경 2건 (판정 트리 2개):") && checked.out.ends_with("  [dry-run] 판정 결과 미리보기 — 차단하지 않는다.\n"));
        assert!(checked.err.is_empty());
    }

    /// 슬롯의 `vendor/sub` 에 작업 트리 표지(`.git` 파일)를 두고 그 폴더를 돌려준다 — `submodule status` 의 ` ` 항목은 표지가 있어야
    /// 꺼내진 것으로 읽는다(`submodule_entries`).
    fn populated_sub(home: &HandoffHome) -> PathBuf {
        let sub = home.slot.join("vendor").join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: x\n").unwrap();
        sub
    }

    /// 가짜 실행기 홈 — PM 홈과 슬롯 트리의 답.
    fn tree_git(home: &HandoffHome, root: Answers, slot: Answers) -> TreeGit {
        TreeGit(HashMap::from([(home.root().to_path_buf(), root), (home.slot.clone(), slot)]))
    }

    #[test]
    fn submodule_dirty_blocks_and_lists_parent_relative_paths() {
        let home = HandoffHome::new();
        let sub = populated_sub(&home);
        let root_answers = Answers { submodules: (0, " 1111111111111111111111111111111111111111 vendor/sub (heads/main)\n".into()), ..clean() };
        let mut git = tree_git(&home, clean(), root_answers);
        git.0.insert(sub, dirty(&["inner.txt"]));
        let checked = check_with(&home, &git, &held(&home), &request(false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert!(checked.out.contains("  남은 미커밋 변경 1건 (판정 트리 3개):"), "{}", checked.out);
        assert!(checked.out.contains("    vendor/sub/inner.txt\n"), "{}", checked.out);
    }

    #[test]
    fn parent_and_registered_submodule_clean_pass() {
        let home = HandoffHome::new();
        let submodules = " 1111111111111111111111111111111111111111 vendor/sub (heads/main)\n-2222222222222222222222222222222222222222 vendor/off\n";
        let mut git = tree_git(&home, clean(), Answers { submodules: (0, submodules.into()), ..clean() });
        git.0.insert(populated_sub(&home), clean());
        let checked = check_with(&home, &git, &held(&home), &request(false));
        assert_eq!(outcome(&checked), &passed(None));
        assert_eq!(checked.out, "  ✓ clean — 미커밋/untracked 없음 (판정 트리 3개).\n", "초기화 안 된 submodule 은 판정하지 않는다");
    }

    /// `test_ignore_all_override_closes_internal_dirty_and_gitlink_kinds` — tracked diff 는 `--ignore-submodules=none` 으로 묻고(가짜
    /// 실행기는 그 인자만 답한다), gitlink 차이도 남은 변경이다.
    #[test]
    fn ignore_all_override_closes_internal_dirty_and_gitlink_kinds() {
        let home = HandoffHome::new();
        let root = Answers { tracked: (0, "vendor/pinned\n".into()), ..clean() };
        let git = tree_git(&home, root, clean());
        let checked = check_with(&home, &git, &held(&home), &request(false));
        assert_eq!(outcome(&checked), &DirtyOutcome::Blocked);
        assert!(checked.out.contains("    vendor/pinned\n"));
    }

    /// `test_check_trees_dedup_pm_home_and_stale_slot` 바꿔 옮김 — 폴더 없는 슬롯은 판정 트리가 아니고(PM 홈을 대신 보지 않는다),
    /// 같은 경로의 슬롯은 한 번만 본다.
    #[test]
    fn check_trees_dedup_pm_home_and_stale_slot() {
        let home = HandoffHome::new();
        let gone = HeldSlot { slot: "work/code_9".into(), repo: "code".into(), worktree: None };
        let twice = vec![held(&home)[0].clone(), held(&home)[0].clone(), gone];
        let git = RealGit::new(&home.env).unwrap();
        let checked = check_with(&home, &git, &twice, &request(false));
        assert_eq!(outcome(&checked), &passed(None));
        assert_eq!(
            checked.out,
            format!(
                "  · 슬롯 'work/code_9' 의 폴더가 없다 ({}) — 커밋 안 한 변경을 볼 작업 트리가 없다.\n  ✓ clean — 미커밋/untracked 없음 (판정 트리 2개).\n",
                display(&crate::paths::slot_path(&home.home, "work/code_9"))
            )
        );
    }

    /// `test_judged_tree_count_excludes_unjudgeable_submodule` 바꿔 옮김 — submodule 트리의 git 실패는 판정 불가가 아니라 엔진 오류다.
    #[test]
    fn judged_tree_count_excludes_unjudgeable_submodule() {
        let home = HandoffHome::new();
        let mut git = tree_git(&home, clean(), Answers { submodules: (0, " 1111111111111111111111111111111111111111 vendor/sub\n".into()), ..clean() });
        git.0.insert(populated_sub(&home), Answers { tracked: (128, String::new()), head: 128, ..clean() });
        let checked = check_with(&home, &git, &held(&home), &request(false));
        assert!(matches!(checked.outcome, Err(PmError::Engine(ref error)) if error.kind == "CalledProcessError"));
        assert!(checked.out.is_empty() && checked.err.is_empty());
    }

    /// `test_submodule_status_failure_warns_without_blocking` 바꿔 옮김 — `submodule status --recursive` 실패는 엔진 오류(ack·force 로
    /// 넘지 못한다, K2).
    #[test]
    fn submodule_status_failure_warns_without_blocking() {
        let home = HandoffHome::new();
        let git = tree_git(&home, Answers { submodules: (128, String::new()), ..clean() }, clean());
        let checked = check_with(&home, &git, &held(&home), &with_ack(false, Some("사유"), true, true));
        assert!(matches!(checked.outcome, Err(PmError::Engine(ref error)) if error.kind == "CalledProcessError"));
    }

    /// 새 시험(I3, 표 12-1 의 2·3·5~9): PM 홈·슬롯 어느 트리든 git 실패는 엔진 오류다.
    #[test]
    fn git_failure_in_any_tree_is_engine_error() {
        let home = HandoffHome::new();
        let failures = [
            ("커밋이 있는데 tracked diff 실패", Answers { tracked: (128, String::new()), head: 0, ..clean() }, "CalledProcessError"),
            ("ls-files 실패", Answers { untracked: (128, String::new()), ..clean() }, "CalledProcessError"),
            ("커밋 없는 트리의 diff --cached 실패", Answers { tracked: (128, String::new()), head: 1, staged: (129, String::new()), ..clean() }, "CalledProcessError"),
            (
                "커밋 없는 트리의 ls-files 실패",
                Answers { tracked: (128, String::new()), head: 1, untracked: (128, String::new()), ..clean() },
                "CalledProcessError",
            ),
            ("저장소 아님", Answers { tracked: (129, String::new()), head: 128, ..clean() }, "CalledProcessError"),
            ("submodule status 실패", Answers { submodules: (128, String::new()), ..clean() }, "CalledProcessError"),
            ("해석할 수 없는 submodule 출력", Answers { submodules: (0, "nonsense\n".into()), ..clean() }, "ValueError"),
        ];
        for (name, answers, kind) in failures {
            for in_slot in [false, true] {
                let git = if in_slot { tree_git(&home, clean(), answers.clone()) } else { tree_git(&home, answers.clone(), clean()) };
                let checked = check_with(&home, &git, &held(&home), &with_ack(false, Some("사유"), true, true));
                match checked.outcome {
                    Err(PmError::Engine(error)) => assert_eq!(error.kind, kind, "{name} {in_slot}"),
                    other => panic!("{name} {in_slot}: {other:?}"),
                }
            }
        }
        let _ = TASK;
    }
}

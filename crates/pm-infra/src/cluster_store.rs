//! 묶음 기록의 멤버와 코드 트리 해소 (Python `infra/cluster_store.py` 의 `cluster_members`·`cluster_live_members`, `app/cluster_code_tree.py`).
//!
//! 묶음 기록 읽기·쓰기 자체는 `ticket_store`(`load_cluster`, `cluster_tickets`, `dump_cluster`)에 있다. 이 파일은 선언 멤버, 처분되지
//! 않은 멤버, 묶음 브랜치를 체크아웃한 작업 트리를 낸다. 대여 기록을 읽지 못하면 `CloseObservationFailure` 다.

use crate::finish_git::{current_branch, worktree_list, FinishGitError};
use crate::fs::{is_absent, read_text, FsError};
use crate::git::GitRunner;
use crate::halted::{git_files, no_marks, HEAD_NAME, REBASES};
use crate::lease_store::read_lease_rows_status;
use crate::out::Out;
use crate::paths::{display, leases_file, local_owner_root, resolve_from_process, slot_folder};
use crate::ticket_store::{cluster_tickets, find_ticket_exact, load_cluster};
use pm_core::exit::EngineError;
use pm_core::finish_rules::{close_code_tree_missing, close_tree_ambiguous, CloseObservationFailure};
use pm_core::home::Home;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::py_str_or_empty;
use pm_pycompat::pyyaml::Value;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};

/// 처분 종결 상태 폴더.
const DISCARDED_STATUS: &str = "discarded";
/// 묶음 기록의 브랜치 칸.
pub const BRANCH_KEY: &str = "branch";
/// 묶음 기록의 통합 브랜치 칸.
pub const BASE_BRANCH_KEY: &str = "base_branch";

/// `cluster_members(home, cluster)` — 묶음 기록이 선언한 멤버(묶음 기록이 없으면 빈 목록).
pub fn cluster_members(home: &Home, cluster: &str, out: &Out) -> Result<Vec<String>, EngineError> {
    Ok(load_cluster(home, cluster, out)?.map(|fm| cluster_tickets(&fm)).unwrap_or_default())
}

/// `cluster_live_members(home, cluster)` — 선언 멤버 가운데 `discarded` 가 아닌 것. 보드에서 못 찾은 멤버는 남긴다.
pub fn cluster_live_members(home: &Home, cluster: &str, out: &Out) -> Result<Vec<String>, EngineError> {
    let mut live = Vec::new();
    for ticket in cluster_members(home, cluster, out)? {
        if find_ticket_exact(home, &ticket)?.is_some_and(|(status, _)| status == DISCARDED_STATUS) {
            continue;
        }
        live.push(ticket);
    }
    Ok(live)
}

/// 대여 행의 작업 폴더(홈 기준 슬롯 경로). 절대 경로 슬롯은 그대로다(Python `root / slot`).
fn lease_folder(root: &Path, slot: &str) -> PathBuf {
    if Path::new(slot).is_absolute() { PathBuf::from(slot) } else { slot_folder(root, slot) }
}

/// `resolve_code_tree(home, cluster)` — 묶음 기록의 `branch` 를 체크아웃한 작업 트리가 정확히 하나일 때 그 트리(대여 행 경로로
/// 넘긴다)와 표준 출력 한 줄. 찾는 곳은 대여 기록 행 가운데 git 작업 폴더인 것이 속한 저장소의 작업 트리 전부다. 브랜치 없음·트리
/// 없음·둘 이상은 안쪽 `Err(사유 글)`, 대여 기록 판독 불가와 목록 조회 실패는 `CloseObservationFailure` 다.
pub fn resolve_code_tree(home: &Home, runner: &dyn GitRunner, cluster: &str, out: &Out) -> Result<Result<PathBuf, String>, FinishGitError> {
    Ok(find_code_tree(home, runner, cluster, out)?.map(|(tree, branch)| {
        out.line(&format!("  작업 트리 → {} (묶음 기록 {BRANCH_KEY} {branch})", display(&tree)));
        tree
    }))
}

/// 묶음 기록의 비지 않은 글 칸(`branch`, `base_branch`). 기록이나 칸이 없으면 None 이다.
pub fn cluster_field(home: &Home, cluster: &str, key: &str, out: &Out) -> Result<Option<String>, EngineError> {
    Ok(match load_cluster(home, cluster, out)?.as_ref().and_then(|fm| fm.get(key)) {
        Some(Value::Str(text)) if !py_strip(text).is_empty() => Some(py_strip(text).to_string()),
        _ => None,
    })
}

/// 그 폴더에서 멈춘 재배치가 끝나면 돌아갈 브랜치 ref. 멈춘 재배치가 없으면 None 이다.
fn halted_head(runner: &dyn GitRunner, folder: &Path) -> Result<Option<String>, EngineError> {
    if no_marks(folder)? {
        return Ok(None);
    }
    let names = REBASES.map(|(rebase, _)| format!("{rebase}/{HEAD_NAME}"));
    for place in git_files(runner, folder, &names.each_ref().map(String::as_str))? {
        match read_text(&place) {
            Ok(text) => return Ok(Some(text.trim().to_string())),
            Err(FsError::Io { error, .. }) if is_absent(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

/// `resolve_code_tree` 의 판정 — (트리, 묶음 브랜치). 화면에 내지 않는다.
pub fn find_code_tree(home: &Home, runner: &dyn GitRunner, cluster: &str, out: &Out) -> Result<Result<(PathBuf, String), String>, FinishGitError> {
    CodeTrees::new(home, runner).holding(cluster, out)
}

/// 한 번 읽은 작업 폴더와 작업 트리들.
struct ListedTrees {
    /// 대여 행의 폴더. (푼 경로, 대여 행의 경로)다.
    folders: Vec<(PathBuf, PathBuf)>,
    /// 그 저장소들의 작업 트리. (푼 경로, 목록의 경로, 든 브랜치의 ref)다.
    trees: Vec<(PathBuf, PathBuf, Option<String>)>,
}

/// 이 PC 의 작업 트리들과 든 브랜치. 처음 쓸 때 저장소마다 한 번 읽어 여러 묶음이 함께 쓴다. 쓰기를 한 뒤에는 새로 만든다.
pub struct CodeTrees<'a> {
    home: &'a Home,
    runner: &'a dyn GitRunner,
    listed: OnceCell<ListedTrees>,
    /// 재배치가 멈춘 폴더와 끝나면 돌아갈 브랜치의 ref.
    halted: OnceCell<Vec<(PathBuf, String)>>,
}

const HEADS: &str = "refs/heads/";

impl<'a> CodeTrees<'a> {
    pub fn new(home: &'a Home, runner: &'a dyn GitRunner) -> Self {
        CodeTrees { home, runner, listed: OnceCell::new(), halted: OnceCell::new() }
    }

    /// 읽지 못하면 기억하지 않는다.
    fn listed(&self) -> Result<&ListedTrees, FinishGitError> {
        if self.listed.get().is_none() {
            let _ = self.listed.set(list_trees(self.home, self.runner)?);
        }
        Ok(self.listed.get().expect("방금 채운 목록"))
    }

    fn halted(&self, folders: &[(PathBuf, PathBuf)]) -> Result<&[(PathBuf, String)], EngineError> {
        if self.halted.get().is_none() {
            let mut found = Vec::new();
            for (_, folder) in folders {
                found.extend(halted_head(self.runner, folder)?.map(|head| (folder.clone(), head)));
            }
            let _ = self.halted.set(found);
        }
        Ok(self.halted.get().expect("방금 채운 목록"))
    }

    /// 그 폴더가 든 브랜치. 떨어져 있으면 None 이다. 목록을 읽지 못하거나 그 폴더가 없으면 그 폴더에 직접 묻는다.
    pub fn branch(&self, tree: &Path) -> Result<Option<String>, FinishGitError> {
        let resolved = resolve_from_process(tree)?;
        let known = self.listed().ok().and_then(|listed| listed.trees.iter().find(|(known, _, _)| *known == resolved));
        match known {
            Some((_, _, reference)) => Ok(reference.as_deref().and_then(|name| name.strip_prefix(HEADS)).map(str::to_string)),
            None => current_branch(self.runner, tree),
        }
    }

    /// 묶음 브랜치를 든 (트리, 브랜치). 없거나 둘 이상이면 까닭이다. 브랜치가 없는 묶음은 트리를 읽지 않는다.
    pub fn holding(&self, cluster: &str, out: &Out) -> Result<Result<(PathBuf, String), String>, FinishGitError> {
        let Some(branch) = cluster_field(self.home, cluster, BRANCH_KEY, out)? else {
            return Ok(Err(format!(
                "{cluster}는 제품 브랜치에 연결되지 않은 묶음 기록이다. 기존 `pm board cluster new <ticket-group> --tickets <티켓들> --task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)으로 명시적으로 다시 연결하라"
            )));
        };
        let ListedTrees { folders, trees } = self.listed()?;
        let target = format!("{HEADS}{branch}");
        let held = trees.iter().filter(|(_, _, reference)| reference.as_deref() == Some(target.as_str()));
        let leased = |resolved: &PathBuf| folders.iter().find(|(known, _)| known == resolved).map(|(_, folder)| folder.clone());
        let mut holders: Vec<PathBuf> = held.map(|(resolved, tree, _)| leased(resolved).unwrap_or_else(|| tree.clone())).collect();
        if holders.is_empty() {
            // 재배치가 멈춘 폴더는 목록에 브랜치 없이 나온다.
            holders.extend(self.halted(folders)?.iter().filter(|(_, head)| *head == target).map(|(folder, _)| folder.clone()));
        }
        match holders.as_slice() {
            [] => Ok(Err(close_code_tree_missing(BRANCH_KEY, &branch, folders.len()))),
            [holder] => Ok(Ok((holder.clone(), branch))),
            several => {
                let trees: Vec<String> = several.iter().map(|tree| display(tree)).collect();
                Ok(Err(close_tree_ambiguous(&branch, several.len(), &trees.join(", "))))
            }
        }
    }
}

fn list_trees(home: &Home, runner: &dyn GitRunner) -> Result<ListedTrees, FinishGitError> {
    let leases = leases_file(home);
    let (_status, rows) = read_lease_rows_status(&leases).map_err(|_| {
        FinishGitError::Close(CloseObservationFailure(format!("대여 기록을 읽지 못했다 ({}) — 작업 트리를 찾을 곳을 정할 수 없다.", display(&leases))))
    })?;
    let owner = local_owner_root(home);
    let mut folders: Vec<(PathBuf, PathBuf)> = Vec::new();
    for row in &rows {
        let slot = py_str_or_empty(row.get("slot"));
        let slot = py_strip(&slot);
        if slot.is_empty() {
            continue;
        }
        let folder = lease_folder(&owner, slot);
        if !crate::board_git::path_exists(&folder.join(".git")).map_err(EngineError::from)? {
            continue;
        }
        let resolved = resolve_from_process(&folder)?;
        if !folders.iter().any(|(known, _)| *known == resolved) {
            folders.push((resolved, folder));
        }
    }
    let mut trees: Vec<(PathBuf, PathBuf, Option<String>)> = Vec::new();
    for (resolved_folder, folder) in &folders {
        if trees.iter().any(|(known, _, _)| known == resolved_folder) {
            continue;
        }
        for (tree, reference) in worktree_list(runner, folder)? {
            let resolved = resolve_from_process(&tree)?;
            if !trees.iter().any(|(known, _, _)| *known == resolved) {
                trees.push((resolved, tree, reference));
            }
        }
    }
    Ok(ListedTrees { folders, trees })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, Memory, PlainDir};
    use crate::git::scripted::Intercept;
    use crate::git::RealGit;
    use crate::out::{Encoding, Sink};

    struct Board {
        dir: PlainDir,
        env: crate::env::Env,
        home: Home,
    }

    /// 표준 출력·오류를 받는 출력기.
    fn recording_out() -> (Out, Memory, Memory) {
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: true, encoding: Encoding::Utf8 };
        (Out::new(sink(&stdout), sink(&stderr)), stdout, stderr)
    }

    fn board() -> Board {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let root = dir.path().join("home");
        let home = Home {
            root: root.clone(),
            board_root: root.join(".project_manager").join("board"),
            local_dir: root.join(".project_manager").join(".local"),
            local_conf: root.join(".project_manager").join("local.conf"),
        };
        for status in ["open", "claimed", "done", "discarded", "clusters"] {
            std::fs::create_dir_all(home.board_root.join("tickets").join(status)).unwrap();
        }
        std::fs::create_dir_all(&home.local_dir).unwrap();
        Board { dir, env, home }
    }

    fn cluster(b: &Board, name: &str, body: &str) {
        std::fs::write(b.home.board_root.join("tickets").join("clusters").join(format!("C-{name}.md")), format!("---\nid: C-{name}\n{body}---\n")).unwrap();
    }

    fn ticket(b: &Board, status: &str, id: &str) {
        std::fs::write(b.home.board_root.join("tickets").join(status).join(format!("{id}-x.md")), format!("---\nid: {id}\ntitle: x\nstatus: {status}\n---\n")).unwrap();
    }

    fn leases(b: &Board, slots: &[&str]) {
        let quoted = |slot: &str| pm_pycompat::pyjson::dumps(&pm_pycompat::pyjson::JValue::Str(slot.to_string()), pm_pycompat::pyjson::JsonLayout::OneLine);
        let rows: Vec<String> = slots.iter().map(|slot| format!(r#"{{"slot": {}, "state": "leased"}}"#, quoted(slot))).collect();
        std::fs::write(b.home.local_dir.join("worktree-leases.json"), format!(r#"{{"leases": [{}]}}"#, rows.join(", "))).unwrap();
    }

    /// 공용 저장소 하나와 슬롯 작업 트리(`work/code_<N>`)들. 돌려주는 값은 슬롯마다의 브랜치다.
    fn slots(b: &Board, branches: &[&str]) {
        let seed = b.dir.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        sh(&b.env, &seed, &["init", "-q"]);
        sh(&b.env, &seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(seed.join("a.txt"), "1\n").unwrap();
        sh(&b.env, &seed, &["add", "-A"]);
        sh(&b.env, &seed, &["commit", "-qm", "c"]);
        for (index, branch) in branches.iter().enumerate() {
            let slot = b.home.root.join("work").join(format!("code_{}", index + 1));
            sh(&b.env, &seed, &["worktree", "add", "-q", "-b", branch, &display(&slot)]);
        }
    }

    #[test]
    fn cluster_members_reads_only_the_declared_record() {
        let b = board();
        let (out, _, stderr) = recording_out();
        cluster(&b, "a", "tickets:\n- T-0001\n- ' T-0002 '\n- ''\n");
        assert_eq!(cluster_members(&b.home, "a", &out).unwrap(), ["T-0001", "T-0002"]);
        assert_eq!(cluster_members(&b.home, "C-a", &out).unwrap(), ["T-0001", "T-0002"]);
        cluster(&b, "one", "tickets: T-0009\n");
        assert_eq!(cluster_members(&b.home, "one", &out).unwrap(), ["T-0009"]);
        assert_eq!(cluster_members(&b.home, "none", &out).unwrap(), Vec::<String>::new());
        // 손상 기록은 경고 한 줄 뒤 없음이다(`load_cluster` 규칙).
        std::fs::write(b.home.board_root.join("tickets").join("clusters").join("C-bad.md"), "---\nid: [\n---\n").unwrap();
        assert_eq!(cluster_members(&b.home, "bad", &out).unwrap(), Vec::<String>::new());
        assert!(stderr.text().starts_with("경고: 티켓을 읽지 못해 건너뜁니다"), "{}", stderr.text());
    }

    #[test]
    fn cluster_live_members_drops_only_discarded_members() {
        let b = board();
        let (out, _, _) = recording_out();
        cluster(&b, "a", "tickets:\n- T-0001\n- T-0002\n- T-0003\n");
        ticket(&b, "open", "T-0001");
        ticket(&b, "discarded", "T-0002");
        assert_eq!(cluster_live_members(&b.home, "a", &out).unwrap(), ["T-0001", "T-0003"]);
    }

    /// 브랜치를 쥔 트리가 하나면 그 대여 행 경로와 출력 한 줄. 대여 행이 아닌 트리(공용 저장소 자신)는 목록 경로 그대로다.
    #[test]
    fn resolve_code_tree_finds_the_single_holder() {
        let b = board();
        let (out, stdout, _) = recording_out();
        slots(&b, &["task/x", "task/y"]);
        leases(&b, &["work/code_1", "work/code_2", "work/code_2", "", "work/absent_9"]);
        cluster(&b, "a", "branch: ' task/y '\n");
        let runner = RealGit::new(&b.env).unwrap();
        let holder = b.home.root.join("work").join("code_2");
        assert_eq!(resolve_code_tree(&b.home, &runner, "a", &out).unwrap(), Ok(holder.clone()));
        assert_eq!(stdout.text(), format!("  작업 트리 → {} (묶음 기록 branch task/y)\n", display(&holder)));
        cluster(&b, "main", "branch: main\n");
        assert_eq!(resolve_code_tree(&b.home, &runner, "main", &out).unwrap(), Ok(b.dir.path().join("seed")));
    }

    /// 없음·둘 이상·브랜치 미선언은 사유 글이다(R4-01 글 함수).
    #[test]
    fn resolve_code_tree_refuses_missing_ambiguous_and_unlinked() {
        let b = board();
        let (out, stdout, _) = recording_out();
        slots(&b, &["task/x"]);
        leases(&b, &["work/code_1"]);
        let runner = RealGit::new(&b.env).unwrap();
        cluster(&b, "gone", "branch: task/none\n");
        assert_eq!(resolve_code_tree(&b.home, &runner, "gone", &out).unwrap(), Err(close_code_tree_missing("branch", "task/none", 1)));
        cluster(&b, "unlinked", "branch: '  '\n");
        let unlinked = resolve_code_tree(&b.home, &runner, "unlinked", &out).unwrap().unwrap_err();
        assert!(unlinked.starts_with("unlinked는 제품 브랜치에 연결되지 않은 묶음 기록이다."), "{unlinked}");
        assert!(resolve_code_tree(&b.home, &runner, "none", &out).unwrap().unwrap_err().starts_with("none는 제품 브랜치에"));
        // 다른 저장소의 작업 트리가 같은 브랜치를 쥐면 둘 이상이다.
        let other = b.dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        sh(&b.env, &other, &["init", "-q"]);
        sh(&b.env, &other, &["symbolic-ref", "HEAD", "refs/heads/task/x"]);
        std::fs::write(other.join("o.txt"), "o\n").unwrap();
        sh(&b.env, &other, &["add", "-A"]);
        sh(&b.env, &other, &["commit", "-qm", "o"]);
        leases(&b, &["work/code_1", &display(&other)]);
        cluster(&b, "x", "branch: task/x\n");
        let trees = format!("{}, {}", display(&b.home.root.join("work").join("code_1")), display(&other));
        assert_eq!(resolve_code_tree(&b.home, &runner, "x", &out).unwrap(), Err(close_tree_ambiguous("task/x", 2, &trees)));
        assert_eq!(stdout.text(), "");
    }

    /// 묶음이 여럿이어도 작업 트리의 목록은 저장소마다 한 번 읽는다. 멈춘 재배치의 폴더도 찾고, 든 브랜치는 git 의 답과 같다.
    #[test]
    fn code_trees_are_listed_once() {
        let b = board();
        let (out, _, _) = recording_out();
        slots(&b, &["task/x", "task/y", "task/z", "task/free"]);
        leases(&b, &["work/code_1", "work/code_2", "work/code_3", "work/code_4"]);
        let slot = |number: usize| b.home.root.join("work").join(format!("code_{number}"));
        // 셋째 폴더에서 재배치가 멈춘다. 넷째는 브랜치에서 떨어져 있다.
        for (folder, text) in [(slot(1), "x\n"), (slot(3), "z\n")] {
            std::fs::write(folder.join("a.txt"), text).unwrap();
            sh(&b.env, &folder, &["commit", "-qam", "고침"]);
        }
        let real = RealGit::new(&b.env).unwrap();
        assert_ne!(real.run(&slot(3), &["rebase", "task/x"], &[], None).unwrap().code, 0);
        sh(&b.env, &slot(4), &["checkout", "-q", "--detach"]);
        for (name, branch) in [("a", "task/x"), ("b", "task/y"), ("c", "task/z"), ("d", "task/none")] {
            cluster(&b, name, &format!("branch: {branch}\n"));
        }
        cluster(&b, "unlinked", "");

        let git = Intercept::new(&real);
        let trees = CodeTrees::new(&b.home, &git);
        assert!(trees.holding("unlinked", &out).unwrap().is_err() && git.calls.borrow().is_empty());
        for (name, folder) in [("a", 1), ("b", 2), ("c", 3)] {
            assert_eq!(trees.holding(name, &out).unwrap().unwrap().0, slot(folder), "{name}");
        }
        assert_eq!(trees.holding("d", &out).unwrap(), Err(close_code_tree_missing("branch", "task/none", 4)));
        for folder in 1..=4 {
            assert_eq!(trees.branch(&slot(folder)).unwrap(), current_branch(&real, &slot(folder)).unwrap(), "{folder}");
        }
        let lists = git.calls.borrow().iter().filter(|call| call.0.first().is_some_and(|arg| arg == "worktree")).count();
        assert_eq!((lists, git.calls.borrow().len()), (1, 2), "{:?}", git.calls.borrow());
    }

    /// 대여 기록을 읽지 못하면 빈 목록이 아니라 관측 실패다.
    #[test]
    fn resolve_code_tree_stops_on_an_unreadable_lease_record() {
        let b = board();
        let (out, _, _) = recording_out();
        cluster(&b, "a", "branch: task/x\n");
        std::fs::write(b.home.local_dir.join("worktree-leases.json"), "{").unwrap();
        let runner = RealGit::new(&b.env).unwrap();
        let Err(FinishGitError::Close(error)) = resolve_code_tree(&b.home, &runner, "a", &out) else { panic!("관측 실패여야 한다") };
        assert_eq!(error.0, format!("대여 기록을 읽지 못했다 ({}) — 작업 트리를 찾을 곳을 정할 수 없다.", display(&leases_file(&b.home))));
        assert_eq!(EngineError::from(FinishGitError::Close(error)).kind, "_CloseObservationFailure");
    }
}

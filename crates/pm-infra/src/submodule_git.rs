//! submodule 조회와 선택적 재동기, 브랜치 전환 (Python `infra/submodule_git.py`).
//!
//! submodule 안 조회는 슬롯에 묶인 갇힌 git 에 `-C <sub>` 를 붙여 부른다(Python 과 같은 인자). `submodule status` 의 실패는 엔진
//! 오류다(F1·F2, 저장소가 깨졌을 때만 난다). 재동기는 checkout 뒤 단계라 submodule 하나의 받기 실패·분류 거부·dirty 는 경고 뒤
//! 계속한다(K1~K3).

use crate::ctx::Ctx;
use crate::sparse_checkout::index_gitlink_tags;
use crate::worktree_git::{received, SlotGit, SlotGitError, SYMBOLIC_REF_DETACHED_RC};
use crate::git::{called_process_error, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::display;
use pm_core::exit::EngineError;
use pm_core::slot_git_rules::{excerpt, parse_submodule_entries, porcelain_status_lines, GITLINK_MODE, SKIP_WORKTREE_TAG};
use pm_core::worktree_records::SubmoduleStatus;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use std::collections::BTreeSet;
use std::path::Path;

/// 분류 결과(`_classify_unset_submodules` 의 값).
const KIND_OUTSIDE: &str = "outside";
const KIND_POPULATED: &str = "populated";
const KIND_UNINITIALIZED: &str = "uninitialized";
/// 역할(`SubmoduleStatus.kind`).
const KIND_DEV_AHEAD: &str = "dev-ahead";
const KIND_PINNED: &str = "pinned";
const KIND_DRIFT: &str = "drift";
/// `submodule status` 의 표시: 미초기화, 고정(pin 과 같음).
const FLAG_UNINITIALIZED: char = '-';
const FLAG_PINNED: char = ' ';
/// `submodule status` 의 표시: 기록된 커밋과 다른 커밋이 꺼내져 있음.
const FLAG_DRIFTED: char = '+';
const SUBMODULE_STATUS: [&str; 2] = ["submodule", "status"];
const SUBMODULE_STATUS_RECURSIVE: [&str; 3] = ["submodule", "status", "--recursive"];
/// 색인 전체의 항목. `git submodule` 처럼 부른 폴더와 상관없이 저장소 뿌리부터 본다.
pub(crate) const INDEX_ENTRIES: [&str; 6] = ["ls-files", "-s", "-z", "--full-name", "--", ":/"];
/// submodule 의 경로와 주소를 적는 파일.
const GITMODULES: &str = ".gitmodules";
/// submodule 작업 트리의 git 표지(파일 또는 폴더).
const GIT_MARKER: &str = ".git";

/// `@{upstream}` 이 풀리지 않는 상태(추적 없음, 추적 ref 사라짐, 분리 HEAD)로 git 이 알리는 종료 코드.
const UPSTREAM_UNRESOLVED_RC: i32 = 128;

/// `git submodule` 을 부를 까닭. 그 명령은 셸 스크립트라 Windows 에서 한 번에 수 초가 들어, 색인을 읽어 할 일이 없으면 부르지 않는다.
struct IndexSubmodules {
    /// gitlink 가 있다. 없으면 `submodule status` 는 0 과 빈 출력이다.
    gitlink: bool,
    /// `.gitmodules` 가 있다. gitlink 가 없어도 이 파일을 읽지 못하면 `submodule update` 는 128 로 끝난다.
    gitmodules: bool,
}

fn index_submodules(git: &SlotGit) -> Result<IndexSubmodules, SlotGitError> {
    let output = git.run_checked(&INDEX_ENTRIES)?;
    let mut found = IndexSubmodules { gitlink: false, gitmodules: false };
    for (meta, path) in output.stdout.split('\0').filter_map(|entry| entry.split_once('\t')) {
        found.gitlink |= meta.split(' ').next() == Some(GITLINK_MODE);
        found.gitmodules |= path == GITMODULES;
    }
    Ok(found)
}

/// 저장소 전체의 `submodule update --init` 을 불러야 하는가.
pub fn needs_submodule_update(git: &SlotGit) -> Result<bool, SlotGitError> {
    let index = index_submodules(git)?;
    Ok(index.gitlink || index.gitmodules)
}

fn status_output(git: &SlotGit, args: &[&str]) -> Result<String, SlotGitError> {
    if !index_submodules(git)?.gitlink {
        return Ok(String::new());
    }
    Ok(git.run_checked(args)?.stdout)
}

/// `submodule status` 의 표준 출력. submodule 이 없으면 부르지 않고 빈 글이다. 실패는 엔진 오류다.
pub fn submodule_status(git: &SlotGit) -> Result<String, SlotGitError> {
    status_output(git, &SUBMODULE_STATUS)
}

/// `_upstream_status` — `rev-parse --abbrev-ref @{upstream}`. 종료 코드 0 이면 표준 출력의 앞뒤 공백을 뗀 이름(빈 이름은 미해소),
/// 128 은 미해소 (None, 거짓)(K3), 그 밖은 엔진 오류(D7, Python 은 미해소).
pub fn upstream_status(git: &SlotGit) -> Result<(Option<String>, bool), SlotGitError> {
    let args = ["rev-parse", "--abbrev-ref", "@{upstream}"];
    let output = git.run(&args)?;
    match output.code {
        0 => {
            let name = py_strip(&output.stdout);
            Ok(if name.is_empty() { (None, false) } else { (Some(name.to_string()), true) })
        }
        UPSTREAM_UNRESOLVED_RC => Ok((None, false)),
        _ => Err(called_process_error(&git.cwd, &args, &output).into()),
    }
}

/// `_checkout` — `checkout --no-recurse-submodules <branch>` 하나(만들기·리셋 없음). 종료 코드와 받은 글은 부르는 쪽이 판정한다.
pub fn checkout(git: &SlotGit, branch: &str) -> Result<GitOutput, SlotGitError> {
    Ok(git.run(&["checkout", "--no-recurse-submodules", branch])?)
}

/// submodule 이 브랜치 위에 있는가 — `-C <sub> symbolic-ref -q HEAD` 의 0 참, 1(분리 HEAD) 거짓, 그 밖은 엔진 오류(F8 과 같은 규칙).
fn on_branch(git: &SlotGit, sub: &str) -> Result<bool, SlotGitError> {
    let args = ["-C", sub, "symbolic-ref", "-q", "HEAD"];
    let output = git.run(&args)?;
    match output.code {
        0 => Ok(true),
        SYMBOLIC_REF_DETACHED_RC => Ok(false),
        _ => Err(called_process_error(&git.cwd, &args, &output).into()),
    }
}

/// `_submodule_dirty` — `-C <sub> status --porcelain` 의 항목 줄이 있으면 dirty. 종료 코드 실패는 엔진 오류(F5).
pub fn submodule_dirty(git: &SlotGit, sub: &str) -> Result<bool, SlotGitError> {
    let output = git.run_checked(&["-C", sub, "status", "--porcelain"])?;
    Ok(!porcelain_status_lines(&output.stdout).is_empty())
}

/// `_classify_unset_submodules` — 표시 `-` 항목을 폴더 밖(`S` 태그), 채워짐(`-C <sub> rev-parse --show-prefix` 가 0 이고 표준 출력이
/// 빔), 초기화 안 됨으로 가른다. 빈 폴더에서 git 은 상위 저장소를 읽어 접두를 내고, 폴더가 없으면 git 이 들어가지 못해 0 이 아니다.
/// Python 은 받은 글(표준 출력 뒤 표준 오류)이 비었는지로 보아 표준 오류에 줄이 섞이면 초기화 안 됨으로 가르고, 재동기가 dirty 확인
/// 없이 `--force` 로 덮는다(표준 오류가 섞였을 때만 다르다).
pub fn classify_unset_submodules(
    git: &SlotGit,
    entries: &[(char, String)],
    target: &str,
) -> Result<Vec<(String, &'static str)>, SlotGitError> {
    let unset: Vec<String> = entries.iter().filter(|(flag, _)| *flag == FLAG_UNINITIALIZED).map(|(_, path)| path.clone()).collect();
    if unset.is_empty() {
        return Ok(Vec::new());
    }
    let tags = index_gitlink_tags(git, target, Some(&unset))?;
    let mut result: Vec<(String, &'static str)> = Vec::new();
    for sub in unset {
        let kind = if tags.iter().any(|(path, tag)| *path == sub && tag == SKIP_WORKTREE_TAG) {
            KIND_OUTSIDE
        } else {
            let output = git.run(&["-C", &sub, "rev-parse", "--show-prefix"])?;
            if output.code == 0 && py_strip(&output.stdout).is_empty() { KIND_POPULATED } else { KIND_UNINITIALIZED }
        };
        match result.iter_mut().find(|(path, _)| *path == sub) {
            Some((_, existing)) => *existing = kind,
            None => result.push((sub, kind)),
        }
    }
    Ok(result)
}

/// `submodule status` 출력의 (표시, 경로) — 표시가 ` `·`+`(꺼내져 있음)인데 `<tree>/<경로>/.git` 이 없으면(없음·중간이 폴더 아님)
/// `-`(초기화 안 됨)로 읽는다. git 2.25 는 활성(공용 설정에 url)인데 폴더가 빈 submodule 을 ` ` 로 내고 2.43 은 `-` 로 낸다. `.git` 을
/// 읽는 그 밖의 OS 오류는 엔진 오류다. `-`·`U` 는 그대로다. `tree` 는 `submodule status` 를 부른 폴더다(경로는 그 폴더 기준).
pub fn submodule_entries(tree: &Path, stdout: &str) -> Result<Vec<(char, String)>, EngineError> {
    let mut entries = Vec::new();
    for (flag, path) in parse_submodule_entries(stdout) {
        if flag != FLAG_PINNED && flag != FLAG_DRIFTED {
            entries.push((flag, path));
            continue;
        }
        let marker = tree.join(&path).join(GIT_MARKER);
        let flag = match std::fs::symlink_metadata(&marker) {
            Ok(_) => flag,
            Err(error) if crate::fs::is_absent(&error) => FLAG_UNINITIALIZED,
            Err(error) => return Err(crate::fs::FsError::io(error, &marker).into()),
        };
        entries.push((flag, path));
    }
    Ok(entries)
}

/// `_submodule_paths_in_tree` — `submodule status --recursive` 의 경로(superproject 상대) 가운데 초기화된 것, 중복 제거. 출력이 있는데
/// 해석한 항목이 0 이면 `ValueError` 엔진 오류(첫 줄이 원인).
pub fn tree_submodule_paths(git: &dyn GitRunner, tree: &Path) -> Result<Vec<String>, EngineError> {
    let git = SlotGit { runner: git, cwd: tree.to_path_buf(), timeout: BOARD_GIT_TIMEOUT };
    let status = status_output(&git, &SUBMODULE_STATUS_RECURSIVE)?;
    let entries = submodule_entries(tree, &status)?;
    if entries.is_empty() && !py_strip(&status).is_empty() {
        let first = py_splitlines(&status, false).into_iter().find(|line| !py_strip(line).is_empty()).unwrap_or_default();
        return Err(EngineError::new(
            "값 오류",
            format!("submodule status --recursive 출력을 해석하지 못했다: {}", display(tree)),
        )
        .caused_by(first));
    }
    let mut seen = BTreeSet::new();
    Ok(entries.into_iter().filter(|(flag, _)| *flag != FLAG_UNINITIALIZED).map(|(_, path)| path).filter(|path| seen.insert(path.clone())).collect())
}

fn kind_of<'k>(classified: &'k [(String, &'static str)], sub: &str) -> Option<&'k str> {
    classified.iter().find(|(path, _)| path == sub).map(|(_, kind)| *kind)
}

/// `_submodule_statuses` — submodule 마다 역할(`dev-ahead`·`pinned`·`drift`·`uninitialized`)과 경고·dirty. 폴더 밖 항목은 뺀다.
/// `submodule status` 의 실패는 엔진 오류다(F1).
pub fn submodule_statuses(git: &SlotGit, target: &str) -> Result<Vec<SubmoduleStatus>, SlotGitError> {
    let entries = submodule_entries(&git.cwd, &submodule_status(git)?)?;
    let classified = classify_unset_submodules(git, &entries, target)?;
    let mut statuses = Vec::new();
    for (flag, sub) in &entries {
        match kind_of(&classified, sub) {
            Some(KIND_OUTSIDE) => continue,
            Some(KIND_UNINITIALIZED) => {
                statuses.push(SubmoduleStatus { path: sub.clone(), kind: KIND_UNINITIALIZED.into(), warning: true, dirty: false });
                continue;
            }
            _ => {}
        }
        let kind = if on_branch(git, sub)? {
            KIND_DEV_AHEAD
        } else if *flag == FLAG_UNINITIALIZED {
            let pin = git.run(&["rev-parse", &format!("HEAD:{sub}")])?;
            let work = git.run(&["-C", sub, "rev-parse", "HEAD"])?;
            let same = pin.code == 0 && work.code == 0 && py_strip(&pin.stdout) == py_strip(&work.stdout);
            if same { KIND_PINNED } else { KIND_DRIFT }
        } else if *flag == FLAG_PINNED {
            KIND_PINNED
        } else {
            KIND_DRIFT
        };
        let dirty = submodule_dirty(git, sub)?;
        statuses.push(SubmoduleStatus { path: sub.clone(), kind: kind.into(), warning: kind == KIND_DRIFT, dirty });
    }
    Ok(statuses)
}

/// `_resync_submodules_selective` — 브랜치 전환 뒤 분리 HEAD 이고 깨끗한 submodule 만 `submodule update --init --recursive --force
/// -- <sub>` 로 pin 에 맞춘다. 브랜치 위 submodule 은 건너뛰고, dirty 면 경고 뒤 건너뛰며(K3), 받기 실패는 경고 뒤 다음으로 간다
/// (K2). 분류 거부는 경고 뒤 끝낸다(K1). `submodule status` 실패는 엔진 오류다(F2).
pub fn resync_submodules_selective(ctx: &Ctx, git: &SlotGit) -> Result<(), SlotGitError> {
    let entries = submodule_entries(&git.cwd, &submodule_status(git)?)?;
    let classified = match classify_unset_submodules(git, &entries, &display(&git.cwd)) {
        Ok(classified) => classified,
        Err(SlotGitError::Refused(refused)) => {
            ctx.out.err_line(&format!("[경고] submodule 분류 실패: {refused}"));
            return Ok(());
        }
        Err(other) => return Err(other),
    };
    for (_, sub) in &entries {
        let kind = kind_of(&classified, sub);
        if matches!(kind, Some(KIND_OUTSIDE | KIND_POPULATED)) {
            continue;
        }
        let uninitialized = kind == Some(KIND_UNINITIALIZED);
        if !uninitialized && on_branch(git, sub)? {
            continue;
        }
        if !uninitialized && submodule_dirty(git, sub)? {
            ctx.out.err_line(&format!(
                "[경고] submodule {} 이 detached 이나 미커밋 변경으로 dirty — pin 재동기 skip (작업 보호). 정리 후 재-alloc 하면 재동기된다.",
                py_repr_str(sub)
            ));
            continue;
        }
        let updated = git.run(&["submodule", "update", "--init", "--recursive", "--force", "--", sub])?;
        if updated.code != 0 {
            ctx.out.err_line(&format!(
                "[경고] submodule {} pin 재동기 실패 (rc={}): {} — drift 잔존 가능(fail-soft·checkout 은 성공).",
                py_repr_str(sub),
                updated.code,
                excerpt(&received(&updated))
            ));
        }
    }
    Ok(())
}

// ── 작업 브랜치에 올리기 ─────────────────────────────────────────────────

fn branch_tip(git: &dyn GitRunner, sub: &Path, branch: &str) -> Result<Option<String>, EngineError> {
    let args = ["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")];
    let output = git.run(sub, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    match output.code {
        0 => Ok(Some(output.stdout.trim().to_string())),
        1 => Ok(None),
        _ => Err(called_process_error(sub, &args, &output)),
    }
}

/// 브랜치에서 떨어져 있는가.
fn detached(git: &dyn GitRunner, sub: &Path) -> Result<bool, EngineError> {
    Ok(crate::finish_git::current_branch(git, sub)?.is_none())
}

/// 떨어진 안쪽 저장소를 이 브랜치에 올릴 수 없는 까닭 — 같은 이름의 브랜치가 있고 그 끝이 지금 커밋도 그 조상도 아니다. 올리면 그 커밋들을 잃는다.
pub fn work_branch_problem(git: &dyn GitRunner, sub: &Path, branch: &str) -> Result<Option<String>, EngineError> {
    if !detached(git, sub)? {
        return Ok(None);
    }
    let Some(tip) = branch_tip(git, sub, branch)? else { return Ok(None) };
    let args = ["merge-base", "--is-ancestor", &tip, "HEAD"];
    let output = git.run(sub, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    match output.code {
        0 => Ok(None),
        1 => {
            let head = git.run(sub, &["rev-parse", "HEAD"], &[], Some(BOARD_GIT_TIMEOUT))?;
            Ok(Some(format!("안쪽 저장소 {} 의 브랜치 {branch} 가 지금 커밋과 갈라져 있다 (브랜치 {tip}, 지금 {})", crate::paths::display(sub), head.stdout.trim())))
        }
        _ => Err(called_process_error(sub, &args, &output)),
    }
}

/// 떨어진 안쪽 저장소를 이 이름의 브랜치에 올린다. 브랜치 위면 그대로 둔다. 있는 브랜치는 앞에서 조상임을 보았으므로 잃는 커밋이 없다.
pub fn attach_work_branch(git: &dyn GitRunner, sub: &Path, branch: &str) -> Result<(), EngineError> {
    if !detached(git, sub)? {
        return Ok(());
    }
    let flag = if branch_tip(git, sub, branch)?.is_some() { "-B" } else { "-b" };
    let args = ["checkout", "-q", flag, branch];
    let output = git.run(sub, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    git.forget_remembered();
    if output.code != 0 {
        return Err(called_process_error(sub, &args, &output));
    }
    Ok(())
}

// ── 안쪽 저장소의 커밋 올리기 ─────────────────────────────────────────────

const REMOTE: &str = "origin";

/// `base..tip` 이 바꾼 안쪽 저장소의 커밋 가운데 그 원격의 어느 브랜치에도 없는 것을 `refs/heads/<branch>` 로 올린다. 안쪽의 안쪽이 먼저다. 올린 경로들을
/// 준다. 안쪽 Err 는 올리지 못한 경로와 까닭이다. 올리지 않으면 다른 PC 가 바깥 커밋이 가리키는 것을 받지 못한다.
pub fn push_inner_commits(git: &dyn GitRunner, tree: &Path, base: Option<&str>, tip: &str, branch: &str) -> Result<Result<Vec<String>, String>, EngineError> {
    let checked = |cwd: &Path, args: &[&str]| -> Result<String, EngineError> {
        let output = git.run_fresh(cwd, args, &[], Some(BOARD_GIT_TIMEOUT))?;
        if output.code == 0 { Ok(output.stdout) } else { Err(called_process_error(cwd, args, &output)) }
    };
    let changed = match base {
        Some(base) => checked(tree, &["diff-tree", "-r", "-z", "--no-renames", "--ignore-submodules=none", base, tip])?,
        None => checked(tree, &["diff-tree", "-r", "-z", "--root", "--no-commit-id", "--no-renames", tip])?,
    };
    let (mut pushed, mut cells) = (Vec::new(), changed.split('\0'));
    while let (Some(meta), Some(path)) = (cells.next().filter(|meta| !meta.is_empty()), cells.next()) {
        let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [_, "160000", old, new, _] = fields.as_slice() else { continue };
        let inner = tree.join(path);
        let has = |commit: &str| Ok::<bool, EngineError>(git.run_fresh(&inner, &["cat-file", "-e", &format!("{commit}^{{commit}}")], &[], Some(BOARD_GIT_TIMEOUT))?.code == 0);
        // 꺼내지 않았거나 이 PC 에 없는 커밋은 여기서 만든 것이 아니다.
        if !crate::fs::exists(&inner.join(GIT_MARKER))? || !has(new)? {
            continue;
        }
        let old = if has(old)? { Some(*old) } else { None };
        match push_inner_commits(git, &inner, old, new, branch)? {
            Ok(deeper) => pushed.extend(deeper.into_iter().map(|deeper| format!("{path}/{deeper}"))),
            Err(problem) => return Ok(Err(format!("{path}/{problem}"))),
        }
        if !checked(&inner, &["for-each-ref", "--contains", new, "--count=1", "--format=%(refname)", &format!("refs/remotes/{REMOTE}/")])?.trim().is_empty() {
            continue;
        }
        // 안쪽 저장소의 push 훅이 오래 돌 수 있다.
        let sent = git.run_fresh(&inner, &["push", "-q", "--recurse-submodules=no", REMOTE, &format!("{new}:refs/heads/{branch}")], &[("GIT_TERMINAL_PROMPT", "0")], None)?;
        if sent.code != 0 {
            return Ok(Err(format!("{path}: {}", pm_core::board_git_rules::refusal_lines(&received(&sent)))));
        }
        pushed.push(path.to_string());
    }
    Ok(Ok(pushed))
}

/// 시험용 색인 답 — 이 경로들의 gitlink.
#[cfg(test)]
pub(crate) fn gitlink_entries<'p>(paths: impl IntoIterator<Item = &'p str>) -> String {
    paths.into_iter().map(|path| format!("{GITLINK_MODE} {} 0\t{path}\0", "1".repeat(40))).collect()
}

#[cfg(test)]
mod tests {
    //! Python 시험 7개(설계 12.2절 8·42~47)와 실제 저장소에서 설계 5.2절 호출 순서(재동기 깨끗함 7, dirty·브랜치 4, 조회 5),
    //! F1·F2·F5 와 브랜치 위 submodule 조회의 0·1 밖 종료 코드.
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::{GitError, GitRunner, RealGit};
    use crate::worktree_git::slot_fixture::*;
    use std::cell::RefCell;
    use std::path::Path;
    use std::time::Duration;

    #[test]
    fn submodule_discovery_reuses_shared_parser_requests_recursive_and_skips_uninit() {
        let stdout = " 1111111111111111111111111111111111111111 vendor/a (heads/main)\n-2222222222222222222222222222222222222222 vendor/b\n\
+3333333333333333333333333333333333333333 libs/한 글 (v1)\n 1111111111111111111111111111111111111111 vendor/a (heads/main)\n\
\x204444444444444444444444444444444444444444 vendor/empty\n";
        // 꺼내진 것(` `·`+`)으로 두는 항목은 작업 트리에 `.git` 표지가 있다. `vendor/empty` 는 옛 git(2.25.1)이 빈 활성 submodule
        // 폴더를 ` ` 로 적는 꼴이다: 폴더만 있고 `.git` 표지가 없으니 초기화 안 된 것으로 빠진다.
        let dir = crate::tempdir::TempDir::new();
        for sub in ["vendor/a", "libs/한 글"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
            std::fs::write(dir.path().join(sub).join(".git"), "gitdir: x\n").unwrap();
        }
        std::fs::create_dir_all(dir.path().join("vendor").join("empty")).unwrap();
        let listed = || ScriptedGit::new().answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["vendor/a"]), ""));
        let git = listed().answer(&SUBMODULE_STATUS_RECURSIVE, move || ok(0, stdout, ""));
        assert_eq!(tree_submodule_paths(&git, dir.path()).unwrap(), ["vendor/a", "libs/한 글"]);
        let empty = listed().answer(&SUBMODULE_STATUS_RECURSIVE, || ok(0, "", ""));
        assert!(tree_submodule_paths(&empty, Path::new("/wt")).unwrap().is_empty());
        let garbage = listed().answer(&SUBMODULE_STATUS_RECURSIVE, || ok(0, "\nnonsense\n", ""));
        let error = tree_submodule_paths(&garbage, Path::new("/wt")).unwrap_err();
        assert_eq!((error.kind.as_str(), error.causes.as_slice()), ("값 오류", ["nonsense".to_string()].as_slice()));
        let failing = listed().answer(&SUBMODULE_STATUS_RECURSIVE, || ok(128, "", ""));
        assert_eq!(tree_submodule_paths(&failing, Path::new("/wt")).unwrap_err().kind, "명령 실패");
    }

    /// Python `_SubmoduleGit` — submodule 마다 (브랜치 위인가, dirty 인가). `submodule status` 는 ` <sha> <경로>` 줄들.
    struct SubmoduleGit {
        subs: Vec<(&'static str, bool, bool)>,
        status_rc: i32,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl SubmoduleGit {
        fn new(subs: &[(&'static str, bool, bool)], status_rc: i32) -> SubmoduleGit {
            SubmoduleGit { subs: subs.to_vec(), status_rc, calls: RefCell::new(Vec::new()) }
        }

        fn resynced(&self) -> Vec<String> {
            self.calls.borrow().iter().filter(|args| args[..2] == ["submodule", "update"]).map(|args| args.last().unwrap().clone()).collect()
        }

        fn sub(&self, path: &str) -> (bool, bool) {
            let (_, on_branch, dirty) = self.subs.iter().find(|(sub, _, _)| *sub == path).unwrap();
            (*on_branch, *dirty)
        }
    }

    impl GitRunner for SubmoduleGit {
        fn run(&self, _cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<Duration>) -> Result<GitOutput, GitError> {
            self.calls.borrow_mut().push(args.iter().map(|arg| arg.to_string()).collect());
            let answer = |code: i32, stdout: &str| Ok(GitOutput { code, stdout: stdout.to_string(), stderr: String::new() });
            match args {
                args if *args == INDEX_ENTRIES => answer(0, &gitlink_entries(self.subs.iter().map(|(sub, _, _)| *sub))),
                ["submodule", "status"] if self.status_rc != 0 => answer(self.status_rc, ""),
                ["submodule", "status"] => answer(0, &self.subs.iter().map(|(sub, _, _)| format!(" {} {sub}\n", "1".repeat(40))).collect::<String>()),
                ["submodule", "update", ..] => answer(0, ""),
                ["-C", sub, "symbolic-ref", "-q", "HEAD"] => answer(if self.sub(sub).0 { 0 } else { 1 }, ""),
                ["-C", sub, "status", "--porcelain"] => answer(0, if self.sub(sub).1 { " M x\n" } else { "" }),
                other => panic!("모르는 호출: {other:?}"),
            }
        }
    }

    /// 슬롯 폴더의 submodule `sub` 에 작업 트리 표지(`.git` 파일)를 둔다 — `submodule status` 의 ` `·`+` 항목은 표지가 있어야 꺼내진
    /// 것으로 읽는다(`submodule_entries`).
    fn populate(slot: &Path, sub: &str) {
        let tree = sub.split('/').fold(slot.to_path_buf(), |path, part| path.join(part));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(GIT_MARKER), "gitdir: x\n").unwrap();
    }

    fn resync(model: &SubmoduleGit) -> (Result<(), SlotGitError>, String) {
        let home = SlotHome::bare_only();
        for (sub, _, _) in &model.subs {
            populate(&home.slot, sub);
        }
        let (out, stderr) = home.out();
        let ctx = home.ctx(model, &out);
        let git = SlotGit::new(model, &home.env, &home.slot).unwrap();
        let result = resync_submodules_selective(&ctx, &git);
        (result, stderr.text())
    }

    #[test]
    fn resync_is_selective_by_role_and_dirtiness() {
        // 12.2절 42·43·44·46: 분리 HEAD 이고 깨끗한 것만 받는다, 브랜치 위는 건너뛰고, dirty 는 경고 뒤 건너뛴다.
        let clean = SubmoduleGit::new(&[("vendor/sub", false, false)], 0);
        assert!(resync(&clean).0.is_ok());
        assert_eq!(clean.resynced(), ["vendor/sub"]);
        assert!(clean.calls.borrow().contains(&["submodule", "update", "--init", "--recursive", "--force", "--", "vendor/sub"].map(String::from).to_vec()));
        let on_branch = SubmoduleGit::new(&[("vendor/sub", true, false)], 0);
        resync(&on_branch).0.unwrap();
        assert!(on_branch.resynced().is_empty());
        let dirty = SubmoduleGit::new(&[("vendor/sub", false, true)], 0);
        let (result, stderr) = resync(&dirty);
        result.unwrap();
        assert!(dirty.resynced().is_empty());
        assert_eq!(
            stderr,
            "[경고] submodule 'vendor/sub' 이 detached 이나 미커밋 변경으로 dirty — pin 재동기 skip (작업 보호). 정리 후 재-alloc 하면 재동기된다.\n"
        );
        let mixed = SubmoduleGit::new(&[("vendor/consume", false, false), ("libs/dev", true, false), ("vendor/wip", false, true)], 0);
        let (result, stderr) = resync(&mixed);
        result.unwrap();
        assert_eq!(mixed.resynced(), ["vendor/consume"]);
        assert!(stderr.contains("vendor/wip"));
    }

    #[test]
    fn resync_without_submodules_and_status_failure() {
        // 12.2절 45: submodule 없음은 아무것도 하지 않는다. 47: 조회 실패는 Rust 에서 엔진 오류(F2, D5), submodule 별 조회 없음.
        let none = SubmoduleGit::new(&[], 0);
        resync(&none).0.unwrap();
        assert_eq!(*none.calls.borrow(), [INDEX_ENTRIES.map(String::from).to_vec()]);
        let failing = SubmoduleGit::new(&[("vendor/sub", false, false)], 1);
        let (result, _) = resync(&failing);
        assert_eq!(result.unwrap_err().type_name(), "명령 실패");
        assert!(!failing.calls.borrow().iter().any(|args| args[0] == "-C"));
    }

    const PIN: &str = "1111111111111111111111111111111111111111";
    const OTHER: &str = "2222222222222222222222222222222222222222";

    /// 표에 없는 호출은 패닉하는 가짜 실행기의 호출 목록(인자를 한 칸 띄어 붙인 글).
    fn scripted_calls(git: &ScriptedGit) -> Vec<String> {
        git.calls.borrow().iter().map(|(_, args, _, _)| args.join(" ")).collect()
    }

    /// 표시 `-` 항목 하나(`sub`)의 가짜 실행기 — gitlink 태그 없음, `-C <sub> rev-parse --show-prefix` 는 (종료 코드, 표준 출력, 표준 오류).
    fn unset_git(sub: &'static str, prefix: (i32, &'static str, &'static str)) -> ScriptedGit {
        let literal: &'static str = Box::leak(format!(":(literal){sub}").into_boxed_str());
        ScriptedGit::new()
            .answer(&INDEX_ENTRIES, move || ok(0, &gitlink_entries([sub]), ""))
            .answer(&["submodule", "status"], move || ok(0, &format!("-{PIN} {sub}\n"), ""))
            .answer(&["ls-files", "-t", "-s", "-z", "--", literal], || ok(0, "", ""))
            .answer(&["-C", sub, "rev-parse", "--show-prefix"], move || ok(prefix.0, prefix.1, prefix.2))
    }

    #[test]
    fn resync_warnings_and_unset_submodule_kinds() {
        // K1·K2 경고 글(Python `_resync_submodules_selective` 와 바이트가 같다)과 표시 `-`·`+` 의 역할 갈래.
        let home = SlotHome::bare_only();
        for sub in ["a", "b", "d"] {
            populate(&home.slot, sub);
        }
        let slot_text = display(&home.slot);
        let detached = |git: ScriptedGit, sub: &'static str| {
            git.answer(&["-C", sub, "symbolic-ref", "-q", "HEAD"], || ok(1, "", ""))
                .answer(&["-C", sub, "status", "--porcelain"], || ok(0, "", ""))
        };
        let run_resync = |git: &ScriptedGit| {
            let (out, stderr) = home.out();
            let result = resync_submodules_selective(&home.ctx(git, &out), &SlotGit::new(git, &home.env, &home.slot).unwrap());
            (result, stderr.text())
        };
        let statuses = |git: &ScriptedGit| submodule_statuses(&SlotGit::new(git, &home.env, &home.slot).unwrap(), &slot_text).unwrap();
        let status = |path: &str, kind: &str, warning: bool| SubmoduleStatus { path: path.into(), kind: kind.into(), warning, dirty: false };
        // (1) K2: a 의 받기 실패는 경고 한 줄 뒤 다음(b)으로 간다.
        let failing = ScriptedGit::new()
            .answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["a", "b"]), ""))
            .answer(&["submodule", "status"], || ok(0, &format!(" {PIN} a\n {PIN} b\n"), ""))
            .answer(&["submodule", "update", "--init", "--recursive", "--force", "--", "a"], || ok(1, "", "fatal: x\n"))
            .answer(&["submodule", "update", "--init", "--recursive", "--force", "--", "b"], || ok(0, "", ""));
        let failing = detached(detached(failing, "a"), "b");
        let (result, stderr) = run_resync(&failing);
        result.unwrap();
        assert_eq!(stderr, "[경고] submodule 'a' pin 재동기 실패 (rc=1): fatal: x — drift 잔존 가능(fail-soft·checkout 은 성공).\n");
        assert_eq!(failing.count(&["submodule", "update", "--init", "--recursive", "--force", "--", "b"]), 1);
        // (2) K1: 표시 `-` 항목의 gitlink 조회 실패는 경고 한 줄 뒤 끝낸다(받기 없음).
        let refused = ScriptedGit::new()
            .answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["c"]), ""))
            .answer(&["submodule", "status"], || ok(0, &format!("-{PIN} c\n"), ""))
            .answer(&["ls-files", "-t", "-s", "-z", "--", ":(literal)c"], || ok(128, "", "fatal: x\n"));
        let (result, stderr) = run_resync(&refused);
        result.unwrap();
        assert_eq!(stderr, format!("[경고] submodule 분류 실패: {slot_text} 폴더 제한 거부. `git ls-files -t -s` 실패 (rc=128): fatal: x\n"));
        assert_eq!(scripted_calls(&refused), ["ls-files -s -z --full-name -- :/", "submodule status", "ls-files -t -s -z -- :(literal)c"]);
        // (3) 역할: '+' 분리 HEAD 는 drift·경고, 표시 '-' 이고 채워짐(show-prefix 0, 빈 표준 출력)은 pin 과 작업 HEAD 를 비교한다.
        let plus = detached(ScriptedGit::new().answer(&INDEX_ENTRIES, || ok(0, &gitlink_entries(["d"]), "")).answer(&["submodule", "status"], || ok(0, &format!("+{PIN} d\n"), "")), "d");
        assert_eq!(statuses(&plus), [status("d", "drift", true)]);
        for (work, kind, noise) in [(PIN, "pinned", ""), (OTHER, "drift", ""), (PIN, "pinned", "trace: 잡음\n")] {
            let populated = detached(unset_git("e", (0, "", noise)), "e")
                .answer(&["rev-parse", "HEAD:e"], || ok(0, &format!("{PIN}\n"), ""))
                .answer(&["-C", "e", "rev-parse", "HEAD"], move || ok(0, &format!("{work}\n"), ""));
            assert_eq!(statuses(&populated), [status("e", kind, kind == "drift")], "작업 HEAD {work}, 표준 오류 {noise:?}");
        }
        let uninitialized = unset_git("f", (128, "", "fatal: cannot change to 'f'\n"));
        assert_eq!(statuses(&uninitialized), [status("f", "uninitialized", true)]);
        // 채워진 비활성 항목의 재동기는 분류 뒤 아무것도 부르지 않는다(브랜치·dirty 확인과 받기 없음).
        let populated = unset_git("e", (0, "", ""));
        let (result, stderr) = run_resync(&populated);
        result.unwrap();
        assert_eq!(stderr, "");
        assert_eq!(scripted_calls(&populated), ["ls-files -s -z --full-name -- :/", "submodule status", "ls-files -t -s -z -- :(literal)e", "-C e rev-parse --show-prefix"]);
        // (4) 초기화 안 됨 항목의 재동기는 브랜치·dirty 확인 없이 받기만 부른다.
        let uninitialized = unset_git("f", (128, "", "fatal: cannot change to 'f'\n"))
            .answer(&["submodule", "update", "--init", "--recursive", "--force", "--", "f"], || ok(0, "", ""));
        let (result, stderr) = run_resync(&uninitialized);
        result.unwrap();
        assert_eq!(stderr, "");
        assert_eq!(
            scripted_calls(&uninitialized),
            ["ls-files -s -z --full-name -- :/", "submodule status", "ls-files -t -s -z -- :(literal)f", "-C f rev-parse --show-prefix", "submodule update --init --recursive --force -- f"]
        );
    }

    #[test]
    fn populated_inactive_submodule_survives_stderr_noise() {
        // 채워진 비활성 submodule(표시 '-')에서 git 이 표준 오류에 줄을 써도(GIT_TRACE=1) 채워짐이고, 재동기가 dirty 를 덮지 않는다.
        let home = SlotHome::new();
        std::fs::write(home.slot.join("vendor/sub/s.txt"), "dirty\n").unwrap();
        home.git(&home.bare, &["config", "--remove-section", "submodule.vendor/sub"]);
        let pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            home.env.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).chain([("GIT_TRACE".into(), "1".into())]).collect();
        let traced = crate::env::Env::from_pairs(pairs);
        let real = RealGit::new(&traced).unwrap();
        let recorder = Recorder::new(&real);
        let (out, _) = home.out();
        let git = SlotGit::new(&recorder, &traced, &home.slot).unwrap();
        let entries = parse_submodule_entries(&git.run_checked(&["submodule", "status"]).unwrap().stdout);
        assert!(entries.contains(&('-', "vendor/sub".to_string())), "전제: 비활성 표시 {entries:?}");
        let probe = git.run(&["-C", "vendor/sub", "rev-parse", "--show-prefix"]).unwrap();
        assert!(probe.code == 0 && !probe.stderr.is_empty(), "전제: 표준 오류에 줄이 섞인다 {probe:?}");
        let slot_text = display(&home.slot);
        assert_eq!(classify_unset_submodules(&git, &entries, &slot_text).unwrap(), [("vendor/sub".to_string(), KIND_POPULATED)]);
        recorder.take();
        resync_submodules_selective(&home.ctx(&recorder, &out), &git).unwrap();
        // 활성인 libs/한 글 은 분리 HEAD 이고 깨끗해 받는다. vendor/sub 는 받지 않는다.
        let updates: Vec<String> = home.call_lines(&recorder.take()).into_iter().filter(|line| line.contains("submodule update")).collect();
        assert_eq!(updates, ["cap {slot} | submodule update --init --recursive --force -- libs/한 글 | 1800"]);
        assert_eq!(std::fs::read_to_string(home.slot.join("vendor/sub/s.txt")).unwrap(), "dirty\n", "끝 상태: dirty 는 그대로");
    }

    /// 색인에 gitlink 가 없으면 `submodule status` 를 부르지 않는다. `.gitmodules` 파일이 있는지로 보지 않는다. gitlink 가 있는데 파일이 없으면
    /// 지금처럼 오류다. `submodule update` 는 `.gitmodules` 를 읽으므로 그 파일이 색인에 있으면 부른다. 색인을 읽지 못하면 엔진 오류다.
    #[test]
    fn git_submodule_runs_only_when_the_index_has_something_to_do() {
        let home = SlotHome::bare_only();
        let repo = home.home.root.join("work").join("q");
        let inner = repo.join("d");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("f"), "x\n").unwrap();
        home.git(&repo, &["init", "-q"]);
        let real = RealGit::new(&home.env).unwrap();
        // (status 의 성공, 부른 submodule 명령 수, update 를 불러야 하는가)
        let seen = |cwd: &Path| {
            let recorder = Recorder::new(&real);
            let git = SlotGit::new(&recorder, &home.env, cwd).unwrap();
            let status = submodule_status(&git).map_err(|error| error.type_name().to_string());
            let asked = recorder.take().iter().filter(|call| call.args[0] == "submodule").count();
            (status, asked, needs_submodule_update(&git).map_err(|error| error.type_name().to_string()))
        };
        assert_eq!(seen(&repo), (Ok(String::new()), 0, Ok(false)), "커밋도 색인도 없다");
        home.git(&repo, &["add", "-A"]);
        std::fs::write(repo.join(GITMODULES), "[submodule \"sub\"]\n\tpath = sub\n\turl = ../sub\n").unwrap();
        assert_eq!(seen(&repo), (Ok(String::new()), 0, Ok(false)), "추적하지 않는 .gitmodules");
        home.git(&repo, &["add", "-A"]);
        assert_eq!(seen(&repo), (Ok(String::new()), 0, Ok(true)), ".gitmodules 만 있다");
        home.git(&repo, &["update-index", "--add", "--cacheinfo", &format!("{GITLINK_MODE},{PIN},sub")]);
        assert_eq!(seen(&repo), (Ok(format!("-{PIN} sub\n")), 1, Ok(true)));
        let (status, asked, _) = seen(&inner);
        assert!(status.unwrap().contains("sub") && asked == 1, "아래 폴더에서도 저장소 전체를 본다");
        home.git(&repo, &["rm", "-q", "-f", "--cached", GITMODULES]);
        std::fs::remove_file(repo.join(GITMODULES)).unwrap();
        assert_eq!(seen(&repo), (Err("명령 실패".into()), 1, Ok(true)), "gitlink 만 있다");
        std::fs::write(repo.join(".git").join("index"), "x").unwrap();
        assert_eq!(seen(&repo), (Err("명령 실패".into()), 0, Err("명령 실패".into())), "깨진 색인");
    }

    #[test]
    fn checkout_is_plain_only() {
        // 12.2절 8: 없는 브랜치는 0 아님, `-b`·`-B` 로 만들지 않는다(실제 git).
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let git = SlotGit::new(&recorder, &home.env, &home.slot).unwrap();
        let output = checkout(&git, "brand-new").unwrap();
        assert_ne!(output.code, 0);
        assert_eq!(home.call_lines(&recorder.take()), ["cap {slot} | checkout --no-recurse-submodules brand-new | 1800"]);
        assert_eq!(home.git_code(&home.slot, &["show-ref", "--verify", "--quiet", "refs/heads/brand-new"]), 1, "만들지 않았다");
        home.git(&home.slot, &["branch", "t3"]);
        assert_eq!(checkout(&git, "t3").unwrap().code, 0);
    }

    #[test]
    fn real_statuses_and_resync_follow_measured_calls() {
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let recorder = Recorder::new(&real);
        let (out, stderr) = home.out();
        let ctx = home.ctx(&recorder, &out);
        let git = SlotGit::new(&recorder, &home.env, &home.slot).unwrap();
        let slot_text = crate::paths::display(&home.slot);
        let pinned = |path: &str, kind: &str, dirty: bool| SubmoduleStatus { path: path.into(), kind: kind.into(), warning: false, dirty };
        assert_eq!(submodule_statuses(&git, &slot_text).unwrap(), [pinned("libs/한 글", "pinned", false), pinned("vendor/sub", "pinned", false)]);
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "cap {slot} | ls-files -s -z --full-name -- :/ | 1800",
                "cap {slot} | submodule status | 1800",
                "cap {slot} | -C libs/한 글 symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C libs/한 글 status --porcelain | 1800",
                "cap {slot} | -C vendor/sub symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C vendor/sub status --porcelain | 1800",
            ]
        );
        resync_submodules_selective(&ctx, &git).unwrap();
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "cap {slot} | ls-files -s -z --full-name -- :/ | 1800",
                "cap {slot} | submodule status | 1800",
                "cap {slot} | -C libs/한 글 symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C libs/한 글 status --porcelain | 1800",
                "cap {slot} | submodule update --init --recursive --force -- libs/한 글 | 1800",
                "cap {slot} | -C vendor/sub symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C vendor/sub status --porcelain | 1800",
                "cap {slot} | submodule update --init --recursive --force -- vendor/sub | 1800",
            ]
        );
        std::fs::write(home.slot.join("vendor/sub/s.txt"), "dirty\n").unwrap();
        home.git(&home.slot.join("libs/한 글"), &["checkout", "-q", "-b", "dev"]);
        resync_submodules_selective(&ctx, &git).unwrap();
        assert_eq!(
            home.call_lines(&recorder.take()),
            [
                "cap {slot} | ls-files -s -z --full-name -- :/ | 1800",
                "cap {slot} | submodule status | 1800",
                "cap {slot} | -C libs/한 글 symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C vendor/sub symbolic-ref -q HEAD | 1800",
                "cap {slot} | -C vendor/sub status --porcelain | 1800",
            ]
        );
        assert!(stderr.text().contains("'vendor/sub' 이 detached 이나 미커밋 변경으로 dirty"), "{}", stderr.text());
        let statuses = submodule_statuses(&git, &slot_text).unwrap();
        assert_eq!(
            statuses,
            [SubmoduleStatus { path: "libs/한 글".into(), kind: "dev-ahead".into(), warning: false, dirty: false }, pinned("vendor/sub", "pinned", true)]
        );
        assert_eq!(std::fs::read_to_string(home.slot.join("vendor/sub/s.txt")).unwrap(), "dirty\n", "끝 상태: dirty 는 그대로");
    }

    #[test]
    fn statuses_failures_are_engine_errors() {
        // F1: 조회 실패는 빈 목록이 아니라 엔진 오류. F5: submodule dirty 조회 실패도 엔진 오류. 브랜치 확인의 0·1 밖도 엔진 오류.
        let home = SlotHome::bare_only();
        let failing = SubmoduleGit::new(&[("vendor/sub", false, false)], 128);
        let git = SlotGit::new(&failing, &home.env, &home.slot).unwrap();
        assert_eq!(submodule_statuses(&git, "t").unwrap_err().type_name(), "명령 실패");
        populate(&home.slot, "a");
        let sha = "1".repeat(40);
        let odd = crate::git::scripted::ScriptedGit::new()
            .answer(&INDEX_ENTRIES, || crate::git::scripted::ok(0, &gitlink_entries(["a"]), ""))
            .answer(&["submodule", "status"], move || crate::git::scripted::ok(0, &format!(" {sha} a\n"), ""))
            .answer(&["-C", "a", "symbolic-ref", "-q", "HEAD"], || crate::git::scripted::ok(128, "", "fatal: not a git repository\n"))
            .answer(&["-C", "b", "status", "--porcelain"], || crate::git::scripted::ok(128, "", "fatal\n"));
        let git = SlotGit::new(&odd, &home.env, &home.slot).unwrap();
        assert_eq!(submodule_statuses(&git, "t").unwrap_err().type_name(), "명령 실패");
        assert_eq!(submodule_dirty(&git, "b").unwrap_err().type_name(), "명령 실패");
    }

    /// 표시 ` `·`+` 항목은 `<tree>/<경로>/.git` 이 있어야 그대로 두고, 없으면(없음, 경로 중간이 파일) `-` 로 읽는다. `-`·`U` 는
    /// 폴더를 보지 않고 그대로다(git 2.25 는 활성인데 빈 submodule 폴더를 ` ` 로 낸다).
    #[test]
    fn submodule_entries_read_unpopulated_folders_as_uninitialized() {
        let dir = crate::tempdir::TempDir::new();
        let tree = dir.path();
        populate(tree, "has/file");
        std::fs::create_dir_all(tree.join("has").join("dir").join(GIT_MARKER)).unwrap();
        std::fs::create_dir_all(tree.join("empty")).unwrap();
        std::fs::write(tree.join("plain"), "x\n").unwrap();
        let stdout = format!(
            " {PIN} has/file (heads/main)\n+{PIN} has/dir\n {PIN} empty\n+{PIN} missing\n {PIN} plain/sub\n-{PIN} has/file\nU{PIN} gone\n-{PIN} never\n"
        );
        let entries = submodule_entries(tree, &stdout).unwrap();
        let expected = [
            (' ', "has/file"),
            ('+', "has/dir"),
            ('-', "empty"),
            ('-', "missing"),
            ('-', "plain/sub"),
            ('-', "has/file"),
            ('U', "gone"),
            ('-', "never"),
        ];
        assert_eq!(entries, expected.map(|(flag, path)| (flag, path.to_string())));
    }

    /// `.git` 을 읽는 없음·중간 파일 밖의 OS 오류(탐색 권한 없는 폴더)는 엔진 오류다.
    #[cfg(unix)]
    #[test]
    fn submodule_entries_other_os_errors_are_engine_errors() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::tempdir::TempDir::new();
        let locked = dir.path().join("locked");
        std::fs::create_dir_all(locked.join("sub")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = submodule_entries(dir.path(), &format!(" {PIN} locked/sub\n"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.unwrap_err().kind, "OS 오류");
    }

    // ── upstream 해소 (T-1121, 저장 측정 `upstream.*`, K3·D7) ──

    #[test]
    fn upstream_status_reads_exit_code_128_as_unresolved() {
        let home = SlotHome::new();
        let real = RealGit::new(&home.env).unwrap();
        let git = SlotGit::new(&real, &home.env, &home.slot).unwrap();
        assert_eq!(upstream_status(&git).unwrap(), (None, false), "분리 HEAD");
        home.git(&home.slot, &["checkout", "-q", "-b", "a1"]);
        assert_eq!(upstream_status(&git).unwrap(), (None, false), "추적 없음");
        home.git(&home.slot, &["branch", "-q", "--set-upstream-to=origin/main"]);
        assert_eq!(upstream_status(&git).unwrap(), (Some("origin/main".into()), true), "설정됨");
        home.git(&home.bare, &["update-ref", "-d", "refs/remotes/origin/main"]);
        assert_eq!(upstream_status(&git).unwrap(), (None, false), "추적 ref 사라짐");
        let not_repo = home.cwd.join("not-repo");
        std::fs::create_dir_all(&not_repo).unwrap();
        assert_eq!(upstream_status(&SlotGit::new(&real, &home.env, &not_repo).unwrap()).unwrap(), (None, false), "저장소 아님");
    }

    #[test]
    fn upstream_status_other_exit_codes_are_engine_errors() {
        // D7: 0·128 밖은 엔진 오류(Python 은 미해소). 종료 코드 0 의 빈 이름은 미해소, 이름은 표준 출력만 읽는다.
        let home = SlotHome::bare_only();
        let args = ["rev-parse", "--abbrev-ref", "@{upstream}"];
        for (code, stdout, expected) in [(0, "  \n", Some((None, false))), (0, "origin/a5\n", Some((Some("origin/a5".to_string()), true))), (129, "", None)] {
            let git = ScriptedGit::new().answer(&args, move || ok(code, stdout, "warning: x\n"));
            let slot_git = SlotGit::new(&git, &home.env, &home.slot).unwrap();
            match expected {
                Some(value) => assert_eq!(upstream_status(&slot_git).unwrap(), value),
                None => assert_eq!(upstream_status(&slot_git).unwrap_err().type_name(), "명령 실패"),
            }
        }
    }
}

//! 리뷰 diff 만들기 (Python `infra/review_diff.py` 의 R4-07 몫): diff 단계 표, 단계 하나의 git 실행 묶음, 리뷰 대상 diff 와 읽기 명령,
//! 후보 슬롯의 변경 판정.
//!
//! git 호출 차례와 인자는 Python 과 같다(설계 표 5-1). 출력은 `GitRunner` 의 손실 디코드와 보편 줄바꿈이라 같은 저장소 상태면 지문
//! (`target_rev_fingerprint`)이 v1.10.x 기록과 같다. git 실패 글은 Python `RuntimeError` 글이고 엔진 오류 종류도 `RuntimeError` 다(명령이
//! 이 종류로 가른다). Python 과 다른 곳: 후보 판정의 git 실패(D2)와 추적 안 된 파일 조회 실패(D3)는 "변경 없음" 대신 오류다. 완료
//! 기록 측정 폭(11정의)은 R4-12 로 넘겼다.

use crate::git::{shown_argv, GitRunner};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_strip;
use std::path::Path;

/// 작업 트리 단계가 비었을 때의 대체 단계(직전 커밋 한 칸).
pub const COMMIT_FALLBACK_BASE: &str = "HEAD~1..HEAD";
/// 작업 트리 단계의 base.
const WORKTREE_BASE: &str = "HEAD";
/// 추적 안 된 파일의 새 파일 diff 왼쪽(git 이 글자 그대로 특수 취급한다).
const DEV_NULL_DIFF_OPERAND: &str = "/dev/null";
/// `--no-index` 는 차이가 있으면 rc 1 이다.
const NO_INDEX_DIFFERENCES_RC: i32 = 1;
/// git 실패 글의 Python 예외 이름.
const GIT_FAILURE_KIND: &str = "RuntimeError";

/// `_diff_bases(base)` — 한 폭을 이루는 단계(앞 단계가 비었을 때만 다음 단계). `HEAD` 는 작업 트리 다음 직전 커밋 한 칸이다.
pub fn diff_bases(base: &str) -> Vec<&str> {
    if base == WORKTREE_BASE { vec![base, COMMIT_FALLBACK_BASE] } else { vec![base] }
}

/// `_slot_selection_bases(base)` — 후보 슬롯 판정의 근거가 되는 단계(사용자가 준 base 자신뿐).
pub fn slot_selection_bases(base: &str) -> Vec<&str> {
    diff_bases(base).into_iter().filter(|stage| *stage == base).collect()
}

/// git 실행 하나 — `args` 는 `git -C <뿌리>` 뒤 인자다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRun {
    pub args: Vec<String>,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn git_failure(detail: String) -> EngineError {
    EngineError::new(GIT_FAILURE_KIND, detail)
}

fn run_git(git: &dyn GitRunner, root: &Path, args: Vec<String>) -> Result<DiffRun, EngineError> {
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git.run(root, &borrowed, &[], None)?;
    Ok(DiffRun { args, code: output.code, stdout: output.stdout, stderr: output.stderr })
}

fn strings<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    items.into_iter().map(str::to_string).collect()
}

/// `_untracked_paths` — 검토 폭 안의 추적 안 된 새 파일(`.gitignore` 제외). 조회 실패는 오류다(D3).
fn untracked_paths(git: &dyn GitRunner, root: &Path, paths: &[String]) -> Result<Vec<String>, EngineError> {
    let mut args = strings(["ls-files", "--others", "--exclude-standard", "-z", "--"]);
    args.extend(paths.iter().cloned());
    let run = run_git(git, root, args)?;
    if run.code != 0 {
        return Err(git_failure(format!("git ls-files 실패 (rc={}): {}", run.code, py_strip(&run.stderr))));
    }
    Ok(run.stdout.split('\0').filter(|entry| !entry.is_empty()).map(str::to_string).collect())
}

/// `_stage_diff_runs` — 한 단계의 git 실행. `HEAD` 단계는 스테이징·작업 트리 둘과 추적 안 된 파일마다 `--no-index`(rc 1 은 0 으로 본다),
/// 그 밖은 `diff <base>` 하나다. `untracked` 를 주면 추적 안 된 파일 포함을 호출부가 정한다. `extra_args` 는 같은 폭의 다른 형식이다.
pub fn stage_diff_runs(
    git: &dyn GitRunner,
    root: &Path,
    stage_base: &str,
    paths: &[String],
    extra_args: &[&str],
    untracked: Option<bool>,
) -> Result<Vec<DiffRun>, EngineError> {
    let arg_sets: Vec<Vec<&str>> = if stage_base == WORKTREE_BASE { vec![vec!["--cached"], vec![]] } else { vec![vec![stage_base]] };
    let mut runs = Vec::new();
    for set in arg_sets {
        let mut args = strings(["diff"]);
        args.extend(strings(extra_args.iter().copied()));
        args.extend(strings(set));
        args.push("--".to_string());
        args.extend(paths.iter().cloned());
        runs.push(run_git(git, root, args)?);
    }
    if untracked.unwrap_or(stage_base == WORKTREE_BASE) {
        for path in untracked_paths(git, root, paths)? {
            let mut args = strings(["diff", "--no-index"]);
            args.extend(strings(extra_args.iter().copied()));
            args.extend(strings(["--", DEV_NULL_DIFF_OPERAND]));
            args.push(path);
            let mut run = run_git(git, root, args)?;
            if run.code == NO_INDEX_DIFFERENCES_RC {
                run.code = 0;
            }
            runs.push(run);
        }
    }
    Ok(runs)
}

/// 선택된 변경의 본문과 리뷰어가 읽을 좌표.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDiff {
    /// 지문을 재는 본문(성공한 실행의 stdout 이어 붙임).
    pub text: String,
    /// 본문을 낸 단계.
    pub base: String,
    /// 대상 표시 글.
    pub target: String,
    /// 바뀐 경로(처음 나온 차례, 겹침 없음).
    pub paths: Vec<String>,
    /// 실행마다 `git -C <뿌리> --no-pager diff --no-ext-diff --no-color …`.
    pub read_commands: Vec<Vec<String>>,
}

fn joined_success(runs: &[DiffRun]) -> String {
    runs.iter().filter(|run| run.code == 0).map(|run| run.stdout.as_str()).collect()
}

fn target_label(stage_base: &str) -> String {
    if stage_base == WORKTREE_BASE {
        "INDEX/WORKTREE (untracked 포함)".to_string()
    } else if stage_base == COMMIT_FALLBACK_BASE {
        format!("HEAD (커밋 비교 {stage_base})")
    } else if stage_base.contains("..") {
        format!("커밋 비교 범위: {stage_base}")
    } else {
        format!("Git 비교식: {stage_base} (index/작업트리 비교 시 untracked 미포함)")
    }
}

/// `extract_diff(home, base, paths)` — 단계 표 차례로 본문을 재고, 바뀐 단계에서 실행마다 이름 목록을 물어 바뀐 경로와 읽기 명령을
/// 돌려준다. 실패 규칙은 설계 표 5-3 이다. 모든 단계가 비면 마지막 단계의 "변경 없음" 이다.
pub fn extract_diff(git: &dyn GitRunner, root: &Path, base: &str, paths: &[String]) -> Result<ReviewDiff, EngineError> {
    let stages = diff_bases(base);
    let mut last = (String::new(), String::new());
    for stage_base in stages {
        let runs = stage_diff_runs(git, root, stage_base, paths, &[], None)?;
        let text = joined_success(&runs);
        let has_text = !py_strip(&text).is_empty();
        if let Some(run) = runs.iter().find(|run| run.code != 0 && (base != WORKTREE_BASE || stage_base == WORKTREE_BASE || has_text)) {
            return Err(git_failure(format!("git diff 실패 (rc={}): {}", run.code, py_strip(&run.stderr))));
        }
        if !has_text {
            last = (text, stage_base.to_string());
            continue;
        }
        let mut changed: Vec<String> = Vec::new();
        let mut read_commands = Vec::new();
        for run in &runs {
            let mut names_args = vec![run.args[0].clone(), "--name-only".to_string(), "-z".to_string()];
            names_args.extend(run.args[1..].iter().cloned());
            let names = run_git(git, root, names_args)?;
            let no_index = run.args.iter().any(|arg| arg == "--no-index");
            if names.code != 0 && !(no_index && names.code == NO_INDEX_DIFFERENCES_RC) {
                return Err(git_failure(format!("git diff 파일 목록 조회 실패 (rc={}): {}", names.code, py_strip(&names.stderr))));
            }
            let entries: Vec<&str> = names.stdout.split('\0').filter(|entry| !entry.is_empty()).collect();
            if !py_strip(&run.stdout).is_empty() && entries.is_empty() {
                return Err(git_failure("git diff 본문과 변경 파일 목록이 일치하지 않습니다".to_string()));
            }
            for entry in entries {
                if !changed.iter().any(|known| known == entry) {
                    changed.push(entry.to_string());
                }
            }
            let mut read = vec!["--no-pager", "diff", "--no-ext-diff", "--no-color"];
            read.extend(run.args[1..].iter().map(String::as_str));
            read_commands.push(shown_argv(root, &read));
        }
        return Ok(ReviewDiff { text, base: stage_base.to_string(), target: target_label(stage_base), paths: changed, read_commands });
    }
    Ok(ReviewDiff { text: last.0, base: last.1, target: "변경 없음".to_string(), paths: Vec::new(), read_commands: Vec::new() })
}

/// `_candidate_has_diff` — 후보 슬롯이 한 단계에서 변경을 갖는가(이름 목록 호출 없음). git 실패는 "변경 없음" 대신 오류다(D2, PM 판단 P6).
pub fn stage_has_diff(git: &dyn GitRunner, root: &Path, stage_base: &str, paths: &[String]) -> Result<bool, EngineError> {
    let runs = stage_diff_runs(git, root, stage_base, paths, &[], None)?;
    if let Some(run) = runs.iter().find(|run| run.code != 0) {
        return Err(git_failure(format!("git diff 실패 (rc={}): {}", run.code, py_strip(&run.stderr))));
    }
    Ok(!py_strip(&joined_success(&runs)).is_empty())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::git::scripted::Intercept;
    use crate::git::{GitError, GitOutput, RealGit};
    use crate::harness::delegate_fixture::Fixture;
    use pm_core::reviewer_budget::target_rev_fingerprint;
    use pm_core::sha256::sha256_hex;
    use std::path::PathBuf;

    /// 격리한 git 설정의 저장소(`seed.py` 커밋 하나).
    pub(crate) fn git_repo(fixture: &Fixture, name: &str) -> PathBuf {
        let root = fixture.dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let git = RealGit::new(&fixture.env).unwrap();
        git_ok(&git, &root, &["init", "-q"]);
        std::fs::write(root.join("seed.py"), "seed\n").unwrap();
        git_ok(&git, &root, &["add", "seed.py"]);
        git_ok(&git, &root, &["commit", "-q", "-m", "seed"]);
        root
    }

    pub(crate) fn git_ok(git: &dyn GitRunner, root: &Path, args: &[&str]) -> String {
        let output = git.run(root, args, &[], None).unwrap();
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        output.stdout
    }

    fn untracked(root: &Path, name: &str, lines: usize) {
        let body: String = (0..lines).map(|index| format!("n{index}\n")).collect();
        std::fs::write(root.join(name), body).unwrap();
    }

    fn paths(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// 읽기 명령을 격리 환경으로 다시 돌린 (rc, stdout). stdout 은 엔진 출력과 같은 규칙(손실 디코드·보편 줄바꿈)으로 읽는다.
    fn replay(fixture: &Fixture, argv: &[String]) -> (i32, String) {
        let output = std::process::Command::new(&argv[0]).args(&argv[1..]).env_clear().envs(fixture.env.iter()).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n").replace('\r', "\n");
        (output.status.code().unwrap(), text)
    }

    /// Python `test_diff_width_table_and_slot_ownership_evidence_are_stated_once` — 폭 표 한 곳, 소유 근거는 명시 base 만.
    #[test]
    fn diff_width_table_and_slot_ownership_evidence_are_stated_once() {
        assert_eq!(diff_bases("HEAD"), ["HEAD", "HEAD~1..HEAD"]);
        assert_eq!(diff_bases("main"), ["main"]);
        assert_eq!(slot_selection_bases("HEAD"), ["HEAD"]);
        assert_eq!(slot_selection_bases("main"), ["main"]);
        assert_eq!(slot_selection_bases("HEAD~1..HEAD"), ["HEAD~1..HEAD"]);
    }

    /// Python `test_untracked_new_files_appear_in_the_review_diff` — 새 파일이 본문에 실리고 지문은 본문 UTF-8 의 sha256 이다.
    #[test]
    fn untracked_new_files_appear_in_the_review_diff() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        untracked(&root, "new_module.py", 3);
        let git = RealGit::new(&fixture.env).unwrap();
        let diff = extract_diff(&git, &root, "HEAD", &paths(&["new_module.py"])).unwrap();
        assert!(diff.text.contains("new file mode") && diff.text.contains("new_module.py") && diff.text.contains("+n0"));
        assert_eq!(diff.paths, ["new_module.py"]);
        assert_eq!((diff.base.as_str(), diff.target.as_str()), ("HEAD", "INDEX/WORKTREE (untracked 포함)"));
        assert!(diff.read_commands.iter().any(|argv| argv.contains(&"--no-index".to_string()) && argv.last().unwrap() == "new_module.py"));
        assert_eq!(target_rev_fingerprint(&diff.text), format!("sha256:{}", sha256_hex(diff.text.as_bytes())));
    }

    /// Python `test_review_coordinates_replay_the_selected_git_stage`(3) — 읽기 명령을 다시 돌리면 본문과 같다.
    #[test]
    fn review_coordinates_replay_the_selected_git_stage() {
        for base in ["HEAD", "HEAD~1", "HEAD~1..HEAD"] {
            let fixture = Fixture::new();
            let root = git_repo(&fixture, "repo");
            let git = RealGit::new(&fixture.env).unwrap();
            std::fs::write(root.join("seed.py"), "seed\ncommitted\n").unwrap();
            git_ok(&git, &root, &["add", "seed.py"]);
            git_ok(&git, &root, &["commit", "-q", "-m", "second"]);
            if base != "HEAD" {
                std::fs::write(root.join("seed.py"), "seed\nworking\n").unwrap();
            }
            untracked(&root, "outside.py", 3);
            let review = extract_diff(&git, &root, base, &paths(&["seed.py"])).unwrap();
            assert_eq!(review.base, if base == "HEAD" { "HEAD~1..HEAD" } else { base }, "{base}");
            assert_eq!(review.paths, ["seed.py"]);
            assert!(!review.text.contains("outside.py"));
            let replayed: String = review.read_commands.iter().map(|argv| replay(&fixture, argv).1).collect();
            assert_eq!(replayed, review.text, "{base}");
            assert_eq!(replayed.contains("+working"), base == "HEAD~1");
            assert_eq!(replayed.contains("+committed"), base != "HEAD~1");
        }
    }

    /// Python `test_review_preserves_canceling_staged_and_unstaged_changes` — 스테이징과 작업 트리가 서로 지워도 둘 다 싣는다.
    #[test]
    fn review_preserves_canceling_staged_and_unstaged_changes() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let git = RealGit::new(&fixture.env).unwrap();
        std::fs::write(root.join("seed.py"), "staged\n").unwrap();
        git_ok(&git, &root, &["add", "seed.py"]);
        std::fs::write(root.join("seed.py"), "seed\n").unwrap();
        let review = extract_diff(&git, &root, "HEAD", &paths(&["seed.py"])).unwrap();
        assert_eq!((review.base.as_str(), review.paths.clone()), ("HEAD", paths(&["seed.py"])));
        assert!(review.text.contains("+staged") && review.text.contains("-staged"));
        assert_eq!(review.read_commands.len(), 2);
        assert!(review.read_commands[0].contains(&"--cached".to_string()) && !review.read_commands[1].contains(&"--cached".to_string()));
        assert_eq!(review.read_commands[0][..7], ["git", "-C", &crate::paths::display(&root), "--no-pager", "diff", "--no-ext-diff", "--no-color"]);
        let replayed: String = review.read_commands.iter().map(|argv| replay(&fixture, argv).1).collect();
        assert_eq!(replayed, review.text);
    }

    /// Python `test_review_paths_preserve_untracked_deleted_renamed_and_binary_files`(4) — 이름 바꿈·지움·바이너리·이상한 이름의 새 파일.
    #[test]
    fn review_paths_preserve_untracked_deleted_renamed_and_binary_files() {
        let names: &[&str] = if cfg!(windows) { &["한글 공백 '파일'.py", " leading.py"] } else { &["한글 공백 '파일'.py", " leading.py", "quote\"file.py", "line\nfile.py"] };
        for unusual in names {
            let fixture = Fixture::new();
            let root = git_repo(&fixture, "repo");
            let git = RealGit::new(&fixture.env).unwrap();
            std::fs::write(root.join("deleted.py"), "deleted\n").unwrap();
            std::fs::write(root.join("binary.bin"), b"\x00old\xff").unwrap();
            git_ok(&git, &root, &["add", "-A"]);
            git_ok(&git, &root, &["commit", "-q", "-m", "boundary seed"]);
            git_ok(&git, &root, &["mv", "seed.py", "renamed.py"]);
            std::fs::remove_file(root.join("deleted.py")).unwrap();
            std::fs::write(root.join("binary.bin"), b"\x00new\xfe").unwrap();
            std::fs::write(root.join(unusual), "UNTRACKED_SENTINEL\n").unwrap();
            let review = extract_diff(&git, &root, "HEAD", &paths(&["."])).unwrap();
            let mut found = review.paths.clone();
            found.sort();
            let mut expected = paths(&["renamed.py", "deleted.py", "binary.bin", unusual]);
            expected.sort();
            assert_eq!(found, expected, "{unusual:?}");
            assert!(review.text.contains("Binary files") && review.text.contains("deleted file mode") && review.text.contains("UNTRACKED_SENTINEL"));
            let no_index = review.read_commands.iter().find(|argv| argv.contains(&"--no-index".to_string())).unwrap();
            let (code, stdout) = replay(&fixture, no_index);
            assert_eq!(code, 1);
            assert!(stdout.contains("UNTRACKED_SENTINEL"));
        }
    }

    /// Python `test_explicit_commit_range_excludes_untracked_review_input` — 커밋 범위는 추적 안 된 파일을 싣지 않는다.
    #[test]
    fn explicit_commit_range_excludes_untracked_review_input() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let git = RealGit::new(&fixture.env).unwrap();
        std::fs::write(root.join("seed.py"), "committed\n").unwrap();
        git_ok(&git, &root, &["add", "-A"]);
        git_ok(&git, &root, &["commit", "-q", "-m", "second"]);
        untracked(&root, "outside.py", 3);
        let review = extract_diff(&git, &root, "HEAD~1..HEAD", &paths(&["."])).unwrap();
        assert_eq!(review.paths, ["seed.py"]);
        assert!(!review.text.contains("outside.py"));
        assert_eq!(review.read_commands.len(), 1);
        assert!(!review.read_commands[0].contains(&"--no-index".to_string()));
        assert_eq!(review.target, "HEAD (커밋 비교 HEAD~1..HEAD)", "명시한 대체 단계 글도 대체 단계 표시다(Python 판정 차례)");
    }

    /// Python `test_review_untracked_name_matching_git_subcommand`(2) — 이름이 git 하위 명령과 같은 새 파일, 읽기 명령의 rc 와 본문.
    #[test]
    fn review_untracked_name_matching_git_subcommand() {
        for scope in [&["."][..], &["ls-files"][..]] {
            let fixture = Fixture::new();
            let root = git_repo(&fixture, "repo");
            std::fs::write(root.join("ls-files"), "UNTRACKED_LS_FILES_SENTINEL\n").unwrap();
            let real = RealGit::new(&fixture.env).unwrap();
            let review = extract_diff(&real, &root, "HEAD", &paths(scope)).unwrap();
            assert_eq!((review.base.as_str(), review.paths.clone()), ("HEAD", paths(&["ls-files"])));
            assert!(review.text.contains("+UNTRACKED_LS_FILES_SENTINEL"));
            let replayed: Vec<(i32, String)> = review.read_commands.iter().map(|argv| replay(&fixture, argv)).collect();
            assert_eq!(replayed.iter().map(|(code, _)| *code).collect::<Vec<_>>(), [0, 0, 1]);
            assert_eq!(replayed.iter().map(|(_, text)| text.as_str()).collect::<String>(), review.text);
            let last = review.read_commands.last().unwrap();
            assert_eq!(last[last.len() - 2..], ["/dev/null", "ls-files"]);
            let failing = Intercept::new(&real).on(&["ls-files"], |_, _, _| Ok(GitOutput { code: 128, stdout: String::new(), stderr: "untracked query failed\n".into() }));
            let error = extract_diff(&failing, &root, "HEAD", &paths(scope)).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("RuntimeError", "git ls-files 실패 (rc=128): untracked query failed"));
        }
    }

    /// Python `test_review_metadata_queries_fail_closed`(바꿔 옮김: 이름 목록 실패는 가짜 `GitRunner`) — 없는 base, 이름 목록 실패.
    #[test]
    fn review_metadata_queries_fail_closed() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let real = RealGit::new(&fixture.env).unwrap();
        let error = extract_diff(&real, &root, "missing-base", &paths(&["."])).unwrap_err();
        assert_eq!(error.kind, "RuntimeError");
        assert!(error.detail.starts_with("git diff 실패 (rc=128): fatal: bad revision 'missing-base'"), "{}", error.detail);
        std::fs::write(root.join("seed.py"), "edited\n").unwrap();
        let failing = Intercept::new(&real).on(&["diff", "--name-only"], |_, _, _| Ok(GitOutput { code: 128, stdout: String::new(), stderr: "name query failed".into() }));
        let error = extract_diff(&failing, &root, "HEAD", &paths(&["."])).unwrap_err();
        assert_eq!(error.detail, "git diff 파일 목록 조회 실패 (rc=128): name query failed");
        let empty_names = Intercept::new(&real).on(&["diff", "--name-only"], |_, _, _| Ok(GitOutput { code: 0, stdout: String::new(), stderr: String::new() }));
        assert_eq!(extract_diff(&empty_names, &root, "HEAD", &paths(&["."])).unwrap_err().detail, "git diff 본문과 변경 파일 목록이 일치하지 않습니다");
        let missing = Intercept::new(&real).on(&["diff"], |_, _, _| Err(GitError::Missing));
        assert_eq!(extract_diff(&missing, &root, "HEAD", &paths(&["."])).unwrap_err().kind, "FileNotFoundError");
    }

    /// 커밋 하나 저장소 — 작업 트리가 비면 `HEAD~1..HEAD`(rc 128)를 견뎌 "변경 없음" 이다. 바뀌지 않은 저장소의 단계 표.
    #[test]
    fn single_commit_repository_tolerates_the_fallback_failure() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let git = RealGit::new(&fixture.env).unwrap();
        let review = extract_diff(&git, &root, "HEAD", &paths(&["."])).unwrap();
        assert_eq!((review.text.as_str(), review.base.as_str(), review.target.as_str()), ("", "HEAD~1..HEAD", "변경 없음"));
        assert!(review.paths.is_empty() && review.read_commands.is_empty());
        assert!(!stage_has_diff(&git, &root, "HEAD", &paths(&["."])).unwrap());
    }

    /// CRLF·잘못된 UTF-8 이 든 diff — 엔진 글은 손실 디코드와 보편 줄바꿈이고 지문은 그 글의 지문이다(측정 B 보충).
    #[test]
    fn lossy_utf8_and_crlf_are_read_like_python() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let git = RealGit::new(&fixture.env).unwrap();
        std::fs::write(root.join("seed.py"), b"seed\r\n\xffbad\r\n").unwrap();
        let review = extract_diff(&git, &root, "HEAD", &paths(&["seed.py"])).unwrap();
        assert!(review.text.contains("+\u{fffd}bad\n") && !review.text.contains('\r'), "{:?}", review.text);
        assert_eq!(target_rev_fingerprint(&review.text), format!("sha256:{}", sha256_hex(review.text.as_bytes())));
    }

    /// 후보 판정 — 바뀐 저장소는 참, 없는 base 와 추적 안 된 파일 조회 실패는 "변경 없음" 대신 오류다(D2, D3).
    #[test]
    fn candidate_judgement_fails_closed() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let real = RealGit::new(&fixture.env).unwrap();
        untracked(&root, "new.py", 1);
        assert!(stage_has_diff(&real, &root, "HEAD", &paths(&["."])).unwrap());
        let error = stage_has_diff(&real, &root, "missing-base", &paths(&["."])).unwrap_err();
        assert!(error.detail.starts_with("git diff 실패 (rc=128): "), "{}", error.detail);
        let failing = Intercept::new(&real).on(&["ls-files"], |_, _, _| Ok(GitOutput { code: 128, stdout: String::new(), stderr: "x".into() }));
        assert_eq!(stage_has_diff(&failing, &root, "HEAD", &paths(&["."])).unwrap_err().detail, "git ls-files 실패 (rc=128): x");
    }

    /// git 호출 차례와 인자(설계 표 5-1) — 작업 트리 변경과 추적 안 된 파일, `extra_args` 와 `untracked` 지정.
    #[test]
    fn git_call_order_and_arguments() {
        let fixture = Fixture::new();
        let root = git_repo(&fixture, "repo");
        let real = RealGit::new(&fixture.env).unwrap();
        std::fs::write(root.join("seed.py"), "edited\n").unwrap();
        untracked(&root, "u.py", 1);
        let recording = Intercept::new(&real);
        extract_diff(&recording, &root, "HEAD", &paths(&["."])).unwrap();
        let calls: Vec<Vec<String>> = recording.calls.borrow().iter().map(|(args, _)| args.clone()).collect();
        let expected: Vec<Vec<&str>> = vec![
            vec!["diff", "--cached", "--", "."],
            vec!["diff", "--", "."],
            vec!["ls-files", "--others", "--exclude-standard", "-z", "--", "."],
            vec!["diff", "--no-index", "--", "/dev/null", "u.py"],
            vec!["diff", "--name-only", "-z", "--cached", "--", "."],
            vec!["diff", "--name-only", "-z", "--", "."],
            vec!["diff", "--name-only", "-z", "--no-index", "--", "/dev/null", "u.py"],
        ];
        assert_eq!(calls, expected);
        let runs = stage_diff_runs(&real, &root, "HEAD~0", &paths(&["."]), &["-U0"], Some(true)).unwrap();
        assert_eq!(runs.iter().map(|run| run.args.clone()).collect::<Vec<_>>(), [
            paths(&["diff", "-U0", "HEAD~0", "--", "."]),
            paths(&["diff", "--no-index", "-U0", "--", "/dev/null", "u.py"]),
        ]);
        assert_eq!(runs[1].code, 0, "--no-index 의 rc 1 은 0 으로 본다");
    }
}

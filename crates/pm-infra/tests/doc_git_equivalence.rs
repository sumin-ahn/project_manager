//! 일괄 조회(`DocGit`)가 문서마다 git 을 부르는 Python 판 질문과 같은 답을 내는가 — 실제 git 저장소로 (T-1111 검증 1).
//!
//! 저장소는 고정 씨앗의 의사 난수로 만든 이력(병합, 과거로 가는 시각, 같은 시각, 지웠다 되살림, gitlink 바뀜, 공백·한글·
//! 대괄호 이름)이다. 질문마다 기대값은 같은 질문의 git 명령(`log -1 --format=%H <pin>..HEAD -- :(glob)…`,
//! `log -1 --format=%cI -- …`, `diff <빈 트리> HEAD`)을 직접 돌린 결과다. 일괄 조회는 첫 조각 크기 1·2·3·256 으로 돌려 답이
//! 같은지와 저장소 하나에 git 호출이 몇 번인지(호출 목록)를 본다. 같은 비교를 저장소 설정(`.gitmodules ignore=all`,
//! `log.diffMerges=first-parent`), 하위 폴더 홈, SHA-256 저장소, UTF-8 아닌 이름(Unix), gitlink 와 같은 이름의 파일로도 돈다.
//! git 은 전역·시스템 설정 없이(`.gitconfig` 없는 홈·`GIT_CONFIG_NOSYSTEM`), 고정 시간대·로캘로 돈다. 임시 폴더는 실패해도
//! 지운다(`TempRoot`).
//!
//! 기대값의 예외 둘(T-1111 다른 동작): HEAD 트리 질문은 `diff --ignore-submodules=none` 으로 묻는다(다른 동작 4. 기본 설정에서는
//! 붙이지 않은 것과 같다). Windows 에서 대괄호가 든 글롭은 Git for Windows 가 문자 부류로 읽으므로 같은 뜻의 `:(literal)`
//! 조건으로 묻는다(다른 동작 2. 그런 글롭에는 와일드카드가 없다).

use pm_infra::doc_git::{DocGit, Pin};
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SEED: u64 = 0x5eed_1111;
const COMMITS: usize = 160;
const SMALL_COMMITS: usize = 60;
const MERGE_EVERY: usize = 9;
const FIXED_EPOCH: i64 = 1_767_225_600;
const CHUNK_SIZES: [usize; 4] = [1, 2, 3, 256];
const FEW_CHUNK_SIZES: [usize; 2] = [1, 256];
const PIN_STEP: usize = 17;
const FILES: [&str; 9] = [
    "src/a.py",
    "src/b.py",
    "src/deep/c.py",
    "docs/x.md",
    "lib/한글 이름.py",
    "dir with space/f.txt",
    "brackets/[d].md",
    "tools/t.py",
    "revive/r.py",
];
const GITLINK: &str = "vendor/sub";
const GLOBS: [&str; 14] = [
    "src/a.py",
    "src/*.py",
    "src/**",
    "**/c.py",
    "docs/x.md",
    "lib/**",
    "dir with space/**",
    "brackets/[d].md",
    "revive/r.py",
    "vendor/sub",
    "vendor/sub/",
    "vendor/**",
    "never/there.py",
    "side/**",
];
/// 하위 폴더 `src` 에서 본 글롭(접두 `src/` 가 붙는다).
const SUBFOLDER_GLOBS: [&str; 6] = ["a.py", "*.py", "**", "deep/**", "deep/c.py", "never.py"];
const GITMODULES: &str = "[submodule \"vendor/sub\"]\n\tpath = vendor/sub\n\turl = ./none\n\tignore = all\n";

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 임시 폴더 — 끝나면(실패로 끝나도) 지운다.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(name: &str) -> TempRoot {
        let number = NEXT_ROOT.fetch_add(1, Ordering::SeqCst);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("doc_git_equivalence-{name}-{}-{number}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        TempRoot(root)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            assert!(std::thread::panicking(), "임시 폴더 지우기 실패 {}: {error}", self.0.display());
        }
    }
}

/// 고정 씨앗 xorshift.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

fn git_env() -> Vec<(&'static str, String)> {
    vec![
        // 임시 폴더 위로 저장소를 찾지 않는다.
        ("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR").into()),
        ("HOME", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-gitconfig").display().to_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("TZ", "UTC".into()),
        ("LC_ALL", "C".into()),
        ("LANGUAGE", String::new()),
    ]
}

/// 물려받은 환경에서 `GIT_` 로 시작하는 변수(`GIT_DIR`·`GIT_INDEX_FILE`·`GIT_WORK_TREE` 등)를 지우고 시험 git 환경을 더한
/// 표(`board_git::testhome::hermetic_env` 와 같은 규칙).
fn clean_env() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os()
        .filter(|(name, _)| {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
        })
        .chain(git_env().into_iter().map(|(name, value)| (name.into(), value.into())))
        .collect()
}

fn git(repo: &Path, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    git_with(repo, args, input, &[])
}

/// `extra` 환경을 더한 git(날짜를 정한 `commit-tree` 등).
fn git_with(repo: &Path, args: &[&str], input: Option<&[u8]>, extra: &[(&str, String)]) -> Vec<u8> {
    let mut command = Command::new("git");
    command.env_clear().envs(clean_env()).envs(extra.iter().map(|(k, v)| (*k, v.as_str()))).arg("-C").arg(repo).args(args);
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("git 실행");
    if let Some(data) = input {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(data).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

/// fast-import 경로 인용(바이트 그대로, 비 ASCII 는 8진).
fn quoted(path: &[u8]) -> String {
    let mut out = String::from("\"");
    for byte in path {
        match byte {
            b'"' | b'\\' => {
                out.push('\\');
                out.push(*byte as char);
            }
            0x20..=0x7e => out.push(*byte as char),
            _ => out.push_str(&format!("\\{byte:03o}")),
        }
    }
    out.push('"');
    out
}

fn inline_file(path: &[u8], content: &str) -> String {
    format!("M 100644 inline {}\ndata {}\n{content}", quoted(path), content.len())
}

/// 만든 이력의 분포(씨앗이 바뀌어도 시험이 그 꼴을 지니는지 본다).
#[derive(Default, Debug)]
struct Shape {
    merges: usize,
    backward_times: usize,
    same_times: usize,
    deletions: usize,
    gitlink_changes: usize,
}

/// 무작위 이력 저장소의 선택.
#[derive(Clone, Copy, Default)]
struct RepoOptions {
    commits: usize,
    sha256: bool,
    /// 첫 커밋에 `.gitmodules`(`ignore = all`)를 넣고 저장소 설정 `diff.ignoreSubmodules=all`.
    ignore_submodules: bool,
    /// 저장소 설정 `log.diffMerges=first-parent`.
    first_parent_merges: bool,
}

fn init(repo: &Path, sha256: bool) {
    std::fs::create_dir_all(repo).unwrap();
    // sha1 은 기본값이라 옵션을 넘기지 않는다(`--object-format` 은 git 2.29 부터).
    let format: &[&str] = if sha256 { &["--object-format=sha256"] } else { &[] };
    git(repo, &[&["init", "-q"][..], format].concat(), None);
    git(repo, &["symbolic-ref", "HEAD", "refs/heads/main"], None);
}

/// fast-import 로 이력을 넣고 mark → OID 표를 돌려준다.
fn fast_import(repo: &Path, stream: &str) -> impl Fn(usize) -> String {
    let marks_file = repo.join(".git").join("marks");
    git(repo, &["fast-import", "--quiet", "--done", &format!("--export-marks={}", marks_file.display())], Some(stream.as_bytes()));
    let exported = std::fs::read_to_string(&marks_file).unwrap();
    move |wanted: usize| {
        exported
            .lines()
            .find_map(|line| line.split_once(' ').filter(|(m, _)| *m == format!(":{wanted}")).map(|(_, oid)| oid.to_string()))
            .unwrap()
    }
}

/// 저장소를 만들고 첫 부모 줄 커밋 OID 들과 분포를 돌려준다.
fn build_repository(repo: &Path, options: RepoOptions) -> (Vec<String>, Shape) {
    init(repo, options.sha256);
    let oid_width = if options.sha256 { 64 } else { 40 };
    let mut rng = Rng(SEED);
    let mut shape = Shape::default();
    let mut stream = String::new();
    let mut mark = 0usize;
    let mut epoch = FIXED_EPOCH;
    let mut main_marks = Vec::new();
    let mut alive: Vec<bool> = vec![true; FILES.len()];
    let mut side_number = 0usize;
    for index in 0..options.commits {
        let step = [60i64, 0, 120, -300, 60][rng.below(5)];
        if step < 0 {
            shape.backward_times += 1;
        }
        if step == 0 {
            shape.same_times += 1;
        }
        epoch += step;
        let mut changes = String::new();
        if index == 0 {
            for name in FILES {
                changes.push_str(&inline_file(name.as_bytes(), &format!("{name}\n")));
            }
            changes.push_str(&format!("M 160000 {} {}\n", "1".repeat(oid_width), quoted(GITLINK.as_bytes())));
            if options.ignore_submodules {
                changes.push_str(&inline_file(b".gitmodules", GITMODULES));
            }
        } else {
            let file = rng.below(FILES.len());
            if alive[file] && rng.below(6) == 0 {
                changes.push_str(&format!("D {}\n", quoted(FILES[file].as_bytes())));
                alive[file] = false;
                shape.deletions += 1;
            } else {
                changes.push_str(&inline_file(FILES[file].as_bytes(), &format!("{} {index}\n", FILES[file])));
                alive[file] = true;
            }
            if rng.below(11) == 0 {
                changes.push_str(&format!("M 160000 {:0width$x} {}\n", index, quoted(GITLINK.as_bytes()), width = oid_width));
                shape.gitlink_changes += 1;
            }
        }
        let mut parents = String::new();
        if let Some(previous) = main_marks.last() {
            parents.push_str(&format!("from :{previous}\n"));
        }
        if index > 0 && index % MERGE_EVERY == 0 {
            side_number += 1;
            mark += 1;
            stream.push_str(&format!(
                "commit refs/heads/side\nmark :{mark}\ncommitter t <t@t> {} +0000\ndata 4\nside\nfrom :{}\n{}\n",
                epoch - 30,
                main_marks.last().unwrap(),
                inline_file(format!("side/s{}.py", side_number % 3).as_bytes(), &format!("side {side_number}\n"))
            ));
            parents.push_str(&format!("merge :{mark}\n"));
            shape.merges += 1;
        }
        mark += 1;
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{mark}\ncommitter t <t@t> {epoch} +0000\ndata 1\nc\n{parents}{changes}\n"
        ));
        main_marks.push(mark);
    }
    stream.push_str("done\n");
    let oid_of = fast_import(repo, &stream);
    if options.ignore_submodules {
        git(repo, &["config", "diff.ignoreSubmodules", "all"], None);
    }
    if options.first_parent_merges {
        git(repo, &["config", "log.diffMerges", "first-parent"], None);
    }
    (main_marks.iter().map(|m| oid_of(*m)).collect(), shape)
}

/// 호출 목록을 남기는 실제 git.
struct Recording<'a> {
    inner: RealGit<'a>,
    calls: RefCell<Vec<String>>,
}

impl GitRunner for Recording<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        let shown: Vec<&str> = args.iter().copied().filter(|arg| !arg.starts_with("-c")).collect();
        self.calls.borrow_mut().push(shown.iter().find(|arg| !arg.starts_with('-') && !arg.contains('=')).unwrap_or(&"").to_string());
        self.inner.run(cwd, args, env_add, timeout)
    }
}

/// 시험 git 환경을 더한 프로세스 환경.
fn runner_env() -> Env {
    Env::from_pairs(clean_env())
}

fn recorder(env: &Env) -> Recording<'_> {
    Recording { inner: RealGit::new(env).unwrap(), calls: RefCell::new(Vec::new()) }
}

/// covers 글롭의 `:(glob)` 조건(`covers_glob_pathspec` 의 이스케이프). Windows 의 대괄호 글롭은 `:(literal)` 로(머리 주석).
fn pathspec(glob: &str) -> String {
    if cfg!(windows) && (glob.contains('[') || glob.contains(']')) {
        assert!(!glob.contains('*'), "와일드카드와 대괄호를 함께 쓴 글롭은 Windows 기대값을 만들 수 없다: {glob}");
        return format!(":(literal){glob}");
    }
    format!(":(glob){}", glob.replace('?', "\\?").replace('[', "\\[").replace(']', "\\]"))
}

fn empty_tree(repo: &Path) -> String {
    text(git(repo, &["mktree"], Some(b""))).trim().to_string()
}

/// 문서마다 부르는 판의 기대값: 범위 질문, 날짜 질문, 관찰 가능.
fn expected(repo: &Path, empty: &str, pin: &str, globs: &[&str]) -> (bool, String, bool) {
    let specs: Vec<String> = globs.iter().map(|glob| pathspec(glob)).collect();
    let with_specs = |head: &[&str]| -> Vec<u8> {
        let mut argv: Vec<&str> = head.to_vec();
        argv.push("--");
        argv.extend(specs.iter().map(String::as_str));
        git(repo, &argv, None)
    };
    let range = format!("{pin}..HEAD");
    let in_range = !with_specs(&["log", "-1", "--format=%H", &range]).is_empty();
    let date = text(with_specs(&["log", "-1", "--format=%cI"])).trim_end().to_string();
    let in_tree = !with_specs(&["diff", "--ignore-submodules=none", "--name-only", empty, "HEAD"]).is_empty();
    (in_range, date, in_tree || in_range)
}

/// 답의 수(범위 거짓, 범위 참, 관찰 가능).
type Kinds = [usize; 3];

/// 질문마다 일괄 조회와 기대값을 맞대고 답의 수를 돌려준다. `repo` 는 질문을 하는 폴더(하위 폴더 홈이면 그 폴더)다.
fn compare(repo: &Path, pins: &[String], globs: &[&str], chunks: &[usize], label: &str) -> Kinds {
    let env = runner_env();
    let empty = empty_tree(repo);
    let mut kinds = [0usize; 3];
    for chunk in chunks {
        let recording = recorder(&env);
        let doc_git = DocGit::with_first_chunk(&recording, *chunk);
        for pin in pins {
            for (number, glob) in globs.iter().enumerate() {
                let pair = [*glob, globs[(number + 5) % globs.len()]];
                let (in_range, date, _) = expected(repo, &empty, pin, &pair);
                let owned: Vec<String> = pair.iter().map(|g| g.to_string()).collect();
                assert_eq!(doc_git.commits_between(repo, pin, &owned).unwrap(), Some(in_range), "{label} 범위 {pin} {pair:?} 조각 {chunk}");
                assert_eq!(doc_git.last_commit_date(repo, &owned).unwrap(), Some(date), "{label} 날짜 {pair:?} 조각 {chunk}");
                let observable = expected(repo, &empty, pin, &[glob]).2;
                assert_eq!(doc_git.observable(repo, pin, glob).unwrap(), Some(observable), "{label} 관찰 {pin} {glob} 조각 {chunk}");
                kinds[usize::from(in_range)] += 1;
                kinds[2] += usize::from(observable);
            }
        }
        let calls = recording.calls.borrow();
        let logs = calls.iter().filter(|call| *call == "log").count();
        // 저장소 정체 1, ls-tree 1, 이력 조각(첫 조각 크기에 따라 두 배씩). 고정 커밋 질문은 없다.
        assert_eq!(calls.iter().filter(|call| *call == "ls-tree").count(), 1, "{label} 조각 {chunk}: {calls:?}");
        assert!(logs >= 1 && logs <= 1 + (COMMITS * 2).ilog2() as usize, "{label} 조각 {chunk}: 이력 조각 {logs}");
        assert!(calls.len() <= 2 + logs, "{label} 조각 {chunk}: {calls:?}");
    }
    kinds
}

fn pins_of(main: &[String]) -> Vec<String> {
    main.iter().step_by(PIN_STEP).chain(std::iter::once(main.last().unwrap())).cloned().collect()
}

#[test]
fn batch_answers_equal_per_document_git_for_every_chunk_size() {
    let root = TempRoot::new("random");
    let repo = root.0.join("repo");
    let (main, shape) = build_repository(&repo, RepoOptions { commits: COMMITS, ..RepoOptions::default() });
    // 고정 씨앗 분포 — 꼴이 빠지면 시험이 빈 것을 보게 된다.
    assert!(shape.merges >= 15, "{shape:?}");
    assert!(shape.backward_times >= 10 && shape.same_times >= 10, "{shape:?}");
    assert!(shape.deletions >= 5 && shape.gitlink_changes >= 5, "{shape:?}");
    let kinds = compare(&repo, &pins_of(&main), &GLOBS, &CHUNK_SIZES, "기본");
    // 두 답이 모두 나오고 관찰 가능도 섞여 있다(빈 시험 아님).
    assert!(kinds[0] > 20 && kinds[1] > 20 && kinds[2] > 20, "{kinds:?}");
}

/// `.gitmodules ignore=all`·`diff.ignoreSubmodules=all` 저장소와 `log.diffMerges=first-parent` 저장소도 같은 답이다(일괄 조회
/// 명령의 `--ignore-submodules=none`·`-c log.diffMerges=separate` 가 그 설정을 막는다).
#[test]
fn repository_settings_do_not_change_batch_answers() {
    let root = TempRoot::new("settings");
    for (name, options) in [
        ("ignore-submodules", RepoOptions { commits: SMALL_COMMITS, ignore_submodules: true, ..RepoOptions::default() }),
        ("first-parent", RepoOptions { commits: SMALL_COMMITS, first_parent_merges: true, ..RepoOptions::default() }),
    ] {
        let repo = root.0.join(name);
        let (main, shape) = build_repository(&repo, options);
        assert!(shape.merges >= 5 && shape.gitlink_changes >= 2, "{name}: {shape:?}");
        let kinds = compare(&repo, &pins_of(&main), &GLOBS, &FEW_CHUNK_SIZES, name);
        assert!(kinds[0] > 10 && kinds[1] > 10, "{name}: {kinds:?}");
    }
}

/// 하위 폴더에서 부른 질문은 정체 확인의 접두(`src/`)를 조건 앞에 붙인 답이다.
#[test]
fn subfolder_home_questions_use_the_prefix() {
    let root = TempRoot::new("subfolder");
    let repo = root.0.join("repo");
    let (main, _) = build_repository(&repo, RepoOptions { commits: SMALL_COMMITS, ..RepoOptions::default() });
    // fast-import 는 작업 트리를 만들지 않으므로 하위 폴더가 생기도록 꺼낸다.
    git(&repo, &["checkout", "-q", "-f", "main"], None);
    let kinds = compare(&repo.join("src"), &pins_of(&main), &SUBFOLDER_GLOBS, &FEW_CHUNK_SIZES, "하위 폴더");
    assert!(kinds[0] > 3 && kinds[1] > 3, "{kinds:?}");
}

/// 저장소 설정 `diff.relative=true` 여도 하위 폴더에서 부른 질문의 답은 문서별 git 과 같다(일괄 조회가 그 설정을 끈다. git 2.28
/// 미만에는 그 설정이 없다).
#[test]
fn diff_relative_setting_does_not_change_subfolder_answers() {
    let root = TempRoot::new("relative");
    let repo = root.0.join("repo");
    let (main, _) = build_repository(&repo, RepoOptions { commits: SMALL_COMMITS, ..RepoOptions::default() });
    git(&repo, &["checkout", "-q", "-f", "main"], None);
    git(&repo, &["config", "diff.relative", "true"], None);
    let kinds = compare(&repo.join("src"), &pins_of(&main), &SUBFOLDER_GLOBS, &FEW_CHUNK_SIZES, "diff.relative");
    assert!(kinds[0] > 3 && kinds[1] > 3, "{kinds:?}");
}

/// SHA-256 저장소(64자 OID)도 같은 답이다.
#[test]
fn sha256_repository_answers_equal_per_document_git() {
    let root = TempRoot::new("sha256");
    let repo = root.0.join("repo");
    let (main, _) = build_repository(&repo, RepoOptions { commits: SMALL_COMMITS, sha256: true, ..RepoOptions::default() });
    assert_eq!(main[0].len(), 64);
    let kinds = compare(&repo, &pins_of(&main), &GLOBS, &FEW_CHUNK_SIZES, "sha256");
    assert!(kinds[0] > 10 && kinds[1] > 10, "{kinds:?}");
}

/// 손으로 정한 짧은 이력(mark 차례) — 커밋마다 바뀐 것.
fn build_listed(repo: &Path, commits: &[&str]) -> Vec<String> {
    init(repo, false);
    let mut stream = String::new();
    for (index, changes) in commits.iter().enumerate() {
        let parent = if index == 0 { String::new() } else { format!("from :{index}\n") };
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{}\ncommitter t <t@t> {} +0000\ndata 1\nc\n{parent}{changes}\n",
            index + 1,
            FIXED_EPOCH + 60 * index as i64
        ));
    }
    stream.push_str("done\n");
    let oid_of = fast_import(repo, &stream);
    (1..=commits.len()).map(oid_of).collect()
}

/// gitlink 와 같은 이름의 파일·폴더(T-1111 구현의 `--raw`): `sub/` 는 gitlink `sub` 의 바뀜을 맞추고 일반 파일 `sub` 의 바뀜은
/// 맞추지 않는다. 이력 이름만으로는 둘을 가를 수 없어 일괄 조회가 `--raw` 의 mode 를 본다.
#[test]
fn trailing_slash_covers_match_gitlink_but_not_a_file_of_the_same_name() {
    let root = TempRoot::new("gitlink-name");
    let repo = root.0.join("repo");
    let link = |digit: char, path: &str| format!("M 160000 {} {path}\n", digit.to_string().repeat(40));
    let commits = [
        format!("{}{}{}", inline_file(b"sub", "x\n"), link('1', "mod"), inline_file(b"dirx/f", "x\n")),
        format!("{}{}", inline_file(b"sub", "y\n"), link('2', "mod")),
        link('3', "sub"),
        format!("D mod\n{}", inline_file(b"mod", "now a file\n")),
        inline_file(b"mod", "file again\n"),
        format!("D sub\n{}", inline_file(b"sub/inner", "dir now\n")),
    ];
    let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
    let main = build_listed(&repo, &commits);
    let globs = ["sub/", "sub", "mod/", "mod", "dirx/", "dirx", "sub/**", "mod/**"];
    // `mod/**` 는 실행 중인 git 에 묻지 않고 고정 답과 맞댄다: git 2.25 는 gitlink `mod` 를 `:(glob)mod/**` 로 맞추고 2.43 은 맞추지
    // 않는다. 엔진의 일괄 조회는 git 판과 상관없이 맞추지 않는다(고정 커밋마다 범위 거짓, 날짜 빈 글, 관찰 거짓).
    const GITLINK_GLOB: &str = "mod/**";
    let empty = empty_tree(&repo);
    let env = runner_env();
    let recording = recorder(&env);
    let doc_git = DocGit::with_first_chunk(&recording, 2);
    let mut answers = [0usize; 2];
    for pin in &main {
        for glob in globs {
            let (in_range, date, observable) =
                if glob == GITLINK_GLOB { (false, String::new(), false) } else { expected(&repo, &empty, pin, &[glob]) };
            let owned = vec![glob.to_string()];
            assert_eq!(doc_git.commits_between(&repo, pin, &owned).unwrap(), Some(in_range), "범위 {pin} {glob}");
            assert_eq!(doc_git.last_commit_date(&repo, &owned).unwrap(), Some(date), "날짜 {glob}");
            assert_eq!(doc_git.observable(&repo, pin, glob).unwrap(), Some(observable), "관찰 {pin} {glob}");
            answers[usize::from(in_range)] += 1;
        }
    }
    // 첫 커밋 뒤: 파일 `sub` 의 바뀜(2번 커밋)은 `sub/` 가 맞추지 않고 gitlink `mod` 의 바뀜은 `mod/` 가 맞춘다.
    let first = &main[0];
    assert_eq!(doc_git.commits_between(&repo, first, &["sub/".into()]).unwrap(), Some(true), "3번 커밋에서 sub 가 gitlink");
    let second = &main[1];
    assert_eq!(doc_git.commits_between(&repo, first, &["mod/".into()]).unwrap(), Some(true));
    assert_eq!(expected(&repo, &empty, second, &["sub/"]).0, true);
    let fourth = &main[3];
    assert_eq!(doc_git.commits_between(&repo, fourth, &["mod/".into()]).unwrap(), Some(false), "파일 mod 의 바뀜은 mod/ 가 아님");
    assert_eq!(doc_git.commits_between(&repo, fourth, &["mod".into()]).unwrap(), Some(true));
    assert!(answers[0] > 5 && answers[1] > 5, "{answers:?}");
}

/// UTF-8 아닌 이름(Unix): 이력과 잎을 C 인용에서 바이트로 풀어 맞춘다.
#[cfg(unix)]
#[test]
fn non_utf8_names_answer_like_git() {
    let root = TempRoot::new("non-utf8");
    let repo = root.0.join("repo");
    let commits = [
        format!("{}{}", inline_file(b"raw/\xffa.py", "1\n"), inline_file(b"raw/b.py", "1\n")),
        inline_file(b"raw/\xffa.py", "2\n"),
        inline_file(b"raw/b.py", "2\n"),
        format!("D {}\n", quoted(b"raw/\xffa.py")),
        inline_file(b"other/\xfe.txt", "3\n"),
    ];
    let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
    let main = build_listed(&repo, &commits);
    let kinds = compare(&repo, &main, &["raw/**", "raw/*.py", "raw/b.py", "other/**", "*/b.py"], &FEW_CHUNK_SIZES, "UTF-8 아님");
    assert!(kinds[0] > 3 && kinds[1] > 3, "{kinds:?}");
}

/// 커밋 없는 저장소는 모든 질문이 None 이고 고정 커밋은 미해소다. 고아 가지(HEAD 에 커밋 없음)의 있는 커밋은 HEAD 선조 아님.
#[test]
fn unborn_and_orphan_heads() {
    let root = TempRoot::new("unborn");
    let unborn = root.0.join("unborn");
    init(&unborn, false);
    let env = runner_env();
    let recording = recorder(&env);
    let doc_git = DocGit::new(&recording);
    let globs = vec!["src/**".to_string()];
    let sha = "1234567890abcdef1234567890abcdef12345678";
    assert_eq!(doc_git.commits_between(&unborn, sha, &globs).unwrap(), None);
    assert_eq!(doc_git.last_commit_date(&unborn, &globs).unwrap(), None);
    assert_eq!(doc_git.observable(&unborn, sha, "src/**").unwrap(), None);
    assert_eq!(doc_git.pin(&unborn, sha).unwrap(), Pin::Unresolved);
    let orphan = root.0.join("orphan");
    let main = build_listed(&orphan, &[&inline_file(b"src/a.py", "1\n"), &inline_file(b"src/a.py", "2\n")]);
    git(&orphan, &["symbolic-ref", "HEAD", "refs/heads/orphan"], None);
    assert_eq!(doc_git.pin(&orphan, &main[0]).unwrap(), Pin::NonAncestor);
    assert_eq!(doc_git.observable(&orphan, &main[0], "src/**").unwrap(), None);
    // 커밋 없는 저장소 확인은 첫 조각이 실패했을 때 한 번뿐이다.
    let calls = recording.calls.borrow();
    assert_eq!(calls.iter().filter(|call| *call == "ls-tree").count(), 0, "{calls:?}");
}

/// 맨 위 항목 표(이름 → `ls-tree` 꼴 줄)로 트리를 만든다(`mktree` 가 차례를 맞춘다).
fn make_tree(repo: &Path, entries: &std::collections::BTreeMap<&str, String>) -> String {
    let listing: String = entries.iter().map(|(name, line)| format!("{line}\t{name}\n")).collect();
    text(git(repo, &["mktree"], Some(listing.as_bytes()))).trim().to_string()
}

fn blob(repo: &Path, content: &str) -> String {
    text(git(repo, &["hash-object", "-w", "--stdin"], Some(content.as_bytes()))).trim().to_string()
}

/// 날짜를 정한 `commit-tree`(`at` 은 고정 시각에서 더할 초).
fn commit_tree(repo: &Path, tree: &str, parents: &[&str], at: i64) -> String {
    let date = format!("{} +0000", FIXED_EPOCH + at);
    let mut args = vec!["commit-tree", tree, "-m", "c"];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    let extra = [
        ("GIT_AUTHOR_NAME", "t".to_string()),
        ("GIT_AUTHOR_EMAIL", "t@t".to_string()),
        ("GIT_COMMITTER_NAME", "t".to_string()),
        ("GIT_COMMITTER_EMAIL", "t@t".to_string()),
        ("GIT_AUTHOR_DATE", date.clone()),
        ("GIT_COMMITTER_DATE", date),
    ];
    text(git_with(repo, &args, None, &extra)).trim().to_string()
}

/// 빈 하위 트리만 더하거나 지운 커밋, 빈 하위 트리만 다른 첫 부모를 둔 병합, 빈 커밋, mode 만 바뀐 커밋, 트리와 파일이 자리를
/// 바꾼 커밋, gitlink 만 바뀐 커밋, 하위 폴더 안에 빈 하위 트리를 더한 커밋, 마지막 커밋이 빈 하위 트리를 더한 이력(`mktree`·
/// `commit-tree` 로 만든다. fast-import 는 빈 트리 항목을 지운다): 일괄 조회(`-t` 트리 줄로 부모별 묶음을 맞춤)가 문서별 git 과
/// 같은 답이다(T-1111 수정 F-001).
#[test]
fn empty_subtree_commit_answers_like_git() {
    let root = TempRoot::new("empty-subtree");
    let repo = root.0.join("repo");
    init(&repo, false);
    let empty = empty_tree(&repo);
    let empty_line = format!("040000 tree {empty}");
    let file = |content: &str, mode: &str| format!("{mode} blob {}", blob(&repo, content));
    let link = |digit: char| format!("160000 commit {}", digit.to_string().repeat(40));
    let mut dir_entries = std::collections::BTreeMap::new();
    dir_entries.insert("f", file("f\n", "100644"));
    let dir_tree = format!("040000 tree {}", make_tree(&repo, &dir_entries));
    let mut nested = std::collections::BTreeMap::new();
    nested.insert("e", empty_line.clone());
    let d1_tree = format!("040000 tree {}", make_tree(&repo, &nested));
    let mut entries = std::collections::BTreeMap::new();
    entries.insert("a.txt", file("1\n", "100644"));
    entries.insert("dir", dir_tree);
    entries.insert("mod", link('1'));
    let mut main: Vec<String> = Vec::new();
    let mut at = 0i64;
    let mut step = |entries: &std::collections::BTreeMap<&str, String>, main: &mut Vec<String>| {
        at += 60;
        let tree = make_tree(&repo, entries);
        let parents: Vec<&str> = main.last().map(String::as_str).into_iter().collect();
        let oid = commit_tree(&repo, &tree, &parents, at);
        main.push(oid);
    };
    step(&entries, &mut main); // 1 처음
    entries.insert("zz", empty_line.clone());
    step(&entries, &mut main); // 2 빈 하위 트리 더함
    entries.insert("a.txt", file("2\n", "100644"));
    step(&entries, &mut main); // 3
    let side_base = main[2].clone();
    entries.remove("zz");
    step(&entries, &mut main); // 4 빈 하위 트리 지움
    step(&entries, &mut main); // 5 빈 커밋
    entries.insert("a.txt", file("2\n", "100755"));
    step(&entries, &mut main); // 6 mode 만
    entries.insert("dir", file("now a file\n", "100644"));
    step(&entries, &mut main); // 7 트리 → 파일
    entries.insert("mod", link('2'));
    step(&entries, &mut main); // 8 gitlink 만
    entries.insert("d1", d1_tree);
    step(&entries, &mut main); // 9 하위 폴더 안 빈 하위 트리
    // 옆 가지(3번 위에 파일 하나)와 병합: 병합 트리는 첫 부모에 빈 하위 트리 `mz` 만 더한 꼴이다.
    let mut side_entries = std::collections::BTreeMap::new();
    side_entries.insert("side.txt", file("s\n", "100644"));
    let side_listing = text(git(&repo, &["ls-tree", &side_base], None));
    let side_tree = text(git(&repo, &["mktree"], Some(format!("{side_listing}{}\tside.txt\n", side_entries["side.txt"]).as_bytes())))
        .trim()
        .to_string();
    let side = commit_tree(&repo, &side_tree, &[&side_base], 300);
    entries.insert("mz", empty_line.clone());
    let merge_tree = make_tree(&repo, &entries);
    let merge = commit_tree(&repo, &merge_tree, &[main.last().unwrap(), &side], 700);
    main.push(merge);
    entries.insert("last", empty_line.clone());
    step(&entries, &mut main); // 마지막 커밋이 빈 하위 트리를 더함
    git(&repo, &["update-ref", "refs/heads/main", main.last().unwrap()], None);
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"], None);
    // git 은 이 저장소를 손상으로 보지 않고, 빈 하위 트리 줄은 `-t` 에서만 나온다.
    git(&repo, &["fsck", "--no-progress"], None);
    let range = format!("{}..{}", main[0], main[1]);
    let with_trees = text(git(&repo, &["log", "-m", "--raw", "-t", "--format=", &range], None));
    let without_trees = text(git(&repo, &["log", "-m", "--raw", "--format=", &range], None));
    assert!(with_trees.starts_with(":000000 040000 ") && with_trees.contains(" A\tzz") && without_trees.trim().is_empty(), "{with_trees:?} {without_trees:?}");
    let globs = ["a.txt", "zz/**", "zz", "d1/**", "**", "*.txt", "dir", "dir/**", "mod/", "side.txt", "mz", "last"];
    let kinds = compare(&repo, &main, &globs, &FEW_CHUNK_SIZES, "빈 하위 트리");
    assert!(kinds[0] > 10 && kinds[1] > 10, "{kinds:?}");
}

/// 이름에 `*`·역사선·`?`·대괄호가 든 하위 폴더 홈(Unix, NTFS 는 그 이름을 만들지 못함): 접두는 글자 그대로라 이웃 폴더(`aXb`
/// 등)만 바뀐 커밋은 범위·날짜·관찰 답에 들지 않는다(T-1111 수정 F-002).
#[cfg(unix)]
#[test]
fn glob_character_prefix_home_answers_like_git() {
    let root = TempRoot::new("glob-prefix");
    let repo = root.0.join("repo");
    let homes: [&[u8]; 4] = [b"a*b", b"a\\b", b"a?c", b"a[x]"];
    let neighbours: [&[u8]; 4] = [b"aXb", b"ab", b"aZc", b"ax"];
    let path = |folder: &[u8], rest: &[u8]| [folder, rest].concat();
    let first: String = homes
        .iter()
        .chain(&neighbours)
        .flat_map(|folder| [inline_file(&path(folder, b"/src/x.py"), "1\n"), inline_file(&path(folder, b"/src/n/y.py"), "1\n")])
        .collect();
    let mut commits = vec![first];
    for (index, folder) in neighbours.iter().enumerate() {
        commits.push(inline_file(&path(folder, b"/src/x.py"), &format!("{}\n", index + 2)));
    }
    commits.push(inline_file(&path(homes[0], b"/src/n/y.py"), "home\n"));
    for folder in &neighbours {
        commits.push(inline_file(&path(folder, b"/src/n/y.py"), "late\n"));
    }
    let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
    let main = build_listed(&repo, &commits);
    git(&repo, &["checkout", "-q", "-f", "main"], None);
    let mut kinds = [0usize; 3];
    for home in homes {
        let folder = repo.join(std::str::from_utf8(home).unwrap());
        let answers = compare(&folder, &main, &["src/x.py", "src/*.py", "src/**", "src", "src/", "src/n/*.py"], &FEW_CHUNK_SIZES, "접두");
        kinds.iter_mut().zip(answers).for_each(|(sum, count)| *sum += count);
    }
    assert!(kinds[0] > 20 && kinds[1] > 5, "{kinds:?}");
}

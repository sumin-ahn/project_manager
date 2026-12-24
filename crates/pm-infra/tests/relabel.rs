//! 고쳐 쓰기 — Python `test_board_rewrite.py` 의 대상 모으기·참조 고쳐 쓰기 시험과 `test_board_prefix_cli.py` 의 고쳐 쓰기 함수 시험(이름
//! 그대로). 공개 함수 `collect_rewrite_targets`·`rewrite_refs` 만 부른다. 이름 바꾸기 계획·적용(비공개 함수)의 시험은
//! `pm_infra::relabel::tests` 에 있고, 명령 갈래는 `pm-cli/tests/{board_prefix_cli,board_reid}.rs` 가 본다.
//!
//! 임시 폴더는 버려질 때 지운다. 경로는 마디마다 붙인다(Windows 구분자).

use pm_core::prefix_rules::IdMap;
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::record_push::Edits;
use pm_infra::relabel::{collect_rewrite_targets, rewrite_refs};
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 임시 뿌리(`.project_manager` 꼴). 버려질 때 지운다.
struct Fixture {
    base: PathBuf,
    root: PathBuf,
    env: Env,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("relabel-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let git_home = base.join("git-home");
        std::fs::create_dir_all(&git_home).unwrap();
        std::fs::write(git_home.join(".gitconfig"), "[core]\n\tautocrlf = false\n").unwrap();
        let mut pairs: Vec<(String, std::ffi::OsString)> = std::env::vars_os()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value))
            .filter(|(name, _)| {
                let upper = name.to_ascii_uppercase();
                !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
            })
            .collect();
        pairs.push(("HOME".into(), git_home.into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), base.clone().into_os_string()));
        Fixture { base, root, env: Env::from_pairs(pairs) }
    }

    /// `parts` 를 마디마다 붙인 파일에 쓴다.
    fn put(&self, parts: &[&str], bytes: &[u8]) -> PathBuf {
        let path = parts.iter().fold(self.root.clone(), |path, part| path.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// 대상 파일을 고쳐 쓰고(또는 미리 보고) `(ids, refs, files)` 와 표준 오류 글.
    fn rewrite(&self, targets: &[PathBuf], pairs: &[(&str, &str)], dry_run: bool) -> ((usize, usize, usize), String) {
        let git = RealGit::new(&self.env).unwrap();
        let errors = Memory::default();
        let sink = |writer: Box<dyn Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(std::io::sink())), sink(Box::new(errors.clone())));
        let ctx = Ctx { home: home_at(&self.root, None, None).unwrap(), cwd: &self.root, env: &self.env, git: &git, out: &out, clock: &SystemClock };
        let mut edits = Edits::in_repo(&self.base);
        let (scale, rewritten) = rewrite_refs(&ctx, &mut edits, targets, &map(pairs)).unwrap();
        if !dry_run {
            rewritten.into_iter().for_each(|(path, bytes)| edits.write(&path, bytes).unwrap());
            edits.write_files().unwrap();
        }
        out.finish().unwrap();
        let text = String::from_utf8(errors.0.borrow().clone()).unwrap();
        ((scale.ids, scale.refs, scale.files), text)
    }

    /// 대상 모으기 뒤 고쳐 쓰기.
    fn scale_of(&self, pairs: &[(&str, &str)], dry_run: bool) -> (usize, usize, usize) {
        let targets = collect_rewrite_targets(&self.root).unwrap();
        self.rewrite(&targets, pairs, dry_run).0
    }

    /// 세 뿌리(board·wiki·log)와 참조 없는 파일.
    fn build_tree(&self) -> Vec<PathBuf> {
        vec![
            self.put(&["board", "tickets", "open", "T-0500-x.md"], b"---\nid: T-0500\ndepends_on: T-0063\n---\n# T-0500\nsee [[T-0063]] and T-00631\n"),
            self.put(&["wiki", "decisions", "0001-x.md"], b"refs [[T-0063]] and **A(T-0063 x)**\n"),
            self.put(&["log", "current.md"], b"T-0063 done\n"),
            self.put(&["wiki", "no-refs.md"], b"nothing here\n"),
        ]
    }
}

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn map(pairs: &[(&str, &str)]) -> IdMap {
    pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn rewrite_preserves_crlf_line_endings() {
    let fixture = Fixture::new();
    let wiki = fixture.put(&["a.md"], b"see T-0063 here\r\nnext line\r\n");
    let ((_, refs, _), _) = fixture.rewrite(&[wiki.clone()], &[("T-0063", "T-0900")], false);
    assert_eq!(refs, 1);
    assert_eq!(std::fs::read(&wiki).unwrap(), b"see T-0900 here\r\nnext line\r\n");
}

#[test]
fn rewrite_skips_unreadable_file_with_warning() {
    let fixture = Fixture::new();
    let good = fixture.put(&["good.md"], b"ref T-0063\n");
    let bad = fixture.put(&["bad.md"], b"\xff\xfe T-0063 \x00\x80");
    let ((_, _, files), err) = fixture.rewrite(&[bad, good.clone()], &[("T-0063", "T-0900")], false);
    assert_eq!(std::fs::read_to_string(&good).unwrap(), "ref T-0900\n");
    assert_eq!(files, 1);
    assert!(err.contains("rewrite skip bad.md"), "{err}");
}

#[test]
fn collect_targets_covers_three_roots() {
    let fixture = Fixture::new();
    let mut files = fixture.build_tree();
    files.sort();
    let mut got = collect_rewrite_targets(&fixture.root).unwrap();
    got.sort();
    assert_eq!(got, files);
}

#[test]
fn collect_targets_missing_subdirs_ok() {
    let fixture = Fixture::new();
    fixture.put(&["wiki", "a.md"], b"x\n");
    let got: Vec<String> =
        collect_rewrite_targets(&fixture.root).unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(got, ["a.md"]);
}

#[test]
fn collect_targets_empty_root() {
    let fixture = Fixture::new();
    assert!(collect_rewrite_targets(&fixture.root).unwrap().is_empty());
}

#[test]
fn rewrite_refs_dry_run_counts() {
    let fixture = Fixture::new();
    let files = fixture.build_tree();
    let before: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(fixture.scale_of(&[("T-0063", "T-0900")], true), (1, 5, 3));
    let after: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(before, after);
}

#[test]
fn rewrite_refs_applies_and_counts() {
    let fixture = Fixture::new();
    let files = fixture.build_tree();
    assert_eq!(fixture.scale_of(&[("T-0063", "T-0900")], false), (1, 5, 3));
    let ticket = std::fs::read_to_string(&files[0]).unwrap();
    assert!(ticket.contains("depends_on: T-0900") && ticket.contains("[[T-0900]]") && ticket.contains("T-00631"));
    assert!(!ticket.replace("T-00631", "").contains("T-0063"));
    assert!(std::fs::read_to_string(&files[1]).unwrap().contains("T-0900"));
    assert_eq!(std::fs::read_to_string(&files[2]).unwrap(), "T-0900 done\n");
    assert_eq!(std::fs::read_to_string(&files[3]).unwrap(), "nothing here\n");
}

#[test]
fn rewrite_refs_multiple_ids() {
    let fixture = Fixture::new();
    let ticket = fixture.put(&["board", "tickets", "open", "T-0001-a.md"], b"[[T-billing-011]] and T-0063 and T-billing-0110\n");
    assert_eq!(fixture.scale_of(&[("T-billing-011", "T-0700"), ("T-0063", "T-0900")], false), (2, 2, 1));
    assert_eq!(std::fs::read_to_string(&ticket).unwrap(), "[[T-0700]] and T-0900 and T-billing-0110\n");
}

#[test]
fn rewrite_refs_unreferenced_id_not_counted() {
    let fixture = Fixture::new();
    fixture.put(&["wiki", "a.md"], b"only T-0063 here\n");
    let (ids, refs, _) = fixture.scale_of(&[("T-0063", "T-0900"), ("T-9999", "T-8888")], true);
    assert_eq!((ids, refs), (1, 1));
}

#[test]
fn rewrite_refs_empty_map() {
    let fixture = Fixture::new();
    fixture.build_tree();
    assert_eq!(fixture.scale_of(&[], false), (0, 0, 0));
}

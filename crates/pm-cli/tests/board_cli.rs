//! `pm board list`·`pm board show` 통합 시험 — 실행 파일을 실제로 돌린다.
//!
//! Python `tests/test_board_list_scope.py`·`test_board_list_freshness.py`(명령 수준)·
//! `test_board_show_freshness.py`(실 git 2-클론 픽스처) 가운데 이 조각 범위의 시험을 옮겼다.
//! Python 시험은 `cmd_list`/`cmd_show` 를 직접 불러 첫 줄(대상 저장소 안내)이 없지만, 여기서는 실행 파일
//! 출력이라 그 줄을 기대값 앞에 붙인다.

use crate::common;

use pm_pycompat::pyyaml::Value;
use pm_infra::ticket_store::dump_ticket;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(plain_path(p.canonicalize().unwrap()))
    }
}

/// Windows `canonicalize` 는 `\\?\D:\…` 꼴을 준다. git 은 이 꼴을 원격 경로로 읽지 못하고, 실행 파일이
/// 현재 폴더로 받는 경로(`D:\…`)와도 표기가 다르다. 사람이 쓰는 `D:\…` 꼴로 되돌린다.
fn plain_path(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

/// 실행 파일을 돌린다 — 사용자 git 설정·세션 환경을 끊어 hermetic 하게. 홈은 언제나 `--home <cwd>` 로 준다
/// (슬롯이 PM 홈 안이라 위로 찾기가 실제 PM 홈을 잡는다).
fn pm(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut cmd = common::pm_command(cwd);
    cmd.arg("--home").arg(cwd).arg("board").args(args).current_dir(cwd);
    cmd.env_remove("PM_SESSION_NAME").env_remove("CLAUDE_SESSION_NAME");
    drop_inherited_git_env(&mut cmd);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1");
    // 시험 임시 뿌리 위의 저장소(작업공간 checkout)와 그 설정을 읽지 않게 git 탐색을 여기서 멈춘다.
    cmd.env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"));
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    Run {
        code: o.status.code().unwrap(),
        out: String::from_utf8(o.stdout).unwrap(),
        err: String::from_utf8(o.stderr).unwrap(),
    }
}

/// 물려받은 환경의 `GIT_` 접두 변수(`GIT_DIR`·`GIT_INDEX_FILE`·`GIT_WORK_TREE` 등)를 지운다 — 시험을 부른 셸의 git 환경에
/// 기대지 않는다.
fn drop_inherited_git_env(cmd: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
}

fn git(args: &[&str], cwd: &Path) -> String {
    let mut cmd = Command::new("git");
    drop_inherited_git_env(&mut cmd);
    let o = cmd
        .args(args)
        .current_dir(cwd)
        .env("HOME", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-gitconfig"))
        .env_remove("XDG_CONFIG_HOME")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", env!("CARGO_TARGET_TMPDIR"))
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn s(v: &str) -> Value {
    Value::Str(v.into())
}

fn opt(v: Option<&str>) -> Value {
    v.map(s).unwrap_or(Value::Null)
}

// ── test_board_list_scope.py ─────────────────────────────────────────────

/// `_make_project` + `_seed` — legacy `wiki/tickets` 배치(board git 없음).
fn legacy_project(tmp: &Tmp) -> PathBuf {
    let proj = tmp.0.join("proj");
    for st in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(proj.join(".project_manager/wiki/tickets").join(st)).unwrap();
    }
    std::fs::create_dir_all(proj.join(".project_manager/.local")).unwrap();
    common::write_engine_pin(&proj);
    proj
}

fn seed(proj: &Path, tid: &str, status: &str, claimed_by: Option<&str>, created_by: Option<&str>) {
    let path = proj.join(".project_manager/wiki/tickets").join(status).join(format!("{tid}-seed.md"));
    let fm = Value::Map(vec![
        (s("id"), s(tid)),
        (s("title"), s("t")),
        (s("status"), s(status)),
        (s("created_by"), opt(created_by)),
        (s("claimed_by"), opt(claimed_by)),
        (s("depends_on"), Value::Seq(vec![])),
        (s("tags"), Value::Seq(vec![])),
    ]);
    dump_ticket(&path, &fm, "# seed\n").unwrap();
}

fn list_ids(proj: &Path, args: &[&str]) -> Vec<String> {
    let r = pm(proj, &[&["list"], args].concat(), &[]);
    assert_eq!(r.code, 0, "{}", r.err);
    r.out
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('[') && l.contains(']'))
        .map(|l| l.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
        .collect()
}

#[test]
fn list_status_all_flag_parses_without_error() {
    let tmp = Tmp::new("parse");
    let proj = legacy_project(&tmp);
    assert_eq!(pm(&proj, &["list", "--status", "all"], &[]).code, 0);
}

#[test]
fn list_slot_and_repo_lenses_are_rejected_rc2() {
    let tmp = Tmp::new("slot");
    let proj = legacy_project(&tmp);
    for argv in [vec!["list", "--slot", "3"], vec!["list", "--mine", "--repo", "a"], vec!["list", "--repo", "proj"]] {
        let r = pm(&proj, &argv, &[]);
        assert_eq!(r.code, 2, "{argv:?}");
        // clap 해석 오류 꼴(문구는 Python 판과 맞추지 않는다, 종료 코드만 맞춘다).
        assert!(r.err.starts_with("error: unexpected argument"), "{}", r.err);
    }
}

/// 머리말에 `id` 키가 없는 티켓(T-1113 다른 동작 1) — Python 판은 `KeyError: 'id'` traceback 으로 끝나지만 Rust 판은 파일 이름
/// ID 로 줄을 내고 끝까지 간다(종료 코드 0, 경고 없음).
#[test]
fn list_shows_a_ticket_without_id_by_its_file_name() {
    let tmp = Tmp::new("noid");
    let proj = legacy_project(&tmp);
    seed(&proj, "T-0010", "open", None, None);
    let noid = proj.join(".project_manager/wiki/tickets/blocked/T-0042-noid.md");
    std::fs::write(&noid, "---\ntitle: 이름 없는 머리말\nstatus: blocked\n---\n본문\n").unwrap();
    for args in [&["--all"][..], &["--all", "--status", "all"][..], &["--all", "--status", "blocked"][..]] {
        let r = pm(&proj, &[&["list"], args].concat(), &[]);
        assert_eq!(r.code, 0, "{args:?}: {}", r.err);
        assert!(!r.err.contains("키 없음"), "{}", r.err);
        let line = r.out.lines().find(|line| line.contains("T-0042")).unwrap_or_else(|| panic!("{args:?}: {}", r.out));
        assert!(line.trim_start().starts_with("[blocked] T-0042"), "{line}");
        assert!(line.contains("이름 없는 머리말"), "{line}");
    }
}

#[test]
fn all_view_hides_done() {
    let tmp = Tmp::new("hide");
    let proj = legacy_project(&tmp);
    seed(&proj, "T-0010", "open", None, None);
    seed(&proj, "T-0011", "claimed", Some("a/b"), None);
    seed(&proj, "T-0012", "blocked", None, None);
    seed(&proj, "T-0013", "done", Some("a/b"), None);
    let mut ids = list_ids(&proj, &["--all"]);
    ids.sort();
    assert_eq!(ids, ["T-0010", "T-0011", "T-0012"]);
}

#[test]
fn status_all_shows_done_and_specific_status_still_works() {
    let tmp = Tmp::new("status");
    let proj = legacy_project(&tmp);
    seed(&proj, "T-0014", "open", None, None);
    seed(&proj, "T-0015", "done", Some("a/b"), None);
    let mut ids = list_ids(&proj, &["--all", "--status", "all"]);
    ids.sort();
    assert_eq!(ids, ["T-0014", "T-0015"]);
    assert_eq!(list_ids(&proj, &["--all", "--status", "done"]), ["T-0015"]);
}

#[test]
fn all_view_empty_when_only_done() {
    let tmp = Tmp::new("empty");
    let proj = legacy_project(&tmp);
    seed(&proj, "T-0018", "done", Some("a/b"), None);
    assert!(list_ids(&proj, &["--all"]).is_empty());
    assert!(pm(&proj, &["list", "--all"], &[]).out.ends_with("(no tickets)\n"));
}

#[test]
fn show_usage_uses_t_nnnn_metavar() {
    let tmp = Tmp::new("usage");
    let proj = legacy_project(&tmp);
    let r = pm(&proj, &["show", "--help"], &[]);
    let usage = r.out.lines().find(|line| line.starts_with("Usage: ")).unwrap();
    assert!(usage.contains("<T-NNNN>"), "{usage}");
    assert!(!usage.contains("<id>"), "{usage}");
}

#[test]
fn t0962_task_lens_lists_only_my_claims_in_that_task() {
    let tmp = Tmp::new("task");
    let proj = legacy_project(&tmp);
    std::fs::write(proj.join(".project_manager/local.conf"), "identity.user=alice\n").unwrap();
    seed(&proj, "T-0001", "claimed", Some("alice/mytask"), Some("alice/mytask"));
    seed(&proj, "T-0002", "claimed", Some("bob/other"), Some("bob/other"));
    let ids = list_ids(&proj, &["--task", "mytask"]);
    assert!(ids.contains(&"T-0001".to_string()));
    assert!(!ids.contains(&"T-0002".to_string()));
}

// ── test_board_list_freshness.py (명령 수준) ──────────────────────────────

const TICKET_TEXT: &str = "---\nid: {tid}\ntitle: t\nstatus: open\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ntags: []\n---\n\n# {tid} — t\n\n## 목표\nx\n";

fn ticket_text(tid: &str) -> String {
    TICKET_TEXT.replace("{tid}", tid)
}

fn bare(tmp: &Tmp, name: &str) -> PathBuf {
    let p = tmp.0.join(name);
    git(&["init", "--bare", "-q", p.to_str().unwrap()], &tmp.0);
    git(&["--git-dir", p.to_str().unwrap(), "symbolic-ref", "HEAD", "refs/heads/main"], &tmp.0);
    p
}

/// `_make_board_git` — open 티켓 1건 + remote push.
fn make_board_git(root: &Path, remote: &Path, tid: &str) -> PathBuf {
    let board = root.join(".project_manager/board");
    for st in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(board.join("tickets").join(st)).unwrap();
    }
    common::write_engine_pin(root);
    std::fs::write(board.join("tickets/open").join(format!("{tid}-t.md")), ticket_text(tid)).unwrap();
    git(&["init", "-q"], &board);
    git(&["symbolic-ref", "HEAD", "refs/heads/main"], &board);
    git(&["remote", "add", "origin", remote.to_str().unwrap()], &board);
    git(&["add", "-A"], &board);
    git(&["commit", "-qm", "board init"], &board);
    git(&["push", "-q", "-u", "origin", "main"], &board);
    board
}

/// `_advance_other_clone` — 다른 클론이 티켓을 옮겨 push.
fn advance_other_clone(tmp: &Tmp, remote: &Path, dest: &str) {
    let other = tmp.0.join("other-clone");
    git(&["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()], &tmp.0);
    std::fs::create_dir_all(other.join("tickets").join(dest)).unwrap();
    std::fs::rename(other.join("tickets/open/T-0001-t.md"), other.join("tickets").join(dest).join("T-0001-t.md")).unwrap();
    git(&["add", "-A"], &other);
    git(&["commit", "-qm", "other moves"], &other);
    git(&["push", "-q", "origin", "main"], &other);
}

fn expected_show_stdout(root: &Path, ticket: &Path, tid: &str, status: &str) -> String {
    let body = std::fs::read_to_string(ticket).unwrap();
    format!("대상 저장소: {} (역할 미상)\n-- {tid} ({status}/) --\n\n{body}\n", root.display())
}

#[test]
fn cmd_list_surfaces_freshness_on_stderr_and_covers_no_tickets_path() {
    let tmp = Tmp::new("lf");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    make_board_git(&root, &remote, "T-0001");
    let r = pm(&root, &["list", "--all"], &[]);
    assert_eq!(r.code, 0);
    assert_eq!(r.err, "board-git: 최신\n");
    assert!(!r.out.contains("board-git"));
    let r = pm(&root, &["list", "--all", "--status", "done"], &[]);
    assert!(r.out.ends_with("(no tickets)\n"));
    assert_eq!(r.err, "board-git: 최신\n");
}

#[test]
fn cmd_list_solo_no_freshness_line() {
    let tmp = Tmp::new("solo");
    let proj = legacy_project(&tmp);
    seed(&proj, "T-0001", "open", None, None);
    let r = pm(&proj, &["list", "--all"], &[]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
}

// ── test_board_show_freshness.py (실 git) ─────────────────────────────────

#[test]
fn show_surfaces_ticket_local_remote_status_mismatch() {
    let tmp = Tmp::new("mismatch");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "done");
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 0);
    for needle in ["board-git:", "T-0001", "로컬 status=open", "원격-추적 status=done", "behind", "로컬 사본 stale"] {
        assert!(r.err.contains(needle), "{needle}: {}", r.err);
    }
    assert_eq!(r.out, expected_show_stdout(&root, &board.join("tickets/open/T-0001-t.md"), "T-0001", "open"));
}

#[test]
fn show_silent_when_local_matches_remote() {
    let tmp = Tmp::new("match");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    make_board_git(&root, &remote, "T-0001");
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 0);
    assert!(!r.err.contains("로컬 사본 stale"));
}

#[test]
fn list_behind_line_on_real_multi_clone() {
    let tmp = Tmp::new("behind");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "claimed");
    let r = pm(&root, &["list"], &[]);
    assert_eq!(r.code, 0);
    assert!(r.err.contains("board-git:") && r.err.contains("behind"), "{}", r.err);
}

#[test]
fn show_does_not_mutate_board_working_tree() {
    let tmp = Tmp::new("noop");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "done");
    let ticket = board.join("tickets/open/T-0001-t.md");
    let before = (std::fs::read(&ticket).unwrap(), git(&["rev-parse", "HEAD"], &board), git(&["status", "--porcelain"], &board));
    pm(&root, &["show", "T-0001"], &[]);
    let after = (std::fs::read(&ticket).unwrap(), git(&["rev-parse", "HEAD"], &board), git(&["status", "--porcelain"], &board));
    assert_eq!(before, after);
}

#[test]
fn show_offline_degrades_without_false_currency_claim() {
    let tmp = Tmp::new("offline");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    std::fs::remove_dir_all(&remote).unwrap();
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 0);
    assert_eq!(r.out, expected_show_stdout(&root, &board.join("tickets/open/T-0001-t.md"), "T-0001", "open"));
    assert!(r.err.contains("판정불가") || r.err.contains("fetch 실패"));
    assert!(!r.err.contains("board-git: 최신") && !r.err.contains("로컬 사본 stale"));
}

fn age_fetch_head(board: &Path, secs: u64) {
    let fh = board.join(".git/FETCH_HEAD");
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
    std::fs::File::options().write(true).open(fh).unwrap().set_modified(t).unwrap();
}

#[test]
fn show_withholds_mismatch_verdict_when_remote_snapshot_unverified() {
    let tmp = Tmp::new("unverified");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "done");
    git(&["fetch", "origin"], &board);
    assert!(git(&["ls-tree", "-r", "--name-only", "refs/remotes/origin/main", "--", "tickets/"], &board)
        .contains("tickets/done/T-0001-t.md"));
    age_fetch_head(&board, 120);
    std::fs::remove_dir_all(&remote).unwrap();
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 0);
    assert_eq!(r.out, expected_show_stdout(&root, &board.join("tickets/open/T-0001-t.md"), "T-0001", "open"));
    assert!(r.err.contains("판정불가") || r.err.contains("fetch 실패"));
    assert!(!r.err.contains("로컬 사본 stale") && !r.err.contains("원격-추적 status"));
}

#[test]
fn show_silent_when_ticket_absent_from_remote_tracking() {
    let tmp = Tmp::new("absent");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0002");
    std::fs::write(board.join("tickets/open/T-0001-t.md"), ticket_text("T-0001")).unwrap();
    git(&["add", "-A"], &board);
    git(&["commit", "-qm", "local-only T-0001"], &board);
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 0);
    assert_eq!(r.out, expected_show_stdout(&root, &board.join("tickets/open/T-0001-t.md"), "T-0001", "open"));
    assert!(r.err.contains("board-git:") && !r.err.contains("로컬 사본 stale"));
}

#[test]
fn show_non_git_board_no_freshness_output() {
    let tmp = Tmp::new("nongit");
    let root = tmp.0.join("home");
    common::write_engine_pin(&root);
    let tickets = root.join(".project_manager/wiki/tickets");
    for st in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(tickets.join(st)).unwrap();
    }
    std::fs::write(tickets.join("open/T-0001-t.md"), ticket_text("T-0001")).unwrap();
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
    assert_eq!(r.out, expected_show_stdout(&root, &tickets.join("open/T-0001-t.md"), "T-0001", "open"));
}

#[test]
fn show_board_git_without_upstream_is_silent() {
    let tmp = Tmp::new("noupstream");
    let root = tmp.0.join("home");
    common::write_engine_pin(&root);
    let board = root.join(".project_manager/board");
    for st in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(board.join("tickets").join(st)).unwrap();
    }
    std::fs::write(board.join("tickets/open/T-0001-t.md"), ticket_text("T-0001")).unwrap();
    git(&["init", "-q"], &board);
    git(&["symbolic-ref", "HEAD", "refs/heads/main"], &board);
    git(&["add", "-A"], &board);
    git(&["commit", "-qm", "board init (no remote)"], &board);
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
    assert_eq!(r.out, expected_show_stdout(&root, &board.join("tickets/open/T-0001-t.md"), "T-0001", "open"));
}

fn fetch_head_mtime(board: &Path) -> std::time::SystemTime {
    board.join(".git/FETCH_HEAD").metadata().unwrap().modified().unwrap()
}

#[test]
fn show_skips_fetch_when_fetch_head_within_ttl() {
    let tmp = Tmp::new("ttlfresh");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "claimed");
    git(&["fetch", "origin"], &board);
    age_fetch_head(&board, 5); // TTL(60초) 안 — 실행 파일이 fetch 하면 mtime 이 지금으로 바뀐다.
    let before = fetch_head_mtime(&board);
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(fetch_head_mtime(&board), before, "TTL 이내인데 fetch 가 돌았다");
    assert!(r.err.contains("로컬 사본 stale"), "{}", r.err);
}

#[test]
fn show_runs_fetch_when_fetch_head_stale() {
    let tmp = Tmp::new("ttlstale");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    advance_other_clone(&tmp, &remote, "claimed");
    git(&["fetch", "origin"], &board);
    age_fetch_head(&board, 120);
    let before = fetch_head_mtime(&board);
    pm(&root, &["show", "T-0001"], &[]);
    assert!(fetch_head_mtime(&board) > before, "TTL 밖인데 fetch 를 하지 않았다");
}

#[test]
fn board_git_behind_is_real_zero_one_or_unknown() {
    use pm_infra::board_git::{behind, upstream};
    use pm_infra::env::Env;
    use pm_infra::git::RealGit;
    use pm_infra::paths::home_at;
    let tmp = Tmp::new("behindn");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    let home = home_at(&root, None, None).unwrap();
    let env = Env::from_pairs([
        ("PATH", std::env::var_os("PATH").unwrap()),
        ("HOME", tmp.0.join("no-gitconfig").into_os_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CEILING_DIRECTORIES", Path::new(env!("CARGO_TARGET_TMPDIR")).as_os_str().to_os_string()),
    ]);
    let real = RealGit::new(&env).unwrap();
    let up = upstream(&real, &home).unwrap().unwrap();
    assert_eq!(behind(&real, &home, &up.tracking()).unwrap(), Some(0));
    advance_other_clone(&tmp, &remote, "done");
    git(&["fetch", "origin"], &board);
    assert_eq!(behind(&real, &home, &up.tracking()).unwrap(), Some(1));
    assert_eq!(behind(&real, &home, "refs/remotes/origin/no-such-branch").unwrap(), None);
}

// ── 조회 결과 재사용 (T-1100) ─────────────────────────────────────────────

/// `GIT_TRACE2_EVENT` 기록에서 직접 git 호출(부모가 git 이 아닌 git 프로세스, sid 에 `/` 가 없음)의 argv 목록.
fn direct_git_calls(trace: &Path) -> Vec<Vec<String>> {
    use pm_pycompat::pyjson::{loads, JValue};
    let text = std::fs::read_to_string(trace).unwrap();
    text.lines()
        .filter_map(|line| {
            let event = loads(line).unwrap();
            let is_start = event.get("event").and_then(JValue::as_str) == Some("start");
            let sid = event.get("sid").and_then(JValue::as_str).unwrap_or("/");
            if !is_start || sid.contains('/') {
                return None;
            }
            let Some(JValue::Arr(argv)) = event.get("argv") else { panic!("start 사건에 argv 가 없다: {line}") };
            Some(argv.iter().skip(1).map(|a| a.as_str().unwrap().to_string()).collect())
        })
        .collect()
}

#[test]
fn show_runs_each_read_query_once() {
    let tmp = Tmp::new("reuse");
    let remote = bare(&tmp, "bare");
    let root = tmp.0.join("home");
    let board = make_board_git(&root, &remote, "T-0001");
    git(&["fetch", "-q", "origin"], &board);
    age_fetch_head(&board, 1); // TTL(60초) 안 — fetch 를 건너뛴다.
    let trace = tmp.0.join("trace2.json");
    let r = pm(&root, &["show", "T-0001"], &[("GIT_TRACE2_EVENT", trace.to_str().unwrap())]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(r.err, "board-git: 최신\n");
    let calls = direct_git_calls(&trace);
    let shown: Vec<String> = calls.iter().map(|argv| argv.join(" ")).collect();
    assert_eq!(calls.len(), 6, "직접 git 호출:\n{}", shown.join("\n"));
    let mut unique = shown.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), shown.len(), "같은 argv 가 다시 돌았다:\n{}", shown.join("\n"));
    assert!(shown.iter().all(|argv| !argv.contains(" fetch ")), "{}", shown.join("\n"));
}

// ── 라운드 본문의 JSON 겹침 깊이 (T-1103 F-004) ─────────────────────────────

/// 손대지 않은 developer 빈 양식 본문(검증 명령·verify 행 없음) 뒤에 HTML 주석 안 `pm-review-disposition-v1` 울타리를 둔
/// 라운드 파일. 블록 JSON 의 전체 깊이는 `depth`(객체 1 + 배열).
fn developer_round_with_commented_block(depth: usize) -> String {
    let arrays = depth - 1;
    format!(
        "## 구현 보충 (developer · 2026-12-10)\n\n## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n\n## 배운 점\n- <모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">\n\n<!--\n```pm-review-disposition-v1\n{{\"a\":{}{}}}\n```\n-->\n",
        "[".repeat(arrays),
        "]".repeat(arrays)
    )
}

#[test]
fn show_deep_round_json_is_engine_error() {
    let tmp = Tmp::new("deep-round");
    let root = tmp.0.join("home");
    common::write_engine_pin(&root);
    let tickets = root.join(".project_manager/wiki/tickets");
    for st in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(tickets.join(st)).unwrap();
    }
    std::fs::write(tickets.join("open/T-0001-t.md"), ticket_text("T-0001")).unwrap();
    let rounds = tickets.join("rounds/T-0001");
    std::fs::create_dir_all(&rounds).unwrap();
    // 깊이 128 까지는 읽고, 주석 안 블록은 맞댐에서 빠지므로 "산출 없음" 이다(파이썬과 같다).
    std::fs::write(rounds.join("02-developer.md"), developer_round_with_commented_block(128)).unwrap();
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!((r.code, r.err.as_str()), (0, ""));
    assert!(r.out.contains("--- 02-developer (산출 없음) ---"), "{}", r.out);
    // 129 부터는 "산출 있음" 으로 접지 않고 엔진 오류(rc 1)로 끝난다.
    std::fs::write(rounds.join("02-developer.md"), developer_round_with_commented_block(129)).unwrap();
    let r = pm(&root, &["show", "T-0001"], &[]);
    assert_eq!(r.code, 1, "{}", r.err);
    let line = r.err.lines().find(|l| l.starts_with("[엔진 오류]")).unwrap_or_else(|| panic!("엔진 오류 줄 없음: {}", r.err));
    assert!(line.starts_with("[엔진 오류] 깊이 초과: JSON 겹침 깊이가 128 을 넘는다: '"), "{line}");
    assert!(line.ends_with("02-developer.md'"), "{line}");
    assert!(!r.out.contains("02-developer"), "{}", r.out);
}

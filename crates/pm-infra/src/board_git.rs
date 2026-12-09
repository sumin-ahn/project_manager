//! board 저장소 git 상태 (Python `infra/board_git.py` 중 `list`·`show` 가 쓰는 부분).

use crate::env::Env;
use crate::git::{which, GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::git_freshness::{behind_warning, format_freshness, parse_git_ahead_behind, Scope};
use pm_pycompat::pyfmt::py_strip;
use pm_core::ticket_rules::STATUS_DIRS;
use std::time::{Duration, SystemTime};

pub const FRESHNESS_FETCH_TTL: Duration = Duration::from_secs(60);
pub const FRESHNESS_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const DRAFT_PATHSPEC: [&str; 2] = [".", ":!tickets/.drafts"];

fn board_git(runner: &dyn GitRunner, home: &Home, args: &[&str], timeout: Duration) -> Result<GitOutput, GitError> {
    runner.run(&home.board_root, args, &[], Some(timeout))
}

/// `_board_git_enabled` — git 바이너리 + `board_root/.git`.
pub fn enabled(home: &Home, env: &Env) -> Result<bool, EngineError> {
    Ok(which("git", env)?.is_some() && home.board_root.join(".git").exists())
}

/// `_board_git_head_detached` — `symbolic-ref -q HEAD` 의 rc 1 만 detached.
pub fn head_detached(runner: &dyn GitRunner, home: &Home) -> bool {
    matches!(board_git(runner, home, &["symbolic-ref", "-q", "HEAD"], BOARD_GIT_TIMEOUT), Ok(o) if o.code == 1)
}

/// `_board_git_status_porcelain` — 실패는 빈 문자열(clean).
pub fn status_porcelain(runner: &dyn GitRunner, home: &Home) -> String {
    let mut args = vec!["status", "--porcelain", "--"];
    args.extend(DRAFT_PATHSPEC);
    match board_git(runner, home, &args, BOARD_GIT_TIMEOUT) {
        Ok(o) if o.code == 0 => o.stdout,
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Upstream {
    pub remote: String,
    pub branch: String,
    pub merge_ref: String,
}

impl Upstream {
    pub fn tracking(&self) -> String {
        let short = self.merge_ref.strip_prefix("refs/heads/").unwrap_or(&self.merge_ref);
        format!("refs/remotes/{}/{}", self.remote, short)
    }
}

/// `_board_git_upstream` — 설정값을 직접 읽는다(네트워크 0).
pub fn upstream(runner: &dyn GitRunner, home: &Home) -> Option<Upstream> {
    let head = board_git(runner, home, &["rev-parse", "--abbrev-ref", "HEAD"], BOARD_GIT_TIMEOUT).ok()?;
    if head.code != 0 {
        return None;
    }
    let branch = py_strip(&head.stdout).to_string();
    if branch.is_empty() || branch == "HEAD" {
        return None;
    }
    let remote = board_git(runner, home, &["config", "--get", &format!("branch.{branch}.remote")], BOARD_GIT_TIMEOUT).ok()?;
    let merge = board_git(runner, home, &["config", "--get", &format!("branch.{branch}.merge")], BOARD_GIT_TIMEOUT).ok()?;
    if remote.code != 0 || merge.code != 0 {
        return None;
    }
    let (remote, merge_ref) = (py_strip(&remote.stdout).to_string(), py_strip(&merge.stdout).to_string());
    if remote.is_empty() || merge_ref.is_empty() {
        return None;
    }
    Some(Upstream { remote, branch, merge_ref })
}

/// `_board_git_remote_ticket_status` — 원격-추적 트리에서 그 티켓의 상태 디렉터리.
pub fn remote_ticket_status(runner: &dyn GitRunner, home: &Home, tracking: &str, ticket_id: &str) -> Option<String> {
    let r = board_git(runner, home, &["ls-tree", "-r", "-z", "--name-only", tracking, "--", "tickets/"], BOARD_GIT_TIMEOUT).ok()?;
    if r.code != 0 {
        return None;
    }
    let pattern = regex::Regex::new(&format!(
        r"^tickets/({})/{}(-.*)?\.md$",
        STATUS_DIRS.join("|"),
        regex::escape(ticket_id)
    ))
    .ok()?;
    r.stdout.split('\0').find_map(|entry| {
        let entry = py_strip(entry);
        pattern.captures(entry).map(|c| c[1].to_string())
    })
}

/// `_board_git_behind` — 계산 불가면 None.
pub fn behind(runner: &dyn GitRunner, home: &Home, tracking: &str) -> Option<i64> {
    let r = board_git(runner, home, &["rev-list", "--count", &format!("HEAD..{tracking}")], BOARD_GIT_TIMEOUT).ok()?;
    if r.code != 0 {
        return None;
    }
    py_strip(&r.stdout).parse().ok()
}

/// `_board_fetch_head_fresh` — FETCH_HEAD mtime 이 ttl 안이면 true.
pub fn fetch_head_fresh(runner: &dyn GitRunner, home: &Home, ttl: Duration) -> bool {
    let Ok(r) = board_git(runner, home, &["rev-parse", "--git-path", "FETCH_HEAD"], BOARD_GIT_TIMEOUT) else {
        return false;
    };
    let raw = py_strip(&r.stdout);
    if r.code != 0 || raw.is_empty() {
        return false;
    }
    let mut p = std::path::PathBuf::from(raw);
    if !p.is_absolute() {
        p = home.board_root.join(p);
    }
    let Ok(mtime) = p.metadata().and_then(|m| m.modified()) else { return false };
    match SystemTime::now().duration_since(mtime) {
        Ok(age) => age < ttl,
        Err(_) => true, // 미래 시각: 나이가 음수라 ttl 안이다.
    }
}

/// `_board_git_freshness` — (stderr 한 줄, 원격-추적 상태 검증 여부).
pub fn freshness(runner: &dyn GitRunner, home: &Home, env: &Env) -> Result<(Option<String>, bool), EngineError> {
    if !enabled(home, env)? {
        return Ok((None, false));
    }
    let fetched = if fetch_head_fresh(runner, home, FRESHNESS_FETCH_TTL) {
        true
    } else {
        matches!(board_git(runner, home, &["fetch", "origin"], FRESHNESS_FETCH_TIMEOUT), Ok(o) if o.code == 0)
    };
    let detached = head_detached(runner, home);
    let (mut ahead, mut behind_n) = (None, None);
    if let Ok(ab) = board_git(runner, home, &["rev-list", "--left-right", "--count", "HEAD...@{u}"], BOARD_GIT_TIMEOUT) {
        if ab.code == 0 {
            if let Some((a, b)) = parse_git_ahead_behind(&ab.stdout) {
                ahead = Some(a);
                behind_n = Some(b);
            }
        }
    }
    let mut scope = Scope { fetched, detached, dirty: None, ahead, behind: behind_n, note: None };
    if behind_n.is_some_and(|b| b > 0) {
        scope.dirty = Some(!py_strip(&status_porcelain(runner, home)).is_empty());
        scope.note = Some(behind_warning(&scope));
    }
    Ok((Some(format!("board-git: {}", format_freshness(&scope))), fetched))
}

#[cfg(test)]
pub(crate) mod fake {
    //! 시험용 가짜 git — 하위 명령별 고정 응답과 호출 기록 (Python `_FakeBoardGit` 대응).
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;

    #[derive(Default)]
    pub struct FakeGit {
        pub fetch_code: i32,
        pub ab_out: String,
        pub ab_code: i32,
        pub detached: bool,
        pub dirty: String,
        pub fetch_head_path: Option<String>,
        pub calls: RefCell<Vec<(Vec<String>, Duration)>>,
    }

    impl FakeGit {
        pub fn new() -> Self {
            FakeGit { ab_out: "0\t0".into(), ..Default::default() }
        }
        pub fn called(&self, cmd: &str) -> Vec<(Vec<String>, Duration)> {
            self.calls.borrow().iter().filter(|(a, _)| a[0] == cmd).cloned().collect()
        }
    }

    impl GitRunner for FakeGit {
        fn run(&self, _cwd: &Path, args: &[&str], _env_add: &[(&str, &str)], timeout: Option<Duration>)
            -> Result<GitOutput, GitError> {
            let timeout = timeout.expect("board git 호출은 언제나 시간 제한이 있다");
            self.calls.borrow_mut().push((args.iter().map(|s| s.to_string()).collect(), timeout));
            let out = |code: i32, stdout: &str| Ok(GitOutput { code, stdout: stdout.to_string(), stderr: String::new() });
            match args[0] {
                "fetch" => out(self.fetch_code, ""),
                "rev-list" => out(self.ab_code, &self.ab_out),
                "symbolic-ref" => out(if self.detached { 1 } else { 0 }, "refs/heads/main\n"),
                "status" => out(0, &self.dirty),
                "rev-parse" => match &self.fetch_head_path {
                    Some(p) => out(0, &format!("{p}\n")),
                    None => out(128, ""),
                },
                _ => out(0, ""),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! `test_board_list_freshness.py` 의 판정 시험을 옮겼다.
    use super::fake::FakeGit;
    use super::*;
    use crate::paths::home_at;
    use std::fs;

    fn git_board() -> (crate::tempdir::TempDir, Home) {
        let dir = crate::tempdir::TempDir::new();
        let board = dir.path().join(".project_manager").join("board");
        fs::create_dir_all(board.join("tickets")).unwrap();
        fs::create_dir_all(board.join(".git")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        (dir, home)
    }

    fn fetch_head(dir: &std::path::Path, age: Duration) -> String {
        let p = dir.join("FETCH_HEAD");
        fs::write(&p, "x").unwrap();
        let t = SystemTime::now() - age;
        fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn freshness_line_online_up_to_date() {
        let (_d, home) = git_board();
        assert_eq!(freshness(&FakeGit::new(), &home, &Env::capture()).unwrap(), (Some("board-git: 최신".into()), true));
    }

    #[test]
    fn freshness_line_offline_undetermined() {
        let (_d, home) = git_board();
        let git = FakeGit { fetch_code: 1, ..FakeGit::new() };
        let (line, verified) = freshness(&git, &home, &Env::capture()).unwrap();
        let line = line.unwrap();
        assert!(line.contains("판정불가 — 옛 복사본일 수 있음") && !line.contains("최신"));
        assert!(!verified);
    }

    #[test]
    fn freshness_line_behind_warns() {
        let (_d, home) = git_board();
        let git = FakeGit { ab_out: "0\t3".into(), ..FakeGit::new() };
        let line = freshness(&git, &home, &Env::capture()).unwrap().0.unwrap();
        assert!(line.contains("behind 3") && line.contains("수동 동기 필요"));
    }

    #[test]
    fn freshness_line_solo_non_git_omitted() {
        let dir = crate::tempdir::TempDir::new();
        fs::create_dir_all(dir.path().join(".project_manager/board/tickets")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let git = FakeGit::new();
        assert_eq!(freshness(&git, &home, &Env::capture()).unwrap(), (None, false));
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn fetch_head_ttl() {
        let (d, home) = git_board();
        let fresh = FakeGit { fetch_head_path: Some(fetch_head(d.path(), Duration::from_secs(5))), ..FakeGit::new() };
        assert!(fetch_head_fresh(&fresh, &home, FRESHNESS_FETCH_TTL));
        let stale = FakeGit { fetch_head_path: Some(fetch_head(d.path(), Duration::from_secs(600))), ..FakeGit::new() };
        assert!(!fetch_head_fresh(&stale, &home, FRESHNESS_FETCH_TTL));
        let absent = FakeGit { fetch_head_path: Some(d.path().join("nope").to_string_lossy().into()), ..FakeGit::new() };
        assert!(!fetch_head_fresh(&absent, &home, FRESHNESS_FETCH_TTL));
    }

    #[test]
    fn freshness_skips_fetch_when_fetch_head_fresh_and_uses_5s_timeout_otherwise() {
        let (d, home) = git_board();
        let fresh = FakeGit { fetch_head_path: Some(fetch_head(d.path(), Duration::from_secs(1))), ..FakeGit::new() };
        assert_eq!(freshness(&fresh, &home, &Env::capture()).unwrap().0.as_deref(), Some("board-git: 최신"));
        assert!(fresh.called("fetch").is_empty());
        let stale = FakeGit { fetch_head_path: Some(fetch_head(d.path(), Duration::from_secs(600))), ..FakeGit::new() };
        freshness(&stale, &home, &Env::capture()).unwrap();
        let fetches = stale.called("fetch");
        assert_eq!(fetches.len(), 1);
        assert_eq!(fetches[0].1, Duration::from_secs(5));
    }
}

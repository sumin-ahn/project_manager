//! 명령 단위 시험의 공통 틀 — 임시 홈을 만들고 실제 실행 파일 `pm` 을 돌린다.
//!
//! - 임시 폴더는 `Tmp` 가 갖고 버려질 때(시험이 실패해 풀릴 때도) 지운다.
//! - git 과 `pm` 은 작업 폴더 안 설정 파일만 읽는다(격리 홈 `user-home/.gitconfig`·`GIT_CONFIG_NOSYSTEM`·탐색 경계). 사용자 전역 설정,
//!   세션·하네스 환경 변수(`PM_*`·`CLAUDE_*`·`CODEX_*`·`OPENCODE*`·`GIT_*`)는 지우고 시작한다. 시간대는 `TZ=UTC` 로 둔다.
//! - 커밋 작성자는 `t <t@t>` 환경 변수로 준다(설정 파일에 사용자 이름이 없어 엔진의 git 이메일 조회는 없음이다).
#![allow(dead_code)]

#[path = "../../../pm-infra/tests/support/fake_exec.rs"]
pub mod fake_exec;
pub mod engine_pin;
pub mod saved;
pub mod update_home;
pub mod verify_home;

pub use engine_pin::write_engine_pin;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const STATUS_DIRS: [&str; 6] = ["draft", "open", "claimed", "blocked", "done", "discarded"];
const CLEARED_PREFIXES: [&str; 6] = ["PM_", "CLAUDE_", "CODEX_", "OPENCODE", "ANTIGRAVITY", "GIT_"];
const GIT_IDENTITY: [(&str, &str); 4] =
    [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@t"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@t")];
const GITCONFIG_TEXT: &str = "[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 임시 뿌리. 버려질 때 지운다.
pub struct Tmp(pub PathBuf);

impl Tmp {
    /// 작업공간 `target` 아래의 임시 뿌리 — 시험 설치본(`pm` 의 hard link)을 둔다.
    pub fn new(tag: &str) -> Tmp {
        let tmp = Tmp::new_in(Path::new(env!("CARGO_TARGET_TMPDIR")), tag);
        link_isolated_install(&tmp.0);
        tmp
    }

    /// `base` 아래의 임시 뿌리(완료 기록 틀은 시스템 임시 폴더를 쓴다. 위 폴더에 PM 홈 꼴이 없어야 하는 시험). 시험 설치본은 두지 않는다
    /// (다른 볼륨이면 hard link 를 만들 수 없다).
    pub fn new_in(base: &Path, tag: &str) -> Tmp {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = base.join(format!("pmcli-{tag}-{}-{n}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        let root = plain_path(path.canonicalize().unwrap());
        std::fs::create_dir_all(root.join(ISOLATED_USER_HOME)).unwrap();
        let tmp = Tmp(root);
        std::fs::write(tmp.gitconfig(), GITCONFIG_TEXT).unwrap();
        tmp
    }

    /// 격리 사용자 홈(`HOME`)의 git 전역 설정 파일(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    pub fn gitconfig(&self) -> PathBuf {
        self.0.join(ISOLATED_USER_HOME).join(".gitconfig")
    }

    /// git 탐색 경계 — 임시 뿌리의 부모. git 은 그 안으로 올라가지 않으므로 임시 뿌리 자신까지만 본다(작업공간 저장소를 잡지 않는다).
    pub fn ceiling(&self) -> PathBuf {
        self.0.parent().unwrap().to_path_buf()
    }

    /// 작업 폴더 안 git 설정에 `user.email` 을 둔다(엔진의 `git config user.email` 대체 조회 입력).
    pub fn set_git_email(&self, email: &str) {
        std::fs::write(self.gitconfig(), format!("{GITCONFIG_TEXT}[user]\n\temail = {email}\n")).unwrap();
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // 지우기 실패는 시험 결과가 아니다(Windows 에서 남은 핸들). 다음 실행의 `new` 가 같은 이름을 지운다.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Windows `canonicalize` 의 `\\?\D:\…` 꼴을 사람이 쓰는 `D:\…` 꼴로 되돌린다(git 이 원격 경로로 읽지 못한다).
pub fn plain_path(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

/// Windows 시험 자식에게 줄 git 폴더 — 받은 git 폴더와 그 위 폴더 가운데 `cmd\git.exe` 를 가진 첫 폴더(Git for Windows 설치 뿌리)의 `cmd`.
/// `cmd\git.exe` 는 셸·MSYSTEM·git 판과 무관하게 `usr\bin`(sh 가 있는 폴더)을 PATH 앞에 두고 실제 git 을 띄운다. 실제 git 폴더
/// (`ucrt64\bin` 등)만 PATH 에 두면 로컬 경로 복제가 `cannot find 'sh' in PATH` 로 실패한다.
pub fn git_cmd_folder(git_folder: &Path) -> PathBuf {
    for root in git_folder.ancestors() {
        if root.join("cmd").join("git.exe").is_file() {
            return root.join("cmd");
        }
    }
    panic!("cmd\\git.exe 를 {} 와 그 위 폴더에서 찾지 못했다(Git for Windows 설치가 아니다)", git_folder.display())
}

#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// 이름 바꾸기 명령을 미리보기로 먼저 부르고, 종료 코드와 `바꿀 것` 의 줄이 실행의 것과 같은지 본다. 돌려주는 것은 실행의 결과다.
pub fn preview_then(run: impl Fn(&[&str]) -> Run, args: &[&str]) -> Run {
    let shown = run(&[args, &["--dry-run"]].concat());
    let done = run(args);
    assert_eq!(shown.code, done.code, "{args:?}\n{shown:?}\n{done:?}");
    if done.code != 0 {
        // 거절은 같은 글을 표준 오류로 낸다.
        let without_end = |text: &str| text.replace("바뀐 것 없음\n", "");
        assert_eq!(without_end(&done.err), without_end(&format!("{}{}", shown.out, shown.err)), "{args:?}");
    } else if let Some(shown) = shown.out.strip_prefix("바꿀 것\n") {
        // 처음이거나 다시 쓰는 프리픽스의 줄은 "생긴다" 와 "생겼다" 로 다르다.
        let same = |line: &&str| !["  새 프리픽스 ", "  전에 쓰던 프리픽스 "].iter().any(|head| line.starts_with(head));
        // 여러 줄의 글을 고치면 끝의 명령도 여러 줄이다.
        let shown = shown.split("\n실행: ").next().unwrap_or_default();
        let shown: Vec<&str> = shown.lines().filter(same).collect();
        let done: Vec<&str> = done.out.split_once("바꾼 것\n").expect("실행의 결과다").1.lines().filter(same).collect();
        assert_eq!(shown, done[..shown.len()], "{args:?}");
    }
    done
}

/// 엔진·하네스·git 환경 변수를 지우고 작업 폴더 안 git 설정과 고정 작성자를 둔 명령.
pub fn hermetic(program: &str, tmp: &Tmp) -> Command {
    let mut cmd = Command::new(program);
    for (key, _) in std::env::vars_os() {
        let Some(name) = key.to_str() else { continue };
        if CLEARED_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            cmd.env_remove(name);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1");
    cmd.env("GIT_CEILING_DIRECTORIES", tmp.ceiling()).env("TZ", "UTC");
    for (key, value) in GIT_IDENTITY {
        cmd.env(key, value);
    }
    isolate_user(&mut cmd, &tmp.0);
    cmd.stdin(Stdio::null());
    cmd
}

/// 라이브러리 함수를 직접 부를 때의 엔진 환경 — git 을 찾고 띄우는 데 필요한 OS 변수와 작업 폴더 안 git 설정만.
pub fn engine_env(tmp: &Tmp) -> pm_infra::env::Env {
    let mut pairs: Vec<(String, std::ffi::OsString)> = ["PATH", "PATHEXT", "SYSTEMROOT", "SystemRoot", "TEMP", "TMP", "HOME", "USERPROFILE"]
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name.to_string(), value)))
        .collect();
    let isolated = isolated_user_env(&tmp.0);
    pairs.retain(|(name, _)| !isolated.iter().any(|(isolated_name, _)| isolated_name == name));
    pairs.extend(isolated.into_iter().map(|(name, value)| (name.to_string(), value)));
    pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    pairs.push(("GIT_CEILING_DIRECTORIES".into(), tmp.ceiling().into_os_string()));
    for (key, value) in GIT_IDENTITY {
        pairs.push((key.into(), value.into()));
    }
    pm_infra::env::Env::from_pairs(pairs)
}

/// 출력을 버리는 엔진 출력기.
pub fn null_out() -> pm_infra::out::Out {
    let sink = || pm_infra::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: pm_infra::out::Encoding::Utf8 };
    pm_infra::out::Out::new(sink(), sink())
}

/// `pm --home <home> board <args…>` 를 `cwd` 에서 돌린다.
pub fn pm_in(tmp: &Tmp, home: &Path, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    share_seeds(tmp, home);
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), tmp);
    cmd.arg("--home").arg(home).arg("board").args(args).current_dir(cwd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    finish(cmd)
}

/// 시험이 직접 쓴 티켓과 묶음 기록은 `pm board` 로 만든 것으로 친다. 커밋하고, 올릴 곳이 있으면 올린다(명령은 기록에 없는 티켓을 받지
/// 않는다). 이미 추적하는 파일의 고침과 `git add` 표시, 다른 파일은 건드리지 않는다.
pub fn share_seeds(tmp: &Tmp, home: &Path) {
    let board = home.join(".project_manager/board");
    let (repo, tickets) =
        if board.join(".git").exists() { (board, "tickets") } else { (home.to_path_buf(), ".project_manager/*/tickets") };
    if !repo.join(".git").exists() {
        return;
    }
    let mut specs: Vec<String> = STATUS_DIRS.iter().map(|status| format!(":(glob){tickets}/{status}/T-*.md")).collect();
    specs.push(format!(":(glob){tickets}/clusters/C-*.md"));
    let mut args = vec!["ls-files", "--others", "-z", "--"];
    args.extend(specs.iter().map(String::as_str));
    let found = git(tmp, &repo, &args);
    let seeds: Vec<&str> = found.split('\0').filter(|path| !path.is_empty()).collect();
    if seeds.is_empty() {
        return;
    }
    git(tmp, &repo, &[&["add", "-f", "--"], seeds.as_slice()].concat());
    git(tmp, &repo, &[&["commit", "-q", "-m", "fixture", "--only", "--"], seeds.as_slice()].concat());
    if git_run(tmp, &repo, &["rev-parse", "-q", "--verify", "@{u}"]).code == 0 {
        git(tmp, &repo, &["push", "-q"]);
    }
}

/// `pm board <args…>` 를 `--home` 없이 `cwd` 에서 돌린다(홈 찾기·틀린 저장소 가드 시험).
pub fn pm_bare(tmp: &Tmp, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), tmp);
    cmd.arg("board").args(args).current_dir(cwd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    finish(cmd)
}

fn finish(mut cmd: Command) -> Run {
    let output = cmd.output().unwrap();
    Run {
        code: output.status.code().expect("종료 코드"),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// 기본 브랜치가 `main` 인 빈 원격 저장소. git 2.28 앞에는 `init --initial-branch` 가 없다.
pub fn bare_remote(tmp: &Tmp, at: &Path) {
    git(tmp, &tmp.0, &["init", "-q", "--bare", at.to_str().unwrap()]);
    git(tmp, at, &["symbolic-ref", "HEAD", "refs/heads/main"]);
}

/// 실패하면 멈추는 git.
pub fn git(tmp: &Tmp, cwd: &Path, args: &[&str]) -> String {
    let run = git_run(tmp, cwd, args);
    assert_eq!(run.code, 0, "git {args:?}: {}", run.err);
    run.out
}

/// 결과를 돌려주는 git. 시험이 저장소를 꾸미는 git 이라 제품 훅을 돌리지 않는다 — `repo add` 가 설치한 보호 훅은 홈에 `bin/pm` 이
/// 없으면 commit·push 를 막는다(R7-06 D10). 훅 자리를 없는 폴더로 덮는다(실제 훅을 거치는 시험은 `hook_git_e2e` 가 git 을 직접 띄운다).
pub fn git_run(tmp: &Tmp, cwd: &Path, args: &[&str]) -> Run {
    let mut cmd = hermetic("git", tmp);
    let no_hooks = format!("core.hooksPath={}", tmp.0.join(FIXTURE_NO_HOOKS).display());
    cmd.arg("-C").arg(cwd).arg("-c").arg(no_hooks).args(args);
    finish(cmd)
}

/// 꾸미기 git 이 훅 자리로 쓰는 없는 폴더 이름.
const FIXTURE_NO_HOOKS: &str = "fixture-no-hooks";

/// `GIT_TRACE2_EVENT` 기록에서 직접 git 호출(부모가 git 이 아닌 git 프로세스, sid 에 `/` 가 없음)의 argv 목록.
pub fn direct_git_calls(trace: &Path) -> Vec<Vec<String>> {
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

pub fn s(text: &str) -> Value {
    Value::Str(text.into())
}

pub fn opt(text: Option<&str>) -> Value {
    text.map(s).unwrap_or(Value::Null)
}

pub fn seq(items: &[&str]) -> Value {
    Value::Seq(items.iter().map(|item| s(item)).collect())
}

/// 키 순서를 지키는 매핑.
pub fn map(entries: Vec<(&str, Value)>) -> Value {
    Value::Map(entries.into_iter().map(|(key, value)| (s(key), value)).collect())
}

/// 매핑에서 키 값을 바꾸거나 끝에 더한다(Python `dict.update` 와 같은 자리).
pub fn set(fm: &mut Value, key: &str, value: Value) {
    let Value::Map(entries) = fm else { panic!("매핑이 아님") };
    match entries.iter_mut().find(|(name, _)| name.as_str() == Some(key)) {
        Some(entry) => entry.1 = value,
        None => entries.push((s(key), value)),
    }
}

pub fn get_str(fm: &Value, key: &str) -> Option<String> {
    fm.get(key).and_then(Value::as_str).map(str::to_string)
}

pub fn has_key(fm: &Value, key: &str) -> bool {
    fm.get(key).is_some()
}

/// 머리말과 본문.
pub fn load(path: &Path) -> (Value, String) {
    pm_infra::ticket_store::load_ticket(path).unwrap()
}

pub fn dump(path: &Path, fm: &Value, body: &str) {
    pm_infra::ticket_store::dump_ticket(path, fm, body).unwrap();
}

/// PM 홈은 자기 git 저장소의 최상위다. 지금까지 만든 것을 첫 커밋으로 둔다(원격은 없다).
fn start_home_git(tmp: &Tmp, root: &Path) {
    std::fs::write(root.join(".project_manager/.gitignore"), ".local/\nlocal.conf\nwiki/board.md\n").unwrap();
    git(tmp, root, &["init", "-q"]);
    git(tmp, root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(tmp, root, &["add", "-A"]);
    git(tmp, root, &["commit", "-qm", "home init"]);
}

/// 임시 PM 홈 — `<tmp>/proj`. 티켓 자리는 `board_root/tickets`(인라인은 `.project_manager/wiki`, board git 은
/// `.project_manager/board`).
pub struct Home {
    pub tmp: Tmp,
    pub root: PathBuf,
    pub board_root: PathBuf,
}

impl Home {
    /// 인라인 홈 — `wiki/tickets/<상태>`, `wiki/log`, `.local`, `local.conf`(`identity.user=<user>`).
    pub fn inline(tag: &str, user: Option<&str>) -> Home {
        Home::copied(tag, &format!("inline {user:?}"), "wiki", || Home::made_inline(tag, user))
    }

    /// 같은 꼴의 홈은 한 번 만들어 그 사본을 준다.
    fn copied(tag: &str, kind: &str, board: &str, build: impl FnOnce() -> Home) -> Home {
        let tmp = Tmp::new(tag);
        saved::named(kind.to_string()).copy(&tmp, || {
            let home = build();
            let root = home.tmp.0.clone();
            (home, root, ())
        });
        let root = tmp.0.join("proj");
        Home { board_root: root.join(".project_manager").join(board), root, tmp }
    }

    fn made_inline(tag: &str, user: Option<&str>) -> Home {
        let tmp = Tmp::new(tag);
        let root = tmp.0.join("proj");
        let pm = root.join(".project_manager");
        let board_root = pm.join("wiki");
        for status in STATUS_DIRS {
            std::fs::create_dir_all(board_root.join("tickets").join(status)).unwrap();
        }
        std::fs::create_dir_all(board_root.join("log")).unwrap();
        std::fs::create_dir_all(pm.join(".local")).unwrap();
        if let Some(user) = user {
            std::fs::write(pm.join("local.conf"), format!("identity.user={user}\n")).unwrap();
        }
        write_engine_pin(&root);
        start_home_git(&tmp, &root);
        Home { tmp, root, board_root }
    }

    /// 뿌리만 있는 홈 — `.project_manager/.local` 과 `local.conf`. 티켓 자리는 `.project_manager/board` 로 두고 시험이 만든다.
    pub fn empty(tag: &str, user: Option<&str>) -> Home {
        let tmp = Tmp::new(tag);
        let root = tmp.0.join("proj");
        let pm = root.join(".project_manager");
        std::fs::create_dir_all(pm.join(".local")).unwrap();
        if let Some(user) = user {
            std::fs::write(pm.join("local.conf"), format!("identity.user={user}\n")).unwrap();
        }
        write_engine_pin(&root);
        start_home_git(&tmp, &root);
        Home { tmp, board_root: pm.join("board"), root }
    }

    /// 홈 뿌리의 엔진 모양 값(`paths::home_at`) — 잠금 함수를 시험이 직접 잡을 때 쓴다.
    pub fn engine_home(&self) -> pm_core::home::Home {
        pm_infra::paths::home_at(&self.root, None, None).unwrap()
    }

    /// board git 홈 — 인라인 홈 위에 `.project_manager/board/tickets/<상태>` 와 `areas.md` 를 두고 bare 원격
    /// `<tmp>/remote.git` 으로 처음 커밋을 올린다(`remote` 가 참일 때). 원격이 없으면 로컬 저장소만 만든다.
    pub fn board_git(tag: &str, user: Option<&str>, remote: bool) -> Home {
        Home::copied(tag, &format!("board_git {user:?} {remote}"), "board", || Home::made_board_git(tag, user, remote))
    }

    fn made_board_git(tag: &str, user: Option<&str>, remote: bool) -> Home {
        let mut home = Home::inline(tag, user);
        let board = home.root.join(".project_manager").join("board");
        for status in STATUS_DIRS {
            std::fs::create_dir_all(board.join("tickets").join(status)).unwrap();
            if status != "draft" {
                std::fs::write(board.join("tickets").join(status).join(".gitkeep"), "").unwrap();
            }
        }
        std::fs::write(board.join("areas.md"), "# Area Registry\n").unwrap();
        home.board_root = board.clone();
        git(&home.tmp, &board, &["init", "-q"]);
        git(&home.tmp, &board, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&home.tmp, &board, &["add", "-A"]);
        git(&home.tmp, &board, &["commit", "-qm", "board init"]);
        if remote {
            let bare = home.remote();
            bare_remote(&home.tmp, &bare);
            git(&home.tmp, &board, &["remote", "add", "origin", bare.to_str().unwrap()]);
            git(&home.tmp, &board, &["push", "-q", "-u", "origin", "main"]);
        }
        home
    }

    pub fn remote(&self) -> PathBuf {
        self.tmp.0.join("remote.git")
    }

    pub fn pm_dir(&self) -> PathBuf {
        self.root.join(".project_manager")
    }

    pub fn tickets(&self) -> PathBuf {
        self.board_root.join("tickets")
    }

    pub fn leases_file(&self) -> PathBuf {
        self.pm_dir().join(".local").join("worktree-leases.json")
    }

    /// `<상태>/<tid>-t.md` 에 머리말·본문을 쓰고 기록에 올린다(명령은 기록에 없는 티켓을 받지 않는다).
    pub fn put(&self, tid: &str, status: &str, fm: &Value, body: &str) -> PathBuf {
        let path = self.tickets().join(status).join(format!("{tid}-t.md"));
        dump(&path, fm, body);
        self.share(&path);
        path
    }

    /// PM 홈 저장소에 원격 `<tmp>/home-remote.git` 을 달고 지금 글을 모두 커밋해 올린다.
    pub fn with_home_remote(&self) -> PathBuf {
        let bare = self.tmp.0.join("home-remote.git");
        bare_remote(&self.tmp, &bare);
        self.git(&self.root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        self.git(&self.root, &["add", "-A"]);
        self.git(&self.root, &["commit", "-q", "--allow-empty", "-m", "fixture"]);
        self.git(&self.root, &["push", "-q", "-u", "origin", "main"]);
        bare
    }

    /// 티켓 저장소에 이 파일을 커밋하고, 올릴 곳이 있으면 올린다.
    pub fn share(&self, path: &Path) {
        let root = if self.board_root.join(".git").exists() { &self.board_root } else { &self.root };
        self.git(root, &["add", "-A", "-f", "--", path.to_str().unwrap()]);
        if git_run(&self.tmp, root, &["diff", "--cached", "--quiet"]).code != 0 {
            self.git(root, &["commit", "-qm", "fixture"]);
        }
        if git_run(&self.tmp, root, &["rev-parse", "-q", "--verify", "@{u}"]).code == 0 {
            self.git(root, &["push", "-q"]);
        }
    }

    /// 그 상태 폴더의 `<tid>-*.md` 파일(하나여야 한다).
    pub fn find(&self, tid: &str, status: &str) -> Option<PathBuf> {
        let dir = self.tickets().join(status);
        let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default();
        found.retain(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(&format!("{tid}-")) && name.ends_with(".md")
        });
        assert!(found.len() <= 1, "{found:?}");
        found.pop()
    }

    pub fn at(&self, tid: &str, status: &str) -> PathBuf {
        self.find(tid, status).unwrap_or_else(|| panic!("{tid} 가 {status}/ 에 없다"))
    }

    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    pub fn pm(&self, args: &[&str]) -> Run {
        pm_in(&self.tmp, &self.root, &self.root, args, &[])
    }

    pub fn pm_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        pm_in(&self.tmp, &self.root, &self.root, args, env)
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        git(&self.tmp, cwd, args)
    }

    /// conftest `ensure_product_slot` — `work/<repo>_<number>` 에 커밋 하나인 git 과 task 가 그 폴더를 대여한 기록.
    pub fn product_slot(&self, repo: &str, number: u32, task: &str) -> PathBuf {
        let slot_rel = format!("work/{repo}_{number}");
        let path = self.root.join(&slot_rel);
        if !path.join(".git").exists() {
            std::fs::create_dir_all(&path).unwrap();
            git(&self.tmp, &path, &["init", "-q"]);
            git(&self.tmp, &path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            std::fs::write(path.join("README.md"), "fixture\n").unwrap();
            git(&self.tmp, &path, &["add", "-A"]);
            git(&self.tmp, &path, &["commit", "-qm", "product binding fixture"]);
        }
        self.add_lease(&slot_rel, repo, task, Some("leased"), Some("work"));
        path
    }

    /// 대여 기록에 task 이름과 행 하나를 더한다(같은 슬롯 행이 있으면 그대로).
    pub fn add_lease(&self, slot: &str, repo: &str, session: &str, state: Option<&str>, role: Option<&str>) {
        let file = self.leases_file();
        let mut data = if file.exists() { std::fs::read_to_string(&file).unwrap() } else { String::new() };
        if data.is_empty() {
            data = "{\"leases\": [], \"tasks\": []}".into();
        }
        let mut rows = json_rows(&data, "leases");
        let mut tasks = json_rows(&data, "tasks");
        let task_row = format!("{{\"name\": \"{session}\"}}");
        if !tasks.contains(&task_row) {
            tasks.push(task_row);
        }
        if !rows.iter().any(|row| row.contains(&format!("\"slot\": \"{slot}\""))) {
            let mut row = format!("{{\"slot\": \"{slot}\", \"repo\": \"{repo}\", \"session\": \"{session}\"");
            if let Some(state) = state {
                row.push_str(&format!(", \"state\": \"{state}\""));
            }
            if let Some(role) = role {
                row.push_str(&format!(", \"role\": \"{role}\""));
            }
            row.push('}');
            rows.push(row);
        }
        std::fs::write(&file, format!("{{\"leases\": [{}], \"tasks\": [{}]}}", rows.join(", "), tasks.join(", "))).unwrap();
    }

    /// 대여 기록 전체를 그대로 쓴다.
    pub fn write_leases(&self, json: &str) {
        std::fs::create_dir_all(self.leases_file().parent().unwrap()).unwrap();
        std::fs::write(self.leases_file(), json).unwrap();
    }

    /// 묶음 기록 `tickets/clusters/<id>.md` 의 머리말.
    pub fn cluster(&self, id: &str) -> Option<Value> {
        let path = self.tickets().join("clusters").join(format!("{id}.md"));
        path.exists().then(|| load(&path).0)
    }

    /// 묶음 기록의 `status` 를 바꾼다(종결 엔진의 진행 기록과 같은 쓰기 — 키 순서는 그대로).
    pub fn set_cluster_status(&self, id: &str, status: &str) {
        let path = self.tickets().join("clusters").join(format!("{id}.md"));
        let (mut fm, body) = load(&path);
        set(&mut fm, "status", s(status));
        dump(&path, &fm, &body);
    }

    pub fn board_md(&self) -> String {
        std::fs::read_to_string(self.pm_dir().join("wiki").join("board.md")).unwrap()
    }
}

/// 이 틀이 쓴 꼴(`{"leases": [..], "tasks": [..]}`, 행에 중첩 없음)의 배열 원소 글.
fn json_rows(data: &str, key: &str) -> Vec<String> {
    let marker = format!("\"{key}\": [");
    let Some(start) = data.find(&marker) else { return Vec::new() };
    let rest = &data[start + marker.len()..];
    let end = rest.find(']').unwrap();
    let inner = rest[..end].trim();
    if inner.is_empty() {
        return Vec::new();
    }
    inner.split("}, {").map(|part| format!("{{{}}}", part.trim_start_matches('{').trim_end_matches('}'))).collect()
}

/// 지금의 UTC 날짜 `YYYY-MM-DD`(일 수에서 달력 날짜로, Howard Hinnant 의 civil_from_days).
pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

// ── 사용자 홈·하네스 설정 폴더 격리 (R7-05) ──

/// 시험 자식의 사용자 홈 — 임시 뿌리 아래 이 이름의 폴더(없어도 된다. 제품이 쓰면 그때 생긴다).
pub const ISOLATED_USER_HOME: &str = "user-home";
/// 실제 하네스 실행 파일 이름(확장자 없는 꼴과 Windows 확장자 꼴로 찾는다).
pub const REAL_HARNESSES: [&str; 4] = ["claude", "codex", "opencode", "agy"];
const HARNESS_EXTENSIONS: [&str; 5] = ["", ".exe", ".cmd", ".bat", ".ps1"];

/// 이 프로세스 PATH 에서 실제 하네스(`claude`·`codex`·`opencode`)가 든 폴더를 뺀 목록.
pub fn harness_free_path() -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|dir| !holds_harness(dir)).collect()
}

/// 폴더에 실제 하네스 실행 파일이 있는가.
pub fn holds_harness(dir: &Path) -> bool {
    REAL_HARNESSES.iter().any(|name| HARNESS_EXTENSIONS.iter().any(|ext| dir.join(format!("{name}{ext}")).exists()))
}

/// 시험 설치 폴더 — 격리 사용자 홈 아래 이 OS 의 설치 폴더(Linux `.local/bin`, Windows `AppData\Local\project_manager\bin`). 격리
/// PATH 의 첫 폴더다.
pub fn isolated_install_dir(root: &Path) -> PathBuf {
    let home = root.join(ISOLATED_USER_HOME);
    if cfg!(windows) {
        home.join("AppData").join("Local").join("project_manager").join("bin")
    } else {
        home.join(".local").join("bin")
    }
}

/// 시험 설치본 경로(설치 폴더의 `pm`·`pm.exe`).
pub fn isolated_install(root: &Path) -> PathBuf {
    isolated_install_dir(root).join(pm_core::engine_pin::binary_name(pm_core::platform::Os::CURRENT))
}

/// 시험 설치본 자리에 이 시험이 띄우는 `pm` 의 hard link 를 둔다(같은 `target` 볼륨, 복사하지 않는다). git 훅과 `pm update` 의 완료
/// 단계가 이 자리를 띄운다.
pub fn link_isolated_install(root: &Path) {
    let install = isolated_install(root);
    std::fs::create_dir_all(install.parent().unwrap()).unwrap();
    std::fs::hard_link(env!("CARGO_BIN_EXE_pm"), &install).unwrap();
}

/// 시험이 띄우는 `pm`(설치본이 아닌 파일)의 `pm update` 가 설치본을 판정해 내는 줄 — 시험 설치본은 같은 판이라 그대로다.
pub fn kept_install_line(root: &Path) -> String {
    format!("  설치본: {} (그대로, 같은 판)\n", isolated_install(root).display())
}

/// `kept_install_line` 의 `--dry-run` 꼴.
pub fn dry_kept_install_line(root: &Path) -> String {
    format!("[dry-run] 설치본: {} (그대로, 같은 판)\n", isolated_install(root).display())
}

/// 시험 자식 PATH — 시험 설치 폴더 뒤에 실제 하네스가 든 폴더를 뺀 PATH.
pub fn isolated_path(root: &Path) -> std::ffi::OsString {
    std::env::join_paths(std::iter::once(isolated_install_dir(root)).chain(harness_free_path())).unwrap()
}

/// 시험 자식 환경에서 덮는 값 — 사용자 홈과 하네스 설정 폴더 변수는 `<root>/user-home` 아래, PATH 는 시험 설치 폴더 뒤에 실제 하네스가
/// 든 폴더를 뺀 것.
/// 제품의 사용자 홈 풀이(Unix `HOME`, Windows `USERPROFILE`)와 하네스 설정 폴더 기본값(`~/.codex`·`~/.claude`·`~/.config/opencode`)이 모두
/// 이 폴더를 가리킨다. Windows 에서 `pm`·git 이 뜨는 데 필요한 변수(`SystemRoot`·`PATHEXT`·`TEMP` 등)는 건드리지 않는다.
pub fn isolated_user_env(root: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    let home = root.join(ISOLATED_USER_HOME);
    let under = |parts: &[&str]| parts.iter().fold(home.clone(), |path, part| path.join(part)).into_os_string();
    vec![
        ("HOME", home.clone().into_os_string()),
        ("USERPROFILE", home.clone().into_os_string()),
        ("XDG_CONFIG_HOME", under(&[".config"])),
        ("XDG_DATA_HOME", under(&[".local", "share"])),
        ("APPDATA", under(&["AppData", "Roaming"])),
        ("LOCALAPPDATA", under(&["AppData", "Local"])),
        ("CODEX_HOME", under(&[".codex"])),
        ("CLAUDE_CONFIG_DIR", under(&[".claude"])),
        ("OPENCODE_CONFIG_DIR", under(&[".config", "opencode"])),
        ("PATH", isolated_path(root)),
    ]
}

/// 명령의 자식 환경을 `isolated_user_env(root)` 로 덮는다.
pub fn isolate_user(cmd: &mut Command, root: &Path) {
    for (name, value) in isolated_user_env(root) {
        cmd.env(name, value);
    }
}

/// 실행 파일 `pm` 명령 — 사용자 홈·하네스 설정 폴더·PATH 를 `root` 아래로 격리한다(그 밖 환경은 부르는 틀이 정한다).
pub fn pm_command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pm"));
    isolate_user(&mut cmd, root);
    cmd
}

/// 검사 훅이 `pm bootstrap` 앞에 남기는 등록 기록. 하네스를 띄우지 않는 시험이 쓴다.
pub fn pm_claim(task: &str, session: &str) -> pm_infra::session_store::SessionClaim {
    pm_infra::session_store::SessionClaim {
        task: task.into(),
        name: "pm".into(),
        harness: "claude".into(),
        session: session.into(),
        permission: None,
        hook_home: String::new(),
    }
}

/// `pm bootstrap` 이 보는 출하 훅 설정을 둔다(있으면 그대로).
pub fn ship_settings(root: &Path) {
    let settings = root.join(".claude").join("settings.json");
    if !settings.exists() {
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/claude_code/.claude/settings.json");
        std::fs::copy(shipped, settings).unwrap();
    }
}

/// 홈에 PM 의 등록 기록과 출하 훅 설정을 둔다.
pub fn record_pm_claim(root: &Path, task: &str, session: &str) {
    ship_settings(root);
    let home = pm_infra::paths::home_at(root, None, None).unwrap();
    pm_infra::session_store::record_claim(&home, &pm_claim(task, session)).unwrap();
}

/// 대여 기록 `sessions` 의 열린 `pm` 행 하나(JSON 글).
pub fn pm_row(id: u64, task: &str, session: &str) -> String {
    use pm_core::worktree_records::{OpenedBy, SessionRow};
    let row = SessionRow { id, session: session.into(), ..SessionRow::new(task, "pm", "claude", OpenedBy::User, "t".into()) };
    pm_pycompat::pyjson::dumps(&row.to_row(), pm_pycompat::pyjson::JsonLayout::OneLine)
}

/// (task, 연 하네스 세션) 들의 대여 기록 칸 둘(`"tasks": […], "sessions": […]`, 바깥 괄호 없음).
pub fn open_tasks(tasks: &[(&str, &str)]) -> String {
    let names: Vec<String> = tasks.iter().map(|(task, _)| format!(r#"{{"name": {}}}"#, pm_pycompat::pyjson::dumps_str(task))).collect();
    let rows: Vec<String> = tasks.iter().zip(1..).map(|((task, session), id)| pm_row(id, task, session)).collect();
    format!(r#""tasks": [{}], "sessions": [{}]"#, names.join(", "), rows.join(", "))
}

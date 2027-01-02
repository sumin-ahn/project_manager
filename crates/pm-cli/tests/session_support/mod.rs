//! 세션 시험의 바탕 — 임시 PM 홈, board git, 코드 저장소와 슬롯, 출하 훅 설정, 묶음 하나와 티켓 둘, 가짜 하네스.
//!
//! 세션의 턴은 시험이 `shell` 과 `edit` 으로 차례대로 돌린다. 도구 하나는 실제 하네스처럼 훅, 도구의 차례다. 세션이 어느 하네스의 것인지는 하네스마다 다른 번호의 꼴로 안다. 뒤에서 도는
//! 모델이 없어 결과가 시간에 기대지 않는다.
#![allow(dead_code)]

use crate::common::saved::Stage;
use crate::common::{hermetic, isolated_path, Run, Tmp};
use crate::fake_harness::{fake_harness_exe, install};
use crate::slot_home::{Layout, SlotHome, LEASES};
use pm_core::session_rules::join_command;
use pm_core::worktree_records::{OpenedBy, SessionRow};
use pm_infra::pool_store::{read_records, Records};
use pm_infra::session_harness::session_title;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const TASK: &str = "main";
pub const CLUSTER: &str = "C-coupon";
pub const SLOT: &str = "work/shop_1";
pub const BRANCH: &str = "task/coupon";
/// 시험이 연 PM 의 하네스 세션 번호.
pub const PM_SESSION: &str = "99990000-0000-4000-8000-000000000001";
const LOCAL_CONF: &str = ".project_manager/local.conf";
const HOME_IGNORE: &str = ".project_manager/.local/\nwork/\n.repos/\n.project_manager/board/\n";
const CONF: &str = "delegate.developer.harness=claude\ndelegate.developer.model=sonnet\ndelegate.developer.reasoning=high\n\
delegate.developer.hard.harness=claude\ndelegate.developer.hard.model=opus\ndelegate.developer.hard.reasoning=high\n\
delegate.code-reviewer.harness=claude\ndelegate.code-reviewer.model=fable\n\
delegate.architect.harness=claude\ndelegate.architect.model=opus\ndelegate.researcher.harness=claude\ndelegate.researcher.model=sonnet\n";
/// 시험이 연 Codex, OpenCode, agy PM 의 번호.
pub const CODEX_PM: &str = "019c0de0-9999-7000-8000-000000000001";
pub const OPENCODE_PM: &str = "ses_pm0000000000000000000001";
pub const AGY_PM: &str = "a9100000-9999-4000-8000-000000000001";
/// 인계 뒤에 여는 둘째 PM 의 번호. 하네스의 차례는 `harness_at` 이다.
const NEXT_PMS: [&str; 4] = ["99990000-0000-4000-8000-000000000002", "019c0de0-9999-7000-8000-000000000002", "ses_pm0000000000000000000002", "a9100000-9999-4000-8000-000000000002"];
/// 시험이 연 agy 역할 세션과 agy 서브에이전트의 번호.
pub const AGY_ROLE: &str = "a9100000-bbbb-4000-8000-000000000001";
pub const AGY_CHILD: &str = "a9100000-cccc-4000-8000-000000000001";

/// 하네스 세션 번호의 꼴로 안 하네스와 도구 명령의 환경에 두는 변수.
pub fn harness_of(session: &str) -> (&'static str, &'static str) {
    match session {
        id if id.starts_with("019c0de0-") => ("codex", "CODEX_THREAD_ID"),
        id if id.starts_with("a9100000-") => ("agy", "ANTIGRAVITY_ROOT_CONVERSATION_ID"),
        id if id.starts_with("ses_") => ("opencode", "OPENCODE_SESSION_ID"),
        _ => ("claude", "CLAUDE_CODE_SESSION_ID"),
    }
}

/// 하네스마다의 준비를 두는 자리.
pub fn harness_at(harness: &str) -> usize {
    crate::common::REAL_HARNESSES.iter().position(|name| *name == harness).unwrap()
}

/// 하네스 하나로 모든 역할을 돌리는 설정.
fn conf_of(harness: &str) -> String {
    let [normal, hard, review] = match harness {
        "codex" => ["gpt-5.5", "gpt-5.5-hard", "gpt-5.5-review"],
        "opencode" => ["ollama/glm", "ollama/glm-hard", "ollama/glm-review"],
        "agy" => ["gemini-a", "gemini-a-hard", "gemini-a-review"],
        _ => return CONF.to_string(),
    };
    // agy 는 추론 값을 받지 않는다.
    let conf: String = CONF.split_inclusive('\n').filter(|line| harness != "agy" || !line.contains(".reasoning=")).collect();
    conf.replace("=claude\n", &format!("={harness}\n")).replace("=sonnet\n", &format!("={normal}\n")).replace("=opus\n", &format!("={hard}\n")).replace("=fable\n", &format!("={review}\n"))
}

/// 구현 양식의 배운 점 자리표시.
pub const LESSON_BLANK: &str = "<모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">";
/// 언제나 통과하는 검증 명령.
pub const PASSING_VERIFY: &str = "git --version";
/// 훅과 명령이 끝나기를 기다리는 상한. 넘으면 시험 실패다.
const LIMIT: Duration = Duration::from_secs(30);

pub struct SessionLab {
    pub slots: SlotHome,
    pub home: PathBuf,
    pub bin: PathBuf,
    /// 가짜 하네스의 상태 폴더.
    pub state: PathBuf,
    /// 훅 입력의 권한 방식.
    pub permission: &'static str,
    /// 이 홈에서 띄우는 명령에 더하는 환경 변수.
    pub env: Vec<(&'static str, PathBuf)>,
    /// 시험이 연 PM 의 번호.
    pub pm_session: &'static str,
    /// 지켜보는 프로세스의 잠금. 시험이 쥐고 있으면 `pm` 이 그 프로세스를 띄우지 않아 결과가 시간에 기대지 않는다.
    watch_locks: Vec<HeldFile>,
    /// 전체 시험을 돌리는 프로세스의 잠금. 같은 까닭으로 쥐고 있다가 `watch_tests` 가 놓는다.
    tests_lock: Mutex<Option<HeldFile>>,
    /// 준비의 사본에 이미 등록돼 있던 agy 창의 편지함 잠금. 시험이 쥐고 있으면 명령이 배달 프로세스를 띄우지 않는다. Windows 에서는 하나를 띄우는 데에도
    /// PowerShell 이 들어 느리다. 등록(`join`, `bootstrap`)은 언제나 새로 띄우므로 여기서 막지 못한다.
    wait_locks: Mutex<Vec<HeldMailbox>>,
    /// 대화 번호마다의 agy 창. 그 대화의 명령을 처음 부를 때 연다.
    windows: Mutex<BTreeMap<String, AgyWindow>>,
}

/// 시험이 쥔 편지함. `mark` 는 쥘 때의 표식이다. 달라졌으면 그 뒤에 배달 프로세스가 떴다.
struct HeldMailbox {
    path: PathBuf,
    mark: Option<Vec<u8>>,
    _lock: HeldFile,
}

impl HeldMailbox {
    fn mark_of(path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path.with_extension("")).ok()
    }

    fn hold(path: PathBuf) -> HeldMailbox {
        HeldMailbox { mark: HeldMailbox::mark_of(&path), _lock: locked(&path), path }
    }
}

/// 사용자가 연 agy 창 노릇을 하는 것. 닫힌 창은 듣지 않고, 주소와 열쇠는 그 창이 남긴 환경으로 남는다.
struct AgyWindow {
    listener: Option<TcpListener>,
    address: String,
    key: String,
    /// 창이 지금 받는 열쇠. `change_key` 뒤에는 `key` 와 다르다.
    accepts: String,
}

impl AgyWindow {
    fn open() -> AgyWindow {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let key = format!("csrf-{}-{:08}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst));
        AgyWindow { address: listener.local_addr().unwrap().to_string(), listener: Some(listener), accepts: key.clone(), key }
    }
}

/// 잠금을 미리 쥐어 두는 등록 번호의 끝. 한 시험이 만드는 세션보다 많다.
const LOCKED_IDS: u64 = 12;

/// 도구 하나의 결과.
#[derive(Debug)]
pub struct ToolRun {
    /// 검사 훅이 막은 까닭.
    pub denied: Option<String>,
    /// `ctx` 훅이 모델에 붙인 글.
    pub context: String,
    pub run: Option<Run>,
}

impl ToolRun {
    /// 막히지 않고 종료 0 이어야 한다. 표준 출력을 돌려준다.
    pub fn ok(self) -> String {
        assert_eq!(self.denied, None);
        let run = self.run.expect("도구 실행");
        assert_eq!(run.code, 0, "{}{}", run.out, run.err);
        run.out
    }

    /// 막히지 않고 종료 `code` 여야 한다. 두 출력을 이어 돌려준다.
    pub fn exits(self, code: i32) -> String {
        assert_eq!(self.denied, None);
        let run = self.run.expect("도구 실행");
        assert_eq!(run.code, code, "{}{}", run.out, run.err);
        run.out + &run.err
    }

    pub fn denial(self) -> String {
        self.denied.unwrap_or_else(|| panic!("막히지 않았다: {:?}", self.run))
    }
}

/// `pm hook opencode` 한 번의 결과.
#[derive(Debug)]
pub struct HookRun(pub Run);

impl HookRun {
    /// 종료 `code` 여야 한다. 표준 출력에서 끝 줄바꿈 하나를 뗀 글이다.
    pub fn exits_with(self, code: i32) -> String {
        assert_eq!(self.0.code, code, "{}{}", self.0.out, self.0.err);
        self.0.out.trim_end_matches(['\r', '\n']).to_string()
    }
}

/// 가짜 `claude` 가 받은 띄우기나 이어 열기.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    /// `new`, `resume`(같은 번호), `copy`(새 번호의 복사본).
    pub how: String,
    pub session: String,
    pub from: String,
    pub args: Vec<String>,
}

impl Launched {
    /// 옵션 하나의 값.
    pub fn option(&self, name: &str) -> Option<&str> {
        self.args.iter().position(|arg| arg == name).and_then(|at| self.args.get(at + 1)).map(String::as_str)
    }

    pub fn line(&self) -> &str {
        self.args.last().map(String::as_str).unwrap_or_default()
    }
}

/// agy 의 `pre-invocation` 의 답 — 모델에 넣은 글과 턴을 멈춘 글.
#[derive(Debug, Default, PartialEq)]
pub struct Said {
    pub model: String,
    pub stopped: Option<String>,
}

/// 기다리는 훅 프로세스 하나. 버려질 때 끊고 거둔다.
pub struct Waiting {
    child: Child,
}

impl Waiting {
    /// 끝났으면 (종료 코드, 표준 오류).
    pub fn ended(&mut self) -> Option<(i32, String)> {
        let status = self.child.try_wait().unwrap()?;
        let mut text = String::new();
        std::io::Read::read_to_string(self.child.stderr.as_mut().unwrap(), &mut text).unwrap();
        Some((status.code().unwrap_or(-1), text))
    }

    /// 하네스가 사라진 것처럼 표준 오류를 읽는 쪽을 닫는다.
    pub fn close_stderr(&mut self) {
        self.child.stderr = None;
    }

    /// 끝날 때까지 기다린 종료 코드. 표준 오류를 닫은 뒤에 쓴다.
    pub fn end_code(mut self) -> i32 {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().unwrap_or(-1);
            }
            assert!(started.elapsed() < LIMIT, "기다리는 훅이 끝나지 않는다");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 끝날 때까지 기다린다.
    pub fn end(mut self) -> (i32, String) {
        let started = Instant::now();
        loop {
            if let Some(ended) = self.ended() {
                return ended;
            }
            assert!(started.elapsed() < LIMIT, "기다리는 훅이 끝나지 않는다");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const TESTS_LOCK: &str = ".project_manager/.local/slot-locks/shop_1.tests.lock";

fn locked(path: &Path) -> HeldFile {
    write(path, "");
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.lock().unwrap();
    HeldFile(file)
}

/// 시험이 쥔 잠금. 닫기만 하면 그 순간 다른 시험이 띄우던 자식이 파일을 함께 쥐고 있어 잠깐 잠긴 채로 보인다. 먼저 푼다.
struct HeldFile(std::fs::File);

impl Drop for HeldFile {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// 저장소 `shop` 의 등록에 적는 주소. 등록은 board 에 커밋되어 사본에서 고칠 수 없으므로 임시 폴더의 경로를 적지 않는다. 자리는 시험 폴더의 git 설정이 정한다.
const SHOP_REMOTE: &str = "https://lab.invalid/shop-remote";

/// git 설정 파일 `config` 를 읽는 git 이 `https://lab.invalid/<이름>` 을 시험 폴더의 `<이름>` 으로 읽게 한다.
fn name_remotes(tmp: &Tmp, config: &Path) {
    let mut file = std::fs::OpenOptions::new().append(true).open(config).unwrap();
    write!(file, "[url \"{}/\"]\n\tinsteadOf = https://lab.invalid/\n", tmp.0.display().to_string().replace('\\', "/")).unwrap();
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// 공개 제품 뿌리의 파일.
pub fn shipped(rel: &str) -> String {
    let path = rel.split('/').fold(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), |path, part| path.join(part));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// 명령 글을 낱말로 가른다. 작은따옴표와 큰따옴표만 안다.
pub fn shell_words(command: &str) -> Vec<String> {
    let (mut words, mut word, mut quote, mut open) = (Vec::new(), String::new(), None, false);
    for character in command.chars() {
        match quote {
            Some(mark) if character == mark => quote = None,
            Some(_) => word.push(character),
            None if character == '\'' || character == '"' => (quote, open) = (Some(character), true),
            None if character.is_whitespace() => {
                if open {
                    words.push(std::mem::take(&mut word));
                    open = false;
                }
            }
            None => {
                word.push(character);
                open = true;
            }
        }
    }
    if open {
        words.push(word);
    }
    words
}

pub fn object(pairs: &[(&str, JValue)]) -> JValue {
    JValue::Obj(pairs.iter().map(|(key, value)| (key.to_string(), value.clone())).collect())
}

pub fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

/// 떠 있는 지켜보는 프로세스와 전체 시험의 프로세스를 끝낸 뒤에 폴더를 지우게 한다.
impl Drop for SessionLab {
    fn drop(&mut self) {
        // 도는 가짜 Codex 의 턴을 끝낸다.
        let _ = std::fs::write(self.state.join("turn-all.end"), "");
        if let Err(problem) = self.end_watchers() {
            let text = format!("{}: {problem}", self.home.display());
            // 이미 실패한 시험에서 다시 panic 하면 시험 프로세스가 통째로 끝난다.
            if std::thread::panicking() {
                eprintln!("{text}");
            } else {
                panic!("{text}");
            }
        }
    }
}

/// 잠금 `path` 를 쥔다. 다른 쪽이 `LIMIT` 안에 놓지 않으면 까닭이다.
fn hold(path: &Path) -> Result<HeldFile, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(failed)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(HeldFile(file)),
            Err(std::fs::TryLockError::Error(error)) => return Err(failed(error)),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() >= LIMIT => return Err(format!("{} 를 쥔 프로세스가 {}초 안에 끝나지 않았다", path.display(), LIMIT.as_secs())),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

impl SessionLab {
    pub fn new(tag: &str) -> SessionLab {
        SessionLab::of("claude", tag)
    }

    /// PM 과 역할 세션이 모두 `harness` 인 홈.
    pub fn of(harness: &str, tag: &str) -> SessionLab {
        static STAGE: Stage<()> = Stage::new();
        let lab = SessionLab::staged(&STAGE, harness, tag, || (SessionLab::built(tag), ())).0;
        // 여기까지는 하네스마다 이 PC 의 설정만 다르다.
        write(&lab.home.join(LOCAL_CONF), &conf_of(harness));
        lab
    }

    /// PM 까지 연 홈.
    pub fn opened(harness: &str, tag: &str) -> SessionLab {
        static STAGES: [Stage<()>; 4] = [const { Stage::new() }; 4];
        SessionLab::staged(&STAGES[harness_at(harness)], harness, tag, || {
            let lab = SessionLab::of(harness, tag);
            lab.open_pm();
            (lab, ())
        })
        .0
    }

    /// 묶음의 티켓이 T-0001 하나이고 PM 까지 연 홈.
    pub fn one_ticket(harness: &str, tag: &str) -> SessionLab {
        static STAGES: [Stage<()>; 4] = [const { Stage::new() }; 4];
        SessionLab::staged(&STAGES[harness_at(harness)], harness, tag, || {
            let lab = SessionLab::of(harness, tag);
            lab.cluster(&["T-0001"]);
            lab.commit_board("티켓 하나");
            lab.open_pm();
            (lab, ())
        })
        .0
    }

    /// PM 을 연 홈에서 `developer` 가 T-0001 을 맡아 등록했다. 그 세션의 번호도 준다.
    pub fn developing(harness: &str, tag: &str) -> (SessionLab, String) {
        static STAGES: [Stage<String>; 4] = [const { Stage::new() }; 4];
        SessionLab::staged(&STAGES[harness_at(harness)], harness, tag, || {
            let lab = SessionLab::opened(harness, tag);
            let developer = lab.assigned("developer", "T-0001");
            (lab, developer)
        })
    }

    /// 티켓 하나짜리 묶음의 구현을 내어 리뷰를 맡길 수 있는 홈과 Developer.
    pub fn submitted(tag: &str) -> (SessionLab, String) {
        static STAGE: Stage<String> = Stage::new();
        SessionLab::staged(&STAGE, "claude", tag, || {
            let lab = SessionLab::one_ticket("claude", tag);
            let developer = lab.assigned("developer", "T-0001");
            lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
            lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
            lab.shell(&developer, "pm session submit").ok();
            (lab, developer)
        })
    }

    /// `build` 가 끌고 간 자리에서 시작하는 홈. `build` 는 시험 프로세스에서 한 번만 돌고 시험마다 그 사본을 받는다. 도는 프로세스, 바꾼 권한 방식과 환경 변수는
    /// 사본에 들지 않는다.
    pub fn staged<T: Clone>(stage: &Stage<T>, harness: &str, tag: &str, build: impl FnOnce() -> (SessionLab, T)) -> (SessionLab, T) {
        let tmp = Tmp::new(tag);
        let value = stage.copy(&tmp, || {
            let (lab, value) = build();
            let root = lab.slots.tmp.0.clone();
            (lab, root, value)
        });
        let home = tmp.0.join("home");
        let lab = SessionLab::at(harness, SlotHome { tmp, home, layout: Layout::B });
        // 사본은 새 파일이라 git 이 고친 것으로 본다. 그대로면 `git sparse-checkout` 이 고친 파일이라며 지우지 않고 둔다.
        for slot in std::fs::read_dir(lab.home.join("work")).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.join(".git").exists()) {
            lab.slots.git(&slot, &["update-index", "-q", "--refresh"]);
        }
        (lab, value)
    }

    /// 만들어진 홈의 잠금을 쥔다.
    fn at(harness: &str, slots: SlotHome) -> SessionLab {
        let home = slots.home.clone();
        let (bin, state) = (slots.tmp.0.join("fake-bin"), slots.tmp.0.join("fake-state"));
        let watch_locks = (1..=LOCKED_IDS).map(|id| locked(&SessionLab::watch_lock(&home, id))).collect();
        let tests_lock = Mutex::new(Some(locked(&home.join(TESTS_LOCK))));
        let pm_session = match harness {
            "codex" => CODEX_PM,
            "opencode" => OPENCODE_PM,
            "agy" => AGY_PM,
            _ => PM_SESSION,
        };
        let lab = SessionLab { slots, home, bin, state, permission: "auto", env: Vec::new(), pm_session, watch_locks, tests_lock, wait_locks: Mutex::default(), windows: Mutex::default() };
        let records = lab.records();
        // `pm` 이 띄운 세션의 것을 쥐면 기다리는 쪽이 있는 것으로 보인다.
        let windows = records.sessions.iter().filter(|row| row.opened_by == OpenedBy::User && row.harness == "agy");
        *lab.wait_locks.lock().unwrap() = windows.map(|row| HeldMailbox::hold(SessionLab::wait_lock(&lab.home, row.id))).collect();
        lab
    }

    fn built(tag: &str) -> SessionLab {
        let slots = SlotHome::new(tag, Layout::B);
        name_remotes(&slots.tmp, &slots.tmp.gitconfig());
        let home = slots.home.clone();
        write(&home.join(".gitignore"), HOME_IGNORE);
        // 홈 표지. 없으면 `pm` 과 훅이 위 폴더로 올라가 이 저장소를 담은 다른 홈을 잡는다.
        write(&home.join(".project_manager/install.json"), "{}");
        write(&home.join(".claude/settings.json"), &shipped("templates/claude_code/.claude/settings.json"));
        write(&home.join(LOCAL_CONF), &conf_of("claude"));
        write(&home.join(".project_manager/wiki/log/current.md"), "# 로그\n");
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", "home"]] {
            slots.git(&home, args);
        }
        install(&slots.tmp.0.join("fake-bin"), &slots.tmp.0.join("fake-state"), fake_harness_exe());
        write(&slots.tmp.0.join("fake-state/session-mode"), "");
        let lab = SessionLab::at("claude", slots);
        lab.slots.code_remote("shop-remote");
        lab.slots.ok(&["config", "repo", "add", "shop", "--git", SHOP_REMOTE]);
        // 실제 하네스의 시험(`live.rs`)에는 시험 폴더의 git 설정을 읽지 않는 자식이 있다.
        name_remotes(&lab.slots.tmp, &lab.slots.bare("shop").join("config"));
        lab.slots.task(TASK);
        lab.pm(None, &["config", "verify", "shop", &format!("command: {PASSING_VERIFY}")]).ok();
        lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
        lab.pm(None, &["config", "alloc", "shop", "--task", TASK]).ok();
        lab.pm(None, &["config", "task", "branch", TASK, "shop_1", BRANCH, "--from", "main"]).ok();
        lab.ticket("T-0001", "normal", "n/a");
        lab.ticket("T-0002", "normal", "n/a");
        lab.cluster(&["T-0001", "T-0002"]);
        lab.commit_board("tickets");
        lab
    }

    fn watch_lock(home: &Path, id: u64) -> PathBuf {
        home.join(format!(".project_manager/.local/sessions/{id}.watch.lock"))
    }

    fn wait_lock(home: &Path, id: u64) -> PathBuf {
        home.join(format!(".project_manager/.local/sessions/{id}.wait.lock"))
    }

    /// 띄우게 한 프로세스가 모두 끝나기를 기다린다. 그 프로세스는 기록에서 세션이 사라진 것을 다음 확인에서 보고 끝난다. 기록은 엔진의 잠금 안에서
    /// 지운다. 그러지 않으면 기록을 고치던 프로세스가 지운 것을 되살린다. 끝에는 띄우게 하기 전처럼 잠금을 모두 쥐어, 늦게 뜬 프로세스도 하는 일 없이 끝난다.
    fn end_watchers(&mut self) -> Result<(), String> {
        let tests_lock = self.tests_lock.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        let windows = !self.windows.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty();
        let held = std::mem::take(self.wait_locks.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let late = held.iter().find(|held| HeldMailbox::mark_of(&held.path) != held.mark).map(|held| held.path.display().to_string());
        drop(held);
        if !self.watch_locks.is_empty() && tests_lock.is_some() && !windows {
            return Ok(());
        }
        // 글을 넣다가 멈춰 둔 배달 프로세스를 놓아준다.
        let _ = std::fs::remove_file(self.state.join("hold-send"));
        let records = hold(&self.home.join(".project_manager/.local/worktree-leases.lock"))?;
        match std::fs::remove_file(self.home.join(LEASES)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(format!("{LEASES}: {error}")),
            _ => drop(records),
        }
        if tests_lock.is_none() {
            *tests_lock = Some(hold(&self.home.join(TESTS_LOCK))?);
        }
        if self.watch_locks.is_empty() {
            self.watch_locks = (1..=LOCKED_IDS).map(|id| hold(&SessionLab::watch_lock(&self.home, id))).collect::<Result<_, _>>()?;
        }
        if windows {
            // 배달 프로세스가 기록에서 세션이 사라진 것을 보고 끝나기를 기다린다.
            for id in 1..=LOCKED_IDS {
                hold(&SessionLab::wait_lock(&self.home, id))?;
            }
        }
        match late {
            Some(path) => Err(format!("{path} 를 시험이 쥔 동안 배달 프로세스가 떴다. 다시 등록하는 시험은 먼저 allow_deliveries 를 부른다")),
            None => Ok(()),
        }
    }

    /// 진짜 지켜보는 프로세스가 뜨게 한다.
    pub fn allow_watchers(&mut self) {
        self.watch_locks.clear();
    }

    /// 사본에 등록돼 있던 agy 창에도 진짜 배달 프로세스가 뜨게 한다. 그 창에 메시지가 들어가거나 그 세션이 다시 등록하는 시험이 부른다.
    pub fn allow_deliveries(&self) {
        self.wait_locks.lock().unwrap().clear();
    }

    /// 진짜 전체 시험의 프로세스가 뜨게 한다.
    pub fn allow_tests(&self) {
        *self.tests_lock.lock().unwrap() = None;
    }

    /// `pm session watch-tests` 를 끝까지 돌린다. 그동안만 잠금을 놓는다.
    pub fn watch_tests(&self) -> ToolRun {
        self.allow_tests();
        let run = self.pm(None, &["session", "watch-tests", SLOT]);
        *self.tests_lock.lock().unwrap() = Some(locked(&self.home.join(TESTS_LOCK)));
        run
    }

    pub fn board(&self) -> PathBuf {
        self.slots.board()
    }

    pub fn slot(&self) -> PathBuf {
        self.slots.slot(SLOT)
    }

    /// 잡은 티켓 하나. `tier` 가 빈 글이면 그 칸이 없다.
    pub fn ticket(&self, id: &str, tier: &str, design: &str) {
        let tier = if tier.is_empty() { String::new() } else { format!("tier: {tier}\n") };
        write(
            &self.board().join("tickets/claimed").join(format!("{id}-x.md")),
            &format!(
                "---\nid: {id}\ntitle: 쿠폰 칸 {id}\nstatus: claimed\ncreated: '2026-12-01'\ncreated_by: t@t/{TASK}\nclaimed_by: t@t/{TASK}\nclaimed_at: '2026-12-01T00:00:00+00:00'\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: [a/x.txt]\ncluster: {CLUSTER}\ndesign: {design}\n{tier}tags: []\n---\n\n# {id} — 쿠폰 칸\n\n## 목표\n쿠폰 칸을 더한다.\n\n## 인터페이스\n- 칸 하나\n\n## 결정\n- 빈 칸은 거절한다\n\n## 완료 조건 (Definition of Done)\n- [ ] 구현\n\n## 참고\n- 없음\n"
            ),
        );
    }

    pub fn cluster(&self, members: &[&str]) {
        let members: String = members.iter().map(|member| format!("- {member}\n")).collect();
        write(
            &self.board().join("tickets/clusters").join(format!("{CLUSTER}.md")),
            &format!("---\nid: {CLUSTER}\ntickets:\n{members}base_branch: main\nbranch: {BRANCH}\nstatus: open\n---\n"),
        );
    }

    /// 묶음이 없는 초안 T-0001 하나만 남긴다.
    pub fn leave_one_draft(&self) {
        let claimed = self.board().join("tickets/claimed");
        let draft = std::fs::read_to_string(claimed.join("T-0001-x.md")).unwrap();
        let draft: String = draft
            .lines()
            .filter(|line| !line.starts_with("cluster:"))
            .map(|line| match line.split(':').next() {
                Some("status") => "status: draft\n".to_string(),
                Some("claimed_by" | "claimed_at") => format!("{}: null\n", line.split(':').next().unwrap()),
                _ => format!("{line}\n"),
            })
            .collect();
        write(&self.board().join("tickets/draft/T-0001-x.md"), &draft);
        for path in [claimed.join("T-0001-x.md"), claimed.join("T-0002-x.md"), self.board().join(format!("tickets/clusters/{CLUSTER}.md"))] {
            std::fs::remove_file(path).unwrap();
        }
        self.commit_board("비운 board");
    }

    /// `pm` 이 슬롯의 저장소에서 부르는 git 의 훅. 파일의 자리를 돌려준다.
    pub fn git_hook(&self, name: &str, script: &str) -> PathBuf {
        let config = self.home.join(".repos/shop.git/config").display().to_string();
        let hooks = self.slots.git(&self.home, &["config", "--file", &config, "--get", "core.hooksPath"]);
        let path = PathBuf::from(hooks.trim()).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::common::fake_exec::write_executable(&path, format!("#!/bin/sh\n{script}"));
        path
    }

    /// 저장소 `shop` 의 모듈 문서를 PM 홈에 커밋한다. `test` 가 빈 글이면 시험이 없는 모듈이다. 홈 기준 경로를 돌려준다.
    pub fn module(&self, name: &str, covers: &[&str], needs: &[&str], test: &str) -> String {
        let test = if test.is_empty() { String::new() } else { format!("test: {test}\n") };
        self.doc(name, &format!("title: {name} 모듈\ntype: module\nrepo: shop\ncovers: [{}]\nneeds: [{}]\n{test}", covers.join(", "), needs.join(", ")), &format!("# {name}\n\n{name} 모듈의 본문이다.\n"))
    }

    /// domain 문서 하나를 PM 홈에 커밋한다.
    pub fn doc(&self, name: &str, front: &str, body: &str) -> String {
        let rel = format!(".project_manager/wiki/domain/{name}.md");
        write(&self.home.join(&rel), &format!("---\n{front}---\n{body}"));
        self.slots.git(&self.home, &["add", &rel]);
        self.slots.git(&self.home, &["commit", "-q", "-m", &format!("문서 {name}"), "--", &rel]);
        rel
    }

    /// 리뷰를 판정과 대조로 두 번 낸다. (첫 출력, 둘째 출력)이다.
    pub fn submit_review(&self, session: &str) -> (String, String) {
        let first = self.shell(session, "pm session submit").ok();
        self.compare_lessons(session);
        (first, self.shell(session, "pm session submit").ok())
    }

    /// 지금 리뷰의 라운드에 배운 점 대조를 모두 맞음으로 적는다.
    pub fn compare_lessons(&self, session: &str) {
        for work in self.records().by_session(session).unwrap().now_and_waiting().0 {
            let path = self.round(work.round.as_deref().unwrap());
            let answered = std::fs::read_to_string(&path).unwrap().replace("<맞음|틀림>, <까닭>", "맞음");
            assert_eq!(self.edit(session, &path, &answered).denied, None);
        }
    }

    /// 지금 board 를 커밋해 원격까지 올린다.
    pub fn commit_board(&self, message: &str) {
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", message], &["push", "-q"]] {
            self.slots.git(&self.board(), args);
        }
    }

    /// PM 홈에 원격을 달고 지금 브랜치를 올린다. 커밋하지 않은 것이 있으면 먼저 커밋한다.
    pub fn add_remote(&self) {
        let bare = self.home_remote();
        crate::common::bare_remote(&self.slots.tmp, &bare);
        for args in [&["add", "-A"][..], &["commit", "-q", "--allow-empty", "-m", "홈"], &["remote", "add", "origin", bare.to_str().unwrap()], &["push", "-q", "-u", "origin", "main"]] {
            self.slots.git(&self.home, args);
        }
    }

    /// 묶음을 바로 합칠 수 있게 main 을 보호 브랜치에서 빼고, main 을 든 작업 폴더를 둔다.
    pub fn open_integration(&self) {
        self.unprotect();
        let folder = self.slots.tmp.0.join("integration").display().to_string();
        self.slots.git(&self.slot(), &["worktree", "add", "-q", &folder, "main"]);
    }

    /// 저장소 `shop` 의 보호 브랜치를 `release` 하나로 적는다.
    pub fn unprotect(&self) {
        let path = self.slots.areas();
        let text = std::fs::read_to_string(&path).unwrap();
        let place = text.lines().find(|line| line.starts_with("| repo ")).unwrap().split('|').position(|cell| cell.trim() == "protected").unwrap();
        let row = text.lines().find(|line| line.starts_with("| shop ")).unwrap();
        let mut cells: Vec<&str> = row.split('|').collect();
        cells[place] = " release ";
        std::fs::write(&path, text.replace(row, &cells.join("|"))).unwrap();
        self.commit_board("protected");
        // 이 시험의 원격은 작업 폴더가 있는 저장소다.
        self.slots.git(&self.shop_remote(), &["config", "receive.denyCurrentBranch", "ignore"]);
    }

    /// 저장소 `shop` 의 원격이 있는 자리.
    pub fn shop_remote(&self) -> PathBuf {
        self.slots.tmp.0.join("shop-remote")
    }

    /// PM 홈의 원격(맨 저장소)이 있는 자리.
    pub fn home_remote(&self) -> PathBuf {
        self.slots.tmp.0.join("home-remote.git")
    }

    /// PM 홈 원격의 브랜치에 있는 글.
    pub fn remote_text(&self, rel: &str) -> String {
        self.slots.git(&self.home_remote(), &["show", &format!("main:{rel}")])
    }

    /// PM 홈의 파일.
    pub fn read(&self, rel: &str) -> String {
        let path = self.home.join(rel);
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{rel}: {error}"))
    }

    /// board 의 원격(맨 저장소).
    pub fn board_remote(&self) -> PathBuf {
        PathBuf::from(self.slots.git(&self.board(), &["remote", "get-url", "origin"]).trim())
    }

    /// 이 홈의 환경으로 띄울 명령. `session` 은 하네스가 도구 명령에 두는 번호다.
    pub fn command(&self, program: &str, session: Option<&str>) -> Command {
        let mut command = hermetic(program, &self.slots.tmp);
        let inherited = isolated_path(&self.slots.tmp.0);
        let path: Vec<PathBuf> = std::iter::once(self.bin.clone()).chain(std::env::split_paths(&inherited)).collect();
        command.env("PATH", std::env::join_paths(path).unwrap()).current_dir(&self.home).envs(self.env.iter().cloned());
        if let Some(session) = session {
            command.env(harness_of(session).1, session);
            if harness_of(session).0 == "agy" {
                command.envs(self.window_env(session));
            }
        }
        command
    }

    /// agy 가 대화 `session` 의 도구 명령에 주는 환경. 창이 없으면 연다.
    pub fn window_env(&self, session: &str) -> Vec<(&'static str, OsString)> {
        let mut windows = self.windows.lock().unwrap();
        if !windows.contains_key(session) {
            windows.insert(session.to_string(), AgyWindow::open());
            self.list_windows(&windows);
        }
        let window = &windows[session];
        let program = self.bin.join(if cfg!(windows) { "agy.cmd" } else { "agy" });
        vec![
            ("ANTIGRAVITY_ROOT_CONVERSATION_ID", session.into()),
            ("ANTIGRAVITY_CONVERSATION_ID", session.into()),
            ("ANTIGRAVITY_LS_ADDRESS", window.address.clone().into()),
            ("ANTIGRAVITY_CSRF_TOKEN", window.key.clone().into()),
            ("ANTIGRAVITY_AGENTAPI_EXE", program.into()),
        ]
    }

    /// 가짜 agy 가 보는 창 목록을 통째로 다시 쓴다.
    fn list_windows(&self, windows: &BTreeMap<String, AgyWindow>) {
        let rows: String = windows.iter().map(|(session, window)| format!("{}\t{}\t{session}\n", window.address, window.accepts)).collect();
        pm_infra::fs::write_atomic_shared(&self.state.join("agy-windows"), rows.as_bytes()).unwrap();
    }

    /// 사용자가 창을 닫는다. 그 창에서 뜬 명령의 환경은 닫힌 창을 가리킨다.
    pub fn close_window(&self, session: &str) {
        self.windows.lock().unwrap().get_mut(session).unwrap().listener = None;
    }

    /// 같은 대화를 새 창으로 연다. 주소와 열쇠가 새것이다.
    pub fn reopen_window(&self, session: &str) {
        let mut windows = self.windows.lock().unwrap();
        windows.insert(session.to_string(), AgyWindow::open());
        self.list_windows(&windows);
    }

    /// 창이 그 창에서 뜬 명령의 열쇠를 더는 받지 않게 한다.
    pub fn change_key(&self, session: &str) {
        let mut windows = self.windows.lock().unwrap();
        windows.get_mut(session).unwrap().accepts = "changed".into();
        self.list_windows(&windows);
    }

    /// 열린 agy 창이 받은 (대화 번호, 인자).
    pub fn sent(&self) -> Vec<(String, Vec<String>)> {
        let text = std::fs::read_to_string(self.state.join("sent")).unwrap_or_default();
        let row = |line: &str| {
            let (session, args) = line.split_once('\t').unwrap();
            let JValue::Arr(args) = loads(args).unwrap() else { panic!("{line}") };
            (session.to_string(), args.iter().map(|arg| arg.as_str().unwrap().to_string()).collect())
        };
        text.lines().map(row).collect()
    }

    /// 사용자가 연 세션에 하네스가 넣은 깨우는 줄들.
    pub fn woken(&self, session: &str) -> Vec<String> {
        if harness_of(session).0 == "agy" {
            return self.sent().into_iter().filter(|(to, _)| to == session).filter_map(|(_, args)| args.last().cloned()).collect();
        }
        self.launches().into_iter().filter(|launch| launch.session == session).map(|launch| launch.line().to_string()).collect()
    }

    /// 그 세션의 창에 메시지를 넣는 프로세스가 도는가.
    pub fn delivering(&self, session: &str) -> bool {
        let id = self.records().by_session(session).unwrap().id;
        pm_infra::session_wake::waiter_present(&self.engine_home(), id).unwrap()
    }

    /// `pm --home <홈> <args…>`. 훅을 거치지 않는다.
    pub fn pm(&self, session: Option<&str>, args: &[&str]) -> ToolRun {
        ToolRun { denied: None, context: String::new(), run: Some(self.run_with(self.pm_command(session, args), "")) }
    }

    /// 이름 바꾸기 명령을 PM 으로 부른다. 미리보기가 실행과 같은지도 본다.
    pub fn rename(&self, args: &[&str]) -> Run {
        crate::common::preview_then(|args| self.pm(Some(self.pm_session), args).run.unwrap(), args)
    }

    /// 다른 PC. 이 홈의 복사본이고 원격을 함께 쓴다.
    #[cfg(unix)]
    pub fn other_pc(&self) -> PathBuf {
        let other = self.slots.tmp.0.join("home2");
        assert!(Command::new("cp").arg("-a").arg(&self.home).arg(&other).status().unwrap().success());
        other
    }

    /// 그 홈에서 `pm <args…>`.
    pub fn pm_at(&self, home: &Path, session: &str, args: &[&str]) -> Run {
        let mut command = self.command(env!("CARGO_BIN_EXE_pm"), Some(session));
        // 두 PC 의 커밋이 같은 초에 만들어져도 서로 다르게 한다.
        command.arg("--home").arg(home).args(args).current_dir(home).env("GIT_COMMITTER_NAME", home.file_name().unwrap());
        self.run_with(command, "")
    }

    pub fn pm_command(&self, session: Option<&str>, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_pm"), session);
        command.arg("--home").arg(&self.home).args(args);
        command
    }

    /// 하네스가 사용자의 상태줄 설정을 돌리듯, `--home` 없이 PM 홈 밖의 폴더에서 `pm <args…>`.
    pub fn outside(&self, args: &[&str], input: &str) -> Run {
        let mut command = self.command(env!("CARGO_BIN_EXE_pm"), None);
        command.args(args).current_dir(&self.slots.tmp.0);
        self.run_with(command, input)
    }

    /// 표준 입력에 `input` 을 주고 끝까지 돌린다.
    pub fn run_with(&self, mut command: Command, input: &str) -> Run {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        // 입력을 읽지 않고 끝나는 명령이면 파이프가 닫혀 있다.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let output = child.wait_with_output().unwrap();
        Run {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// 훅과 `pm bootstrap` 으로 PM 을 연다. PM 의 하네스 세션 번호를 돌려준다.
    pub fn open_pm(&self) -> String {
        self.shell(self.pm_session, &format!("pm bootstrap --task {TASK}")).ok();
        self.pm_session.to_string()
    }

    /// 가짜 하네스가 쓰는 Claude 대화 기록.
    pub fn transcript(&self, session: &str) -> PathBuf {
        self.state.join(format!("transcript-{session}.jsonl"))
    }

    pub fn payload(&self, event: &str, session: &str, extra: &[(&str, JValue)]) -> String {
        let mut pairs = vec![
            ("hook_event_name", text(event)),
            ("session_id", text(session)),
            ("cwd", text(&self.home.display().to_string())),
            ("permission_mode", text(self.permission)),
        ];
        // 새 대화의 첫 글에서는 파일이 아직 없어도 경로는 온다.
        let transcript = self.transcript(session);
        if transcript.exists() || event == "UserPromptSubmit" {
            pairs.push(("transcript_path", text(&transcript.display().to_string())));
        }
        pairs.extend(extra.iter().cloned());
        dumps(&object(&pairs), JsonLayout::OneLine)
    }

    /// `pm hook claude <이름>` 한 번.
    pub fn hook(&self, name: &str, payload: &str) -> Run {
        self.run_with(self.pm_command(None, &["hook", "claude", name]), payload)
    }

    /// 도구 하나의 두 훅. (`ctx` 가 붙인 글, 막은 까닭).
    fn before_tool(&self, session: &str, tool: &str, input: JValue) -> (String, Option<String>) {
        match harness_of(session).0 {
            "codex" => return self.before_codex_tool(session, tool, &input),
            "opencode" => return self.before_opencode_tool(session, tool, input),
            "agy" => return self.before_agy_tool(session, tool, &input),
            _ => {}
        }
        let payload = self.payload("PreToolUse", session, &[("tool_name", text(tool)), ("tool_input", input)]);
        let specific = |run: Run, key: &str| -> Option<String> {
            assert_eq!(run.code, 0, "{}{}", run.out, run.err);
            if run.out.trim().is_empty() {
                return None;
            }
            let answer = loads(&run.out).unwrap();
            answer.get("hookSpecificOutput")?.get(key)?.as_str().map(str::to_string)
        };
        let told = self.hook("ctx", &payload);
        if told.out.contains("\"permissionDecision\": \"deny\"") {
            return (String::new(), specific(told, "permissionDecisionReason"));
        }
        let context = specific(told, "additionalContext").unwrap_or_default();
        let checked = self.hook("git-check", &payload);
        assert_eq!(checked.code, 0, "검사 훅이 판정하지 못했다. 하네스는 이 호출을 막는다\n{}{}", checked.out, checked.err);
        let denied = checked.out.contains("\"permissionDecision\": \"deny\"").then(|| specific(checked, "permissionDecisionReason").unwrap());
        (context, denied)
    }

    /// Codex 의 도구 앞 훅. 글은 막힌 호출에서는 모델에 닿지 않는 것으로 본다.
    fn before_codex_tool(&self, session: &str, tool: &str, input: &JValue) -> (String, Option<String>) {
        let (tool, input) = match input.get("file_path").and_then(JValue::as_str) {
            Some(path) => ("apply_patch", object(&[("command", text(&format!("*** Begin Patch\n*** Update File: {path}\n@@\n-a\n+b\n*** End Patch\n")))])),
            None => (tool, input.clone()),
        };
        let answer = self.codex_hook("PreToolUse", session, &[("tool_name", text(tool)), ("tool_input", input)]);
        let specific = |key: &str| answer.get("hookSpecificOutput").and_then(|part| part.get(key)).and_then(JValue::as_str).map(str::to_string);
        let denied = (specific("permissionDecision").as_deref() == Some("deny")).then(|| specific("permissionDecisionReason").unwrap());
        (specific("additionalContext").unwrap_or_default(), denied)
    }

    /// `pm hook codex <이벤트>` 한 번의 답.
    pub fn codex_hook(&self, event: &str, session: &str, extra: &[(&str, JValue)]) -> JValue {
        let run = self.run_with(self.pm_command(None, &["hook", "codex", event]), &self.payload(event, session, extra));
        assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
        loads(&run.out).unwrap()
    }

    /// agy 의 모델 호출 앞 훅과 도구 앞 훅.
    fn before_agy_tool(&self, session: &str, tool: &str, input: &JValue) -> (String, Option<String>) {
        let told = self.agy_turn(session, session, 1, "");
        assert_eq!(told.stopped, None);
        (told.model, self.agy_judged(session, session, tool, input))
    }

    /// 공통 도구 이름과 인자를 agy 의 것으로 바꿔 부른 도구 앞 훅.
    fn agy_judged(&self, session: &str, root: &str, tool: &str, input: &JValue) -> Option<String> {
        let field = |key: &str| input.get(key).cloned().unwrap_or(JValue::Null);
        match (tool, input.get("file_path")) {
            ("Bash", _) => self.agy_tool(session, root, "run_command", object(&[("CommandLine", field("command"))])),
            ("Write" | "Edit", Some(path)) => self.agy_tool(session, root, "write_file", object(&[("Path", path.clone()), ("Content", field("content"))])),
            _ => self.agy_tool(session, root, tool, input.clone()),
        }
    }

    /// agy 의 훅 입력. `root` 가 `conversation` 과 다르면 서브에이전트다.
    pub fn agy_payload(&self, conversation: &str, root: &str, extra: &[(&str, JValue)]) -> String {
        let here = text(&self.home.display().to_string());
        let mut pairs = vec![
            ("conversationId", text(conversation)),
            ("rootConversationId", text(root)),
            ("cwd", here.clone()),
            ("modelName", text("gemini-helium-low")),
            ("workspacePaths", JValue::Arr(vec![here])),
        ];
        pairs.extend(extra.iter().cloned());
        dumps(&object(&pairs), JsonLayout::OneLine)
    }

    /// `pm hook agy <이름>` 의 답. 종료 0, ASCII JSON 한 줄, 표준 오류 0바이트여야 한다.
    pub fn agy_answer(&self, name: &str, input: &str) -> JValue {
        let run = self.run_with(self.pm_command(None, &["hook", "agy", name]), input);
        assert_eq!((run.code, run.err.as_str()), (0, ""), "{name} {input}: {}", run.out);
        assert!(run.out.is_ascii() && run.out.ends_with('\n') && run.out.lines().count() == 1, "{name} {input}: {:?}", run.out);
        loads(&run.out).unwrap()
    }

    /// agy 의 도구 호출 하나의 거부 글.
    pub fn agy_tool(&self, conversation: &str, root: &str, name: &str, args: JValue) -> Option<String> {
        let call = object(&[("args", args), ("id", text("t1")), ("name", text(name))]);
        let answer = self.agy_answer("pre-tool", &self.agy_payload(conversation, root, &[("toolCall", call)]));
        match answer.get("decision").and_then(JValue::as_str) {
            Some("allow") => None,
            Some("deny") => Some(answer.get("reason").and_then(JValue::as_str).unwrap().to_string()),
            other => panic!("{other:?}"),
        }
    }

    /// agy 의 모델 호출 앞 훅.
    pub fn agy_turn(&self, conversation: &str, root: &str, invocation: i128, input: &str) -> Said {
        let extra = [("invocationNum", JValue::Int(invocation)), ("initialNumSteps", JValue::Int(1)), ("lastUserInput", text(input))];
        let answer = self.agy_answer("pre-invocation", &self.agy_payload(conversation, root, &extra));
        let Some(JValue::Arr(steps)) = answer.get("injectSteps") else {
            assert_eq!(answer, JValue::Obj(Vec::new()));
            return Said::default();
        };
        let field = |step: &str, key: &str| steps[0].get(step).and_then(|step| step.get(key)).and_then(JValue::as_str).map(str::to_string);
        let stopped = field("errorMessage", "userMessage");
        assert_eq!(answer.get("terminationBehavior").and_then(JValue::as_str), stopped.is_some().then_some("terminate"));
        Said { model: field("systemMessage", "systemMessage").unwrap_or_default(), stopped }
    }

    /// agy 의 턴이 끝날 때의 훅. 턴을 이으면 그 글이다.
    pub fn agy_stop(&self, conversation: &str, root: &str, idle: bool, continued: bool) -> Option<String> {
        let extra = [("fullyIdle", JValue::Bool(idle)), ("continuationActive", JValue::Bool(continued)), ("terminationReason", text("NO_TOOL_CALL"))];
        let answer = self.agy_answer("stop", &self.agy_payload(conversation, root, &extra));
        if answer == JValue::Obj(Vec::new()) {
            return None;
        }
        assert_eq!(answer.get("decision").and_then(JValue::as_str), Some("continue"));
        Some(answer.get("reason").and_then(JValue::as_str).unwrap().to_string())
    }

    /// OpenCode 의 모델 호출 앞 훅과 도구 앞 훅.
    fn before_opencode_tool(&self, session: &str, tool: &str, input: JValue) -> (String, Option<String>) {
        // 도구를 부르는 세션은 서비스의 도는 목록에 있다.
        if !self.state.join("sessions").join(session).exists() {
            self.set_status(session, Some("busy"));
        }
        let context = self.opencode_context(session);
        let (tool, input) = match input.get("file_path").and_then(JValue::as_str) {
            Some(path) => ("write", object(&[("path", text(path)), ("content", text("x"))])),
            None => (if tool == "Bash" { "shell" } else { tool }, input),
        };
        let denied = self.opencode_hook("tool", session, session, &[("tool_name", text(tool)), ("tool_input", input)]).exits_with(0);
        (context, (!denied.is_empty()).then_some(denied))
    }

    pub fn opencode_context(&self, session: &str) -> String {
        let model = object(&[("providerID", text("ollama")), ("id", text("glm"))]);
        self.opencode_hook("context", session, session, &[("model", model)]).exits_with(0)
    }

    /// `pm hook opencode <이름>` 한 번. `root` 가 `session` 과 다르면 자식 세션이다.
    pub fn opencode_hook(&self, name: &str, session: &str, root: &str, extra: &[(&str, JValue)]) -> HookRun {
        let mut pairs = vec![("session_id", text(session)), ("root_id", text(root)), ("cwd", text(&self.home.display().to_string()))];
        pairs.retain(|(key, _)| !extra.iter().any(|(other, _)| other == key));
        pairs.extend(extra.iter().cloned());
        HookRun(self.run_with(self.pm_command(None, &["hook", "opencode", name]), &dumps(&object(&pairs), JsonLayout::OneLine)))
    }

    /// 압축이 끝났다는 이벤트를 훅에 넣는다. 바로 대화에 넣는 글이 있으면 그 글이다.
    pub fn compact(&self, session: &str) -> String {
        match harness_of(session).0 {
            "codex" => {
                self.codex_hook("PreCompact", session, &[("trigger", text("auto"))]);
                self.codex_hook("PostCompact", session, &[("trigger", text("auto"))]);
                String::new()
            }
            "opencode" => self.opencode_hook("event", session, session, &[("type", text("session.compaction.ended"))]).exits_with(0),
            "agy" => {
                let fill = |pct| pm_infra::session_store::write_fill(&self.engine_home(), session, pct).unwrap();
                fill(90);
                self.agy_turn(session, session, 1, "");
                fill(30);
                String::new()
            }
            _ => {
                let path = self.state.join(format!("transcript-{session}.jsonl"));
                let count = std::fs::read_to_string(&path).unwrap_or_default().lines().count();
                let row = format!("{{\"type\": \"system\", \"subtype\": \"compact_boundary\", \"uuid\": \"b-{count}\"}}\n");
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
                file.write_all(row.as_bytes()).unwrap();
                String::new()
            }
        }
    }

    /// 다음 도구 호출의 훅이 모델에 넣는 글.
    pub fn next_text(&self, session: &str) -> String {
        self.shell(session, "pm session").context
    }

    /// Bash 도구 하나. `pm …` 명령만 돌린다.
    pub fn shell(&self, session: &str, command: &str) -> ToolRun {
        self.shell_with(session, command, "")
    }

    /// 표준 입력이 있는 Bash 도구 하나.
    pub fn shell_with(&self, session: &str, command: &str, input: &str) -> ToolRun {
        let (context, denied) = self.before_tool(session, "Bash", object(&[("command", text(command))]));
        if denied.is_some() {
            return ToolRun { denied, context, run: None };
        }
        let words = shell_words(command);
        assert_eq!(words[0], "pm", "이 틀은 pm 명령만 돌린다: {command}");
        let mut process = self.command(env!("CARGO_BIN_EXE_pm"), Some(session));
        process.arg("--home").arg(&self.home).args(&words[1..]);
        ToolRun { denied, context, run: Some(self.run_with(process, input)) }
    }

    /// 도구 하나가 막힌 까닭. `child` 면 그 세션이 띄운 서브에이전트의 호출이다. Codex 는 서브에이전트를 나눠 알려 주지 않는다.
    pub fn blocked(&self, session: &str, tool: &str, input: JValue, child: bool) -> Option<String> {
        match harness_of(session).0 {
            "claude" if child => {
                let run = self.hook("ctx", &self.payload("PreToolUse", session, &[("tool_name", text(tool)), ("tool_input", input), ("agent_id", text("child"))]));
                assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
                if run.out.trim().is_empty() {
                    return None;
                }
                let answer = loads(&run.out).unwrap();
                let specific = answer.get("hookSpecificOutput")?;
                assert_eq!(specific.get("permissionDecision").and_then(JValue::as_str), Some("deny"), "{}", run.out);
                specific.get("permissionDecisionReason")?.as_str().map(str::to_string)
            }
            "opencode" if child => {
                let denied = self.opencode_hook("tool", "ses_child00000000000000000001", session, &[("tool_name", text(tool)), ("tool_input", input)]).exits_with(0);
                (!denied.is_empty()).then_some(denied)
            }
            "agy" if child => self.agy_judged(AGY_CHILD, session, tool, &input),
            _ => self.before_tool(session, tool, input).1,
        }
    }

    /// 파일 쓰기 도구 하나.
    pub fn edit(&self, session: &str, path: &Path, contents: &str) -> ToolRun {
        let (context, denied) = self.before_tool(session, "Write", object(&[("file_path", text(&path.display().to_string())), ("content", text(contents))]));
        if denied.is_none() {
            write(path, contents);
        }
        ToolRun { run: denied.is_none().then(|| Run { code: 0, out: String::new(), err: String::new() }), denied, context }
    }

    // ── 가짜 claude ──

    pub fn launches(&self) -> Vec<Launched> {
        std::fs::read_to_string(self.state.join("launches"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let cells: Vec<&str> = line.split('\t').collect();
                let JValue::Arr(args) = loads(cells[3]).unwrap() else { panic!("{line}") };
                Launched {
                    how: cells[0].into(),
                    session: cells[1].into(),
                    from: cells[2].into(),
                    args: args.iter().map(|arg| arg.as_str().unwrap().to_string()).collect(),
                }
            })
            .collect()
    }

    /// 목록의 `status` 를 바꾼다. None 은 목록에서 뺀다. 목록에 없던 세션이면 더한다.
    pub fn set_status(&self, session: &str, status: Option<&str>) {
        let path = self.state.join("sessions").join(session);
        let Some(status) = status else {
            let _ = std::fs::remove_file(path);
            return;
        };
        let waiting = if status == "waiting" { "waiting\tpermission prompt\n" } else { "" };
        write(&path, &format!("name\t{session}\nstatus\t{status}\n{waiting}cwd\t{}\n", self.home.display()));
    }

    /// 사용자가 터미널에서 연 Claude 창. 쉬고 있다.
    pub fn open_claude_window(&self, session: &str) {
        write(&self.state.join("sessions").join(session), &format!("name\t{session}\nkind\tinteractive\nstatus\tidle\ncwd\t{}\n", self.home.display()));
    }

    /// 이 하네스의 둘째 PM 이 쓸 번호.
    pub fn next_pm(&self) -> String {
        NEXT_PMS.iter().find(|session| harness_of(session).0 == harness_of(self.pm_session).0).unwrap().to_string()
    }

    /// PM 이 인계하고 창을 닫은 뒤 둘째 PM 이 이어받은 홈. 둘째 PM 의 번호도 준다.
    pub fn handed(harness: &str, tag: &str) -> (SessionLab, String) {
        static STAGES: [Stage<String>; 4] = [const { Stage::new() }; 4];
        SessionLab::staged(&STAGES[harness_at(harness)], harness, tag, || {
            let lab = SessionLab::opened(harness, tag);
            lab.shell(lab.pm_session, &format!("pm handoff --task {TASK} --user-ack {TASK} '다음: T-0001 을 맡긴다.'")).ok();
            // 닫은 대화다. OpenCode 는 서비스에 남는다.
            lab.set_status(lab.pm_session, (harness == "opencode").then_some("idle"));
            let next = lab.next_pm();
            lab.allow_deliveries();
            lab.shell(&next, &format!("pm bootstrap --task {TASK}")).ok();
            (lab, next)
        })
    }

    /// 다음 `claude <명령>` 을 실패하게 한다(`bg`, `agents`, `stop`). None 이면 되돌린다.
    pub fn fail_harness(&self, command: &str, message: Option<&str>) {
        let path = self.state.join(format!("fail-{command}"));
        match message {
            Some(message) => std::fs::write(path, message).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
    }

    /// 가짜 `claude` 의 실행 파일.
    pub fn harness(&self) -> PathBuf {
        self.bin.join(if cfg!(windows) { "claude.cmd" } else { "claude" })
    }

    /// 엔진이 아닌 쪽이 세션을 멈춘다.
    pub fn stop_outside(&self, session: &str) {
        let mut stop = self.command(self.harness().to_str().unwrap(), None);
        stop.args(["stop", session]);
        assert_eq!(self.run_with(stop, "").code, 0);
    }

    /// 가짜 `claude` 가 명령 `kind` 에 답하지 않고 기다리게 한다. `release_harness` 를 부르면 답한다.
    pub fn hold_harness(&self, kind: &str) {
        std::fs::write(self.state.join(format!("hold-{kind}")), "").unwrap();
    }

    pub fn release_harness(&self, kind: &str) {
        std::fs::remove_file(self.state.join(format!("hold-{kind}"))).unwrap();
    }

    /// 가짜 `claude` 의 기록 `log`(`began`, `answered`)에 `kind` 가 적힌 수.
    pub fn harness_calls(&self, log: &str, kind: &str) -> usize {
        std::fs::read_to_string(self.state.join(log)).unwrap_or_default().lines().filter(|line| *line == kind).count()
    }

    /// `done` 이 참이 될 때까지 기다린다.
    pub fn until(&self, what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < LIMIT, "{what}: 기다리는 시간을 넘겼다");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `pm <args…>` 를 띄우기만 한다.
    pub fn spawn_pm(&self, session: &str, args: &[&str]) -> Child {
        self.pm_command(Some(session), args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    }

    /// `Stop` 훅 하나를 띄운다. 터미널이나 `--bg` 세션의 것이다.
    pub fn stop_hook(&self, session: &str) -> Waiting {
        self.stop_hook_from(session, "cli")
    }

    pub fn stop_hook_from(&self, session: &str, entry: &str) -> Waiting {
        let mut command = self.pm_command(Some(session), &["hook", "claude", "stop"]);
        let mut child = command.env("CLAUDE_CODE_ENTRYPOINT", entry).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(self.payload("Stop", session, &[]).as_bytes()).unwrap();
        Waiting { child }
    }

    /// 세션이 기다리는 훅을 띄우고 잠금을 쥘 때까지 기다린다.
    pub fn waiting(&self, session: &str) -> Waiting {
        let hook = self.stop_hook(session);
        let id = self.records().by_session(session).unwrap().id;
        let started = Instant::now();
        while !pm_infra::session_wake::waiter_present(&self.engine_home(), id).unwrap() {
            assert!(started.elapsed() < LIMIT, "기다리는 훅이 잠금을 쥐지 않는다");
            std::thread::sleep(Duration::from_millis(20));
        }
        hook
    }

    // ── 기록 ──

    pub fn engine_home(&self) -> pm_core::home::Home {
        pm_infra::paths::home_at(&self.home, None, None).unwrap()
    }

    pub fn records(&self) -> Records {
        read_records(&self.engine_home()).unwrap()
    }

    pub fn row(&self, name: &str) -> SessionRow {
        self.records().named(TASK, name).unwrap_or_else(|| panic!("{name} 행이 없다: {}", self.slots.leases())).clone()
    }

    pub fn editing(&self) -> Vec<(String, u64)> {
        self.records().leases.into_iter().find(|lease| lease.slot == SLOT).unwrap().editing
    }

    pub fn mails(&self) -> Vec<pm_core::session_rules::Mail> {
        std::fs::read_to_string(self.home.join(".project_manager/.local/mail.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| pm_core::session_rules::Mail::from_line(line).unwrap())
            .collect()
    }

    pub fn round(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.board().join("tickets/rounds"), |path, part| path.join(part))
    }

    /// 맡은 라운드를 채운다(쓰기 도구를 거친다). 양식의 제목과 확인 행은 남긴다. 배운 점은 없다.
    pub fn fill_round(&self, session: &str, rel: &str, words: &str) {
        self.fill_round_with(session, rel, words, &["없음"]);
    }

    /// 배운 점까지 적는다.
    pub fn fill_round_with(&self, session: &str, rel: &str, words: &str, lessons: &[&str]) {
        let path = self.round(rel);
        let before = std::fs::read_to_string(&path).unwrap();
        let answered = before.replace(LESSON_BLANK, &lessons.join("\n- ")).replace("<충족 근거>", "했다");
        let filled = match answered.split_once("\n## 배운 점") {
            Some((head, tail)) => format!("{head}\n{words}\n\n## 배운 점{tail}"),
            None => format!("{answered}\n{words}\n"),
        };
        assert_eq!(self.edit(session, &path, &filled).denied, None);
    }

    /// 맡은 리뷰 라운드를 쓴다. 머리 줄은 남긴다. `findings` 는 지적 번호들이고 비면 통과다.
    pub fn write_review(&self, session: &str, rel: &str, findings: &[&str], resolved: &[&str]) {
        let path = self.round(rel);
        let form = std::fs::read_to_string(&path).unwrap();
        let head = form.lines().next().unwrap().to_string();
        let answers: String = form.lines().filter(|line| line.ends_with(": <충족|미충족>, <근거>") || line.ends_with(": 충족, 봤다")).map(|line| format!("{}\n", line.replace("<충족|미충족>, <근거>", "충족, 봤다"))).collect();
        let answers = if answers.is_empty() { answers } else { format!("## 완료 조건\n{answers}\n") };
        let rows: Vec<String> = findings
            .iter()
            .map(|id| {
                format!(
                    r#"{{"id": "{id}", "class": "implementation-defect", "severity": "must-fix", "authority": "티켓의 목표", "evidence": "a/x.txt:1", "recommendation": "고친다", "fix_contract": {{"location": "a/x.txt:1", "failure": "빈 칸을 받는다", "design": "빈 칸을 거절한다", "test": "a/x.txt", "command": "git --version", "expected": "git version"}}, "design_change": false}}"#
                )
            })
            .collect();
        let confirmed: Vec<String> = resolved.iter().map(|id| format!(r#"{{"id": "{id}", "status": "resolved", "evidence": "다시 봄"}}"#)).collect();
        let (verdict, must_fix) = if findings.is_empty() { ("통과", "없음".to_string()) } else { ("반려", findings.join(", ")) };
        let body = format!(
            "{head}\n\n{answers}## must-fix\n- {must_fix}\n\n## 판정\n판정: {verdict}\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": [{}]}}\n```\n",
            rows.join(", "),
            confirmed.join(", ")
        );
        assert_eq!(self.edit(session, &path, &body).denied, None);
    }

    /// 리뷰를 맡기고, 뜬 세션이 등록한다. 그 세션의 번호다.
    pub fn assigned_review(&self, target: &str) -> String {
        self.assigned_review_to("code-reviewer", target, "")
    }

    /// 이 이름의 Reviewer 에게 맡긴다. `options` 는 명령의 끝에 붙인다.
    pub fn assigned_review_to(&self, name: &str, target: &str, options: &str) -> String {
        self.shell(self.pm_session, &format!("pm session assign {name} {target} '전체를 본다'{options}")).ok();
        // 모듈의 시험만 돌린 제출이면 전체 시험이 먼저다.
        if self.records().leases.iter().any(|lease| !lease.waiting.is_empty()) {
            self.watch_tests().ok();
        }
        let session = self.row(name).session;
        if session.is_empty() {
            let launched = self.launched();
            self.join(&launched);
            return launched;
        }
        self.shell(&session, "pm session inbox").ok();
        session
    }

    // ── 자주 쓰는 차례 ──

    /// PM 이 맡기고, 뜬 세션이 등록한다. 그 세션의 번호를 돌려준다.
    pub fn assigned(&self, name: &str, target: &str) -> String {
        self.shell(self.pm_session, &format!("pm session assign {name} {target} '쿠폰 칸을 더한다'")).ok();
        let session = self.launched();
        self.join(&session);
        session
    }

    /// 방금 맡겨 아직 등록하지 않은 세션의 번호. Codex 와 agy 의 턴은 지켜보는 프로세스가 띄우므로(시험이 막아 둔다) 시험이 번호를 정한다.
    pub fn launched(&self) -> String {
        let row = self.unregistered();
        match row.harness.as_str() {
            "codex" => return format!("019c0de0-aaaa-7000-{:04x}-{:012x}", row.id, self.mails().len()),
            "agy" => return format!("a9100000-aaaa-4000-{:04x}-{:012x}", row.id, self.mails().len()),
            _ => {}
        }
        let title = format!("name\t{}", session_title(&row.task, &row.name));
        let named = |session: &str| std::fs::read_to_string(self.state.join("sessions").join(session)).unwrap().lines().any(|line| line == title);
        self.launches().into_iter().rev().find(|launch| named(&launch.session)).unwrap_or_else(|| panic!("{} 를 띄우지 않았다", row.name)).session
    }

    fn unregistered(&self) -> SessionRow {
        self.records().sessions.into_iter().find(|row| row.session.is_empty()).unwrap_or_else(|| panic!("등록하지 않은 세션이 없다: {}", self.slots.leases()))
    }

    /// 뜬 세션이 첫 글의 명령으로 등록한다.
    pub fn join(&self, session: &str) -> String {
        let launched = self.launches().into_iter().find(|launched| launched.session == session);
        let command = match &launched {
            Some(launched) => launched.line().split('`').nth(1).expect("첫 글의 명령").to_string(),
            None => join_command(&self.unregistered().name, TASK),
        };
        self.shell(session, &command).ok()
    }

    /// 슬롯의 커밋 하나에 든 파일들.
    pub fn files_of(&self, commit: &str) -> Vec<String> {
        self.slots.git(&self.slot(), &["show", "--format=", "--name-only", commit]).lines().map(str::to_string).collect()
    }

    pub fn slot_commits(&self) -> Vec<String> {
        self.slots.git(&self.slot(), &["log", "--format=%s", "main..HEAD"]).lines().map(str::to_string).collect()
    }

    pub fn leases_path(&self) -> PathBuf {
        self.home.join(LEASES)
    }
}

/// 엔진이 비워 두는 자리와 시험이 넣는 값.
const FILLED: [(&str, &str); 5] = [("<글>", "쿠폰 칸을 더한다"), ("<까닭>", "쿠폰 칸이 정산에 필요하다"), ("<제목>", "쿠폰 칸을 더한다"), ("<묶음 이름>", CLUSTER), ("<task>", TASK)];

/// 출력에 든 명령만 부르는 세션들.
pub struct Follower<'a> {
    lab: &'a SessionLab,
    pub called: RefCell<Vec<String>>,
}

impl Follower<'_> {
    pub fn new(lab: &SessionLab) -> Follower<'_> {
        Follower { lab, called: RefCell::default() }
    }

    /// `shown` 에서 `start` 로 시작하는 첫 명령을 그대로 부른다.
    pub fn follow(&self, session: &str, shown: &str, start: &str) -> String {
        self.run(session, shown, start, &[]).ok()
    }

    /// 비워 둔 자리를 `values` 로도 채워 부른다.
    pub fn run(&self, session: &str, shown: &str, start: &str, values: &[(&str, &str)]) -> ToolRun {
        let command = shown
            .split('`')
            .skip(1)
            .step_by(2)
            .find(|command| command.starts_with(start))
            .unwrap_or_else(|| panic!("출력에 `{start}` 가 없다. 부른 명령 {:?}\n{shown}", self.called.borrow()));
        let command = values.iter().chain(&FILLED).fold(command.to_string(), |command, (blank, value)| command.replace(blank, value));
        assert!(!command.contains('<'), "채우지 않은 자리: {command}");
        self.called.borrow_mut().push(command.clone());
        self.lab.shell(session, &command)
    }

    /// 거절 글의 `예:` 다음 줄부터 `EOF` 까지를 그대로 셸에 준다.
    pub fn paste_example(&self, session: &str, shown: &str) -> ToolRun {
        let (_, after) = shown.split_once("\n예:\n").unwrap_or_else(|| panic!("예가 없다\n{shown}"));
        let (block, _) = after.split_once("\nEOF").expect("here-doc 의 끝");
        let (command, body) = block.split_once(" - <<'EOF'\n").expect("here-doc 의 머리");
        self.called.borrow_mut().push(command.to_string());
        #[cfg(unix)]
        {
            let _ = body;
            let script = format!("{block}\nEOF\n");
            let (context, denied) = self.lab.before_tool(session, "Bash", object(&[("command", text(&script))]));
            if denied.is_some() {
                return ToolRun { denied, context, run: None };
            }
            let mut shell = self.lab.command("sh", Some(session));
            let inherited = shell.get_envs().find(|(name, _)| *name == "PATH").and_then(|(_, value)| value).unwrap().to_os_string();
            let engine = Path::new(env!("CARGO_BIN_EXE_pm")).parent().unwrap().to_path_buf();
            shell.env("PATH", std::env::join_paths(std::iter::once(engine).chain(std::env::split_paths(&inherited))).unwrap()).arg("-c").arg(&script);
            ToolRun { denied, context, run: Some(self.lab.run_with(shell, "")) }
        }
        #[cfg(not(unix))]
        self.lab.shell_with(session, &format!("{command} -"), &format!("{body}\r\n"))
    }
}

/// 모듈 `order` 의 세션이 배운 점 하나씩을 적어 두 티켓을 내고 리뷰까지 끝난 묶음. 닫을 수 있다.
pub fn with_lessons(tag: &str) -> (SessionLab, String) {
    static STAGE: Stage<String> = Stage::new();
    SessionLab::staged(&STAGE, "claude", tag, || lessons_written(tag))
}

fn lessons_written(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::new(tag);
    lab.module("order", &["a/**"], &[], "git --version");
    lab.open_pm();
    let developer = lab.assigned("developer-order", "T-0001");
    for (n, ticket) in ["T-0001", "T-0002"].into_iter().enumerate() {
        if n > 0 {
            lab.shell(PM_SESSION, &format!("pm session assign developer-order {ticket} '둘째'")).ok();
            lab.shell(&developer, "pm session inbox").ok();
        }
        lab.edit(&developer, &lab.slot().join(format!("a/{n}.txt")), "쿠폰\n").ok();
        lab.fill_round_with(&developer, &format!("{ticket}/01-developer.md"), "한 일", &["배운 사실 하나"]);
        lab.shell(&developer, "pm session submit").ok();
    }
    let reviewer = lab.assigned_review(CLUSTER);
    for ticket in ["T-0001", "T-0002"] {
        lab.write_review(&reviewer, &format!("{ticket}/02-code-reviewer.md"), &[], &[]);
    }
    lab.submit_review(&reviewer);
    for ticket in ["T-0001", "T-0002"] {
        let path = lab.board().join(format!("tickets/claimed/{ticket}-x.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        write(&path, &text.replace("- [ ] 구현", "- [x] 구현"));
    }
    lab.open_integration();
    (lab, developer)
}

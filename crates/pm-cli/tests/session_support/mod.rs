//! 세션 시험의 바탕 — 임시 PM 홈, board git, 코드 저장소와 슬롯, 출하 훅 설정, 묶음 하나와 티켓 둘, 가짜 `claude`.
//!
//! 세션의 턴은 시험이 `shell` 과 `edit` 으로 차례대로 돌린다. 도구 하나는 실제 하네스처럼 `ctx` 훅, 검사 훅, 도구의 차례다. 뒤에서 도는
//! 모델이 없어 결과가 시간에 기대지 않는다.
#![allow(dead_code)]

use crate::common::{hermetic, isolated_path, Run};
use crate::delegate_support::{fake_harness_exe, install};
use crate::slot_home::{Layout, SlotHome, LEASES};
use pm_core::worktree_records::SessionRow;
use pm_infra::pool_store::{read_records, Records};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const TASK: &str = "main";
pub const CLUSTER: &str = "C-coupon";
pub const SLOT: &str = "work/shop_1";
pub const BRANCH: &str = "task/coupon";
/// 시험이 연 PM 의 하네스 세션 번호.
pub const PM_SESSION: &str = "99990000-0000-4000-8000-000000000001";
const HOME_IGNORE: &str = ".project_manager/.local/\nwork/\n.repos/\n.project_manager/board/\n";
const CONF: &str = "delegate.developer.harness=claude\ndelegate.developer.model=sonnet\ndelegate.developer.reasoning=high\n\
delegate.developer.hard.harness=claude\ndelegate.developer.hard.model=opus\ndelegate.developer.hard.reasoning=high\n\
delegate.code-reviewer.harness=claude\ndelegate.code-reviewer.model=fable\n";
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
    /// 지켜보는 프로세스의 잠금. 시험이 쥐고 있으면 `pm` 이 그 프로세스를 띄우지 않아 결과가 시간에 기대지 않는다.
    watch_locks: Vec<std::fs::File>,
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

fn object(pairs: &[(&str, JValue)]) -> JValue {
    JValue::Obj(pairs.iter().map(|(key, value)| (key.to_string(), value.clone())).collect())
}

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

/// 떠 있는 지켜보는 프로세스는 기록에서 세션이 사라진 것을 다음 확인에서 보고 끝난다.
impl Drop for SessionLab {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.leases_path());
    }
}

impl SessionLab {
    pub fn new(tag: &str) -> SessionLab {
        let slots = SlotHome::new(tag, Layout::B);
        let home = slots.home.clone();
        write(&home.join(".gitignore"), HOME_IGNORE);
        // 홈 표지. 없으면 `pm` 과 훅이 위 폴더로 올라가 이 저장소를 담은 다른 홈을 잡는다.
        write(&home.join(".project_manager/install.json"), "{}");
        write(&home.join(".claude/settings.json"), &shipped("templates/claude_code/.claude/settings.json"));
        write(&home.join(".project_manager/local.conf"), CONF);
        write(&home.join(".project_manager/wiki/log/current.md"), "# 로그\n");
        for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"], &["add", "-A"], &["commit", "-q", "-m", "home"]] {
            slots.git(&home, args);
        }
        let (bin, state) = (slots.tmp.0.join("fake-bin"), slots.tmp.0.join("fake-state"));
        install(&bin, &state, fake_harness_exe());
        let locked = |id: u64| {
            let path = home.join(format!(".project_manager/.local/sessions/{id}.watch.lock"));
            write(&path, "");
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.lock().unwrap();
            file
        };
        let watch_locks = (1..=LOCKED_IDS).map(locked).collect();
        let lab = SessionLab { slots, home, bin, state, permission: "auto", watch_locks };
        lab.slots.registered("shop");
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

    /// 진짜 지켜보는 프로세스가 뜨게 한다.
    pub fn allow_watchers(&mut self) {
        self.watch_locks.clear();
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

    /// 지금 board 를 커밋해 원격까지 올린다.
    pub fn commit_board(&self, message: &str) {
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", message], &["push", "-q"]] {
            self.slots.git(&self.board(), args);
        }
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
        command.env("PATH", std::env::join_paths(path).unwrap()).current_dir(&self.home);
        if let Some(session) = session {
            command.env("CLAUDE_CODE_SESSION_ID", session);
        }
        command
    }

    /// `pm --home <홈> <args…>`. 훅을 거치지 않는다.
    pub fn pm(&self, session: Option<&str>, args: &[&str]) -> ToolRun {
        ToolRun { denied: None, context: String::new(), run: Some(self.run_with(self.pm_command(session, args), "")) }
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
        self.shell(PM_SESSION, &format!("pm bootstrap --task {TASK}")).ok();
        PM_SESSION.to_string()
    }

    fn payload(&self, event: &str, session: &str, extra: &[(&str, JValue)]) -> String {
        let mut pairs = vec![
            ("hook_event_name", text(event)),
            ("session_id", text(session)),
            ("cwd", text(&self.home.display().to_string())),
            ("permission_mode", text(self.permission)),
        ];
        let transcript = self.state.join(format!("transcript-{session}.jsonl"));
        if transcript.exists() {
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
        let payload = self.payload("PreToolUse", session, &[("tool_name", text(tool)), ("tool_input", input)]);
        let specific = |run: Run, key: &str| -> Option<String> {
            assert_eq!(run.code, 0, "{}{}", run.out, run.err);
            if run.out.trim().is_empty() {
                return None;
            }
            let answer = loads(&run.out).unwrap();
            answer.get("hookSpecificOutput")?.get(key)?.as_str().map(str::to_string)
        };
        let context = specific(self.hook("ctx", &payload), "additionalContext").unwrap_or_default();
        let checked = self.hook("git-check", &payload);
        let denied = checked.out.contains("\"permissionDecision\": \"deny\"").then(|| specific(checked, "permissionDecisionReason").unwrap());
        (context, denied)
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

    /// 맡은 라운드를 채운다(쓰기 도구를 거친다). 양식의 제목과 확인 행은 남긴다.
    pub fn fill_round(&self, session: &str, rel: &str, words: &str) {
        let path = self.round(rel);
        let before = std::fs::read_to_string(&path).unwrap();
        let ran = self.edit(session, &path, &format!("{before}\n{words}\n"));
        assert_eq!(ran.denied, None);
    }

    /// 맡은 리뷰 라운드를 쓴다. 머리 줄은 남긴다. `findings` 는 지적 번호들이고 비면 통과다.
    pub fn write_review(&self, session: &str, rel: &str, findings: &[&str], resolved: &[&str]) {
        let path = self.round(rel);
        let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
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
            "{head}\n\n## must-fix\n- {must_fix}\n\n## 판정\n판정: {verdict}\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": [{}]}}\n```\n",
            rows.join(", "),
            confirmed.join(", ")
        );
        assert_eq!(self.edit(session, &path, &body).denied, None);
    }

    /// 리뷰를 맡기고, 뜬 세션이 등록한다. 그 세션의 번호다.
    pub fn assigned_review(&self, target: &str) -> String {
        self.shell(PM_SESSION, &format!("pm session assign code-reviewer {target} '전체를 본다'")).ok();
        let session = self.row("code-reviewer").session;
        if session.is_empty() {
            let launched = self.launches().pop().unwrap().session;
            self.join(&launched);
            return launched;
        }
        self.shell(&session, "pm session inbox").ok();
        session
    }

    // ── 자주 쓰는 차례 ──

    /// PM 이 맡기고, 뜬 세션이 등록한다. 그 세션의 번호를 돌려준다.
    pub fn assigned(&self, name: &str, target: &str) -> String {
        let known = self.launches().len();
        self.shell(PM_SESSION, &format!("pm session assign {name} {target} '쿠폰 칸을 더한다'")).ok();
        let launches = self.launches();
        assert_eq!(launches.len(), known + 1, "{launches:?}");
        let session = launches[known].session.clone();
        self.join(&session);
        session
    }

    /// 뜬 세션이 첫 글의 명령으로 등록한다.
    pub fn join(&self, session: &str) -> String {
        let launched = self.launches().into_iter().find(|launched| launched.session == session).unwrap();
        let command = launched.line().split('`').nth(1).expect("첫 글의 명령").to_string();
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

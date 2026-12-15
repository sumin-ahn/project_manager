// 위임 사본 흐름 시험의 임시 홈(`tests/delegate_copy_flow.rs` 와 `src/delegate_prepare.rs` 의 실패 주입 시험이 함께 쓴다).
#![allow(dead_code, unused_imports)]
// 위임 라운드 사본 준비·돌려받기·조회·놓기의 실제 git 흐름 시험(R4-08, 설계 9.1절 자리 F).
//
// 임시 PM 홈 `<tmp>/H` 는 git 저장소이고 board(`.project_manager/board`)는 따로 git 이다(board 동기가 커밋을 만든다). 코드
// 저장소는 공용 bare `H/.repos/code.git`(사본 루트 규칙이 든 `info/exclude`)와 그 슬롯 `H/work/code_1`(task t1 대여)이다.
// 묶음 기록 `C-gen` 이 멤버와 고정 예산을 갖는다. 임베드 구성(`Flow::embed`)은 PM 홈이 곧 코드 트리이고 추적되는
// `.project_manager/.gitignore` 가 사본 루트를 숨긴다. git 은 시험 폴더 안 설정만 읽는다. 실제 하네스는 띄우지 않는다.

use pm_core::delegate_rounds::{TicketAbandonResult, TicketCollectResult, TicketCopyPlan};
use pm_core::delegate_run_rules::{REQUIRED_CHILD_ENV_KEYS_POSIX, REQUIRED_CHILD_ENV_KEYS_WINDOWS, TEMP_ENV_KEYS_WINDOWS};
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_collect::{collect_cluster_copy, collect_ticket_copy};
use pm_infra::delegate_copy_store::{CopyCwd, CopyError};
use pm_infra::delegate_prepare::{abandon_ticket_copy, prepare_cluster_copy, prepare_ticket_copy, AbandonRequest, PrepareRequest};
use pm_infra::delegate_records::ticket_copy_records;
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_pycompat::pyjson::{loads, JValue};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;


pub static COUNTER: AtomicUsize = AtomicUsize::new(0);
pub const GITCONFIG: &str = "[init]\n\tdefaultBranch = main\n[core]\n\tautocrlf = false\n[user]\n\tname = t\n\temail = t@t\n";
pub const AREAS_HEADER: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n";
pub const BUDGET: &str = "budget:\n  architect: 1\n  developer_per_ticket: 1\n  code-reviewer: 1\n  fix: 1\n";
pub const RUN_ID_MARK: &str = "delegate-ticket-copies";
/// Windows 실행 파일 확장자 목록 키(제품이 하네스·git 실행 파일을 찾을 때 읽는다).
pub const WINDOWS_EXECUTABLE_EXTENSIONS_KEY: &str = "PATHEXT";

/// 시험 작업 폴더 — 끝날 때(실패 포함) 지운다. 읽기 전용 파일·폴더는 권한을 풀고 지운다.
pub struct Scratch(pub PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = Command::new("chmod").args(["-R", "u+rwx"]).arg(&self.0).status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn spec_text(id: &str, status: &str) -> String {
    format!(
        "---\nid: {id}\ntitle: 제목 {id}\nstatus: {status}\ndesign: done\ncluster: C-gen\n---\n# {id} — 제목 {id}\n\n## 목표\n목표를 적는다.\n\n## 설계\n- **경계 실측**: 기계 시험 자료\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 자료 1건\n- **테스트 전략**: 정상·실패 경로\n\n## 완료 조건 (Definition of Done)\n- [ ] 실제 동작 검증\n"
    )
}

/// 표준 출력·오류를 받는 쓰기 대상.
#[derive(Clone, Default)]
pub struct Memory(pub Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Memory {
    pub fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

/// 슬롯(또는 그 아래)을 작업 폴더로 띄운 git 을 세는 실행기.
pub struct Counting<'a> {
    pub inner: RealGit<'a>,
    pub slot: PathBuf,
    pub calls: RefCell<usize>,
}

impl GitRunner for Counting<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        if cwd.starts_with(&self.slot) {
            *self.calls.borrow_mut() += 1;
        }
        self.inner.run(cwd, args, env_add, timeout)
    }
}

pub struct Flow {
    pub _scratch: Scratch,
    pub tmp: PathBuf,
    pub home: PathBuf,
    pub board: PathBuf,
    /// 작업 트리(풀 구성은 슬롯, 임베드 구성은 PM 홈).
    pub tree: PathBuf,
    pub env: Env,
}

/// 한 번의 호출 결과와 그동안의 표준 출력·오류.
pub struct Called<T> {
    pub value: T,
    pub out: String,
    pub err: String,
}

impl Flow {
    pub fn scratch(tag: &str) -> (Scratch, PathBuf) {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = option_env!("CARGO_TARGET_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from).join(format!("dcopy-{tag}-{}-{n}", std::process::id()));
        if dir.exists() {
            let _ = Command::new("chmod").args(["-R", "u+rwx"]).arg(&dir).status();
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        // Windows 의 canonicalize 는 `\\?\` 꼴을 돌려주고 git 은 그 꼴의 설정 파일 경로를 읽지 못한다.
        let dir = PathBuf::from(dir.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
        std::fs::write(dir.join("gitconfig"), GITCONFIG).unwrap();
        (Scratch(dir.clone()), dir)
    }

    /// 부모 환경에서 넘기는 키 — 이 OS 에서 위임 자식 환경이 요구하는 필수 키와 Windows 임시 폴더 키(제품 목록
    /// `pm_core::delegate_run_rules` 그대로), 그리고 실행 파일 확장자 목록 `PATHEXT`. 위임 시험은 이 표를 `env_clear()` 뒤에 넘긴다.
    pub fn parent_env_keys() -> Vec<&'static str> {
        let required: &[&str] = if cfg!(windows) { &REQUIRED_CHILD_ENV_KEYS_WINDOWS } else { &REQUIRED_CHILD_ENV_KEYS_POSIX };
        let mut keys: Vec<&'static str> = required.to_vec();
        for key in [WINDOWS_EXECUTABLE_EXTENSIONS_KEY].into_iter().chain(TEMP_ENV_KEYS_WINDOWS) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    pub fn env_for(tmp: &Path) -> Env {
        let mut pairs: Vec<(String, std::ffi::OsString)> =
            Flow::parent_env_keys().into_iter().filter_map(|name| std::env::var_os(name).map(|value| (name.to_string(), value))).collect();
        pairs.push(("GIT_CONFIG_GLOBAL".into(), tmp.join("gitconfig").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), tmp.parent().unwrap().as_os_str().to_os_string()));
        pairs.push(("TZ".into(), "UTC".into()));
        Env::from_pairs(pairs)
    }

    pub fn git_in(tmp: &Path, cwd: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = command
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", tmp.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", tmp.parent().unwrap())
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        Flow::git_in(&self.tmp, cwd, args)
    }

    /// PM 홈 git, board git(티켓 상태 폴더·areas.md), 묶음 기록, 티켓 T-0001·T-0002(open), T-0003(blocked), T-0005(discarded),
    /// T-0006(draft).
    pub fn base(tag: &str) -> (Scratch, PathBuf, PathBuf, PathBuf) {
        let (scratch, tmp) = Flow::scratch(tag);
        let home = tmp.join("H");
        std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
        std::fs::write(home.join(".gitignore"), "work/\n.repos/\n.project_manager/board/\n").unwrap();
        Flow::git_in(&tmp, &home, &["init", "-q"]);
        let board = home.join(".project_manager/board");
        for status in ["open", "claimed", "blocked", "done", "discarded", ".drafts", "clusters"] {
            std::fs::create_dir_all(board.join("tickets").join(status)).unwrap();
            std::fs::write(board.join("tickets").join(status).join(".gitkeep"), "").unwrap();
        }
        for (id, status) in [("T-0001", "open"), ("T-0002", "open"), ("T-0003", "blocked"), ("T-0005", "discarded")] {
            std::fs::write(board.join("tickets").join(status).join(format!("{id}-t.md")), spec_text(id, status)).unwrap();
        }
        std::fs::write(board.join("tickets/.drafts/T-0006-t.md"), spec_text("T-0006", "draft")).unwrap();
        std::fs::write(
            board.join("tickets/clusters/C-gen.md"),
            format!("---\nid: C-gen\ntickets:\n- T-0001\n- T-0002\n- T-0003\n- T-0005\n- T-0006\n{BUDGET}---\n# C-gen\n"),
        )
        .unwrap();
        std::fs::write(board.join("areas.md"), AREAS_HEADER).unwrap();
        Flow::git_in(&tmp, &board, &["init", "-q"]);
        Flow::git_in(&tmp, &board, &["add", "-A"]);
        Flow::git_in(&tmp, &board, &["commit", "-qm", "board init"]);
        Flow::git_in(&tmp, &home, &["add", "-A"]);
        Flow::git_in(&tmp, &home, &["commit", "-qm", "home"]);
        (scratch, tmp, home, board)
    }

    /// 풀 구성 — 공용 bare 와 슬롯 `work/code_1`(대여 행 verify 는 `verify` 값).
    pub fn pool(tag: &str) -> Flow {
        let (scratch, tmp, home, board) = Flow::base(tag);
        let source = tmp.join("src");
        std::fs::create_dir_all(&source).unwrap();
        Flow::git_in(&tmp, &source, &["init", "-q"]);
        std::fs::write(source.join("x.py"), "x = 1\n").unwrap();
        Flow::git_in(&tmp, &source, &["add", "-A"]);
        Flow::git_in(&tmp, &source, &["commit", "-qm", "init"]);
        let bare = home.join(".repos/code.git");
        Flow::git_in(&tmp, &tmp, &["clone", "-q", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
        std::fs::create_dir_all(bare.join("info")).unwrap();
        std::fs::write(bare.join("info/exclude"), "# pm_delegate ticket copy run-dir (engine-owned)\n/.project_manager/.local/\n").unwrap();
        let slot = home.join("work/code_1");
        Flow::git_in(&tmp, &bare, &["worktree", "add", "-q", "-b", "task/t1", slot.to_str().unwrap(), "main"]);
        std::fs::write(home.join(".gitignore"), "work/\n.repos/\n.project_manager/board/\n.project_manager/.local/\n").unwrap();
        Flow::git_in(&tmp, &home, &["commit", "-qam", "local ignore"]);
        let flow = Flow { _scratch: scratch, env: Flow::env_for(&tmp), tmp, home, board, tree: slot };
        flow.set_verify(Some("none"));
        flow
    }

    /// 임베드 구성 — PM 홈이 코드 트리이고 추적되는 `.project_manager/.gitignore` 가 `.local/` 을 숨긴다.
    pub fn embed(tag: &str) -> Flow {
        let (scratch, tmp, home, board) = Flow::base(tag);
        std::fs::write(home.join(".project_manager/.gitignore"), ".local/\n").unwrap();
        Flow::git_in(&tmp, &home, &["add", "-A"]);
        Flow::git_in(&tmp, &home, &["commit", "-qm", "ignore"]);
        Flow { _scratch: scratch, env: Flow::env_for(&tmp), tmp, tree: home.clone(), home, board }
    }

    /// 대여 기록(슬롯 행 하나, verify 값).
    pub fn set_verify(&self, verify: Option<&str>) {
        let verify = verify.map(|value| format!(", \"verify\": {}", pm_pycompat::pyjson::dumps_str(value))).unwrap_or_default();
        let json = format!(
            "{{\"leases\": [{{\"slot\": \"work/code_1\", \"repo\": \"code\", \"session\": \"t1\", \"state\": \"leased\", \"role\": \"work\"{verify}}}], \"tasks\": [{{\"name\": \"t1\"}}]}}"
        );
        std::fs::write(self.home.join(".project_manager/.local/worktree-leases.json"), json).unwrap();
    }

    pub fn call<T>(&self, git: Option<&dyn GitRunner>, body: impl FnOnce(&Ctx) -> T) -> Called<T> {
        let (out, err) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let printer = Out::new(sink(&out), sink(&err));
        let real = RealGit::new(&self.env).unwrap();
        let ctx = Ctx {
            home: pm_infra::paths::home_at(&self.home, None, None).unwrap(),
            cwd: &self.home,
            env: &self.env,
            git: git.unwrap_or(&real),
            out: &printer,
            clock: &SystemClock,
        };
        let value = body(&ctx);
        printer.flush();
        Called { value, out: out.text(), err: err.text() }
    }

    pub fn cwd(&self, ctx: &Ctx) -> Result<CopyCwd, CopyError> {
        CopyCwd::resolve(ctx, &self.tree)
    }

    pub fn prepare(&self, ticket: &str, role: &str) -> Called<Result<TicketCopyPlan, CopyError>> {
        self.prepare_with(ticket, role, None)
    }

    pub fn prepare_with(&self, ticket: &str, role: &str, reopen: Option<u64>) -> Called<Result<TicketCopyPlan, CopyError>> {
        self.call(None, |ctx| {
            let cwd = self.cwd(ctx)?;
            prepare_ticket_copy(ctx, ticket, &PrepareRequest { role, cwd: &cwd, owner_pid: None, reopen_ordinal: reopen })
        })
    }

    pub fn collect(&self, copy: &Path) -> Called<Result<TicketCollectResult, CopyError>> {
        self.call(None, |ctx| {
            let cwd = self.cwd(ctx)?;
            collect_ticket_copy(ctx, copy, &cwd)
        })
    }

    pub fn abandon(&self, copy: &Path, assume_dead: bool, superseded_by: Option<u64>, discard: Option<&str>) -> Called<Result<TicketAbandonResult, CopyError>> {
        self.call(None, |ctx| {
            let cwd = self.cwd(ctx)?;
            abandon_ticket_copy(ctx, &AbandonRequest { copy, cwd: &cwd, assume_dead, superseded_by, discard_reason: discard })
        })
    }

    pub fn record_file(&self) -> PathBuf {
        self.home.join(".project_manager/.local/delegate-rounds.jsonl")
    }

    pub fn records(&self) -> Vec<JValue> {
        std::fs::read_to_string(self.record_file()).unwrap_or_default().lines().map(|line| loads(line).unwrap()).collect()
    }

    pub fn board_log(&self) -> Vec<String> {
        self.git(&self.board, &["log", "--format=%s"]).lines().map(str::to_string).collect()
    }

    pub fn rounds_dir(&self, ticket: &str) -> PathBuf {
        self.board.join("tickets/rounds").join(ticket)
    }

    pub fn board_round(&self, ticket: &str, name: &str) -> Option<String> {
        std::fs::read_to_string(self.rounds_dir(ticket).join(name)).ok()
    }

    pub fn round_names(&self, ticket: &str) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(self.rounds_dir(ticket)).map(|entries| entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        names.sort();
        names
    }

    /// 사본 루트 아래 파일 목록(상대 경로).
    pub fn copies(&self) -> Vec<String> {
        let root = self.tree.join(".project_manager/.local/delegate-ticket-copies");
        let mut found = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path.clone());
                }
                // 묶음 폴더(`<묶음>`)는 run-dir 을 걷어도 남는다(Python 과 같다) — 목록은 그 아래만 본다.
                if dir != root {
                    found.push(path.strip_prefix(&root).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        found.sort();
        found
    }

    /// 상태 비교용 묶음 — board HEAD·상태, PM 홈 상태, 기록 바이트, 사본 목록.
    pub fn state(&self) -> (String, String, String, Option<Vec<u8>>, Vec<String>) {
        (
            self.git(&self.board, &["rev-parse", "HEAD"]),
            self.git(&self.board, &["status", "--porcelain", "--untracked-files=all"]),
            self.git(&self.home, &["status", "--porcelain", "--untracked-files=all"]),
            std::fs::read(self.record_file()).ok(),
            self.copies(),
        )
    }

    /// 사본에 산출을 덧붙인다(빈 양식과 다르게).
    pub fn fill(&self, copy: &Path, text: &str) {
        let mut body = std::fs::read_to_string(copy).unwrap();
        body.push_str(text);
        std::fs::write(copy, body).unwrap();
    }

    /// architect 라운드를 준비해 채워 돌려받는다(계약은 없음 사유, 검증 none 이라 계약이 필수가 아니다).
    pub fn architect_done(&self, ticket: &str) -> TicketCopyPlan {
        let plan = self.prepare(ticket, "architect").value.unwrap();
        self.fill(&plan.path, "\n설계 산출.\n");
        self.collect(&plan.path).value.unwrap();
        plan
    }
}

pub fn refusal<T: std::fmt::Debug>(result: Result<T, CopyError>) -> String {
    match result.unwrap_err() {
        CopyError::Delegate(error) => error.message().to_string(),
        other => panic!("위임 거절이 아니다: {other}"),
    }
}

pub fn row_text(row: &JValue, key: &str) -> String {
    match row.get(key) {
        Some(JValue::Str(text)) => text.clone(),
        Some(JValue::Int(number)) => number.to_string(),
        Some(JValue::Null) => "null".into(),
        other => format!("{other:?}"),
    }
}

#[cfg(unix)]
pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}


//! 릴리즈 시험의 바탕 — 세션 시험의 홈에 맨 원격, 통합 슬롯, 가짜 릴리즈 명령과 `gh`, 사용자의 입력을 더한다. 네트워크와 실제 원격, 실제 `gh` 를 쓰지 않는다.
#![allow(dead_code)]

use crate::common::{bare_remote, fake_exec::write_executable, Run};
use crate::delegate_support::compile_fake;
use crate::session_support::{harness_of, text, write, SessionLab, ToolRun, BRANCH, CLUSTER, TASK};
use pm_core::git_policy::{GRANT_DIR_NAME, GRANT_HEAD};
use pm_pycompat::pyjson::dumps_str;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const V: &str = "v1.0.0";
pub const GO: &str = "pm release v1.0.0";
/// 통합 슬롯.
pub const MAIN_SLOT: &str = "work/shop_2";
const SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/fake_release.rs");
/// 사람이 적은 줄, 다른 세션이 보낸 줄, `claude -p --resume` 으로 넣은 줄의 출처.
const HUMAN: &str = ", \"origin\": {\"kind\": \"human\"}, \"promptSource\": \"typed\"";
pub const PEER: &str = ", \"isMeta\": true, \"origin\": {\"kind\": \"peer\"}, \"promptSource\": \"system\"";
pub const RESUMED: &str = ", \"promptSource\": \"sdk\", \"turnOrigin\": \"sdk\"";
const LIMIT: Duration = Duration::from_secs(60);

pub struct ReleaseLab {
    pub lab: SessionLab,
    pub origin: PathBuf,
    /// 통합 브랜치.
    pub branch: String,
    /// 가짜 릴리즈 명령의 상태 폴더.
    pub state: PathBuf,
    pub pm: &'static str,
}

impl ReleaseLab {
    /// 통합 브랜치가 `release/1.0` 이고 릴리즈 명령, 전체 시험, 실제 환경 시험을 적은 홈. CI 는 적지 않는다.
    pub fn new(tag: &str) -> ReleaseLab {
        ReleaseLab::of("claude", tag, "release/1.0")
    }

    pub fn of(harness: &str, tag: &str, branch: &str) -> ReleaseLab {
        let lab = SessionLab::of(harness, tag);
        let (tmp, home) = (lab.slots.tmp.0.clone(), lab.home.clone());
        let origin = tmp.join("origin.git");
        bare_remote(&lab.slots.tmp, &origin);
        let seed = tmp.join("shop-remote");
        write(&seed.join("VERSION"), "0\n");
        lab.slots.git(&seed, &["add", "-A"]);
        lab.slots.git(&seed, &["commit", "-q", "-m", "판"]);
        let url = origin.display().to_string();
        lab.slots.git(&seed, &["push", "-q", &url, "main"]);
        if branch != "main" {
            lab.slots.git(&seed, &["push", "-q", &url, &format!("main:refs/heads/{branch}")]);
        }
        let shared = home.join(".repos/shop.git");
        lab.slots.git(&shared, &["remote", "set-url", "origin", &url]);
        lab.slots.git(&shared, &["fetch", "-q", "origin"]);

        static EXE: OnceLock<PathBuf> = OnceLock::new();
        let exe = EXE.get_or_init(|| compile_fake("fake_release", SOURCE));
        let state = tmp.join("release-state");
        std::fs::create_dir_all(&state).unwrap();
        // `lab.bin` 은 PATH 의 맨 앞이라 실제 `gh` 는 뜨지 않는다. 실제 `gh` 의 폴더를 PATH 에서 빼면 같은 폴더의 git 도 빠진다(CI 의 `/usr/bin`).
        for (name, action) in [("fake-release", ""), ("gh", " gh")] {
            if cfg!(windows) {
                std::fs::write(lab.bin.join(format!("{name}.cmd")), format!("@\"{}\" \"{}\"{action} %*\r\n", exe.display(), state.display())).unwrap();
            } else {
                write_executable(&lab.bin.join(name), format!("#!/bin/sh\nexec '{}' '{}'{action} \"$@\"\n", exe.display(), state.display()));
            }
        }

        let conf = home.join(".project_manager/local.conf");
        let text = std::fs::read_to_string(&conf).unwrap();
        std::fs::write(&conf, format!("{text}\nqa.live.cmd=fake-release live\n")).unwrap();
        for args in [
            &["config", "verify", "shop", "command: fake-release verify"][..],
            &["config", "verify", "shop", "--release", "fake-release"],
            &["config", "worktree", "add", "shop", "--user-ack", "shop"],
            &["config", "alloc", "shop", "--task", TASK],
        ] {
            lab.pm(None, args).ok();
        }
        if branch == "main" {
            // 보호 브랜치를 든 슬롯은 만들지 않는다. 받은 슬롯은 브랜치 없이 그 끝에 있다.
            lab.slots.git(&home.join(MAIN_SLOT), &["checkout", "-q", "--detach", "origin/main"]);
        } else {
            let record = lab.board().join("tickets/clusters").join(format!("{CLUSTER}.md"));
            write(&record, &format!("---\nid: {CLUSTER}\ntickets:\n- T-0001\n- T-0002\nbase_branch: {branch}\nbranch: {BRANCH}\nstatus: open\n---\n"));
            lab.commit_board("통합 브랜치");
            lab.pm(None, &["config", "task", "branch", TASK, "shop_2", branch, "--from", "main"]).ok();
        }
        let pm = lab.pm_session;
        lab.open_pm();
        ReleaseLab { lab, origin, branch: branch.into(), state, pm }
    }

    /// 사용자가 이 세션의 입력창에 한 줄을 적는다. 하네스마다의 입력 훅을 지난다.
    pub fn says(&self, session: &str, command: &str) {
        self.types(session, &format!("{GRANT_HEAD} {command}"));
    }

    /// 사용자가 이 세션의 입력창에 글을 적는다.
    pub fn types(&self, session: &str, prompt: &str) {
        self.arrives(session, prompt, HUMAN);
    }

    /// 글 하나가 이 세션에 들어온다. Claude 는 훅을 돌린 뒤 대화 기록에 출처의 칸(`source`)과 함께 적는다.
    pub fn arrives(&self, session: &str, prompt: &str, source: &str) {
        arrive(&self.lab, session, prompt, source);
    }

    /// PM 세션의 도구 명령.
    pub fn pm(&self, command: &str) -> ToolRun {
        self.lab.shell(self.pm, command)
    }

    /// 사용자의 터미널.
    pub fn terminal(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut command = self.lab.pm_command(None, args);
        command.envs(env.iter().copied());
        self.lab.run_with(command, "")
    }

    pub fn slot(&self) -> PathBuf {
        self.lab.home.join(MAIN_SLOT)
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        self.lab.slots.git(cwd, args).trim().to_string()
    }

    pub fn head(&self) -> String {
        self.git(&self.slot(), &["rev-parse", "HEAD"])
    }

    /// 원격의 ref 들. 태그는 싼 커밋도 함께 나온다.
    pub fn refs(&self) -> String {
        self.git(&self.origin, &["for-each-ref", "--format=%(refname) %(objectname) %(*objectname)"])
    }

    /// 원격의 이름이 가리키는 커밋. 없으면 None.
    pub fn at(&self, name: &str) -> Option<String> {
        let line = self.refs().lines().find(|line| line.split(' ').next() == Some(name)).map(str::to_string)?;
        let ids: Vec<&str> = line.split(' ').skip(1).filter(|id| !id.is_empty()).collect();
        ids.last().map(|id| id.to_string())
    }

    pub fn tag(&self) -> Option<String> {
        self.at("refs/tags/v1.0.0")
    }

    pub fn main(&self) -> String {
        self.at("refs/heads/main").unwrap()
    }

    /// 가짜 명령이 불린 차례. `gh` 는 그 인자까지다.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("calls")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    pub fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|line| *line == call).count()
    }

    /// 가짜 명령 하나의 종료 값을 정한다. None 이면 0 으로 돌아간다.
    pub fn ends(&self, action: &str, rc: Option<&str>) {
        let path = self.state.join(format!("{action}.rc"));
        match rc {
            Some(rc) => {
                let next = path.with_extension("next");
                std::fs::write(&next, rc).unwrap();
                std::fs::rename(&next, &path).unwrap();
            }
            None => drop(std::fs::remove_file(path)),
        }
    }

    pub fn with_ci(&self) {
        self.lab.pm(None, &["config", "verify", "shop", "--ci", "fake-release ci"]).ok();
    }

    /// 통합 슬롯의 지금 커밋에 실제 환경 시험을 적는다.
    pub fn live(&self) -> Run {
        let slot = self.slot().display().to_string();
        self.terminal(&["board", "live-test", "record", "--cwd", &slot], &[])
    }

    /// 묶음 하나가 합쳐진 것처럼 통합 브랜치에 커밋을 더해 올린다. 보호 브랜치면 이 PC 의 브랜치까지다.
    pub fn merged(&self, file: &str) -> String {
        write(&self.slot().join(file), "x\n");
        self.git(&self.slot(), &["add", "-A"]);
        self.git(&self.slot(), &["commit", "-q", "-m", &format!("묶음 {file}")]);
        if self.branch == "main" {
            self.git(&self.slot(), &["update-ref", "refs/heads/main", "HEAD"]);
        } else {
            self.git(&self.slot(), &["push", "-q", "origin", &format!("HEAD:refs/heads/{}", self.branch)]);
        }
        self.head()
    }

    /// 릴리즈 커밋이 준비되고 시험이 모두 통과해 확인만 남은 홈. 그 커밋과 확인 글을 준다.
    pub fn ready(&self) -> (String, String) {
        self.pm(GO).exits(1);
        let commit = self.head();
        assert_eq!(self.live().code, 0);
        (commit, self.settled(GO, 1))
    }

    /// CI 를 지켜보는 프로세스와 겹쳐 "도는 중" 이면 같은 줄을 다시 부른다.
    pub fn settled(&self, command: &str, code: i32) -> String {
        let started = Instant::now();
        loop {
            let run = self.pm(command);
            assert_eq!(run.denied, None);
            let run = run.run.unwrap();
            let shown = run.out + &run.err;
            if !shown.contains("도는 중이다") && !shown.contains("태그의 CI 가 끝나야") {
                assert_eq!(run.code, code, "{shown}");
                return shown;
            }
            assert!(started.elapsed() < LIMIT, "CI 가 끝나지 않는다\n{shown}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 죽은 `pm` 이 띄운 명령이 끝나 릴리즈 잠금이 풀릴 때까지 되풀이한다.
    pub fn settle_lock(&self, command: &str) -> String {
        let started = Instant::now();
        loop {
            let shown = self.pm(command).exits(1);
            if !shown.contains("다른 호출이") {
                return shown;
            }
            assert!(started.elapsed() < LIMIT, "{shown}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 확인 글에서 사용자가 적을 명령. 표시를 뗀 것이다.
    pub fn asked(shown: &str) -> String {
        shown.lines().find_map(|line| line.trim().strip_prefix(GRANT_HEAD)).unwrap_or_else(|| panic!("적을 줄이 없다\n{shown}")).trim().to_string()
    }

    /// 확인 글을 읽은 사용자가 그 줄을 그대로 적는다.
    pub fn confirms(&self, shown: &str) {
        self.says(self.pm, &ReleaseLab::asked(shown));
    }

    pub fn grants(&self) -> PathBuf {
        self.lab.home.join(".project_manager/.local").join(GRANT_DIR_NAME)
    }

    pub fn confirmation(&self) -> PathBuf {
        self.grants().join("release-shop-v1.0.0.json")
    }

    /// log 의 릴리즈 항목의 머리들.
    pub fn log(&self) -> Vec<String> {
        let text = self.log_text();
        text.lines().filter(|line| line.starts_with("## [") && line.contains("] release | ")).map(str::to_string).collect()
    }

    pub fn log_text(&self) -> String {
        std::fs::read_to_string(self.lab.home.join(".project_manager/wiki/log/current.md")).unwrap()
    }

    /// 지금 할 수 있는 일의 줄.
    pub fn next(&self) -> String {
        self.pm("pm session").ok()
    }
}

/// 사용자가 이 세션의 입력창에 한 줄을 적는다.
pub fn type_line(lab: &SessionLab, session: &str, line: &str) {
    arrive(lab, session, line, HUMAN);
}

/// 글 하나가 이 세션에 들어온다.
pub fn arrive(lab: &SessionLab, session: &str, prompt: &str, source: &str) {
    match harness_of(session).0 {
        "claude" => {
            assert_eq!(lab.hook("git-check", &lab.payload("UserPromptSubmit", session, &[("prompt", text(prompt))])).code, 0);
            let line = format!("{{\"type\": \"user\", \"message\": {{\"role\": \"user\", \"content\": {}}}{source}}}\n", dumps_str(prompt));
            std::fs::OpenOptions::new().create(true).append(true).open(lab.transcript(session)).unwrap().write_all(line.as_bytes()).unwrap();
        }
        "opencode" => drop(lab.opencode_hook("prompt", session, session, &[("prompt", text(prompt))]).exits_with(0)),
        "agy" => assert_eq!(lab.agy_turn(session, session, 0, prompt).stopped, None),
        "codex" => {
            let trigger = match source {
                HUMAN => "user",
                RESUMED => "exec",
                _ => "queue",
            };
            codex_prompt(lab, session, prompt, Some(trigger));
        }
        other => panic!("모르는 하네스: {other}"),
    }
}

/// Codex 의 입력 훅. 턴의 시작 줄은 훅이 돌기 전에 대화 기록에 적힌다. `trigger` 가 None 이면 그 줄이 없다.
pub fn codex_prompt(lab: &SessionLab, session: &str, prompt: &str, trigger: Option<&str>) -> pm_pycompat::pyjson::JValue {
    let turn = "turn-1";
    let started = trigger.map(|trigger| {
        format!("{{\"type\": \"event_msg\", \"payload\": {{\"type\": \"task_started\", \"turn_id\": \"{turn}\", \"turn_attribution\": {{\"turn_trigger\": \"{trigger}\"}}}}}}\n")
    });
    let earlier = "{\"type\": \"event_msg\", \"payload\": {\"type\": \"task_started\", \"turn_id\": \"turn-0\", \"turn_attribution\": {\"turn_trigger\": \"user\"}}}\n";
    std::fs::write(lab.transcript(session), format!("{earlier}{}{{\"type\": \"event_msg\", \"payload\": {{\"type\": \"token_count\"}}}}\n", started.unwrap_or_default())).unwrap();
    lab.codex_hook("UserPromptSubmit", session, &[("prompt", text(prompt)), ("turn_id", text(turn))])
}

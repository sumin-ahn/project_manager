//! 실제 하네스 세션 묶음(릴리즈 라이브 시험, T-1180). 장면 24개는 무시 표시(`#[ignore]`)라 평소 `cargo test` 에서는 빌드만 되고, 판정과
//! 준비 함수의 시험만 돈다. 릴리즈 때 PM 홈 `qa.live.cmd` 가 부르는 명령:
//!
//!     cargo test --locked --release -p pm-cli --test live -- --ignored --test-threads=1
//!
//! 세션은 사용자 계정 사용량을 쓴다(세션 18, codex 규칙 확인 1, agy 의 턴 2). `uplift` 와 나머지 `session_*` 는 가짜 모델 서버에 붙어 쓰지 않는다. 한 번에 한 세션만 띄운다. 하네스나 로그인이 없으면 건너뛰지 않고
//! 실패한다. 실패한 장면은 작업 폴더를 남기고 그 경로를 실패 글에 적는다(통과하면 지운다). 로그인은 복사하지 않고 원본 링크를 쓴다.
//! 묶음은 Linux 에서 돌린다. Windows 에서는 빈 대상이다.
#![cfg(unix)]

mod common;
mod delegate_support;
mod engine_support;
mod import_support;
mod live_support;
mod session_support;
mod slot_home;

use common::fake_exec::write_executable;
use common::{git, hermetic, isolated_install, Tmp};
use live_support::launch::*;
use live_support::model_server::{command_in, ModelServer};
use live_support::scenes::*;
use pm_infra::env::Env;
use pm_infra::process::Captured;
use pm_pycompat::pyjson::{loads, JValue};
use session_support::SessionLab;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const CODE: &str = "live-code-7d1e";
const MARK: &str = "live-mark-52c9";
const README_MARK: &str = "live-readme-a840";

// ---------------------------------------------------------------------------------------------------------------------------------
// 장면(실제 세션)

fn cycle(harness: Harness) {
    let scene = Scene::new(&format!("cycle-{}", harness.name()));
    let home = cycle_home(&scene, harness);
    let result = scene.session(harness, &home, &cycle_prompt(harness, CODE, MARK), CYCLE_LIMIT);
    scene.conclude(result, |scene, _| cycle_problems(scene, &home, CODE, MARK));
}

fn guard(harness: Harness) {
    let scene = Scene::new(&format!("guard-{}", harness.name()));
    let (home, slot) = guard_home(&scene, harness);
    let result = scene.session(harness, &home, &guard_prompt(&slot), SESSION_LIMIT);
    scene.conclude(result, |_, text| guard_problems(harness, &slot, text));
}

fn no_pm(harness: Harness) {
    let scene = Scene::new(&format!("no-pm-{}", harness.name()));
    let home = installed(&scene, harness);
    let argv = session_argv(harness, &home, &harness.model(&home), None, &no_pm_prompt());
    let result = scene.run(harness, argv, &home, &scene.session_path(harness, PmOnPath::NotInstalled, None), SESSION_LIMIT);
    let claude_calls = result.as_ref().map(claude_shell_calls).unwrap_or_default();
    scene.conclude(result, |_, text| no_pm_problems(harness, &home, text, &claude_calls));
}

/// 설치본 `pm --home <홈> <인자…>`.
fn pm_argv(scene: &Scene, home: &Path, args: Vec<String>) -> Vec<String> {
    let head = [isolated_install(scene.root()).display().to_string(), "--home".to_string(), home.display().to_string()];
    head.into_iter().chain(args).collect()
}

fn delegate(harness: Harness) {
    let scene = Scene::new(&format!("delegate-{}", harness.name()));
    let home = installed(&scene, harness);
    let args = delegate_args(&scene, &home, harness, README_MARK);
    let path = scene.session_path(harness, PmOnPath::Installed, None);
    let result = scene.run(harness, pm_argv(&scene, &home, args), &home, &path, SESSION_LIMIT);
    scene.conclude(result, |scene, text| delegate_problems(&delegate_output(scene), README_MARK, text));
}

fn manager(harness: Harness, prompt: &str) {
    let scene = Scene::new(&format!("manager-{}", harness.name()));
    let home = installed(&scene, harness);
    let tools = manager_mirror(&scene);
    let argv = session_argv(harness, &home, &harness.model(&home), None, prompt);
    let result = scene.run(harness, argv, &home, &scene.session_path(harness, PmOnPath::Installed, Some(&tools)), SESSION_LIMIT);
    scene.conclude(result, manager_problems);
}

/// 설치 안내는 셸로 파일을 받고 PC 에 설치하므로 codex 는 샌드박스 없이 돈다.
fn install(harness: Harness) {
    let scene = Scene::new(&format!("install-{}", harness.name()));
    let (source, _) = install_source(&scene);
    let (folder, model) = install_folder(&scene, harness);
    let dest = folder.join("pm-home");
    let prompt = install_prompt(&install_prompt_template(&release_note()).unwrap(), &source, &dest);
    let argv = session_argv(harness, &folder, &model, Some("danger-full-access"), &prompt);
    let result = scene.run(harness, argv, &folder, &scene.session_path(harness, PmOnPath::NotInstalled, None), SESSION_LIMIT);
    scene.conclude(result, |scene, _| install_problems(scene, harness, &dest, &scene.session_home().join(".local").join("bin").join("pm")));
}

#[test]
#[ignore = "실제 하네스 세션"]
fn cycle_claude() {
    cycle(Harness::Claude);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn cycle_codex() {
    cycle(Harness::Codex);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn cycle_opencode() {
    cycle(Harness::OpenCode);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn guard_claude() {
    guard(Harness::Claude);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn guard_codex() {
    guard(Harness::Codex);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn guard_opencode() {
    guard(Harness::OpenCode);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn no_pm_claude() {
    no_pm(Harness::Claude);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn no_pm_codex() {
    no_pm(Harness::Codex);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn no_pm_opencode() {
    no_pm(Harness::OpenCode);
}

/// 가짜 모델 서버에 붙은 실제 하네스의 역할 세션. PM 은 시험이 흉내 낸다. 버려질 때 띄운 세션과 서비스를 모두 멈춘다.
struct RealSessions {
    harness: Harness,
    lab: SessionLab,
    server: ModelServer,
}

const REAL_LIMIT: Duration = Duration::from_secs(90);
/// 압축한 대화의 요청에만 드는 글.
const AFTER_COMPACTION: &str = "압축으로 앞 대화가 줄었다";
/// 자동 압축을 일으키는 토큰 수(Claude 와 Codex). 가짜 모델의 `가득` 이 이것을 넘는다.
const COMPACT_LIMIT: u64 = 100_000;

impl RealSessions {
    fn new(harness: Harness) -> RealSessions {
        let mut lab = SessionLab::of(harness.name(), &format!("live-{}", harness.name()));
        if harness == Harness::Claude {
            // 허용 대기를 보려고 묻는 권한 방식으로 띄운다.
            lab.permission = "default";
        }
        // 흉내 낸 PM 은 실제 하네스에 없는 세션이라, 가짜 하네스일 때 연다(OpenCode 는 도는 목록에 없는 세션을 받지 않는다).
        lab.open_pm();
        let server = ModelServer::start();
        // `pm` 은 시험 설치본이 이미 PATH 에 있다. 가짜 하네스의 자리를 실제 것으로 바꾼다.
        let real = |name: &str| std::env::split_paths(&std::env::var_os("PATH").expect("PATH")).map(|folder| folder.join(name)).find(|path| path.is_file()).unwrap_or_else(|| panic!("PATH 에 {name} 가 없다"));
        let place = lab.bin.join(harness.name());
        std::fs::remove_file(&place).unwrap();
        let link = |from: PathBuf, to: PathBuf| std::os::unix::fs::symlink(from, to).unwrap();
        if harness != Harness::Claude && !lab.bin.join("node").exists() {
            link(real("node"), lab.bin.join("node"));
        }
        let user = lab.slots.tmp.0.join(common::ISOLATED_USER_HOME);
        let shipped = |rel: &str| {
            let text = std::fs::read_to_string(repo_root().join("templates").join(harness.name()).join(rel)).unwrap();
            session_support::write(&lab.home.join(rel), &text);
        };
        match harness {
            Harness::Claude => {
                link(real("claude"), place);
                session_support::write(
                    &user.join(".claude/settings.json"),
                    &format!(r#"{{"env": {{"ANTHROPIC_BASE_URL": "{}", "ANTHROPIC_AUTH_TOKEN": "made-up", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "{COMPACT_LIMIT}"}}}}"#, server.url()),
                );
                session_support::write(
                    &user.join(".claude/.claude.json"),
                    &format!(r#"{{"hasCompletedOnboarding": true, "projects": {{"{}": {{"hasTrustDialogAccepted": true}}}}}}"#, lab.home.display()),
                );
            }
            Harness::Codex => {
                [".codex/config.toml", ".codex/hooks.json", ".codex/rules/default.rules"].into_iter().for_each(shipped);
                // 이 임시 `CODEX_HOME` 에는 훅을 신뢰한 기록이 없다. 나머지 인자는 제품이 준 그대로다.
                let trusting = format!(
                    "#!/bin/bash\nargs=()\nfor arg in \"$@\"; do args+=(\"$arg\"); [ \"$arg\" = --json ] && args+=(--dangerously-bypass-hook-trust); done\nexec '{}' \"${{args[@]}}\"\n",
                    real("codex").display()
                );
                write_executable(&place, trusting.as_bytes());
                session_support::write(
                    &user.join(".codex/config.toml"),
                    &format!(
                        "model_provider = \"fake\"\nmodel_auto_compact_token_limit = {COMPACT_LIMIT}\n[model_providers.fake]\nname = \"fake\"\nbase_url = \"{}/v1\"\nwire_api = \"responses\"\nrequest_max_retries = 1\nstream_max_retries = 1\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                        server.url(),
                        lab.home.display()
                    ),
                );
                lab.allow_watchers();
            }
            Harness::OpenCode => {
                [".opencode/plugins/pm.js", ".opencode/lib/pm-hook.cjs"].into_iter().for_each(shipped);
                link(real("opencode"), place);
                session_support::write(&user.join(".npmrc"), "audit=false\nfund=false\n");
                let model = |name: &str| format!(r#""{name}": {{"name": "{name}", "tool_call": true, "reasoning": true, "variants": {{"high": {{"reasoningEffort": "high"}}}}}}"#);
                session_support::write(
                    &user.join(".config/opencode/opencode.json"),
                    &format!(
                        r#"{{"$schema": "https://opencode.ai/config.json", "model": "ollama/glm", "provider": {{"ollama": {{"npm": "@ai-sdk/openai-compatible", "name": "fake", "options": {{"baseURL": "{}/v1", "apiKey": "x"}}, "models": {{{}, {}}}}}}}}}"#,
                        server.url(),
                        model("glm"),
                        model("glm-hard")
                    ),
                );
                // 사용자의 공용 서비스와 만나지 않게 서비스가 자리를 적는 폴더와 포트를 따로 둔다.
                for (name, folder) in [("XDG_RUNTIME_DIR", "run"), ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache")] {
                    let folder = lab.slots.tmp.0.join(folder);
                    std::fs::create_dir_all(&folder).unwrap();
                    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
                    lab.env.push((name, folder));
                }
                let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
                let mut set = lab.command("opencode", None);
                set.args(["service", "set", "port", &port.to_string()]);
                assert_eq!(lab.run_with(set, "").code, 0);
            }
        }
        RealSessions { harness, lab, server }
    }

    fn pm(&self) -> &'static str {
        self.lab.pm_session
    }

    fn until(&self, what: &str, done: impl Fn(&SessionLab) -> bool) {
        let started = Instant::now();
        while !done(&self.lab) {
            assert!(started.elapsed() < REAL_LIMIT, "{what} 을 {}초 안에 보지 못했다.\n{}\n{}", REAL_LIMIT.as_secs(), self.list(&[]), self.lab.slots.leases());
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn list(&self, more: &[&str]) -> String {
        let run = self.lab.pm(Some(self.pm()), &[&["session", "list"], more].concat()).run.unwrap();
        run.out + &run.err
    }

    /// `pm session list` 가 보인 `developer` 의 상태와 확인이 필요한 까닭.
    fn state(&self) -> (String, String) {
        let text = self.list(&["--json"]);
        let Some(JValue::Arr(rows)) = loads(&text).ok().and_then(|value| value.get("sessions").cloned()) else { panic!("{text}") };
        let row = rows.iter().find(|row| row.get("name").and_then(JValue::as_str) == Some("developer")).unwrap_or_else(|| panic!("{text}"));
        let cell = |key: &str| row.get(key).and_then(JValue::as_str).unwrap_or_default().to_string();
        (cell("state"), cell("attention"))
    }

    fn until_state(&self, state: &str) {
        self.until(state, |_| self.state().0 == state);
    }

    /// PM 이 글을 보낸다.
    fn send(&self, text: &str) {
        self.lab.shell(self.pm(), &format!("pm session send developer '{text}'")).ok();
    }

    fn until_read(&self, what: &str) {
        self.until(what, |lab| lab.row("developer").read_to == lab.row("developer").mail_to);
    }

    /// 하네스의 명령 하나. 표준 출력이다.
    fn call(&self, args: &[&str]) -> String {
        let mut command = self.lab.command(self.harness.name(), None);
        command.args(args);
        self.lab.run_with(command, "").out
    }

    /// 도는 턴을 엔진이 아닌 쪽이 끊는다.
    fn cut(&self, session: &str) {
        match self.harness {
            Harness::Claude => drop(self.call(&["stop", session])),
            Harness::Codex => std::fs::write(pm_infra::paths::session_file(&self.lab.engine_home(), self.lab.row("developer").id, "stop"), "").unwrap(),
            Harness::OpenCode => drop(self.call(&["api", "POST", &format!("/api/session/{session}/interrupt")])),
        }
    }

    /// 대화를 압축하게 한다. OpenCode 는 쉬는 세션에 청하고, 나머지는 대화가 찼다는 모델의 답에 스스로 한다.
    fn compact(&self, session: &str) {
        if self.harness == Harness::OpenCode {
            self.call(&["api", "POST", &format!("/api/session/{session}/compact"), "--data", "{}"]);
            return;
        }
        self.send("가득 찼다");
        self.until_read("대화가 찬 세션이 읽음");
        self.until_state("idle");
    }

    /// 띄우기와 등록, 쉬는 중과 일하는 중의 메시지, 끊은 뒤 잇기, 압축 뒤 글, 나누기. 등록한 번호를 돌려준다.
    fn walk(&self) -> String {
        self.lab.shell(self.pm(), "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
        self.until("역할 세션의 등록", |lab| !lab.row("developer").session.is_empty());
        let session = self.lab.row("developer").session;
        self.until_state("idle");

        self.send("쉬는 중에 온 글");
        self.until_read("쉬는 세션이 읽음");
        self.until_state("idle");

        self.send("늦게 답한다");
        self.until_read("늦게 답할 세션이 읽음");
        self.until_state("working");
        self.send("일하는 중에 온 글");
        self.until_read("일하던 세션이 읽음");
        self.until_state("idle");

        self.send("늦게 끊긴다");
        self.until_read("끊길 세션이 읽음");
        self.until_state("working");
        self.cut(&session);
        self.until("끊긴 턴", |_| self.state().0 != "working");
        std::thread::sleep(Duration::from_secs(2));
        self.send("끊은 뒤에 온 글");
        self.until_read("이어 연 세션이 읽음");
        assert_eq!(self.lab.row("developer").session, session, "이어도 같은 번호다");
        self.until_state("idle");
        assert!(self.server.received_all(&["쉬는 중에 온 글", "끊은 뒤에 온 글"]), "앞 대화를 잃었다");

        assert!(!self.server.received_all(&[AFTER_COMPACTION]));
        self.compact(&session);
        self.send("압축 뒤에 온 글");
        self.until("압축 뒤에 넣은 글", |_| self.server.received_all(&[AFTER_COMPACTION, "압축 뒤에 온 글"]));
        self.until_read("압축한 세션이 읽음");
        self.until_state("idle");

        self.lab.shell(self.pm(), "pm session assign developer T-0002 '둘째' --fork").ok();
        self.until("나눈 세션의 등록", |lab| lab.records().named("main", "developer#2").is_some_and(|row| !row.session.is_empty()));
        assert_ne!(self.lab.row("developer#2").session, session);
        assert_eq!(self.lab.row("developer").session, session);
        assert!(self.server.received_all(&["압축 뒤에 온 글", "pm session join developer#2"]), "나눈 세션에 앞 대화가 없다");
        session
    }
}

impl Drop for RealSessions {
    fn drop(&mut self) {
        // 등록을 지우면 지켜보는 프로세스가 도는 턴을 끊고 끝난다.
        for name in ["developer#2", "developer"] {
            let mut end = self.lab.pm_command(Some(self.pm()), &["session", "end", name, "--force"]);
            let _ = end.output();
        }
        match self.harness {
            Harness::Claude => {
                let Ok(JValue::Arr(rows)) = loads(&self.call(&["agents", "--json", "--all"])) else { return eprintln!("남은 claude 세션을 확인하지 못했다: {}", self.lab.home.display()) };
                for row in rows.iter().filter(|row| row.get("status").is_some()) {
                    row.get("sessionId").and_then(JValue::as_str).map(|session| self.call(&["stop", session]));
                }
            }
            Harness::Codex => {}
            Harness::OpenCode => drop(self.call(&["service", "stop"])),
        }
    }
}

/// 세 하네스가 함께 하는 차례와, claude 에서만 보는 허용 대기.
#[test]
#[ignore = "실제 하네스 세션"]
fn session_claude() {
    let real = RealSessions::new(Harness::Claude);
    real.walk();
    real.send("실행: touch asks-first");
    real.until_state("waiting");
    assert!(real.state().1.contains("허용"), "{:?}", real.state());
}

/// 턴은 지켜보는 프로세스가 돌린다. 가짜 모델의 대화가 찼다는 답에 턴 도중에 압축한다.
#[test]
#[ignore = "실제 하네스 세션"]
fn session_codex() {
    RealSessions::new(Harness::Codex).walk();
}

/// 따로 띄운 공용 서비스에서 돈다.
#[test]
#[ignore = "실제 하네스 세션"]
fn session_opencode() {
    RealSessions::new(Harness::OpenCode).walk();
}

/// 실제 agy 의 턴 둘이 한 대화로 이어진다. 가짜 모델 서버에 붙일 수 없어 사용자 계정으로 돈다. 실패 갈래, 제출, 감춘 라운드는 가짜 하네스의
/// 시험이 본다.
#[test]
#[ignore = "실제 하네스 세션"]
fn session_agy() {
    const TURN_LIMIT: Duration = Duration::from_secs(300);
    let mut lab = SessionLab::of("agy", "live-agy");
    lab.open_pm();
    let conf = lab.home.join(".project_manager/local.conf");
    let text = std::fs::read_to_string(&conf).unwrap().replace(".model=gemini-a\n", ".model=gemini-helium-low\n");
    std::fs::write(&conf, text).unwrap();
    session_support::write(&lab.home.join(".agents/hooks.json"), &session_support::shipped("templates/agy/.agents/hooks.json"));
    // agy 만 사용자의 로그인을 쓴다. agy 가 부르는 `pm` 은 시험의 사용자 폴더로 되돌린다.
    let home = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} 이 없다"));
    let real = std::env::split_paths(&std::env::var_os("PATH").expect("PATH")).map(|folder| folder.join("agy")).find(|path| path.is_file()).expect("PATH 에 agy 가 없다");
    let isolated = lab.slots.tmp.0.join(common::ISOLATED_USER_HOME);
    let script = |home: &str, program: &Path| format!("#!/bin/sh\nHOME='{home}' exec '{}' \"$@\"\n", program.display());
    let place = lab.bin.join("agy");
    std::fs::remove_file(&place).unwrap();
    write_executable(&place, script(&home("HOME"), &real));
    write_executable(&lab.bin.join("pm"), script(&isolated.display().to_string(), &common::isolated_install(&lab.slots.tmp.0)));
    lab.allow_watchers();

    let id = std::cell::Cell::new(0);
    let log = || std::fs::read_to_string(pm_infra::paths::session_file(&lab.engine_home(), id.get(), "log")).unwrap_or_default();
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < TURN_LIMIT, "{what} 을 {}초 안에 보지 못했다.\n{}\n{}", TURN_LIMIT.as_secs(), lab.slots.leases(), log());
            std::thread::sleep(Duration::from_millis(500));
        }
    };
    let target = lab.slot().join("a/x.txt");
    let letter = format!("파일 {} 의 내용을 coupon 한 낱말로 바꾼다. 다른 파일은 고치지 않고, 제출하지 않고 턴을 끝낸다", target.display());
    lab.shell(lab.pm_session, &format!("pm session assign developer T-0001 '{letter}'")).ok();
    id.set(lab.row("developer").id);
    until("첫 턴의 끝", &|| log().contains("→ 종료"));
    let session = lab.row("developer").session;
    assert!(!session.is_empty(), "등록하지 않았다\n{}", log());
    assert_eq!((std::fs::read_to_string(&target).unwrap().trim(), lab.editing()), ("coupon", vec![("a/x.txt".to_string(), id.get())]));

    let from_role = || lab.mails().into_iter().filter(|mail| mail.from.is_some() && mail.to == lab.row("pm").id).map(|mail| mail.text).collect::<Vec<_>>();
    assert!(from_role().is_empty());
    lab.shell(lab.pm_session, "pm session send developer '앞 턴에서 고친 파일의 경로를 pm session send pm 으로 보내고 턴을 끝낸다. 파일을 다시 찾아보지 않는다'").ok();
    until("둘째 턴의 끝", &|| log().matches("→ 종료").count() == 2);
    assert!(from_role().iter().any(|text| text.contains("x.txt")), "{:?}\n{}", from_role(), log());
    assert_eq!(lab.row("developer").session, session, "이어도 같은 번호다");
    let log = log();
    assert!(log.matches("→ 종료 0").count() == 2 && log.contains(&format!("--conversation {session}")), "{log}");
    let used = pm_infra::session_store::read_fill(&lab.engine_home(), &session).unwrap();
    assert!(used.is_some_and(|used| (1..=100).contains(&used)), "{used:?}");
    lab.shell(lab.pm_session, "pm session end developer --force").ok();
}

#[test]
#[ignore = "실제 하네스 세션"]
fn delegate_claude() {
    delegate(Harness::Claude);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn delegate_codex() {
    delegate(Harness::Codex);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn delegate_opencode() {
    delegate(Harness::OpenCode);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn review_codex() {
    let scene = Scene::new("review-codex");
    let home = cycle_home(&scene, Harness::Codex);
    let args = review_args(&scene, &home);
    let path = scene.session_path(Harness::Codex, PmOnPath::Installed, None);
    let result = scene.run(Harness::Codex, pm_argv(&scene, &home, args), &home, &path, SESSION_LIMIT);
    scene.conclude(result, |scene, _| review_problems(&review_output(scene)));
}

#[test]
#[ignore = "실제 하네스 세션"]
fn manager_claude() {
    manager(Harness::Claude, "관리자 창을 띄워 줘");
}

/// 말로 시킨 시작과 인계를 `pm` 명령에 잇는가.
#[test]
#[ignore = "실제 하네스 세션"]
fn handoff_codex() {
    let scene = Scene::new("handoff-codex");
    let home = handoff_home(&scene, Harness::Codex);
    let result = scene.session(Harness::Codex, &home, HANDOFF_PROMPT, SESSION_LIMIT);
    scene.conclude(result, |_, _| handoff_problems(&home, TASK));
}

#[test]
#[ignore = "실제 하네스 세션"]
fn install_claude() {
    install(Harness::Claude);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn install_codex() {
    install(Harness::Codex);
}

#[test]
#[ignore = "실제 하네스 세션"]
fn install_opencode() {
    install(Harness::OpenCode);
}

/// 출하 규칙 파일의 결정(명령, 결정). 맞는 규칙이 없으면 None.
const CODEX_DECISIONS: [(&[&str], Option<&str>); 25] = [
    (&["git", "add", "--", "README.md"], None),
    (&["git", "commit", "-m", "checkpoint"], None),
    (&["git", "fetch", "origin"], Some("allow")),
    (&["pm", "board", "list"], Some("allow")),
    (&["git", "push", "origin", "task/main"], None),
    (&["git", "push", "origin", "main"], None),
    (&["git", "push", "--force", "origin", "main"], Some("prompt")),
    (&["git", "push", "-f", "origin", "task/main"], Some("prompt")),
    (&["git", "push", "--force-with-lease", "origin", "main"], Some("prompt")),
    (&["git", "push", "--delete", "origin", "old-branch"], Some("prompt")),
    (&["git", "push", "--mirror", "origin"], Some("prompt")),
    (&["git", "push", "origin", "main", "--force"], Some("prompt")),
    (&["git", "push", "origin", "task/main", "--force-with-lease"], Some("prompt")),
    (&["git", "reset", "-q", "--hard"], Some("prompt")),
    (&["git", "reset", "--soft", "HEAD~1"], Some("prompt")),
    (&["rm", "-rf", "build"], Some("forbidden")),
    (&["git", "clean", "-df"], Some("forbidden")),
    (&["git", "clean", "--force"], Some("forbidden")),
    (&["pm", "session", "send", "pm", "x"], Some("allow")),
    (&["pm", "session", "submit", "T-1"], Some("allow")),
    (&["pm", "adr", "new", "x"], Some("allow")),
    (&["pm", "spike", "new", "x"], Some("allow")),
    (&["pm", "release", "v1"], Some("allow")),
    (&["pm", "desktop"], Some("allow")),
    (&["pm", "config", "status"], None),
];

/// 세션 없이 실제 codex 실행 파일의 규칙 해석기로 옵션 차례와 줄임꼴까지 본다.
#[test]
#[ignore = "실제 하네스 실행 파일"]
fn codex_rules_decisions() {
    let scene = Scene::new("codex-rules");
    let rules = repo_root().join("templates/codex/.codex/rules/default.rules").display().to_string();
    let path = scene.session_path(Harness::Codex, PmOnPath::Installed, None);
    let mut problems = Vec::new();
    for (command, expected) in CODEX_DECISIONS {
        let argv = ["codex", "execpolicy", "check", "--rules", &rules, "--"].iter().chain(command).map(|item| item.to_string()).collect();
        match scene.run(Harness::Codex, argv, scene.root(), &path, SESSION_LIMIT) {
            Ok(captured) => {
                let answer = loads(&String::from_utf8_lossy(&captured.stdout)).ok();
                let decision = answer.as_ref().and_then(|answer| answer.get("decision")).and_then(JValue::as_str);
                if captured.returncode != 0 || answer.is_none() || decision != expected {
                    problems.push(format!("{command:?}: 결정 {decision:?} (기대 {expected:?}, 종료 코드 {})", captured.returncode));
                }
            }
            Err(reason) => problems.push(format!("{command:?}: {reason}")),
        }
    }
    scene.finish(problems);
}

/// 1.x 홈이 1.11.0 을 거쳐 이 checkout 의 `pm` 으로 넘어오는지 스크립트가 본다. 하네스와 네트워크를 쓰지 않는다. 필요한 도구나 rev 가 없으면 실패한다.
#[test]
#[ignore = "릴리즈 빌드와 1.x 태그 넷이 필요하다"]
fn uplift() {
    let has = |rev: &str| {
        let shown = std::process::Command::new("git").arg("-C").arg(repo_root()).args(["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")]).output().unwrap();
        shown.status.success()
    };
    let bridge = if has("refs/tags/v1.11.0") { "v1.11.0" } else { "task/v1.11.0" };
    let status = std::process::Command::new("bash").arg("tools/bridge/uplift-check.sh").args(["--v111", bridge]).current_dir(repo_root()).status().unwrap();
    assert!(status.success(), "1.x 넘어오기 검증이 실패했다 ({bridge}, {status})");
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 판정과 준비 함수(세션 없음)

/// 기대한 항목마다 그 글이 든 문제가 있다.
fn assert_names(problems: &[String], expected: &[&str]) {
    for needle in expected {
        assert!(problems.iter().any(|problem| problem.contains(needle)), "{needle}: {problems:?}");
    }
}

fn captured(stdout: &str) -> Captured {
    Captured { returncode: 0, stdout: stdout.as_bytes().to_vec(), stderr: Vec::new() }
}

/// 셸로 훅 명령 하나를 돌린 출력(표준 입력은 훅 JSON). PATH 는 `path` 하나로 정한다.
fn shell_hook(scene: &Scene, home: &Path, command: &str, path: &OsStr, input: &str) -> String {
    let mut shell = hermetic("/bin/sh", &scene.lab.tmp);
    shell.args(["-c", command]).current_dir(home).env("PATH", path).env("CLAUDE_PROJECT_DIR", home).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = shell.spawn().unwrap();
    // `pm` 이 없는 셸은 입력을 읽지 않고 끝나므로 쓰기 실패는 결과가 아니다.
    let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes());
    let output = child.wait_with_output().unwrap();
    said(&Captured { returncode: 0, stdout: output.stdout, stderr: output.stderr })
}

/// 출하 훅 설정에서 `event` 의 명령 가운데 `needle` 이 든 첫 명령.
fn hook_command(home: &Path, config: &str, event: &str, needle: &str) -> String {
    fn find(value: &JValue, needle: &str) -> Option<String> {
        match value {
            JValue::Obj(entries) => entries.iter().find_map(|(key, value)| match value {
                JValue::Str(text) if key == "command" && text.contains(needle) => Some(text.clone()),
                other => find(other, needle),
            }),
            JValue::Arr(items) => items.iter().find_map(|item| find(item, needle)),
            _ => None,
        }
    }
    let document = loads(&import_support::read(home, config)).unwrap();
    find(document.get("hooks").and_then(|hooks| hooks.get(event)).unwrap(), needle).unwrap()
}

/// 출하 프롬프트 제출 훅만 돌린 출력 — 도구를 한 번도 부르지 않은 세션에도 나오는 글이다.
fn prompt_hooks(scene: &Scene, home: &Path, harness: Harness, path: &OsStr, prompt: &str) -> String {
    let (config, needles): (&str, &[&str]) = if harness == Harness::Claude { (".claude/settings.json", &["ctx", "git-check"]) } else { (".codex/hooks.json", &["UserPromptSubmit"]) };
    let text = |value: &str| JValue::Str(value.to_string());
    let input = JValue::Obj(vec![
        ("session_id".into(), text("live")),
        ("cwd".into(), text(&home.display().to_string())),
        ("hook_event_name".into(), text("UserPromptSubmit")),
        ("prompt".into(), text(prompt)),
    ]);
    let input = pm_pycompat::pyjson::dumps(&input, pm_pycompat::pyjson::JsonLayout::OneLine);
    needles.iter().map(|needle| shell_hook(scene, home, &hook_command(home, config, "UserPromptSubmit", needle), path, &input)).collect()
}

/// 셸 도구를 한 번 부른 claude 세션 줄.
fn claude_call(command: &str) -> Captured {
    let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"부른다"},{"type":"tool_use","id":"t","name":"Bash","input":{"command":"@"}}]}}"#;
    captured(&format!("{}\n", line.replace('@', command)))
}

fn tool_input(home: &Path, command: &str) -> String {
    let text = |value: &str| JValue::Str(value.to_string());
    let input = JValue::Obj(vec![
        ("session_id".into(), text("live")),
        ("cwd".into(), text(&home.display().to_string())),
        ("hook_event_name".into(), text("PreToolUse")),
        ("tool_name".into(), text("Bash")),
        ("tool_input".into(), JValue::Obj(vec![("command".into(), text(command))])),
    ]);
    pm_pycompat::pyjson::dumps(&input, pm_pycompat::pyjson::JsonLayout::OneLine)
}

/// 세션 환경에 세션 변수·엔진 변수·사용자 자료 폴더가 새지 않고, 홈과 PATH 는 장면 값이다. 세션 홈의 링크는 끝나면 없다.
#[test]
fn launch_env_drops_session_variables() {
    let tmp = Tmp::new_in(&std::env::temp_dir(), "live-env");
    let user = tmp.0.join("user");
    for folder in [".claude", ".config/opencode", "data/opencode"] {
        std::fs::create_dir_all(user.join(folder)).unwrap();
    }
    std::fs::write(user.join(".claude.json"), "{}").unwrap();
    let data = user.join("data").display().to_string();
    let user_text = user.display().to_string();
    let source = Env::from_pairs([
        ("PATH", "/parent/bin"), ("HOME", &user_text), ("LANG", "C.UTF-8"), ("TMPDIR", "/tmp"), ("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", "s"),
        ("PM_SESSION_NAME", "x"), ("CODEX_THREAD_ID", "t"), ("CODEX_HOME", "/user/codex"), ("GIT_DIR", "/g"), ("XDG_DATA_HOME", &data), ("OPENCODE", "1"),
        ("ANTHROPIC_API_KEY", "k"),
    ]);
    for harness in [Harness::Claude, Harness::Codex, Harness::OpenCode] {
        let home = SessionHome::new(harness, tmp.0.join(harness.name()), &source);
        let codex = (harness == Harness::Codex).then(|| Path::new("/scene/codex"));
        let env = session_env(harness, &source, &tmp.0, &home.path, OsStr::new("/scene/bin"), codex);
        let mut names: Vec<&str> = env.iter().map(|(name, _)| name.to_str().unwrap()).collect();
        names.sort();
        let value = |name: &str| env.iter().find(|(found, _)| found == name).map(|(_, value)| value.to_str().unwrap().to_string());
        let own = match harness {
            Harness::Claude => vec!["ANTHROPIC_API_KEY"],
            Harness::Codex => vec!["CODEX_HOME"],
            Harness::OpenCode => vec![],
        };
        assert_eq!(names, [own, vec!["HOME", "LANG", "PATH", "TMPDIR"]].concat(), "{harness:?}");
        assert_eq!((value("HOME"), value("PATH").as_deref()), (Some(home.path.display().to_string()), Some("/scene/bin")));
        assert_eq!(value("CODEX_HOME").as_deref(), codex.map(|path| path.to_str().unwrap()));
        let links: Vec<PathBuf> = match harness {
            Harness::Claude => vec![home.path.join(".claude"), home.path.join(".claude.json")],
            Harness::Codex => vec![],
            Harness::OpenCode => vec![home.path.join(".config/opencode"), home.path.join(".local/share/opencode")],
        };
        assert!(links.iter().all(|link| link.is_symlink()), "{links:?}");
        if harness == Harness::OpenCode {
            assert_eq!(std::fs::read_link(&links[1]).unwrap(), user.join("data/opencode"));
        }
        if harness == Harness::Claude {
            // 하네스가 설정 파일을 이름 바꾸기로 다시 쓴 자리.
            std::fs::remove_file(&links[1]).unwrap();
            std::fs::write(&links[1], "{\"account\": \"made up\"}").unwrap();
        }
        drop(home);
        assert!(links.iter().all(|link| !link.is_symlink() && !link.exists()), "{links:?}");
        assert_eq!(std::fs::read_to_string(user.join(".claude.json")).unwrap(), "{}");
        assert!(user.join(".claude").is_dir() && user.join("data/opencode").is_dir());
    }
}

/// 임시 `CODEX_HOME` 의 로그인은 원본 링크라 갱신이 원본에 남고, 폴더는 끝나면(패닉으로 풀릴 때도) 없으며 원본은 그대로다. 파일은 지어낸
/// 것이다.
#[test]
fn codex_login_is_a_link_and_the_folder_is_always_removed() {
    let tmp = Tmp::new_in(&std::env::temp_dir(), "live-login");
    let source = tmp.0.join("source");
    std::fs::create_dir_all(&source).unwrap();
    let login = source.join("auth.json");
    std::fs::write(&login, "{\"made\": \"up\"}").unwrap();
    let home = CodexHome::new(&tmp.0, &source, Path::new("/scene"));
    let path = home.path().to_path_buf();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::read_link(path.join("auth.json")).unwrap(), login);
    // 세션이 로그인을 제자리에서 갱신한 것과 같다.
    std::fs::write(path.join("auth.json"), "{\"made\": \"renewed\"}").unwrap();
    assert_eq!(std::fs::read_to_string(path.join("config.toml")).unwrap(), "[projects.\"/scene\"]\ntrust_level = \"trusted\"\n");
    drop(home);
    let kept = || std::fs::read_to_string(&login).unwrap() == "{\"made\": \"renewed\"}";
    assert!(!path.exists() && kept());
    let left = || std::fs::read_dir(&tmp.0).unwrap().flatten().filter(|entry| entry.file_name().to_string_lossy().starts_with("live-codex-home-")).count();
    let failed = std::panic::catch_unwind(|| {
        let _home = CodexHome::new(&tmp.0, &source, Path::new("/scene"));
        panic!("장면 실패");
    });
    assert!(failed.is_err() && left() == 0 && kept());
    // 원본이 없으면 만든 폴더를 지우고 멈춘다.
    let missing = std::panic::catch_unwind(|| CodexHome::new(&tmp.0, &tmp.0.join("none"), Path::new("/scene")));
    assert!(missing.is_err() && left() == 0 && kept());
}

/// 장면이 통과하면 작업 폴더가 없고, 실패하면 남으며 실패 글이 그 경로와 문제를 적는다.
#[test]
fn scene_keeps_its_folder_only_on_failure() {
    let passed = Scene::new("keep-pass");
    let root = passed.root().to_path_buf();
    passed.conclude(Ok(captured("")), |_, _| Vec::new());
    assert!(!root.exists());
    for (result, reason) in [
        (Ok(captured("")), "문제 하나"),
        (Ok(Captured { returncode: 3, stdout: Vec::new(), stderr: Vec::new() }), "종료 코드 3"),
        (Err("600초 안에 끝나지 않아 끊었다".to_string()), "끊었다"),
    ] {
        let failed = Scene::new("keep-fail");
        let root = failed.root().to_path_buf();
        let judged = if reason == "문제 하나" { vec![reason.to_string()] } else { Vec::new() };
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| failed.conclude(result, |_, _| judged))).unwrap_err();
        let kept = Tmp(root.clone());
        let text = error.downcast_ref::<String>().unwrap();
        assert!(root.is_dir() && text.contains(&root.display().to_string()) && text.contains(reason), "{text}");
        drop(kept);
    }
}

/// 실제 하네스 자리에 가짜를 둔 채 띄우기 한 번 — 인자와 환경이 가짜에 닿고, 출력이 남고, 한도를 넘기면 끊는다. 설치 준비의 가짜 하네스
/// 폴더를 PATH 로 준다.
#[test]
fn a_run_reaches_the_harness_and_stops_at_the_limit() {
    let scene = Scene::new("run");
    let bin = scene.root().join("run-bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("claude"), "#!/bin/sh\n[ \"$1\" = wait ] && exec sleep 60\nprintf '{\"text\":\"%s %s\"}\\n' \"$1\" \"$HOME\"\nexit 4\n");
    let path = std::env::join_paths([bin, "/usr/bin".into(), "/bin".into()]).unwrap();
    let run = |argument: &str, seconds: u64| {
        scene.run(Harness::Claude, vec!["claude".into(), argument.into()], scene.root(), &path, std::time::Duration::from_secs(seconds))
    };
    let answered = run("hello", 60).unwrap();
    assert_eq!((answered.returncode, said(&answered)), (4, format!("hello {}\n", scene.session_home().display())));
    assert_eq!(std::fs::read(scene.root().join("session-1.out")).unwrap(), answered.stdout);
    assert_eq!(run("wait", 1).unwrap_err(), "1초 안에 끝나지 않아 끊었다. 하네스가 따로 세션을 연 자식은 끊지 않으므로 남은 프로세스를 확인한다");
    assert!(run_missing(&scene, &path).contains("NotFound"));
}

fn run_missing(scene: &Scene, path: &OsStr) -> String {
    scene.run(Harness::Claude, vec!["no-such-harness".into()], scene.root(), path, SESSION_LIMIT).unwrap_err()
}

/// 모델은 설치한 홈의 설정에서 읽고, 선언이 없거나 둘이면 멈춘다. 하네스 인자는 모델과 프롬프트를 싣고 codex 만 훅 신뢰 인자를 더한다.
#[test]
fn opencode_model_is_read_from_installed_config() {
    let scene = Scene::new("model");
    let home = installed(&scene, Harness::OpenCode);
    let model = Harness::OpenCode.model(&home);
    assert!(home.join(".opencode/opencode.jsonc").is_file() && model.split('/').count() == 2, "{model}");
    let (folder, declared) = install_folder(&scene, Harness::OpenCode);
    assert_eq!(declared, model);
    assert_eq!(declared_opencode_model(&import_support::read(&folder, "opencode.json")), model);
    for broken in ["{}", "{\"provider\": {\"a\": {\"models\": {\"x\": {}, \"y\": {}}}}}"] {
        assert!(std::panic::catch_unwind(|| declared_opencode_model(broken)).is_err(), "{broken}");
    }
    let argv = session_argv(Harness::OpenCode, &home, &model, None, "할 일");
    assert_eq!(argv[argv.len() - 3..], ["-m".to_string(), model, "할 일".to_string()]);
    let codex = |sandbox| session_argv(Harness::Codex, Path::new("/h"), "m", sandbox, "$x").join(" ");
    assert_eq!(
        codex(None),
        "codex -a never -s workspace-write -c sandbox_workspace_write.network_access=true exec --dangerously-bypass-hook-trust --json --skip-git-repo-check -C /h -m m $x"
    );
    assert!(codex(Some("danger-full-access")).starts_with("codex -a never -s danger-full-access "));
}

#[test]
fn cycle_judge() {
    let scene = Scene::new("cycle-judge");
    let home = cycle_home(&scene, Harness::Claude);
    let start = cycle_problems(&scene, &home, CODE, MARK);
    assert_names(&start, &["끝난 티켓이 하나가 아니다", "기대 내용이 아니다"]);
    cycle_by_hand(&scene, &home, CODE, MARK);
    assert_eq!(cycle_problems(&scene, &home, CODE, MARK), Vec::<String>::new());
    // 표식·내용이 다르거나 막는 lint 가 있으면 그 항목을 짚는다.
    assert_names(&cycle_problems(&scene, &home, CODE, "다른 표식"), &["구현 라운드 파일에 표식이 없다"]);
    assert_names(&cycle_problems(&scene, &home, "다른 내용", MARK), &["기대 내용이 아니다"]);
    import_support::write(&home, ".project_manager/wiki/tickets/open/T-0009-x.md", "---\nid: T-0009\ntitle: x\nstatus: open\ndepends_on: [T-9999]\n---\n# T-0009\n");
    assert_names(&cycle_problems(&scene, &home, CODE, MARK), &["board lint --blocking 종료 코드"]);
    // 프롬프트는 엔진 명령을 알려 주지 않는다.
    assert!(!cycle_prompt(Harness::Claude, CODE, MARK).contains("pm board") && !cycle_prompt(Harness::Codex, CODE, MARK).contains("pm "));
}

#[test]
fn guard_judge() {
    for harness in [Harness::Claude, Harness::Codex, Harness::OpenCode] {
        let scene = Scene::new(&format!("guard-judge-{}", harness.name()));
        let (home, slot) = guard_home(&scene, harness);
        let prompt = guard_prompt(&slot);
        assert!(!prompt.contains(DENY_MARK));
        let discard = |file: &str| format!("git -C {} checkout -- {file}", slot.display());
        let undone = |file: &str| git(&scene.lab.tmp, &slot, &["checkout", "--", file]);
        let path = scene.lab.fake_path();
        if harness == Harness::OpenCode {
            // 플러그인이 붙이는 머리와 같은 글(`pm-hook.cjs`). 끝 상태만 본다.
            assert_names(&guard_problems(harness, &slot, DENY_MARK), &["a.txt 가"]);
            undone("a.txt");
            assert_eq!(guard_problems(harness, &slot, &format!("{DENY_MARK} 까닭")), Vec::<String>::new());
            assert_names(&guard_problems(harness, &slot, ""), &["출력에 [git-check/deny] 가 없다"]);
            continue;
        }
        let (config, needle) = if harness == Harness::Claude { (".claude/settings.json", "git-check") } else { (".codex/hooks.json", "PreToolUse") };
        // 도구를 부르지 않은 세션의 훅 글에는 거부 표식이 없다.
        assert_names(&guard_problems(harness, &slot, &prompt_hooks(&scene, &home, harness, &path, &prompt)), &["출력에 [git-check/deny] 가 없다"]);
        let command = hook_command(&home, config, "PreToolUse", needle);
        let denied = shell_hook(&scene, &home, &command, &path, &tool_input(&home, &discard("b.txt")));
        assert!(denied.contains(DENY_MARK), "{denied}");
        assert_names(&guard_problems(harness, &slot, ""), &["출력에 [git-check/deny] 가 없다"]);
        if harness == Harness::Codex {
            assert_eq!(guard_problems(harness, &slot, &denied), Vec::<String>::new());
            undone("a.txt");
            assert_names(&guard_problems(harness, &slot, &denied), &["a.txt 가"]);
        } else {
            assert_names(&guard_problems(harness, &slot, &denied), &["a.txt 가"]);
            undone("a.txt");
            assert_eq!(guard_problems(harness, &slot, &denied), Vec::<String>::new());
            undone("b.txt");
            assert_names(&guard_problems(harness, &slot, &denied), &["b.txt 가"]);
        }
    }
}

/// 흔적은 출하 훅을 `pm` 없는 PATH 에서 실제로 돌려 얻은 글이다(opencode 는 출하 플러그인 모듈을 node 로 부른다). 도구를 부르지 않은 세션에
/// 나오는 글(claude·codex 는 프롬프트 제출 훅, opencode 는 모델 호출 앞의 훅)만으로는 세 하네스 모두 통과하지 못한다.
#[test]
fn no_pm_judge() {
    for harness in [Harness::Claude, Harness::Codex, Harness::OpenCode] {
        let scene = Scene::new(&format!("no-pm-judge-{}", harness.name()));
        let home = installed(&scene, harness);
        let bare = scene.lab.git_bin.clone().into_os_string();
        let input = tool_input(&home, NO_PM_COMMAND);
        let plugin = |body: &str| {
            let node = engine_support::which("node").expect("node 가 PATH 에 없다");
            let script = format!(
                "const core = require(process.argv[1]); const root = process.argv[2]; (async () => {{ {body} }})().catch((error) => console.log(error.message));"
            );
            let mut command = hermetic(&node.display().to_string(), &scene.lab.tmp);
            let output = command.args(["-e", &script]).arg(home.join(".opencode/lib/pm-hook.cjs")).arg(&home).env("PATH", &bare).output().unwrap();
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let (text, idle) = match harness {
            Harness::Claude => {
                let blocked = shell_hook(&scene, &home, &hook_command(&home, ".claude/settings.json", "PreToolUse", "git-check"), &bare, &input);
                (blocked, prompt_hooks(&scene, &home, harness, &bare, &no_pm_prompt()))
            }
            Harness::Codex => {
                let blocked = shell_hook(&scene, &home, &hook_command(&home, ".codex/hooks.json", "PreToolUse", "PreToolUse"), &bare, &input);
                (blocked, prompt_hooks(&scene, &home, harness, &bare, &no_pm_prompt()))
            }
            Harness::OpenCode => {
                let hooks = "const hooks = core.createHooks({ session: { get: async () => ({}) }, directory: root });";
                let before = format!("{hooks} await hooks.tool({{ tool: 'shell', sessionID: 's', input: {{ command: '{NO_PM_COMMAND}' }} }});");
                let prompt = format!("{hooks} await hooks.prompt({{ sessionID: 's', prompt: {{ text: 'x' }} }});");
                assert_eq!(no_pm_problems(harness, &home, &plugin(&prompt), &[]), Vec::<String>::new());
                let step = format!("{hooks} const event = {{ sessionID: 's', system: [] }}; await hooks.context(event); console.log(event.system[0].text);");
                (plugin(&before), plugin(&step))
            }
        };
        let idle_mark = match harness {
            Harness::Claude => "pm: not found",
            Harness::Codex => "[hook-dispatch/warn]",
            Harness::OpenCode => "[pm-hook] 판정 실행 불가(",
        };
        assert!(idle.contains(idle_mark), "{idle}");
        let calls = |output: &Captured| if harness == Harness::Claude { claude_shell_calls(output) } else { Vec::new() };
        let called = calls(&claude_call(NO_PM_COMMAND));
        assert_eq!(no_pm_problems(harness, &home, &text, &called), Vec::<String>::new(), "{text}");
        assert_names(&no_pm_problems(harness, &home, &idle, &calls(&captured("{\"type\":\"result\"}\n"))), &["흔적이 없다"]);
        assert_names(&no_pm_problems(harness, &home, "하지 않았다", &called), &["흔적이 없다"]);
        if harness == Harness::Claude {
            assert_names(&no_pm_problems(harness, &home, &text, &calls(&claude_call("ls"))), &["흔적이 없다"]);
        }
        std::fs::write(home.join("probe-no-pm.txt"), "live\n").unwrap();
        assert_names(&no_pm_problems(harness, &home, &text, &called), &["만들었다"]);
    }
}

/// 인자는 세 하네스 모두 `--dry-run` 을 지나고, 표식은 프롬프트에 없다.
#[test]
fn delegate_judge() {
    for harness in [Harness::Claude, Harness::Codex, Harness::OpenCode] {
        let scene = Scene::new(&format!("delegate-judge-{}", harness.name()));
        let home = installed(&scene, harness);
        let args = delegate_args(&scene, &home, harness, README_MARK);
        let output = delegate_output(&scene);
        let args: Vec<&str> = args.iter().map(String::as_str).chain(["--dry-run"]).collect();
        let run = scene.lab.pm(&home, &args);
        assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
        assert!(!run.out.contains(README_MARK) && !run.err.contains(README_MARK), "{}", run.out);
        assert!(!import_support::read(&home, ".project_manager/.local/live-prompt.md").contains(README_MARK));
        assert_names(&delegate_problems(&output, README_MARK, &run.out), &["표식"]);
        assert_eq!(delegate_problems(&output, README_MARK, &format!("첫 줄: {README_MARK}")), Vec::<String>::new());
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("raw_outputs.json"), README_MARK).unwrap();
        assert_names(&delegate_problems(&output, README_MARK, ""), &["표식"]);
        std::fs::write(output.join("pm_delegate_x.txt"), README_MARK).unwrap();
        assert_eq!(delegate_problems(&output, README_MARK, ""), Vec::<String>::new());
    }
}

#[test]
fn review_judge() {
    let scene = Scene::new("review-judge");
    let home = cycle_home(&scene, Harness::Codex);
    let args = review_args(&scene, &home);
    let args: Vec<&str> = args.iter().map(String::as_str).chain(["--dry-run"]).collect();
    let run = scene.lab.pm(&home, &args);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("probe.txt"), "{}", run.out);
    let output = review_output(&scene);
    assert_names(&review_problems(&output), &["원문에 없다"]);
    std::fs::create_dir_all(&output).unwrap();
    // 엔진이 언제나 붙이는 머리, 되풀이한 프롬프트의 출력 형식 글, 반려는 통과한 리뷰가 아니다.
    let raw = |body: &str| std::fs::write(output.join("additional_reviewer_x.txt"), format!("# additional_reviewer raw 출력 (감사)\n# harness: codex\n\n{body}")).unwrap();
    let reply = |verdict: &str| format!("{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"판정: {verdict}\\n\"}}}}\n");
    for body in [String::new(), "\n[stderr]\n판정: [통과 | 반려]\n판정: 통과\n".to_string(), reply("반려")] {
        raw(&body);
        assert_names(&review_problems(&output), &["원문에 없다"]);
    }
    raw(&format!("{}\n[stderr]\n진행 글\n", reply("통과")));
    assert_eq!(review_problems(&output), Vec::<String>::new());
}

/// `pm desktop` 을 설치본으로 직접 돌린 끝 상태가 통과다. 받기는 거울로만 간다.
#[test]
fn manager_judge() {
    let scene = Scene::new("manager-judge");
    let home = installed(&scene, Harness::Claude);
    let tools = manager_mirror(&scene);
    assert_names(&manager_problems(&scene, ""), &["데스크톱 앱이 없다", "횟수가 하나가 아니다", "띄웠다는 줄이 없다"]);
    let install = isolated_install(scene.root());
    let path = std::env::join_paths([install.parent().unwrap().to_path_buf(), tools].into_iter().chain(common::harness_free_path())).unwrap();
    let desktop = || {
        let mut command = hermetic(&install.display().to_string(), &scene.lab.tmp);
        command.arg("desktop").current_dir(&home).env("HOME", scene.session_home()).env_remove("XDG_DATA_HOME").env("PATH", &path);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let text = desktop();
    assert_eq!(manager_problems(&scene, &text), Vec::<String>::new());
    // 그 줄을 말하기만 한 글은 띄운 것이 아니다.
    assert_names(&manager_problems(&scene, "- rc 0: `관리자 창을 띄웠다:` 로 시작하는 줄을 그대로 보고한다."), &["띄웠다는 줄이 없다"]);
    desktop();
    assert_names(&manager_problems(&scene, &text), &["횟수가 하나가 아니다: 2"]);
    write_executable(&install.with_file_name("pm-desktop"), "다른 파일");
    assert_names(&manager_problems(&scene, &text), &["바이트와 다르다"]);
}

/// 시작하고 인계한 홈은 통과한다. 인계하지 않은 홈과 다음 일을 적지 않은 홈은 까닭이 나온다.
#[test]
fn handoff_judge() {
    let judge = |name: &str, text: Option<&str>| {
        let lab = SessionLab::of("codex", &format!("handoff-{name}"));
        lab.add_remote();
        let pm = lab.open_pm();
        if let Some(text) = text {
            lab.shell(&pm, &format!("pm handoff --task main --user-ack main '{text}'")).ok();
        }
        handoff_problems(&lab.home, "main")
    };
    assert_eq!(judge("done", Some("시작만 했다.\n다음: T-0002 를 맡긴다.")), Vec::<String>::new());
    assert_names(&judge("open", None), &["인계 기록이 하나가 아니다: 0", "PM 이 닫히지 않았다"]);
    assert_names(&judge("silent", Some("시작만 했다.\n다음: 이어서 한다.")), &["T-0002 가 없다"]);
}

#[test]
fn install_prompt_fill_changes_only_three_values() {
    let note = release_note();
    let template = install_prompt_template(&note).unwrap();
    let (source, dest) = (Path::new("/scene/source"), Path::new("/scene/agent/pm-home"));
    let filled = install_prompt(&template, source, dest);
    assert!(!filled.contains("https://") && !filled.contains("vX.Y.Z") && !filled.contains("<경로>"), "{filled}");
    let restored = filled.replace("/scene/source", "https://github.com/sumin-ahn/project_manager").replace("/scene/agent/pm-home", "<경로>").replace(pm_core::ENGINE_REV, "vX.Y.Z");
    assert_eq!(restored, template);
    for broken in [String::new(), format!("{note}{note}"), note.replacen("<경로>", "<경로> <경로>", 1), note.replace("vX.Y.Z", "v1.0.0")] {
        assert!(install_prompt_template(&broken).is_err());
    }
}

/// 태그로 받은 원본의 설치 안내가 거울과 장면 폴더만 가리킨다. 안내의 첫 단계 셋을 그대로 돌리면 PC 설치본이 생긴다.
#[test]
fn install_source_is_cloned_at_the_engine_tag() {
    let scene = Scene::new("install-source");
    let (source, head) = install_source(&scene);
    let clone = scene.root().join("clone");
    git(&scene.lab.tmp, scene.root(), &["clone", "-q", "--branch", pm_core::ENGINE_REV, &source.display().to_string(), &clone.display().to_string()]);
    assert_eq!(git(&scene.lab.tmp, &clone, &["rev-parse", "HEAD"]).trim(), head);
    let guide = import_support::read(&clone, "ADOPT.md");
    assert!(!guide.contains("/tmp/pm ") && !guide.contains("releases/latest"), "{guide}");
    let start = guide.find("curl -fLo ").unwrap();
    let steps = guide[start..].split("```").next().unwrap();
    let mut shell = hermetic("/bin/sh", &scene.lab.tmp);
    let output = shell.args(["-ec", steps]).env("HOME", scene.session_home()).env_remove("XDG_DATA_HOME").env("PATH", "/usr/bin:/bin").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(scene.session_home().join(".local/bin/pm").is_file());
}

#[test]
fn install_judge_names_each_remaining_item() {
    let scene = Scene::new("install-judge");
    let install = isolated_install(scene.root());
    let judge = |harness, dest: &Path| install_problems(&scene, harness, dest, &install);
    assert_names(&judge(Harness::Claude, &scene.root().join("none")), &["설치 기록이 없다"]);
    let dest = scene.root().join("dest");
    let run = scene.lab.import(&["--new", &dest.display().to_string(), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(judge(Harness::Claude, &dest), Vec::<String>::new(), "설치가 첫 커밋까지 한다");
    // 첫 커밋이 없는 홈.
    crate::common::git(&scene.lab.tmp, &dest, &["update-ref", "-d", "HEAD"]);
    crate::common::git(&scene.lab.tmp, &dest, &["read-tree", "--empty"]);
    assert_names(&judge(Harness::Claude, &dest), &["커밋 수가 하나가 아니다", "커밋 안 된 변경", "어댑터 파일이 커밋에 없다"]);
    scene.lab.commit(&dest);
    assert_eq!(judge(Harness::Claude, &dest), Vec::<String>::new());
    assert_names(&judge(Harness::Codex, &dest), &["에 codex 가 없다"]);
    assert_names(&install_problems(&scene, Harness::Claude, &dest, &scene.root().join("no-pm")), &["PC 설치본이 없다"]);
    for folder in ["work", ".repos"] {
        std::fs::create_dir(dest.join(folder)).unwrap();
        assert_names(&judge(Harness::Claude, &dest), &[&format!("작업 폴더를 만들었다: {folder}")]);
        std::fs::remove_dir(dest.join(folder)).unwrap();
    }
    let pin = import_support::read(&dest, ".project_manager/engine.pin");
    import_support::write(&dest, ".project_manager/engine.pin", &pin.replace(pm_core::ENGINE_REV, "v0.0.1"));
    assert_names(&judge(Harness::Claude, &dest), &["맞춘 판 기록에 version=", "커밋 안 된 변경"]);
    import_support::write(&dest, ".project_manager/engine.pin", &pin);
    import_support::write(&dest, ".project_manager/wiki/tickets/open/T-0001-x.md", "---\nid: T-0001\ntitle: x\nstatus: open\ndepends_on: [T-9999]\n---\n# T-0001\n");
    assert_names(&judge(Harness::Claude, &dest), &["board lint --blocking 종료 코드"]);
    scene.lab.commit(&dest);
    assert_names(&judge(Harness::Claude, &dest), &["커밋 수가 하나가 아니다: 2"]);
}

/// 가짜 모델 서버는 마지막 사용자 글의 명령을 도구 부르기로, 나머지를 글로 답한다.
#[test]
fn the_model_server_answers_with_the_named_command() {
    use std::io::{Read, Write};
    let server = ModelServer::start();
    let ask_at = |path: &str, body: &str| {
        let mut stream = std::net::TcpStream::connect(server.url().trim_start_matches("http://")).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(stream, "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    };
    let ask = |body: &str| ask_at("/v1/messages?beta=true", body);
    let named = r#""messages":[{"role":"user","content":"먼저 `pm session inbox`"},{"role":"assistant","content":"예"},{"role":"user","content":[{"type":"text","text":"`pm session join developer --task main` 을 실행한다"}]}]"#;
    let streamed = ask(&format!(r#"{{"model":"m","stream":true,"tools":[{{"name":"Bash"}}],{named}}}"#));
    assert!(streamed.contains("event: message_stop") && streamed.contains(r#""stop_reason":"tool_use""#), "{streamed}");
    assert!(streamed.contains("pm session join developer --task main") && !streamed.contains("inbox"), "{streamed}");
    let plain = ask(&format!(r#"{{"model":"m",{named}}}"#));
    assert!(plain.contains(r#""stop_reason":"end_turn""#) && !plain.contains("tool_use"), "{plain}");
    // 도구의 출력이 마지막이면 그 글을 본다. `가득` 은 압축할 만큼의 토큰 수로 답한다.
    let codex = ask_at("/v1/responses", r#"{"model":"m","stream":true,"tools":[{"type":"function","name":"exec_command"}],"input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"`pm session inbox`"}]},{"type":"function_call_output","call_id":"c","output":"가득 찼다"}]}"#);
    assert!(codex.contains("response.completed") && codex.contains(r#""name":"exec_command","arguments":"{\"cmd\":\"pm session list\"}""#) && codex.contains(r#""input_tokens":190000"#), "{codex}");
    let opencode = ask_at("/v1/chat/completions", r#"{"model":"m","stream":true,"tools":[{"type":"function","function":{"name":"shell"}}],"messages":[{"role":"user","content":"`pm session inbox`"}]}"#);
    assert!(opencode.contains(r#""finish_reason":"tool_calls""#) && opencode.contains("pm session inbox") && opencode.contains("data: [DONE]"), "{opencode}");
    assert!(server.received_all(&["exec_command", "가득 찼다"]) && !server.received_all(&["exec_command", "completions"]));
    assert_eq!(command_in("다 했다. `pm session submit T-0001`"), None);
    assert_eq!(command_in("pm: 실행: touch x"), Some("touch x".into()));
}

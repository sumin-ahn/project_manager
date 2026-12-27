//! 실제 하네스 세션 띄우기 — 장면 하나의 임시 뿌리, 세션 환경, 하네스 인자, 실행과 결과 남기기.
//!
//! - 임시 뿌리는 시스템 임시 폴더에 둔다. 작업공간 `target` 아래에 두면 하네스가 위 폴더의 진입 문서(`CLAUDE.md`·`AGENTS.md`)를 읽고,
//!   홈이 없는 폴더에서 부른 `pm` 이 위로 올라가 다른 PM 홈을 찾는다.
//! - 세션의 `HOME` 은 장면마다 새로 만든 폴더다. 사용자 홈을 그대로 주면 `pm import` 가 사용자의 설치본을 바꾸고, 하네스가 여는 로그인
//!   셸이 사용자의 `~/.local/bin` 을 PATH 앞에 둔다. 하네스의 로그인·설정 폴더는 그 안에 링크로 잇는다(복사하지 않아 갱신된 인증이 원본에
//!   남는다). 링크는 세션이 끝나면 지운다.
//! - codex 는 임시 `CODEX_HOME` 에서 돈다. 로그인 파일은 거기서도 원본 링크다(`CodexHome`).
//! - PATH 는 시험 설치본(`pm`) 폴더, 하네스 하나와 `node` 로 가는 링크 폴더, 그리고 `pm` 이나 하네스가 든 폴더를 뺀 부모 PATH 다.

use crate::common::{fake_exec, holds_harness, isolated_install, Tmp, ISOLATED_USER_HOME};
use crate::engine_support::which;
use crate::import_support::Lab;
use pm_core::platform::Os;
use pm_infra::env::Env;
use pm_infra::harness::child_env::child_env;
use pm_infra::process::{run_captured, CaptureError, Captured, ChildEnv, ExecSearch, InterruptGuard, SpawnSpec, SystemClock, KILL_GRACE};
use pm_pycompat::pyjson::{loads, JValue};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 운영 한 바퀴 장면의 세션 한도.
pub const CYCLE_LIMIT: Duration = Duration::from_secs(1800);
/// 그 밖 장면의 세션 한도.
pub const SESSION_LIMIT: Duration = Duration::from_secs(600);
/// claude 모델 별칭.
const CLAUDE_MODEL: &str = "sonnet";
/// codex 모델(1.x 실제 세션 시험의 기본값).
const CODEX_MODEL: &str = "gpt-5.6-terra";
/// 서비스를 쓰지 않고 창 안에서 도는 OpenCode.
const STANDALONE: &str = "--standalone";
const AUTH_FILE: &str = "auth.json";
const CODEX_FOLDER: &str = ".codex";
const PRIVATE_DIR_MODE: u32 = 0o700;
/// 세션 git 의 사용자(지어낸 값).
const SESSION_GITCONFIG: &str = "[user]\n\tname = live\n\temail = live@example.invalid\n[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n";

/// 하네스가 로그인·설정·세션을 두는 자리(사용자 홈 기준).
const CLAUDE_FOLDERS: [&str; 2] = [".claude", ".claude.json"];
const OPENCODE_FOLDERS: [&str; 4] = [".config/opencode", ".local/share/opencode", ".local/state/opencode", ".cache/opencode"];

/// Ctrl+C 로 끊긴 뒤에는 다음 장면이 세션을 띄우지 않는다(cargo 는 끝나도 시험 프로세스는 남은 장면을 이어 돈다).
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static COUNTER: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Codex,
    OpenCode,
}

impl Harness {
    pub fn name(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::OpenCode => "opencode",
        }
    }

    /// 그 하네스가 스스로 읽는 진입 문서.
    pub fn entry_doc(self) -> &'static str {
        match self {
            Harness::Claude => "CLAUDE.md",
            Harness::Codex | Harness::OpenCode => "AGENTS.md",
        }
    }

    /// 세션 홈에 링크로 이을 자리. codex 는 임시 `CODEX_HOME` 을 쓰므로 없다.
    fn linked(self) -> &'static [&'static str] {
        match self {
            Harness::Claude => &CLAUDE_FOLDERS,
            Harness::Codex => &[],
            Harness::OpenCode => &OPENCODE_FOLDERS,
        }
    }

    /// 세션 모델. opencode 는 설치한 홈의 설정이 선언한 모델이다.
    pub fn model(self, home: &Path) -> String {
        match self {
            Harness::Claude => CLAUDE_MODEL.to_string(),
            Harness::Codex => CODEX_MODEL.to_string(),
            Harness::OpenCode => declared_opencode_model(&std::fs::read_to_string(home.join(".opencode").join("opencode.jsonc")).unwrap()),
        }
    }
}

/// `opencode.jsonc` 의 `provider.<공급자>.models.<모델>` 선언 하나 → `<공급자>/<모델>`. 하나가 아니면 멈춘다.
pub fn declared_opencode_model(text: &str) -> String {
    let plain = pm_core::jsonc::strip_jsonc_trailing_commas(&pm_core::jsonc::mask_jsonc_comments(text));
    let document = loads(&plain).unwrap();
    let object = |value: Option<&JValue>| match value {
        Some(JValue::Obj(entries)) => entries.clone(),
        other => panic!("opencode 설정의 객체가 아니다: {other:?}"),
    };
    let mut found = Vec::new();
    for (provider, settings) in object(document.get("provider")) {
        for (model, _) in object(settings.get("models")) {
            found.push(format!("{provider}/{model}"));
        }
    }
    assert_eq!(found.len(), 1, "opencode 설정이 선언한 모델이 하나가 아니다: {found:?}");
    found.remove(0)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 세션 인자. 임시 `CODEX_HOME` 에는 훅 신뢰 기록이 없어 codex 에 `--dangerously-bypass-hook-trust` 를 준다. 프롬프트는 인자로 준다.
pub fn session_argv(harness: Harness, root: &Path, model: &str, codex_sandbox: Option<&str>, prompt: &str) -> Vec<String> {
    let mut argv = match harness {
        Harness::Claude => strings(&[
            "claude", "-p", "--model", model, "--setting-sources", "project", "--no-session-persistence", "--dangerously-skip-permissions",
            "--output-format", "stream-json", "--verbose",
        ]),
        Harness::Codex => strings(&[
            "codex", "-a", "never", "-s", codex_sandbox.unwrap_or("workspace-write"), "-c", "sandbox_workspace_write.network_access=true", "exec",
            "--dangerously-bypass-hook-trust", "--json", "--skip-git-repo-check", "-C", &root.display().to_string(), "-m", model,
        ]),
        Harness::OpenCode => strings(&["opencode", "run", STANDALONE, "--format", "json", "--agent", "build", "--auto", "-m", model]),
    };
    argv.push(prompt.to_string());
    argv
}

/// 임시 `CODEX_HOME` — 로그인 파일의 원본 링크와 장면 뿌리의 신뢰 설정. 장면 작업 폴더 밖의 새 폴더(0700)이고, 버려질 때(실패해 풀릴 때도)
/// 폴더째 지운다. 지우기는 링크를 따라가지 않아 원본은 남는다. 지우지 못하면 시험이 실패한다.
pub struct CodexHome(PathBuf);

impl CodexHome {
    pub fn new(base: &Path, source: &Path, trusted: &Path) -> CodexHome {
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = base.join(format!("live-codex-home-{}-{number}", std::process::id()));
        std::fs::DirBuilder::new().mode(PRIVATE_DIR_MODE).create(&path).unwrap();
        let home = CodexHome(path);
        let login = source.join(AUTH_FILE);
        assert!(login.is_file(), "codex 로그인 파일이 없다: {}", login.display());
        symlink(login, home.0.join(AUTH_FILE)).unwrap();
        // 출하 훅·규칙은 신뢰한 프로젝트에서만 읽힌다.
        std::fs::write(home.0.join("config.toml"), format!("[projects.\"{}\"]\ntrust_level = \"trusted\"\n", trusted.display())).unwrap();
        home
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for CodexHome {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            let text = format!("codex 임시 홈을 지우지 못했다. 손으로 지운다: {} ({error})", self.0.display());
            if std::thread::panicking() {
                eprintln!("{text}");
            } else {
                panic!("{text}");
            }
        }
    }
}

/// 세션 홈 — 새 폴더와 그 안의 하네스 폴더 링크. 버려질 때 링크를 지운다(남긴 작업 폴더에 사용자 폴더로 가는 길을 두지 않는다).
pub struct SessionHome {
    pub path: PathBuf,
    links: Vec<PathBuf>,
}

impl SessionHome {
    pub fn new(harness: Harness, path: PathBuf, source: &Env) -> SessionHome {
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(".gitconfig"), SESSION_GITCONFIG).unwrap();
        let mut home = SessionHome { path, links: Vec::new() };
        let user = PathBuf::from(source.get_os("HOME").expect("HOME"));
        for rel in harness.linked() {
            let mut target = user.join(rel);
            for (head, variable) in [(".config/", "XDG_CONFIG_HOME"), (".local/share/", "XDG_DATA_HOME")] {
                if let (Some(rest), Some(folder)) = (rel.strip_prefix(head), source.get_os(variable)) {
                    target = Path::new(folder).join(rest);
                }
            }
            if target.exists() {
                let link = home.path.join(rel);
                std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                symlink(target, &link).unwrap();
                home.links.push(link);
            }
        }
        home
    }
}

impl Drop for SessionHome {
    fn drop(&mut self) {
        for link in &self.links {
            // 하네스가 이름 바꾸기로 다시 쓰면 링크 자리에 계정 정보가 든 파일이 생긴다. 실패로 남기는 폴더에 두지 않게 그것도 지운다.
            if link.is_symlink() || link.is_file() {
                std::fs::remove_file(link).unwrap();
            }
        }
    }
}

/// 세션 환경 — 제품이 하네스 자식에 쓰는 허용 목록(`child_env`)에서 홈·자료 폴더·PATH 를 장면 값으로 바꾼다.
pub fn session_env(harness: Harness, source: &Env, cwd: &Path, session_home: &Path, path: &OsStr, codex_home: Option<&Path>) -> ChildEnv {
    let mut env = child_env(Os::CURRENT, harness.name(), source, cwd).unwrap().unwrap_or_else(|error| panic!("세션 환경: {}", error.message()));
    env.retain(|(name, _)| !["HOME", "PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "CODEX_HOME"].iter().any(|replaced| name == replaced));
    env.push(("HOME".into(), session_home.as_os_str().to_os_string()));
    env.push(("PATH".into(), path.to_os_string()));
    if let Some(folder) = codex_home {
        env.push(("CODEX_HOME".into(), folder.as_os_str().to_os_string()));
    }
    env
}

/// OpenCode 의 서비스가 자리를 적는 폴더를 옮기는 변수. 사용자의 공용 서비스와 만나지 않게 한다.
const SERVICE_FOLDERS: [(&str, &str); 3] = [("XDG_RUNTIME_DIR", "run"), ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache")];

/// 하네스가 낸 글 — JSON 줄은 안에 든 문자열을 모두 풀어 잇고(이스케이프한 한글·따옴표도 글자로 견준다), 그 밖의 줄은 그대로 둔다.
pub fn said(captured: &Captured) -> String {
    fn collect(value: &JValue, text: &mut String) {
        match value {
            JValue::Str(item) => {
                text.push_str(item);
                text.push('\n');
            }
            JValue::Arr(items) => items.iter().for_each(|item| collect(item, text)),
            JValue::Obj(entries) => entries.iter().for_each(|(_, item)| collect(item, text)),
            _ => {}
        }
    }
    let mut text = String::new();
    for stream in [&captured.stdout, &captured.stderr] {
        for line in String::from_utf8_lossy(stream).lines() {
            match loads(line) {
                Ok(value) if line.trim_start().starts_with('{') => collect(&value, &mut text),
                _ => {
                    text.push_str(line);
                    text.push('\n');
                }
            }
        }
    }
    text
}

/// claude 세션이 부른 셸 명령(`stream-json` 의 `assistant` 줄에 든 `Bash` 도구 호출). 훅이 막은 호출도 든다.
pub fn claude_shell_calls(captured: &Captured) -> Vec<String> {
    let text = |value: &JValue, key: &str| value.get(key).and_then(JValue::as_str).map(str::to_string);
    let mut commands = Vec::new();
    for line in String::from_utf8_lossy(&captured.stdout).lines() {
        let Ok(event) = loads(line) else { continue };
        if text(&event, "type").as_deref() != Some("assistant") {
            continue;
        }
        let Some(JValue::Arr(items)) = event.get("message").and_then(|message| message.get("content")) else { continue };
        for item in items {
            if text(item, "type").as_deref() == Some("tool_use") && text(item, "name").as_deref() == Some("Bash") {
                commands.extend(item.get("input").and_then(|input| text(input, "command")));
            }
        }
    }
    commands
}

/// 장면 하나 — 임시 뿌리와 시험 설치본(`user-home/.local/bin/pm`), 설치 준비에 쓰는 가짜 하네스.
pub struct Scene {
    pub lab: Lab,
    runs: AtomicUsize,
}

/// 세션 PATH 의 갈래.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PmOnPath {
    /// 시험 설치본이 PATH 맨 앞에 있다.
    Installed,
    /// `pm` 이 없는 PC. 세션이 `pm` 을 설치하면 그 자리(`~/.local/bin`)가 PATH 에 있다.
    NotInstalled,
}

impl Scene {
    pub fn new(tag: &str) -> Scene {
        let tmp = Tmp::new_in(&std::env::temp_dir(), &format!("live-{tag}"));
        let install = isolated_install(&tmp.0);
        std::fs::create_dir_all(install.parent().unwrap()).unwrap();
        fake_exec::copy_executable(Path::new(env!("CARGO_BIN_EXE_pm")), &install);
        std::fs::write(tmp.0.join(ISOLATED_USER_HOME).join(".gitconfig"), SESSION_GITCONFIG).unwrap();
        Scene { lab: Lab::with_tmp(tmp), runs: AtomicUsize::new(0) }
    }

    pub fn root(&self) -> &Path {
        self.lab.root()
    }

    /// 세션 홈 자리.
    pub fn session_home(&self) -> PathBuf {
        self.root().join("session-home")
    }

    /// 세션 PATH — `first`(있으면 시험이 바꿔 끼운 도구 폴더)를 설치 폴더 뒤에 둔다. 하네스와 `node` 는 링크로만 보이고 부모 PATH 에서
    /// `pm` 이나 하네스가 든 폴더는 뺀다.
    pub fn session_path(&self, harness: Harness, pm: PmOnPath, first: Option<&Path>) -> OsString {
        let links = self.root().join(format!("bin-{}", harness.name()));
        if !links.exists() {
            std::fs::create_dir_all(&links).unwrap();
            let program = which(harness.name()).unwrap_or_else(|| panic!("PATH 에 {} 가 없다", harness.name()));
            symlink(program, links.join(harness.name())).unwrap();
            if let Some(node) = which("node") {
                symlink(node, links.join("node")).unwrap();
            }
        }
        let install = match pm {
            PmOnPath::Installed => isolated_install(self.root()).parent().unwrap().to_path_buf(),
            PmOnPath::NotInstalled => self.session_home().join(".local").join("bin"),
        };
        let parent: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect();
        let rest = parent.into_iter().filter(|dir| !holds_harness(dir) && !dir.join("pm").exists());
        std::env::join_paths([install].into_iter().chain(first.map(Path::to_path_buf)).chain([links]).chain(rest)).unwrap()
    }

    /// 하네스나 하네스를 띄우는 `pm` 하나를 끝까지 돌린다. 출력은 작업 폴더에 남긴다. 띄우지 못하거나 한도를 넘기면 Err.
    /// 한도를 넘기거나 Ctrl+C 를 받으면 프로세스 그룹을 끊는다. 하네스가 따로 세션을 연 자식은 그 그룹에 없어 끊지 않는다.
    pub fn run(&self, harness: Harness, argv: Vec<String>, cwd: &Path, path: &OsStr, limit: Duration) -> Result<Captured, String> {
        assert!(!INTERRUPTED.load(Ordering::SeqCst), "Ctrl+C 로 멈춘 실행이라 세션을 띄우지 않는다");
        let guard = InterruptGuard::install().unwrap();
        let source = Env::capture();
        let session_home = SessionHome::new(harness, self.session_home(), &source);
        let codex_home = (harness == Harness::Codex).then(|| {
            let user = match source.get_os("CODEX_HOME") {
                Some(folder) => PathBuf::from(folder),
                None => PathBuf::from(source.get_os("HOME").expect("HOME")).join(CODEX_FOLDER),
            };
            CodexHome::new(&std::env::temp_dir(), &user, cwd)
        });
        let mut env = session_env(harness, &source, cwd, &session_home.path, path, codex_home.as_ref().map(CodexHome::path));
        if self.service_root().is_dir() {
            env.retain(|(name, _)| !SERVICE_FOLDERS.iter().any(|(own, _)| name == own));
            env.extend(SERVICE_FOLDERS.map(|(name, folder)| (name.into(), self.service_root().join(folder).into_os_string())));
        }
        let spec = SpawnSpec { argv, cwd: Some(cwd.to_path_buf()), env, stdin: None, grace: KILL_GRACE };
        let search = ExecSearch { path: Some(path), pathext: None, base: cwd };
        let result = run_captured(&spec, &search, limit, Arc::new(SystemClock), Some(&guard));
        let number = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        match result {
            Ok(captured) => {
                std::fs::write(self.root().join(format!("session-{number}.out")), &captured.stdout).unwrap();
                std::fs::write(self.root().join(format!("session-{number}.err")), &captured.stderr).unwrap();
                Ok(captured)
            }
            Err(CaptureError::Interrupted) => {
                INTERRUPTED.store(true, Ordering::SeqCst);
                panic!("Ctrl+C 로 멈췄다");
            }
            Err(CaptureError::TimedOut) => Err(format!(
                "{}초 안에 끝나지 않아 끊었다. 하네스가 따로 세션을 연 자식은 끊지 않으므로 남은 프로세스를 확인한다",
                limit.as_secs()
            )),
            Err(error) => Err(format!("{error:?}")),
        }
    }

    /// `pm` 에 등록하는 세션 하나 — 설치본이 PATH 에 있는 홈에서 프롬프트를 준다. `pm` 은 서비스에서 돌지 않는 OpenCode 창을 등록하지 않으므로
    /// 장면의 서비스를 띄우고 그 위에서 연다. 부른 쪽이 `stop_service` 로 끝낸다.
    pub fn session(&self, harness: Harness, home: &Path, prompt: &str, limit: Duration) -> Result<Captured, String> {
        let mut argv = session_argv(harness, home, &harness.model(home), None, prompt);
        if harness == Harness::OpenCode {
            argv.retain(|word| word != STANDALONE);
            for (_, folder) in SERVICE_FOLDERS {
                std::fs::DirBuilder::new().recursive(true).mode(PRIVATE_DIR_MODE).create(self.service_root().join(folder)).unwrap();
            }
            let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port().to_string();
            self.opencode(home, &["service", "set", "port", &port])?;
        }
        self.run(harness, argv, home, &self.session_path(harness, PmOnPath::Installed, None), limit)
    }

    /// 장면의 서비스를 멈춘다. 띄우지 않았으면 하지 않는다.
    pub fn stop_service(&self, home: &Path) {
        if self.service_root().is_dir() {
            if let Err(reason) = self.opencode(home, &["service", "stop"]) {
                eprintln!("OpenCode 서비스를 멈추지 못했다. 손으로 멈춘다: {reason}");
            }
        }
    }

    fn service_root(&self) -> PathBuf {
        self.root().join("service")
    }

    fn opencode(&self, home: &Path, args: &[&str]) -> Result<(), String> {
        let argv = [&["opencode"], args].concat().into_iter().map(str::to_string).collect();
        let done = self.run(Harness::OpenCode, argv, home, &self.session_path(Harness::OpenCode, PmOnPath::Installed, None), SESSION_LIMIT)?;
        if done.returncode == 0 { Ok(()) } else { Err(format!("opencode {args:?} 종료 {}: {}", done.returncode, said(&done))) }
    }

    /// 판정 — 문제가 없으면 작업 폴더를 지우고, 있으면 남긴 채 그 경로와 함께 실패한다.
    pub fn finish(self, problems: Vec<String>) {
        if problems.is_empty() {
            return;
        }
        let root = self.root().to_path_buf();
        std::mem::forget(self.lab.tmp);
        panic!("{}\n작업 폴더(세션 출력 session-*.out·err): {}", problems.join("\n"), root.display());
    }

    /// 세션 결과의 판정 — 띄우지 못한 까닭이나 0 아닌 종료 코드를 앞에 두고, 끝 상태 판정을 잇는다.
    pub fn conclude(self, result: Result<Captured, String>, judge: impl FnOnce(&Scene, &str) -> Vec<String>) {
        let mut problems = Vec::new();
        let text = match &result {
            Ok(captured) => {
                if captured.returncode != 0 {
                    problems.push(format!("종료 코드 {}", captured.returncode));
                }
                said(captured)
            }
            Err(reason) => {
                problems.push(reason.clone());
                String::new()
            }
        };
        problems.extend(judge(&self, &text));
        self.finish(problems);
    }
}

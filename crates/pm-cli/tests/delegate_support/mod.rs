// `pm delegate` 명령 시험의 임시 홈과 가짜 하네스(`tests/delegate_run.rs`·`tests/delegate_interrupt.rs` 가 함께 쓴다).
//
// 임시 홈은 R4-08 사본 흐름 시험의 풀 구성(`pm-infra/tests/support/copy_flow.rs` 의 `Flow::pool`)이다: PM 홈 git, board git(티켓 다섯과
// 묶음 C-gen), 공용 bare `.repos/code.git` 와 대여 슬롯 `work/code_1`. 가짜 하네스는 `examples/fake_harness.rs` 를 이 시험 프로세스가
// `rustc` 로 한 번 컴파일한 실행 파일이고, 감싼 실행 파일(`codex`·`claude`·`opencode`)이 상태 폴더 경로를 박아 부른다(위임은 자식 환경을
// 허용 목록으로 정제하므로 환경 변수로 넘기지 않는다). `cargo test -p pm-cli --test <이름>` 하나만 돌려도 찾을 수 있게 cargo 의 예제
// 빌드에 기대지 않는다. 실제 하네스는 띄우지 않는다.
#![allow(dead_code)]

#[path = "../../../pm-infra/tests/support/copy_flow.rs"]
pub mod copy_flow;
#[path = "../common/engine_pin.rs"]
pub mod engine_pin;

use copy_flow::Flow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub const HARNESSES: [&str; 3] = ["codex", "claude", "opencode"];
const FAKE_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/fake_harness.rs");
const EDITION: &str = "2021";

/// `rustc` 경로 — `RUSTC`, cargo 실행 파일 옆, PATH 차례.
fn rustc() -> OsString {
    if let Some(rustc) = std::env::var_os("RUSTC") {
        return rustc;
    }
    if let Some(cargo) = std::env::var_os("CARGO") {
        let sibling = Path::new(&cargo).with_file_name(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        if sibling.is_file() {
            return sibling.into_os_string();
        }
    }
    OsString::from("rustc")
}

/// 가짜 하네스 실행 파일(이 프로세스에서 한 번 컴파일).
pub fn fake_harness_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fake-harness-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "fake_harness.exe" } else { "fake_harness" });
        let output = Command::new(rustc()).args(["--edition", EDITION, "--crate-name", "fake_harness", "-o"]).arg(&exe).arg(FAKE_SOURCE).output().unwrap();
        assert!(output.status.success(), "가짜 하네스 컴파일 실패: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stderr.is_empty(), "가짜 하네스 컴파일 경고: {}", String::from_utf8_lossy(&output.stderr));
        exe
    })
}

/// 감싼 실행 파일 셋을 `bin` 에 만든다(POSIX `#!/bin/sh` + `exec`, Windows `.cmd`).
pub fn install(bin: &Path, state: &Path, exe: &Path) {
    std::fs::create_dir_all(bin).unwrap();
    std::fs::create_dir_all(state).unwrap();
    for name in HARNESSES {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\nexec '{}' {name} '{}' \"$@\"\n", exe.display(), state.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(bin.join(format!("{name}.cmd")), format!("@\"{}\" {name} \"{}\" %*\r\n", exe.display(), state.display())).unwrap();
    }
}

pub use crate::common::harness_free_path;

/// 실행 파일 `pm` 명령 — 물려받은 환경을 비우고 `env` 만 준다(위임 시험의 자식 환경 표, `DelegateHome::env` 바탕).
pub fn pm_cleared(env: Vec<(OsString, OsString)>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pm"));
    command.env_clear().envs(env);
    command
}

/// 명령 한 번의 결과.
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// 위임 시험 홈.
pub struct DelegateHome {
    pub flow: Flow,
    pub bin: PathBuf,
    pub state: PathBuf,
    pub prompt: PathBuf,
}

pub const BASE_CONF: &str = "delegate.architect.harness=claude\ndelegate.architect.model=opus\ndelegate.developer.harness=claude\n\
delegate.developer.model=opus\ndelegate.code-reviewer.harness=claude\ndelegate.code-reviewer.model=opus\ndelegate.researcher.harness=claude\n\
delegate.researcher.model=opus\n";

impl DelegateHome {
    pub fn new(tag: &str) -> DelegateHome {
        let flow = Flow::pool(tag);
        engine_pin::write_engine_pin(&flow.home);
        let bin = flow.tmp.join("fake-bin");
        let state = flow.tmp.join("fake-state");
        install(&bin, &state, fake_harness_exe());
        let prompt = flow.tmp.join("task.md");
        std::fs::write(&prompt, "TASK 본문\n").unwrap();
        let made = DelegateHome { flow, bin, state, prompt };
        made.conf(BASE_CONF);
        made
    }

    pub fn conf(&self, text: &str) {
        std::fs::write(self.flow.home.join(".project_manager/local.conf"), text).unwrap();
    }

    pub fn add_conf(&self, line: &str) {
        let path = self.flow.home.join(".project_manager/local.conf");
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str(line);
        text.push('\n');
        std::fs::write(path, text).unwrap();
    }

    /// 가짜 하네스 상태 파일 하나.
    pub fn state_file(&self, name: &str, text: &str) {
        std::fs::write(self.state.join(name), text).unwrap();
    }

    pub fn modes(&self, modes: &[&str]) {
        self.state_file("modes", &format!("{}\n", modes.join("\n")));
    }

    pub fn actions(&self, lines: &[&str]) {
        self.state_file("actions", &format!("{}\n", lines.join("\n")));
    }

    /// 가짜 하네스 호출 수.
    pub fn calls(&self) -> usize {
        std::fs::read_to_string(self.state.join("calls.jsonl")).unwrap_or_default().lines().count()
    }

    pub fn prompt_of(&self, call: usize) -> String {
        std::fs::read_to_string(self.state.join(format!("prompt-{call}.txt"))).unwrap()
    }

    /// 자식 환경 — 시험 폴더 git 설정, 사용자 홈·하네스 설정 폴더는 시험 폴더 아래(`common::isolated_user_env`), PATH 맨 앞에 가짜 하네스 폴더.
    pub fn env(&self) -> Vec<(OsString, OsString)> {
        let mut pairs: Vec<(OsString, OsString)> = self.flow.env.iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect();
        let isolated = crate::common::isolated_user_env(&self.flow.tmp);
        pairs.retain(|(name, _)| !isolated.iter().any(|(isolated_name, _)| name == isolated_name));
        pairs.extend(isolated.into_iter().map(|(name, value)| (OsString::from(name), value)));
        let joined = std::env::join_paths(std::iter::once(self.bin.clone()).chain(harness_free_path())).unwrap();
        pairs.retain(|(name, _)| name != "PATH");
        pairs.push(("PATH".into(), joined));
        pairs
    }

    /// `pm delegate <args…>` 를 실행 파일로(현재 폴더 = PM 홈).
    pub fn pm(&self, args: &[&str]) -> Run {
        self.pm_with(args, &[])
    }

    pub fn pm_with(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Run {
        let output = self.command(args, extra_env).output().unwrap();
        Run {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    pub fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = pm_cleared(self.env());
        command.envs(extra_env.iter().map(|(k, v)| (k.to_string(), v.to_string()))).current_dir(&self.flow.home);
        // 진입 홈은 `--home` 으로 박는다(시험 폴더는 실제 PM 홈 아래에 있을 수 있어 위로 찾기에 맡기지 않는다).
        command.arg("--home").arg(&self.flow.home).arg("delegate").args(args);
        command
    }

    /// 묶음 밖 기본 인자(역할, 슬롯 `--cwd`, 프롬프트 파일).
    pub fn base_args(&self, role: &str) -> Vec<String> {
        vec!["--role".into(), role.into(), "--cwd".into(), self.flow.tree.display().to_string(), "--prompt-file".into(), self.prompt.display().to_string()]
    }

    pub fn run(&self, role: &str, extra: &[&str]) -> Run {
        let mut args = self.base_args(role);
        args.extend(extra.iter().map(|value| value.to_string()));
        self.pm(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// 가짜 하네스가 남긴 pid 가운데 아직 살아 있는 것 — 제품의 생존 판정(`pid_is_alive`: Unix `kill(pid, 0)`, Windows
    /// `OpenProcess`)으로 본다. Linux 의 좀비(`/proc/<pid>/stat` 상태 `Z`)는 끝난 것으로 친다(`/proc` 이 없는 OS 는 좀비 판정이 없다).
    pub fn live_pids(&self) -> Vec<String> {
        let mut pids: Vec<String> = std::fs::read_to_string(self.state.join("pids")).unwrap_or_default().lines().map(str::to_string).collect();
        pids.extend(std::fs::read_to_string(self.state.join("grandchild.pid")).ok());
        pids.into_iter()
            .filter(|pid| {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                let zombie = stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z'));
                let number: i128 = pid.trim().parse().unwrap_or_else(|_| panic!("가짜 하네스 pid 가 정수가 아니다: {pid:?}"));
                !zombie && pm_infra::raw_output::pid_is_alive(Some(&pm_pycompat::pyjson::JValue::Int(number))).unwrap()
            })
            .collect()
    }

    /// raw 기록 행(최신순).
    pub fn raw_rows(&self) -> Vec<pm_pycompat::pyjson::JValue> {
        let path = self.flow.home.join(".project_manager/.local/raw_outputs.json");
        match std::fs::read_to_string(path) {
            Ok(text) => match pm_pycompat::pyjson::loads(&text).unwrap().get("records") {
                Some(pm_pycompat::pyjson::JValue::Arr(rows)) => rows.clone(),
                _ => Vec::new(),
            },
            Err(_) => Vec::new(),
        }
    }
}

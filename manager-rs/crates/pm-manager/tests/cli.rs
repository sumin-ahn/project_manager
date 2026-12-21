//! 실행 파일 `pm-desktop` 을 처음부터 만든 환경(임시 HOME·XDG, 빈 런타임 폴더, 화면·D-Bus 변수 없음)으로 띄워 창 없이 끝나는 갈래를
//! 본다: `--version`, `--help`, 인자 오류, Linux 화면 없음. 창을 여는 갈래는 띄우지 않는다(창 확인 장치 `pm-manager-dev window-smoke` 몫).

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 새 임시 폴더. 끝나면(실패 길 포함) 지운다.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let number = COUNT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("pm-manager-cli-{name}-{}-{number}", std::process::id()));
        let _left_from_an_earlier_run = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("runtime")).expect("임시 폴더");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root.join("runtime"), std::fs::Permissions::from_mode(0o700)).expect("권한");
        }
        Scratch(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// 실행 파일을 이 폴더만 가리키는 환경으로 띄운다.
    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pm-desktop"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("LOCALAPPDATA", self.path("local"))
            .env("LANG", "C.UTF-8");
        #[cfg(windows)]
        for name in ["SystemRoot", "PATH"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.output().expect("pm-desktop 띄우기")
    }

    /// 실행이 만든 것 — 임시 폴더 아래 런타임 폴더 밖의 항목 이름.
    fn created(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .expect("임시 폴더")
            .map(|entry| entry.expect("항목").file_name().to_string_lossy().into_owned())
            .filter(|name| name != "runtime")
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _cleanup_is_best_effort = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// `--version` 은 창·GTK·포트·파일 없이 정체 한 줄(`pm-desktop <판> (<커밋>)`)과 0 이다(Python `test_version_needs_no_window`). 실행
/// 파일 이름은 `desktop_binary_name` 과 같다.
#[test]
fn version_needs_no_window() {
    let scratch = Scratch::new("version");
    let output = scratch.run(&["--version"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), format!("pm-desktop {} ({})\n", pm_core::ENGINE_REV, env!("PM_BUILD_COMMIT")));
    let name = std::path::Path::new(env!("CARGO_BIN_EXE_pm-desktop")).file_name().expect("이름").to_string_lossy().into_owned();
    assert_eq!(name, pm_core::engine_pin::desktop_binary_name(pm_core::platform::Os::CURRENT));
    assert_eq!(text(&output.stderr), "");
    assert_eq!(scratch.created(), Vec::<String>::new());
}

#[test]
fn help_prints_the_usage_and_exits_0() {
    let scratch = Scratch::new("help");
    for flag in ["--help", "-h"] {
        let output = scratch.run(&[flag]);
        assert_eq!(output.status.code(), Some(0));
        assert!(text(&output.stdout).starts_with("사용법: pm-desktop [--registry <경로>] [--port <번호>] [--log <파일>] [--smoke] [--version]\n"));
        assert!(text(&output.stdout).contains("--smoke"));
    }
    assert_eq!(scratch.created(), Vec::<String>::new());
}

/// 인자 오류는 표준 오류에 설명 한 줄과 사용법 첫 줄, 종료 코드 2 이고 아무것도 만들지 않는다.
#[test]
fn a_usage_error_exits_2_with_the_reason_on_stderr() {
    let scratch = Scratch::new("usage");
    let cases: [(&[&str], &str); 4] = [
        (&["--port", "70000", "--smoke"], r#"--port 는 0~65535 십진수다: "70000""#),
        (&["--registry", ""], "--registry 의 값이 비었다"),
        (&["--bogus"], "모르는 인자: --bogus"),
        (&["--smoke", "--smoke"], "--smoke 를 두 번 받았다"),
    ];
    for (args, reason) in cases {
        let output = scratch.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        assert_eq!(
            text(&output.stderr),
            format!("error: {reason}\n사용법: pm-desktop [--registry <경로>] [--port <번호>] [--log <파일>] [--smoke] [--version]\n"),
            "{args:?}"
        );
    }
    assert_eq!(scratch.created(), Vec::<String>::new());
}

/// Linux 에서 붙일 화면이 없으면 표준 출력 두 줄과 1 이고, 주소 줄·등록부·자료 폴더·등록 파일이 없다(창 확인과 창 실행 모두)
/// (Python `test_no_display_to_attach_to_prints_a_stdout_message_and_stops`).
#[cfg(target_os = "linux")]
#[test]
fn no_display_to_attach_to_prints_a_stdout_message_and_stops() {
    let scratch = Scratch::new("no-display");
    let registry = scratch.path("projects.json");
    let registry_text = registry.to_str().expect("UTF-8");
    for args in [vec!["--smoke", "--registry", registry_text], vec!["--registry", registry_text]] {
        let output = scratch.run(&args);
        assert_eq!(output.status.code(), Some(1), "{args:?} {}", text(&output.stderr));
        assert_eq!(
            text(&output.stdout),
            "[중단] 창을 붙일 화면을 열지 못했다 (GTK 가 화면 연결에 실패했다).\n  \
             X 서버가 있는 세션에서 실행하거나, 확인만 할 때는 `xvfb-run -a` 아래에서 돌려라.\n",
            "{args:?}"
        );
        assert!(!text(&output.stdout).contains("관리자 주소"));
        assert!(!registry.exists());
        assert!(!scratch.path("data").exists());
        assert_eq!(scratch.created(), Vec::<String>::new());
    }
}

/// `--log <파일>`(T-1159): 출력 줄은 표준 출력이 아니라 그 파일에 덧붙여 쓰이고(Linux 화면 없음 두 줄), 열지 못하면 표준 오류 한 줄과 1
/// 이며 창을 띄우지 않는다.
#[cfg(target_os = "linux")]
#[test]
fn the_log_file_takes_the_output_lines() {
    let scratch = Scratch::new("log");
    let log = scratch.path("desktop.log");
    std::fs::write(&log, "앞 줄\n").expect("쓰기");
    let log_text = log.to_str().expect("UTF-8");
    let registry = scratch.path("projects.json");
    let output = scratch.run(&["--log", log_text, "--registry", registry.to_str().expect("UTF-8")]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "");
    assert_eq!(text(&output.stderr), "");
    assert_eq!(
        std::fs::read_to_string(&log).expect("기록"),
        "앞 줄\n[중단] 창을 붙일 화면을 열지 못했다 (GTK 가 화면 연결에 실패했다).\n  \
         X 서버가 있는 세션에서 실행하거나, 확인만 할 때는 `xvfb-run -a` 아래에서 돌려라.\n"
    );
    let missing = scratch.path("없는 폴더").join("desktop.log");
    let output = scratch.run(&["--log", missing.to_str().expect("UTF-8")]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert!(text(&output.stderr).starts_with(&format!("[중단] 기록 파일을 열지 못했다: {} (", missing.display())), "{}", text(&output.stderr));
    assert_eq!(scratch.created(), ["desktop.log"]);
}

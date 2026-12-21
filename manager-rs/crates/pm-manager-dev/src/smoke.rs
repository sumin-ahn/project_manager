//! 가상 화면 창 확인 `window-smoke [--out <폴더>]` (옛 `ui.py window-smoke`, T-1157 의 동작 그대로, T-1159 설계 10.1절).
//!
//! 관리자 실행 파일(`--out` 이면 그 폴더의 릴리즈 자산, 없으면 dist 빌드)을 처음부터 만든 실행 환경(임시 HOME·XDG·런타임 폴더, 화면·
//! D-Bus·하네스 변수 없음)과 가상 화면(`xvfb-run -a`)에서 `--smoke` 로 돌리고, 출력·남긴 파일·끝난 뒤 프로세스 그룹에 남은 프로세스를
//! 본다. 사용자 화면에 닿는 길이 없다(`DISPLAY`·`WAYLAND_DISPLAY` 를 넘기지 않는다). Linux 만이다(그 밖 OS 는 종료 코드 2).
#![cfg_attr(not(target_os = "linux"), allow(dead_code))] // 판정 함수와 줄 상수는 Linux 창 확인과 시험만 쓴다.

use crate::Failure;
use std::path::Path;

/// 창 확인 결과 줄 머리(관리자 `smoke.rs` 의 통과 줄).
const SMOKE_OK_LINE: &str = "smoke ok — 화면 로드 · 등록 프로젝트 0개";
const ADDRESS_HEAD: &str = "관리자 주소: http://127.0.0.1:";
const WEB_PROCESS_LEFT: &str = "WebProcess didn't exit";

/// 창 확인 출력과 남긴 파일의 문제들(비면 통과).
pub(crate) fn window_smoke_problems(rc: Option<i32>, stdout: &str, stderr: &str, registry_made: bool, webview_made: bool, applications_made: bool) -> Vec<String> {
    let mut problems = Vec::new();
    match rc {
        Some(0) => {}
        Some(code) => problems.push(format!("종료 코드 {code}")),
        None => problems.push("신호로 끝났다".to_string()),
    }
    let port = stdout.lines().next().and_then(|line| line.strip_prefix(ADDRESS_HEAD)).and_then(|port| {
        if port.bytes().all(|byte| byte.is_ascii_digit()) {
            port.parse::<u32>().ok()
        } else {
            None
        }
    });
    if !port.is_some_and(|port| (1..=65535).contains(&port)) {
        problems.push("표준 출력 첫 줄이 주소 줄이 아니다".to_string());
    }
    if !stdout.lines().any(|line| line.starts_with(SMOKE_OK_LINE)) {
        problems.push(format!("'{SMOKE_OK_LINE}' 줄이 없다"));
    }
    if stdout.contains(WEB_PROCESS_LEFT) || stderr.contains(WEB_PROCESS_LEFT) {
        problems.push(format!("'{WEB_PROCESS_LEFT}' 줄이 있다(웹 프로세스를 끝내지 않았다)"));
    }
    if registry_made {
        problems.push("등록부가 생겼다".to_string());
    }
    if !webview_made {
        problems.push("웹뷰 자료 폴더가 없다".to_string());
    }
    if applications_made {
        problems.push("데스크톱 등록 파일 폴더가 생겼다(창 확인은 등록하지 않는다)".to_string());
    }
    problems
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn window_smoke(_out: Option<&Path>) -> Result<i32, Failure> {
    eprintln!("[uidev] 가상 화면이 없어 돌리지 않는다 (window-smoke 는 Linux 만)");
    Ok(2)
}

#[cfg(target_os = "linux")]
pub(crate) fn window_smoke(out: Option<&Path>) -> Result<i32, Failure> {
    linux::window_smoke(out)
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{window_smoke_problems, SMOKE_OK_LINE};
    use crate::dist::{build_manager, host_target};
    use crate::{log, target_dir, Failure};
    use pm_core::manager_launch_rules::manager_asset_name;
    use std::ffi::OsString;
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const VIRTUAL_DISPLAY_RUNNER: &str = "xvfb-run";
    const RUNTIME_MODE: u32 = 0o700;
    const WINDOW_SMOKE_TIMEOUT: Duration = Duration::from_secs(120);
    const GROUP_EMPTY_WAIT: Duration = Duration::from_secs(5);
    const POLL: Duration = Duration::from_millis(100);
    /// `/proc/<pid>/stat` 의 이름 칸(괄호) 뒤 칸들 가운데 프로세스 그룹 번호의 자리(state ppid pgrp).
    const STAT_GROUP_FIELD: usize = 2;
    /// 데스크톱 앱의 웹뷰 자료 폴더(`pm-manager` crate `data_dir::WEBVIEW_FOLDER` 와 같은 엔진 상수).
    const WEBVIEW_FOLDER: [&str; 3] = [pm_core::engine_place_rules::DATA_FOLDER, pm_core::manager_launch_rules::DESKTOP_FOLDER, pm_core::manager_launch_rules::WEBVIEW_FOLDER_NAME];

    fn failed(context: &str, error: impl std::fmt::Display) -> Failure {
        Failure(format!("{context} ({error})"))
    }

    fn on_path(name: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
    }

    /// 그 프로세스 그룹에 든 pid(이미 끝나 읽지 못하는 것은 빠진다).
    fn group_members(group: u32) -> Vec<u32> {
        let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()))
            .filter(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().is_some_and(|text| {
                    let fields: Vec<&str> = text.rfind(')').map(|at| text[at + 2..].split_whitespace().collect()).unwrap_or_default();
                    fields.get(STAT_GROUP_FIELD).and_then(|value| value.parse::<u32>().ok()) == Some(group)
                })
            })
            .collect()
    }

    fn kill(target: &str) {
        let _already_gone = Command::new("kill").args(["-KILL", "--", target]).stdin(Stdio::null()).stderr(Stdio::null()).status();
    }

    /// 그룹이 빌 때까지 기다리고(상한), 남은 프로세스는 끊는다. 기다린 끝에 남았던 pid 를 돌려준다.
    fn end_group(group: u32) -> Vec<u32> {
        let started = Instant::now();
        let mut left = group_members(group);
        while !left.is_empty() && started.elapsed() < GROUP_EMPTY_WAIT {
            std::thread::sleep(POLL);
            left = group_members(group);
        }
        for pid in &left {
            kill(&pid.to_string());
        }
        left
    }

    fn reader(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _partial_is_kept = stream.read_to_end(&mut bytes);
            bytes
        })
    }

    pub(super) fn window_smoke(out: Option<&Path>) -> Result<i32, Failure> {
        if !on_path(VIRTUAL_DISPLAY_RUNNER) {
            return Err(Failure(format!("{VIRTUAL_DISPLAY_RUNNER} 이 없다 (Debian 계열: sudo apt-get install -y xvfb)")));
        }
        let target = host_target()?;
        let program: PathBuf = match out {
            Some(folder) => {
                let asset = folder.join(manager_asset_name(target));
                if !asset.is_file() {
                    return Err(Failure(format!("관리자 자산이 없다: {}", asset.display())));
                }
                asset
            }
            None => build_manager(target)?,
        };
        let smoke_dir = target_dir().join("window-smoke");
        match std::fs::remove_dir_all(&smoke_dir) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&smoke_dir.display().to_string(), error)),
        }
        let (home, runtime, scratch) = (smoke_dir.join("home"), smoke_dir.join("runtime"), smoke_dir.join("tmp"));
        for folder in [&home, &runtime, &scratch] {
            std::fs::create_dir_all(folder).map_err(|error| failed(&folder.display().to_string(), error))?;
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(RUNTIME_MODE)).map_err(|error| failed("런타임 폴더", error))?;
        let registry = scratch.join("projects.json");
        let data_home = home.join("data");
        let environment: Vec<(&str, OsString)> = vec![
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("LANG", "C.UTF-8".into()),
            ("HOME", home.clone().into_os_string()),
            ("XDG_CONFIG_HOME", home.join("config").into_os_string()),
            ("XDG_CACHE_HOME", home.join("cache").into_os_string()),
            ("XDG_DATA_HOME", data_home.clone().into_os_string()),
            ("XDG_RUNTIME_DIR", runtime.into_os_string()),
            ("TMPDIR", scratch.clone().into_os_string()),
        ];
        let started = Instant::now();
        let mut child = Command::new(VIRTUAL_DISPLAY_RUNNER)
            .arg("-a")
            .arg(&program)
            .args(["--smoke", "--registry"])
            .arg(&registry)
            .current_dir(&scratch)
            .env_clear()
            .envs(environment)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| failed("xvfb-run 을 띄우지 못했다", error))?;
        let group = child.id();
        let stdout_reader = reader(child.stdout.take().expect("piped"));
        let stderr_reader = reader(child.stderr.take().expect("piped"));
        let mut timed_out = false;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|error| failed("xvfb-run 상태", error))? {
                break status;
            }
            if started.elapsed() >= WINDOW_SMOKE_TIMEOUT {
                timed_out = true;
                kill(&format!("-{group}"));
                break child.wait().map_err(|error| failed("xvfb-run 거두기", error))?;
            }
            std::thread::sleep(POLL);
        };
        let left = end_group(group);
        let stdout = String::from_utf8_lossy(&stdout_reader.join().unwrap_or_default()).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_reader.join().unwrap_or_default()).into_owned();
        let webview = WEBVIEW_FOLDER.iter().fold(data_home.clone(), |path, part| path.join(part));
        let mut problems = window_smoke_problems(status.code(), &stdout, &stderr, registry.exists(), webview.is_dir(), data_home.join("applications").exists());
        if timed_out {
            problems.insert(0, format!("{}초 안에 끝나지 않아 그룹을 끊었다", WINDOW_SMOKE_TIMEOUT.as_secs()));
        }
        if !left.is_empty() {
            problems.push(format!("끝난 뒤 {}초 안에 프로세스 그룹이 비지 않았다(남은 pid {left:?})", GROUP_EMPTY_WAIT.as_secs()));
        }
        if !problems.is_empty() {
            print!("--- 표준 출력\n{stdout}--- 표준 오류\n{stderr}");
            return Err(Failure(format!("창 확인 실패: {}", problems.join("; "))));
        }
        let ok_line = stdout.lines().find(|line| line.starts_with(SMOKE_OK_LINE)).unwrap_or_default().to_string();
        log(&format!("창 확인 통과: {ok_line} ({:.1}초)", started.elapsed().as_secs_f64()));
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK_OUT: &str = "관리자 주소: http://127.0.0.1:41234\nsmoke ok — 화면 로드 · 등록 프로젝트 0개\n";

    /// 통과 조건(종료 코드 0, 첫 줄 주소, 통과 줄, 웹 프로세스 남김 없음, 등록부·등록 파일 없음, 웹뷰 자료 폴더 있음)과 하나씩 어긋난 사례.
    #[test]
    fn the_window_smoke_problems_name_each_failure() {
        assert!(window_smoke_problems(Some(0), OK_OUT, "", false, true, false).is_empty());
        assert_eq!(window_smoke_problems(Some(1), OK_OUT, "", false, true, false), ["종료 코드 1"]);
        assert_eq!(window_smoke_problems(None, OK_OUT, "", false, true, false), ["신호로 끝났다"]);
        assert_eq!(window_smoke_problems(Some(0), &format!("x\n{OK_OUT}"), "", false, true, false), ["표준 출력 첫 줄이 주소 줄이 아니다"]);
        for port in ["0", "65536", "+1", "1a", ""] {
            let out = format!("관리자 주소: http://127.0.0.1:{port}\nsmoke ok — 화면 로드 · 등록 프로젝트 0개\n");
            assert_eq!(window_smoke_problems(Some(0), &out, "", false, true, false), ["표준 출력 첫 줄이 주소 줄이 아니다"], "{port}");
        }
        assert_eq!(window_smoke_problems(Some(0), "관리자 주소: http://127.0.0.1:5\n", "", false, true, false).len(), 1);
        assert_eq!(window_smoke_problems(Some(0), OK_OUT, "WebProcess didn't exit", false, true, false).len(), 1);
        assert_eq!(window_smoke_problems(Some(0), OK_OUT, "", true, true, false), ["등록부가 생겼다"]);
        assert_eq!(window_smoke_problems(Some(0), OK_OUT, "", false, false, false), ["웹뷰 자료 폴더가 없다"]);
        assert_eq!(window_smoke_problems(Some(0), OK_OUT, "", false, true, true), ["데스크톱 등록 파일 폴더가 생겼다(창 확인은 등록하지 않는다)"]);
    }
}

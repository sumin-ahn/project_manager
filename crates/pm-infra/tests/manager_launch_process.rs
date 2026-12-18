//! `pm config manager` 의 바깥 일을 실제 프로세스로 본다 (T-1159 설계 9.2절, AT-003).
//!
//! - POSIX: sh 가짜 관리자로 새 세션, 작업 폴더, 기록 파일로 가는 출력, 주소 전 끝(rc 127 로더 줄), 짧은 상한의 시간 초과 뒤 남은
//!   프로세스 없음. 띄운 가짜는 시험이 끝날 때(실패 길 포함) pid 로 끊는다.
//! - 실행 권한, `pm` 사본.
//! - 가짜 PowerShell(Unix sh, Windows cmd): 시작 출력 판정, 반환값 8, 실패 글, 시간 초과. 어느 것도 다른 길로 넘어가지 않는다.

use crate::fake_exec;

use pm_core::exit::Exit;
use pm_core::manager_launch_rules::ManagerTarget;
use pm_infra::env::Env;
#[cfg(unix)]
use pm_infra::manager_launch::ensure_runnable;
use pm_infra::manager_launch::{place_pm_copy, place_under, start_outside_job, ManagerStop};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// 시험 폴더. 끝날 때(실패 길 포함) 기록된 pid 를 끊고 폴더를 지운다.
struct Scratch {
    dir: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    pids: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let number = COUNT.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mgr-launch-{tag}-{}-{number}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let pids = dir.join("pids");
        Scratch { dir, pids }
    }

    /// 가짜가 적은 pid 들.
    #[cfg(unix)]
    fn recorded(&self) -> Vec<i32> {
        std::fs::read_to_string(&self.pids).unwrap_or_default().split_whitespace().filter_map(|pid| pid.parse().ok()).collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        for pid in self.recorded() {
            // SAFETY: 값 인자만 넘긴다. 이 시험이 띄운 가짜의 pid 다(이미 끝났으면 ESRCH).
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 엔진 환경 — PATH(하네스 폴더 없는 것은 부르는 쪽이 정하지 않는다: 가짜만 절대 경로로 띄운다)와 Windows 필수 키.
fn engine_env() -> Env {
    let pairs: Vec<(String, std::ffi::OsString)> = ["PATH", "PATHEXT", "SYSTEMROOT", "SystemRoot", "ComSpec", "TEMP", "TMP"]
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name.to_string(), value)))
        .collect();
    Env::from_pairs(pairs)
}

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: 신호 0 은 있는지만 묻는다.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// 끊은 pid 가 없어졌는가 — 끝난 뒤 새 부모가 거두기 전의 좀비(`Z`)도 끝난 것으로 본다(5초까지 기다린다).
#[cfg(unix)]
fn gone(pid: i32) -> bool {
    for _ in 0..100 {
        let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|text| text[text.rfind(')').unwrap() + 2..].starts_with('Z'));
        if !alive(pid) || zombie {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// `/proc/<pid>/stat` 의 세션 번호.
#[cfg(target_os = "linux")]
fn session_of(pid: i32) -> i32 {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = text[text.rfind(')').unwrap() + 2..].split_whitespace().collect();
    fields[3].parse().unwrap()
}

#[cfg(unix)]
mod posix {
    use super::*;
    use pm_infra::manager_launch::launch_and_wait;

    /// 판 폴더에 `body` 를 실행 내용으로 갖는 가짜 관리자를 둔다.
    fn fake_manager(scratch: &Scratch, body: &str) -> pm_infra::manager_launch::ManagerPlace {
        let place = place_under(scratch.dir.join("data"), "v9.9.9", ManagerTarget::LinuxX86_64);
        std::fs::create_dir_all(&place.version_dir).unwrap();
        let script = format!("#!/bin/sh\necho $$ >> '{}'\n{body}\n", scratch.pids.display());
        fake_exec::write_executable(&place.asset, script);
        place
    }

    /// 새 세션, 작업 폴더는 판 폴더, 표준 출력·오류는 기록 파일(덧붙여 쓰기), 주소 줄이 나오면 곧바로 돌아오고 관리자는 산다.
    #[test]
    fn the_manager_runs_in_a_new_session_and_writes_to_the_log() {
        let scratch = Scratch::new("ready");
        let place = fake_manager(&scratch, "pwd\necho '관리자 주소: http://127.0.0.1:9/fake'\necho 오류 >&2\nexec sleep 300");
        std::fs::create_dir_all(&place.version_dir).unwrap();
        std::fs::write(&place.log, "지난 실행의 주소 줄\n관리자 주소: http://old/\n").unwrap();
        let address = launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None).unwrap();
        assert_eq!(address, "http://127.0.0.1:9/fake", "지난 실행의 기록은 비운다");
        let pid = scratch.recorded()[0];
        assert!(alive(pid), "주소 뒤에도 관리자는 산다");
        #[cfg(target_os = "linux")]
        assert_eq!(session_of(pid), pid, "새 세션");
        let mut log = String::new();
        for _ in 0..100 {
            log = std::fs::read_to_string(&place.log).unwrap();
            if log.contains("오류") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let version_dir = place.version_dir.canonicalize().unwrap();
        assert!(log.starts_with(&format!("{}\n관리자 주소: http://127.0.0.1:9/fake\n", version_dir.display())), "{log}");
        assert!(log.contains("오류\n"), "{log}");
    }

    /// 짧은 상한의 시간 초과 뒤 가짜 관리자와 그 자식이 남지 않는다(M17, 1).
    #[test]
    fn a_silent_manager_is_ended_after_the_limit() {
        let scratch = Scratch::new("silent");
        let pids = scratch.pids.display().to_string();
        let place = fake_manager(&scratch, &format!("sleep 300 &\necho $! >> '{pids}'\nwait"));
        let wait = Duration::from_millis(500);
        match launch_and_wait(&place, &engine_env(), &scratch.dir, wait, None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
                assert_eq!(lines[0], format!("[중단] 0초 안에 관리자 주소가 나오지 않았다 (기록: {}).", place.log.display()));
                assert_eq!(lines[1], "  띄운 관리자는 끝냈다.");
            }
            other => panic!("{other:?}"),
        }
        let recorded = scratch.recorded();
        assert_eq!(recorded.len(), 2, "가짜와 그 자식: {recorded:?}");
        for pid in recorded {
            assert!(gone(pid), "끊은 뒤 남은 pid {pid}");
        }
    }

    /// 주소 전 rc 127 과 로더 줄 → 라이브러리 설치 안내와 3(Linux). 로더 줄 없는 rc 127 은 기록 줄과 1.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_early_loader_failure_asks_for_the_library() {
        let scratch = Scratch::new("loader");
        let loader = "x: error while loading shared libraries: libfake-4.1.so.0: cannot open shared object file: No such file or directory";
        let place = fake_manager(&scratch, &format!("echo '{loader}' >&2\nexit 127"));
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Unsuccessful }) => {
                assert!(lines[0].starts_with("[중단] 관리자 앱에 필요한 라이브러리 libfake-4.1.so.0 이 이 PC 에 없다. "), "{lines:?}");
                assert!(lines[1..].iter().all(|line| line.starts_with("  sudo ") && line.contains(" -y ")), "{lines:?}");
            }
            other => panic!("{other:?}"),
        }
        let scratch = Scratch::new("rc127");
        let place = fake_manager(&scratch, "echo '다른 줄'\nexit 127");
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => assert_eq!(lines, ["다른 줄"]),
            other => panic!("{other:?}"),
        }
    }

    /// 실행 파일이 아닌 자산은 띄우지 못한 까닭(M11)과 1.
    #[test]
    fn a_manager_that_cannot_start_is_reported() {
        let scratch = Scratch::new("noexec");
        let place = place_under(scratch.dir.join("data"), "v9.9.9", ManagerTarget::LinuxX86_64);
        std::fs::create_dir_all(&place.version_dir).unwrap();
        std::fs::write(&place.asset, "x").unwrap();
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
                assert!(lines[0].starts_with(&format!("[중단] 관리자를 띄우지 못했다: {} (", place.asset.display())), "{lines:?}")
            }
            other => panic!("{other:?}"),
        }
    }
}

/// Python `test_prepare_gives_the_macos_executable_its_run_permission`(바꿔 옮김: Unix 모두 0755, 매번).
#[cfg(unix)]
#[test]
fn the_asset_gets_its_run_permission() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("mode");
    let asset = scratch.dir.join("pm-manager-linux-x86_64");
    std::fs::write(&asset, "x").unwrap();
    std::fs::set_permissions(&asset, std::fs::Permissions::from_mode(0o644)).unwrap();
    ensure_runnable(&asset).unwrap();
    assert_eq!(std::fs::metadata(&asset).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(ensure_runnable(&scratch.dir.join("없음")).is_err(), "없는 자산은 엔진 오류");
}

/// 판 폴더의 `pm` 사본: 없으면 쓰고, 같으면 그대로, 다르면 바꾼다(받는 중 이름은 남지 않는다).
#[test]
fn the_pm_copy_follows_this_pm() {
    let scratch = Scratch::new("pmcopy");
    let target = if cfg!(windows) { ManagerTarget::WindowsX86_64 } else { ManagerTarget::LinuxX86_64 };
    let place = place_under(scratch.dir.join("data"), "v9.9.9", target);
    std::fs::create_dir_all(&place.version_dir).unwrap();
    let this_pm = scratch.dir.join("this-pm");
    std::fs::write(&this_pm, "판 하나").unwrap();
    place_pm_copy(&place, &this_pm).unwrap();
    assert_eq!(std::fs::read(&place.pm_copy).unwrap(), "판 하나".as_bytes());
    let written = std::fs::metadata(&place.pm_copy).unwrap().modified().unwrap();
    place_pm_copy(&place, &this_pm).unwrap();
    assert_eq!(std::fs::metadata(&place.pm_copy).unwrap().modified().unwrap(), written, "같으면 쓰지 않는다");
    std::fs::write(&this_pm, "판 둘").unwrap();
    place_pm_copy(&place, &this_pm).unwrap();
    assert_eq!(std::fs::read(&place.pm_copy).unwrap(), "판 둘".as_bytes());
    assert!(!place.pm_partial.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&place.pm_copy).unwrap().permissions().mode() & 0o777, 0o755);
    }
}

/// 판이 다른 두 받기가 함께 돌아도 각자 자기 받는 중 파일에 받는다(리뷰 F-001). 가짜 curl 이 v2 자산을 4바이트 쓰고 표지를 만든 뒤
/// 1초 쉬고 나머지를 쓴다. 그 사이에 v1 받기를 끝까지 돌린다. 받는 중 파일을 함께 쓰면 v1 판 폴더에 확인하지 않은 바이트가 놓이고 v2 는
/// 받는 중 파일을 잃는다.
#[cfg(unix)]
#[test]
fn two_versions_fetching_together_keep_their_own_partial_files() {
    use pm_core::manager_launch_rules::manager_asset_name;
    use pm_core::sha256::sha256_hex;
    use pm_infra::manager_launch::fetch_asset;
    use std::time::Instant;

    let scratch = Scratch::new("twover");
    let target = ManagerTarget::LinuxX86_64;
    let name = manager_asset_name(target);
    let release = scratch.dir.join("release");
    let versions = [("v1", vec![b'A'; 100]), ("v2", vec![b'B'; 100])];
    for (version, bytes) in &versions {
        let dir = release.join("download").join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(&name), bytes).unwrap();
        std::fs::write(dir.join("SHA256SUMS"), format!("{}  {name}\n", sha256_hex(bytes))).unwrap();
    }
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let started = scratch.dir.join("v2-started");
    let curl = format!(
        "#!/bin/sh\nout=\"\"; prev=\"\"; last=\"\"\nfor a in \"$@\"; do if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi; prev=\"$a\"; last=\"$a\"; done\n\
         src=\"${{last#file://}}\"\ncase \"$last\" in\n  */download/v2/{name})\n    exec 3>\"$out\"\n    head -c 4 \"$src\" >&3\n    : > '{}'\n\
         sleep 1\n    tail -c +5 \"$src\" >&3\n    exec 3>&-\n    ;;\n  *) cat \"$src\" > \"$out\" ;;\nesac\n",
        started.display()
    );
    fake_exec::write_executable(&bin.join("curl"), curl);
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let root = scratch.dir.join("data");
    std::fs::create_dir_all(&root).unwrap();
    let url = format!("file://{}", release.display());
    let first = place_under(root.clone(), "v1", target);
    let second = place_under(root.clone(), "v2", target);
    let late = {
        let (place, url, path, cwd) = (second.clone(), url.clone(), path.clone(), scratch.dir.clone());
        std::thread::spawn(move || fetch_asset(&place, &url, "v2", &Env::from_pairs([("PATH", path.as_str())]), &cwd, None))
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let early = fetch_asset(&first, &url, "v1", &Env::from_pairs([("PATH", path.as_str())]), &scratch.dir, None);
    let late = late.join().unwrap();
    assert!(started.exists(), "v2 받기가 받는 중 파일에 쓰기 시작하지 않았다");
    assert!(early.is_ok(), "v1: {early:?}");
    assert!(late.is_ok(), "v2: {late:?}");
    for ((version, bytes), place) in versions.iter().zip([&first, &second]) {
        assert_eq!(sha256_hex(&std::fs::read(&place.asset).unwrap()), sha256_hex(bytes), "{version} 판 폴더의 자산이 그 판의 SHA256SUMS 와 다르다");
    }
    let left: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|entry| entry.ends_with(".partial"))
        .collect();
    assert!(left.is_empty(), "받는 중 파일이 남았다: {left:?}");
}

/// 가짜 PowerShell — `body` 를 내용으로 갖는 sh(Unix)·cmd(Windows) 스크립트.
fn fake_powershell(scratch: &Scratch, unix_body: &str, windows_body: &str) -> PathBuf {
    if cfg!(windows) {
        let path = scratch.dir.join("powershell.cmd");
        fake_exec::write_executable(&path, format!("@echo off\r\n{windows_body}\r\n"));
        path
    } else {
        let path = scratch.dir.join("powershell");
        fake_exec::write_executable(&path, format!("#!/bin/sh\n{unix_body}\n"));
        path
    }
}

fn started(scratch: &Scratch, powershell: &Path, limit: Duration) -> Result<u32, ManagerStop> {
    start_outside_job(powershell, "script", &engine_env(), &scratch.dir, limit, None, "C:\\m\\pm-manager-windows-x86_64.exe")
}

const KEPT: &str = "  받은 관리자 앱은 그대로 있다: C:\\m\\pm-manager-windows-x86_64.exe 을 탐색기나 터미널에서 직접 실행할 수 있다.";

fn assert_stopped(result: Result<u32, ManagerStop>, reason: &str) {
    match result {
        Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
            assert_eq!(lines, [format!("[중단] 관리자를 하네스 밖에서 띄우지 못했다 ({reason})."), KEPT.to_string()]);
        }
        other => panic!("{other:?}"),
    }
}

/// Python `test_windows_runs_the_downloaded_executable_itself` 의 시작 출력 판정, `test_windows_launch_stops_without_falling_back_when_wmi_fails`
/// (반환값 8), `test_windows_launch_shows_why_the_manager_could_not_start`(rc 와 표준 오류 첫 줄), 띄우지 못한 PowerShell.
#[test]
fn the_powershell_result_decides_the_start() {
    let scratch = Scratch::new("ps");
    let ok = fake_powershell(&scratch, "echo 0; echo 4242", "echo 0\r\necho 4242");
    assert_eq!(started(&scratch, &ok, Duration::from_secs(60)).unwrap(), 4242);
    let scratch = Scratch::new("ps8");
    let eight = fake_powershell(&scratch, "echo 8", "echo 8");
    assert_stopped(started(&scratch, &eight, Duration::from_secs(60)), "Win32_Process.Create 반환값 8");
    let scratch = Scratch::new("psfail");
    let failing = fake_powershell(&scratch, "echo 'WMI 서비스가 답하지 않는다' >&2; exit 1", "echo WMI failed 1>&2\r\nexit /b 1");
    let reason = if cfg!(windows) { "PowerShell rc 1: WMI failed" } else { "PowerShell rc 1: WMI 서비스가 답하지 않는다" };
    assert_stopped(started(&scratch, &failing, Duration::from_secs(60)), reason);
    let scratch = Scratch::new("psnone");
    match started(&scratch, &scratch.dir.join("없는-powershell"), Duration::from_secs(60)) {
        Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
            assert!(lines[0].starts_with("[중단] 관리자를 하네스 밖에서 띄우지 못했다 (PowerShell 을 띄우지 못했다: "), "{lines:?}");
            assert_eq!(lines[1], KEPT);
        }
        other => panic!("{other:?}"),
    }
}

/// Python `test_windows_start_stops_when_powershell_does_not_finish`: 상한을 넘기면 끊고 [중단] 한 갈래(1).
#[test]
fn a_powershell_that_does_not_finish_is_stopped() {
    let scratch = Scratch::new("pshang");
    let hanging = fake_powershell(&scratch, "exec sleep 30", "ping -n 31 127.0.0.1 > nul");
    let started_at = std::time::Instant::now();
    assert_stopped(started(&scratch, &hanging, Duration::from_secs(1)), "PowerShell 이 1초 안에 끝나지 않았다");
    assert!(started_at.elapsed() < Duration::from_secs(25), "끊지 않고 기다렸다");
}

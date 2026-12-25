//! `pm desktop` 의 바깥 일을 실제 프로세스로 본다 (T-1159 설계 9.2절, T-1182 설계 TS1·TS2절).
//!
//! - POSIX: sh 가짜 데스크톱 앱으로 새 세션, 작업 폴더(데스크톱 자료), 기록 파일로 가는 출력, 주소 전 끝, 짧은 상한의 시간 초과 뒤
//!   남은 프로세스 없음. 띄운 가짜는 시험이 끝날 때(실패 길 포함) pid 로 끊는다.
//! - 실행 권한, 데스크톱 앱 판 확인 네 갈래, `file://` 거울에서 받아 놓기·sha256 다름·다른 빌드·릴리즈 없음(확인 전 이름이 남지 않음).
//! - 가짜 PowerShell(Unix sh, Windows cmd): 시작 출력 판정, 반환값 8, 실패 글, 시간 초과. 어느 것도 다른 길로 넘어가지 않는다.

use crate::fake_exec;

use pm_core::exit::Exit;
use pm_infra::env::Env;
#[cfg(unix)]
use pm_infra::manager_launch::{ensure_runnable, ManagerPlace};
use pm_infra::manager_launch::{start_outside_job, ManagerStop};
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

/// 시험 폴더 안의 자리(Unix) — 이 pm 폴더 `<dir>/bin`, 자료 자리 `<dir>/data/project_manager`.
/// 실행할 자리에 바이트를 실행 권한 없이 둔다. 그 자리의 쓰기는 자식 프로세스(`cp`)가 한다(`fake_exec` 머리 주석의 ETXTBSY 경합):
/// 이 프로세스는 실행하지 않는 옆 파일에만 쓴다.
#[cfg(unix)]
fn put(path: &std::path::Path, bytes: impl AsRef<[u8]>) {
    let source = path.with_extension("bytes");
    std::fs::write(&source, bytes).unwrap();
    fake_exec::copy_executable(&source, path);
    std::fs::remove_file(&source).unwrap();
}

#[cfg(unix)]
fn lab_place(scratch: &Scratch) -> ManagerPlace {
    use pm_core::engine_place_rules::{pc_places, HomeValue};
    let data = scratch.dir.join("data").display().to_string();
    let home = HomeValue::Path(scratch.dir.join("home").display().to_string());
    let places = pc_places(pm_core::platform::Os::Other, Some(&data), &home, None).unwrap();
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    pm_infra::manager_launch::place_beside(&bin, places, pm_core::manager_launch_rules::ManagerTarget::LinuxX86_64)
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

    /// 이 pm 폴더에 `body` 를 실행 내용으로 갖는 가짜 데스크톱 앱을 둔다.
    fn fake_manager(scratch: &Scratch, body: &str) -> ManagerPlace {
        let place = lab_place(scratch);
        let script = format!("#!/bin/sh\necho $$ >> '{}'\n{body}\n", scratch.pids.display());
        fake_exec::write_executable(&place.desktop, script);
        place
    }

    /// 새 세션, 작업 폴더는 데스크톱 자료 폴더(없으면 만든다), 표준 출력·오류는 기록 파일(덧붙여 쓰기), 주소 줄이 나오면 곧바로 돌아오고
    /// 관리자는 산다.
    #[test]
    fn the_manager_runs_in_a_new_session_and_writes_to_the_log() {
        let scratch = Scratch::new("ready");
        let place = fake_manager(&scratch, "pwd\necho '관리자 주소: http://127.0.0.1:9/fake'\necho 오류 >&2\nexec sleep 300");
        assert!(!place.data.exists());
        let address = launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None).unwrap();
        assert_eq!(address, "http://127.0.0.1:9/fake");
        std::fs::write(&place.log, "지난 실행의 주소 줄\n관리자 주소: http://old/\n").unwrap();
        let address = launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None).unwrap();
        assert_eq!(address, "http://127.0.0.1:9/fake", "지난 실행의 기록은 비운다");
        let pid = scratch.recorded()[1];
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
        let data = place.data.canonicalize().unwrap();
        assert!(log.starts_with(&format!("{}\n관리자 주소: http://127.0.0.1:9/fake\n", data.display())), "{log}");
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

    /// 주소 전 rc 127 은 로더 줄이 있어도 기록 줄과 1 이다(라이브러리 부족은 띄우기 전 판 확인이 가른다).
    #[test]
    fn an_early_rc_127_passes_its_lines() {
        let scratch = Scratch::new("loader");
        let loader = "x: error while loading shared libraries: libfake-4.1.so.0: cannot open shared object file: No such file or directory";
        let place = fake_manager(&scratch, &format!("echo '{loader}' >&2\nexit 127"));
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => assert_eq!(lines, [loader, pm_core::manager_launch_rules::SEE_LOG]),
            other => panic!("{other:?}"),
        }
        let scratch = Scratch::new("rc127");
        let place = fake_manager(&scratch, "echo '다른 줄'\nexit 127");
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => assert_eq!(lines, ["다른 줄", pm_core::manager_launch_rules::SEE_LOG]),
            other => panic!("{other:?}"),
        }
    }

    /// 실행 파일이 아닌 자산은 띄우지 못한 까닭(M11)과 1.
    #[test]
    fn a_manager_that_cannot_start_is_reported() {
        let scratch = Scratch::new("noexec");
        let place = lab_place(&scratch);
        put(&place.desktop, "x");
        match launch_and_wait(&place, &engine_env(), &scratch.dir, Duration::from_secs(60), None) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
                assert!(lines[0].starts_with(&format!("[중단] 관리자를 띄우지 못했다: {} (", place.desktop.display())), "{lines:?}")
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
    let asset = scratch.dir.join("pm-desktop");
    std::fs::write(&asset, "x").unwrap();
    std::fs::set_permissions(&asset, std::fs::Permissions::from_mode(0o644)).unwrap();
    ensure_runnable(&asset).unwrap();
    assert_eq!(std::fs::metadata(&asset).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(ensure_runnable(&scratch.dir.join("없음")).is_err(), "없는 자산은 엔진 오류");
}

#[cfg(unix)]
mod judge_and_fetch {
    //! 판 확인 네 갈래와 `file://` 거울 받기 — 가짜 데스크톱 앱은 정체 줄을 내는 sh 스크립트, curl 은 이 PC 의 curl(`file://` 만 받는다).
    use super::*;
    use pm_core::engine_pin::EngineIdentity;
    use pm_core::manager_launch_rules::{build_hint_line, DesktopCopy};
    use pm_core::sha256::sha256_hex;
    use pm_infra::manager_launch::{desktop_copy, fetch_desktop};

    fn running() -> EngineIdentity {
        EngineIdentity { version: "v9.9.9".into(), commit: "a".repeat(40) }
    }

    /// 정체 줄 `line` 을 내는 가짜 데스크톱 앱 바이트.
    fn says(line: &str) -> String {
        format!("#!/bin/sh\necho '{line}'\n")
    }

    fn env() -> Env {
        Env::from_pairs([("PATH", "/usr/bin:/bin")])
    }

    /// `<dir>/rel/download/v9.9.9/` 에 자산 `body` 와 `SHA256SUMS`(`sums` 가 없으면 바른 sha256) 를 둔 거울의 주소.
    fn mirror(scratch: &Scratch, place: &ManagerPlace, body: &str, sums: Option<String>) -> String {
        let folder = scratch.dir.join("rel").join("download").join("v9.9.9");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(&place.name), body).unwrap();
        let sums = sums.unwrap_or_else(|| format!("{}  {}\n", sha256_hex(body.as_bytes()), place.name));
        std::fs::write(folder.join("SHA256SUMS"), sums).unwrap();
        format!("file://{}", scratch.dir.join("rel").display())
    }

    fn lines_of(result: Result<(), ManagerStop>) -> Vec<String> {
        match result {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => lines,
            other => panic!("{other:?}"),
        }
    }

    /// 판 확인: 없음, 같음, 다른 빌드, 데스크톱 앱 아님(아무 말 없이 0, pm 정체 줄, 0 아닌 종료), Linux 의 로더 줄과 127. 판정은 실행
    /// 권한만 두고 바이트를 바꾸지 않는다.
    #[test]
    fn the_copy_beside_this_pm_is_judged_by_its_version_line() {
        let scratch = Scratch::new("judge");
        let place = lab_place(&scratch);
        let judge = || desktop_copy(&place, &running(), &env(), &scratch.dir, None).unwrap();
        assert_eq!(judge(), None);
        put(&place.desktop, says(&running().desktop_line()));
        assert_eq!(judge(), Some(DesktopCopy::Same), "실행 권한이 없던 파일도 판정한다");
        let older = EngineIdentity { version: "v0.0.1".into(), commit: "a".repeat(40) };
        put(&place.desktop, says(&older.desktop_line()));
        assert_eq!(judge(), Some(DesktopCopy::Other(older)));
        put(&place.desktop, "#!/bin/sh\nexit 0\n");
        assert_eq!(judge(), Some(DesktopCopy::NotDesktop("정체 줄이 아니다: ".into())));
        put(&place.desktop, says(&running().version_line()));
        assert!(matches!(judge(), Some(DesktopCopy::NotDesktop(_))));
        put(&place.desktop, "my notes\n");
        assert!(matches!(judge(), Some(DesktopCopy::NotDesktop(_))));
        assert_eq!(std::fs::read(&place.desktop).unwrap(), b"my notes\n", "판정은 바이트를 바꾸지 않는다");
        #[cfg(target_os = "linux")]
        {
            let loader = "pm-desktop: error while loading shared libraries: libfake.so.0: cannot open shared object file: No such file or directory";
            put(&place.desktop, format!("#!/bin/sh\necho '{loader}' >&2\nexit 127\n"));
            assert_eq!(judge(), Some(DesktopCopy::MissingLibrary("libfake.so.0".into())));
        }
    }

    /// 거울에서 받아 놓기: sha256·정체가 맞으면 데스크톱 앱 자리에 거울 바이트, 확인 전 이름 없음. 남은 확인 전 이름은 치운다.
    #[test]
    fn a_checked_download_takes_the_place() {
        let scratch = Scratch::new("fetch-ok");
        let place = lab_place(&scratch);
        std::fs::write(&place.desktop, says("hello")).unwrap();
        std::fs::write(&place.staged, "leftover").unwrap();
        let body = says(&running().desktop_line());
        let base = mirror(&scratch, &place, &body, None);
        fetch_desktop(&place, &base, "v9.9.9", &running(), &env(), &scratch.dir, None).unwrap();
        assert_eq!(std::fs::read_to_string(&place.desktop).unwrap(), body);
        assert!(!place.staged.exists());
    }

    /// sha256 다름·다른 빌드·정체 못 읽음·릴리즈 없음: 확인 전 이름이 남지 않고 자리의 파일은 바이트 그대로다.
    #[test]
    fn a_rejected_download_leaves_the_place_alone() {
        let scratch = Scratch::new("fetch-no");
        let place = lab_place(&scratch);
        let kept = says("pm-desktop v0.0.1 (bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb)");
        std::fs::write(&place.desktop, &kept).unwrap();
        let fetch = |base: &str| fetch_desktop(&place, base, "v9.9.9", &running(), &env(), &scratch.dir, None);
        let check = |lines: Vec<String>| {
            assert_eq!(std::fs::read_to_string(&place.desktop).unwrap(), kept);
            assert!(!place.staged.exists(), "확인 전 이름이 남았다");
            lines
        };
        let hint = build_hint_line(&place.desktop.display().to_string());

        let body = says(&running().desktop_line());
        let base = mirror(&scratch, &place, &body, Some(format!("{}  {}\n", "0".repeat(64), place.name)));
        let lines = check(lines_of(fetch(&base)));
        assert!(lines[0].starts_with("[중단] 받은 파일이 릴리즈 기록과 다르다: "), "{lines:?}");

        let other = EngineIdentity { version: "v9.9.9".into(), commit: "c".repeat(40) };
        let base = mirror(&scratch, &place, &says(&other.desktop_line()), None);
        let lines = check(lines_of(fetch(&base)));
        assert_eq!(lines, [pm_core::manager_launch_rules::other_build_line(&other, &running()), hint.clone()]);

        let base = mirror(&scratch, &place, "#!/bin/sh\nexit 4\n", None);
        let lines = check(lines_of(fetch(&base)));
        assert_eq!(lines.join("\n"), pm_core::manager_launch_rules::unreadable_download_line(&place.name, "종료 코드 4"));

        // 합계 파일을 읽지 못하면 알릴 사람을 말한다.
        let base = mirror(&scratch, &place, &body, Some("합계가 아닌 줄\n".to_string()));
        let mut broken = vec![check(lines_of(fetch(&base)))];
        std::fs::write(scratch.dir.join("rel/download/v9.9.9/SHA256SUMS"), b"\xff\xfe\n").unwrap();
        broken.push(check(lines_of(fetch(&base))));
        for lines in broken {
            assert!(lines.len() == 2 && lines[0].starts_with("[중단] SHA256SUMS 꼴이 틀렸다(1째 줄): "), "{lines:?}");
            assert_eq!(lines[1], pm_core::manager_launch_rules::TELL_RELEASER);
        }

        let empty = format!("file://{}", scratch.dir.join("empty").display());
        let lines = check(lines_of(fetch(&empty)));
        assert_eq!(lines[1], hint);
        assert!(lines[0].starts_with(&format!("[중단] {empty} 에 v9.9.9 릴리즈가 없다 (")), "{lines:?}");
    }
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
    start_outside_job(powershell, "script", &engine_env(), &scratch.dir, limit, None, "C:\\m\\pm-desktop.exe")
}

const KEPT: &str = "  받은 관리자 앱은 그대로 있다: C:\\m\\pm-desktop.exe 을 탐색기나 터미널에서 직접 실행할 수 있다.";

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

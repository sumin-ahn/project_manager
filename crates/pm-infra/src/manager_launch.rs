//! `pm desktop` 의 바깥 일 (T-1159 설계 5·7·12장, T-1182 설계 S2·S3절).
//!
//! 차례: 자리 정하기(쓰기 없음: 데스크톱 앱은 이 pm 의 폴더, 자료는 PC 자료 자리 아래 `desktop`) → (설치 잠금 안에서) 데스크톱 앱 판
//! 확인 → (없거나 다른 빌드면) `SHA256SUMS` 받기(OS 임시 폴더) → 자산을 확인 전 이름(`pm-desktop.new`)으로 받기 → sha256 확인 → 확인 전
//! 이름의 `--version` 정체 확인 → 데스크톱 앱 자리로 교체 → 기록 비우기 → 띄우기 → 주소 줄 기다리기. 받은 파일은 sha256 과 정체가 모두
//! 맞은 뒤에만 자리에 들어가고, 그 전 어느 실패·Ctrl+C 든 확인 전 이름을 지운다. 정체 줄을 내지 않는 파일과 라이브러리 부족으로 정체를
//! 읽지 못한 파일은 덮지도 옮기지도 않는다. 띄운 뒤 주소를 받지 못하고 끝내는 길(시간 초과, Ctrl+C)은 띄운 관리자를 끊는다.

use crate::engine_fetch::{download, download_bytes, run_version, FetchError, ProbeError, DOWNLOAD_TIMEOUT};
use crate::env::Env;
use crate::fs::{read_text_lossy, FsError};
use crate::paths::display;
use crate::pc_install::{aside_tag, clear_staged, discard, pc_places_of, place_staged, PlaceOps, RealPlaceOps, ReplaceError, SwapNames};
use crate::process::{child_env_of, child_path, run_captured, CaptureError, ExecSearch, InterruptGuard, SpawnSpec, SystemClock, KILL_GRACE};
use pm_core::engine_pin::{desktop_binary_name, staged_desktop_binary_name, EngineIdentity};
use pm_core::engine_place_rules::PcPlaces;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::manager_launch_rules::{
    asset_missing_line, build_hint_line, digest_mismatch_lines, download_failed_lines, interrupted_lines, is_missing_download, judge_early_end,
    judge_version_run, manager_asset_name, missing_library_lines, no_asset_line, no_release_line, other_build_line, parse_os_release,
    parse_start_output, ready_address, replace_broken_line, replace_kept_line, sums_names, timed_out_lines, unreadable_download_line, TELL_RELEASER,
    windows_start_failed_lines, DesktopCopy, EarlyEnd, ManagerTarget, OsRelease, DESKTOP_FOLDER, MANAGER_LOG_NAME, MANAGER_PLACE_PURPOSE,
};
use pm_core::platform::Os;
use pm_core::release_rules::{asset_url, sums_entry, SumsError, SUMS_NAME};
use pm_core::sha256::sha256_hex;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// os-release 를 찾는 자리(차례대로).
const OS_RELEASE_PLACES: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];
/// 실행 권한(Unix).
#[cfg(unix)]
const EXECUTABLE_MODE: u32 = 0o755;
/// Windows PowerShell 의 `SystemRoot` 아래 자리.
#[cfg(windows)]
const POWERSHELL_UNDER_SYSTEM_ROOT: [&str; 4] = ["System32", "WindowsPowerShell", "v1.0", "powershell.exe"];
const POWERSHELL_ARGS: [&str; 3] = ["-NoProfile", "-NonInteractive", "-Command"];

/// 데스크톱 앱과 그 자료의 자리.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagerPlace {
    /// 이 pm 의 폴더.
    pub dir: PathBuf,
    /// `<dir>/pm-desktop`(Windows `pm-desktop.exe`).
    pub desktop: PathBuf,
    /// `<dir>/pm-desktop.new`(Windows `pm-desktop.new.exe`) — 받은 파일은 확인이 끝날 때까지 이 이름으로만 있다.
    pub staged: PathBuf,
    /// `<자료 자리>/desktop` (데스크톱 앱의 작업 폴더, 웹뷰 자료와 기록).
    pub data: PathBuf,
    /// `<data>/desktop.log`.
    pub log: PathBuf,
    /// 자산 이름.
    pub name: String,
    /// 데스크톱 앱 대상의 OS.
    pub os: Os,
    /// 설치 잠금·자료 자리.
    pub places: PcPlaces,
}

/// 끝낼 줄과 종료, Ctrl+C, 또는 처리하지 못한 실패.
#[derive(Debug)]
pub enum ManagerStop {
    Lines { lines: Vec<String>, exit: Exit },
    Interrupted { lines: Vec<String> },
    Engine(EngineError),
}

impl From<EngineError> for ManagerStop {
    fn from(error: EngineError) -> ManagerStop {
        ManagerStop::Engine(error)
    }
}

impl From<FsError> for ManagerStop {
    fn from(error: FsError) -> ManagerStop {
        ManagerStop::Engine(error.into())
    }
}

impl From<PmError> for ManagerStop {
    fn from(error: PmError) -> ManagerStop {
        match error {
            PmError::Reject(text) => rejected(vec![text]),
            PmError::Engine(error) => ManagerStop::Engine(error),
        }
    }
}

fn rejected(lines: Vec<String>) -> ManagerStop {
    ManagerStop::Lines { lines, exit: Exit::Rejected }
}

fn io_failure(error: io::Error, path: &Path) -> ManagerStop {
    FsError::io(error, path).into()
}

/// 자리 — 이 pm(`this_pm`)의 폴더와 환경 값으로 정한다(쓰는 파일 0). 자료 자리를 정하지 못하면 M3·M4·M5 줄과 1.
pub fn manager_place(env: &Env, this_pm: &Path, target: ManagerTarget) -> Result<ManagerPlace, ManagerStop> {
    let places = pc_places_of(env, MANAGER_PLACE_PURPOSE)?;
    let dir = this_pm.parent().ok_or_else(|| EngineError::new("OS 오류", format!("이 pm 의 폴더를 알 수 없다: {}", display(this_pm))))?;
    Ok(place_beside(dir, places, target))
}

/// `dir`(이 pm 의 폴더) 옆 데스크톱 앱과 자료 자리 아래 데스크톱 자료.
pub fn place_beside(dir: &Path, places: PcPlaces, target: ManagerTarget) -> ManagerPlace {
    let os = if target.is_windows() { Os::Windows } else { Os::Other };
    let data = places.data_root.join(DESKTOP_FOLDER);
    ManagerPlace {
        dir: dir.to_path_buf(),
        desktop: dir.join(desktop_binary_name(os)),
        staged: dir.join(staged_desktop_binary_name(os)),
        log: data.join(MANAGER_LOG_NAME),
        data,
        name: manager_asset_name(target),
        os,
        places,
    }
}

/// `exe --version` 을 띄워 판정한다. 띄우지 못했거나 상한을 넘긴 파일은 데스크톱 앱이 아니다. Ctrl+C 는 M18.
fn judge_run(exe: &Path, running: &EngineIdentity, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<DesktopCopy, ManagerStop> {
    match run_version(exe, env, cwd, interrupt) {
        Ok(run) => Ok(judge_version_run(run.code, &run.stdout, &run.stderr, running, cfg!(target_os = "linux"))),
        Err(ProbeError::Interrupted) => Err(ManagerStop::Interrupted { lines: interrupted_lines(false) }),
        Err(ProbeError::Unreadable(reason)) => Ok(DesktopCopy::NotDesktop(reason)),
    }
}

/// 이 pm 폴더의 데스크톱 앱 판정 — 없으면 None(링크는 따라가지 않는다). 있으면 실행 권한을 둔 뒤 `--version` 으로 판정한다(바이트는
/// 바꾸지 않는다).
pub fn desktop_copy(place: &ManagerPlace, running: &EngineIdentity, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<Option<DesktopCopy>, ManagerStop> {
    if !RealPlaceOps.exists(&place.desktop).map_err(|error| io_failure(error, &place.desktop))? {
        return Ok(None);
    }
    ensure_runnable(&place.desktop)?;
    judge_run(&place.desktop, running, env, cwd, interrupt).map(Some)
}

/// M15 — 라이브러리 부족 안내와 3(os-release 로 배포판 계열을 고른다).
pub fn missing_library_stop(library: &str) -> ManagerStop {
    match read_os_release() {
        Ok(release) => ManagerStop::Lines { lines: missing_library_lines(library, release.as_ref()), exit: Exit::Unsuccessful },
        Err(error) => ManagerStop::Engine(error),
    }
}

/// 받기 실패 → 줄. `missing` 은 "그 주소에 파일이 없다" 때 낼 줄이다.
fn fetch_stop(error: FetchError, url: &str, place: &ManagerPlace, missing: impl FnOnce() -> Vec<String>) -> ManagerStop {
    let failed = |reason: String| rejected(download_failed_lines(url, &reason, &place.name, &display(&place.desktop)));
    match error {
        FetchError::Interrupted => ManagerStop::Interrupted { lines: interrupted_lines(false) },
        FetchError::Failed { code, stderr } if is_missing_download(code, &stderr) => rejected(missing()),
        FetchError::Failed { code, stderr } => failed(format!("curl 종료 코드 {code}: {stderr}")),
        FetchError::TimedOut => failed(format!("{}초 안에 끝나지 않았다", DOWNLOAD_TIMEOUT.as_secs())),
        FetchError::NoCurl => failed("curl 을 찾지 못했다".to_string()),
        FetchError::Launch(text) => EngineError::new("OS 오류", format!("curl 을 띄우지 못했다: {text}")).into(),
        FetchError::OptionLike(value) => EngineError::new("값 오류", format!("받기 인자가 옵션 꼴이다: {value}")).into(),
    }
}

/// 받는 곳 `base` 의 `version` 릴리즈에서 데스크톱 앱 자산을 확인 전 이름으로 받아, sha256 이 `SHA256SUMS` 와 같고 `--version` 정체가
/// `running` 과 같을 때만 데스크톱 앱 자리로 바꾼다. 실패하면(Ctrl+C 포함) 확인 전 이름을 지우고, 자리의 파일은 그대로다(Windows 의
/// 되돌리기 실패만 자리가 빈다).
pub fn fetch_desktop(
    place: &ManagerPlace,
    base: &str,
    version: &str,
    running: &EngineIdentity,
    env: &Env,
    cwd: &Path,
    interrupt: Option<&InterruptGuard>,
) -> Result<(), ManagerStop> {
    clear_staged(&place.staged)?;
    let hint = || build_hint_line(&display(&place.desktop));
    let sums_url = asset_url(base, Some(version), SUMS_NAME);
    let sums = download_bytes(env, cwd, &sums_url, DOWNLOAD_TIMEOUT, interrupt)?
        .map_err(|error| fetch_stop(error, &sums_url, place, || vec![no_release_line(base, version, &sums_url), hint()]))?;
    let text = String::from_utf8(sums).map_err(|_| rejected(vec![format!("[중단] SHA256SUMS 꼴이 틀렸다(1째 줄): {sums_url}"), TELL_RELEASER.to_string()]))?;
    let expected = match sums_entry(&text, &place.name) {
        Ok(expected) => expected,
        Err(SumsError::Malformed(line)) => return Err(rejected(vec![format!("[중단] SHA256SUMS 꼴이 틀렸다({line}째 줄): {sums_url}"), TELL_RELEASER.to_string()])),
        Err(SumsError::Repeated(_)) => return Err(rejected(vec![format!("[중단] SHA256SUMS 에 {} 줄이 하나가 아니다: {sums_url}", place.name), TELL_RELEASER.to_string()])),
        Err(SumsError::Absent(_)) => return Err(rejected(vec![no_asset_line(version, &place.name, &sums_names(&text))])),
    };
    let url = asset_url(base, Some(version), &place.name);
    let placed = fetch_checked(place, &url, &expected, running, env, cwd, interrupt);
    if placed.is_err() {
        discard(&place.staged);
    }
    placed
}

/// 받기·sha256·정체 확인·교체(`fetch_desktop` 의 확인 전 이름 이후).
fn fetch_checked(
    place: &ManagerPlace,
    url: &str,
    expected: &str,
    running: &EngineIdentity,
    env: &Env,
    cwd: &Path,
    interrupt: Option<&InterruptGuard>,
) -> Result<(), ManagerStop> {
    download(env, cwd, url, &place.staged, interrupt).map_err(|error| fetch_stop(error, url, place, || vec![asset_missing_line(url)]))?;
    let bytes = std::fs::read(&place.staged).map_err(|error| io_failure(error, &place.staged))?;
    let got = sha256_hex(&bytes);
    if got != expected {
        return Err(rejected(digest_mismatch_lines(&place.name, bytes.len(), &got, expected)));
    }
    drop(bytes);
    ensure_runnable(&place.staged)?;
    match judge_run(&place.staged, running, env, cwd, interrupt)? {
        DesktopCopy::Same => {}
        DesktopCopy::Other(got) => return Err(rejected(vec![other_build_line(&got, running), build_hint_line(&display(&place.desktop))])),
        DesktopCopy::MissingLibrary(library) => return Err(missing_library_stop(&library)),
        DesktopCopy::NotDesktop(reason) => return Err(rejected(vec![unreadable_download_line(&place.name, &reason)])),
    }
    match place_staged(&RealPlaceOps, place.os, &place.dir, &SwapNames::desktop(place.os), &aside_tag()?) {
        Ok(()) => Ok(()),
        Err(ReplaceError::Kept(reason)) => Err(rejected(vec![replace_kept_line(&reason)])),
        Err(ReplaceError::Broken { error, restore, aside }) => Err(rejected(vec![replace_broken_line(&error, &restore, &aside)])),
    }
}

/// 실행 권한 — Unix 는 0755(매번), Windows 는 할 일이 없다.
pub fn ensure_runnable(path: &Path) -> Result<(), EngineError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(EXECUTABLE_MODE)).map_err(|error| FsError::io(error, path))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// os-release 를 `places` 차례로 읽는다. 모두 없으면(NotFound) None, 그 밖의 읽기 실패는 엔진 오류다. 바이트는 손실 풀기로 읽는다.
pub fn read_os_release_from(places: &[&Path]) -> Result<Option<OsRelease>, EngineError> {
    for place in places {
        match std::fs::read(place) {
            Ok(bytes) => return Ok(Some(parse_os_release(&String::from_utf8_lossy(&bytes)))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(FsError::io(error, place).into()),
        }
    }
    Ok(None)
}

/// 이 PC 의 os-release.
pub fn read_os_release() -> Result<Option<OsRelease>, EngineError> {
    let places: Vec<&Path> = OS_RELEASE_PLACES.iter().map(Path::new).collect();
    read_os_release_from(&places)
}

/// 띄운 관리자 — 끝났는가, 끊기.
pub trait LaunchedManager {
    fn ended(&mut self) -> io::Result<Option<EarlyEnd>>;
    fn terminate(&mut self) -> io::Result<()>;
}

/// 주소 줄을 기다린다. 끝났는지를 먼저 보고 기록을 읽는다(끝난 뒤 읽은 기록은 마지막 줄까지 있다). 주소 줄이 있으면(이미 끝났어도)
/// 그 주소, 없고 끝났으면 조기 끝 판정, 깃발이 서면 끊고 M18, `wait` 가 지나면 끊고 M17.
pub fn wait_for_address(
    child: &mut dyn LaunchedManager,
    log: &Path,
    wait: Duration,
    poll: Duration,
    interrupted: &dyn Fn() -> bool,
) -> Result<String, ManagerStop> {
    let started = Instant::now();
    let log_shown = display(log);
    loop {
        let ended = child.ended().map_err(|error| io_failure(error, log))?;
        let text = read_text_lossy(log)?;
        if let Some(address) = ready_address(&text) {
            return Ok(address);
        }
        if let Some(end) = ended {
            let verdict = judge_early_end(end, &text, &log_shown);
            return Err(ManagerStop::Lines { lines: verdict.lines, exit: verdict.exit });
        }
        if interrupted() {
            child.terminate().map_err(|error| io_failure(error, log))?;
            return Err(ManagerStop::Interrupted { lines: interrupted_lines(true) });
        }
        if started.elapsed() >= wait {
            child.terminate().map_err(|error| io_failure(error, log))?;
            return Err(rejected(timed_out_lines(wait, &log_shown)));
        }
        std::thread::sleep(poll);
    }
}

/// 데스크톱 자료 폴더를 만들고 기록을 0바이트로 만든 뒤(있으면 자른다) 데스크톱 앱을 띄워 주소 줄을 기다린다. 명령은 `MANAGER_WAIT` 를
/// 준다.
pub fn launch_and_wait(place: &ManagerPlace, env: &Env, cwd: &Path, wait: Duration, interrupt: Option<&InterruptGuard>) -> Result<String, ManagerStop> {
    std::fs::create_dir_all(&place.data).map_err(|error| io_failure(error, &place.data))?;
    std::fs::File::create(&place.log).map_err(|error| io_failure(error, &place.log))?;
    let interrupted = || interrupt.is_some_and(InterruptGuard::interrupted);
    let mut child = spawn_manager(place, env, cwd, interrupt)?;
    wait_for_address(child.as_mut(), &place.log, wait, pm_core::manager_launch_rules::MANAGER_POLL, &interrupted)
}

#[cfg(unix)]
fn spawn_manager(place: &ManagerPlace, env: &Env, _cwd: &Path, _interrupt: Option<&InterruptGuard>) -> Result<Box<dyn LaunchedManager>, ManagerStop> {
    posix::spawn(place, env).map(|child| Box::new(child) as Box<dyn LaunchedManager>)
}

#[cfg(windows)]
fn spawn_manager(place: &ManagerPlace, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<Box<dyn LaunchedManager>, ManagerStop> {
    let asset_shown = display(&place.desktop);
    let Some(powershell) = powershell_path(env)? else {
        return Err(rejected(windows_start_failed_lines("SystemRoot 환경 변수가 없다", &asset_shown)));
    };
    let command_line = pm_core::manager_launch_rules::manager_command_line(&asset_shown);
    let script = pm_core::manager_launch_rules::windows_start_script(&command_line, &display(&place.data), pm_core::manager_launch_rules::OutsideProgram::Windowed);
    let pid = start_outside_job(&powershell, &script, env, cwd, pm_core::manager_launch_rules::WINDOWS_START_LIMIT, interrupt, &asset_shown)?;
    crate::manager_launch_win::OutsideProcess::open_and_resume(pid)
        .map(|child| Box::new(child) as Box<dyn LaunchedManager>)
        .map_err(|reason| rejected(windows_start_failed_lines(&reason, &asset_shown)))
}

/// Windows PowerShell 5.1 의 자리. `SystemRoot` 가 없으면 None.
#[cfg(windows)]
pub(crate) fn powershell_path(env: &Env) -> Result<Option<PathBuf>, EngineError> {
    let root = env.get("SystemRoot")?.filter(|value| !value.is_empty());
    Ok(root.map(|root| POWERSHELL_UNDER_SYSTEM_ROOT.iter().fold(PathBuf::from(root), |path, part| path.join(part))))
}

/// 띄운 PowerShell 의 출력 바이트 → 글(Windows 는 OEM 코드 페이지, 그 밖은 UTF-8 손실 풀기).
fn console_text(bytes: &[u8]) -> String {
    #[cfg(windows)]
    {
        crate::manager_launch_win::decode_oem(bytes)
    }
    #[cfg(not(windows))]
    {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// WMI 로 관리자를 만드는 PowerShell 을 `limit` 안에 돌려 pid 를 받는다(OS 중립: 시험은 가짜 PowerShell 을 준다). 실패는 M12 두 줄과
/// 1, 깃발이 서면 M18.
pub fn start_outside_job(
    powershell: &Path,
    script: &str,
    env: &Env,
    cwd: &Path,
    limit: Duration,
    interrupt: Option<&InterruptGuard>,
    asset_shown: &str,
) -> Result<u32, ManagerStop> {
    outside_job_pid(powershell, script, env, cwd, limit, interrupt).map_err(|error| match error {
        OutsideJobError::Reason(reason) => rejected(windows_start_failed_lines(&reason, asset_shown)),
        OutsideJobError::Interrupted => ManagerStop::Interrupted { lines: interrupted_lines(false) },
        OutsideJobError::Engine(error) => error.into(),
    })
}

/// 작업 개체 밖에 만들지 못한 까닭.
pub(crate) enum OutsideJobError {
    Reason(String),
    Interrupted,
    Engine(EngineError),
}

/// `script` 가 만든 프로세스의 pid.
pub(crate) fn outside_job_pid(
    powershell: &Path,
    script: &str,
    env: &Env,
    cwd: &Path,
    limit: Duration,
    interrupt: Option<&InterruptGuard>,
) -> Result<u32, OutsideJobError> {
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT").map_err(OutsideJobError::Engine)?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let mut argv = vec![display(powershell)];
    argv.extend(POWERSHELL_ARGS.iter().map(|part| part.to_string()));
    argv.push(script.to_string());
    let spec = SpawnSpec { argv, cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    let captured = run_captured(&spec, &search, limit, Arc::new(SystemClock), interrupt).map_err(|error| match error {
        CaptureError::TimedOut => OutsideJobError::Reason(format!("PowerShell 이 {}초 안에 끝나지 않았다", limit.as_secs())),
        CaptureError::Interrupted => OutsideJobError::Interrupted,
        CaptureError::Launch(error) => OutsideJobError::Reason(format!("PowerShell 을 띄우지 못했다: {error}")),
        CaptureError::Cleanup(text) | CaptureError::Io(text) => OutsideJobError::Engine(EngineError::new("OS 오류", text)),
    })?;
    parse_start_output(captured.returncode, &console_text(&captured.stdout), &console_text(&captured.stderr)).map_err(OutsideJobError::Reason)
}

#[cfg(unix)]
mod posix {
    //! POSIX 띄우기 — 데스크톱 앱을 인자 없이, 작업 폴더는 데스크톱 자료 폴더, 표준 입력 없음, 표준 출력·오류는 덧붙여 쓰기로 연 기록, 자식에서 새 세션.
    use super::{io_failure, rejected, LaunchedManager, ManagerPlace, ManagerStop};
    use crate::env::Env;
    use crate::fs::os_error_text;
    use crate::paths::display;
    use pm_core::manager_launch_rules::{launch_failed_line, EarlyEnd};
    use std::io;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};

    pub(super) struct PosixManager {
        child: Child,
        reaped: bool,
    }

    pub(super) fn spawn(place: &ManagerPlace, env: &Env) -> Result<PosixManager, ManagerStop> {
        let open = || std::fs::OpenOptions::new().append(true).open(&place.log).map_err(|error| io_failure(error, &place.log));
        let (stdout, stderr) = (open()?, open()?);
        let mut command = Command::new(&place.desktop);
        command.current_dir(&place.data).env_clear().envs(env.iter()).stdin(Stdio::null()).stdout(stdout).stderr(stderr);
        // SAFETY: 닫힘은 fork 뒤 exec 전에 비동기 신호 안전 함수(setsid) 하나만 부른다.
        unsafe {
            command.pre_exec(crate::unix_sys::setsid_in_child);
        }
        let child = command.spawn().map_err(|error| rejected(vec![launch_failed_line(&display(&place.desktop), &os_error_text(&error))]))?;
        Ok(PosixManager { child, reaped: false })
    }

    impl LaunchedManager for PosixManager {
        fn ended(&mut self) -> io::Result<Option<EarlyEnd>> {
            let Some(status) = self.child.try_wait()? else { return Ok(None) };
            self.reaped = true;
            Ok(Some(match (status.code(), status.signal()) {
                (Some(code), _) => EarlyEnd::Code(code),
                (None, Some(signal)) => EarlyEnd::Signal(signal),
                (None, None) => EarlyEnd::Code(-1),
            }))
        }

        /// 새 세션의 그룹 전체를 끊고 거둔다(이미 끝났으면 그룹이 없다).
        fn terminate(&mut self) -> io::Result<()> {
            if self.reaped {
                return Ok(());
            }
            match crate::unix_sys::killpg_sigkill(self.child.id()) {
                Ok(()) => {}
                Err(error) if error.raw_os_error() == Some(crate::unix_sys::ESRCH) => {}
                Err(error) => return Err(error),
            }
            self.child.wait()?;
            self.reaped = true;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// 시험용 관리자 — `ended_after` 번째 확인부터 끝났다고 답하고, 끝나기 직전 확인에서 기록에 줄을 더한다.
    struct Scripted {
        log: PathBuf,
        checks: usize,
        ended_after: Option<usize>,
        end: EarlyEnd,
        late_line: Option<String>,
        terminated: bool,
    }

    impl LaunchedManager for Scripted {
        fn ended(&mut self) -> io::Result<Option<EarlyEnd>> {
            self.checks += 1;
            match self.ended_after {
                Some(after) if self.checks >= after => {
                    if let Some(line) = self.late_line.take() {
                        std::fs::write(&self.log, line).unwrap();
                    }
                    Ok(Some(self.end))
                }
                _ => Ok(None),
            }
        }

        fn terminate(&mut self) -> io::Result<()> {
            self.terminated = true;
            Ok(())
        }
    }

    fn scripted(log: &Path, ended_after: Option<usize>, end: EarlyEnd, late_line: Option<&str>) -> Scripted {
        Scripted { log: log.to_path_buf(), checks: 0, ended_after, end, late_line: late_line.map(str::to_string), terminated: false }
    }

    const SHORT: Duration = Duration::from_millis(300);
    const POLL: Duration = Duration::from_millis(10);

    /// Python `test_launch_keeps_the_managers_lines_when_it_ends_between_the_read_and_the_poll`: 끝 판정을 먼저 하므로 끝나며 쓴 마지막
    /// 줄(주소 줄이든 rc 3 의 안내든)을 잃지 않는다.
    #[test]
    fn the_end_is_checked_before_the_log_is_read() {
        let dir = crate::tempdir::TempDir::new();
        let log = dir.path().join("desktop.log");
        std::fs::write(&log, "").unwrap();
        let mut child = scripted(&log, Some(3), EarlyEnd::Code(3), Some("[중단] 마지막 줄\n"));
        let never = || false;
        match wait_for_address(&mut child, &log, Duration::from_secs(30), POLL, &never) {
            Err(ManagerStop::Lines { lines, exit }) => {
                assert_eq!(lines, ["[중단] 마지막 줄", "  설치한 뒤 다시 부른다."]);
                assert_eq!(exit, Exit::Unsuccessful);
            }
            other => panic!("{other:?}"),
        }
        assert!(!child.terminated, "끝난 관리자는 끊지 않는다");
        // 끝나며 주소 줄을 쓴 관리자는 성공이다(Python 과 같다).
        std::fs::write(&log, "").unwrap();
        let mut child = scripted(&log, Some(2), EarlyEnd::Code(0), Some("관리자 주소: http://127.0.0.1:7/\n"));
        assert_eq!(wait_for_address(&mut child, &log, Duration::from_secs(30), POLL, &never).unwrap(), "http://127.0.0.1:7/");
    }

    /// 시간 초과와 깃발: 관리자를 끊고 M17(1)·M18(130 갈래).
    #[test]
    fn timeout_and_interrupt_terminate_the_manager() {
        let dir = crate::tempdir::TempDir::new();
        let log = dir.path().join("desktop.log");
        std::fs::write(&log, "다른 줄\n").unwrap();
        let mut child = scripted(&log, None, EarlyEnd::Code(0), None);
        let never = || false;
        match wait_for_address(&mut child, &log, SHORT, POLL, &never) {
            Err(ManagerStop::Lines { lines, exit }) => {
                assert_eq!(exit, Exit::Rejected);
                assert_eq!(lines, timed_out_lines(SHORT, &display(&log)));
                assert_eq!(lines[1], "  띄운 관리자는 끝냈다.");
            }
            other => panic!("{other:?}"),
        }
        assert!(child.terminated, "시간 초과 뒤 관리자를 끊는다");
        let mut child = scripted(&log, None, EarlyEnd::Code(0), None);
        let flag = Cell::new(0);
        let raised = || {
            flag.set(flag.get() + 1);
            flag.get() >= 2
        };
        match wait_for_address(&mut child, &log, Duration::from_secs(30), POLL, &raised) {
            Err(ManagerStop::Interrupted { lines }) => assert_eq!(lines, interrupted_lines(true)),
            other => panic!("{other:?}"),
        }
        assert!(child.terminated, "Ctrl+C 뒤 관리자를 끊는다");
    }

    /// Python `test_a_missing_os_release_is_not_turned_into_a_guess`(바꿔 옮김): 두 자리 모두 없으면 None(모르는 계열 안내), 읽지 못하는
    /// 자리(폴더)는 엔진 오류, 앞 자리가 없으면 뒤 자리.
    #[test]
    fn os_release_places_and_failures() {
        let dir = crate::tempdir::TempDir::new();
        let (first, second) = (dir.path().join("etc-os-release"), dir.path().join("lib-os-release"));
        assert_eq!(read_os_release_from(&[&first, &second]).unwrap(), None);
        std::fs::write(&second, b"ID=fedora\n\xff\n").unwrap();
        assert_eq!(read_os_release_from(&[&first, &second]).unwrap().map(|release| release.id), Some("fedora".into()));
        std::fs::create_dir(&first).unwrap();
        assert!(read_os_release_from(&[&first, &second]).is_err());
    }

    /// 자리: 데스크톱 앱은 이 pm 의 폴더, 데스크톱 자료는 PC 자료 자리 아래 `desktop`, 잠금은 설치 잠금(Linux·Windows 이름).
    #[test]
    fn the_desktop_sits_beside_this_pm() {
        use pm_core::engine_place_rules::{pc_places, HomeValue};
        let linux = pc_places(Os::Other, Some("/x/d"), &HomeValue::Path("/h/u".into()), None).unwrap();
        let place = place_beside(Path::new("/opt/dev/target/debug"), linux, ManagerTarget::LinuxX86_64);
        assert_eq!(place.dir, PathBuf::from("/opt/dev/target/debug"));
        assert_eq!(place.desktop, PathBuf::from("/opt/dev/target/debug/pm-desktop"));
        assert_eq!(place.staged, PathBuf::from("/opt/dev/target/debug/pm-desktop.new"));
        assert_eq!(place.data, PathBuf::from("/x/d/project_manager/desktop"));
        assert_eq!(place.log, PathBuf::from("/x/d/project_manager/desktop/desktop.log"));
        assert_eq!(place.places.lock, PathBuf::from("/x/d/project_manager/install.lock"));
        assert_eq!((place.name.as_str(), place.os), ("pm-desktop-linux-x86_64", Os::Other));
        let local = r"C:\Users\u\AppData\Local";
        let windows = pc_places(Os::Windows, None, &HomeValue::NoHome, Some(local)).unwrap();
        let bin = windows.install_dir.clone();
        let place = place_beside(&bin, windows, ManagerTarget::WindowsX86_64);
        let under = |parts: &[&str]| parts.iter().fold(PathBuf::from(local), |path, part| path.join(part));
        assert_eq!(place.desktop, under(&["project_manager", "bin", "pm-desktop.exe"]));
        assert_eq!(place.staged, under(&["project_manager", "bin", "pm-desktop.new.exe"]));
        assert_eq!(place.data, under(&["project_manager", "desktop"]));
        assert_eq!(place.log, under(&["project_manager", "desktop", "desktop.log"]));
        assert_eq!(place.places.lock, under(&["project_manager", "install.lock"]));
        assert_eq!((place.name.as_str(), place.os), ("pm-desktop-windows-x86_64.exe", Os::Windows));
    }

    /// 자리를 정하지 못하면(상대 HOME, 빈 HOME) K3 줄과 1 이고 아무것도 쓰지 않는다.
    #[cfg(unix)]
    #[test]
    fn the_place_stops_without_a_usable_home() {
        let target = ManagerTarget::LinuxX86_64;
        let this_pm = Path::new("/opt/bin/pm");
        let place = manager_place(&Env::from_pairs([("HOME", "/h/u"), ("XDG_DATA_HOME", "rel")]), this_pm, target).unwrap();
        assert_eq!(place.data, PathBuf::from("/h/u/.local/share/project_manager/desktop"));
        assert_eq!(place.desktop, PathBuf::from("/opt/bin/pm-desktop"));
        match manager_place(&Env::from_pairs([("HOME", "rel")]), this_pm, target) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
                assert_eq!(lines, ["[중단] 관리자 앱을 둘 자리(rel/.local/bin)가 절대 경로가 아니다 (HOME 를 확인하라)."])
            }
            other => panic!("{other:?}"),
        }
        match manager_place(&Env::from_pairs([("HOME", "")]), this_pm, target) {
            Err(ManagerStop::Lines { lines, .. }) => assert_eq!(lines, ["[중단] 관리자 앱을 둘 자리를 정하지 못했다 (홈 폴더를 알 수 없다).\n  HOME 을 이 사용자의 홈 폴더로 정하고 다시 부른다."]),
            other => panic!("{other:?}"),
        }
    }
}

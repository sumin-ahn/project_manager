//! `pm config manager` 의 바깥 일 (Python `cli/config_manager.py` 의 `data_root`·`download`·`prepare`·`launch`·`_start_outside_job`,
//! T-1159 설계 5·7·12장).
//!
//! 차례: 자료 자리 정하기(쓰기 없음) → (자산이 판 폴더에 없으면) `SHA256SUMS` 받기(OS 임시 폴더) → 자산을 `<자료 자리>/<판>-<자산>.partial`
//! 로 받기 → sha256 확인 → 판 폴더를 만들고 원자 교체 → 실행 권한 → `pm` 사본 → 기록 비우기 → 띄우기 → 주소 줄 기다리기. 받은 파일을
//! 실행하는 자리(띄우기)는 sha256 이 맞아 자산 자리에 놓인 뒤에만 온다. 받기·확인이 실패하면 `.partial` 을 지우고 판 폴더를 만들지
//! 않는다. 자산은 실행 파일 하나라 푸는 단계가 없다. 띄운 뒤 주소를 받지 못하고 끝내는 길(시간 초과, Ctrl+C)은 띄운 관리자를 끊는다.

use crate::engine_fetch::{download, download_bytes, FetchError, DOWNLOAD_TIMEOUT};
use crate::env::Env;
use crate::fs::{atomic_replace, read_text_lossy, FsError};
use crate::paths::display;
use crate::process::{child_env_of, child_path, run_captured, CaptureError, ExecSearch, InterruptGuard, SpawnSpec, SystemClock, KILL_GRACE};
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::exit::{EngineError, Exit};
use pm_core::engine_place_rules::HomeValue;
use pm_core::manager_launch_rules::{
    asset_missing_line, digest_mismatch_lines, download_failed_lines, interrupted_lines, is_missing_download, judge_early_end, linux_family,
    manager_asset_name, manager_data_root, missing_library_lines, no_asset_line, no_release_line, parse_os_release, parse_start_output,
    ready_address, sums_names, timed_out_lines, windows_start_failed_lines, EarlyEnd, EndVerdict, ManagerTarget, OsRelease, MANAGER_PLACE_PURPOSE,
    MANAGER_LOG_NAME,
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
/// 받는 중 이름의 꼬리.
const PARTIAL_SUFFIX: &str = ".partial";
/// 실행 권한(Unix).
#[cfg(unix)]
const EXECUTABLE_MODE: u32 = 0o755;
/// Windows PowerShell 의 `SystemRoot` 아래 자리.
#[cfg(windows)]
const POWERSHELL_UNDER_SYSTEM_ROOT: [&str; 4] = ["System32", "WindowsPowerShell", "v1.0", "powershell.exe"];
const POWERSHELL_ARGS: [&str; 3] = ["-NoProfile", "-NonInteractive", "-Command"];

/// 자료 자리와 판 폴더의 파일 자리.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagerPlace {
    /// `<자료 자리>` (`…/project_manager/manager`).
    pub root: PathBuf,
    /// `<자료 자리>/<판>.lock`.
    pub lock: PathBuf,
    /// `<자료 자리>/<판>`.
    pub version_dir: PathBuf,
    /// 자산 이름.
    pub name: String,
    /// `<판 폴더>/<자산>`.
    pub asset: PathBuf,
    /// `<자료 자리>/<판>-<자산>.partial` (판 폴더 밖: 받기·확인이 끝나기 전에는 판 폴더를 만들지 않는다. 이름에 판이 있어 그 판 잠금이
    /// 지킨다: 판이 다른 실행은 다른 파일에 받는다).
    pub partial: PathBuf,
    /// `<판 폴더>/manager.log`.
    pub log: PathBuf,
    /// `<판 폴더>/pm`(Windows `pm.exe`).
    pub pm_copy: PathBuf,
    pub pm_partial: PathBuf,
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

fn rejected(lines: Vec<String>) -> ManagerStop {
    ManagerStop::Lines { lines, exit: Exit::Rejected }
}

fn io_failure(error: io::Error, path: &Path) -> ManagerStop {
    FsError::io(error, path).into()
}

/// 자료 자리 — 환경 값만 읽는다(쓰는 파일 0). 정하지 못하면 M3·M4·M5 줄과 1.
pub fn manager_place(env: &Env, version: &str, target: ManagerTarget) -> Result<ManagerPlace, ManagerStop> {
    let root = if target.is_windows() {
        manager_data_root(target, None, &HomeValue::NoHome, env.get("LOCALAPPDATA")?)
    } else {
        // 빈 `HOME` 은 `~` 풀기에서 `/` 가 된다(Python 과 같다). 자료 자리에서는 홈 없음이다(Python 은 `/.local/share` 에 쓰려 했다, D9).
        let home = match (env.get("HOME")?, expanduser_text(Os::CURRENT, env, &SystemPasswd, "~")?) {
            (Some(""), _) | (_, Expansion::NoHome) => HomeValue::NoHome,
            (_, Expansion::Path(home)) => HomeValue::Path(home),
        };
        manager_data_root(target, env.get("XDG_DATA_HOME")?, &home, None)
    }
    .map_err(|stop| rejected(vec![stop.line(MANAGER_PLACE_PURPOSE)]))?;
    Ok(place_under(root, version, target))
}

/// 자료 자리 아래 파일 자리.
pub fn place_under(root: PathBuf, version: &str, target: ManagerTarget) -> ManagerPlace {
    let name = manager_asset_name(target);
    let version_dir = root.join(version);
    let pm_name = target.pm_copy_name();
    ManagerPlace {
        lock: root.join(format!("{version}.lock")),
        asset: version_dir.join(&name),
        partial: root.join(format!("{version}-{name}{PARTIAL_SUFFIX}")),
        log: version_dir.join(MANAGER_LOG_NAME),
        pm_copy: version_dir.join(pm_name),
        pm_partial: version_dir.join(format!("{pm_name}{PARTIAL_SUFFIX}")),
        version_dir,
        name,
        root,
    }
}

/// 판 폴더에 자산이 있는가(링크는 따라가지 않는다). 읽지 못하면 엔진 오류.
pub fn asset_in_place(place: &ManagerPlace) -> Result<bool, EngineError> {
    match std::fs::symlink_metadata(&place.asset) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(FsError::io(error, &place.asset).into()),
    }
}

/// 받기 실패 → 줄. `missing` 은 "그 주소에 파일이 없다" 때 낼 줄이다.
fn fetch_stop(error: FetchError, url: &str, place: &ManagerPlace, missing: impl FnOnce() -> String) -> ManagerStop {
    let failed = |reason: String| rejected(download_failed_lines(url, &reason, &place.name, &display(&place.version_dir)));
    match error {
        FetchError::Interrupted => ManagerStop::Interrupted { lines: interrupted_lines(false) },
        FetchError::Failed { code, stderr } if is_missing_download(code, &stderr) => rejected(vec![missing()]),
        FetchError::Failed { code, stderr } => failed(format!("curl 종료 코드 {code}: {stderr}")),
        FetchError::TimedOut => failed(format!("{}초 안에 끝나지 않았다", DOWNLOAD_TIMEOUT.as_secs())),
        FetchError::NoCurl => failed("curl 을 찾지 못했다".to_string()),
        FetchError::Launch(text) => EngineError::new("OSError", format!("curl 을 띄우지 못했다: {text}")).into(),
        FetchError::OptionLike(value) => EngineError::new("ValueError", format!("받기 인자가 옵션 꼴이다: {value}")).into(),
    }
}

/// 받는 중 파일을 지운다(없으면 그대로).
fn discard_partial(path: &Path) -> Result<(), ManagerStop> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_failure(error, path)),
    }
}

/// 받는 곳 `base` 의 `version` 릴리즈에서 자산을 받아 sha256 이 `SHA256SUMS` 와 같을 때만 판 폴더의 자산 자리에 원자 교체로 놓는다.
/// 실패하면 `.partial` 을 지우고 판 폴더를 만들지 않는다(교체 실패는 판 폴더만 남는다).
pub fn fetch_asset(place: &ManagerPlace, base: &str, version: &str, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<(), ManagerStop> {
    let sums_url = asset_url(base, Some(version), SUMS_NAME);
    let sums = download_bytes(env, cwd, &sums_url, DOWNLOAD_TIMEOUT, interrupt)?
        .map_err(|error| fetch_stop(error, &sums_url, place, || no_release_line(base, version, &sums_url)))?;
    let text = String::from_utf8(sums).map_err(|_| rejected(vec![format!("[중단] SHA256SUMS 꼴이 틀렸다(1째 줄): {sums_url}")]))?;
    let expected = match sums_entry(&text, &place.name) {
        Ok(expected) => expected,
        Err(SumsError::Malformed(line)) => return Err(rejected(vec![format!("[중단] SHA256SUMS 꼴이 틀렸다({line}째 줄): {sums_url}")])),
        Err(SumsError::Repeated(_)) => return Err(rejected(vec![format!("[중단] SHA256SUMS 에 {} 줄이 하나가 아니다: {sums_url}", place.name)])),
        Err(SumsError::Absent(_)) => return Err(rejected(vec![no_asset_line(version, &place.name, &sums_names(&text))])),
    };
    let url = asset_url(base, Some(version), &place.name);
    let placed = download_checked(place, &url, &expected, env, cwd, interrupt);
    if placed.is_err() {
        discard_partial(&place.partial)?;
    }
    placed
}

fn download_checked(place: &ManagerPlace, url: &str, expected: &str, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<(), ManagerStop> {
    download(env, cwd, url, &place.partial, interrupt).map_err(|error| fetch_stop(error, url, place, || asset_missing_line(url)))?;
    let bytes = std::fs::read(&place.partial).map_err(|error| io_failure(error, &place.partial))?;
    let got = sha256_hex(&bytes);
    if got != expected {
        return Err(rejected(digest_mismatch_lines(&place.name, bytes.len(), &got, expected)));
    }
    drop(bytes);
    std::fs::create_dir_all(&place.version_dir).map_err(|error| io_failure(error, &place.version_dir))?;
    atomic_replace(&place.partial, &place.asset)?;
    Ok(())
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

/// 판 폴더의 `pm` 사본을 이 `pm`(`this_pm`)과 같은 바이트로 둔다. 같으면 쓰지 않는다.
pub fn place_pm_copy(place: &ManagerPlace, this_pm: &Path) -> Result<(), EngineError> {
    let wanted = std::fs::read(this_pm).map_err(|error| FsError::io(error, this_pm))?;
    match std::fs::read(&place.pm_copy) {
        Ok(present) if present == wanted => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(FsError::io(error, &place.pm_copy).into()),
    }
    let written = std::fs::write(&place.pm_partial, &wanted)
        .map_err(|error| EngineError::from(FsError::io(error, &place.pm_partial)))
        .and_then(|()| ensure_runnable(&place.pm_partial))
        .and_then(|()| atomic_replace(&place.pm_partial, &place.pm_copy).map_err(EngineError::from));
    if let Err(error) = written {
        if let Err(ManagerStop::Engine(cleanup)) = discard_partial(&place.pm_partial) {
            return Err(error.caused_by(cleanup.lines().join(" ")));
        }
        return Err(error);
    }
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
            return Err(match judge_early_end(end, &text, &log_shown, cfg!(target_os = "linux")) {
                EndVerdict::Lines { lines, exit } => ManagerStop::Lines { lines, exit },
                EndVerdict::MissingLibrary(library) => {
                    let release = read_os_release()?;
                    ManagerStop::Lines { lines: missing_library_lines(&library, linux_family(release.as_ref())), exit: Exit::Unsuccessful }
                }
            });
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

/// 기록을 0바이트로 만들고(있으면 자른다) 관리자를 띄워 주소 줄을 기다린다. 명령은 `MANAGER_WAIT` 를 준다.
pub fn launch_and_wait(place: &ManagerPlace, env: &Env, cwd: &Path, wait: Duration, interrupt: Option<&InterruptGuard>) -> Result<String, ManagerStop> {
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
    let asset_shown = display(&place.asset);
    let Some(system_root) = env.get("SystemRoot")?.filter(|value| !value.is_empty()) else {
        return Err(rejected(windows_start_failed_lines("SystemRoot 환경 변수가 없다", &asset_shown)));
    };
    let powershell = POWERSHELL_UNDER_SYSTEM_ROOT.iter().fold(PathBuf::from(system_root), |path, part| path.join(part));
    let script = pm_core::manager_launch_rules::windows_start_script(&asset_shown, &display(&place.version_dir));
    let pid = start_outside_job(&powershell, &script, env, cwd, pm_core::manager_launch_rules::WINDOWS_START_LIMIT, interrupt, &asset_shown)?;
    crate::manager_launch_win::OutsideProcess::open_and_resume(pid)
        .map(|child| Box::new(child) as Box<dyn LaunchedManager>)
        .map_err(|reason| rejected(windows_start_failed_lines(&reason, &asset_shown)))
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
    let failed = |reason: &str| rejected(windows_start_failed_lines(reason, asset_shown));
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT")?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let mut argv = vec![display(powershell)];
    argv.extend(POWERSHELL_ARGS.iter().map(|part| part.to_string()));
    argv.push(script.to_string());
    let spec = SpawnSpec { argv, cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    let captured = match run_captured(&spec, &search, limit, Arc::new(SystemClock), interrupt) {
        Ok(captured) => captured,
        Err(CaptureError::TimedOut) => return Err(failed(&format!("PowerShell 이 {}초 안에 끝나지 않았다", limit.as_secs()))),
        Err(CaptureError::Interrupted) => return Err(ManagerStop::Interrupted { lines: interrupted_lines(false) }),
        Err(CaptureError::Launch(error)) => return Err(failed(&format!("PowerShell 을 띄우지 못했다: {error}"))),
        Err(CaptureError::Cleanup(text) | CaptureError::Io(text)) => return Err(EngineError::new("OSError", text).into()),
    };
    parse_start_output(captured.returncode, &console_text(&captured.stdout), &console_text(&captured.stderr)).map_err(|reason| failed(&reason))
}

#[cfg(unix)]
mod posix {
    //! POSIX 띄우기 — 자산을 인자 없이, 작업 폴더는 판 폴더, 표준 입력 없음, 표준 출력·오류는 덧붙여 쓰기로 연 기록, 자식에서 새 세션.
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
        let mut command = Command::new(&place.asset);
        command.current_dir(&place.version_dir).env_clear().envs(env.iter()).stdin(Stdio::null()).stdout(stdout).stderr(stderr);
        // SAFETY: 닫힘은 fork 뒤 exec 전에 비동기 신호 안전 함수(setsid) 하나만 부른다.
        unsafe {
            command.pre_exec(crate::unix_sys::setsid_in_child);
        }
        let child = command.spawn().map_err(|error| rejected(vec![launch_failed_line(&display(&place.asset), &os_error_text(&error))]))?;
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
        let log = dir.path().join("manager.log");
        std::fs::write(&log, "").unwrap();
        let mut child = scripted(&log, Some(3), EarlyEnd::Code(3), Some("[중단] 마지막 줄\n"));
        let never = || false;
        match wait_for_address(&mut child, &log, Duration::from_secs(30), POLL, &never) {
            Err(ManagerStop::Lines { lines, exit }) => {
                assert_eq!(lines, ["[중단] 마지막 줄"]);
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
        let log = dir.path().join("manager.log");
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

    /// 받는 중 파일은 지우고(없으면 그대로), 폴더 같은 다른 실패는 엔진 오류다.
    #[test]
    fn the_partial_file_is_discarded() {
        let dir = crate::tempdir::TempDir::new();
        let partial = dir.path().join("a.partial");
        std::fs::write(&partial, "x").unwrap();
        assert!(discard_partial(&partial).is_ok());
        assert!(!partial.exists());
        assert!(discard_partial(&partial).is_ok());
        std::fs::create_dir(&partial).unwrap();
        assert!(matches!(discard_partial(&partial), Err(ManagerStop::Engine(_))));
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

    /// 자료 자리: 환경 값만으로 정하고 아무것도 쓰지 않는다. 상대 `XDG_DATA_HOME` 은 홈 아래로, 홈이 없으면 M5.
    #[cfg(unix)]
    #[test]
    fn the_place_comes_from_the_environment() {
        let target = ManagerTarget::LinuxX86_64;
        let env = Env::from_pairs([("HOME", "/h/u"), ("XDG_DATA_HOME", "/x/d")]);
        let place = manager_place(&env, "v2.0.0", target).unwrap();
        assert_eq!(place.root, PathBuf::from("/x/d/project_manager/manager"));
        assert_eq!(place.lock, PathBuf::from("/x/d/project_manager/manager/v2.0.0.lock"));
        assert_eq!(place.asset, PathBuf::from("/x/d/project_manager/manager/v2.0.0/pm-manager-linux-x86_64"));
        assert_eq!(place.partial, PathBuf::from("/x/d/project_manager/manager/v2.0.0-pm-manager-linux-x86_64.partial"));
        assert_eq!(place.pm_copy, PathBuf::from("/x/d/project_manager/manager/v2.0.0/pm"));
        let env = Env::from_pairs([("HOME", "/h/u"), ("XDG_DATA_HOME", "rel")]);
        assert_eq!(manager_place(&env, "v1", target).unwrap().root, PathBuf::from("/h/u/.local/share/project_manager/manager"));
        match manager_place(&Env::from_pairs([("HOME", "rel")]), "v1", target) {
            Err(ManagerStop::Lines { lines, exit: Exit::Rejected }) => {
                assert_eq!(lines, ["[중단] 관리자 앱을 둘 자리(rel/.local/share/project_manager/manager)가 절대 경로가 아니다 (HOME 를 확인하라)."])
            }
            other => panic!("{other:?}"),
        }
        match manager_place(&Env::from_pairs([("HOME", "")]), "v1", target) {
            Err(ManagerStop::Lines { lines, .. }) => assert!(lines[0].starts_with("[중단] 관리자 앱을 둘 자리"), "{lines:?}"),
            other => panic!("{other:?}"),
        }
    }
}

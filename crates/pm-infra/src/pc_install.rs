//! PC 설치 — 이 PC 의 `pm` 하나(설치본)를 놓고 바꾸기, PATH 판정과 안내, Windows 사용자 PATH 더하기 (T-1181 S5절, 확정 설계 4.2절).
//!
//! - 계획(`plan_pc_install`)은 쓰지 않는다: 자리(정하지 못하면 거절), PATH 판정(가림이면 거절), 설치본 정체(정체 줄을 내지 않는 파일이면
//!   거절). 이 pm 이 설치본 자체면(`current_exe()` 와 설치본의 `canonicalize` 가 같음) 띄우지 않는다.
//! - 쓰기(`apply_pc_install`)는 설치 잠금 안에서 설치본을 다시 판정한다(잠금 안 판정이 이긴다). 없거나 판이 낮으면 이 실행 파일의
//!   바이트를 확인 전 이름(`pm.new`)으로 쓴 뒤 설치본 자리로 옮긴다. 같거나 판이 높은 설치본은 그대로 둔다.
//! - PATH: 설치 폴더가 지금 PATH 에서 먼저 찾히면 할 일이 없다(Windows 는 사용자 PATH 를 열지 않는다, PM-4). 없으면 Linux 는 알림 한
//!   줄, Windows 는 사용자 PATH(HKCU `Environment` 의 `Path`)에 없을 때만 더하고 알림을 방송한다.
//! - 설치 잠금과 홈 갱신 잠금을 함께 쥐지 않는다.

use crate::engine_fetch::{probe_identity, ProbeError};
use crate::env::Env;
use crate::fs::{exclusive_file_lock_interruptible, is_absent, FsError, DEFAULT_LOCK_MODE};
use crate::out::Out;
use crate::paths::display;
use crate::process::InterruptGuard;
use crate::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_core::engine_pin::{short_commit, version_key, EngineIdentity};
use pm_core::engine_place_rules::{pc_places, path_verdict, HomeValue, PathVerdict, PcPlaces};
use pm_core::exit::{EngineError, PmError};
use pm_core::platform::Os;
use std::path::{Path, PathBuf};

/// 설치본 권한(Unix, umask 가 깎는다).
#[cfg(unix)]
const BINARY_MODE: u32 = 0o755;
/// 지난 교체가 남긴 옛 pm 이름(Windows, `pm.old-<pid>-<난수>.exe`)의 머리와 옛 실행 파일 이름의 꼬리.
const OLD_BINARY_PREFIX: &str = "pm.old-";
const OLD_BINARY_SUFFIX: &str = ".exe";
/// Windows 오류 번호 — 공유 위반, 접근 거부(지난 옛 실행 파일이 아직 돌고 있을 때).
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_ACCESS_DENIED: i32 = 5;
/// 다른 프로세스가 설치 잠금을 쥐었을 때 다시 잡아 보는 간격. 되풀이마다 Ctrl+C 깃발을 본다.
const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
/// 자리 거절 글의 쓰임.
pub const INSTALL_PURPOSE: &str = "pm 을 설치할";
/// 찾는 실행 파일 이름(확장자 없이).
const PROGRAM: &str = "pm";
/// 설치본 판정 중 Ctrl+C 로 멈춘 글.
const INTERRUPTED_LINE: &str = "[중단] Ctrl+C 로 멈췄다";

/// 이 환경의 PC 설치 자리. Linux 홈은 `~` 풀이(빈 `HOME` 은 홈 없음), Windows 는 `LOCALAPPDATA`. 정하지 못하면 `[중단]` 거절이고
/// `purpose` 는 거절 글의 쓰임("pm 을 설치할"·"관리자 앱을 둘")이다.
pub fn pc_places_of(env: &Env, purpose: &str) -> Result<PcPlaces, PmError> {
    let places = if Os::CURRENT == Os::Windows {
        pc_places(Os::CURRENT, None, &HomeValue::NoHome, env.get("LOCALAPPDATA")?)
    } else {
        let home = match (env.get("HOME")?, expanduser_text(Os::CURRENT, env, &SystemPasswd, "~")?) {
            (Some(""), _) | (_, Expansion::NoHome) => HomeValue::NoHome,
            (_, Expansion::Path(home)) => HomeValue::Path(home),
        };
        pc_places(Os::CURRENT, env.get("XDG_DATA_HOME")?, &home, None)
    };
    places.map_err(|stop| PmError::Reject(stop.line(purpose)))
}

/// 설치본 상태 — 이 pm 과 견준 판(같은 판은 커밋이 달라도 같은 판이다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallCopy {
    Absent,
    /// 이 pm 이 설치본 자체다.
    ThisFile,
    Same(EngineIdentity),
    Older(EngineIdentity),
    Newer(EngineIdentity),
}

/// PC 설치 계획.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcPlan {
    pub places: PcPlaces,
    pub copy: InstallCopy,
    pub path: PathVerdict,
}

/// 안내 글의 정체(`pm v2.0.0 0123456789ab`).
fn identity_text(identity: &EngineIdentity) -> String {
    format!("pm {} {}", identity.version, short_commit(&identity.commit))
}

/// PATH 한 폴더의 `pm` 실행 파일(Windows 는 `PATHEXT` 꼴마다). 상대 폴더는 `cwd` 기준이다.
fn pm_in(dir: &Path, cwd: &Path, suffixes: &[String]) -> Option<PathBuf> {
    let dir = cwd.join(dir);
    suffixes.iter().map(|suffix| dir.join(format!("{PROGRAM}{}", suffix.to_ascii_lowercase()))).find(|candidate| crate::git::is_executable(candidate))
}

/// PATH 항목이 설치 폴더로 풀리는가(링크·Windows 짧은 이름처럼 글이 다른 꼴). 어느 한쪽이 없거나 풀지 못하면 아니다(글 비교만 남는다).
fn resolves_to(entry: &Path, cwd: &Path, install_dir: &Path) -> bool {
    match (cwd.join(entry).canonicalize(), install_dir.canonicalize()) {
        (Ok(entry), Ok(install_dir)) => entry == install_dir,
        _ => false,
    }
}

/// 지금 PATH 판정.
fn judge_path(env: &Env, cwd: &Path, places: &PcPlaces) -> Result<PathVerdict, PmError> {
    let suffixes: Vec<String> = if Os::CURRENT == Os::Windows { crate::git::pathext_suffixes(env.get("PATHEXT")?) } else { vec![String::new()] };
    let entries: Vec<PathBuf> = env.get_os("PATH").map(|path| std::env::split_paths(path).collect()).unwrap_or_default();
    Ok(path_verdict(Os::CURRENT, &entries, &places.install_dir, &|dir| resolves_to(dir, cwd, &places.install_dir), &|dir| pm_in(dir, cwd, &suffixes)))
}

/// 링크를 따라가지 않고 그 자리에 무엇이 있는가.
fn present(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(PmError::Engine(FsError::io(error, path).into())),
    }
}

/// 이 실행 파일의 경로.
pub(crate) fn current_exe() -> Result<PathBuf, PmError> {
    std::env::current_exe().map_err(|error| PmError::Engine(EngineError::new("OSError", format!("지금 실행 파일 경로를 찾지 못했다: {error}"))))
}

/// 이 실행 파일이 `install` 자리의 파일 자체인가(풀린 경로가 같다). 그 자리가 없거나 풀지 못하면 아니다.
pub fn runs_from(install: &Path) -> Result<bool, PmError> {
    let this = current_exe()?;
    Ok(match (this.canonicalize(), install.canonicalize()) {
        (Ok(this), Ok(installed)) => this == installed,
        _ => false,
    })
}

/// 설치본 판정 — 없음, 이 파일, 띄워 읽은 정체의 판. 정체 줄을 내지 않는 파일은 거절이다.
fn judge_copy(places: &PcPlaces, env: &Env, cwd: &Path, running: &EngineIdentity, interrupt: Option<&InterruptGuard>) -> Result<InstallCopy, PmError> {
    if !present(&places.install)? {
        return Ok(InstallCopy::Absent);
    }
    if runs_from(&places.install)? {
        return Ok(InstallCopy::ThisFile);
    }
    let identity = match probe_identity(&places.install, env, cwd, interrupt) {
        Ok(identity) => identity,
        Err(ProbeError::Interrupted) => return Err(PmError::Reject(INTERRUPTED_LINE.to_string())),
        Err(ProbeError::Unreadable(_)) => {
            return Err(PmError::Reject(format!("[중단] 설치 자리에 pm 이 아닌 파일이 있다: {}. 그 파일을 옮긴 뒤 다시 실행한다", display(&places.install))))
        }
    };
    Ok(match version_key(&identity.version).cmp(&version_key(&running.version)) {
        std::cmp::Ordering::Equal => InstallCopy::Same(identity),
        std::cmp::Ordering::Less => InstallCopy::Older(identity),
        std::cmp::Ordering::Greater => InstallCopy::Newer(identity),
    })
}

/// 계획(쓰기 0): 자리, PATH 판정(가림이면 거절), 설치본 판정.
pub fn plan_pc_install(env: &Env, cwd: &Path, running: &EngineIdentity, interrupt: Option<&InterruptGuard>) -> Result<PcPlan, PmError> {
    let places = pc_places_of(env, INSTALL_PURPOSE)?;
    let path = judge_path(env, cwd, &places)?;
    if let PathVerdict::Shadowed(found) = &path {
        return Err(PmError::Reject(format!(
            "[중단] PATH 에서 다른 pm 이 먼저 찾힌다: {}. 그 프로그램을 지우거나 PATH 에서 {} 을 앞에 둔 뒤 다시 실행한다",
            display(found),
            display(&places.install_dir)
        )));
    }
    let copy = judge_copy(&places, env, cwd, running, interrupt)?;
    Ok(PcPlan { places, copy, path })
}

/// Linux 에서 설치 폴더가 PATH 에 없을 때의 알림.
#[cfg(not(windows))]
fn not_on_path_line(places: &PcPlaces) -> String {
    format!(
        "[알림] {} 이 PATH 에 없다. 다시 로그인하거나 이 셸에서 export PATH=\"$HOME/.local/bin:$PATH\" 를 실행한 뒤 하네스를 띄운다",
        display(&places.install_dir)
    )
}

/// `--dry-run` 의 줄(쓰기 0). Windows 에서 설치 폴더가 PATH 에 없으면 사용자 PATH 를 읽기만 한다.
pub fn preview_lines(plan: &PcPlan, env: &Env, running: &EngineIdentity) -> Result<Vec<String>, PmError> {
    let install = display(&plan.places.install);
    let mut lines = vec![match &plan.copy {
        InstallCopy::Absent => format!("[dry-run] 설치본을 놓는다: {install} ({})", identity_text(running)),
        InstallCopy::Older(old) => format!("[dry-run] 설치본을 바꾼다: {install} (pm {} → pm {})", old.version, running.version),
        InstallCopy::ThisFile | InstallCopy::Same(_) => format!("[dry-run] 설치본: {install} (그대로, 같은 판)"),
        InstallCopy::Newer(newer) => format!("[dry-run] 설치본: {install} (그대로, 더 새 판 {})", identity_text(newer)),
    }];
    if plan.path == PathVerdict::NotOnPath {
        #[cfg(windows)]
        if !windows_path::user_path_has_dir(env, &plan.places.install_dir)? {
            lines.push(format!("[dry-run] 사용자 PATH 에 {} 을 더한다", display(&plan.places.install_dir)));
        }
        #[cfg(not(windows))]
        {
            let _ = env;
            lines.push(not_on_path_line(&plan.places));
        }
    }
    Ok(lines)
}

/// 설치 잠금 안에서 `body` 를 돈다 — 자료 자리를 만들고, 다른 설치가 잠금을 쥔 동안에도 Ctrl+C 가 듣게 되풀이해 잡는다. 기다리다
/// 끊기면 `Ok(None)`. 잠금 파일은 지우지 않는다.
pub fn with_install_lock<T>(places: &PcPlaces, interrupted: &dyn Fn() -> bool, body: impl FnOnce() -> Result<T, PmError>) -> Result<Option<T>, PmError> {
    std::fs::create_dir_all(&places.data_root).map_err(|error| PmError::Engine(FsError::io(error, &places.data_root).into()))?;
    exclusive_file_lock_interruptible(&places.lock, DEFAULT_LOCK_MODE, LOCK_RETRY_INTERVAL, interrupted, body)
}

/// 쓰기 — 설치 잠금 안에서 설치본을 다시 판정하고, 없거나 판이 낮으면 이 실행 파일로 놓고, PATH 단계와 Windows 옛 파일 지우기를 한다.
/// 잠금을 기다리다 Ctrl+C 면 None, 끝나면 그 뒤 설치본의 정체.
pub fn apply_pc_install(plan: &PcPlan, env: &Env, cwd: &Path, running: &EngineIdentity, out: &Out, interrupt: &InterruptGuard) -> Result<Option<EngineIdentity>, PmError> {
    let places = &plan.places;
    let interrupted = || interrupt.interrupted();
    with_install_lock(places, &interrupted, || {
        let install = display(&places.install);
        let installed = match judge_copy(places, env, cwd, running, Some(interrupt))? {
            InstallCopy::Absent | InstallCopy::Older(_) => {
                stage_this_file(places)?;
                place_verified(places, out)?;
                out.line(&format!("✓ 설치본: {install} ({})", identity_text(running)));
                running.clone()
            }
            InstallCopy::ThisFile | InstallCopy::Same(_) => {
                out.line(&format!("  설치본: {install} (그대로, 같은 판)"));
                running.clone()
            }
            InstallCopy::Newer(newer) => {
                out.line(&format!("  설치본: {install} (그대로, 더 새 판 {})", identity_text(&newer)));
                newer
            }
        };
        if plan.path == PathVerdict::NotOnPath {
            #[cfg(windows)]
            windows_path::add_to_user_path(env, &places.install_dir, out)?;
            #[cfg(not(windows))]
            out.err_line(&not_on_path_line(places));
        }
        if Os::CURRENT == Os::Windows {
            remove_old_binaries(&places.install_dir, OLD_BINARY_PREFIX, Os::CURRENT, out)?;
        }
        Ok(installed)
    })
}

/// 남은 확인 전 파일을 치우고 이 실행 파일의 바이트를 확인 전 이름으로 새로 쓴다(실행 권한). 실패하면 쓴 파일을 지운다.
fn stage_this_file(places: &PcPlaces) -> Result<(), PmError> {
    std::fs::create_dir_all(&places.install_dir).map_err(|error| PmError::Engine(FsError::io(error, &places.install_dir).into()))?;
    clear_staged(&places.staged)?;
    let source = current_exe()?;
    let copied = copy_new(&source, &places.staged);
    if let Err(error) = copied {
        discard(&places.staged);
        return Err(PmError::Engine(error.into()));
    }
    Ok(())
}

/// 받기·복사 전에 지난 실행이 남긴 확인 전 파일을 치운다(링크면 링크만). 없으면 할 일이 없고, 지우지 못하면 엔진 오류다.
pub fn clear_staged(staged: &Path) -> Result<(), PmError> {
    if present(staged)? {
        std::fs::remove_file(staged).map_err(|error| PmError::Engine(FsError::io(error, staged).into()))?;
    }
    Ok(())
}

/// `source` 를 새 파일 `target` 에 복사한다(있으면 실패하고 링크를 따라가지 않는다, Unix 실행 권한).
pub fn copy_new(source: &Path, target: &Path) -> Result<(), FsError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(BINARY_MODE);
    }
    let mut file = options.open(target).map_err(|error| FsError::io(error, target))?;
    let mut reader = std::fs::File::open(source).map_err(|error| FsError::io(error, source))?;
    std::io::copy(&mut reader, &mut file).map_err(|error| FsError::io(error, target))?;
    file.sync_all().map_err(|error| FsError::io(error, target))
}

/// 확인 전 파일 지우기 — 실패를 낼 자리가 없는 정리(이미 오류로 끝나는 길)라 결과를 보지 않는다. 없으면 할 일이 없다.
pub fn discard(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// 확인을 마친 확인 전 파일(`pm.new`)을 설치본 자리로 옮기고 Windows 옛 파일을 지운다. 옮기지 못하면 확인 전 파일을 지우고 설치본은
/// 그대로(거절), 되돌리기도 못하면 엔진 오류.
pub fn place_verified(places: &PcPlaces, out: &Out) -> Result<(), PmError> {
    let tag = aside_tag()?;
    if let Err(error) = place_staged(&RealPlaceOps, Os::CURRENT, &places.install_dir, &SwapNames::pm(Os::CURRENT), &tag) {
        discard(&places.staged);
        return Err(match error {
            ReplaceError::Kept(text) => PmError::Reject(format!("[중단] 설치본을 바꾸지 못했다: {text}. 설치본은 그대로다")),
            broken @ ReplaceError::Broken { .. } => PmError::Engine(EngineError::new("OSError", replace_error_text(&broken))),
        });
    }
    if Os::CURRENT == Os::Windows {
        remove_old_binaries(&places.install_dir, OLD_BINARY_PREFIX, Os::CURRENT, out)?;
    }
    Ok(())
}

/// Windows 교체가 옛 파일을 옮겨 두는 이름의 가운데(`<pid>-<난수>`).
pub fn aside_tag() -> Result<String, EngineError> {
    Ok(format!("{}-{}", std::process::id(), crate::random::uuid4_hex()?))
}

/// 교체할 실행 파일의 이름 — 자리 이름, 확인 전 이름, Windows 옆 이름의 머리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapNames {
    pub target: &'static str,
    pub staged: &'static str,
    pub old_prefix: &'static str,
}

impl SwapNames {
    /// pm 설치본(`pm`·`pm.new`·`pm.old-`).
    pub fn pm(os: Os) -> SwapNames {
        SwapNames { target: pm_core::engine_pin::binary_name(os), staged: pm_core::engine_pin::staged_binary_name(os), old_prefix: OLD_BINARY_PREFIX }
    }

    /// 데스크톱 앱(`pm-desktop`·`pm-desktop.new`·`pm-desktop.old-`).
    pub fn desktop(os: Os) -> SwapNames {
        SwapNames {
            target: pm_core::engine_pin::desktop_binary_name(os),
            staged: pm_core::engine_pin::staged_desktop_binary_name(os),
            old_prefix: pm_core::manager_launch_rules::DESKTOP_OLD_PREFIX,
        }
    }
}

/// 자리 바꾸기 연산 — 실제 파일 시스템과 시험의 가짜가 같은 차례를 쓴다(Windows 갈래를 Linux 에서 시험한다).
pub trait PlaceOps {
    fn exists(&self, path: &Path) -> std::io::Result<bool>;
    /// 있는 대상을 덮지 않는 이름 바꾸기.
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// 원자 교체(`fs::atomic_replace`).
    fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError>;
}

/// 실제 파일 시스템.
pub struct RealPlaceOps;

impl PlaceOps for RealPlaceOps {
    fn exists(&self, path: &Path) -> std::io::Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if is_absent(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    #[cfg(windows)]
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        crate::fs::rename_no_replace(from, to)
    }

    /// Unix: 새 이름으로 링크를 걸고(있으면 실패) 옛 이름을 지운다.
    #[cfg(not(windows))]
    fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }

    fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        crate::fs::atomic_replace(from, to)
    }
}

/// 교체 실패.
#[derive(Debug)]
pub enum ReplaceError {
    /// 설치본 자리는 그대로다(옛 파일을 옮기지 못했거나, 옮긴 뒤 되돌렸다).
    Kept(String),
    /// 되돌리기도 실패했다 — 설치본 자리가 비었고 옛 파일이 `aside` 에 있다.
    Broken { error: String, restore: String, aside: String },
}

/// 확인을 마친 파일(`<폴더>/<확인 전 이름>`)을 자리 이름으로 옮긴다. Unix 는 원자 교체 한 번이다(도는 옛 프로세스는 옛 inode 로
/// 끝난다). Windows 는 도는 실행 파일을 제자리에서 바꿀 수 없어 옛 파일을 `<옆 머리><pid>-<난수>.exe` 로 옮긴 뒤 바꾸고, 두 번째가
/// 실패하면 첫 번째를 되돌린다.
pub fn place_staged(ops: &dyn PlaceOps, os: Os, dir: &Path, names: &SwapNames, aside_tag: &str) -> Result<(), ReplaceError> {
    let staged = dir.join(names.staged);
    let target = dir.join(names.target);
    if os == Os::Other {
        return ops.replace(&staged, &target).map_err(|error| ReplaceError::Kept(error.to_string()));
    }
    let aside = dir.join(format!("{}{aside_tag}{OLD_BINARY_SUFFIX}", names.old_prefix));
    let moved = match ops.exists(&target) {
        Ok(true) => {
            ops.rename_no_replace(&target, &aside).map_err(|error| ReplaceError::Kept(error.to_string()))?;
            true
        }
        Ok(false) => false,
        Err(error) => return Err(ReplaceError::Kept(error.to_string())),
    };
    let Err(error) = ops.replace(&staged, &target) else { return Ok(()) };
    if !moved {
        return Err(ReplaceError::Kept(error.to_string()));
    }
    match ops.rename_no_replace(&aside, &target) {
        Ok(()) => Err(ReplaceError::Kept(error.to_string())),
        Err(restore) => Err(ReplaceError::Broken { error: error.to_string(), restore: restore.to_string(), aside: display(&aside) }),
    }
}

/// 지난 교체가 남긴 옛 실행 파일(`<옆 머리>*.exe`)의 이름.
pub fn old_binary_names<'a>(old_prefix: &str, names: &'a [String]) -> Vec<&'a String> {
    names.iter().filter(|name| name.starts_with(old_prefix) && name.ends_with(OLD_BINARY_SUFFIX)).collect()
}

/// 옛 실행 파일 지우기 실패를 안내 줄로 넘기는가 — Windows 의 공유 위반·접근 거부(아직 도는 옛 프로세스)만. 지우기는 요청한 일이 아니고
/// 다음 설치·갱신이 다시 지운다.
pub fn old_binary_still_in_use(os: Os, raw_os_error: Option<i32>) -> bool {
    os == Os::Windows && matches!(raw_os_error, Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED))
}

/// 지난 옛 실행 파일들(`<옆 머리>*.exe`)을 지운다(Windows 만 남긴다). 아직 쓰이는 파일은 안내 줄 하나 뒤 남기고, 그 밖 오류는 엔진 오류.
pub fn remove_old_binaries(dir: &Path, old_prefix: &str, os: Os, out: &Out) -> Result<(), PmError> {
    let names = match crate::fs::listed_names(dir) {
        Ok(names) => names,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(()),
        Err(error) => return Err(PmError::Engine(error.into())),
    };
    for name in old_binary_names(old_prefix, &names) {
        let path = dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if old_binary_still_in_use(os, error.raw_os_error()) => {
                out.line(&format!("  (지난 교체의 {name} 은 아직 쓰이고 있어 다음 설치·갱신 때 지운다)"));
            }
            Err(error) => return Err(PmError::Engine(FsError::io(error, &path).into())),
        }
    }
    Ok(())
}

/// 교체 실패 글(엔진 오류 detail).
pub fn replace_error_text(error: &ReplaceError) -> String {
    match error {
        ReplaceError::Kept(text) => format!("설치본을 바꾸지 못했다: {text}"),
        ReplaceError::Broken { error, restore, aside } => format!(
            "설치본을 바꾸지 못했고 옛 파일을 되돌리지도 못했다: {error} / 되돌리기: {restore} — 설치본 자리가 비었고 옛 파일은 {aside} 에 있다. 그 파일 이름을 pm.exe 로 되돌린다"
        ),
    }
}

/// Windows 사용자 PATH — HKCU `Environment` 의 `Path` 를 읽고, 없으면 끝에 더하고 `WM_SETTINGCHANGE` 를 방송한다.
#[cfg(windows)]
mod windows_path {
    use super::*;
    use crate::user_path_win::{broadcast_environment_change, read_user_value, write_user_value, ValueKind, ENVIRONMENT_KEY, PATH_VALUE};
    use pm_core::engine_place_rules::{user_path_appended, user_path_has};

    /// 사용자 PATH 값에 `dir` 이 있는가. 항목의 `%이름%` 값을 읽지 못하면(UTF-8 아님) 엔진 오류다.
    fn has(env: &Env, value: &str, dir: &Path) -> Result<bool, PmError> {
        let expand = |name: &str| -> Result<Option<String>, EngineError> { env.get(name).map(|found| found.map(str::to_string)) };
        user_path_has(value, &display(dir), &expand).map_err(PmError::Engine)
    }

    pub fn user_path_has_dir(env: &Env, dir: &Path) -> Result<bool, PmError> {
        let value = read_user_value(ENVIRONMENT_KEY, PATH_VALUE)?.map(|(value, _)| value).unwrap_or_default();
        has(env, &value, dir)
    }

    pub fn add_to_user_path(env: &Env, dir: &Path, out: &Out) -> Result<(), PmError> {
        let (value, kind) = read_user_value(ENVIRONMENT_KEY, PATH_VALUE)?.unwrap_or((String::new(), ValueKind::Expand));
        let shown = display(dir);
        if has(env, &value, dir)? {
            out.err_line(&format!("[알림] {shown} 은 사용자 PATH 에 있다. 새로 여는 터미널에서 하네스를 띄운다"));
            return Ok(());
        }
        write_user_value(ENVIRONMENT_KEY, PATH_VALUE, &user_path_appended(&value, &shown), kind)?;
        broadcast_environment_change()?;
        out.line(&format!("✓ 사용자 PATH 에 {shown} 을 더했다 (새로 여는 터미널과 프로그램부터 보인다)"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// 기록하는 가짜 연산 — `fail_replace` 면 교체가, `fail_restore` 면 되돌리기(두 번째 이름 바꾸기)가 실패한다.
    struct FakeOps {
        present: bool,
        fail_replace: bool,
        fail_restore: bool,
        calls: RefCell<Vec<String>>,
    }

    impl PlaceOps for FakeOps {
        fn exists(&self, _path: &Path) -> std::io::Result<bool> {
            Ok(self.present)
        }
        fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("rename {} {}", name(from), name(to)));
            if self.fail_restore && name(from).contains(".old-") {
                return Err(std::io::Error::other("restore failed"));
            }
            Ok(())
        }
        fn replace(&self, from: &Path, to: &Path) -> Result<(), FsError> {
            let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
            self.calls.borrow_mut().push(format!("replace {} {}", name(from), name(to)));
            if self.fail_replace {
                return Err(FsError::io(std::io::Error::other("replace failed"), to));
            }
            Ok(())
        }
    }

    fn fake(present: bool, fail_replace: bool, fail_restore: bool) -> FakeOps {
        FakeOps { present, fail_replace, fail_restore, calls: RefCell::new(Vec::new()) }
    }

    /// AT-004: Windows 차례(옛 파일 옆으로 → 교체 → 실패면 되돌리기)와 Unix 의 교체 한 번, 옛 파일 이름 고르기와 사용 중 판정.
    #[test]
    fn place_staged_orders_and_rolls_back() {
        let dir = Path::new("/h/.local/bin");
        let pm = SwapNames::pm(Os::Windows);
        let ops = fake(true, false, false);
        place_staged(&ops, Os::Windows, dir, &pm, "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["rename pm.exe pm.old-7-x.exe", "replace pm.new.exe pm.exe"]);

        let ops = fake(true, true, false);
        assert!(matches!(place_staged(&ops, Os::Windows, dir, &pm, "7-x"), Err(ReplaceError::Kept(_))));
        assert_eq!(*ops.calls.borrow(), ["rename pm.exe pm.old-7-x.exe", "replace pm.new.exe pm.exe", "rename pm.old-7-x.exe pm.exe"]);

        let ops = fake(true, true, true);
        let Err(broken @ ReplaceError::Broken { .. }) = place_staged(&ops, Os::Windows, dir, &pm, "7-x") else { panic!("되돌리기 실패가 아니다") };
        let ReplaceError::Broken { aside, .. } = &broken else { unreachable!() };
        assert!(aside.ends_with("pm.old-7-x.exe"));
        assert!(replace_error_text(&broken).ends_with("에 있다. 그 파일 이름을 pm.exe 로 되돌린다"));

        let ops = fake(false, false, false);
        place_staged(&ops, Os::Windows, dir, &pm, "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["replace pm.new.exe pm.exe"]);

        // Unix 는 제자리 쓰기 없이 이름 바꾸기 한 번.
        let ops = fake(true, true, false);
        assert!(matches!(place_staged(&ops, Os::Other, dir, &SwapNames::pm(Os::Other), "7-x"), Err(ReplaceError::Kept(_))));
        assert_eq!(*ops.calls.borrow(), ["replace pm.new pm"]);

        let names: Vec<String> = ["pm.exe", "pm.old-1-a.exe", "pm.old-2.exe", "pm.old-3", "xpm.old-4.exe"].iter().map(|s| s.to_string()).collect();
        assert_eq!(old_binary_names(OLD_BINARY_PREFIX, &names), ["pm.old-1-a.exe", "pm.old-2.exe"]);
        assert!(old_binary_still_in_use(Os::Windows, Some(32)) && old_binary_still_in_use(Os::Windows, Some(5)));
        assert!(!old_binary_still_in_use(Os::Windows, Some(2)) && !old_binary_still_in_use(Os::Other, Some(32)));
    }

    /// 데스크톱 앱 이름의 교체: Windows 옆 이름 머리 `pm-desktop.old-`, 되돌리기, Unix 원자 교체 한 번. 옛 파일 고르기는 pm 과 데스크톱
    /// 앱을 섞지 않는다.
    #[test]
    fn desktop_names_swap_and_old_files_stay_apart() {
        let dir = Path::new("/h/.local/bin");
        let desktop = SwapNames::desktop(Os::Windows);
        let ops = fake(true, false, false);
        place_staged(&ops, Os::Windows, dir, &desktop, "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["rename pm-desktop.exe pm-desktop.old-7-x.exe", "replace pm-desktop.new.exe pm-desktop.exe"]);
        let ops = fake(true, true, false);
        assert!(matches!(place_staged(&ops, Os::Windows, dir, &desktop, "7-x"), Err(ReplaceError::Kept(_))));
        assert_eq!(ops.calls.borrow().last().unwrap(), "rename pm-desktop.old-7-x.exe pm-desktop.exe");
        let ops = fake(true, true, true);
        let Err(ReplaceError::Broken { aside, .. }) = place_staged(&ops, Os::Windows, dir, &desktop, "7-x") else { panic!("되돌리기 실패가 아니다") };
        assert!(aside.ends_with("pm-desktop.old-7-x.exe"), "{aside}");
        let ops = fake(true, false, false);
        place_staged(&ops, Os::Other, dir, &SwapNames::desktop(Os::Other), "7-x").unwrap();
        assert_eq!(*ops.calls.borrow(), ["replace pm-desktop.new pm-desktop"]);

        let names: Vec<String> = ["pm.old-1.exe", "pm-desktop.old-1.exe", "pm-desktop.exe", "pm-desktop.old-2"].iter().map(|s| s.to_string()).collect();
        assert_eq!(old_binary_names(OLD_BINARY_PREFIX, &names), ["pm.old-1.exe"]);
        assert_eq!(old_binary_names(pm_core::manager_launch_rules::DESKTOP_OLD_PREFIX, &names), ["pm-desktop.old-1.exe"]);
    }

    /// AT-004: Windows 차례를 실제 파일로 — 교체가 실패하면 옛 파일이 제자리로 돌아오고, 되돌리기 이름이 이미 있으면 덮지 않는다.
    #[test]
    fn windows_order_on_real_files_rolls_back() {
        struct FailingReplace;
        impl PlaceOps for FailingReplace {
            fn exists(&self, path: &Path) -> std::io::Result<bool> {
                RealPlaceOps.exists(path)
            }
            fn rename_no_replace(&self, from: &Path, to: &Path) -> std::io::Result<()> {
                RealPlaceOps.rename_no_replace(from, to)
            }
            fn replace(&self, _from: &Path, to: &Path) -> Result<(), FsError> {
                Err(FsError::io(std::io::Error::other("busy"), to))
            }
        }
        let tmp = crate::tempdir::TempDir::new();
        let dir = tmp.path().join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pm.exe"), "old").unwrap();
        std::fs::write(dir.join("pm.new.exe"), "new").unwrap();
        assert!(matches!(place_staged(&FailingReplace, Os::Windows, &dir, &SwapNames::pm(Os::Windows), "9"), Err(ReplaceError::Kept(_))));
        assert_eq!(std::fs::read_to_string(dir.join("pm.exe")).unwrap(), "old");
        assert!(!dir.join("pm.old-9.exe").exists());
        std::fs::write(dir.join("pm.old-9.exe"), "x").unwrap();
        assert!(RealPlaceOps.rename_no_replace(&dir.join("pm.exe"), &dir.join("pm.old-9.exe")).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("pm.old-9.exe")).unwrap(), "x");
    }

    /// AT-004: 도는 프로세스의 실행 파일 자리를 이름 바꾸기로 바꾼다(Unix) — 옛 프로세스는 옛 파일로 끝나고 다음 실행은 새 파일이다.
    #[cfg(unix)]
    #[test]
    fn replace_under_a_running_process() {
        let tmp = crate::tempdir::TempDir::new();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // 쓰기는 자식 `cat` 이 한다(`tests/support/fake_exec.rs` 와 같은 방식): 이 프로세스가 쓰기 기술자를 쥔 사이 다른 시험
        // 스레드의 fork 가 그것을 물려받으면 바로 뒤 실행이 ETXTBSY 로 실패한다.
        let script = |text: &str, path: &Path| {
            use std::io::Write;
            let mut child = std::process::Command::new("/bin/sh")
                .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
                .arg(path)
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(format!("#!/bin/sh\n{text}\n").as_bytes()).unwrap();
            assert!(child.wait().unwrap().success());
        };
        script("echo started; read _; echo old", &bin.join("pm"));
        script("echo new", &bin.join("pm.new"));
        let mut child = std::process::Command::new(bin.join("pm")).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        std::io::BufRead::read_line(&mut stdout, &mut first).unwrap();
        assert_eq!(first, "started\n");
        place_staged(&RealPlaceOps, Os::Other, &bin, &SwapNames::pm(Os::Other), "t").unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"go\n").unwrap();
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut rest).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(rest, "old\n");
        let new = std::process::Command::new(bin.join("pm")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&new.stdout), "new\n");
        assert!(!bin.join("pm.new").exists());
    }

    /// 시험 환경 — 사용자 홈·자료 자리·PATH 를 임시 폴더 안으로(실제 사용자 자리를 쓰지 않는다).
    #[cfg(unix)]
    fn lab_env(root: &Path, path: &[PathBuf]) -> Env {
        let pairs: [(std::ffi::OsString, std::ffi::OsString); 3] = [
            ("HOME".into(), root.join("home").into_os_string()),
            ("XDG_DATA_HOME".into(), root.join("home").join(".local").join("share").into_os_string()),
            ("PATH".into(), std::env::join_paths(path).unwrap()),
        ];
        Env::from_pairs(pairs)
    }

    #[cfg(unix)]
    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// AT-004: 설치본 판정 — 없음, 정체 줄을 내는 설치본의 같은 판·낮은 판·높은 판, 정체 줄을 내지 않는 파일은 거절(바이트 그대로),
    /// 설치 폴더 앞의 다른 pm 은 가림, 설치 폴더가 PATH 에 없음. 판정은 쓰지 않는다.
    #[cfg(unix)]
    #[test]
    fn plan_judges_the_install_and_path() {
        let tmp = crate::tempdir::TempDir::new();
        let root = tmp.path();
        let install_dir = root.join("home").join(".local").join("bin");
        let running = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let env = lab_env(root, &[install_dir.clone(), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        let plan = plan_pc_install(&env, root, &running, None).unwrap();
        assert_eq!((plan.copy.clone(), plan.path.clone()), (InstallCopy::Absent, PathVerdict::InstallFirst));
        assert_eq!(plan.places.install, install_dir.join("pm"));
        assert_eq!(preview_lines(&plan, &env, &running).unwrap(), [format!("[dry-run] 설치본을 놓는다: {} (pm v2.0.0 aaaaaaaaaaaa)", display(&plan.places.install))]);
        assert!(!install_dir.exists() && !root.join("home").join(".local").join("share").exists(), "계획은 쓰지 않는다");

        let install = install_dir.join("pm");
        let says = |version: &str| script(&install, &format!("echo 'pm {version} ({})'", "b".repeat(40)));
        says("v2.0.0");
        assert_eq!(plan_pc_install(&env, root, &running, None).unwrap().copy, InstallCopy::Same(EngineIdentity { version: "v2.0.0".into(), commit: "b".repeat(40) }));
        says("v1.9.0");
        let plan = plan_pc_install(&env, root, &running, None).unwrap();
        assert!(matches!(plan.copy, InstallCopy::Older(_)));
        assert_eq!(preview_lines(&plan, &env, &running).unwrap(), [format!("[dry-run] 설치본을 바꾼다: {} (pm v1.9.0 → pm v2.0.0)", display(&install))]);
        says("v2.1.0");
        let plan = plan_pc_install(&env, root, &running, None).unwrap();
        assert!(matches!(plan.copy, InstallCopy::Newer(_)));
        assert_eq!(
            preview_lines(&plan, &env, &running).unwrap(),
            [format!("[dry-run] 설치본: {} (그대로, 더 새 판 pm v2.1.0 bbbbbbbbbbbb)", display(&install))]
        );

        // 정체 줄을 내지 않는 파일은 거절이고 바이트 그대로다.
        std::fs::remove_file(&install).unwrap();
        std::fs::write(&install, "my notes\n").unwrap();
        let Err(PmError::Reject(text)) = plan_pc_install(&env, root, &running, None) else { panic!("거절이 아니다") };
        assert_eq!(text, format!("[중단] 설치 자리에 pm 이 아닌 파일이 있다: {}. 그 파일을 옮긴 뒤 다시 실행한다", display(&install)));
        assert_eq!(std::fs::read(&install).unwrap(), b"my notes\n");
        std::fs::remove_file(&install).unwrap();

        // 가림: 설치 폴더 앞에 실행 가능한 pm. 실행 비트가 없는 pm 은 가림이 아니다.
        let other = root.join("other-bin");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("pm"), "x").unwrap();
        let shadow_env = lab_env(root, &[other.clone(), install_dir.clone()]);
        assert_eq!(plan_pc_install(&shadow_env, root, &running, None).unwrap().path, PathVerdict::InstallFirst);
        script(&other.join("pm"), "exit 0");
        let Err(PmError::Reject(text)) = plan_pc_install(&shadow_env, root, &running, None) else { panic!("가림이 아니다") };
        assert_eq!(
            text,
            format!("[중단] PATH 에서 다른 pm 이 먼저 찾힌다: {}. 그 프로그램을 지우거나 PATH 에서 {} 을 앞에 둔 뒤 다시 실행한다", display(&other.join("pm")), display(&install_dir))
        );
        // 설치 폴더 뒤의 pm 은 가림이 아니다.
        let after_env = lab_env(root, &[install_dir.clone(), other.clone()]);
        assert_eq!(plan_pc_install(&after_env, root, &running, None).unwrap().path, PathVerdict::InstallFirst);
        // 설치 폴더가 PATH 에 없으면 알림 줄.
        let off_env = lab_env(root, &[PathBuf::from("/bin")]);
        let plan = plan_pc_install(&off_env, root, &running, None).unwrap();
        assert_eq!(plan.path, PathVerdict::NotOnPath);
        assert_eq!(preview_lines(&plan, &off_env, &running).unwrap()[1], not_on_path_line(&plan.places));
        // 홈을 정하지 못하면 자리 거절.
        let no_home = Env::from_pairs([("HOME", ""), ("PATH", "/bin")]);
        let Err(PmError::Reject(text)) = plan_pc_install(&no_home, root, &running, None) else { panic!("자리 거절이 아니다") };
        assert_eq!(text, "[중단] pm 을 설치할 자리를 정하지 못했다 (홈 폴더를 알 수 없다).");
    }

    /// F-006: 설치 폴더를 다른 글로 가리키는 PATH 항목(링크로 이어진 홈 경로)이 앞에 있으면 그 자리의 pm 은 설치본 자신이라 가림이
    /// 아니다. 링크가 아닌 다른 폴더의 pm 은 지금처럼 가림이다.
    #[cfg(unix)]
    #[test]
    fn shadow_by_the_install_itself_is_install_first() {
        let tmp = crate::tempdir::TempDir::new();
        let root = tmp.path();
        let install_dir = root.join("home").join(".local").join("bin");
        script(&install_dir.join("pm"), &format!("echo 'pm v2.0.0 ({})'", "b".repeat(40)));
        let linked_home = root.join("linked-home");
        std::os::unix::fs::symlink(root.join("home"), &linked_home).unwrap();
        let linked_dir = linked_home.join(".local").join("bin");
        let running = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let env = lab_env(root, &[linked_dir.clone(), install_dir.clone(), PathBuf::from("/bin")]);
        assert_eq!(plan_pc_install(&env, root, &running, None).unwrap().path, PathVerdict::InstallFirst);
        // 상대 항목도 현재 폴더 기준으로 풀어 같은 폴더면 설치 폴더다.
        let relative = lab_env(root, &[PathBuf::from("linked-home/.local/bin"), install_dir.clone()]);
        assert_eq!(plan_pc_install(&relative, root, &running, None).unwrap().path, PathVerdict::InstallFirst);
        // 다른 폴더의 pm(설치본을 복사한 파일)은 가림이다.
        let other = root.join("other-bin");
        script(&other.join("pm"), &format!("echo 'pm v2.0.0 ({})'", "b".repeat(40)));
        let shadow_env = lab_env(root, &[other.clone(), install_dir.clone()]);
        let Err(PmError::Reject(text)) = plan_pc_install(&shadow_env, root, &running, None) else { panic!("가림이 아니다") };
        assert!(text.starts_with("[중단] PATH 에서 다른 pm 이 먼저 찾힌다: "), "{text}");
    }

    /// F-003: 확인 전 자리 비우기 — 지우지 못하면(파일이 든 폴더) 엔진 오류이고 그 자리는 그대로다. 일반 파일은 지운다. 링크는 링크만
    /// 지우고 가리키던 파일은 그대로다. 복사는 남은 자리(링크 포함)를 덮지 않고 실패한다.
    #[cfg(unix)]
    #[test]
    fn clear_staged_reports_removal_failure() {
        let tmp = crate::tempdir::TempDir::new();
        let staged = tmp.path().join("pm.new");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("inside"), "x").unwrap();
        assert!(matches!(clear_staged(&staged), Err(PmError::Engine(_))), "폴더를 지우지 못한 것을 넘겼다");
        assert_eq!(std::fs::read_to_string(staged.join("inside")).unwrap(), "x");
        std::fs::remove_dir_all(&staged).unwrap();

        clear_staged(&staged).unwrap();
        std::fs::write(&staged, "leftover").unwrap();
        clear_staged(&staged).unwrap();
        assert!(std::fs::symlink_metadata(&staged).is_err());

        let elsewhere = tmp.path().join("elsewhere");
        std::fs::write(&elsewhere, "keep").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &staged).unwrap();
        let source = tmp.path().join("source");
        std::fs::write(&source, "new").unwrap();
        assert!(copy_new(&source, &staged).is_err(), "남은 링크를 따라가 덮었다");
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "keep");
        clear_staged(&staged).unwrap();
        assert!(std::fs::symlink_metadata(&staged).is_err());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "keep");
        copy_new(&source, &staged).unwrap();
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "new");
    }

    /// AT-004: 잠금 안 다시 판정 — 계획 때 없던 설치본이 잠금 안에서는 판이 더 높으면 바꾸지 않는다. 남은 확인 전 파일은 치우고 놓는다.
    #[cfg(unix)]
    #[test]
    fn apply_rejudges_inside_the_lock() {
        let tmp = crate::tempdir::TempDir::new();
        let root = tmp.path();
        let install_dir = root.join("home").join(".local").join("bin");
        let running = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let env = lab_env(root, &[install_dir.clone(), PathBuf::from("/bin")]);
        let plan = plan_pc_install(&env, root, &running, None).unwrap();
        assert_eq!(plan.copy, InstallCopy::Absent);
        let newer = format!("echo 'pm v9.0.0 ({})'", "c".repeat(40));
        script(&plan.places.install, &newer);
        let before = std::fs::read(&plan.places.install).unwrap();
        let guard = InterruptGuard::with_flag(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let (out, captured) = Out::capture();
        let installed = apply_pc_install(&plan, &env, root, &running, &out, &guard).unwrap().unwrap();
        assert_eq!(installed.version, "v9.0.0");
        assert_eq!(std::fs::read(&plan.places.install).unwrap(), before);
        assert_eq!(captured.lines(), [(false, format!("  설치본: {} (그대로, 더 새 판 pm v9.0.0 cccccccccccc)", display(&plan.places.install)))]);
        assert!(plan.places.lock.is_file(), "설치 잠금 파일은 남는다");

        // 판이 낮은 설치본과 남은 확인 전 파일 → 이 실행 파일로 바꾼다(시험 실행 파일 바이트, 실행 권한).
        script(&plan.places.install, &format!("echo 'pm v1.0.0 ({})'", "c".repeat(40)));
        std::fs::write(&plan.places.staged, "leftover").unwrap();
        let (out, captured) = Out::capture();
        let installed = apply_pc_install(&plan, &env, root, &running, &out, &guard).unwrap().unwrap();
        assert_eq!(installed, running);
        assert_eq!(std::fs::read(&plan.places.install).unwrap(), std::fs::read(std::env::current_exe().unwrap()).unwrap());
        assert!(!plan.places.staged.exists());
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(std::fs::metadata(&plan.places.install).unwrap().permissions().mode() & 0o111, 0);
        }
        assert_eq!(captured.lines(), [(false, format!("✓ 설치본: {} (pm v2.0.0 aaaaaaaaaaaa)", display(&plan.places.install)))]);
    }
}

//! `pm config manager` 의 순수 규칙 (Python `cli/config_manager.py` 의 자산 이름·자료 자리·PowerShell 글·조기 끝 판정, `manager/deps.py`
//! 의 배포판 계열과 설치 줄, T-1159 설계 4.2·5장).
//!
//! - 대상은 이 `pm` 이 빌드된 OS·아키텍처(`std::env::consts::{OS, ARCH}`)다. 관리자 자산은 Linux x86_64 와 Windows x86_64 둘뿐이다
//!   (macOS 는 내지 않는다, 사용자 결정 2026-12-16). 자산 이름에는 엔진 자산처럼 판이 없다: `pm-manager-<대상 표기>`, Windows 는 `.exe`.
//! - 자료 자리는 Linux `$XDG_DATA_HOME`(절대 경로일 때) 또는 `~/.local/share`, Windows `%LOCALAPPDATA%` 아래 `project_manager/manager`
//!   다. 정하지 못하거나 절대 경로가 아니면 멈춘다(다른 자리로 넘어가지 않는다).
//! - 출력 글은 모두 여기서 만든다(설계 5.4절 M1~M18).

use crate::exit::Exit;
use std::path::PathBuf;
use std::time::Duration;

/// 관리자가 표준 출력 첫 줄로 내는 주소 줄의 머리(관리자 뒤쪽 `server.rs` 의 `address_line` 이 이 상수로 줄을 만든다).
pub const MANAGER_READY_PREFIX: &str = "관리자 주소: ";
/// 판 폴더의 기록 파일 이름.
pub const MANAGER_LOG_NAME: &str = "manager.log";
/// 주소 줄을 기다리는 상한과 확인 간격.
pub const MANAGER_WAIT: Duration = Duration::from_secs(60);
pub const MANAGER_POLL: Duration = Duration::from_millis(100);
/// Windows 에서 WMI 로 관리자를 만드는 PowerShell 의 상한.
pub const WINDOWS_START_LIMIT: Duration = Duration::from_secs(60);
/// `Win32_ProcessStartup.CreateFlags`: CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS | CREATE_SUSPENDED.
pub const WINDOWS_CREATE_FLAGS: u32 = 0x0100_000C;
/// 관리자 자산 이름의 머리.
pub const MANAGER_ASSET_PREFIX: &str = "pm-manager-";
/// 판 폴더에 두는 `pm` 사본 이름(Unix, Windows).
pub const PM_COPY_NAMES: [&str; 2] = ["pm", "pm.exe"];
/// 자료 자리 아래 마디.
const DATA_FOLDER: [&str; 2] = ["project_manager", "manager"];
const POSIX_DATA_FOLDER: [&str; 2] = [".local", "share"];
const WINDOWS_SUFFIX: &str = ".exe";
/// PowerShell 이 작은따옴표 문자열 경계로 읽는 글자 다섯(' 와 유니코드 꼴 넷).
const PS_SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
/// 동적 로더가 공유 라이브러리를 찾지 못했을 때 내는 줄(로케일과 관계없이 영어).
const LOADER_HEAD: &str = "error while loading shared libraries: ";
const LOADER_TAIL: &str = ": cannot open shared object file";
/// 로더가 실행 파일을 띄우지 못하고 끝낼 때의 종료 코드.
const LOADER_EXIT_CODE: i32 = 127;
/// 관리자가 "설치하면 풀리는 부족" 으로 끝낼 때의 종료 코드(엔진도 같은 값으로 끝낸다).
const MANAGER_MISSING_RC: i32 = 3;
/// 배포판 계열마다 런타임 꾸러미 설치 한 줄(묻지 않는 `-y`).
const DEBIAN_INSTALL: &str = "sudo apt install -y libwebkit2gtk-4.1-0";
const FEDORA_INSTALL: &str = "sudo dnf install -y webkit2gtk4.1";
const DEBIAN_IDS: [&str; 2] = ["debian", "ubuntu"];
const FEDORA_IDS: [&str; 1] = ["fedora"];
const KNOWN_FAMILY_HEAD: &str = "아래 한 줄로 설치한 뒤 다시 실행하라:";
const UNKNOWN_FAMILY_HEAD: &str = "이 배포판의 설치 명령을 모른다. WebKitGTK 4.1 런타임 라이브러리(GTK 3, libsoup 3, JavaScriptCore 를 함께 \
     끌어온다)를 이 배포판의 패키지로 설치한 뒤 다시 실행하라. 다른 배포판의 예:";
/// os-release 의 `ID` 가 없을 때의 값(Python `platform._parse_os_release`).
const DEFAULT_OS_RELEASE_ID: &str = "linux";
/// os-release 값 안에서 풀어 읽는 `\` 뒤 글자(Python 과 같은 다섯).
const OS_RELEASE_ESCAPED: [char; 5] = ['\\', '$', '"', '\'', '`'];
/// 관리자를 끊은 뒤 붙이는 줄.
pub const MANAGER_ENDED_LINE: &str = "  띄운 관리자는 끝냈다.";

/// 관리자 자산을 내는 대상.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerTarget {
    LinuxX86_64,
    WindowsX86_64,
}

/// (`std::env::consts::OS`, `ARCH`) → 대상. 자산이 없는 조합이면 None.
pub fn manager_target(os: &str, arch: &str) -> Option<ManagerTarget> {
    match (os, arch) {
        ("linux", "x86_64") => Some(ManagerTarget::LinuxX86_64),
        ("windows", "x86_64") => Some(ManagerTarget::WindowsX86_64),
        _ => None,
    }
}

impl ManagerTarget {
    /// 자산 이름의 대상 표기.
    pub fn token(self) -> &'static str {
        match self {
            ManagerTarget::LinuxX86_64 => "linux-x86_64",
            ManagerTarget::WindowsX86_64 => "windows-x86_64",
        }
    }

    pub fn is_windows(self) -> bool {
        self == ManagerTarget::WindowsX86_64
    }

    /// 판 폴더의 `pm` 사본 이름.
    pub fn pm_copy_name(self) -> &'static str {
        if self.is_windows() {
            PM_COPY_NAMES[1]
        } else {
            PM_COPY_NAMES[0]
        }
    }
}

/// 릴리즈 자산 이름 — `pm-manager-<대상 표기>`, Windows 는 `.exe` 를 붙인다.
pub fn manager_asset_name(target: ManagerTarget) -> String {
    let suffix = if target.is_windows() { WINDOWS_SUFFIX } else { "" };
    format!("{MANAGER_ASSET_PREFIX}{}{suffix}", target.token())
}

/// M2 — 자산이 없는 대상.
pub fn no_target_line(os: &str, arch: &str) -> String {
    format!("[중단] 이 OS·아키텍처({os} {arch})용 관리자 자산은 내지 않는다.")
}

/// 홈 폴더 값(pm-infra 가 `~` 를 풀어 준다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeValue {
    Path(String),
    NoHome,
}

/// 자료 자리를 정하지 못한 까닭.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataRootStop {
    /// Windows `LOCALAPPDATA` 가 없거나 비었다.
    LocalAppDataEmpty,
    /// 정한 자리가 절대 경로가 아니다(`variable` 이 그 값의 출처).
    NotAbsolute { value: String, variable: &'static str },
    /// 홈 폴더를 알 수 없다.
    NoHome,
}

impl DataRootStop {
    /// M3·M4·M5 줄.
    pub fn line(&self) -> String {
        match self {
            DataRootStop::LocalAppDataEmpty => "[중단] LOCALAPPDATA 가 비어 관리자 앱을 둘 자리를 정하지 못했다.".to_string(),
            DataRootStop::NotAbsolute { value, variable } => {
                format!("[중단] 관리자 앱을 둘 자리({value})가 절대 경로가 아니다 ({variable} 를 확인하라).")
            }
            DataRootStop::NoHome => "[중단] 관리자 앱을 둘 자리를 정하지 못했다 (홈 폴더를 알 수 없다).".to_string(),
        }
    }
}

/// 대상 OS 의 절대 경로인가 — POSIX 는 `/` 로 시작, Windows 는 드라이브 글자와 뿌리(`C:\`·`C:/`) 또는 `\\` 로 시작.
fn is_absolute_for(target: ManagerTarget, value: &str) -> bool {
    if !target.is_windows() {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    let drive_root = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    drive_root || value.starts_with("\\\\") || value.starts_with("//")
}

fn joined(base: &str, parts: &[&str]) -> PathBuf {
    parts.iter().fold(PathBuf::from(base), |path, part| path.join(part))
}

/// 자료 자리(`<…>/project_manager/manager`). 값은 그 대상의 환경 변수와 풀린 홈이다.
pub fn manager_data_root(
    target: ManagerTarget,
    xdg_data_home: Option<&str>,
    home: &HomeValue,
    local_app_data: Option<&str>,
) -> Result<PathBuf, DataRootStop> {
    if target.is_windows() {
        let value = local_app_data.filter(|value| !value.is_empty()).ok_or(DataRootStop::LocalAppDataEmpty)?;
        if !is_absolute_for(target, value) {
            return Err(DataRootStop::NotAbsolute { value: value.to_string(), variable: "LOCALAPPDATA" });
        }
        return Ok(joined(value, &DATA_FOLDER));
    }
    if let Some(configured) = xdg_data_home.filter(|value| is_absolute_for(target, value)) {
        return Ok(joined(configured, &DATA_FOLDER));
    }
    let home = match home {
        HomeValue::Path(home) if !home.is_empty() => home,
        _ => return Err(DataRootStop::NoHome),
    };
    if !is_absolute_for(target, home) {
        let shown = joined(home, &POSIX_DATA_FOLDER).join(DATA_FOLDER[0]).join(DATA_FOLDER[1]);
        return Err(DataRootStop::NotAbsolute { value: shown.display().to_string(), variable: "HOME" });
    }
    Ok(joined(home, &POSIX_DATA_FOLDER).join(DATA_FOLDER[0]).join(DATA_FOLDER[1]))
}

/// os-release 에서 쓰는 두 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsRelease {
    pub id: String,
    pub id_like: Vec<String>,
}

/// 한 줄 `이름=값` 또는 따옴표로 묶은 값(Python 정규식 `^([a-zA-Z0-9_]+)=(["']?)(.*)\2$`). 맞지 않으면 None.
fn os_release_pair(line: &str) -> Option<(&str, String)> {
    let (name, rest) = line.split_once('=')?;
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return None;
    }
    let quoted = rest.chars().next().filter(|first| (*first == '"' || *first == '\'') && rest.len() >= 2 && rest.ends_with(*first));
    let raw = match quoted {
        Some(_) => &rest[1..rest.len() - 1],
        None => rest,
    };
    Some((name, unescape_os_release(raw)))
}

fn unescape_os_release(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match chars.peek() {
            Some(next) if ch == '\\' && OS_RELEASE_ESCAPED.contains(next) => {
                out.push(*next);
                chars.next();
            }
            _ => out.push(ch),
        }
    }
    out
}

/// os-release 글 풀기(Python `platform._parse_os_release`). 꼴에 맞지 않는 줄은 버리고 `ID` 가 없으면 `linux` 다.
pub fn parse_os_release(text: &str) -> OsRelease {
    let mut id = DEFAULT_OS_RELEASE_ID.to_string();
    let mut id_like = String::new();
    for line in text.lines() {
        match os_release_pair(line) {
            Some(("ID", value)) => id = value,
            Some(("ID_LIKE", value)) => id_like = value,
            _ => {}
        }
    }
    OsRelease { id, id_like: id_like.split_whitespace().map(str::to_string).collect() }
}

/// 설치 줄을 아는 배포판 계열.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxFamily {
    Debian,
    Fedora,
}

impl LinuxFamily {
    fn install_line(self) -> &'static str {
        match self {
            LinuxFamily::Debian => DEBIAN_INSTALL,
            LinuxFamily::Fedora => FEDORA_INSTALL,
        }
    }
}

/// 배포판 계열 — `ID` 와 `ID_LIKE` 낱말 가운데 하나가 그 계열이면 그 계열(계열 차례 Debian, Fedora). os-release 가 없거나 모르면 None.
pub fn linux_family(release: Option<&OsRelease>) -> Option<LinuxFamily> {
    let release = release?;
    let names: Vec<&str> = std::iter::once(release.id.as_str()).chain(release.id_like.iter().map(String::as_str)).collect();
    let families: [(LinuxFamily, &[&str]); 2] = [(LinuxFamily::Debian, &DEBIAN_IDS), (LinuxFamily::Fedora, &FEDORA_IDS)];
    families.into_iter().find(|(_, ids)| names.iter().any(|name| ids.contains(name))).map(|(family, _)| family)
}

/// 기록에 로더 줄이 있으면 찾지 못한 라이브러리 이름.
pub fn missing_library(log: &str) -> Option<String> {
    log.lines().find_map(|line| {
        let after = &line[line.find(LOADER_HEAD)? + LOADER_HEAD.len()..];
        let name = &after[..after.find(LOADER_TAIL)?];
        (!name.is_empty()).then(|| name.to_string())
    })
}

/// M15 — 라이브러리 없음 안내. 아는 계열은 그 한 줄, 모르는 계열은 두 계열의 예.
pub fn missing_library_lines(library: &str, family: Option<LinuxFamily>) -> Vec<String> {
    let head = |tail: &str| format!("[중단] 관리자 앱에 필요한 라이브러리 {library} 이 이 PC 에 없다. {tail}");
    match family {
        Some(family) => vec![head(KNOWN_FAMILY_HEAD), format!("  {}", family.install_line())],
        None => vec![head(UNKNOWN_FAMILY_HEAD), format!("  {DEBIAN_INSTALL}"), format!("  {FEDORA_INSTALL}")],
    }
}

/// PowerShell 작은따옴표 문자열 — 안의 작은따옴표 꼴 다섯은 두 번 쓴다(그 밖의 글자는 그대로 읽힌다).
pub fn ps_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for ch in text.chars() {
        out.push(ch);
        if PS_SINGLE_QUOTES.contains(&ch) {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// WMI 로 관리자를 작업 개체 밖에서 멈춘 채 만들고 `ReturnValue`·`ProcessId` 를 내는 PowerShell 5.1 스크립트. 명령 줄은
/// `"<관리자 절대 경로>" --log manager.log` 이고 작업 폴더는 판 폴더다.
pub fn windows_start_script(program: &str, folder: &str) -> String {
    let command_line = format!("\"{program}\" --log {MANAGER_LOG_NAME}");
    format!(
        "$ErrorActionPreference = 'Stop'; $s = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property \
         @{{CreateFlags = [uint32]{WINDOWS_CREATE_FLAGS}}}; $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments \
         @{{CommandLine = {}; CurrentDirectory = {}; ProcessStartupInformation = $s}}; $r.ReturnValue; $r.ProcessId",
        ps_literal(&command_line),
        ps_literal(folder)
    )
}

/// PowerShell 결과 판정 — 종료 코드 0 이고 낱말이 정확히 둘이며 첫 낱말이 `0` 일 때만 둘째 낱말이 pid 다. Err 는 사유 글.
pub fn parse_start_output(rc: i32, stdout: &str, stderr: &str) -> Result<u32, String> {
    if rc != 0 {
        let first = stderr.trim().lines().next().unwrap_or_default().trim();
        return Err(format!("PowerShell rc {rc}: {first}"));
    }
    let values: Vec<&str> = stdout.split_whitespace().collect();
    let returned = || format!("Win32_Process.Create 반환값 {}", if values.is_empty() { "없음".to_string() } else { values.join(" ") });
    match values.as_slice() {
        ["0", pid] => pid.parse::<u32>().map_err(|_| returned()),
        _ => Err(returned()),
    }
}

/// 주소 줄 전에 끝난 관리자의 끝.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarlyEnd {
    Code(i32),
    Signal(i32),
}

/// 조기 끝 판정 — 낼 줄과 종료, 또는 라이브러리 없음(os-release 를 읽어 줄을 만든다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndVerdict {
    Lines { lines: Vec<String>, exit: Exit },
    MissingLibrary(String),
}

/// 주소 줄 전에 끝난 관리자 — rc 0 은 M13, rc 3 은 기록 줄 그대로와 3, Linux 의 rc 127 과 로더 줄은 라이브러리 없음, 그 밖은 기록 줄
/// 그대로와 1(기록이 비면 끝을 적은 한 줄).
pub fn judge_early_end(end: EarlyEnd, log: &str, log_path: &str, linux: bool) -> EndVerdict {
    let lines: Vec<String> = log.lines().map(str::to_string).collect();
    let or_default = |how: String| if lines.is_empty() { vec![format!("[중단] 관리자가 {how} 로 끝났다 (기록 {log_path}).")] } else { lines.clone() };
    match end {
        EarlyEnd::Code(0) => {
            EndVerdict::Lines { lines: vec![format!("[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {log_path}).")], exit: Exit::Rejected }
        }
        EarlyEnd::Code(MANAGER_MISSING_RC) => EndVerdict::Lines { lines: or_default(format!("rc {MANAGER_MISSING_RC}")), exit: Exit::Unsuccessful },
        EarlyEnd::Code(LOADER_EXIT_CODE) if linux => match missing_library(log) {
            Some(library) => EndVerdict::MissingLibrary(library),
            None => EndVerdict::Lines { lines: or_default(format!("rc {LOADER_EXIT_CODE}")), exit: Exit::Rejected },
        },
        EarlyEnd::Code(code) => EndVerdict::Lines { lines: or_default(format!("rc {code}")), exit: Exit::Rejected },
        EarlyEnd::Signal(signal) => EndVerdict::Lines { lines: or_default(format!("신호 {signal}")), exit: Exit::Rejected },
    }
}

/// 기록 글에서 처음 나온 주소 줄의 주소.
pub fn ready_address(log: &str) -> Option<String> {
    log.lines().find_map(|line| line.strip_prefix(MANAGER_READY_PREFIX)).map(str::to_string)
}

/// M1.
pub fn launched_line(version: &str, address: &str, log_path: &str) -> String {
    format!("관리자 창을 띄웠다: {version} ({address}, 기록 {log_path})")
}

/// M6 — 그 판의 `SHA256SUMS` 가 없다.
pub fn no_release_line(base: &str, version: &str, sums_url: &str) -> String {
    format!("[중단] {base} 에 {version} 릴리즈가 없다 ({sums_url}).")
}

/// M7 — `SHA256SUMS` 에 이 대상의 자산 줄이 없다. `present` 는 `SHA256SUMS` 의 이름들.
pub fn no_asset_line(version: &str, name: &str, present: &[String]) -> String {
    let mut names = present.to_vec();
    names.sort();
    let shown = if names.is_empty() { "없음".to_string() } else { names.join(", ") };
    format!("[중단] {version} 릴리즈에 이 OS 의 관리자 자산 {name} 이 없다 (있는 것: {shown}).")
}

/// 꼴을 이미 확인한 `SHA256SUMS` 글의 이름들(`<64자>  <자산 이름>` 또는 `<64자> *<자산 이름>`).
pub fn sums_names(text: &str) -> Vec<String> {
    const NAME_COLUMN: usize = 66;
    text.lines().filter_map(|line| line.get(NAME_COLUMN..)).map(str::to_string).collect()
}

/// M8 — 받기 실패 세 줄.
pub fn download_failed_lines(url: &str, reason: &str, name: &str, version_dir: &str) -> Vec<String> {
    vec![
        format!("[중단] 내려받지 못했다: {url} ({reason})"),
        "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.".to_string(),
        format!("  네트워크 없이 쓰려면 다른 PC 에서 {name} 을 받아 {version_dir} 에 두고 같은 명령을 다시 실행하라."),
    ]
}

/// M9 — 자산 주소가 없다(404·없는 파일).
pub fn asset_missing_line(url: &str) -> String {
    format!("[중단] 내려받지 못했다: {url} (404)")
}

/// M10 — sha256 이 `SHA256SUMS` 와 다르다.
pub fn digest_mismatch_lines(name: &str, size: usize, got: &str, expected: &str) -> Vec<String> {
    vec![
        format!("[중단] 받은 파일이 릴리즈 기록과 다르다: {name} ({size}바이트, sha256:{got} / sha256:{expected})"),
        "  같은 명령을 다시 실행하라.".to_string(),
    ]
}

/// curl 실패가 "그 주소에 파일이 없다" 인가 — `file://` 없는 파일(37) 또는 HTTP 404(`--fail` 의 22 와 그 줄).
pub fn is_missing_download(code: i32, stderr: &str) -> bool {
    const CURL_FILE_COULDNT_READ: i32 = 37;
    const CURL_HTTP_RETURNED_ERROR: i32 = 22;
    code == CURL_FILE_COULDNT_READ || (code == CURL_HTTP_RETURNED_ERROR && stderr.contains("error: 404"))
}

/// M11 — POSIX 띄우기 실패.
pub fn launch_failed_line(asset: &str, reason: &str) -> String {
    format!("[중단] 관리자를 띄우지 못했다: {asset} ({reason})")
}

/// M12 — Windows WMI 띄우기 실패 두 줄.
pub fn windows_start_failed_lines(reason: &str, asset: &str) -> Vec<String> {
    vec![
        format!("[중단] 관리자를 하네스 밖에서 띄우지 못했다 ({reason})."),
        format!("  받은 관리자 앱은 그대로 있다: {asset} 을 탐색기나 터미널에서 직접 실행할 수 있다."),
    ]
}

/// M17 — 주소 시간 초과(관리자는 끊었다).
pub fn timed_out_lines(wait: Duration, log_path: &str) -> Vec<String> {
    vec![format!("[중단] {}초 안에 관리자 주소가 나오지 않았다 (기록: {log_path}).", wait.as_secs()), MANAGER_ENDED_LINE.to_string()]
}

/// M18 — Ctrl+C. 관리자를 띄운 뒤면 끊었다는 줄을 붙인다.
pub fn interrupted_lines(manager_ended: bool) -> Vec<String> {
    let mut lines = vec!["[중단] Ctrl+C 로 멈췄다.".to_string()];
    if manager_ended {
        lines.push(MANAGER_ENDED_LINE.to_string());
    }
    lines
}

/// 판 고정에 받는 곳이 없다(개발 판 고정).
pub fn no_release_base_line(name: &str, version_dir: &str) -> String {
    format!(
        "[중단] 판 고정에 받을 곳이 없다(개발 판 고정) — pm-config upstream set <릴리즈 주소> 로 정하거나 다른 PC 에서 {name} 을 받아 {version_dir} 에 둔다"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(parts: &[&str]) -> PathBuf {
        let mut iter = parts.iter();
        let first = PathBuf::from(iter.next().expect("첫 마디"));
        iter.fold(first, |path, part| path.join(part))
    }

    /// Python `test_asset_name_per_platform`·`test_the_three_release_targets_are_named`(바꿔 옮김: 판 없는 이름, macOS 없음),
    /// `test_asset_name_stops_for_platforms_without_an_asset`·`test_an_unknown_target_is_not_given_a_made_up_name`.
    #[test]
    fn targets_and_asset_names() {
        assert_eq!(manager_target("linux", "x86_64"), Some(ManagerTarget::LinuxX86_64));
        assert_eq!(manager_target("windows", "x86_64"), Some(ManagerTarget::WindowsX86_64));
        assert_eq!(manager_asset_name(ManagerTarget::LinuxX86_64), "pm-manager-linux-x86_64");
        assert_eq!(manager_asset_name(ManagerTarget::WindowsX86_64), "pm-manager-windows-x86_64.exe");
        assert_eq!(ManagerTarget::LinuxX86_64.pm_copy_name(), "pm");
        assert_eq!(ManagerTarget::WindowsX86_64.pm_copy_name(), "pm.exe");
        for (os, arch) in [("linux", "aarch64"), ("macos", "aarch64"), ("macos", "x86_64"), ("windows", "aarch64"), ("windows", "x86"), ("freebsd", "x86_64")] {
            assert_eq!(manager_target(os, arch), None, "{os} {arch}");
        }
        assert_eq!(no_target_line("linux", "aarch64"), "[중단] 이 OS·아키텍처(linux aarch64)용 관리자 자산은 내지 않는다.");
    }

    /// Python `test_data_root_per_platform`·`test_data_root_stops_when_localappdata_is_empty` 와 상대·빈 값, 홈 없음(D9).
    #[test]
    fn data_root_per_target_and_its_stops() {
        let linux = ManagerTarget::LinuxX86_64;
        let windows = ManagerTarget::WindowsX86_64;
        let home = HomeValue::Path("/h/u".into());
        assert_eq!(manager_data_root(linux, Some("/x/data"), &home, None), Ok(path(&["/x/data", "project_manager", "manager"])));
        for xdg in [None, Some(""), Some("relative/data")] {
            assert_eq!(manager_data_root(linux, xdg, &home, Some("C:\\L")), Ok(path(&["/h/u", ".local", "share", "project_manager", "manager"])));
        }
        assert_eq!(manager_data_root(linux, None, &HomeValue::NoHome, None), Err(DataRootStop::NoHome));
        assert_eq!(manager_data_root(linux, None, &HomeValue::Path(String::new()), None), Err(DataRootStop::NoHome));
        let relative = manager_data_root(linux, None, &HomeValue::Path("rel".into()), None).unwrap_err();
        let shown = path(&["rel", ".local", "share", "project_manager", "manager"]).display().to_string();
        assert_eq!(relative, DataRootStop::NotAbsolute { value: shown.clone(), variable: "HOME" });
        assert_eq!(relative.line(), format!("[중단] 관리자 앱을 둘 자리({shown})가 절대 경로가 아니다 (HOME 를 확인하라)."));

        assert_eq!(manager_data_root(windows, Some("/x"), &home, Some(r"C:\Users\u\AppData\Local")), Ok(path(&[r"C:\Users\u\AppData\Local", "project_manager", "manager"])));
        assert!(manager_data_root(windows, None, &HomeValue::NoHome, Some("D:/L")).is_ok());
        assert!(manager_data_root(windows, None, &HomeValue::NoHome, Some(r"\\server\share")).is_ok());
        assert_eq!(manager_data_root(windows, None, &home, Some("")), Err(DataRootStop::LocalAppDataEmpty));
        assert_eq!(manager_data_root(windows, None, &home, None), Err(DataRootStop::LocalAppDataEmpty));
        assert_eq!(DataRootStop::LocalAppDataEmpty.line(), "[중단] LOCALAPPDATA 가 비어 관리자 앱을 둘 자리를 정하지 못했다.");
        for bad in ["rel", "C:rel", r"\rooted"] {
            assert_eq!(
                manager_data_root(windows, None, &home, Some(bad)),
                Err(DataRootStop::NotAbsolute { value: bad.into(), variable: "LOCALAPPDATA" }),
                "{bad}"
            );
        }
        // `%이름%` 꼴은 그대로 쓴다(Python 은 멈췄다, D8).
        assert!(manager_data_root(windows, None, &home, Some(r"C:\%TEMP%\x")).is_ok());
        assert_eq!(DataRootStop::NoHome.line(), "[중단] 관리자 앱을 둘 자리를 정하지 못했다 (홈 폴더를 알 수 없다).");
    }

    /// Python `test_the_distribution_family_comes_from_id_and_id_like` 와 os-release 풀기(따옴표, 풀어 읽기, 꼴 아닌 줄, ID 기본값).
    #[test]
    fn os_release_and_family() {
        let release = parse_os_release("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n");
        assert_eq!(release, OsRelease { id: "ubuntu".into(), id_like: vec!["debian".into()] });
        assert_eq!(linux_family(Some(&release)), Some(LinuxFamily::Debian));
        let mint = parse_os_release("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n");
        assert_eq!(mint.id_like, ["ubuntu", "debian"]);
        assert_eq!(linux_family(Some(&mint)), Some(LinuxFamily::Debian));
        assert_eq!(linux_family(Some(&parse_os_release("ID='rocky'\nID_LIKE='rhel centos fedora'\n"))), Some(LinuxFamily::Fedora));
        assert_eq!(linux_family(Some(&parse_os_release("ID=fedora\n"))), Some(LinuxFamily::Fedora));
        assert_eq!(linux_family(Some(&parse_os_release("ID=arch\n"))), None);
        assert_eq!(linux_family(Some(&parse_os_release("ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\"\n"))), None);
        assert_eq!(linux_family(None), None);
        // ID 가 없으면 linux, 꼴 아닌 줄은 버린다. 닫히지 않은 따옴표는 따옴표째 값이다. `\` 뒤 다섯 글자는 풀어 읽는다.
        assert_eq!(parse_os_release("# 설명\nID LIKE=x\n=y\n").id, "linux");
        assert_eq!(parse_os_release("ID=\"abc\n").id, "\"abc");
        assert_eq!(parse_os_release("ID=\"\n").id, "\"");
        assert_eq!(parse_os_release("ID=\"a\\\"b\\$c\\\\d\\x\"\n").id, "a\"b$c\\d\\x");
        assert_eq!(parse_os_release("ID=a\nID=b\n").id, "b");
        assert_eq!(parse_os_release("\u{fffd}=1\nID=\u{fffd}\n").id, "\u{fffd}");
    }

    /// Python `test_a_known_family_gets_one_install_line_that_does_not_ask`·`test_an_unknown_family_gets_what_is_needed_and_both_lines_as_examples`
    /// (바꿔 옮김: 꾸러미는 WebKitGTK 4.1 런타임).
    #[test]
    fn missing_library_lines_per_family() {
        let library = "libwebkit2gtk-4.1.so.0";
        assert_eq!(
            missing_library_lines(library, Some(LinuxFamily::Debian)),
            [
                "[중단] 관리자 앱에 필요한 라이브러리 libwebkit2gtk-4.1.so.0 이 이 PC 에 없다. 아래 한 줄로 설치한 뒤 다시 실행하라:",
                "  sudo apt install -y libwebkit2gtk-4.1-0",
            ]
        );
        assert_eq!(missing_library_lines(library, Some(LinuxFamily::Fedora))[1], "  sudo dnf install -y webkit2gtk4.1");
        let unknown = missing_library_lines(library, None);
        assert_eq!(unknown.len(), 3);
        assert!(unknown[0].ends_with("WebKitGTK 4.1 런타임 라이브러리(GTK 3, libsoup 3, JavaScriptCore 를 함께 끌어온다)를 이 배포판의 패키지로 설치한 뒤 다시 실행하라. 다른 배포판의 예:"), "{}", unknown[0]);
        assert_eq!(unknown[1..], ["  sudo apt install -y libwebkit2gtk-4.1-0", "  sudo dnf install -y webkit2gtk4.1"]);
        for lines in [missing_library_lines(library, Some(LinuxFamily::Debian)), unknown] {
            assert!(lines[1..].iter().all(|line| line.contains(" -y ")), "{lines:?}");
        }
    }

    /// 로더 줄(실측: rc 127, 영어 글)이 있을 때만 라이브러리 이름이다.
    #[test]
    fn loader_line_names_the_library() {
        let log = "/d/pm-manager-linux-x86_64: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open shared object file: No such file or directory\n";
        assert_eq!(missing_library(log), Some("libwebkit2gtk-4.1.so.0".into()));
        assert_eq!(missing_library("다른 줄\n"), None);
        assert_eq!(missing_library("error while loading shared libraries: : cannot open shared object file"), None);
        assert_eq!(missing_library("error while loading shared libraries: libx.so"), None);
        assert_eq!(missing_library(""), None);
    }

    /// Python `test_powershell_reads_a_folder_with_every_single_quote_form_as_one_string`.
    #[test]
    fn powershell_literal_doubles_every_single_quote_form() {
        assert_eq!(ps_literal("a'b"), "'a''b'");
        for quote in PS_SINGLE_QUOTES {
            let text = format!("x{quote}y");
            assert_eq!(ps_literal(&text), format!("'x{quote}{quote}y'"));
        }
        assert_eq!(ps_literal("C:\\it's \u{2018}q\u{2019} \u{201a}\u{201b} \"d\" $x %U% & ^!"), "'C:\\it''s \u{2018}\u{2018}q\u{2019}\u{2019} \u{201a}\u{201a}\u{201b}\u{201b} \"d\" $x %U% & ^!'");
        assert_eq!(ps_literal(""), "''");
    }

    /// Python `test_windows_start_script_keeps_user_paths_out_of_the_command_line`(바꿔 옮김: 명령 줄은 큰따옴표 안의 절대 경로와
    /// `--log manager.log` 뿐이고 폴더 이름 다섯이 한 문자열로 들어간다).
    #[test]
    fn windows_start_script_carries_the_program_and_folder_as_literals() {
        for folder in [r"C:\a b&c %USERNAME% 한글", r"C:\it's", "C:\\q\u{2019}s [x] (1)", r"C:\100% & ^!", r"C:\plain"] {
            let program = format!(r"{folder}\pm-manager-windows-x86_64.exe");
            let script = windows_start_script(&program, folder);
            let command_line = format!("\"{program}\" --log manager.log");
            assert!(script.contains(&format!("CommandLine = {};", ps_literal(&command_line))), "{script}");
            assert!(script.contains(&format!("CurrentDirectory = {};", ps_literal(folder))), "{script}");
            assert!(script.starts_with("$ErrorActionPreference = 'Stop'; "), "{script}");
            assert!(script.contains("@{CreateFlags = [uint32]16777228}"), "{script}");
            assert!(script.ends_with("ProcessStartupInformation = $s}; $r.ReturnValue; $r.ProcessId"), "{script}");
            assert!(!script.contains("cmd") && !script.contains("python"), "{script}");
        }
    }

    /// PowerShell 결과: 낱말 둘·첫 낱말 0 만 pid, 그 밖은 사유 글.
    #[test]
    fn start_output_is_two_words_led_by_zero() {
        assert_eq!(parse_start_output(0, "0\r\n4242\r\n", ""), Ok(4242));
        assert_eq!(parse_start_output(0, "8\r\n", ""), Err("Win32_Process.Create 반환값 8".into()));
        assert_eq!(parse_start_output(0, "", ""), Err("Win32_Process.Create 반환값 없음".into()));
        assert_eq!(parse_start_output(0, "0 1 2", ""), Err("Win32_Process.Create 반환값 0 1 2".into()));
        assert_eq!(parse_start_output(0, "0 x", ""), Err("Win32_Process.Create 반환값 0 x".into()));
        assert_eq!(parse_start_output(1, "0 4242", "\n  WMI 실패 \nat line 1\n"), Err("PowerShell rc 1: WMI 실패".into()));
        assert_eq!(parse_start_output(5, "", ""), Err("PowerShell rc 5: ".into()));
    }

    /// 조기 끝 판정(rc 0·3·127 Linux·127 그 밖 OS·5·신호, 빈 기록).
    #[test]
    fn early_end_verdicts() {
        let log_path = "/d/manager.log";
        assert_eq!(
            judge_early_end(EarlyEnd::Code(0), "아무 말\n", log_path, true),
            EndVerdict::Lines { lines: vec!["[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 /d/manager.log).".into()], exit: Exit::Rejected }
        );
        let two = "[중단] 창을 열 웹뷰가 없다 (가짜).\n  sudo apt install -y 가짜-꾸러미\n";
        assert_eq!(
            judge_early_end(EarlyEnd::Code(3), two, log_path, true),
            EndVerdict::Lines { lines: two.lines().map(String::from).collect(), exit: Exit::Unsuccessful }
        );
        assert_eq!(
            judge_early_end(EarlyEnd::Code(3), "", log_path, false),
            EndVerdict::Lines { lines: vec!["[중단] 관리자가 rc 3 로 끝났다 (기록 /d/manager.log).".into()], exit: Exit::Unsuccessful }
        );
        let loader = "x: error while loading shared libraries: libgtk-3.so.0: cannot open shared object file: No such file or directory\n";
        assert_eq!(judge_early_end(EarlyEnd::Code(127), loader, log_path, true), EndVerdict::MissingLibrary("libgtk-3.so.0".into()));
        assert_eq!(
            judge_early_end(EarlyEnd::Code(127), loader, log_path, false),
            EndVerdict::Lines { lines: vec![loader.trim_end().into()], exit: Exit::Rejected }
        );
        assert_eq!(
            judge_early_end(EarlyEnd::Code(127), "", log_path, true),
            EndVerdict::Lines { lines: vec!["[중단] 관리자가 rc 127 로 끝났다 (기록 /d/manager.log).".into()], exit: Exit::Rejected }
        );
        assert_eq!(
            judge_early_end(EarlyEnd::Code(5), "", log_path, true),
            EndVerdict::Lines { lines: vec!["[중단] 관리자가 rc 5 로 끝났다 (기록 /d/manager.log).".into()], exit: Exit::Rejected }
        );
        assert_eq!(
            judge_early_end(EarlyEnd::Signal(9), "", log_path, true),
            EndVerdict::Lines { lines: vec!["[중단] 관리자가 신호 9 로 끝났다 (기록 /d/manager.log).".into()], exit: Exit::Rejected }
        );
        assert_eq!(judge_early_end(EarlyEnd::Code(1), "a\nb\n", log_path, true), EndVerdict::Lines { lines: vec!["a".into(), "b".into()], exit: Exit::Rejected });
    }

    /// Python 실측 글(설계 5.6절 `py_*.txt`)과 같은 줄의 바이트(M1·M3·M9·M13·M14 머리·M17 첫 줄), 주소 줄 읽기, `SHA256SUMS` 이름.
    #[test]
    fn lines_match_the_python_measurements() {
        assert_eq!(
            launched_line("v1.10.0", "http://127.0.0.1:9/fake", "/r/v1.10.0/manager.log"),
            "관리자 창을 띄웠다: v1.10.0 (http://127.0.0.1:9/fake, 기록 /r/v1.10.0/manager.log)"
        );
        assert_eq!(asset_missing_line("file:///r/x"), "[중단] 내려받지 못했다: file:///r/x (404)");
        assert_eq!(timed_out_lines(Duration::from_secs(2), "/r/manager.log")[0], "[중단] 2초 안에 관리자 주소가 나오지 않았다 (기록: /r/manager.log).");
        assert_eq!(timed_out_lines(MANAGER_WAIT, "/l")[1], "  띄운 관리자는 끝냈다.");
        assert_eq!(interrupted_lines(false), ["[중단] Ctrl+C 로 멈췄다."]);
        assert_eq!(interrupted_lines(true), ["[중단] Ctrl+C 로 멈췄다.", "  띄운 관리자는 끝냈다."]);
        assert_eq!(digest_mismatch_lines("a", 236, "39", "2a")[0], "[중단] 받은 파일이 릴리즈 기록과 다르다: a (236바이트, sha256:39 / sha256:2a)");
        assert_eq!(digest_mismatch_lines("a", 1, "x", "y")[1], "  같은 명령을 다시 실행하라.");
        assert_eq!(
            no_asset_line("v1.10.0", "pm-manager-linux-x86_64", &["pm-x".into(), "pm-manager-windows-x86_64.exe".into()]),
            "[중단] v1.10.0 릴리즈에 이 OS 의 관리자 자산 pm-manager-linux-x86_64 이 없다 (있는 것: pm-manager-windows-x86_64.exe, pm-x)."
        );
        assert_eq!(no_asset_line("v1", "n", &[]), "[중단] v1 릴리즈에 이 OS 의 관리자 자산 n 이 없다 (있는 것: 없음).");
        let lines = download_failed_lines("file:///r/SHA256SUMS", "curl 종료 코드 7: 연결 실패", "pm-manager-linux-x86_64", "/d/v1");
        assert_eq!(lines[0], "[중단] 내려받지 못했다: file:///r/SHA256SUMS (curl 종료 코드 7: 연결 실패)");
        assert_eq!(lines[1], "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.");
        assert_eq!(lines[2], "  네트워크 없이 쓰려면 다른 PC 에서 pm-manager-linux-x86_64 을 받아 /d/v1 에 두고 같은 명령을 다시 실행하라.");
        assert_eq!(ready_address("x\n관리자 주소: http://127.0.0.1:5/\n관리자 주소: b\n"), Some("http://127.0.0.1:5/".into()));
        assert_eq!(ready_address(" 관리자 주소: a\n"), None);
        let sum = "a".repeat(64);
        assert_eq!(sums_names(&format!("{sum}  pm-a\r\n{sum} *pm-b\n")), ["pm-a", "pm-b"]);
        assert!(is_missing_download(37, "curl: (37) Couldn't open file"));
        assert!(is_missing_download(22, "curl: (22) The requested URL returned error: 404"));
        assert!(!is_missing_download(22, "curl: (22) The requested URL returned error: 500"));
        assert!(!is_missing_download(7, "curl: (7) Failed to connect"));
        assert_eq!(windows_start_failed_lines("x", "C:\\a.exe")[1], "  받은 관리자 앱은 그대로 있다: C:\\a.exe 을 탐색기나 터미널에서 직접 실행할 수 있다.");
        assert_eq!(launch_failed_line("/a", "Permission denied (os error 13)"), "[중단] 관리자를 띄우지 못했다: /a (Permission denied (os error 13))");
        assert_eq!(MANAGER_READY_PREFIX, "관리자 주소: ");
    }
}

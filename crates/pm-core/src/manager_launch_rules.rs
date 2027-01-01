//! `pm desktop` 의 순수 규칙 — 자산 이름, 데스크톱 앱 판 확인 판정, PowerShell 글, 조기 끝 판정, 배포판 계열과 설치 줄 (T-1159 설계
//! 4.2·5장, T-1182 설계 S3·S4절).
//!
//! - 대상은 이 `pm` 이 빌드된 OS·아키텍처(`std::env::consts::{OS, ARCH}`)다. 데스크톱 앱 자산은 Linux x86_64 와 Windows x86_64 둘뿐이다
//!   (macOS 는 내지 않는다, 사용자 결정 2026-12-16). 자산 이름에는 판이 없다: `pm-desktop-<대상 표기>`, Windows 는 `.exe`.
//! - 데스크톱 앱은 이 pm 의 폴더의 `pm-desktop` 이고, 데스크톱 자료(웹뷰 자료, 기록)는 PC 자료 자리 아래 `desktop` 이다.
//! - 출력 글은 모두 여기서 만든다(설계 5.4절 M1~M18, T-1182 K1~K16·G1).

use crate::engine_pin::{parse_desktop_line, EngineIdentity};
use crate::exit::Exit;
use std::time::Duration;

/// 관리자가 표준 출력 첫 줄로 내는 주소 줄의 머리(관리자 뒤쪽 `server.rs` 의 `address_line` 이 이 상수로 줄을 만든다).
pub const MANAGER_READY_PREFIX: &str = "관리자 주소: ";
/// 데스크톱 자료 폴더의 기록 파일 이름.
pub const MANAGER_LOG_NAME: &str = "desktop.log";
/// PC 자료 자리 아래 데스크톱 자료 폴더.
pub const DESKTOP_FOLDER: &str = "desktop";
/// 데스크톱 자료 폴더 아래 웹뷰 자료 폴더(데스크톱 앱과 개발 도구의 창 확인이 함께 쓴다).
pub const WEBVIEW_FOLDER_NAME: &str = "webview";
/// Windows 교체가 옛 데스크톱 앱을 옮겨 두는 이름의 머리(`pm-desktop.old-<pid>-<난수>.exe`).
pub const DESKTOP_OLD_PREFIX: &str = "pm-desktop.old-";
/// 주소 줄을 기다리는 상한과 확인 간격.
pub const MANAGER_WAIT: Duration = Duration::from_secs(60);
pub const MANAGER_POLL: Duration = Duration::from_millis(100);
/// Windows 에서 WMI 로 관리자를 만드는 PowerShell 의 상한.
pub const WINDOWS_START_LIMIT: Duration = Duration::from_secs(60);
/// `Win32_ProcessStartup.CreateFlags`: CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS | CREATE_SUSPENDED. 창을 여는 관리자의 것이다.
const WINDOWS_WINDOWED_FLAGS: u32 = 0x0100_000C;
/// CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_CONSOLE | CREATE_SUSPENDED. 콘솔이 없는 프로세스가 콘솔 프로그램을 띄우면 창이 새로 뜨므로, 뒤에서
/// 도는 `pm` 에는 콘솔을 주고 숨긴다.
const WINDOWS_HIDDEN_CONSOLE_FLAGS: u32 = 0x0100_0014;

/// 작업 개체 밖에 띄우는 프로그램.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutsideProgram {
    /// 자기 창이 있는 프로그램. 환경은 WMI 가 정한 사용자의 것이다.
    Windowed,
    /// 뒤에서 도는 콘솔 프로그램. 환경은 PowerShell 이 받은 것 전부다. 값을 스크립트에 적지 않는다: 명령 줄은 다른 프로세스와 PC 의 기록에
    /// 보이고 32,767자를 넘지 못한다.
    HiddenConsole,
}
/// 데스크톱 앱 자산 이름의 머리.
pub const MANAGER_ASSET_PREFIX: &str = "pm-desktop-";
const WINDOWS_SUFFIX: &str = ".exe";
/// PowerShell 이 작은따옴표 문자열 경계로 읽는 글자 다섯(' 와 유니코드 꼴 넷).
const PS_SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
/// 동적 로더가 공유 라이브러리를 찾지 못했을 때 내는 줄(로케일과 관계없이 영어).
const LOADER_HEAD: &str = "error while loading shared libraries: ";
const LOADER_TAIL: &str = ": cannot open shared object file";
/// 로더가 실행 파일을 띄우지 못하고 끝낼 때의 종료 코드(데스크톱 앱 판 확인에서 본다).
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
/// 멈춘 까닭 뒤에 붙이는 할 일.
pub const TELL_RELEASER: &str = "  그 릴리즈를 낸 사람에게 이 줄을 알린다.";
pub const WAIT_FOR_RELEASE: &str = "  다른 판의 파일을 받지 않는다. 그 판의 릴리즈가 다 올라온 뒤 다시 부른다.";
pub const SEE_LOG: &str = "  기록을 본다. 화면이 없다는 줄이면 화면이 있는 세션의 터미널에서, 샌드박스가 막았으면 사용자의 터미널에서 `pm desktop` 을 부른다.";
const INSTALL_THEN_AGAIN: &str = "  설치한 뒤 다시 부른다.";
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
}

/// 릴리즈 자산 이름 — `pm-desktop-<대상 표기>`, Windows 는 `.exe` 를 붙인다.
pub fn manager_asset_name(target: ManagerTarget) -> String {
    let suffix = if target.is_windows() { WINDOWS_SUFFIX } else { "" };
    format!("{MANAGER_ASSET_PREFIX}{}{suffix}", target.token())
}

/// M2 — 자산이 없는 대상.
pub fn no_target_line(os: &str, arch: &str) -> String {
    format!("[중단] 이 OS·아키텍처({os} {arch})용 관리자 자산은 내지 않는다.\n  이 PC 에서는 쓸 수 없다. Linux x86_64 나 Windows x86_64 PC 에서 부른다.")
}

/// 관리자 앱 자리의 쓰임 글(`PlaceStop::line`, M3~M5).
pub const MANAGER_PLACE_PURPOSE: &str = "관리자 앱을 둘";

/// 이 pm 폴더의 `pm-desktop` 을 `--version` 으로 띄운 판정(T-1182 S3절).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopCopy {
    /// 판과 커밋이 이 pm 과 같다.
    Same,
    /// 데스크톱 앱 정체 줄을 냈고 판이나 커밋이 다르다.
    Other(EngineIdentity),
    /// Linux 로더가 라이브러리를 찾지 못했다(라이브러리 이름).
    MissingLibrary(String),
    /// 데스크톱 앱 정체 줄을 내지 않는다(까닭).
    NotDesktop(String),
}

/// 데스크톱 앱 판 확인 판정 — 종료 0 과 데스크톱 정체 줄이면 같음·다른 빌드, Linux 의 종료 127 과 로더 줄이면 라이브러리 부족, 그 밖의
/// 0 아닌 종료는 "종료 코드 n", 종료 0 이지만 정체 줄이 아니면 "정체 줄이 아니다: <첫 줄>".
pub fn judge_version_run(code: i32, stdout: &str, stderr: &str, running: &EngineIdentity, linux: bool) -> DesktopCopy {
    if code == 0 {
        return match parse_desktop_line(stdout) {
            Some(identity) if identity == *running => DesktopCopy::Same,
            Some(identity) => DesktopCopy::Other(identity),
            None => DesktopCopy::NotDesktop(format!("정체 줄이 아니다: {}", stdout.lines().next().unwrap_or_default())),
        };
    }
    if linux && code == LOADER_EXIT_CODE {
        if let Some(library) = missing_library(stderr) {
            return DesktopCopy::MissingLibrary(library);
        }
    }
    DesktopCopy::NotDesktop(format!("종료 코드 {code}"))
}

/// K4 — 이 pm 폴더의 `pm-desktop` 이 데스크톱 앱 정체 줄을 내지 않는다.
pub fn not_desktop_line(path: &str, reason: &str) -> String {
    format!("[중단] {path} 이 데스크톱 앱 정체 줄을 내지 않는다 ({reason}). 그 파일을 옮긴 뒤 다시 실행한다.")
}

/// G1 — 개발 빌드 안내(받을 릴리즈가 없거나 받은 파일이 다른 빌드일 때의 둘째 줄).
pub fn build_hint_line(desktop_path: &str) -> String {
    format!("  개발 빌드의 pm 이면 같은 checkout 에서 데스크톱 앱을 빌드해 {desktop_path} 로 두고 다시 실행한다 (manager-rs/README.md 의 관리자 창 절).")
}

/// K11 첫 줄 — 받은 데스크톱 앱이 이 pm 과 다른 빌드다.
pub fn other_build_line(got: &EngineIdentity, running: &EngineIdentity) -> String {
    format!("[중단] 받은 데스크톱 앱이 이 pm 과 다른 빌드다 (받은 것: pm-desktop {}, 이 pm: pm {}).", got.short(), running.short())
}

/// K12 — 받은 데스크톱 앱의 정체 줄을 읽지 못했다.
pub fn unreadable_download_line(name: &str, reason: &str) -> String {
    format!("[중단] 받은 데스크톱 앱의 정체 줄을 읽지 못했다: {name} ({reason}).\n{TELL_RELEASER}")
}

/// K13 — 교체 실패(자리 그대로).
pub fn replace_kept_line(reason: &str) -> String {
    format!("[중단] 데스크톱 앱을 바꾸지 못했다: {reason}\n  열려 있는 관리자 창을 닫고 다시 부른다.")
}

/// K13 — 교체 실패(되돌리기도 실패, Windows): 데스크톱 앱 자리가 비었고 옛 파일은 옆 이름에 있다.
pub fn replace_broken_line(error: &str, restore: &str, aside: &str) -> String {
    format!(
        "[중단] 데스크톱 앱을 바꾸지 못했고 옛 파일을 되돌리지도 못했다: {error} / 되돌리기: {restore}. 옛 파일은 {aside} 에 있다. 같은 명령을 다시 실행하면 새로 받는다."
    )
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

/// M15 — 라이브러리 없음 안내. 아는 계열은 그 한 줄, 모르는 계열은 두 계열의 예와 찾을 이름, 이 PC 의 배포판.
pub fn missing_library_lines(library: &str, release: Option<&OsRelease>) -> Vec<String> {
    let head = |tail: &str| format!("[중단] 관리자 앱에 필요한 라이브러리 {library} 이 이 PC 에 없다. {tail}");
    match linux_family(release) {
        Some(family) => vec![head(KNOWN_FAMILY_HEAD), format!("  {}", family.install_line())],
        None => {
            let here = release.map_or("읽지 못함".to_string(), |release| format!("ID={}, ID_LIKE={}", release.id, release.id_like.join(" ")));
            vec![
                head(UNKNOWN_FAMILY_HEAD),
                format!("  {DEBIAN_INSTALL}"),
                format!("  {FEDORA_INSTALL}"),
                format!("  찾을 이름: libwebkit2gtk-4.1-0 (Debian 계열), webkit2gtk4.1 (Fedora 계열). 이 PC 의 /etc/os-release: {here}"),
            ]
        }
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

/// 관리자의 명령 줄 — `"<데스크톱 앱 절대 경로>" --log desktop.log`.
pub fn manager_command_line(program: &str) -> String {
    format!("\"{program}\" --log {MANAGER_LOG_NAME}")
}

/// WMI 로 프로세스를 작업 개체 밖에서 멈춘 채 만들고 `ReturnValue`·`ProcessId` 를 내는 PowerShell 5.1 스크립트.
pub fn windows_start_script(command_line: &str, folder: &str, program: OutsideProgram) -> String {
    let startup = match program {
        OutsideProgram::Windowed => format!("$s.CreateFlags = [uint32]{WINDOWS_WINDOWED_FLAGS}"),
        OutsideProgram::HiddenConsole => format!(
            "$s.CreateFlags = [uint32]{WINDOWS_HIDDEN_CONSOLE_FLAGS}; $s.ShowWindow = [uint16]0; $s.EnvironmentVariables = \
             [string[]]@([Environment]::GetEnvironmentVariables().GetEnumerator() | ForEach-Object {{ $_.Key + '=' + $_.Value }})"
        ),
    };
    // 모듈에 든 명령(`New-CimInstance`, `Get-ChildItem`)을 쓰지 않는다. 큰 모듈이 깔린 PC 에서는 그 명령을 찾느라 1분을 넘긴다.
    format!(
        "$ErrorActionPreference = 'Stop'; $s = ([wmiclass]'Win32_ProcessStartup').CreateInstance(); {startup}; \
         $r = ([wmiclass]'Win32_Process').Create({}, {}, $s); $r.ReturnValue; $r.ProcessId",
        ps_literal(command_line),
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

/// 조기 끝 판정 — 낼 줄과 종료.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndVerdict {
    pub lines: Vec<String>,
    pub exit: Exit,
}

/// 주소 줄 전에 끝난 관리자 — rc 0 은 M13, rc 3 은 기록 줄 그대로와 3, 그 밖은 기록 줄 그대로와 1(기록이 비면 끝을 적은 한 줄).
/// 라이브러리 부족은 띄우기 전 판 확인(`judge_version_run`)이 가른다.
pub fn judge_early_end(end: EarlyEnd, log: &str, log_path: &str) -> EndVerdict {
    let lines: Vec<String> = log.lines().map(str::to_string).collect();
    let shown = |how: String, then: &str| {
        let mut lines = if lines.is_empty() { vec![format!("[중단] 관리자가 {how} 로 끝났다 (기록 {log_path}).")] } else { lines.clone() };
        lines.push(then.to_string());
        lines
    };
    match end {
        EarlyEnd::Code(0) => {
            EndVerdict { lines: vec![format!("[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {log_path})."), SEE_LOG.to_string()], exit: Exit::Rejected }
        }
        EarlyEnd::Code(MANAGER_MISSING_RC) => EndVerdict { lines: shown(format!("rc {MANAGER_MISSING_RC}"), INSTALL_THEN_AGAIN), exit: Exit::Unsuccessful },
        EarlyEnd::Code(code) => EndVerdict { lines: shown(format!("rc {code}"), SEE_LOG), exit: Exit::Rejected },
        EarlyEnd::Signal(signal) => EndVerdict { lines: shown(format!("신호 {signal}"), SEE_LOG), exit: Exit::Rejected },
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
    format!("[중단] {version} 릴리즈에 이 OS 의 관리자 자산 {name} 이 없다 (있는 것: {shown}).\n{WAIT_FOR_RELEASE}")
}

/// 꼴을 이미 확인한 `SHA256SUMS` 글의 이름들(`<64자>  <자산 이름>` 또는 `<64자> *<자산 이름>`).
pub fn sums_names(text: &str) -> Vec<String> {
    const NAME_COLUMN: usize = 66;
    text.lines().filter_map(|line| line.get(NAME_COLUMN..)).map(str::to_string).collect()
}

/// M8 — 받기 실패 세 줄(셋째 줄은 손으로 둘 데스크톱 앱 자리).
pub fn download_failed_lines(url: &str, reason: &str, name: &str, desktop_path: &str) -> Vec<String> {
    vec![
        format!("[중단] 내려받지 못했다: {url} ({reason})"),
        "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.".to_string(),
        format!("  네트워크 없이 쓰려면 다른 PC 에서 {name} 을 받아 {desktop_path} 로 두고 같은 명령을 다시 실행하라."),
    ]
}

/// M9 — 자산 주소가 없다(404·없는 파일).
pub fn asset_missing_line(url: &str) -> String {
    format!("[중단] 내려받지 못했다: {url} (404)\n{WAIT_FOR_RELEASE}")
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
    format!("[중단] 관리자를 띄우지 못했다: {asset} ({reason})\n{SEE_LOG}")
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
    vec![format!("[중단] {}초 안에 관리자 주소가 나오지 않았다 (기록: {log_path}).", wait.as_secs()), MANAGER_ENDED_LINE.to_string(), SEE_LOG.to_string()]
}

/// M18 — Ctrl+C. 관리자를 띄운 뒤면 끊었다는 줄을 붙인다.
pub fn interrupted_lines(manager_ended: bool) -> Vec<String> {
    let mut lines = vec!["[중단] Ctrl+C 로 멈췄다.".to_string()];
    if manager_ended {
        lines.push(MANAGER_ENDED_LINE.to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Python `test_asset_name_per_platform`·`test_the_three_release_targets_are_named`(바꿔 옮김: 판 없는 이름, macOS 없음),
    /// `test_asset_name_stops_for_platforms_without_an_asset`·`test_an_unknown_target_is_not_given_a_made_up_name`.
    #[test]
    fn targets_and_asset_names() {
        assert_eq!(manager_target("linux", "x86_64"), Some(ManagerTarget::LinuxX86_64));
        assert_eq!(manager_target("windows", "x86_64"), Some(ManagerTarget::WindowsX86_64));
        assert_eq!(manager_asset_name(ManagerTarget::LinuxX86_64), "pm-desktop-linux-x86_64");
        assert_eq!(manager_asset_name(ManagerTarget::WindowsX86_64), "pm-desktop-windows-x86_64.exe");
        assert_eq!((MANAGER_LOG_NAME, DESKTOP_FOLDER, WEBVIEW_FOLDER_NAME, DESKTOP_OLD_PREFIX), ("desktop.log", "desktop", "webview", "pm-desktop.old-"));
        for (os, arch) in [("linux", "aarch64"), ("macos", "aarch64"), ("macos", "x86_64"), ("windows", "aarch64"), ("windows", "x86"), ("freebsd", "x86_64")] {
            assert_eq!(manager_target(os, arch), None, "{os} {arch}");
        }
        assert_eq!(no_target_line("linux", "aarch64"), "[중단] 이 OS·아키텍처(linux aarch64)용 관리자 자산은 내지 않는다.\n  이 PC 에서는 쓸 수 없다. Linux x86_64 나 Windows x86_64 PC 에서 부른다.");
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
        let debian = parse_os_release("ID=ubuntu\nID_LIKE=debian\n");
        let library = "libwebkit2gtk-4.1.so.0";
        assert_eq!(
            missing_library_lines(library, Some(&debian)),
            [
                "[중단] 관리자 앱에 필요한 라이브러리 libwebkit2gtk-4.1.so.0 이 이 PC 에 없다. 아래 한 줄로 설치한 뒤 다시 실행하라:",
                "  sudo apt install -y libwebkit2gtk-4.1-0",
            ]
        );
        assert_eq!(missing_library_lines(library, Some(&parse_os_release("ID=fedora\n")))[1], "  sudo dnf install -y webkit2gtk4.1");
        let unknown = missing_library_lines(library, Some(&parse_os_release("ID=arch\nID_LIKE=\"x y\"\n")));
        assert_eq!(unknown.len(), 4);
        assert!(unknown[3].contains("libwebkit2gtk-4.1-0 (Debian 계열), webkit2gtk4.1 (Fedora 계열)") && unknown[3].ends_with("ID=arch, ID_LIKE=x y"), "{}", unknown[3]);
        assert!(missing_library_lines(library, None)[3].ends_with("읽지 못함"));
        assert!(unknown[0].ends_with("WebKitGTK 4.1 런타임 라이브러리(GTK 3, libsoup 3, JavaScriptCore 를 함께 끌어온다)를 이 배포판의 패키지로 설치한 뒤 다시 실행하라. 다른 배포판의 예:"), "{}", unknown[0]);
        assert_eq!(unknown[1..3], ["  sudo apt install -y libwebkit2gtk-4.1-0", "  sudo dnf install -y webkit2gtk4.1"]);
        assert_eq!(missing_library_lines(library, Some(&debian)).len(), 2, "할 일이 있는 글에 줄이 더 붙지 않는다");
    }

    /// 로더 줄(실측: rc 127, 영어 글)이 있을 때만 라이브러리 이름이다.
    #[test]
    fn loader_line_names_the_library() {
        let log = "/d/pm-desktop: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open shared object file: No such file or directory\n";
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
    /// `--log desktop.log` 뿐이고 폴더 이름 다섯이 한 문자열로 들어간다).
    #[test]
    fn windows_start_script_carries_the_program_and_folder_as_literals() {
        for folder in [r"C:\a b&c %USERNAME% 한글", r"C:\it's", "C:\\q\u{2019}s [x] (1)", r"C:\100% & ^!", r"C:\plain"] {
            let program = format!(r"{folder}\pm-desktop.exe");
            let command_line = manager_command_line(&program);
            assert_eq!(command_line, format!("\"{program}\" --log desktop.log"));
            let script = windows_start_script(&command_line, folder, OutsideProgram::Windowed);
            assert!(script.contains(&format!(".Create({}, {}, $s);", ps_literal(&command_line), ps_literal(folder))), "{script}");
            assert!(script.starts_with("$ErrorActionPreference = 'Stop'; "), "{script}");
            assert!(script.contains("; $s.CreateFlags = [uint32]16777228; $r = "), "{script}");
            assert!(script.ends_with("; $r.ReturnValue; $r.ProcessId"), "{script}");
            assert!(!script.contains("cmd") && !script.contains("python"), "{script}");
            let hidden = windows_start_script(&command_line, folder, OutsideProgram::HiddenConsole);
            let startup = "; $s.CreateFlags = [uint32]16777236; $s.ShowWindow = [uint16]0; $s.EnvironmentVariables = [string[]]@([Environment]::GetEnvironmentVariables().GetEnumerator() | ForEach-Object { $_.Key + '=' + $_.Value }); $r = ";
            assert!(hidden.contains(startup), "{hidden}");
            // 모듈을 찾게 하는 명령이 없다. `ForEach-Object` 는 PowerShell 자신의 것이다.
            for text in [&script, &hidden] {
                let text = text.replace(&ps_literal(&command_line), "").replace(&ps_literal(folder), "");
                assert!(["Cim", "Get-", "New-", "Invoke-", "Import-"].iter().all(|word| !text.contains(word)), "{text}");
            }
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

    /// 조기 끝 판정(rc 0·3·127·5·신호, 빈 기록). 로더 줄이 든 rc 127 도 기록 줄 그대로와 1 이다(라이브러리 부족은 판 확인이 가른다).
    #[test]
    fn early_end_verdicts() {
        let log_path = "/d/desktop.log";
        let verdict = |mut lines: Vec<String>, exit: Exit| {
            lines.push((if exit == Exit::Unsuccessful { INSTALL_THEN_AGAIN } else { SEE_LOG }).into());
            EndVerdict { lines, exit }
        };
        assert_eq!(
            judge_early_end(EarlyEnd::Code(0), "아무 말\n", log_path),
            verdict(vec!["[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 /d/desktop.log).".into()], Exit::Rejected)
        );
        let two = "[중단] 창을 열 웹뷰가 없다 (가짜).\n  sudo apt install -y 가짜-꾸러미\n";
        assert_eq!(judge_early_end(EarlyEnd::Code(3), two, log_path), verdict(two.lines().map(String::from).collect(), Exit::Unsuccessful));
        assert_eq!(judge_early_end(EarlyEnd::Code(3), "", log_path), verdict(vec!["[중단] 관리자가 rc 3 로 끝났다 (기록 /d/desktop.log).".into()], Exit::Unsuccessful));
        let loader = "x: error while loading shared libraries: libgtk-3.so.0: cannot open shared object file: No such file or directory\n";
        assert_eq!(judge_early_end(EarlyEnd::Code(127), loader, log_path), verdict(vec![loader.trim_end().into()], Exit::Rejected));
        assert_eq!(judge_early_end(EarlyEnd::Code(127), "", log_path), verdict(vec!["[중단] 관리자가 rc 127 로 끝났다 (기록 /d/desktop.log).".into()], Exit::Rejected));
        assert_eq!(judge_early_end(EarlyEnd::Code(5), "", log_path), verdict(vec!["[중단] 관리자가 rc 5 로 끝났다 (기록 /d/desktop.log).".into()], Exit::Rejected));
        assert_eq!(judge_early_end(EarlyEnd::Signal(9), "", log_path), verdict(vec!["[중단] 관리자가 신호 9 로 끝났다 (기록 /d/desktop.log).".into()], Exit::Rejected));
        assert_eq!(judge_early_end(EarlyEnd::Code(1), "a\nb\n", log_path), verdict(vec!["a".into(), "b".into()], Exit::Rejected));
    }

    /// 데스크톱 앱 판 확인 판정: 같음, 판 다름, 커밋 다름, pm 정체 줄, 0 아닌 종료, Linux 127 과 로더 줄, Windows 127, 로더 줄 없는 127,
    /// 종료 0 의 정체 줄 아님.
    #[test]
    fn version_run_verdicts() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let running = EngineIdentity { version: "v2.0.0".into(), commit: commit.into() };
        let other_version = EngineIdentity { version: "v0.0.1".into(), commit: commit.into() };
        let other_commit = EngineIdentity { version: "v2.0.0".into(), commit: "f".repeat(40) };
        let judge = |code: i32, stdout: &str, stderr: &str, linux: bool| judge_version_run(code, stdout, stderr, &running, linux);
        assert_eq!(judge(0, &format!("{}\n", running.desktop_line()), "", true), DesktopCopy::Same);
        assert_eq!(judge(0, &format!("{}\r\n", running.desktop_line()), "", false), DesktopCopy::Same);
        assert_eq!(judge(0, &other_version.desktop_line(), "", true), DesktopCopy::Other(other_version.clone()));
        assert_eq!(judge(0, &other_commit.desktop_line(), "", true), DesktopCopy::Other(other_commit.clone()));
        assert_eq!(judge(0, &format!("{}\n", running.version_line()), "", true), DesktopCopy::NotDesktop(format!("정체 줄이 아니다: {}", running.version_line())));
        assert_eq!(judge(0, "hello\nworld\n", "", true), DesktopCopy::NotDesktop("정체 줄이 아니다: hello".into()));
        assert_eq!(judge(0, "", "", true), DesktopCopy::NotDesktop("정체 줄이 아니다: ".into()));
        assert_eq!(judge(2, &running.desktop_line(), "", true), DesktopCopy::NotDesktop("종료 코드 2".into()));
        let loader = "pm-desktop: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open shared object file: No such file or directory\n";
        assert_eq!(judge(127, "", loader, true), DesktopCopy::MissingLibrary("libwebkit2gtk-4.1.so.0".into()));
        assert_eq!(judge(127, "", loader, false), DesktopCopy::NotDesktop("종료 코드 127".into()));
        assert_eq!(judge(127, "", "다른 줄\n", true), DesktopCopy::NotDesktop("종료 코드 127".into()));
        assert_eq!(judge(1, "", loader, true), DesktopCopy::NotDesktop("종료 코드 1".into()));
    }

    /// K4·K11·K12·K13·G1 의 바이트.
    #[test]
    fn desktop_lines() {
        assert_eq!(
            not_desktop_line("/h/.local/bin/pm-desktop", "정체 줄이 아니다: hello"),
            "[중단] /h/.local/bin/pm-desktop 이 데스크톱 앱 정체 줄을 내지 않는다 (정체 줄이 아니다: hello). 그 파일을 옮긴 뒤 다시 실행한다."
        );
        assert_eq!(
            build_hint_line("/h/.local/bin/pm-desktop"),
            "  개발 빌드의 pm 이면 같은 checkout 에서 데스크톱 앱을 빌드해 /h/.local/bin/pm-desktop 로 두고 다시 실행한다 (manager-rs/README.md 의 관리자 창 절)."
        );
        let got = EngineIdentity { version: "v0.0.1".into(), commit: "a".repeat(40) };
        let running = EngineIdentity { version: "v2.0.0".into(), commit: "b".repeat(40) };
        assert_eq!(
            other_build_line(&got, &running),
            "[중단] 받은 데스크톱 앱이 이 pm 과 다른 빌드다 (받은 것: pm-desktop v0.0.1 (aaaaaaaaaaaa), 이 pm: pm v2.0.0 (bbbbbbbbbbbb))."
        );
        assert_eq!(unreadable_download_line("pm-desktop-linux-x86_64", "종료 코드 1"), "[중단] 받은 데스크톱 앱의 정체 줄을 읽지 못했다: pm-desktop-linux-x86_64 (종료 코드 1).\n  그 릴리즈를 낸 사람에게 이 줄을 알린다.");
        assert_eq!(replace_kept_line("busy"), "[중단] 데스크톱 앱을 바꾸지 못했다: busy\n  열려 있는 관리자 창을 닫고 다시 부른다.");
        assert_eq!(
            replace_broken_line("e", "r", "C:\\b\\pm-desktop.old-1-a.exe"),
            "[중단] 데스크톱 앱을 바꾸지 못했고 옛 파일을 되돌리지도 못했다: e / 되돌리기: r. 옛 파일은 C:\\b\\pm-desktop.old-1-a.exe 에 있다. 같은 명령을 다시 실행하면 새로 받는다."
        );
    }

    /// Python 실측 글(설계 5.6절 `py_*.txt`)과 같은 줄의 바이트(M1·M3·M9·M13·M14 머리·M17 첫 줄), 주소 줄 읽기, `SHA256SUMS` 이름.
    #[test]
    fn lines_match_the_python_measurements() {
        assert_eq!(
            launched_line("v1.10.0", "http://127.0.0.1:9/fake", "/r/desktop/desktop.log"),
            "관리자 창을 띄웠다: v1.10.0 (http://127.0.0.1:9/fake, 기록 /r/desktop/desktop.log)"
        );
        assert_eq!(asset_missing_line("file:///r/x"), format!("[중단] 내려받지 못했다: file:///r/x (404)\n{WAIT_FOR_RELEASE}"));
        assert_eq!(timed_out_lines(Duration::from_secs(2), "/r/desktop.log")[0], "[중단] 2초 안에 관리자 주소가 나오지 않았다 (기록: /r/desktop.log).");
        assert_eq!(timed_out_lines(MANAGER_WAIT, "/l")[1..], ["  띄운 관리자는 끝냈다.", SEE_LOG]);
        assert_eq!(launch_failed_line("/a", "Permission denied (os error 13)"), format!("[중단] 관리자를 띄우지 못했다: /a (Permission denied (os error 13))\n{SEE_LOG}"));
        assert_eq!(interrupted_lines(false), ["[중단] Ctrl+C 로 멈췄다."]);
        assert_eq!(interrupted_lines(true), ["[중단] Ctrl+C 로 멈췄다.", "  띄운 관리자는 끝냈다."]);
        assert_eq!(digest_mismatch_lines("a", 236, "39", "2a")[0], "[중단] 받은 파일이 릴리즈 기록과 다르다: a (236바이트, sha256:39 / sha256:2a)");
        assert_eq!(digest_mismatch_lines("a", 1, "x", "y")[1], "  같은 명령을 다시 실행하라.");
        assert_eq!(
            no_asset_line("v1.10.0", "pm-desktop-linux-x86_64", &["pm-x".into(), "pm-desktop-windows-x86_64.exe".into()]),
            "[중단] v1.10.0 릴리즈에 이 OS 의 관리자 자산 pm-desktop-linux-x86_64 이 없다 (있는 것: pm-desktop-windows-x86_64.exe, pm-x).\n  다른 판의 파일을 받지 않는다. 그 판의 릴리즈가 다 올라온 뒤 다시 부른다."
        );
        assert_eq!(no_asset_line("v1", "n", &[]), format!("[중단] v1 릴리즈에 이 OS 의 관리자 자산 n 이 없다 (있는 것: 없음).\n{WAIT_FOR_RELEASE}"));
        let lines = download_failed_lines("file:///r/SHA256SUMS", "curl 종료 코드 7: 연결 실패", "pm-desktop-linux-x86_64", "/h/.local/bin/pm-desktop");
        assert_eq!(lines[0], "[중단] 내려받지 못했다: file:///r/SHA256SUMS (curl 종료 코드 7: 연결 실패)");
        assert_eq!(lines[1], "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.");
        assert_eq!(lines[2], "  네트워크 없이 쓰려면 다른 PC 에서 pm-desktop-linux-x86_64 을 받아 /h/.local/bin/pm-desktop 로 두고 같은 명령을 다시 실행하라.");
        assert_eq!(ready_address("x\n관리자 주소: http://127.0.0.1:5/\n관리자 주소: b\n"), Some("http://127.0.0.1:5/".into()));
        assert_eq!(ready_address(" 관리자 주소: a\n"), None);
        let sum = "a".repeat(64);
        assert_eq!(sums_names(&format!("{sum}  pm-a\r\n{sum} *pm-b\n")), ["pm-a", "pm-b"]);
        assert!(is_missing_download(37, "curl: (37) Couldn't open file"));
        assert!(is_missing_download(22, "curl: (22) The requested URL returned error: 404"));
        assert!(!is_missing_download(22, "curl: (22) The requested URL returned error: 500"));
        assert!(!is_missing_download(7, "curl: (7) Failed to connect"));
        assert_eq!(windows_start_failed_lines("x", "C:\\a.exe")[1], "  받은 관리자 앱은 그대로 있다: C:\\a.exe 을 탐색기나 터미널에서 직접 실행할 수 있다.");
        assert_eq!(MANAGER_READY_PREFIX, "관리자 주소: ");
    }
}

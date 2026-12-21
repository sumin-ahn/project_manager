//! PC 단일 판 설치의 자리·PATH 판정과 명령 갈래 표 (T-1181, 확정 설계 4.1~4.4절). 파일·프로세스를 건드리지 않는다.
//!
//! - 설치본은 PC 에 하나다: Linux `$HOME/.local/bin/pm`, Windows `%LOCALAPPDATA%\project_manager\bin\pm.exe`. 자료 자리는 Linux
//!   `$XDG_DATA_HOME/project_manager`(값이 절대 경로일 때) 또는 `$HOME/.local/share/project_manager`, Windows
//!   `%LOCALAPPDATA%\project_manager` 다. 정하지 못하거나 절대 경로가 아니면 멈춘다(다른 자리로 넘어가지 않는다).
//! - 가림: PATH 를 차례로 볼 때 설치 폴더보다 먼저 다른 `pm` 이 찾히는 것.
//! - 명령 갈래 셋(맞춤·그대로·훅)과 맞춘 판 기록 상태로 할 일을 정한다(표 S1-1).

use crate::engine_pin::{binary_name, staged_binary_name};
use crate::platform::Os;
use std::path::{Path, PathBuf};

/// 자료 자리 마디(자료 뿌리 아래).
const DATA_FOLDER: &str = "project_manager";
/// Linux 자료 뿌리의 기본 자리(홈 아래).
const POSIX_DATA_HOME: [&str; 2] = [".local", "share"];
/// Linux 설치 폴더(홈 아래).
const POSIX_INSTALL_DIR: [&str; 2] = [".local", "bin"];
/// Windows 설치 폴더(자료 자리 아래).
const WINDOWS_INSTALL_DIR: &str = "bin";
/// 설치 잠금 파일 이름(자료 자리 아래, 지우지 않는다).
const INSTALL_LOCK_NAME: &str = "install.lock";
/// Windows 사용자 PATH 값의 나눔 글자.
const WINDOWS_PATH_SEPARATOR: char = ';';
/// Windows 환경 변수 풀이의 둘레 글자(`%이름%`).
const WINDOWS_VARIABLE_MARK: char = '%';

/// 홈 폴더 값(pm-infra 가 `~` 를 풀어 준다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeValue {
    Path(String),
    NoHome,
}

/// 자리를 정하지 못한 까닭.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceStop {
    /// Windows `LOCALAPPDATA` 가 없거나 비었다.
    LocalAppDataEmpty,
    /// 정한 자리가 절대 경로가 아니다(`variable` 이 그 값의 출처).
    NotAbsolute { value: String, variable: &'static str },
    /// 홈 폴더를 알 수 없다.
    NoHome,
}

impl PlaceStop {
    /// 거절 한 줄 — `purpose` 는 "관리자 앱을 둘"·"pm 을 설치할" 처럼 자리의 쓰임이다.
    pub fn line(&self, purpose: &str) -> String {
        match self {
            PlaceStop::LocalAppDataEmpty => format!("[중단] LOCALAPPDATA 가 비어 {purpose} 자리를 정하지 못했다."),
            PlaceStop::NotAbsolute { value, variable } => format!("[중단] {purpose} 자리({value})가 절대 경로가 아니다 ({variable} 를 확인하라)."),
            PlaceStop::NoHome => format!("[중단] {purpose} 자리를 정하지 못했다 (홈 폴더를 알 수 없다)."),
        }
    }
}

/// 대상 OS 의 절대 경로인가 — POSIX 는 `/` 로 시작, Windows 는 드라이브 글자와 뿌리(`C:\`·`C:/`) 또는 `\\`·`//` 로 시작.
pub fn is_absolute_for(os: Os, value: &str) -> bool {
    if os == Os::Other {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    let drive_root = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    drive_root || value.starts_with("\\\\") || value.starts_with("//")
}

fn joined(base: &str, parts: &[&str]) -> PathBuf {
    parts.iter().fold(PathBuf::from(base), |path, part| path.join(part))
}

/// Windows `LOCALAPPDATA` 값(비었거나 절대 경로가 아니면 멈춤).
fn local_app_data(local_app_data: Option<&str>) -> Result<&str, PlaceStop> {
    let value = local_app_data.filter(|value| !value.is_empty()).ok_or(PlaceStop::LocalAppDataEmpty)?;
    if !is_absolute_for(Os::Windows, value) {
        return Err(PlaceStop::NotAbsolute { value: value.to_string(), variable: "LOCALAPPDATA" });
    }
    Ok(value)
}

/// Linux 홈 값 아래 `parts` 자리(홈이 없거나 상대 경로면 멈춤, 상대 경로 글은 그 자리 전체).
fn under_home(home: &HomeValue, parts: &[&str]) -> Result<PathBuf, PlaceStop> {
    let home = match home {
        HomeValue::Path(home) if !home.is_empty() => home,
        _ => return Err(PlaceStop::NoHome),
    };
    let place = joined(home, parts);
    if !is_absolute_for(Os::Other, home) {
        return Err(PlaceStop::NotAbsolute { value: place.display().to_string(), variable: "HOME" });
    }
    Ok(place)
}

/// 자료 자리 아래 `below` 마디까지 — 상대 경로 글도 그 끝 자리 전체다(관리자 글이 `…/project_manager/manager` 를 싣는다).
pub fn data_place(os: Os, xdg_data_home: Option<&str>, home: &HomeValue, local_app_data_value: Option<&str>, below: &[&str]) -> Result<PathBuf, PlaceStop> {
    let tail: Vec<&str> = std::iter::once(DATA_FOLDER).chain(below.iter().copied()).collect();
    if os == Os::Windows {
        return Ok(joined(local_app_data(local_app_data_value)?, &tail));
    }
    if let Some(configured) = xdg_data_home.filter(|value| is_absolute_for(os, value)) {
        return Ok(joined(configured, &tail));
    }
    let parts: Vec<&str> = POSIX_DATA_HOME.iter().copied().chain(tail).collect();
    under_home(home, &parts)
}

/// 자료 자리(`{…}/project_manager`).
pub fn data_root(os: Os, xdg_data_home: Option<&str>, home: &HomeValue, local_app_data_value: Option<&str>) -> Result<PathBuf, PlaceStop> {
    data_place(os, xdg_data_home, home, local_app_data_value, &[])
}

/// PC 설치의 자리 — 설치 폴더, 설치본, 확인 전 이름, 자료 자리, 설치 잠금.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcPlaces {
    pub install_dir: PathBuf,
    pub install: PathBuf,
    pub staged: PathBuf,
    pub data_root: PathBuf,
    pub lock: PathBuf,
}

/// PC 설치의 자리. Linux 설치 폴더는 `{HOME}/.local/bin`(HOME 이 없거나 절대 경로가 아니면 멈춤), Windows 는 `{LOCALAPPDATA}\project_manager\bin`.
pub fn pc_places(os: Os, xdg_data_home: Option<&str>, home: &HomeValue, local_app_data_value: Option<&str>) -> Result<PcPlaces, PlaceStop> {
    let install_dir = match os {
        Os::Windows => joined(local_app_data(local_app_data_value)?, &[DATA_FOLDER, WINDOWS_INSTALL_DIR]),
        Os::Other => under_home(home, &POSIX_INSTALL_DIR)?,
    };
    let data_root = data_root(os, xdg_data_home, home, local_app_data_value)?;
    Ok(PcPlaces {
        install: install_dir.join(binary_name(os)),
        staged: install_dir.join(staged_binary_name(os)),
        lock: data_root.join(INSTALL_LOCK_NAME),
        install_dir,
        data_root,
    })
}

/// 견주기 꼴 — Windows 는 소문자·`\` 구분자·끝 구분자 없음, Linux 는 끝 `/` 없음(뿌리 `/` 는 그대로).
fn comparable(os: Os, value: &str) -> String {
    match os {
        Os::Windows => value.replace('/', "\\").to_lowercase().trim_end_matches('\\').to_string(),
        Os::Other => {
            let trimmed = value.trim_end_matches('/');
            if trimmed.is_empty() && value.starts_with('/') { "/".to_string() } else { trimmed.to_string() }
        }
    }
}

/// 같은 폴더인가(글로 견준다). Windows: 대소문자·`/`·`\`·끝 구분자 무시. Linux: 끝 `/` 무시.
pub fn same_dir(os: Os, a: &str, b: &str) -> bool {
    comparable(os, a) == comparable(os, b)
}

/// PATH 판정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathVerdict {
    /// 설치 폴더가 PATH 에 있고 그 앞에 다른 `pm` 이 없다.
    InstallFirst,
    /// 설치 폴더보다 먼저 찾힌 다른 `pm`.
    Shadowed(PathBuf),
    /// 설치 폴더가 PATH 에 없고 다른 `pm` 도 없다.
    NotOnPath,
}

/// PATH 를 차례로 본다 — 설치 폴더를 만나면 설치 폴더 먼저, 그 전에 `pm_in` 이 찾은 실행 파일이 있으면 가림. 빈 항목은 건너뛴다. 설치
/// 폴더는 글이 같거나(`same_dir`) `same_place` 가 같은 폴더라고 하는 항목이다(링크·짧은 이름처럼 글이 다른 꼴).
pub fn path_verdict(
    os: Os,
    entries: &[PathBuf],
    install_dir: &Path,
    same_place: &dyn Fn(&Path) -> bool,
    pm_in: &dyn Fn(&Path) -> Option<PathBuf>,
) -> PathVerdict {
    let install = install_dir.display().to_string();
    for entry in entries.iter().filter(|entry| !entry.as_os_str().is_empty()) {
        if same_dir(os, &entry.display().to_string(), &install) || same_place(entry) {
            return PathVerdict::InstallFirst;
        }
        if let Some(found) = pm_in(entry) {
            return PathVerdict::Shadowed(found);
        }
    }
    PathVerdict::NotOnPath
}

/// `%이름%` 꼴을 `expand` 로 푼다. 값이 없는 이름과 짝이 없는 `%` 는 그대로 둔다. `expand` 의 오류(값을 읽지 못함)는 그대로 올린다.
fn expand_variables<E>(text: &str, expand: &dyn Fn(&str) -> Result<Option<String>, E>) -> Result<String, E> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(WINDOWS_VARIABLE_MARK) {
        let after = &rest[start + 1..];
        let Some(end) = after.find(WINDOWS_VARIABLE_MARK) else { break };
        let name = &after[..end];
        out.push_str(&rest[..start]);
        let value = if name.is_empty() { None } else { expand(name)? };
        match value {
            Some(value) => out.push_str(&value),
            None => {
                out.push(WINDOWS_VARIABLE_MARK);
                out.push_str(name);
                out.push(WINDOWS_VARIABLE_MARK);
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Windows 사용자 PATH 값(`;` 나눔)에 `dir` 이 있는가 — 항목마다 `%이름%` 을 풀고 Windows 꼴로 견준다. 풀다 난 오류는 그대로 올린다.
pub fn user_path_has<E>(value: &str, dir: &str, expand: &dyn Fn(&str) -> Result<Option<String>, E>) -> Result<bool, E> {
    for item in value.split(WINDOWS_PATH_SEPARATOR).filter(|item| !item.trim().is_empty()) {
        if same_dir(Os::Windows, &expand_variables(item.trim(), expand)?, dir) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 사용자 PATH 값 끝에 `dir` 을 더한 값 — 빈 값이면 `dir`, 아니면 끝 `;` 를 떼고 `;` 와 `dir`.
pub fn user_path_appended(value: &str, dir: &str) -> String {
    if value.trim().is_empty() {
        return dir.to_string();
    }
    format!("{}{WINDOWS_PATH_SEPARATOR}{dir}", value.trim_end_matches(WINDOWS_PATH_SEPARATOR))
}

/// 명령 갈래 — 맞춤(본 명령 전에 프로젝트 파일을 맞춘다), 그대로(맞추지 않는다), 훅(맞추지 않고 어긋나면 경고만).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandBranch {
    Sync,
    Plain,
    Hook,
}

/// 맞춘 판 기록과 이 pm 을 견준 상태(없음·깨짐은 `Unreadable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordView {
    Same,
    Behind,
    Ahead,
    Unreadable,
}

/// 갈래와 상태로 정한 할 일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordAction {
    Run,
    SyncThenRun,
    Stop,
    WarnThenRun,
}

/// 표 S1-1 — 맞춤은 같음만 바로 돌고 옛 판은 맞춘 뒤 돈다. 그대로는 언제나 돈다. 훅은 새 판·없음·깨짐에 경고 뒤 돈다.
pub fn record_action(branch: CommandBranch, view: RecordView) -> RecordAction {
    match (branch, view) {
        (CommandBranch::Plain, _) | (_, RecordView::Same) | (CommandBranch::Hook, RecordView::Behind) => RecordAction::Run,
        (CommandBranch::Sync, RecordView::Behind) => RecordAction::SyncThenRun,
        (CommandBranch::Sync, RecordView::Ahead | RecordView::Unreadable) => RecordAction::Stop,
        (CommandBranch::Hook, RecordView::Ahead | RecordView::Unreadable) => RecordAction::WarnThenRun,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(parts: &[&str]) -> PathBuf {
        let mut iter = parts.iter();
        let first = PathBuf::from(iter.next().expect("첫 마디"));
        iter.fold(first, |path, part| path.join(part))
    }

    /// 자료 자리와 설치 자리 — Linux XDG 절대·상대·없음, HOME 없음·빈 값·상대, Windows LOCALAPPDATA 빔·상대·UNC, 멈춤 글.
    #[test]
    fn places_per_os_and_their_stops() {
        let linux = Os::Other;
        let windows = Os::Windows;
        let home = HomeValue::Path("/h/u".into());
        assert_eq!(data_root(linux, Some("/x/data"), &home, None), Ok(path(&["/x/data", "project_manager"])));
        for xdg in [None, Some(""), Some("relative/data")] {
            assert_eq!(data_root(linux, xdg, &home, Some("C:\\L")), Ok(path(&["/h/u", ".local", "share", "project_manager"])));
        }
        let places = pc_places(linux, Some("/x/data"), &home, None).unwrap();
        assert_eq!(places.install_dir, path(&["/h/u", ".local", "bin"]));
        assert_eq!(places.install, path(&["/h/u", ".local", "bin", "pm"]));
        assert_eq!(places.staged, path(&["/h/u", ".local", "bin", "pm.new"]));
        assert_eq!(places.data_root, path(&["/x/data", "project_manager"]));
        assert_eq!(places.lock, path(&["/x/data", "project_manager", "install.lock"]));
        assert_eq!(pc_places(linux, None, &HomeValue::NoHome, None), Err(PlaceStop::NoHome));
        assert_eq!(pc_places(linux, Some("/x/data"), &HomeValue::NoHome, None), Err(PlaceStop::NoHome), "설치 폴더는 홈 아래다");
        assert_eq!(pc_places(linux, None, &HomeValue::Path(String::new()), None), Err(PlaceStop::NoHome));
        let relative = pc_places(linux, Some("/x/data"), &HomeValue::Path("rel".into()), None).unwrap_err();
        let shown = path(&["rel", ".local", "bin"]).display().to_string();
        assert_eq!(relative, PlaceStop::NotAbsolute { value: shown.clone(), variable: "HOME" });
        assert_eq!(relative.line("pm 을 설치할"), format!("[중단] pm 을 설치할 자리({shown})가 절대 경로가 아니다 (HOME 를 확인하라)."));

        let lad = r"C:\Users\u\AppData\Local";
        let places = pc_places(windows, Some("/x"), &home, Some(lad)).unwrap();
        assert_eq!(places.install_dir, path(&[lad, "project_manager", "bin"]));
        assert_eq!(places.install, path(&[lad, "project_manager", "bin", "pm.exe"]));
        assert_eq!(places.staged, path(&[lad, "project_manager", "bin", "pm.new.exe"]));
        assert_eq!(places.data_root, path(&[lad, "project_manager"]));
        assert_eq!(places.lock, path(&[lad, "project_manager", "install.lock"]));
        assert!(pc_places(windows, None, &HomeValue::NoHome, Some(r"\\server\share")).is_ok());
        for empty in [None, Some("")] {
            assert_eq!(pc_places(windows, None, &home, empty), Err(PlaceStop::LocalAppDataEmpty));
        }
        for bad in ["rel", "C:rel", r"\rooted"] {
            assert_eq!(pc_places(windows, None, &home, Some(bad)), Err(PlaceStop::NotAbsolute { value: bad.into(), variable: "LOCALAPPDATA" }), "{bad}");
        }
        assert_eq!(PlaceStop::LocalAppDataEmpty.line("pm 을 설치할"), "[중단] LOCALAPPDATA 가 비어 pm 을 설치할 자리를 정하지 못했다.");
        assert_eq!(PlaceStop::NoHome.line("pm 을 설치할"), "[중단] pm 을 설치할 자리를 정하지 못했다 (홈 폴더를 알 수 없다).");
        // 관리자 글은 그 쓰임 그대로(M3~M5).
        assert_eq!(PlaceStop::LocalAppDataEmpty.line("관리자 앱을 둘"), "[중단] LOCALAPPDATA 가 비어 관리자 앱을 둘 자리를 정하지 못했다.");
        assert_eq!(PlaceStop::NoHome.line("관리자 앱을 둘"), "[중단] 관리자 앱을 둘 자리를 정하지 못했다 (홈 폴더를 알 수 없다).");
    }

    /// 같은 폴더 견주기 — Windows 대소문자·구분자·끝 구분자, Linux 끝 `/` 와 대소문자 구분.
    #[test]
    fn same_dir_per_os() {
        assert!(same_dir(Os::Windows, r"C:\Users\U\AppData\Local\project_manager\bin", "c:/users/u/appdata/local/PROJECT_MANAGER/bin/"));
        assert!(same_dir(Os::Windows, r"C:\a\", r"c:\A"));
        assert!(!same_dir(Os::Windows, r"C:\a\b", r"C:\a"));
        assert!(same_dir(Os::Other, "/h/u/.local/bin/", "/h/u/.local/bin"));
        assert!(!same_dir(Os::Other, "/h/u/.local/Bin", "/h/u/.local/bin"));
        assert!(same_dir(Os::Other, "/", "/"));
        assert!(!same_dir(Os::Other, "/", ""));
    }

    /// PATH 판정 — 설치 폴더 앞의 다른 pm 은 가림, 설치 폴더 뒤의 pm 은 설치 폴더 먼저, 설치 폴더가 없으면 없음. 빈 항목은 건너뛴다.
    /// 글이 다른 항목도 `same_place` 가 같은 폴더라고 하면 설치 폴더다.
    #[test]
    fn path_verdict_three_ways() {
        let install = Path::new("/h/u/.local/bin");
        let has_pm = |dirs: &'static [&'static str]| move |dir: &Path| dirs.iter().any(|d| Path::new(d) == dir).then(|| dir.join("pm"));
        let entries = |dirs: &[&str]| dirs.iter().map(PathBuf::from).collect::<Vec<_>>();
        let other = has_pm(&["/usr/bin"]);
        let by_text = |_: &Path| false;
        assert_eq!(path_verdict(Os::Other, &entries(&["/usr/bin", "/h/u/.local/bin"]), install, &by_text, &other), PathVerdict::Shadowed(PathBuf::from("/usr/bin/pm")));
        assert_eq!(path_verdict(Os::Other, &entries(&["/h/u/.local/bin/", "/usr/bin"]), install, &by_text, &other), PathVerdict::InstallFirst);
        assert_eq!(path_verdict(Os::Other, &entries(&["", "/bin", "/h/u/.local/bin"]), install, &by_text, &other), PathVerdict::InstallFirst);
        assert_eq!(path_verdict(Os::Other, &entries(&["/bin"]), install, &by_text, &other), PathVerdict::NotOnPath);
        assert_eq!(path_verdict(Os::Other, &entries(&["/usr/bin"]), install, &by_text, &other), PathVerdict::Shadowed(PathBuf::from("/usr/bin/pm")));
        // 링크로 이어진 꼴(`/data/home/u/.local/bin`)은 같은 폴더로 풀리면 설치 폴더다. 그 자리의 pm 은 가림이 아니다.
        let linked = has_pm(&["/data/home/u/.local/bin"]);
        let resolves = |dir: &Path| dir == Path::new("/data/home/u/.local/bin");
        assert_eq!(path_verdict(Os::Other, &entries(&["/data/home/u/.local/bin", "/h/u/.local/bin"]), install, &resolves, &linked), PathVerdict::InstallFirst);
        assert_eq!(
            path_verdict(Os::Other, &entries(&["/data/home/u/.local/bin", "/h/u/.local/bin"]), install, &by_text, &linked),
            PathVerdict::Shadowed(PathBuf::from("/data/home/u/.local/bin/pm"))
        );
        // Windows 는 대소문자와 구분자가 달라도 설치 폴더다.
        let windows_install = Path::new(r"C:\U\AppData\Local\project_manager\bin");
        let none = |_: &Path| None;
        assert_eq!(path_verdict(Os::Windows, &entries(&[r"c:/u/appdata/local/project_manager/BIN\"]), windows_install, &by_text, &none), PathVerdict::InstallFirst);
    }

    /// 사용자 PATH 값 — `%LOCALAPPDATA%` 풀이와 대소문자, 값이 없는 이름은 글 그대로, 값을 읽지 못한 이름은 오류, 더하기의 빈 값·끝 `;`.
    #[test]
    fn user_path_value() {
        let dir = r"C:\Users\u\AppData\Local\project_manager\bin";
        let expand = |name: &str| -> Result<Option<String>, String> {
            if name == "BROKEN" {
                return Err(format!("{name} 값이 UTF-8 이 아니다"));
            }
            Ok(name.eq_ignore_ascii_case("LOCALAPPDATA").then(|| r"C:\Users\u\AppData\Local".to_string()))
        };
        assert_eq!(user_path_has(r"C:\x;%LOCALAPPDATA%\project_manager\bin", dir, &expand), Ok(true));
        assert_eq!(user_path_has(r"c:\users\U\appdata\local\PROJECT_MANAGER\bin\;C:\y", dir, &expand), Ok(true));
        assert_eq!(user_path_has(r"C:\x;%NOPE%\project_manager\bin;;", dir, &expand), Ok(false));
        assert_eq!(user_path_has("", dir, &expand), Ok(false));
        // 값을 읽지 못한 이름은 없는 이름으로 보지 않는다 — 오류가 그대로 온다(같은 폴더를 사용자 PATH 에 다시 쓰지 않게).
        assert_eq!(user_path_has(r"C:\x;%BROKEN%\project_manager\bin", dir, &expand), Err("BROKEN 값이 UTF-8 이 아니다".to_string()));
        assert_eq!(expand_variables("%NOPE%\\a%", &expand), Ok("%NOPE%\\a%".to_string()));
        assert_eq!(expand_variables("%%x", &expand), Ok("%%x".to_string()));
        assert_eq!(user_path_appended("", dir), dir);
        assert_eq!(user_path_appended("  ", dir), dir);
        assert_eq!(user_path_appended(r"C:\x;", dir), format!(r"C:\x;{dir}"));
        assert_eq!(user_path_appended(r"C:\x;;", dir), format!(r"C:\x;{dir}"));
        assert_eq!(user_path_appended(r"C:\x", dir), format!(r"C:\x;{dir}"));
    }

    /// 표 S1-1 의 12칸.
    #[test]
    fn record_action_table() {
        use CommandBranch::*;
        use RecordAction::*;
        use RecordView::*;
        let table = [
            (Sync, Same, Run),
            (Sync, Behind, SyncThenRun),
            (Sync, Ahead, Stop),
            (Sync, Unreadable, Stop),
            (Plain, Same, Run),
            (Plain, Behind, Run),
            (Plain, Ahead, Run),
            (Plain, Unreadable, Run),
            (Hook, Same, Run),
            (Hook, Behind, Run),
            (Hook, Ahead, WarnThenRun),
            (Hook, Unreadable, WarnThenRun),
        ];
        for (branch, view, action) in table {
            assert_eq!(record_action(branch, view), action, "{branch:?} {view:?}");
        }
    }
}

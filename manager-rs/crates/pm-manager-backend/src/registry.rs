//! 프로젝트 등록부 — 사용자 설정 폴더의 파일 하나(PM 홈 경로 글의 JSON 배열) (Python `registry.py`).
//!
//! 담는 값은 경로뿐이다(캐시·판·현황 없음). 쓰기는 같은 폴더 임시 파일과 원자 교체이고, 바뀌지 않는 호출(이미 있는 더하기,
//! 없는 빼기)은 쓰지 않는다. 표시 없는 폴더는 쓰기 전에 거절한다. 같은 프로세스의 읽기·고치기·쓰기는 부르는 쪽이 잠금 하나로
//! 묶는다(프로세스 사이 잠금은 두지 않는다).

use crate::failure::{io_text, unresolvable, Failure};
use crate::home::{resolve_home, resolve_text};
use pm_core::platform::Os;
use pm_infra::env::Env;
use pm_infra::fs::{is_absent, read_bytes, replace_via_temp, utf8_error_message, FsError};
use pm_infra::paths::display;
use pm_infra::user_home::{expanduser_text, Expansion, SystemPasswd};
use pm_manager_model::ErrorKind;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const REGISTRY_DIRECTORY_NAME: &str = "project_manager";
const REGISTRY_FILE_NAME: &str = "projects.json";
/// Unix 의 사용자 설정 폴더(홈 아래). XDG 변수는 보지 않는다(Python `Path.home() / ".config"`).
const POSIX_CONFIG_FOLDER: &str = ".config";
const WINDOWS_CONFIG_VARIABLE: &str = "APPDATA";
/// 임시 파일 이름의 꼬리(`<파일 이름>.tmp-<pid>`).
const TEMP_SUFFIX: &str = ".tmp-";
/// 새 파일 권한(umask 를 뺀다, Python `write_text` 와 같음).
const REGISTRY_FILE_MODE: u32 = 0o666;
/// 경로가 빈 글이면 다시 이은 글은 현재 폴더 표기다(Python `str(Path(""))`).
const CURRENT_FOLDER: &str = ".";

/// 같은 프로세스의 더하기·빼기(읽기·고치기·쓰기)를 하나씩 돌린다. 프로세스 사이 잠금은 두지 않는다.
static REGISTRY_LOCK: Mutex<()> = Mutex::new(());

/// 잠금 안의 일은 파일 쓰기 하나라 중간 상태가 메모리에 남지 않는다 — 다른 스레드가 잠금을 쥔 채 끝났어도 잠금을 그대로 쓴다.
fn registry_lock() -> MutexGuard<'static, ()> {
    REGISTRY_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 등록부 한 번 부르기의 입력 — 자리는 호출마다 정한다.
pub(crate) struct Registry<'a> {
    pub os: Os,
    pub env: &'a Env,
    /// `--registry` 값 그대로. 없으면 사용자 설정 폴더.
    pub file: Option<&'a Path>,
    pub cwd: &'a Path,
}

/// `~` 풀기(Python `Path(value).expanduser()`). 홈을 정하지 못하면 F14.
pub(crate) fn expanded(os: Os, env: &Env, value: &str) -> Result<String, Failure> {
    match expanduser_text(os, env, &SystemPasswd, value) {
        Ok(Expansion::Path(path)) => Ok(path),
        Ok(Expansion::NoHome) => Err(unresolvable(value, "~ 의 홈 폴더를 정하지 못했다")),
        Err(error) => Err(unresolvable(value, format!("{}: {}", error.kind, error.detail))),
    }
}

/// 항목을 경로 마디로 다시 이은 글(`.` 마디, 겹친 구분자, 끝 구분자를 뺀다. 빈 글은 `.`).
pub(crate) fn rejoined(entry: &str) -> String {
    let path: PathBuf = Path::new(entry).components().filter(|part| *part != Component::CurDir).collect();
    let text = display(&path);
    if text.is_empty() { CURRENT_FOLDER.to_string() } else { text }
}

/// 마지막 마디 이름(뿌리·드라이브만이면 빈 글).
fn entry_name(entry: &str) -> String {
    match Path::new(entry).components().filter(|part| *part != Component::CurDir).last() {
        Some(Component::Normal(name)) => name.to_string_lossy().into_owned(),
        Some(Component::ParentDir) => "..".to_string(),
        _ => String::new(),
    }
}

/// 같은 항목인가 — Windows 는 구분자를 `\` 로 맞춘 뒤 대소문자를 가리지 않는다(Python `PureWindowsPath` 비교).
pub(crate) fn same_entry(os: Os, left: &str, right: &str) -> bool {
    match os {
        Os::Windows => left.replace('/', "\\").to_lowercase() == right.replace('/', "\\").to_lowercase(),
        Os::Other => left == right,
    }
}

/// 화면 목록 응답 `{"projects":[{"path","name"}]}`.
pub(crate) fn projects_json(entries: &[String]) -> Value {
    let projects: Vec<Value> =
        entries.iter().map(|entry| json!({"path": rejoined(entry), "name": entry_name(entry)})).collect();
    json!({ "projects": projects })
}

impl Registry<'_> {
    /// 등록부 파일 자리.
    pub fn location(&self) -> Result<PathBuf, Failure> {
        if let Some(file) = self.file {
            let text = file.to_str().ok_or_else(|| unresolvable(&display(file), "UTF-8 이 아니다"))?;
            return resolve_text(&expanded(self.os, self.env, text)?, self.cwd);
        }
        let base = match self.os {
            Os::Windows => match self.env.get(WINDOWS_CONFIG_VARIABLE) {
                Err(error) => return Err(unresolvable(WINDOWS_CONFIG_VARIABLE, error.detail)),
                Ok(None) | Ok(Some("")) => {
                    return Err(Failure::new(
                        ErrorKind::InvalidPath,
                        "APPDATA 가 비어 있어 등록부 위치를 정할 수 없다 — `--registry <경로>` 로 지정하라.",
                    ))
                }
                Ok(Some(value)) => PathBuf::from(value),
            },
            Os::Other => PathBuf::from(expanded(self.os, self.env, "~")?).join(POSIX_CONFIG_FOLDER),
        };
        Ok(base.join(REGISTRY_DIRECTORY_NAME).join(REGISTRY_FILE_NAME))
    }

    /// 등록된 항목 글(파일 차례). 파일이 없으면 빈 목록.
    pub fn load(&self) -> Result<Vec<String>, Failure> {
        load_file(&self.location()?)
    }

    /// PM 홈 하나를 끝에 더한다. 이미 있으면 쓰지 않는다.
    pub fn add(&self, path: &str) -> Result<Vec<String>, Failure> {
        let home = self.resolved(path, true)?;
        let file = self.location()?;
        let _held = registry_lock();
        let mut entries = load_file(&file)?;
        if entries.iter().any(|entry| same_entry(self.os, &rejoined(entry), &home)) {
            return Ok(entries);
        }
        entries.push(home);
        write_file(&file, &entries)?;
        Ok(entries)
    }

    /// 등록을 해제한다(표시는 보지 않는다, 프로젝트 폴더는 건드리지 않는다). 없으면 쓰지 않는다.
    pub fn remove(&self, path: &str) -> Result<Vec<String>, Failure> {
        let home = self.resolved(path, false)?;
        let file = self.location()?;
        let _held = registry_lock();
        let entries = load_file(&file)?;
        let remaining: Vec<String> =
            entries.iter().filter(|entry| !same_entry(self.os, &rejoined(entry), &home)).cloned().collect();
        if remaining.len() != entries.len() {
            write_file(&file, &remaining)?;
        }
        Ok(remaining)
    }

    /// `~` 를 푼 뒤 절대 경로로 푼 글. `marker` 면 PM 홈 표시까지 본다.
    fn resolved(&self, path: &str, marker: bool) -> Result<String, Failure> {
        if path.is_empty() {
            return Err(Failure::new(ErrorKind::InvalidPath, "PM 홈 경로가 비었다"));
        }
        let expanded = expanded(self.os, self.env, path)?;
        let home = if marker { resolve_home(&expanded, self.cwd)? } else { resolve_text(&expanded, self.cwd)? };
        Ok(rejoined(&display(&home)))
    }
}

fn load_file(file: &Path) -> Result<Vec<String>, Failure> {
    let unreadable = |reason: String| {
        Failure::new(ErrorKind::InvalidPath, format!("등록부를 읽지 못했다: {} ({reason})", display(file)))
    };
    let bytes = match read_bytes(file) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(Vec::new()),
        Err(FsError::Io { error, .. }) => return Err(unreadable(io_text(error))),
        Err(error) => return Err(unreadable(error.to_string())),
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| unreadable(utf8_error_message(&bytes, &error)))?;
    let value: Value = serde_json::from_str(text).map_err(|error| {
        Failure::new(ErrorKind::InvalidPath, format!("등록부가 JSON 이 아니다: {} ({error})", display(file)))
    })?;
    let not_a_list = || {
        Failure::new(ErrorKind::InvalidPath, format!("등록부는 PM 홈 절대경로 문자열의 배열이어야 한다: {}", display(file)))
    };
    value
        .as_array()
        .ok_or_else(not_a_list)?
        .iter()
        .map(|entry| entry.as_str().map(str::to_string).ok_or_else(not_a_list))
        .collect()
}

/// 두 칸 들여쓰기 JSON 배열과 끝 줄바꿈(Python `json.dumps(…, ensure_ascii=False, indent=2) + "\n"` 과 같은 바이트).
pub(crate) fn registry_bytes(entries: &[String]) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(entries).expect("글 배열은 언제나 JSON 으로 쓰인다");
    text.push('\n');
    text.into_bytes()
}

fn write_file(file: &Path, entries: &[String]) -> Result<(), Failure> {
    let unwritable = |reason: String| {
        Failure::new(ErrorKind::InvalidPath, format!("등록부를 쓰지 못했다: {} ({reason})", display(file)))
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| unwritable(io_text(error)))?;
    }
    let mut temp_name = file.file_name().map(OsString::from).unwrap_or_default();
    temp_name.push(format!("{TEMP_SUFFIX}{}", std::process::id()));
    replace_via_temp(file, &file.with_file_name(temp_name), &registry_bytes(entries), REGISTRY_FILE_MODE)
        .map_err(|error| unwritable(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let root = std::env::temp_dir().join(format!("pm-manager-backend-registry-{name}-{}", std::process::id()));
            if root.exists() {
                std::fs::remove_dir_all(&root).expect("남은 시험 폴더");
            }
            std::fs::create_dir_all(&root).expect("시험 폴더");
            Scratch(pm_infra::paths::resolve_lenient(&root).expect("풀기"))
        }

        fn home(&self, name: &str) -> PathBuf {
            let home = self.0.join(name);
            std::fs::create_dir_all(home.join(".project_manager")).expect("홈");
            home
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            #[cfg(unix)]
            make_writable(&self.0);
            std::fs::remove_dir_all(&self.0).expect("시험 폴더 정리");
        }
    }

    #[cfg(unix)]
    fn make_writable(root: &Path) {
        use std::os::unix::fs::PermissionsExt;
        for entry in std::fs::read_dir(root).expect("목록").flatten() {
            if entry.file_type().expect("종류").is_dir() {
                std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o755)).expect("권한");
                make_writable(&entry.path());
            }
        }
    }

    fn text(path: &Path) -> String {
        path.to_str().expect("UTF-8").to_string()
    }

    fn registry<'a>(env: &'a Env, file: &'a Path, cwd: &'a Path) -> Registry<'a> {
        Registry { os: Os::CURRENT, env, file: Some(file), cwd }
    }

    #[test]
    fn default_location_follows_the_user_config_folder() {
        let env = Env::from_pairs([("HOME", "/h/home"), ("USERPROFILE", "/h/home"), ("APPDATA", "/h/appdata")]);
        let posix = Registry { os: Os::Other, env: &env, file: None, cwd: Path::new("/") };
        let windows = Registry { os: Os::Windows, env: &env, file: None, cwd: Path::new("/") };
        assert_eq!(posix.location().expect("자리"), Path::new("/h/home/.config/project_manager/projects.json"));
        assert_eq!(windows.location().expect("자리"), Path::new("/h/appdata").join("project_manager").join("projects.json"));
    }

    #[test]
    fn windows_without_appdata_stops_instead_of_guessing() {
        for env in [Env::from_pairs([("HOME", "/h")]), Env::from_pairs([("HOME", "/h"), ("APPDATA", "")])] {
            let failure = Registry { os: Os::Windows, env: &env, file: None, cwd: Path::new("/") }.location().unwrap_err();
            assert_eq!(failure.to_json().to_string(), concat!(
                r#"{"error":{"kind":"invalid-path","message":"APPDATA 가 비어 있어 등록부 위치를 정할 수 없다 — "#,
                r#"`--registry <경로>` 로 지정하라.","stderr":"","rc":null}}"#));
        }
    }

    #[test]
    fn override_wins_over_the_environment() {
        let scratch = Scratch::new("override");
        // `~` 는 Windows 에서 USERPROFILE 로 푼다.
        let env = Env::from_pairs([("HOME", text(&scratch.0.join("home"))), ("USERPROFILE", text(&scratch.0.join("home")))]);
        let file = scratch.0.join("elsewhere").join("projects.json");
        assert_eq!(registry(&env, &file, &scratch.0).location().expect("자리"), file);
        let relative = Path::new("rel/projects.json");
        assert_eq!(registry(&env, relative, &scratch.0).location().expect("자리"), scratch.0.join("rel/projects.json"));
        let tilde = Path::new("~/r.json");
        assert_eq!(registry(&env, tilde, &scratch.0).location().expect("자리"), scratch.0.join("home/r.json"));
    }

    #[test]
    fn missing_file_is_an_empty_registry() {
        let scratch = Scratch::new("missing");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("config").join("projects.json");
        assert_eq!(registry(&env, &file, &scratch.0).load().expect("목록"), Vec::<String>::new());
        assert!(!file.exists());
    }

    #[test]
    fn add_writes_the_absolute_path_and_duplicates_are_a_no_op() {
        let scratch = Scratch::new("add");
        let home = scratch.home("demo");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("config").join("projects.json");
        let registry = registry(&env, &file, &scratch.0);
        let first = registry.add("demo").expect("더하기");
        let written = std::fs::read(&file).expect("등록부");
        let second = registry.add(&format!("{}/", text(&home))).expect("다시 더하기");
        assert_eq!(first, vec![text(&home)]);
        assert_eq!(second, first);
        assert_eq!(written, format!("[\n  {}\n]\n", serde_json::to_string(&text(&home)).expect("글")).into_bytes());
        assert_eq!(std::fs::read(&file).expect("등록부"), written, "중복 등록이 파일을 다시 썼다");
    }

    #[test]
    fn registry_holds_paths_only() {
        let scratch = Scratch::new("paths");
        let home = scratch.home("demo");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        registry(&env, &file, &scratch.0).add(&text(&home)).expect("더하기");
        let value: Value = serde_json::from_slice(&std::fs::read(&file).expect("등록부")).expect("JSON");
        assert_eq!(value, json!([text(&home)]));
    }

    #[test]
    fn non_pm_home_is_refused_and_nothing_is_written() {
        let scratch = Scratch::new("plain");
        std::fs::create_dir_all(scratch.0.join("plain")).expect("폴더");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("config").join("projects.json");
        let failure = registry(&env, &file, &scratch.0).add("plain").unwrap_err();
        assert_eq!(failure.kind, ErrorKind::InvalidPath);
        assert_eq!(failure.message, format!("PM 홈이 아니다 (.project_manager/ 없음): {}", text(&scratch.0.join("plain"))));
        assert!(!file.exists() && !scratch.0.join("config").exists());
    }

    #[test]
    fn remove_drops_the_entry_and_leaves_the_project_folder_alone() {
        let scratch = Scratch::new("remove");
        let home = scratch.home("demo");
        std::fs::write(home.join("note.txt"), "x").expect("파일");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        let registry = registry(&env, &file, &scratch.0);
        registry.add(&text(&home)).expect("더하기");
        let before = pm_infra::fs::listed_names(&home).expect("목록");
        assert_eq!(registry.remove(&text(&home)).expect("빼기"), Vec::<String>::new());
        assert_eq!(registry.load().expect("목록"), Vec::<String>::new());
        assert_eq!(std::fs::read(&file).expect("등록부"), b"[]\n");
        assert_eq!(pm_infra::fs::listed_names(&home).expect("목록"), before);
        assert!(home.join(".project_manager").is_dir());
    }

    #[test]
    fn removing_an_unregistered_path_does_not_rewrite_the_file() {
        let scratch = Scratch::new("unregistered");
        let home = scratch.home("demo");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        let registry = registry(&env, &file, &scratch.0);
        registry.add(&text(&home)).expect("더하기");
        let written = std::fs::read(&file).expect("등록부");
        let modified = std::fs::metadata(&file).expect("자료").modified().expect("시각");
        assert_eq!(registry.remove("never-registered").expect("빼기"), vec![text(&home)]);
        assert_eq!(std::fs::read(&file).expect("등록부"), written);
        assert_eq!(std::fs::metadata(&file).expect("자료").modified().expect("시각"), modified);
    }

    /// 교체가 실패하면 옛 등록부가 그대로 남고 임시 파일도 남지 않는다(Python 의 `os.replace` 갈아 끼우기 대신 쓰기 막힌 폴더).
    #[cfg(unix)]
    #[test]
    fn write_is_an_atomic_replace() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("atomic");
        let home = scratch.home("demo");
        let env = Env::from_pairs([("HOME", "/h")]);
        let folder = scratch.0.join("config");
        let file = folder.join("projects.json");
        let registry = registry(&env, &file, &scratch.0);
        registry.add(&text(&home)).expect("더하기");
        let survivor = std::fs::read(&file).expect("등록부");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).expect("권한");
        if std::fs::write(folder.join("probe"), "x").is_ok() {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("권한");
            eprintln!("권한을 무시하는 사용자라 쓰기 실패를 만들 수 없다 — 건너뜀");
            return;
        }
        let failure = registry.remove(&text(&home)).unwrap_err();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("권한");
        assert_eq!(failure.kind, ErrorKind::InvalidPath);
        assert!(failure.message.starts_with(&format!("등록부를 쓰지 못했다: {} (", text(&file))), "{}", failure.message);
        assert_eq!(std::fs::read(&file).expect("등록부"), survivor);
        assert_eq!(pm_infra::fs::listed_names(&folder).expect("목록"), vec!["projects.json".to_string()]);
    }

    #[test]
    fn a_registry_that_is_not_a_path_list_stops_loudly() {
        let scratch = Scratch::new("shape");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        let cases = [
            (r#"{"projects": []}"#, "등록부는 PM 홈 절대경로 문자열의 배열이어야 한다: "),
            ("[1, 2]", "등록부는 PM 홈 절대경로 문자열의 배열이어야 한다: "),
            ("not json at all", "등록부가 JSON 이 아니다: "),
        ];
        for (payload, head) in cases {
            std::fs::write(&file, payload).expect("등록부");
            let failure = registry(&env, &file, &scratch.0).load().unwrap_err();
            assert_eq!(failure.kind, ErrorKind::InvalidPath, "{payload}");
            assert!(failure.message.starts_with(&format!("{head}{}", text(&file))), "{}", failure.message);
        }
    }

    #[test]
    fn an_unreadable_registry_is_an_error_not_an_empty_list() {
        let scratch = Scratch::new("unreadable");
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        std::fs::write(&file, b"[\"\xff\"]").expect("등록부");
        let failure = registry(&env, &file, &scratch.0).load().unwrap_err();
        assert!(failure.message.starts_with(&format!("등록부를 읽지 못했다: {} ('utf-8' codec", text(&file))), "{}", failure.message);
        std::fs::remove_file(&file).expect("지우기");
        std::fs::create_dir(&file).expect("폴더인 등록부");
        let registry = registry(&env, &file, &scratch.0);
        let listed = registry.load().unwrap_err();
        assert!(listed.message.starts_with(&format!("등록부를 읽지 못했다: {} (", text(&file))), "{}", listed.message);
        let home = scratch.home("demo");
        assert_eq!(registry.add(&text(&home)).unwrap_err().message, listed.message);
    }

    #[cfg(unix)]
    #[test]
    fn odd_entries_are_shown_rejoined() {
        let entries: Vec<String> = ["/x/y/", "rel/z", "", "/", "/a//b/./c"].iter().map(|entry| entry.to_string()).collect();
        assert_eq!(projects_json(&entries).to_string(), concat!(
            r#"{"projects":[{"path":"/x/y","name":"y"},{"path":"rel/z","name":"z"},{"path":".","name":""},"#,
            r#"{"path":"/","name":""},{"path":"/a/b/c","name":"c"}]}"#));
    }

    #[cfg(windows)]
    #[test]
    fn odd_windows_entries_are_shown_rejoined() {
        let entries: Vec<String> = ["C:\\x\\y\\", "C:/a//b/./c", "C:\\"].iter().map(|entry| entry.to_string()).collect();
        assert_eq!(projects_json(&entries), json!({"projects": [
            {"path": "C:\\x\\y", "name": "y"}, {"path": "C:\\a\\b\\c", "name": "c"}, {"path": "C:\\", "name": ""}]}));
    }

    #[test]
    fn windows_entries_compare_without_case_or_separator_differences() {
        assert!(same_entry(Os::Windows, "C:/Work/Demo", "c:\\work\\demo"));
        assert!(!same_entry(Os::Other, "/work/Demo", "/work/demo"));
        assert!(!same_entry(Os::Windows, "C:\\work\\demo", "C:\\work\\demo2"));
    }

    #[test]
    fn the_registry_bytes_are_the_python_json_bytes() {
        let entries = vec!["/홈/a".to_string(), "C:\\x\\\"q\"".to_string(), "\u{1}\u{2028}".to_string()];
        assert_eq!(String::from_utf8(registry_bytes(&entries)).expect("UTF-8"),
                   "[\n  \"/홈/a\",\n  \"C:\\\\x\\\\\\\"q\\\"\",\n  \"\\u0001\u{2028}\"\n]\n");
        assert_eq!(registry_bytes(&[]), b"[]\n");
    }

    /// 같은 프로세스에서 겹친 더하기가 모두 남는다(프로세스 안 잠금).
    #[test]
    fn two_adds_in_one_process_both_stay() {
        let scratch = Arc::new(Scratch::new("concurrent"));
        let homes: Vec<String> = (0..8).map(|index| text(&scratch.home(&format!("h{index}")))).collect();
        let threads: Vec<_> = homes.iter().cloned().map(|home| {
            let scratch = Arc::clone(&scratch);
            std::thread::spawn(move || {
                let env = Env::from_pairs([("HOME", "/h")]);
                let file = scratch.0.join("projects.json");
                registry(&env, &file, &scratch.0).add(&home).expect("더하기");
            })
        }).collect();
        for thread in threads {
            thread.join().expect("스레드");
        }
        let env = Env::from_pairs([("HOME", "/h")]);
        let file = scratch.0.join("projects.json");
        let mut listed = registry(&env, &file, &scratch.0).load().expect("목록");
        listed.sort();
        assert_eq!(listed, homes);
    }
}

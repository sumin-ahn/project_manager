//! 하네스 자식 프로세스의 환경과 실행 예산.
//!
//! 자식 환경은 허용 목록(기본 7키 + Windows 13키 + `LC_` 접두 + 하네스 인증 키)으로만 세운다. 부모에 있는 키만 넣고 이름은 목록의
//! 표기다. 임시 폴더 키가 하나도 없으면 Python `tempfile.gettempdir()` 와 같은 후보·쓰기 확인으로 첫 키를 채우고, 필수 키가 없으면
//! 오류다. 값은 `OsString` 그대로 넘기고 오류 글에는 키 이름만 쓴다. OS 는 인자로 받는다. Windows 이름 비교는 ASCII 대소문자만
//! 무시한다(D1).

use crate::env::Env;
use crate::harness::watchdog::{
    first_event_timeout_default, resolve_harness_profile, stall_retries_default, watchdog_execution_budget, HarnessProfile,
    HARNESS_PROFILES,
};
use crate::process::ChildEnv;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_model_rules::{DELEGATE_IDLE_TIMEOUT_KEY, DELEGATE_TIMEOUT_KEY};
use pm_core::child_env_rules::{
    ENV_ALLOWLIST_BASE, ENV_ALLOWLIST_PREFIXES, ENV_ALLOWLIST_WINDOWS, HARNESS_AUTH_ENV,
    REQUIRED_CHILD_ENV_KEYS_POSIX, REQUIRED_CHILD_ENV_KEYS_WINDOWS, TEMP_ENV_KEYS_POSIX, TEMP_ENV_KEYS_WINDOWS,
};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_pycompat::pyfmt::py_repr_str_list;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `tempfile` 이 보는 환경 변수 후보(차례).
const PYTHON_TEMP_ENV_CANDIDATES: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];
/// `tempfile` 의 Windows 고정 후보(`~` 와 `%SYSTEMROOT%` 는 펼친다).
const PYTHON_TEMP_WINDOWS_USER: &str = "~\\AppData\\Local\\Temp";
const PYTHON_TEMP_WINDOWS_SYSTEM: &str = "%SYSTEMROOT%\\Temp";
const PYTHON_TEMP_WINDOWS_FIXED: [&str; 4] = ["c:\\temp", "c:\\tmp", "\\temp", "\\tmp"];
const PYTHON_TEMP_POSIX_FIXED: [&str; 3] = ["/tmp", "/var/tmp", "/usr/tmp"];
const SYSTEMROOT_VARIABLE: &str = "SYSTEMROOT";
/// 후보 폴더마다 쓰기 확인 이름을 몇 번 바꿔 보는가(`tempfile._get_default_tempdir`).
const TEMP_PROBE_NAMES_PER_DIR: usize = 100;
const TEMP_PROBE_NAME_LENGTH: usize = 8;
const TEMP_PROBE_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const TEMP_PROBE_CONTENT: &[u8] = b"blat";
#[cfg(unix)]
const TEMP_PROBE_MODE: u32 = 0o600;

fn temp_env_keys(os: Os) -> &'static [&'static str] {
    match os {
        Os::Windows => &TEMP_ENV_KEYS_WINDOWS,
        Os::Other => &TEMP_ENV_KEYS_POSIX,
    }
}

fn required_child_env_keys(os: Os) -> &'static [&'static str] {
    match os {
        Os::Windows => &REQUIRED_CHILD_ENV_KEYS_WINDOWS,
        Os::Other => &REQUIRED_CHILD_ENV_KEYS_POSIX,
    }
}

/// `_env_source_value` — 부모 환경에서 키 하나. 같은 이름이 먼저, Windows 는 그다음 ASCII 대소문자를 무시한 이름(D1).
fn env_source_value<'a>(os: Os, source: &'a Env, key: &str) -> Option<&'a OsStr> {
    if let Some((_, value)) = source.iter().find(|(name, _)| *name == key) {
        return Some(value);
    }
    if os != Os::Windows {
        return None;
    }
    source.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value)
}

/// 이름 하나를 넣거나 바꾼다(Python 사전 대입 — 순서는 처음 넣은 자리).
fn set_env(env: &mut ChildEnv, key: &OsStr, value: &OsStr) {
    match env.iter_mut().find(|(name, _)| name == key) {
        Some((_, slot)) => *slot = value.to_os_string(),
        None => env.push((key.to_os_string(), value.to_os_string())),
    }
}

/// 자식 환경에 그 이름이 있는가(정제가 넣은 이름은 목록 표기다).
fn has_key(env: &ChildEnv, key: &str) -> bool {
    env.iter().any(|(name, _)| name == key)
}

/// `build_env(harness, windows=, source=)` — 허용 목록 정제 + 임시 키 채우기 + 필수 키 확인. 바깥 실패(임시 후보 없음, 환경 값 읽기)는
/// 엔진 오류, 필수 키 없음은 안쪽 `DelegateError` 다.
pub fn child_env(os: Os, harness: &str, source: &Env, cwd: &Path) -> Result<Result<ChildEnv, DelegateError>, EngineError> {
    let mut out: ChildEnv = Vec::new();
    let windows_keys: &[&str] = if os == Os::Windows { &ENV_ALLOWLIST_WINDOWS } else { &[] };
    for key in ENV_ALLOWLIST_BASE.iter().chain(windows_keys) {
        if let Some(value) = env_source_value(os, source, key) {
            set_env(&mut out, OsStr::new(key), value);
        }
    }
    for (name, value) in source.iter() {
        if ENV_ALLOWLIST_PREFIXES.iter().any(|prefix| name.as_encoded_bytes().starts_with(prefix.as_bytes())) {
            set_env(&mut out, name, value);
        }
    }
    let auth: &[&str] = HARNESS_AUTH_ENV.iter().find(|(name, _)| *name == harness).map_or(&[], |(_, keys)| keys);
    for key in auth {
        if let Some(value) = env_source_value(os, source, key) {
            set_env(&mut out, OsStr::new(key), value);
        }
    }
    let temp_keys = temp_env_keys(os);
    if !temp_keys.iter().any(|key| has_key(&out, key)) {
        let measured = python_temp_dir(os, source, cwd)?;
        set_env(&mut out, OsStr::new(temp_keys[0]), measured.as_os_str());
    }
    let missing: Vec<&str> = required_child_env_keys(os).iter().copied().filter(|key| !has_key(&out, key)).collect();
    if !missing.is_empty() {
        let detail = missing.iter().map(|key| format!("{key}(부모 env 없음)")).collect::<Vec<_>>().join(", ");
        let platform = if os == Os::Windows { "windows" } else { "posix" };
        return Ok(Err(DelegateError::new(format!(
            "{harness} 위임의 정제 env 에 하네스 필수 키가 없습니다: {detail} · 플랫폼={platform}. 빈 값으로 스폰하면 하네스가 원인 불명으로 \
             죽으므로 여기서 중단합니다."
        ))));
    }
    Ok(Ok(out))
}

/// `%SYSTEMROOT%` 펼치기(Python `ntpath.expandvars` 의 이 한 이름). 값이 없으면 글 그대로다.
fn expand_systemroot(source: &Env) -> String {
    match env_source_value(Os::Windows, source, SYSTEMROOT_VARIABLE) {
        Some(value) => PYTHON_TEMP_WINDOWS_SYSTEM.replace("%SYSTEMROOT%", &value.to_string_lossy()),
        None => PYTHON_TEMP_WINDOWS_SYSTEM.to_string(),
    }
}

/// `tempfile._candidate_tempdir_list` — 환경 변수(비지 않은 값), OS 고정 자리, 마지막 현재 폴더.
fn python_temp_candidates(os: Os, source: &Env, cwd: &Path) -> Result<Vec<OsString>, EngineError> {
    let mut candidates: Vec<OsString> = PYTHON_TEMP_ENV_CANDIDATES
        .iter()
        .filter_map(|name| env_source_value(os, source, name))
        .filter(|value| !value.is_empty())
        .map(OsStr::to_os_string)
        .collect();
    match os {
        Os::Windows => {
            let user = match crate::user_home::expanduser_text(Os::Windows, source, &crate::user_home::SystemPasswd, PYTHON_TEMP_WINDOWS_USER)? {
                crate::user_home::Expansion::Path(path) => path,
                crate::user_home::Expansion::NoHome => PYTHON_TEMP_WINDOWS_USER.to_string(),
            };
            candidates.push(OsString::from(user));
            candidates.push(OsString::from(expand_systemroot(source)));
            candidates.extend(PYTHON_TEMP_WINDOWS_FIXED.iter().map(OsString::from));
        }
        Os::Other => candidates.extend(PYTHON_TEMP_POSIX_FIXED.iter().map(OsString::from)),
    }
    candidates.push(cwd.as_os_str().to_os_string());
    Ok(candidates)
}

/// 쓰기 확인 파일 이름 하나(`tempfile._RandomNameSequence` 와 같은 글자 집합·길이).
fn temp_probe_name() -> Result<String, EngineError> {
    let mut bytes = [0u8; TEMP_PROBE_NAME_LENGTH];
    crate::random::fill_random(&mut bytes)?;
    Ok(bytes.iter().map(|byte| TEMP_PROBE_ALPHABET[usize::from(*byte) % TEMP_PROBE_ALPHABET.len()] as char).collect())
}

/// 후보 폴더에 쓸 수 있는가 — 배타 만들기(0600)·`blat` 쓰기·지우기가 모두 되면 참. 이름이 이미 있으면 다른 이름으로(100번까지),
/// 그 밖의 실패는 그 폴더를 버린다. Windows 는 같은 이름 폴더가 있어 거절되는 경우도 다른 이름으로 간다.
fn temp_dir_is_usable(os: Os, dir: &Path) -> Result<bool, EngineError> {
    use std::io::Write;
    for _ in 0..TEMP_PROBE_NAMES_PER_DIR {
        let candidate = dir.join(temp_probe_name()?);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, TEMP_PROBE_MODE);
        let outcome = match options.open(&candidate) {
            Ok(mut file) => {
                let written = file.write_all(TEMP_PROBE_CONTENT);
                drop(file);
                let removed = std::fs::remove_file(&candidate);
                written.and(removed)
            }
            Err(error) => Err(error),
        };
        match outcome {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) if os == Os::Windows && error.kind() == std::io::ErrorKind::PermissionDenied && dir.is_dir() => continue,
            Err(_) => return Ok(false),
        }
    }
    Ok(false)
}

/// `tempfile.gettempdir()` 손구현 — 후보마다 절대 경로(`os.path.abspath`)로 바꿔 처음 쓰기 확인을 통과한 폴더. 다 실패하면 Python 과
/// 같은 `FileNotFoundError` 글의 엔진 오류다.
pub fn python_temp_dir(os: Os, env: &Env, cwd: &Path) -> Result<PathBuf, EngineError> {
    let candidates = python_temp_candidates(os, env, cwd)?;
    for candidate in &candidates {
        let dir = crate::paths::normalize_absolute(&cwd.join(candidate));
        if temp_dir_is_usable(os, &dir)? {
            return Ok(dir);
        }
    }
    let shown: Vec<String> = candidates.iter().map(|candidate| candidate.to_string_lossy().into_owned()).collect();
    Err(EngineError::new("OS 오류", format!("쓸 수 있는 임시 폴더가 없다: {}", py_repr_str_list(&shown))))
}

/// `harness_profile(home, harness, conf)` — local.conf 덮어쓰기를 푼 프로필. `conf` 가 없으면 그 홈의 local.conf 를 읽고, 읽지 못하면
/// 빈 설정으로 대신하지 않고 오류다(D3). 깨진 시간 값은 R4-05 해소기의 오류다.
pub fn harness_profile(home: &Home, harness: &str, conf: Option<&[(String, String)]>) -> Result<HarnessProfile, EngineError> {
    let owned;
    let conf = match conf {
        Some(conf) => conf,
        None => {
            owned = crate::stores::local_config(home)?;
            &owned
        }
    };
    Ok(resolve_harness_profile(harness, conf, None, Some(DELEGATE_IDLE_TIMEOUT_KEY), Some(DELEGATE_TIMEOUT_KEY))?)
}

/// `_harness_timeout_budget(home, harness, timeout)` — 하네스 한 번 실행+정리의 최악 예산(초, 버림). 첫 이벤트 감시를 선언한 하네스는
/// 노브(재시도 수·첫 이벤트 창)를 읽어 재시도 창을 더한다. 프로필·노브를 읽지 못하면 오류다(D4).
pub fn harness_timeout_budget(home: &Home, env: &Env, harness: &str, timeout: u64) -> Result<u64, EngineError> {
    let profile = harness_profile(home, harness, None)?;
    let (first_event, retries) = if profile.startup_watchdog {
        (Some(first_event_timeout_default(env)?), stall_retries_default(env)?)
    } else {
        (None, 0)
    };
    // 유한한 양의 값들의 합이라 버림 변환만 한다(Python `int(float)`).
    Ok(watchdog_execution_budget(timeout as f64, first_event, retries) as u64)
}

/// `max_declared_execution_path_budget(home)` — 선언 하네스 두 시도(primary + fallback)의 최악 합(초).
pub fn max_declared_execution_path_budget(home: &Home, env: &Env) -> Result<u64, EngineError> {
    let mut budgets = Vec::new();
    for (harness, profile) in HARNESS_PROFILES {
        budgets.push(harness_timeout_budget(home, env, harness, profile.wall_timeout as u64)?);
    }
    Ok(budgets.iter().flat_map(|primary| budgets.iter().map(move |fallback| primary + fallback)).max().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::watchdog::{FIRST_EVENT_TIMEOUT_ENV, STALL_RETRIES_ENV};

    /// 자식 환경의 키 이름(정렬).
    fn env_names(env: &ChildEnv) -> Vec<String> {
        let mut names: Vec<String> = env.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// 자식 환경의 값 하나.
    fn env_value(env: &ChildEnv, key: &str) -> Option<String> {
        env.iter().find(|(name, _)| name == key).map(|(_, value)| value.to_string_lossy().into_owned())
    }

    /// 설정을 읽을 임시 홈.
    fn home() -> (crate::tempdir::TempDir, Home) {
        let dir = crate::tempdir::TempDir::new();
        std::fs::create_dir_all(dir.path().join(".project_manager")).unwrap();
        let home = crate::paths::home_at(dir.path(), None, None).unwrap();
        (dir, home)
    }

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())))
    }

    fn windows_sample() -> Vec<(&'static str, &'static str)> {
        vec![
            ("PATH", r"C:\Windows\system32;C:\Python312"),
            ("TEMP", r"C:\Users\pm\AppData\Local\Temp"),
            ("TMP", r"C:\Users\pm\AppData\Local\Temp"),
            ("SystemRoot", r"C:\Windows"),
            ("SystemDrive", "C:"),
            ("ComSpec", r"C:\Windows\system32\cmd.exe"),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD;.PY"),
            ("USERPROFILE", r"C:\Users\pm"),
            ("APPDATA", r"C:\Users\pm\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\pm\AppData\Local"),
            ("FOO_API_KEY", "leak-me"),
        ]
    }

    fn built(os: Os, harness: &str, source: &Env) -> ChildEnv {
        let dir = crate::tempdir::TempDir::new();
        child_env(os, harness, source, dir.path()).unwrap().unwrap()
    }

    /// Python `test_build_env_allowlist_excludes_foreign_creds`.
    #[test]
    fn allowlist_excludes_foreign_creds() {
        let source = env(&[
            ("FOO_API_KEY", "leak-me"),
            ("PATH", "/usr/bin"),
            ("HOME", "/home/u"),
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C.UTF-8"),
            ("CODEX_HOME", "/iso/codex"),
            ("TMPDIR", "/tmp"),
        ]);
        let out = built(Os::Other, "codex", &source);
        assert_eq!(env_names(&out), ["CODEX_HOME", "HOME", "LANG", "LC_ALL", "PATH", "TMPDIR"]);
        assert_eq!(env_value(&out, "HOME").as_deref(), Some("/home/u"));
        assert_eq!(env_value(&out, "CODEX_HOME").as_deref(), Some("/iso/codex"));
    }

    /// Python `test_build_env_windows_keeps_harness_required_temp_and_system_keys`.
    #[test]
    fn windows_keeps_required_temp_and_system_keys() {
        let sample = windows_sample();
        let out = built(Os::Windows, "opencode", &env(&sample));
        for key in ["TEMP", "TMP", "SystemRoot", "ComSpec", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            let expected = sample.iter().find(|(name, _)| *name == key).unwrap().1;
            assert_eq!(env_value(&out, key).as_deref(), Some(expected), "{key}");
        }
        assert_eq!(env_value(&out, "FOO_API_KEY"), None);
    }

    /// Python `test_build_env_windows_env_names_are_case_insensitive`(S2).
    #[test]
    fn windows_env_names_are_case_insensitive() {
        let upper: Vec<(String, String)> = windows_sample().iter().map(|(name, value)| (name.to_uppercase(), value.to_string())).collect();
        let source = Env::from_pairs(upper);
        let out = built(Os::Windows, "codex", &source);
        assert_eq!(env_value(&out, "SystemRoot").as_deref(), Some(r"C:\Windows"));
        assert_eq!(env_value(&out, "ComSpec").as_deref(), Some(r"C:\Windows\system32\cmd.exe"));
        assert_eq!(env_value(&out, "TEMP").as_deref(), Some(r"C:\Users\pm\AppData\Local\Temp"));
    }

    /// D1: Windows 이름 비교는 ASCII 대소문자만 무시한다(`ſystemRoot` 는 `SystemRoot` 가 아니다).
    #[test]
    fn windows_name_match_is_ascii_only() {
        let mut sample: Vec<(&str, &str)> = windows_sample().into_iter().filter(|(name, _)| *name != "SystemRoot").collect();
        sample.push(("ſystemRoot", r"C:\Windows"));
        let dir = crate::tempdir::TempDir::new();
        let error = child_env(Os::Windows, "codex", &env(&sample), dir.path()).unwrap().unwrap_err();
        assert!(error.message().contains("SystemRoot(부모 env 없음)"), "{}", error.message());
    }

    /// Python `test_build_env_absent_required_key_is_loud_with_reason`.
    #[test]
    fn absent_required_key_is_loud_with_reason() {
        let sample: Vec<(&str, &str)> = windows_sample().into_iter().filter(|(name, _)| *name != "SystemRoot").collect();
        let dir = crate::tempdir::TempDir::new();
        let error = child_env(Os::Windows, "claude", &env(&sample), dir.path()).unwrap().unwrap_err();
        assert_eq!(
            error.message(),
            "claude 위임의 정제 env 에 하네스 필수 키가 없습니다: SystemRoot(부모 env 없음) · 플랫폼=windows. 빈 값으로 스폰하면 하네스가 원인 \
             불명으로 죽으므로 여기서 중단합니다."
        );
        let error = child_env(Os::Other, "codex", &env(&[("HOME", "/h")]), dir.path()).unwrap().unwrap_err();
        assert!(error.message().contains("PATH(부모 env 없음) · 플랫폼=posix"));
    }

    /// Python `test_build_env_fills_temp_from_measurement_when_parent_has_no_temp_name` — 후보 목록 손구현. POSIX 는 TMPDIR 하나를,
    /// Windows 는 TEMP 하나만 채운다. 값은 쓰기 확인을 통과한 첫 후보다.
    #[test]
    fn fills_temp_from_measurement_when_parent_has_no_temp_name() {
        let dir = crate::tempdir::TempDir::new();
        let temp = dir.path().join("t");
        std::fs::create_dir(&temp).unwrap();
        // 임시 키가 자식 허용 목록에 없을 때(부모의 TEMP 는 POSIX 자식에 넘어가지 않는다) 후보로는 쓰인다.
        let source = Env::from_pairs([("PATH", "/usr/bin".into()), ("TEMP", temp.clone().into_os_string())]);
        let out = child_env(Os::Other, "codex", &source, dir.path()).unwrap().unwrap();
        assert_eq!(env_names(&out), ["PATH", "TMPDIR"]);
        assert_eq!(env_value(&out, "TMPDIR"), Some(temp.to_string_lossy().into_owned()));
        let windows = Env::from_pairs([
            ("PATH", OsString::from(r"C:\Windows")),
            ("SystemRoot", OsString::from(r"C:\Windows")),
            ("ComSpec", OsString::from(r"C:\Windows\system32\cmd.exe")),
            ("TMPDIR", temp.clone().into_os_string()),
        ]);
        let out = child_env(Os::Windows, "codex", &windows, dir.path()).unwrap().unwrap();
        assert_eq!(env_value(&out, "TEMP"), Some(temp.to_string_lossy().into_owned()));
        assert_eq!(env_value(&out, "TMP"), None);
    }

    /// `python_temp_dir`: 쓸 수 없는 후보를 건너뛰고, 빈 값은 후보가 아니며, 확인 파일을 남기지 않는다.
    #[cfg(unix)]
    #[test]
    fn python_temp_dir_skips_unusable_candidates() {
        let dir = crate::tempdir::TempDir::new();
        let usable = dir.path().join("usable");
        std::fs::create_dir(&usable).unwrap();
        let source = Env::from_pairs([
            ("TMPDIR", dir.path().join("missing").into_os_string()),
            ("TEMP", OsString::new()),
            ("TMP", usable.clone().into_os_string()),
        ]);
        assert_eq!(python_temp_dir(Os::Other, &source, dir.path()).unwrap(), usable);
        assert_eq!(std::fs::read_dir(&usable).unwrap().count(), 0);
        // 상대 후보는 작업 폴더 기준 절대 경로다.
        let relative = Env::from_pairs([("TMPDIR", "usable")]);
        assert_eq!(python_temp_dir(Os::Other, &relative, dir.path()).unwrap(), usable);
    }

    /// Codex 의 상태 DB 와 로그인은 사용자의 창과 같은 것이어야 한다.
    #[test]
    fn passes_the_codex_places_only_to_codex() {
        let own = ["CODEX_HOME", "CODEX_SQLITE_HOME", "OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"].map(|name| (name, "/custom"));
        let posix_base = vec![("PATH", "/usr/bin"), ("HOME", "/home/u"), ("TMPDIR", "/tmp")];
        for (os, mut full) in [(Os::Other, posix_base), (Os::Windows, windows_sample())] {
            full.extend(own);
            for harness in ["codex", "claude", "opencode"] {
                let out = built(os, harness, &env(&full));
                for (key, value) in own {
                    assert_eq!(env_value(&out, key).as_deref(), (harness == "codex").then_some(value), "{harness} {key}");
                }
            }
        }
    }

    /// OpenCode 의 서비스는 `XDG_STATE_HOME` 아래에 자기 자리를 적는다. 넘기지 않으면 떠 있는 서비스를 찾지 못하고 하나 더 띄운다.
    #[test]
    fn passes_the_opencode_places_only_to_opencode() {
        let xdg = [("XDG_CONFIG_HOME", "/custom/config"), ("XDG_DATA_HOME", "/custom/data"), ("XDG_STATE_HOME", "/custom/state")];
        let unpassed = [("XDG_CACHE_HOME", "/custom/cache")];
        let posix_base = vec![("PATH", "/usr/bin"), ("HOME", "/home/u"), ("TMPDIR", "/tmp")];
        for (os, base) in [(Os::Other, posix_base), (Os::Windows, windows_sample())] {
            let mut full = base.clone();
            full.extend(xdg);
            full.extend(unpassed);
            let out = built(os, "opencode", &env(&full));
            for (key, value) in xdg {
                assert_eq!(env_value(&out, key).as_deref(), Some(value));
            }
            for (key, _) in unpassed {
                assert_eq!(env_value(&out, key), None);
            }
            let empty = built(os, "opencode", &env(&base));
            assert!(xdg.iter().all(|(key, _)| env_value(&empty, key).is_none()));
            for (key, value) in xdg {
                let mut one = base.clone();
                one.push((key, value));
                let only = built(os, "opencode", &env(&one));
                let present: Vec<_> = xdg.iter().filter(|(name, _)| env_value(&only, name).is_some()).map(|(name, _)| *name).collect();
                assert_eq!(present, [key]);
            }
            for harness in ["claude", "codex"] {
                assert_eq!(built(os, harness, &env(&full)), built(os, harness, &env(&base)), "{harness}");
            }
        }
        let mut lower = windows_sample();
        lower.extend([("xdg_config_home", r"C:\cfg"), ("xdg_data_home", r"C:\data")]);
        let out = built(Os::Windows, "opencode", &env(&lower));
        assert_eq!(env_value(&out, "XDG_CONFIG_HOME").as_deref(), Some(r"C:\cfg"));
        assert_eq!(env_value(&out, "XDG_DATA_HOME").as_deref(), Some(r"C:\data"));
    }

    /// Python `test_build_env_platform_key_declarations_stay_consistent`.
    #[test]
    fn platform_key_declarations_stay_consistent() {
        let windows: Vec<&str> = ENV_ALLOWLIST_BASE.iter().chain(ENV_ALLOWLIST_WINDOWS.iter()).copied().collect();
        assert!(TEMP_ENV_KEYS_WINDOWS.iter().all(|key| windows.contains(key)));
        assert!(REQUIRED_CHILD_ENV_KEYS_WINDOWS.iter().all(|key| windows.contains(key)));
        assert!(TEMP_ENV_KEYS_POSIX.iter().all(|key| ENV_ALLOWLIST_BASE.contains(key)));
        assert!(REQUIRED_CHILD_ENV_KEYS_POSIX.iter().all(|key| ENV_ALLOWLIST_BASE.contains(key)));
        assert!(!ENV_ALLOWLIST_WINDOWS.iter().any(|key| ENV_ALLOWLIST_BASE.contains(key)));
    }

    fn knobs(retries: &str, first: &str) -> Env {
        env(&[(STALL_RETRIES_ENV, retries), (FIRST_EVENT_TIMEOUT_ENV, first)])
    }

    /// Python `test_harness_timeout_budget_counts_opencode_retry_windows` — 노브를 못 읽는 갈래는 D4.
    #[test]
    fn harness_timeout_budget_counts_opencode_retry_windows() {
        let (_dir, home) = home();
        let knobs = knobs("2", "90");
        assert_eq!(harness_timeout_budget(&home, &knobs, "codex", 600).unwrap(), 610);
        assert_eq!(harness_timeout_budget(&home, &knobs, "claude", 600).unwrap(), 610);
        assert_eq!(harness_timeout_budget(&home, &knobs, "opencode", 600).unwrap(), 810);
        assert_eq!(harness_timeout_budget(&home, &knobs, "opencode", 30).unwrap(), 40);
    }

    /// D4: 실행 예산 노브가 깨지면 안전 상한 식으로 대신하지 않고 오류다.
    #[test]
    fn budget_with_broken_knob_is_an_error() {
        let (_dir, home) = home();
        let broken = knobs("bogus", "90");
        let error = harness_timeout_budget(&home, &broken, "opencode", 600).unwrap_err();
        assert_eq!(error.kind, "HarnessContractError");
        assert!(max_declared_execution_path_budget(&home, &broken).is_err());
        // 첫 이벤트 감시를 선언하지 않은 하네스는 노브를 읽지 않는다.
        assert_eq!(harness_timeout_budget(&home, &broken, "codex", 600).unwrap(), 610);
    }

    /// Python `test_max_declared_execution_path_budget_counts_both_attempts` 와 `test_declared_wall_backstops_stay_under_harness_bash_cap`
    /// 의 엔진 값.
    #[test]
    fn max_declared_execution_path_budget_counts_both_attempts() {
        let (_dir, home) = home();
        let knobs = knobs("2", "90");
        assert_eq!(max_declared_execution_path_budget(&home, &knobs).unwrap(), 2 * (14400 + 2 * 90 + 3 * 10));
        assert_eq!(max_declared_execution_path_budget(&home, &Env::from_pairs::<&str, &str>([])).unwrap(), 29220);
        let codex = harness_timeout_budget(&home, &knobs, "codex", 3600).unwrap();
        let opencode = harness_timeout_budget(&home, &knobs, "opencode", 14400).unwrap();
        assert_eq!(codex + opencode, 18220);
    }

    /// Python `test_profile_table_covers_every_declared_harness` 의 모르는 하네스 단언과 `test_delegate_legacy_flat_conf_keys_still_honoured`.
    #[test]
    fn unknown_harness_profile_and_legacy_flat_keys() {
        let (_dir, home) = home();
        assert_eq!(harness_profile(&home, "nope", Some(&[])).unwrap().progress_signal, "none");
        let conf = [("delegate.timeout".to_string(), "1234".to_string()), ("delegate.idle_timeout".to_string(), "88".to_string())];
        let profile = harness_profile(&home, "codex", Some(&conf)).unwrap();
        assert_eq!((profile.wall_timeout, profile.idle_timeout), (1234.0, 88.0));
        // conf 를 주지 않으면 그 홈의 local.conf 를 읽는다.
        std::fs::write(&home.local_conf, "harness.codex.wall_timeout = 77\n").unwrap();
        assert_eq!(harness_profile(&home, "codex", None).unwrap().wall_timeout, 77.0);
    }

    /// D3: local.conf 를 읽지 못하면(폴더, UTF-8 아님) 빈 설정으로 대신하지 않고 오류다.
    #[test]
    fn unreadable_local_conf_is_an_error() {
        let (_dir, home) = home();
        std::fs::write(&home.local_conf, b"harness.codex.wall_timeout = \xff\n").unwrap();
        assert!(harness_profile(&home, "codex", None).is_err());
        std::fs::remove_file(&home.local_conf).unwrap();
        std::fs::create_dir(&home.local_conf).unwrap();
        assert!(harness_profile(&home, "codex", None).is_err());
        assert!(harness_timeout_budget(&home, &Env::from_pairs::<&str, &str>([]), "codex", 600).is_err());
    }
}

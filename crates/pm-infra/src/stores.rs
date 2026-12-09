//! 설정·등록부·대여 기록·라운드 읽기 (Python `infra/conf_store.py`·`areas_store.py`·`lease_store.py`·
//! `round_store.py`·`app/round_form.load_rounds` 일부).

use crate::env::Env;
use crate::fs::{read_text, read_text_keep_newlines};
use crate::git::{which, GitRunner};
use crate::paths::{areas_file, leases_file};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::areas_rules::parse_areas_text;
use pm_core::conf_schema;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyfmt::py_strip;
use pm_core::round_form::text_is_pending;
use pm_core::round_rules::{parse_round_filename, safe_ticket_id, Round, RoundsError};
use pm_core::ticket_access::AreaRow;
use std::path::Path;
use std::time::Duration;

// 실패는 Python 이 잡지 않는 예외(traceback, rc 1)에 대응하는 엔진 오류다.

/// 설정 읽기 실패 — 파일을 읽지 못함(`OSError`·`UnicodeDecodeError`)과 막는 구표기 키(`LegacyConfKeyError`).
#[derive(Debug)]
pub enum ConfError {
    Fs(crate::fs::FsError),
    Legacy(conf_schema::LegacyConfKeyError),
}

impl ConfError {
    pub fn type_name(&self) -> &'static str {
        match self {
            ConfError::Fs(error) => error.type_name(),
            ConfError::Legacy(_) => conf_schema::LegacyConfKeyError::TYPE_NAME,
        }
    }
}

impl std::fmt::Display for ConfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfError::Fs(error) => write!(f, "{error}"),
            ConfError::Legacy(error) => write!(f, "{error}"),
        }
    }
}

impl From<ConfError> for EngineError {
    fn from(error: ConfError) -> Self {
        match error {
            ConfError::Fs(error) => error.into(),
            ConfError::Legacy(error) => error.into(),
        }
    }
}

/// `conf_store.load_strict(path)` — 읽기 실패(없음 포함)를 그대로 올린다.
pub fn load_strict(path: &Path) -> Result<conf_schema::ConfResult, crate::fs::FsError> {
    let values = conf_schema::parse(&read_text(path)?);
    let legacy = conf_schema::legacy_keys(&values);
    Ok(conf_schema::ConfResult { values, legacy, path: Some(crate::paths::display(path)) })
}

/// `conf_store.local_config(home)` — 없음·중간이 폴더 아님은 빈 값, 그 밖의 읽기 실패와 막는 구표기 키는 오류.
pub fn local_config(home: &Home) -> Result<Vec<(String, String)>, ConfError> {
    let result = match load_strict(&home.local_conf) {
        Ok(result) => result,
        Err(crate::fs::FsError::Io { error, .. }) if crate::fs::is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(ConfError::Fs(error)),
    };
    conf_schema::assert_no_legacy(&result).map_err(ConfError::Legacy)?;
    Ok(result.values)
}

/// `areas_store._parse_areas(home)` 의 행 목록 — 없음·중간이 폴더 아님은 빈 목록, 그 밖의 읽기 실패는 엔진 오류.
pub fn areas_rows(home: &Home) -> Result<Vec<AreaRow>, EngineError> {
    let af = areas_file(home)?;
    match read_text(&af) {
        Ok(text) => Ok(parse_areas_text(&text).1),
        Err(crate::fs::FsError::Io { error, .. }) if crate::fs::is_absent(&error) => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// `lease_store.leased_sessions` — 읽기·형식 실패는 빈 목록.
fn leased_sessions(path: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    let Ok(text) = String::from_utf8(bytes) else { return Vec::new() };
    let Ok(JValue::Obj(data)) = loads(&text) else { return Vec::new() };
    let rows: &[JValue] = match data.iter().find(|(k, _)| k == "leases").map(|(_, v)| v) {
        None => &[],
        Some(JValue::Arr(rows)) => rows,
        Some(_) => return Vec::new(),
    };
    rows.iter()
        .filter(|row| row.get("state") == Some(&JValue::Str("leased".into())))
        .filter_map(|row| match row.get("session") {
            Some(JValue::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// `lease_store.session_name(home)` — 환경 변수 > 대여 기록 단일 행 > None. UTF-8 이 아닌 값은 엔진 오류.
pub fn session_name(home: &Home, env: &Env) -> Result<Option<String>, EngineError> {
    for key in ["PM_SESSION_NAME", "CLAUDE_SESSION_NAME"] {
        if let Some(value) = env.get(key)?.filter(|v| !v.is_empty()) {
            return Ok(Some(value.to_string()));
        }
    }
    let leased = leased_sessions(&leases_file(home));
    if leased.len() == 1 {
        return Ok(leased.into_iter().next());
    }
    Ok(None)
}

/// `lease_store.user_name(home)` — local.conf `identity.user` > `git config user.email` > None.
pub fn user_name(home: &Home, env: &Env, runner: &dyn GitRunner) -> Result<Option<String>, EngineError> {
    let conf = local_config(home)?;
    if let Some(user) = conf_schema::get(&conf, "identity.user").filter(|u| !u.is_empty()) {
        return Ok(Some(user.to_string()));
    }
    if which("git", env)?.is_none() {
        return Ok(None);
    }
    match runner.run(&home.root, &["config", "user.email"], &[], Some(Duration::from_secs(5))) {
        Ok(o) if o.code == 0 => Ok(Some(py_strip(&o.stdout).to_string()).filter(|s| !s.is_empty())),
        _ => Ok(None),
    }
}

/// 라운드 읽기 실패 — 규약 위반(RoundsError: 조회는 계속)과 그 밖(잡지 않는 예외).
pub enum RoundsLoadError {
    Rounds(RoundsError),
    Engine(EngineError),
}

/// `round_form.load_rounds(tickets_dir, ticket_id)`.
pub fn load_rounds(tickets_dir: &Path, ticket_id: &str) -> Result<Vec<Round>, RoundsLoadError> {
    let id = safe_ticket_id(ticket_id).map_err(RoundsLoadError::Rounds)?;
    let directory = tickets_dir.join("rounds").join(id);
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&directory)
        .map_err(|e| RoundsLoadError::Engine(EngineError::new("OSError", e.to_string())))?;
    let mut names: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    names.sort();
    let mut found = Vec::new();
    for (name, path) in names {
        if name.starts_with('.') {
            continue;
        }
        let parsed = if path.is_file() { parse_round_filename(&name) } else { None };
        let Some((ordinal, role)) = parsed else {
            return Err(RoundsLoadError::Rounds(RoundsError(format!(
                "라운드 디렉터리에 이름 문법을 벗어난 항목: {} (라운드 파일은 `NN-<role>.md` 뿐이다)",
                crate::paths::display(&path)
            ))));
        };
        found.push((ordinal, role, name, path));
    }
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut rounds = Vec::new();
    for (ordinal, role, file_name, path) in found {
        let text = read_text_keep_newlines(&path).map_err(|e| RoundsLoadError::Engine(e.into()))?;
        // 블록 JSON 깊이 초과는 Rust 판만 읽지 못하는 입력이라 엔진 오류다(이름은 파이썬이 자기 한계에서 내는 것).
        let pending = text_is_pending(&role, &text).map_err(|e| {
            let shown = pm_pycompat::pyfmt::py_repr_str(&crate::paths::display(&path));
            RoundsLoadError::Engine(EngineError::new("RecursionError", format!("{e}: {shown}")))
        })?;
        rounds.push(Round { ordinal, role, file_name, text, pending });
    }
    Ok(rounds)
}

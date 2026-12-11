//! 하네스 원문 보존 기록과 엔진 임시 뿌리 (Python `infra/raw_output.py`).
//!
//! 위임·리뷰 실행의 원문 파일 자리(`temp_root`, `raw_storage_paths`), raw 기록 행(시작·마감·정리), 고아 원문 찾기, 기록
//! 주인 프로세스 생존 판정을 맡는다. 기록 쓰기는 기록 옆 잠금(`raw_outputs.json.lock`, 0600) 안에서 읽기·고치기·쓰기를 하고
//! 임시 파일 `raw_outputs.json.tmp` 를 원자 교체한다(`fs::replace_via_temp`).
//!
//! Python 판과 다르게 가는 곳: 객체가 아닌 행과 `started_at` 이 writer 꼴(`+00:00`·`Z`)이 아닌 행은 조용히 빼지 않고
//! 엔진 오류다(D3). 임시 이름은 고정이고 지우기 실패는 `TempLeft` 다(D4). 범위를 넘는 pid(D10)와 생존 판정의 모르는 OS
//! 오류(D11)는 엔진 오류다. 다른 엔진 사본의 기록 찾기(`_peer_engine_records`)는 옮기지 않았다(D12).

use crate::clock::{instant_of, iso_utc_micros, Clock, UtcInstant};
use crate::fs::{exclusive_file_lock, is_absent, is_dir, is_file, read_text, replace_via_temp, FsError};
use crate::paths::{display, resolve_lenient};
use pm_core::exit::{EngineError, PmError};
use pm_core::finish_rules::{parse_utc_iso, UtcStamp};
use pm_core::home::Home;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonError, JsonErrorKind, JsonLayout};
use std::path::{Path, PathBuf};

/// 공유 raw 기록 파일 이름.
pub const RAW_RECORD_FILENAME: &str = "raw_outputs.json";
pub const RAW_RECORD_VERSION: i64 = 1;
/// 미마감 행 보존 날 수(넘으면 빠진다, 경계는 `>`).
pub const RAW_RECORD_UNFINISHED_DAYS: i64 = 30;
/// 마감 행 보존 날 수.
pub const RAW_RECORD_COMPLETED_DAYS: i64 = 90;
pub const RAW_RECORD_MAX_UNFINISHED: usize = 128;
pub const RAW_RECORD_MAX_COMPLETED: usize = 4096;
/// 고아 원문 찾기 대상 이름 접두 — 엔진이 만든 원문만(PM 수작업 산출은 뺀다).
pub const ENGINE_RAW_FILENAME_PREFIXES: [&str; 3] = ["pm_delegate_", "additional_reviewer_", "external_review_"];
/// 실행 종류별 `extra` 가 덮지 못하는 공통 칸(시작·마감이 같은 표를 쓴다).
pub const RAW_RECORD_RESERVED_KEYS: [&str; 14] = [
    "id", "surface", "harness", "model", "role", "attempt", "pid", "started_at", "raw_path", "finished_at", "rc", "elapsed_sec",
    "silence_sec", "finish_note",
];
/// 엔진 임시 뿌리 폴더 이름(`<repo>/.project_manager/.local/tmp`).
pub const TEMP_ROOT_DIRNAME: &str = "tmp";

/// 기록 잠금 파일과 기록·예약 원문 파일의 권한.
const RAW_RECORD_FILE_MODE: u32 = 0o600;
const LOCK_SUFFIX: &str = ".lock";
const TEMP_SUFFIX: &str = ".tmp";
const RECORDS_KEY: &str = "records";
const VERSION_KEY: &str = "version";
const SECONDS_PER_DAY: i128 = 86_400;
const MICROS_PER_SECOND: i128 = 1_000_000;
/// `round(x, 3)` 의 자리 수.
const ROUND_DIGITS: usize = 3;
/// 기록 쓰기 들여쓰기(`json.dumps(indent=2)`) 뒤에 붙이는 끝 줄바꿈.
const RECORD_TRAILING_NEWLINE: &str = "\n";
/// 위임 원문 폴더 이름(`raw_storage` 의 surface).
const DELEGATE_SURFACE: &str = "delegate";
/// Rust 판만 읽지 못하는 JSON(짝 없는 대리 코드)의 엔진 오류 이름.
const UNSUPPORTED_JSON_ERROR: &str = "raw 출력 기록";

/// raw 기록 실패.
#[derive(Debug)]
pub enum RawRecordError {
    /// 마감 충돌 — 그 행에 이미 `finished_at` 이 있다(Python `RawRecordAlreadyFinished`).
    AlreadyFinished(String),
    /// 형식 오류·시작 행 없음(Python `ValueError`).
    Invalid(String),
    /// 기록이 JSON 이 아니다(Python `JSONDecodeError`). 둘째 값은 기록 경로 표시다.
    Json(JsonError, String),
    Engine(EngineError),
}

impl RawRecordError {
    /// Python 예외 이름.
    pub fn type_name(&self) -> &str {
        match self {
            RawRecordError::AlreadyFinished(_) => "RawRecordAlreadyFinished",
            RawRecordError::Invalid(_) => "ValueError",
            RawRecordError::Json(error, _) => json_error_name(error.kind),
            RawRecordError::Engine(error) => &error.kind,
        }
    }
}

impl std::fmt::Display for RawRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RawRecordError::AlreadyFinished(text) | RawRecordError::Invalid(text) => f.write_str(text),
            RawRecordError::Json(error, _) => f.write_str(&error.message),
            RawRecordError::Engine(error) => f.write_str(&error.detail),
        }
    }
}

impl From<RawRecordError> for EngineError {
    fn from(error: RawRecordError) -> Self {
        match error {
            RawRecordError::Engine(error) => error,
            RawRecordError::Json(json, path) => {
                EngineError::new(json_error_name(json.kind), json.message).caused_by(format!("기록 파일: {path}"))
            }
            other => EngineError::new(other.type_name().to_string(), other.to_string()),
        }
    }
}

/// JSON 읽기 실패의 Python 예외 이름. 깊이 초과와 짝 없는 대리 코드는 Rust 판만 읽지 못하는 입력이다.
fn json_error_name(kind: JsonErrorKind) -> &'static str {
    match kind {
        JsonErrorKind::Invalid => "JSONDecodeError",
        JsonErrorKind::TooDeep => "RecursionError",
        JsonErrorKind::LoneSurrogate => UNSUPPORTED_JSON_ERROR,
    }
}

impl From<EngineError> for RawRecordError {
    fn from(error: EngineError) -> Self {
        RawRecordError::Engine(error)
    }
}

impl From<FsError> for RawRecordError {
    fn from(error: FsError) -> Self {
        RawRecordError::Engine(error.into())
    }
}

/// 시작 행의 칸.
pub struct RawStart<'a> {
    pub surface: &'a str,
    pub harness: &'a str,
    pub model: &'a str,
    pub role: &'a str,
    pub raw_path: &'a Path,
    pub attempt: &'a str,
    pub extra: &'a [(String, JValue)],
}

/// 마감 관측치.
pub struct RawFinish<'a> {
    pub rc: i32,
    pub elapsed_sec: f64,
    pub silence_sec: Option<f64>,
    pub finish_note: Option<&'a str>,
    pub extra: &'a [(String, JValue)],
}

/// 기록이 가리키지 않는 엔진 명명 원문(읽기만, 지우지 않는다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanRawSummary {
    pub count: usize,
    pub total_bytes: u64,
    pub paths: Vec<PathBuf>,
}

// ── 자리 ────────────────────────────────────────────────────────────────

/// `temp_root(repo)` — 그 clone 의 엔진 임시 뿌리 `<repo>/.project_manager/.local/tmp`(없으면 만든다).
pub fn temp_root(repo: &Path) -> Result<PathBuf, FsError> {
    let root = repo.join(".project_manager").join(".local").join(TEMP_ROOT_DIRNAME);
    std::fs::create_dir_all(&root).map_err(|error| FsError::io(error, &root))?;
    Ok(root)
}

/// `raw_storage_paths(repo, surface, output_dir)` — (원문 폴더, 기록 파일). `output_dir` 를 주면 둘 다 그 폴더다. 대상 저장소에
/// `.project_manager` 폴더가 없으면 임시 자리로 바꾸지 않고 `ValueError` 다.
pub fn raw_storage_paths(repo: &Path, surface: &str, output_dir: Option<&Path>) -> Result<(PathBuf, PathBuf), EngineError> {
    if let Some(base) = output_dir {
        return Ok((base.to_path_buf(), base.join(RAW_RECORD_FILENAME)));
    }
    if !is_dir(&repo.join(".project_manager"))? {
        return Err(EngineError::new(
            "ValueError",
            format!(
                "raw 저장 위치를 해소하지 못했습니다 — 대상 저장소에 .project_manager 가 없습니다: {}. 위임 raw 출력과 라운드 기록은 \
                 보존 대상이라 임시 위치로 대체하지 않습니다. PM 홈이나 그 lease 에 등록된 슬롯에서 실행하고, 직전에 'PM 홈 해소 실패' \
                 경고가 있었다면 슬롯 대여 기록을 먼저 복구하세요. PM 홈이 아닌 저장소를 대상으로 삼는 실행이면 --output-dir <DIR> 로 \
                 저장 위치를 명시하세요.",
                display(repo)
            ),
        ));
    }
    let local = repo.join(".project_manager").join(".local");
    Ok((local.join(surface), local.join(RAW_RECORD_FILENAME)))
}

/// `_raw_storage(home, output_dir)` — 위임 원문 자리를 소유 PM 홈(`home.local_dir` 의 두 단계 위)에서 정한다.
pub fn raw_storage(home: &Home, output_dir: Option<&Path>) -> Result<(PathBuf, PathBuf), EngineError> {
    raw_storage_paths(&crate::paths::local_owner_root(home), DELEGATE_SURFACE, output_dir)
}

/// 기록 옆 잠금 파일 `<기록 이름>.lock`.
fn raw_lock_path(record_path: &Path) -> PathBuf {
    suffixed(record_path, LOCK_SUFFIX)
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// 기록 잠금(0600) 안에서 `body` 를 돌린다.
fn with_raw_lock<T>(record_path: &Path, body: impl FnOnce() -> Result<T, RawRecordError>) -> Result<T, RawRecordError> {
    match exclusive_file_lock(&raw_lock_path(record_path), RAW_RECORD_FILE_MODE, || Ok(body())) {
        Ok(result) => result,
        Err(PmError::Engine(error)) => Err(RawRecordError::Engine(error)),
        // 잠금 함수는 거절을 만들지 않는다(몸통의 실패는 위 `Ok` 안에 있다).
        Err(PmError::Reject(text)) => Err(RawRecordError::Engine(EngineError::new("RuntimeError", text))),
    }
}

// ── 읽기·쓰기 ───────────────────────────────────────────────────────────

/// 빈 기록 `{"version": 1, "records": []}`.
fn empty_record() -> JValue {
    JValue::Obj(vec![(VERSION_KEY.into(), JValue::Int(RAW_RECORD_VERSION.into())), (RECORDS_KEY.into(), JValue::Arr(Vec::new()))])
}

/// `_read_raw_records` — 없음(없는 경로·중간이 폴더 아님)만 빈 기록이다. JSON 아님, 최상위가 객체 아님, `records` 가 배열 아님,
/// 객체가 아닌 행, writer 꼴이 아닌 `started_at` 은 오류다(D3).
fn read_raw_records(record_path: &Path) -> Result<JValue, RawRecordError> {
    let text = match read_text(record_path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(empty_record()),
        Err(error) => return Err(error.into()),
    };
    let shown = display(record_path);
    let data = loads(&text).map_err(|error| RawRecordError::Json(error, shown.clone()))?;
    let Some(JValue::Arr(rows)) = data.get(RECORDS_KEY) else {
        return Err(RawRecordError::Invalid(format!("raw 출력 기록 형식 오류: {shown}")));
    };
    for (index, row) in rows.iter().enumerate() {
        if !matches!(row, JValue::Obj(_)) || parse_raw_time(row.get("started_at")).is_none() {
            return Err(RawRecordError::Invalid(format!("raw 출력 기록 형식 오류: {shown} records[{index}]")));
        }
    }
    Ok(data)
}

/// `_write_raw_records` — 들여쓰기 2 와 끝 줄바꿈, 권한 0600. 부모 폴더를 만든다. 기록 잠금을 쥔 채로 부른다.
fn write_raw_records(record_path: &Path, raw_data: &JValue) -> Result<(), FsError> {
    if let Some(parent) = record_path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    let payload = dumps(raw_data, JsonLayout::Indent2) + RECORD_TRAILING_NEWLINE;
    replace_via_temp(record_path, &suffixed(record_path, TEMP_SUFFIX), payload.as_bytes(), RAW_RECORD_FILE_MODE)
}

/// 기록 잠금 안에서 읽어 그대로 다시 쓴다(두 판 대조 구동기의 다시 쓰기 사례 전용). 고정 임시 이름 쓰기는 잠금 안에서만 일어난다.
pub fn rewrite_raw_records(record_path: &Path) -> Result<(), RawRecordError> {
    with_raw_lock(record_path, || Ok(write_raw_records(record_path, &read_raw_records(record_path)?)?))
}

/// `_parse_raw_time` — writer 꼴 UTC 시각(`+00:00`·`Z`, 소수 0~6자리)만 읽는다.
pub fn parse_raw_time(value: Option<&JValue>) -> Option<UtcStamp> {
    value.and_then(JValue::as_str).and_then(parse_utc_iso)
}

/// 객체 칸 넣기 — 이미 있는 키는 그 자리에서 값만 바뀐다(Python dict 대입).
fn set_key(object: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    match object.iter_mut().find(|(name, _)| name == key) {
        Some((_, slot)) => *slot = value,
        None => object.push((key.to_string(), value)),
    }
}

fn object_mut(value: &mut JValue) -> &mut Vec<(String, JValue)> {
    match value {
        JValue::Obj(pairs) => pairs,
        // 읽기가 최상위와 행이 객체임을 이미 확인했다.
        _ => unreachable!("raw 기록 최상위와 행은 객체로 확인됐다"),
    }
}

/// 기록의 `records` 배열(읽기가 확인한 뒤).
fn records_mut(raw_data: &mut JValue) -> &mut Vec<JValue> {
    match object_mut(raw_data).iter_mut().find(|(key, _)| key == RECORDS_KEY) {
        Some((_, JValue::Arr(rows))) => rows,
        _ => unreachable!("records 배열은 읽기가 확인했다"),
    }
}

fn reserved(key: &str) -> bool {
    RAW_RECORD_RESERVED_KEYS.contains(&key)
}

fn is_finished(row: &JValue) -> bool {
    !matches!(row.get("finished_at"), None | Some(JValue::Null))
}

fn started_key(row: &JValue) -> &str {
    row.get("started_at").and_then(JValue::as_str).unwrap_or("")
}

/// 두 순간의 차가 `days` 일을 넘는가(`current - started > timedelta(days)`).
fn older_than(current: UtcInstant, started: UtcInstant, days: i64) -> bool {
    let micros = |at: UtcInstant| i128::from(at.secs) * MICROS_PER_SECOND + i128::from(at.micros);
    micros(current) - micros(started) > i128::from(days) * SECONDS_PER_DAY * MICROS_PER_SECOND
}

/// `_prune_raw_records` — 미마감은 30일, 마감은 90일을 넘으면 빼고, 각각 최근 128·4,096개까지 남긴 뒤 `started_at` 글 차례로
/// 다시 늘어놓는다. 행은 읽기가 확인한 꼴이다.
fn prune_raw_records(records: Vec<JValue>, current: UtcInstant) -> Vec<JValue> {
    let mut unfinished = Vec::new();
    let mut completed = Vec::new();
    for row in records {
        let Some(started) = parse_raw_time(row.get("started_at")) else { continue };
        let finished = is_finished(&row);
        let limit = if finished { RAW_RECORD_COMPLETED_DAYS } else { RAW_RECORD_UNFINISHED_DAYS };
        if older_than(current, instant_of(&started), limit) {
            continue;
        }
        if finished { completed.push(row) } else { unfinished.push(row) }
    }
    // Python `sorted(..., reverse=True)` 처럼 같은 키는 원래 차례를 지킨다(안정 정렬).
    unfinished.sort_by(|a, b| started_key(b).cmp(started_key(a)));
    unfinished.truncate(RAW_RECORD_MAX_UNFINISHED);
    completed.sort_by(|a, b| started_key(b).cmp(started_key(a)));
    completed.truncate(RAW_RECORD_MAX_COMPLETED);
    let mut kept: Vec<JValue> = unfinished.into_iter().chain(completed).collect();
    kept.sort_by(|a, b| started_key(a).cmp(started_key(b)));
    kept
}

/// `round(float(x), 3)` — 소수 셋째 자리 글로 적고 다시 읽는다(Python `round` 와 같은 값, 설계 실측 8).
fn round3(value: f64) -> f64 {
    format!("{value:.ROUND_DIGITS$}").parse().unwrap_or(value)
}

/// `str(path.resolve())` — 상대 경로는 현재 폴더 기준.
fn resolved_text(path: &Path) -> Result<String, EngineError> {
    let absolute = std::path::absolute(path).map_err(|error| EngineError::from(FsError::io(error, path)))?;
    Ok(display(&resolve_lenient(&absolute)?))
}

// ── 시작·마감·조회 ──────────────────────────────────────────────────────

/// `start_raw_record` — 자식 실행 전에 미마감 행을 잠금 안에서 등록하고 행 id(uuid4 16진)를 돌려준다. 예약 키는 `extra` 로 덮이지
/// 않는다.
pub fn start_raw_record(record_path: &Path, start: &RawStart, clock: &dyn Clock) -> Result<String, RawRecordError> {
    let current = clock.now();
    let record_id = crate::random::uuid4_hex()?;
    let mut row = vec![
        ("id".to_string(), JValue::Str(record_id.clone())),
        ("surface".into(), JValue::Str(start.surface.into())),
        ("harness".into(), JValue::Str(start.harness.into())),
        ("model".into(), JValue::Str(start.model.into())),
        ("role".into(), JValue::Str(start.role.into())),
        ("attempt".into(), JValue::Str(start.attempt.into())),
        ("pid".into(), JValue::Int(std::process::id().into())),
        ("started_at".into(), JValue::Str(iso_utc_micros(current))),
        ("raw_path".into(), JValue::Str(resolved_text(start.raw_path)?)),
    ];
    for (key, value) in start.extra {
        if !reserved(key) {
            set_key(&mut row, key, value.clone());
        }
    }
    with_raw_lock(record_path, || {
        let mut raw_data = read_raw_records(record_path)?;
        let mut records = std::mem::take(records_mut(&mut raw_data));
        records.push(JValue::Obj(row));
        set_key(object_mut(&mut raw_data), VERSION_KEY, JValue::Int(RAW_RECORD_VERSION.into()));
        *records_mut(&mut raw_data) = prune_raw_records(records, current);
        write_raw_records(record_path, &raw_data)?;
        Ok(())
    })?;
    Ok(record_id)
}

/// `finish_raw_record` — 같은 행에 마감 관측치를 넣는다. 시작 행이 없으면 `Invalid`, 이미 마감됐으면 `AlreadyFinished` 이고 아무것도
/// 쓰지 않는다.
pub fn finish_raw_record(record_path: &Path, record_id: &str, finish: &RawFinish, clock: &dyn Clock) -> Result<(), RawRecordError> {
    let current = clock.now();
    with_raw_lock(record_path, || {
        let mut raw_data = read_raw_records(record_path)?;
        let rows = records_mut(&mut raw_data);
        let Some(row) = rows.iter_mut().find(|row| row.get("id").and_then(JValue::as_str) == Some(record_id)) else {
            return Err(RawRecordError::Invalid(format!("raw 출력 기록에 시작 항목 없음: {record_id}")));
        };
        if is_finished(row) {
            return Err(RawRecordError::AlreadyFinished(format!("raw 출력 기록 항목은 이미 마감됨: {record_id}")));
        }
        let pairs = object_mut(row);
        set_key(pairs, "finished_at", JValue::Str(iso_utc_micros(current)));
        set_key(pairs, "rc", JValue::Int(finish.rc.into()));
        set_key(pairs, "elapsed_sec", JValue::Float(round3(finish.elapsed_sec)));
        set_key(pairs, "silence_sec", finish.silence_sec.map_or(JValue::Null, |value| JValue::Float(round3(value))));
        if let Some(note) = finish.finish_note {
            set_key(pairs, "finish_note", JValue::Str(note.into()));
        }
        for (key, value) in finish.extra {
            if !reserved(key) {
                set_key(pairs, key, value.clone());
            }
        }
        let records = std::mem::take(rows);
        *records_mut(&mut raw_data) = prune_raw_records(records, current);
        write_raw_records(record_path, &raw_data)?;
        Ok(())
    })
}

/// `raw_records` — 행을 `started_at` 최신 차례로. `lock` 이 거짓이면 잠금 없이 읽는다(교체가 원자라 옛·새 파일 하나를 본다).
pub fn raw_records(record_path: &Path, unfinished_only: bool, lock: bool) -> Result<Vec<JValue>, RawRecordError> {
    let raw_data = if lock { with_raw_lock(record_path, || read_raw_records(record_path))? } else { read_raw_records(record_path)? };
    let mut rows: Vec<JValue> = match raw_data {
        JValue::Obj(pairs) => pairs.into_iter().find(|(key, _)| key == RECORDS_KEY).map(|(_, value)| value),
        _ => None,
    }
    .and_then(|value| if let JValue::Arr(rows) = value { Some(rows) } else { None })
    .unwrap_or_default();
    rows.retain(|row| !unfinished_only || !is_finished(row));
    rows.sort_by(|a, b| started_key(b).cmp(started_key(a)));
    Ok(rows)
}

/// `scan_orphan_raw_files` — 주어진 폴더(같은 것은 한 번)의 일반 파일 가운데 엔진 이름 접두이고 기록의 어느 `raw_path`(마감
/// 여부와 상관없이)도 가리키지 않는 것을 이름 차례로 센다. 지우지 않는다.
pub fn scan_orphan_raw_files(base_dirs: &[PathBuf], record_path: &Path) -> Result<OrphanRawSummary, RawRecordError> {
    let mut referenced = std::collections::HashSet::new();
    for row in raw_records(record_path, false, true)? {
        if let Some(JValue::Str(path)) = row.get("raw_path") {
            referenced.insert(resolved_text(Path::new(path))?);
        }
    }
    let mut seen: Vec<&PathBuf> = Vec::new();
    for base in base_dirs {
        if !seen.contains(&base) {
            seen.push(base);
        }
    }
    let mut orphans = Vec::new();
    for base in seen {
        if !is_dir(base)? {
            continue;
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(base).map_err(|error| FsError::io(error, base))? {
            let entry = entry.map_err(|error| FsError::io(error, base))?;
            entries.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path) in entries {
            if !is_file(&path)? || !ENGINE_RAW_FILENAME_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
                continue;
            }
            if referenced.contains(&resolved_text(&path)?) {
                continue;
            }
            orphans.push(path);
        }
    }
    let mut total_bytes = 0u64;
    for path in &orphans {
        total_bytes += std::fs::metadata(path).map_err(|error| FsError::io(error, path))?.len();
    }
    Ok(OrphanRawSummary { count: orphans.len(), total_bytes, paths: orphans })
}

// ── 예약 원문 ───────────────────────────────────────────────────────────

/// `_reserve_raw_output` — 실행 전 기록이 가리킬 원문 파일 `pm_delegate_<harness>_<pid>_<uuid>.txt` 를 배타 생성(0600)으로 먼저
/// 차지한다. 이미 있으면 `FileExistsError` 엔진 오류다.
pub fn reserve_raw_output(home: &Home, harness: &str, output_dir: Option<&Path>) -> Result<PathBuf, EngineError> {
    let (base_dir, _record_path) = raw_storage(home, output_dir)?;
    std::fs::create_dir_all(&base_dir).map_err(|error| FsError::io(error, &base_dir))?;
    let dest = base_dir.join(format!("pm_delegate_{harness}_{}_{}.txt", std::process::id(), crate::random::uuid4_hex()?));
    create_exclusive(&dest)?;
    Ok(dest)
}

/// 0600 배타 생성(빈 파일).
fn create_exclusive(path: &Path) -> Result<(), FsError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, RAW_RECORD_FILE_MODE);
    options.open(path).map(drop).map_err(|error| FsError::io(error, path))
}

/// `_write_reserved_raw` — 먼저 차지한 원문 파일을 비우고 다시 쓴다(같은 파일·권한 유지, 줄 끝 번역 없음).
pub fn write_reserved_raw(dest: &Path, content: &str) -> Result<(), FsError> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dest)
        .map_err(|error| FsError::io(error, dest))?;
    file.write_all(content.as_bytes()).map_err(|error| FsError::io(error, dest))
}

// ── 생존 판정 ───────────────────────────────────────────────────────────

/// Windows `ERROR_INVALID_PARAMETER` — 그런 pid 가 없다.
const WINDOWS_NO_SUCH_PROCESS: u32 = 87;
/// Windows `ERROR_ACCESS_DENIED` — 프로세스는 있다.
const WINDOWS_ACCESS_DENIED: u32 = 5;

/// `OpenProcess` 결과(판정 함수의 입력).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowsOpen {
    /// 핸들을 얻었다. 값은 닫기의 실패 번호(성공이면 None).
    Handle { close_error: Option<u32> },
    /// NULL 과 `GetLastError` 번호.
    Failed(u32),
}

/// Windows 생존 판정 — 87 은 없음, 5 는 있음, 핸들을 얻고 닫았으면 있음. 그 밖의 번호와 닫기 실패는 엔진 오류다(D11).
#[cfg_attr(not(windows), allow(dead_code))]
fn judge_windows(pid: u32, open: WindowsOpen) -> Result<bool, EngineError> {
    match open {
        WindowsOpen::Handle { close_error: None } => Ok(true),
        WindowsOpen::Handle { close_error: Some(code) } => {
            Err(EngineError::new("OSError", format!("[WinError {code}] 프로세스 핸들을 닫지 못했다 (pid {pid})")))
        }
        WindowsOpen::Failed(WINDOWS_NO_SUCH_PROCESS) => Ok(false),
        WindowsOpen::Failed(WINDOWS_ACCESS_DENIED) => Ok(true),
        WindowsOpen::Failed(code) => Err(EngineError::new("OSError", format!("[WinError {code}] OpenProcess 실패 (pid {pid})"))),
    }
}

/// POSIX 생존 판정 — `kill(pid, 0)` 성공이나 EPERM 은 있음, ESRCH 는 없음, 그 밖의 번호는 엔진 오류다(D11).
#[cfg(unix)]
fn judge_posix(result: std::io::Result<()>) -> Result<bool, EngineError> {
    match result {
        Ok(()) => Ok(true),
        Err(error) => match error.raw_os_error() {
            Some(crate::unix_sys::ESRCH) => Ok(false),
            Some(crate::unix_sys::EPERM) => Ok(true),
            _ => Err(EngineError::new(crate::fs::io_type_name(&error), crate::fs::os_error_text(&error))),
        },
    }
}

/// `pid_is_alive` — 프로세스를 끝내지 않고 있는지만 본다. 정수(참거짓 아님)이고 0 보다 큰 값만 pid 로 보고 그 밖은 거짓이다.
/// OS 의 pid 범위(Unix `i32`, Windows `u32`)를 넘는 값은 `OverflowError` 다(D10).
pub fn pid_is_alive(pid: Option<&JValue>) -> Result<bool, EngineError> {
    let value = match pid {
        Some(JValue::Int(value)) if *value > 0 => *value,
        Some(JValue::BigInt(text)) if !text.starts_with('-') => i128::MAX,
        _ => return Ok(false),
    };
    os_pid_is_alive(value)
}

#[cfg(unix)]
fn os_pid_is_alive(value: i128) -> Result<bool, EngineError> {
    let pid = libc::pid_t::try_from(value)
        .map_err(|_| EngineError::new("OverflowError", "signed integer is greater than maximum"))?;
    judge_posix(crate::unix_sys::kill_probe(pid))
}

#[cfg(windows)]
fn os_pid_is_alive(value: i128) -> Result<bool, EngineError> {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let pid = u32::try_from(value).map_err(|_| EngineError::new("OverflowError", "signed integer is greater than maximum"))?;
    // SAFETY: 값 인자만 넘긴다. 돌려받은 핸들은 아래에서 한 번 닫는다.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let open = if handle.is_null() {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
        WindowsOpen::Failed(code)
    } else {
        // SAFETY: OpenProcess 가 준 유효한 핸들을 한 번 닫는다.
        let closed = unsafe { CloseHandle(handle) };
        let close_error = (closed == 0).then(|| std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32);
        WindowsOpen::Handle { close_error }
    };
    judge_windows(pid, open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedUtcClock;
    use crate::tempdir::TempDir;

    /// 설계 T0·T1(2026-12-11 01:02:03.000000, 01:02:04.500000 UTC).
    const T0: UtcInstant = UtcInstant { secs: 1_796_950_923, micros: 0 };
    const T1: UtcInstant = UtcInstant { secs: 1_796_950_924, micros: 500_000 };
    const DAY: i64 = 86_400;

    fn at(instant: UtcInstant) -> FixedUtcClock {
        FixedUtcClock(instant)
    }

    fn start(record: &Path, model: &str, raw_path: &Path, extra: &[(String, JValue)], now: UtcInstant) -> String {
        let start = RawStart { surface: "delegate", harness: "codex", model, role: "developer", raw_path, attempt: "primary", extra };
        start_raw_record(record, &start, &at(now)).unwrap()
    }

    fn finish(record: &Path, id: &str, rc: i32, note: Option<&str>, extra: &[(String, JValue)], now: UtcInstant) -> Result<(), RawRecordError> {
        let finish = RawFinish { rc, elapsed_sec: 1.0, silence_sec: None, finish_note: note, extra };
        finish_raw_record(record, id, &finish, &at(now))
    }

    fn rows(record: &Path) -> Vec<JValue> {
        match loads(&std::fs::read_to_string(record).unwrap()).unwrap().get("records") {
            Some(JValue::Arr(rows)) => rows.clone(),
            other => panic!("records 없음: {other:?}"),
        }
    }

    fn text(value: &str) -> JValue {
        JValue::Str(value.into())
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn now_instant() -> UtcInstant {
        crate::clock::SystemClock.now()
    }

    fn back(instant: UtcInstant, seconds: i64) -> UtcInstant {
        UtcInstant { secs: instant.secs - seconds, micros: instant.micros }
    }

    fn home_at_root(root: &Path) -> Home {
        Home {
            root: root.to_path_buf(),
            board_root: root.join(".project_manager").join("board"),
            local_dir: root.join(".project_manager").join(".local"),
            local_conf: root.join(".project_manager").join("local.conf"),
        }
    }

    /// Python 측정 `raw.start.bytes`·`raw.finish.bytes` 와 같은 바이트(pid·id·경로만 바뀜). 예약 키는 `extra` 로 덮이지 않는다.
    #[test]
    fn start_and_finish_record_preserve_audit_fields() {
        let d = TempDir::new();
        let record = d.path().join("raw").join(RAW_RECORD_FILENAME);
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let raw = d.path().join("raw").join("a.txt");
        std::fs::write(&raw, "x").unwrap();
        // 원문 경로가 링크면 링크를 푼 절대 경로를 적는다(Python 측정은 첫 행에 링크를 준다).
        #[cfg(unix)]
        let first_raw = {
            let link = d.path().join("raw").join("link.txt");
            std::os::unix::fs::symlink(&raw, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let first_raw = raw.clone();
        let weird = "한글 \u{1F600} \x7f \x01 \"q\" \\ é\u{2028}";
        let extra = [
            ("ticket".to_string(), text("T-1")),
            ("note".to_string(), text(weird)),
            ("id".to_string(), text("덮기")),
            ("finished_at".to_string(), text("x")),
            ("z".to_string(), JValue::Float(1.5)),
        ];
        let id1 = start(&record, "m", &first_raw, &extra, T0);
        let start2 = RawStart { surface: "external-review", harness: "claude", model: "m2", role: "reviewer", raw_path: &raw, attempt: "primary", extra: &[] };
        let id2 = start_raw_record(&record, &start2, &at(T1)).unwrap();
        let finish1 = RawFinish {
            rc: 3,
            elapsed_sec: 1.0005,
            silence_sec: None,
            finish_note: Some("수동"),
            extra: &[("note".into(), text("바뀜")), ("usage".into(), JValue::Obj(vec![("in".into(), JValue::Int(1))])), ("rc".into(), JValue::Int(99))],
        };
        finish_raw_record(&record, &id1, &finish1, &at(T1)).unwrap();
        let finish2 = RawFinish { rc: 0, elapsed_sec: 0.0625, silence_sec: Some(2.675), finish_note: None, extra: &[] };
        finish_raw_record(&record, &id2, &finish2, &at(T1)).unwrap();
        let pid = std::process::id();
        let raw_shown = display(&raw);
        let expected = format!(
            "{{\n  \"version\": 1,\n  \"records\": [\n    {{\n      \"id\": \"{id1}\",\n      \"surface\": \"delegate\",\n      \"harness\": \"codex\",\n      \"model\": \"m\",\n      \"role\": \"developer\",\n      \"attempt\": \"primary\",\n      \"pid\": {pid},\n      \"started_at\": \"2026-12-11T01:02:03.000000+00:00\",\n      \"raw_path\": {raw_json},\n      \"ticket\": \"T-1\",\n      \"note\": \"바뀜\",\n      \"z\": 1.5,\n      \"finished_at\": \"2026-12-11T01:02:04.500000+00:00\",\n      \"rc\": 3,\n      \"elapsed_sec\": 1.0,\n      \"silence_sec\": null,\n      \"finish_note\": \"수동\",\n      \"usage\": {{\n        \"in\": 1\n      }}\n    }},\n    {{\n      \"id\": \"{id2}\",\n      \"surface\": \"external-review\",\n      \"harness\": \"claude\",\n      \"model\": \"m2\",\n      \"role\": \"reviewer\",\n      \"attempt\": \"primary\",\n      \"pid\": {pid},\n      \"started_at\": \"2026-12-11T01:02:04.500000+00:00\",\n      \"raw_path\": {raw_json},\n      \"finished_at\": \"2026-12-11T01:02:04.500000+00:00\",\n      \"rc\": 0,\n      \"elapsed_sec\": 0.062,\n      \"silence_sec\": 2.675\n    }}\n  ]\n}}\n",
            raw_json = pm_pycompat::pyjson::dumps_str(&raw_shown),
        );
        assert_eq!(std::fs::read_to_string(&record).unwrap(), expected);
        // 시작 직후의 비 ASCII·제어 문자 이스케이프(0x20 아래만)는 Python `raw.start.bytes` 의 note 줄과 같다.
        let other = d.path().join("other.json");
        start(&other, "m", &raw, &extra[..2], T0);
        assert!(std::fs::read_to_string(&other).unwrap().contains("      \"note\": \"한글 \u{1F600} \x7f \\u0001 \\\"q\\\" \\\\ é\u{2028}\"\n"));
    }

    #[test]
    fn claude_and_codex_usage_shapes_coexist_and_survive_prune_round_trip() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let now = now_instant();
        let claude_usage = loads(r#"{"input": 4, "cache_creation": 1204, "cache_read": 26079, "output": 311}"#).unwrap();
        let codex_usage = loads(r#"{"input": 12481, "cached_input": 9600, "cache_write_input": 0, "output": 105, "reasoning_output": 92}"#).unwrap();
        let claude = start(&record, "opus", &d.path().join("claude.txt"), &[], now);
        finish(&record, &claude, 0, None, &[("usage".into(), claude_usage.clone())], now).unwrap();
        let codex = start(&record, "gpt-x", &d.path().join("codex.txt"), &[], now);
        finish(&record, &codex, 0, None, &[("usage".into(), codex_usage.clone())], now).unwrap();
        start(&record, "opus", &d.path().join("third.txt"), &[], now);
        let found = raw_records(&record, false, true).unwrap();
        let by_id = |id: &str| found.iter().find(|row| row.get("id") == Some(&text(id))).cloned().unwrap();
        assert_eq!(by_id(&claude).get("usage"), Some(&claude_usage));
        assert_eq!(by_id(&codex).get("usage"), Some(&codex_usage));
        assert_eq!(found.len(), 3);
    }

    /// 예약 표가 시작·마감이 쓰는 공통 칸을 모두 담고, 시작 `extra` 는 마감 전용 칸을 심지 못한다.
    #[test]
    fn reserved_key_table_covers_every_common_schema_field() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let spoof = [
            ("finished_at".to_string(), text("2026-01-01T00:00:00+00:00")),
            ("rc".to_string(), JValue::Int(0)),
            ("surface".to_string(), text("spoofed")),
            ("ticket".to_string(), text("T-0600")),
        ];
        let id = start(&record, "gpt-x", &d.path().join("raw.txt"), &spoof, T0);
        let row = rows(&record).remove(0);
        assert_eq!(row.get("surface"), Some(&text("delegate")));
        assert_eq!(row.get("finished_at"), None);
        assert_eq!(row.get("ticket"), Some(&text("T-0600")));
        assert_eq!(raw_records(&record, true, true).unwrap(), vec![row]);
        finish(&record, &id, 0, Some("n"), &[], T1).unwrap();
        let JValue::Obj(pairs) = rows(&record).remove(0) else { panic!() };
        let common: Vec<&str> = pairs.iter().map(|(key, _)| key.as_str()).filter(|key| *key != "ticket").collect();
        assert_eq!(common, RAW_RECORD_RESERVED_KEYS);
    }

    #[test]
    fn finish_record_rejects_second_completion_without_overwrite() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let id = start(&record, "gpt-x", &d.path().join("raw.txt"), &[], T0);
        finish(&record, &id, 0, Some("첫 마감"), &[], T1).unwrap();
        let before = std::fs::read(&record).unwrap();
        let error = finish(&record, &id, -1, Some("덮어쓰기"), &[], T1).unwrap_err();
        assert_eq!(error.type_name(), "RawRecordAlreadyFinished");
        assert_eq!(error.to_string(), format!("raw 출력 기록 항목은 이미 마감됨: {id}"));
        assert_eq!(std::fs::read(&record).unwrap(), before);
        let unknown = finish(&record, "nope", 0, None, &[], T1).unwrap_err();
        assert_eq!((unknown.type_name(), unknown.to_string()), ("ValueError", "raw 출력 기록에 시작 항목 없음: nope".to_string()));
    }

    #[test]
    fn finish_note_is_explicit_field_not_extra_injectable() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let id = start(&record, "gpt-x", &d.path().join("raw.txt"), &[("finish_note".into(), text("시작 주입 시도"))], T0);
        assert_eq!(rows(&record)[0].get("finish_note"), None);
        finish(&record, &id, 0, Some("정식 마감 사유"), &[("finish_note".into(), text("extra 주입 시도"))], T1).unwrap();
        assert_eq!(rows(&record)[0].get("finish_note"), Some(&text("정식 마감 사유")));
    }

    fn aged_row(id: &str, now: UtcInstant, age_seconds: i64, finished: bool) -> JValue {
        let mut pairs = vec![
            ("id".to_string(), text(id)),
            ("started_at".to_string(), text(&crate::clock::iso_utc_auto(back(now, age_seconds)))),
        ];
        if finished {
            pairs.push(("finished_at".into(), text(&crate::clock::iso_utc_auto(now))));
        }
        JValue::Obj(pairs)
    }

    #[test]
    fn retention_is_bounded_and_keeps_unfinished_separate() {
        let now = UtcInstant { secs: 1_785_369_600, micros: 0 };
        let mut records = Vec::new();
        for index in 0..RAW_RECORD_MAX_UNFINISHED + 9 {
            records.push(aged_row(&format!("row-False-{index}"), now, index as i64, false));
        }
        for index in 0..RAW_RECORD_MAX_COMPLETED + 11 {
            records.push(aged_row(&format!("row-True-{index}"), now, index as i64, true));
        }
        records.push(aged_row("row-False--1", now, (RAW_RECORD_UNFINISHED_DAYS + 1) * DAY + 1, false));
        records.push(aged_row("row-True--2", now, (RAW_RECORD_COMPLETED_DAYS + 1) * DAY + 2, true));
        let kept = prune_raw_records(records, now);
        assert_eq!(kept.iter().filter(|row| !is_finished(row)).count(), RAW_RECORD_MAX_UNFINISHED);
        assert_eq!(kept.iter().filter(|row| is_finished(row)).count(), RAW_RECORD_MAX_COMPLETED);
        assert!(kept.iter().all(|row| !matches!(row.get("id").and_then(JValue::as_str), Some("row-False--1" | "row-True--2"))));
        // 남는 것은 가장 최근 행들이고 started_at 글 차례로 늘어선다(같은 시각은 미마감 뒤에 마감).
        assert_eq!(kept.last().unwrap().get("id"), Some(&text("row-True-0")));
        assert!(kept.windows(2).all(|pair| started_key(&pair[0]) <= started_key(&pair[1])));
    }

    /// 30일 경계는 `>` 다(정확히 30일은 남고 1마이크로초 넘으면 빠진다). `finished_at` 이 `false` 여도 마감으로 센다.
    #[test]
    fn prune_boundary_is_strictly_greater() {
        let now = UtcInstant { secs: 1_796_947_200, micros: 0 };
        let rows = vec![
            aged_row("edge", now, RAW_RECORD_UNFINISHED_DAYS * DAY, false),
            JValue::Obj(vec![("id".into(), text("over")), ("started_at".into(), text("2026-11-10T23:59:59.999999+00:00"))]),
            JValue::Obj(vec![
                ("id".into(), text("done_false")),
                ("started_at".into(), text("2026-10-01T00:00:00Z")),
                ("finished_at".into(), JValue::Bool(false)),
            ]),
        ];
        let kept: Vec<String> = prune_raw_records(rows, now).iter().map(|row| started_key(row).to_string()).collect();
        assert_eq!(kept, ["2026-10-01T00:00:00Z", "2026-11-11T00:00:00+00:00"]);
    }

    /// Python `round(x, 3)` 과 같은 값(0.0625 → 0.062, 1.0005 → 1.0, 2.675 → 2.675, 12.3456 → 12.346).
    #[test]
    fn elapsed_seconds_round_like_python() {
        for (value, expected) in [(0.0625, 0.062), (1.0005, 1.0), (2.675, 2.675), (12.3456, 12.346), (0.4, 0.4), (-0.0005, -0.001)] {
            assert_eq!(round3(value).to_bits(), f64::to_bits(expected), "{value}");
        }
        assert!(round3(f64::NAN).is_nan());
        assert_eq!(round3(f64::INFINITY), f64::INFINITY);
    }

    #[test]
    fn retention_window_bounds_resume_availability() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let now = now_instant();
        let stale = back(now, (RAW_RECORD_COMPLETED_DAYS + 1) * DAY);
        let seed = |started: UtcInstant, ticket: &str, extra: &[(String, JValue)]| {
            let start = RawStart {
                surface: "delegate",
                harness: "claude",
                model: "opus",
                role: "code-reviewer",
                raw_path: &d.path().join(format!("seed_{}.txt", started.secs)),
                attempt: "primary",
                extra: &[("ticket".into(), text(ticket))],
            };
            let id = start_raw_record(&record, &start, &at(started)).unwrap();
            let done = RawFinish { rc: 0, elapsed_sec: 1.0, silence_sec: None, finish_note: None, extra };
            finish_raw_record(&record, &id, &done, &at(UtcInstant { secs: started.secs + 5, micros: started.micros })).unwrap();
        };
        seed(stale, "T-0777", &[("session_id".into(), text("11111111-2222-4333-8444-555555555555"))]);
        seed(now, "T-0002", &[]);
        let found = raw_records(&record, false, true).unwrap();
        assert_eq!(found.len(), 1);
        assert!(pm_core::delegate_run_rules::select_resume_record(&found, "T-0777", "code-reviewer", "claude").is_none());
    }

    #[test]
    fn record_aged_past_old_seven_day_policy_survives_under_raised_retention() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let now = now_instant();
        let aged = back(now, 8 * DAY);
        let raw = d.path().join("old-raw.txt");
        std::fs::write(&raw, "raw\n").unwrap();
        let old = start(&record, "gpt-x", &raw, &[], aged);
        finish(&record, &old, 0, None, &[], aged).unwrap();
        let other = start(&record, "gpt-x", &d.path().join("new-raw.txt"), &[], now);
        finish(&record, &other, 0, None, &[], now).unwrap();
        let ids: Vec<JValue> = raw_records(&record, false, true).unwrap().iter().filter_map(|row| row.get("id").cloned()).collect();
        assert!(ids.contains(&text(&old)));
        assert!(raw.is_file());
    }

    #[test]
    fn completed_retention_pinned_to_measured_capacity_bound() {
        const RECORDS_PER_DAY_MEASURED: usize = 34;
        const TARGET_RETENTION_DAYS: i64 = 90;
        assert_eq!(RAW_RECORD_COMPLETED_DAYS, TARGET_RETENTION_DAYS);
        assert_eq!(RAW_RECORD_MAX_COMPLETED, 4096);
        assert!(RAW_RECORD_MAX_COMPLETED >= RECORDS_PER_DAY_MEASURED * TARGET_RETENTION_DAYS as usize);
        assert_eq!((RAW_RECORD_UNFINISHED_DAYS, RAW_RECORD_MAX_UNFINISHED, RAW_RECORD_VERSION), (30, 128, 1));
    }

    #[test]
    fn orphan_scan_lists_only_unreferenced_engine_named_files() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let base = d.path().join("delegate");
        let review = d.path().join("review");
        let put = |dir: &Path, name: &str, size: usize| {
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            std::fs::write(&path, "x".repeat(size)).unwrap();
            path
        };
        let referenced = put(&base, "pm_delegate_codex_1_aaa.txt", 5);
        let id = start(&record, "gpt-x", &referenced, &[], T0);
        finish(&record, &id, 0, None, &[], T1).unwrap();
        let unfinished = put(&base, "pm_delegate_codex_2_bbb.txt", 3);
        start(&record, "gpt-x", &unfinished, &[], T1);
        let orphan = put(&base, "pm_delegate_codex_3_ccc.txt", 11);
        put(&base, "T-0001-dev-prompt.txt", 999);
        put(&base, "T-0001-dev-prompt.md", 999);
        std::fs::create_dir(base.join("external_review_dir")).unwrap();
        let review_orphan = put(&review, "additional_reviewer_codex_20260101_1_ddd.txt", 13);
        let summary = scan_orphan_raw_files(&[base.clone(), review.clone(), base.clone(), d.path().join("none")], &record).unwrap();
        assert_eq!(summary, OrphanRawSummary { count: 2, total_bytes: 24, paths: vec![orphan, review_orphan] });
    }

    #[test]
    fn default_storage_is_pm_local_and_explicit_destination_is_unchanged() {
        let d = TempDir::new();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join(".project_manager")).unwrap();
        let local = repo.join(".project_manager").join(".local");
        assert_eq!(raw_storage_paths(&repo, "delegate", None).unwrap(), (local.join("delegate"), local.join(RAW_RECORD_FILENAME)));
        let explicit = d.path().join("injected-output");
        assert_eq!(raw_storage_paths(&repo, "review", Some(&explicit)).unwrap(), (explicit.clone(), explicit.join(RAW_RECORD_FILENAME)));
    }

    #[test]
    fn unresolved_anchor_refuses_instead_of_writing_to_the_os_tempdir() {
        let d = TempDir::new();
        let unresolved = d.path().join("adopter-without-pm-home");
        let error = raw_storage_paths(&unresolved, "delegate", None).unwrap_err();
        assert_eq!(error.kind, "ValueError");
        assert!(error.detail.starts_with(&format!("raw 저장 위치를 해소하지 못했습니다 — 대상 저장소에 .project_manager 가 없습니다: {}. ", display(&unresolved))));
        assert!(error.detail.ends_with("PM 홈이 아닌 저장소를 대상으로 삼는 실행이면 --output-dir <DIR> 로 저장 위치를 명시하세요."));
        let explicit = d.path().join("explicit-output");
        assert_eq!(raw_storage_paths(&unresolved, "delegate", Some(&explicit)).unwrap(), (explicit.clone(), explicit.join(RAW_RECORD_FILENAME)));
    }

    /// 위임 원문 자리는 `home.local_dir` 의 두 단계 위(소유 PM 홈)에서 정한다. 그 자리에 `.project_manager` 가 없으면 멈춘다.
    #[test]
    fn delegate_raw_storage_uses_resolved_pm_home_owner() {
        let d = TempDir::new();
        let owner = d.path().join("pm-home");
        std::fs::create_dir_all(owner.join(".project_manager")).unwrap();
        let mut home = home_at_root(&d.path().join("work").join("slot_1"));
        home.local_dir = owner.join(".project_manager").join(".local");
        let local = owner.join(".project_manager").join(".local");
        assert_eq!(raw_storage(&home, None).unwrap(), (local.join("delegate"), local.join(RAW_RECORD_FILENAME)));
    }

    #[test]
    fn delegate_raw_storage_refuses_unresolved_config_owner() {
        let d = TempDir::new();
        let unresolved = d.path().join("config-owner-without-pm-home");
        let home = home_at_root(&unresolved);
        assert!(raw_storage(&home, None).unwrap_err().detail.contains(".project_manager 가 없습니다"));
        let explicit = d.path().join("explicit-output");
        assert_eq!(raw_storage(&home, Some(&explicit)).unwrap(), (explicit.clone(), explicit.join(RAW_RECORD_FILENAME)));
    }

    #[test]
    fn engine_temp_root_is_the_project_local_tmp() {
        let d = TempDir::new();
        let root = temp_root(d.path()).unwrap();
        assert_eq!(root, d.path().join(".project_manager").join(".local").join("tmp"));
        assert!(root.is_dir());
        assert_eq!(temp_root(d.path()).unwrap(), root);
    }

    #[test]
    fn reserve_raw_output_is_o_excl_0600() {
        let d = TempDir::new();
        let home = home_at_root(d.path());
        let explicit = d.path().join("out");
        let dest = reserve_raw_output(&home, "codex", Some(&explicit)).unwrap();
        assert!(dest.is_file());
        let name = dest.file_name().unwrap().to_str().unwrap().to_string();
        let prefix = format!("pm_delegate_codex_{}_", std::process::id());
        assert!(name.starts_with(&prefix) && name.ends_with(".txt"), "{name}");
        assert_eq!(name.len(), prefix.len() + 32 + ".txt".len());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(create_exclusive(&dest).map_err(|e| e.type_name()), Err("FileExistsError"));
        // 기본 자리는 소유 PM 홈의 `.local/delegate`.
        std::fs::create_dir_all(d.path().join(".project_manager")).unwrap();
        let default = reserve_raw_output(&home, "claude", None).unwrap();
        assert_eq!(default.parent().unwrap(), d.path().join(".project_manager").join(".local").join("delegate"));
    }

    /// 원문 쓰기는 같은 파일(inode)·권한을 지키고 줄 끝을 바꾸지 않는다.
    #[test]
    fn write_reserved_raw_keeps_the_file_and_bytes() {
        let d = TempDir::new();
        let dest = reserve_raw_output(&home_at_root(d.path()), "codex", Some(d.path())).unwrap();
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&dest).unwrap());
        write_reserved_raw(&dest, "줄1\r\n줄2\n").unwrap();
        write_reserved_raw(&dest, "줄1\r\n줄2\n").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), "줄1\r\n줄2\n".as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let metadata = std::fs::metadata(&dest).unwrap();
            assert_eq!((metadata.ino(), metadata.permissions().mode() & 0o777), (inode, 0o600));
        }
    }

    /// 잠금 자리는 기록 옆 `<이름>.lock`, 권한 0600(Python `os.open` 엿보기 대신 파일로 본다). 잠금 없는 조회는 잠금 파일을 만들지 않는다.
    #[test]
    fn raw_record_lock_keeps_its_path_and_permission_convention() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        assert_eq!(raw_records(&record, false, false).unwrap(), Vec::<JValue>::new());
        assert_eq!(names(d.path()), Vec::<String>::new());
        assert_eq!(raw_records(&record, false, true).unwrap(), Vec::<JValue>::new());
        assert_eq!(names(d.path()), ["raw_outputs.json.lock"]);
        start(&record, "m", &d.path().join("raw.txt"), &[], T0);
        assert_eq!(names(d.path()), ["raw_outputs.json", "raw_outputs.json.lock"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["raw_outputs.json", "raw_outputs.json.lock"] {
                assert_eq!(std::fs::metadata(d.path().join(name)).unwrap().permissions().mode() & 0o777, 0o600, "{name}");
            }
        }
    }

    /// 대조 구동기의 다시 쓰기: 잠금 안에서 읽어 그대로 써 바이트가 같고 폴더에는 기록과 잠금 파일만 남는다. 없는 기록은 빈 기록을 쓴다.
    #[test]
    fn rewrite_raw_records_keeps_bytes_under_lock() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        start(&record, "m", &d.path().join("raw.txt"), &[("note".to_string(), JValue::Str("한글 \u{1F600}".into()))], T0);
        let before = std::fs::read(&record).unwrap();
        rewrite_raw_records(&record).unwrap();
        assert_eq!(std::fs::read(&record).unwrap(), before);
        assert_eq!(names(d.path()), ["raw_outputs.json", "raw_outputs.json.lock"]);
        let empty = d.path().join("other").join(RAW_RECORD_FILENAME);
        rewrite_raw_records(&empty).unwrap();
        assert_eq!(std::fs::read_to_string(&empty).unwrap(), "{\n  \"version\": 1,\n  \"records\": []\n}\n");
        std::fs::write(&record, "{").unwrap();
        assert_eq!(rewrite_raw_records(&record).unwrap_err().type_name(), "JSONDecodeError");
    }

    /// D4: 잠금 안 쓰기의 임시 이름은 `raw_outputs.json.tmp` 하나다. 남은 것은 새로 쓰고, 교체가 실패하면 지운다.
    #[test]
    fn write_uses_fixed_temp_under_lock() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        std::fs::write(d.path().join("raw_outputs.json.tmp"), "옛 찌꺼기").unwrap();
        start(&record, "m", &d.path().join("raw.txt"), &[], T0);
        assert_eq!(names(d.path()), ["raw_outputs.json", "raw_outputs.json.lock"]);
        // 기록 자리가 폴더면 읽기가 실패해 아무것도 쓰지 않는다.
        let folder = d.path().join("folder").join(RAW_RECORD_FILENAME);
        std::fs::create_dir_all(&folder).unwrap();
        let error = EngineError::from(start_raw_record(&folder, &RawStart { surface: "s", harness: "h", model: "m", role: "r", raw_path: &d.path().join("r"), attempt: "a", extra: &[] }, &at(T0)).unwrap_err());
        // Python 도 같은 갈래다: 폴더 열기는 Unix `IsADirectoryError`, Windows `PermissionError`.
        assert_eq!(error.kind, if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" });
        assert_eq!(names(&d.path().join("folder")), ["raw_outputs.json", "raw_outputs.json.lock"]);
        // 교체 단계의 실패(대상이 비지 않은 폴더): 임시 파일은 남지 않는다.
        let target = d.path().join("x.json");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), "k").unwrap();
        assert!(write_raw_records(&target, &empty_record()).is_err());
        assert!(!d.path().join("x.json.tmp").exists());
    }

    /// D3: 객체가 아닌 행, `started_at` 이 없음·글 아님·writer 꼴 밖(시간대 없음, `+09:00`)인 행은 엔진 오류다. 아무것도 쓰지 않는다.
    #[test]
    fn damaged_row_is_engine_error() {
        let d = TempDir::new();
        let record = d.path().join(RAW_RECORD_FILENAME);
        let shown = display(&record);
        let bad_rows = [
            "7",
            r#"{"id": "a"}"#,
            r#"{"id": "a", "started_at": 5}"#,
            r#"{"id": "a", "started_at": "어제"}"#,
            r#"{"id": "a", "started_at": "2026-12-10T00:00:00"}"#,
            r#"{"id": "a", "started_at": "2026-12-10T00:00:00+09:00"}"#,
        ];
        for row in bad_rows {
            let body = format!(r#"{{"version": 1, "records": [{{"id": "ok", "started_at": "2026-12-10T00:00:00Z"}}, {row}]}}"#);
            std::fs::write(&record, &body).unwrap();
            for result in [
                raw_records(&record, false, false).map(drop),
                start_raw_record(&record, &RawStart { surface: "s", harness: "h", model: "m", role: "r", raw_path: &d.path().join("r"), attempt: "a", extra: &[] }, &at(T0)).map(drop),
                finish(&record, "ok", 0, None, &[], T0),
            ] {
                let error = EngineError::from(result.unwrap_err());
                assert_eq!((error.kind.as_str(), error.detail), ("ValueError", format!("raw 출력 기록 형식 오류: {shown} records[1]")), "{row}");
            }
            assert_eq!(std::fs::read_to_string(&record).unwrap(), body);
        }
    }

    /// 기록 파일 손상 — Python 측정 `raw.read.*` 와 같은 이름·글. 없음만 빈 기록이다.
    #[test]
    fn record_read_failures_keep_python_names() {
        let d = TempDir::new();
        let bad = d.path().join("bad.json");
        let shown = display(&bad);
        let cases = [
            ("[]", "ValueError", format!("raw 출력 기록 형식 오류: {shown}")),
            (r#"{"records": {}}"#, "ValueError", format!("raw 출력 기록 형식 오류: {shown}")),
            ("{", "JSONDecodeError", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)".into()),
            ("", "JSONDecodeError", "Expecting value: line 1 column 1 (char 0)".into()),
        ];
        for (body, kind, detail) in cases {
            std::fs::write(&bad, body).unwrap();
            let error = raw_records(&bad, false, false).unwrap_err();
            assert_eq!((error.type_name(), error.to_string()), (kind, detail.clone()), "{body}");
            assert_eq!(EngineError::from(error).kind, kind);
        }
        std::fs::write(&bad, b"\xff").unwrap();
        assert_eq!(raw_records(&bad, false, false).unwrap_err().type_name(), "UnicodeDecodeError");
        assert_eq!(raw_records(&d.path().join("none.json"), false, false).unwrap(), Vec::<JValue>::new());
    }

    /// Python 측정 `pid` 표: 자기 참, 거둔 자식 거짓, 0·음수·참거짓·글·실수 거짓.
    #[test]
    fn pid_is_alive_reads_only_positive_integers() {
        assert!(pid_is_alive(Some(&JValue::Int(std::process::id().into()))).unwrap());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--list").stdout(std::process::Stdio::null()).spawn().unwrap();
        let child_pid = child.id();
        child.wait().unwrap();
        // Windows 는 자식 핸들을 쥐고 있는 동안 프로세스 개체가 남아 열린다. 핸들을 놓은 뒤 본다.
        drop(child);
        // Windows 는 핸들을 놓은 바로 뒤에도 프로세스 개체가 잠깐 남아 열리고, 다른 시험이 띄운 프로세스가 같은 번호를 잠깐 다시
        // 쓸 수 있다. 곧 거짓이 되므로 정해진 시간 안에 되풀이해 본다.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pid_is_alive(Some(&JValue::Int(child_pid.into()))).unwrap() {
            assert!(std::time::Instant::now() < deadline, "거둔 자식의 pid 가 5초 안에 없음으로 읽히지 않았다");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for value in [JValue::Int(0), JValue::Int(-1), JValue::Bool(true), text("12"), JValue::Float(12.0), JValue::Null, JValue::BigInt("-99999999999999999999999999999999999999999".into())] {
            assert!(!pid_is_alive(Some(&value)).unwrap(), "{value:?}");
        }
        assert!(!pid_is_alive(None).unwrap());
    }

    /// D10: OS pid 범위를 넘는 값은 `OverflowError` 하나의 글이다.
    #[test]
    fn pid_out_of_range_is_engine_error() {
        let limit: i128 = if cfg!(windows) { 1 << 32 } else { 1 << 31 };
        for value in [JValue::Int(limit), JValue::Int(1 << 63), JValue::BigInt("99999999999999999999999999999999999999999".into())] {
            let error = pid_is_alive(Some(&value)).unwrap_err();
            assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OverflowError", "signed integer is greater than maximum"), "{value:?}");
        }
    }

    /// Windows 판정(D11)을 모든 OS 에서 본다: 87 없음, 5 있음, 핸들 있음, 그 밖 번호와 닫기 실패는 엔진 오류.
    #[test]
    fn windows_liveness_table() {
        assert!(!judge_windows(7, WindowsOpen::Failed(87)).unwrap());
        assert!(judge_windows(7, WindowsOpen::Failed(5)).unwrap());
        assert!(judge_windows(7, WindowsOpen::Handle { close_error: None }).unwrap());
        let error = judge_windows(7, WindowsOpen::Failed(1450)).unwrap_err();
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("OSError", "[WinError 1450] OpenProcess 실패 (pid 7)"));
        let error = judge_windows(7, WindowsOpen::Handle { close_error: Some(6) }).unwrap_err();
        assert_eq!(error.detail, "[WinError 6] 프로세스 핸들을 닫지 못했다 (pid 7)");
        #[cfg(unix)]
        {
            assert!(!judge_posix(Err(std::io::Error::from_raw_os_error(crate::unix_sys::ESRCH))).unwrap());
            assert!(judge_posix(Err(std::io::Error::from_raw_os_error(crate::unix_sys::EPERM))).unwrap());
            assert_eq!(judge_posix(Err(std::io::Error::from_raw_os_error(libc::EINVAL))).unwrap_err().kind, "OSError");
        }
    }
}

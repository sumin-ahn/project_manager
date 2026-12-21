//! `pm update --check [--json]` — 받는 곳의 최신 판(`<받는 곳>/latest/download/VERSION`, 정체 한 줄)과 이 실행 파일의 정체를 견준다
//! (T-1167 설계 "엔진 규격").
//!
//! 받는 곳은 부르는 쪽이 정한다(프로젝트 안은 맞춘 판 기록의 `release=`, 밖은 기본 받는 곳). 홈에 쓰지 않고, 잠금을 잡지 않고, git 을
//! 띄우지 않고, local.conf 를 보지 않는다. 받은 파일은 OS 임시 폴더에만 있고 어느 끝남에서도 지운다(`download_capped`). 갈래 넷(`same`·`newer`·`older`·`no-release`)은 표준 출력 한 줄과 종료 0, 확인 못 함
//! (받기 실패·시간 초과·curl 없음·크기 상한 넘음·VERSION 꼴 틀림)은 `[중단]` 거절 줄과 종료 1 이다. 실패를 갈래 값으로 바꾸지 않는다.

use crate::engine_fetch::{download_capped, CappedError, FetchError};
use crate::env::Env;
use crate::out::Out;
use crate::process::InterruptGuard;
use pm_core::engine_pin::{parse_identity_line, release_state, EngineIdentity, ReleaseState};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::release_rules::{asset_url, VERSION_NAME};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::path::Path;
use std::time::Duration;

/// 확인 받기 한 번의 바깥 상한.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// 확인 받기의 크기 상한(바이트) — curl `--max-filesize` 와 읽기 전 크기 확인이 같이 쓴다. VERSION 은 정체 한 줄(53바이트)이다.
pub const CHECK_MAX_BYTES: u64 = 4096;
/// JSON 꼴의 판.
const CHECK_SCHEMA: i128 = 1;

/// 출력 꼴 — 사람 줄 또는 JSON 한 줄.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckForm {
    Line,
    Json,
}

/// 확인 결과 — 받는 곳이 비면(개발 판) 받지 않는다.
enum Outcome {
    NoRelease,
    Compared { state: ReleaseState, latest: EngineIdentity },
}

impl Outcome {
    fn state_name(&self) -> &'static str {
        match self {
            Outcome::NoRelease => "no-release",
            Outcome::Compared { state: ReleaseState::Same, .. } => "same",
            Outcome::Compared { state: ReleaseState::Newer, .. } => "newer",
            Outcome::Compared { state: ReleaseState::Older, .. } => "older",
        }
    }
}

/// 받기가 끝나지 못한 까닭 — Ctrl+C 이거나 거절·엔진 오류.
pub(crate) enum Halt {
    Interrupted,
    Error(PmError),
}

fn unreadable(url: &str, reason: &str) -> Halt {
    Halt::Error(PmError::Reject(format!("[중단] 받는 곳의 최신 판을 확인하지 못했다: {url} ({reason})")))
}

/// 받는 곳의 VERSION 을 받아 정체로 읽는다(`pm update` 의 최신 정하기도 쓴다).
pub(crate) fn fetch_latest(env: &Env, cwd: &Path, release: &str, interrupt: &InterruptGuard) -> Result<EngineIdentity, Halt> {
    let url = asset_url(release, None, VERSION_NAME);
    let fetched = download_capped(env, cwd, &url, CHECK_TIMEOUT, CHECK_MAX_BYTES, Some(interrupt)).map_err(|error| Halt::Error(error.into()))?;
    let bytes = match fetched {
        Ok(bytes) => bytes,
        Err(CappedError::TooLarge) => return Err(unreadable(&url, &format!("받을 파일이 상한 {CHECK_MAX_BYTES}바이트를 넘는다"))),
        Err(CappedError::Fetch(FetchError::Interrupted)) => return Err(Halt::Interrupted),
        Err(CappedError::Fetch(FetchError::Failed { code, stderr })) => return Err(unreadable(&url, &format!("curl 종료 코드 {code}: {stderr}"))),
        Err(CappedError::Fetch(FetchError::TimedOut)) => return Err(unreadable(&url, &format!("{}초 안에 끝나지 않았다", CHECK_TIMEOUT.as_secs()))),
        Err(CappedError::Fetch(FetchError::NoCurl)) => return Err(unreadable(&url, "curl 을 찾지 못했다")),
        Err(CappedError::Fetch(FetchError::Launch(text))) => {
            return Err(Halt::Error(EngineError::new("OSError", format!("curl 을 띄우지 못했다: {text}")).into()))
        }
        Err(CappedError::Fetch(FetchError::OptionLike(value))) => {
            return Err(Halt::Error(EngineError::new("ValueError", format!("받기 인자가 옵션 꼴이다: {value}")).into()))
        }
    };
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(parse_identity_line)
        .ok_or_else(|| unreadable(&url, &format!("받은 {}바이트가 'pm vX.Y.Z (<커밋 40자>)' 한 줄이 아니다", bytes.len())))
}

fn identity_value(identity: &EngineIdentity) -> JValue {
    JValue::Obj(vec![("version".into(), JValue::Str(identity.version.clone())), ("commit".into(), JValue::Str(identity.commit.clone()))])
}

fn json_line(release: &str, running: &EngineIdentity, outcome: &Outcome) -> String {
    let latest = match outcome {
        Outcome::NoRelease => JValue::Null,
        Outcome::Compared { latest, .. } => identity_value(latest),
    };
    let document = JValue::Obj(vec![
        ("schema".into(), JValue::Int(CHECK_SCHEMA)),
        ("state".into(), JValue::Str(outcome.state_name().into())),
        ("release".into(), JValue::Str(release.into())),
        ("current".into(), identity_value(running)),
        ("latest".into(), latest),
    ]);
    dumps(&document, JsonLayout::OneLine)
}

fn human_line(running: &EngineIdentity, outcome: &Outcome) -> String {
    let current = running.short();
    match outcome {
        Outcome::NoRelease => format!("받는 곳 없음(개발 판): 지금 판 {current} — 받는 곳은 pm config upstream set <릴리즈 주소> 로 정한다"),
        Outcome::Compared { state: ReleaseState::Same, .. } => format!("최신 판이다: {current}"),
        Outcome::Compared { state: ReleaseState::Newer, latest } => format!("새 판 있음: {current} → {} — pm update 로 받는다", latest.short()),
        Outcome::Compared { state: ReleaseState::Older, latest } => {
            format!("최신 릴리즈({})가 지금 판({current})보다 낮다 — 내리려면 pm update --to {}", latest.short(), latest.version)
        }
    }
}

/// 확인 — 받는 곳이 비면 `no-release` → VERSION 받기와 읽기 → 갈래 → 한 줄.
pub fn check(env: &Env, cwd: &Path, out: &Out, release: &str, running: &EngineIdentity, form: CheckForm, interrupt: &InterruptGuard) -> Result<Exit, PmError> {
    let outcome = if release.is_empty() {
        Outcome::NoRelease
    } else {
        match fetch_latest(env, cwd, release, interrupt) {
            Ok(latest) => Outcome::Compared { state: release_state(running, &latest), latest },
            Err(Halt::Interrupted) => return Ok(Exit::Interrupted),
            Err(Halt::Error(error)) => return Err(error),
        }
    };
    match form {
        CheckForm::Json => out.machine_line(&json_line(release, running, &outcome)),
        CheckForm::Line => out.line(&human_line(running, &outcome)),
    }
    Ok(Exit::Success)
}

//! 클론별 설정 lint (Python `app/conf_lint.py` 의 파일 몫). 글과 판정은 `pm_core::conf_lint` 다.
//!
//! 세 검사(구표기·재진술, 모르는 키, 읽지 못함)는 명령 하나에서 한 번 만든 판독 결과(`ConfRead`)를 함께 쓴다. 어댑터 어긋남은
//! 판 고정을 읽는다(R6-07). 파일이 아니면 관측 없음, UTF-8 이 아니면 읽지 못함 한 건(다른 설정 검사는 0건), OS 읽기 실패(없음 제외)는
//! 엔진 오류다(Python 은 읽지 못함 한 건, 다른 동작 8). 위임 모델 검사는 Python 처럼 `local_config` 를 따로 부른다.

use crate::engine_pin_store::read_pin;
use crate::fs::{is_file, read_text, FsError};
use crate::paths::{display, local_owner_root, rel_to_repo};
use crate::stores::{local_config, ConfError};
use crate::ticket_lint::{conf_read, LintCtx};
use pm_core::conf_lint::{
    adapter_drift_finding, local_conf_findings, unknown_key_finding, unreadable_finding, KIND_SAME_MODEL,
};
use pm_core::conf_schema::{legacy_keys, parse, ConfResult};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::lint_report::LintFinding;
use pm_core::model_lint::lint_same_model;

/// 판 고정 읽기 거절을 lint 의 엔진 오류로 올릴 때의 종류.
const ENGINE_PIN_ERROR: &str = "EnginePinError";

/// local.conf 판독 결과 — 세 상태(`_lint_local_conf_read`).
pub enum ConfRead {
    /// 파일이 아니다(관측 없음).
    Absent,
    /// UTF-8 이 아니다(Python 디코드 오류 글).
    Undecodable(String),
    /// 읽은 값과 원문.
    Read { result: ConfResult, text: String },
}

impl ConfRead {
    /// 판독 — 없음 밖의 OS 읽기 실패는 엔진 오류.
    pub fn load(home: &Home) -> Result<ConfRead, EngineError> {
        if !is_file(&home.local_conf)? {
            return Ok(ConfRead::Absent);
        }
        match read_text(&home.local_conf) {
            Ok(text) => {
                let values = parse(&text);
                let legacy = legacy_keys(&values);
                Ok(ConfRead::Read { result: ConfResult { values, legacy, path: Some(display(&home.local_conf)) }, text })
            }
            Err(FsError::Decode(reason)) => Ok(ConfRead::Undecodable(reason)),
            Err(error) => Err(error.into()),
        }
    }
}

fn where_(ctx: &LintCtx) -> String {
    rel_to_repo(ctx.home, &ctx.home.local_conf)
}

/// 읽은 값으로 만드는 검사 하나.
fn on_read(ctx: &LintCtx, check: impl FnOnce(&ConfResult, &str) -> Vec<LintFinding>) -> Result<Vec<LintFinding>, EngineError> {
    Ok(match conf_read(ctx)? {
        ConfRead::Read { result, text } => check(result, text),
        _ => Vec::new(),
    })
}

/// `lint_adapter_drift` — 기록을 가진 홈(`local_dir` 의 홈)의 판 고정 `commit`·`shipped` 비교(R6-07 설계 13장). 판 고정 읽기
/// 실패(없음·꼴 틀림 포함)는 엔진 오류다(lint 는 판 고정 확인 뒤에 돈다).
pub fn lint_adapter_drift(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let pin = read_pin(&local_owner_root(ctx.home)).map_err(|error| match error {
        PmError::Reject(text) => EngineError::new(ENGINE_PIN_ERROR, text),
        PmError::Engine(error) => error,
    })?;
    Ok(adapter_drift_finding(&pin).into_iter().collect())
}

/// `lint_delegate` — 막는 구표기 키와 UTF-8 아님은 0건(다른 검사가 보고), 그 밖의 읽기 실패는 엔진 오류.
pub fn lint_delegate(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let values = match local_config(ctx.home) {
        Ok(values) => values,
        Err(ConfError::Legacy(_)) | Err(ConfError::Fs(FsError::Decode(_))) => return Ok(Vec::new()),
        Err(ConfError::Fs(error)) => return Err(error.into()),
    };
    Ok(lint_same_model(&values).into_iter().map(|(label, detail)| LintFinding::new(label, KIND_SAME_MODEL, detail)).collect())
}

/// `lint_local_conf` — 구표기 키 안내와 값 재진술 주석.
pub fn lint_local_conf(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let where_ = where_(ctx);
    on_read(ctx, |result, text| local_conf_findings(&where_, &result.values, &result.legacy, text))
}

/// `lint_local_conf_keys` — 모르는 키.
pub fn lint_local_conf_keys(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let where_ = where_(ctx);
    on_read(ctx, |result, _| unknown_key_finding(&where_, &result.unknown()).into_iter().collect())
}

/// `lint_local_conf_readable` — UTF-8 이 아닌 local.conf 한 건.
pub fn lint_local_conf_readable(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    Ok(match conf_read(ctx)? {
        ConfRead::Undecodable(reason) => vec![unreadable_finding(&where_(ctx), &display(&ctx.home.local_conf), reason)],
        _ => Vec::new(),
    })
}

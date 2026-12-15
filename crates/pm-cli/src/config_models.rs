//! `pm config delegate models --harness <이름> --json` — 하네스가 인정하는 모델 목록 한 줄 (Python `cli/config_models.cmd_delegate_models`).
//!
//! 응답은 `{"harness", "kind", "models", "variants"}`(이 차례, 비 ASCII 그대로)다. `variants` 는 모델별 추론 강도를 내는 원천(opencode)
//! 만 객체이고 그 밖은 null 이다. 지원 밖 하네스는 사용 오류 2, 조회 실패는 3 이다. 조회는 R4-05 `ModelListings::get` 이 진입 홈
//! 뿌리에서 이 프로세스 환경으로 돌리고, Ctrl+C 는 그 트리를 끊고 130 이다.

use pm_core::exit::{Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::harness::contract::{model_source, ListingError, ModelListings, ModelSourceKind, MODEL_SOURCE};
use pm_infra::process::{child_env_of, SystemClock};
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::sync::Arc;

const ALIAS_KIND: &str = "alias";
const LIVE_KIND: &str = "live";

/// `pm config delegate models`.
pub(crate) fn delegate_models(ctx: &Ctx, harness: &str) -> Result<Exit, PmError> {
    let Some(source) = model_source(harness) else {
        let supported: Vec<&str> = MODEL_SOURCE.iter().map(|(name, _)| *name).collect();
        ctx.out.err_line(&format!("[중단] 미지원 harness {} — 지원: {}.", py_repr_str(harness), supported.join(", ")));
        return Ok(Exit::UsageError);
    };
    crate::delegate_sub::interruptible(ctx, |guard| {
        let child_env = child_env_of(ctx.env);
        let mut listings = ModelListings::new();
        let listing = match listings.get(source, &ctx.home.root, &child_env, ctx.env, &ctx.home.root, Arc::new(SystemClock), Some(guard)) {
            Ok(listing) => listing,
            Err(ListingError::Contract(error)) => {
                ctx.out.err_line(&format!("[중단] {harness} 모델 목록을 얻지 못했다 — {error}"));
                return Ok(Exit::Unsuccessful);
            }
            Err(ListingError::Engine(error)) => return Err(error.into()),
        };
        let kind = match source.kind {
            ModelSourceKind::Alias(_) => ALIAS_KIND,
            ModelSourceKind::Live { .. } => LIVE_KIND,
        };
        let variants = listing.variants.map_or(JValue::Null, |variants| {
            JValue::Obj(
                variants.into_iter().map(|(model, names)| (model, JValue::Arr(names.into_iter().map(JValue::Str).collect()))).collect(),
            )
        });
        let document = JValue::Obj(vec![
            ("harness".into(), JValue::Str(harness.to_string())),
            ("kind".into(), JValue::Str(kind.to_string())),
            ("models".into(), JValue::Arr(listing.models.into_iter().map(JValue::Str).collect())),
            ("variants".into(), variants),
        ]);
        ctx.out.machine_line(&dumps(&document, JsonLayout::OneLine));
        Ok(Exit::Success)
    })
}

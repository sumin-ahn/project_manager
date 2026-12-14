//! 하네스 계약을 붙인 그리기 (Python `app/adapter_render.py` 의 하네스 계약 조회, `app/update_render.py` 의 `_render_text`).
//!
//! 카드 추론 값의 허용집합은 `harness::contract::reasoning_allowed` 가 정한다(claude·codex 는 정적 표, opencode 는 실행 홈에서 이
//! 프로세스 자식 환경으로 모델 목록을 조회). 조회의 계약 실패는 "확인할 수 없다" 누출 글로, 엔진 오류(Ctrl+C 등)는 엔진 오류로 넘긴다.

use crate::harness::contract::{reasoning_allowed, ListingCtx, ListingError};
use crate::process::ChildEnv;
use pm_core::render_rules::{self, Draw, ReasoningLookupError, RenderError, RenderInput};
use std::path::Path;

/// 그리기 맥락 — 실행 홈 뿌리(모델 목록 조회 자리), 자식 환경, 모델 목록 조회 문맥, 설치된 스킬 이름.
pub struct RenderCtx<'a> {
    pub home_root: &'a Path,
    pub child_env: &'a ChildEnv,
    pub listing: &'a ListingCtx<'a>,
    pub skill_names: &'a [String],
}

/// 하네스 계약 조회를 `render_rules` 의 조회 꼴로.
fn lookup(ctx: &RenderCtx, harness: &str, model: Option<&str>) -> Result<Vec<String>, ReasoningLookupError> {
    reasoning_allowed(harness, model, ctx.home_root, ctx.child_env, ctx.listing).map_err(|error| match error {
        ListingError::Contract(error) => ReasoningLookupError::Contract(error.message().to_string()),
        ListingError::Engine(error) => ReasoningLookupError::Engine(error),
    })
}

/// `render_adapter(home, …)` — `render_rules::render_adapter` 에 하네스 계약 조회를 붙인다.
pub fn render_adapter(ctx: &RenderCtx, text: &str, input: &RenderInput) -> Result<String, RenderError> {
    render_rules::render_adapter(text, input, &mut |harness, model| lookup(ctx, harness, model))
}

/// `_render_text(home, source_path, conf, …)` — 읽은 원본 글을 conf 값으로 전면 그린다(평탄 명령·codex 상세 포함). `source` 는
/// 오류 글에 싣는 원본 표기다.
pub fn render_full(
    ctx: &RenderCtx,
    source: &str,
    text: &str,
    conf: &[(String, String)],
    draw: &Draw,
    card_path: Option<&str>,
    check_reasoning: bool,
) -> Result<String, RenderError> {
    render_rules::render_full_text(text, source, conf, draw, card_path, check_reasoning, ctx.skill_names, &mut |harness, model| {
        lookup(ctx, harness, model)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Env;
    use crate::harness::contract::ModelListings;
    use crate::process::SystemClock;
    use pm_core::render_rules::{render_minimal, DrawKind};
    use std::sync::Arc;

    fn conf(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    /// 모델 목록 조회 없이 그리는 맥락으로 `body` 를 돌린다.
    fn with_ctx<T>(body: impl FnOnce(&RenderCtx) -> T) -> T {
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let base = std::env::temp_dir();
        let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: &base, clock: Arc::new(SystemClock), interrupt: None };
        let child_env: ChildEnv = Vec::new();
        let skills = vec!["pm-x".to_string()];
        body(&RenderCtx { home_root: &base, child_env: &child_env, listing: &listing, skill_names: &skills })
    }

    fn draw(kind: DrawKind, notation: Option<&[&str]>, flat_command: Option<&str>) -> Draw {
        Draw { kind, notation: notation.map(|dirs| dirs.iter().map(|dir| dir.to_string()).collect()), flat_command: flat_command.map(str::to_string), codex_detail: None }
    }

    const FLAT_SOURCE: &str = "# /pm-x — {{PROJECT_NAME}}\n[references/operational-details.md](references/operational-details.md)\n";

    /// 전면 그리기는 운영 값을 채운 뒤 평탄 명령 상세 링크를 고쳐 쓰고 인자 절을 붙인다.
    #[test]
    fn full_draw_fills_values_then_rewrites_flat_command() {
        let out = with_ctx(|ctx| {
            render_full(ctx, "k", FLAT_SOURCE, &conf(&[("project.name", "Demo")]), &draw(DrawKind::Full, Some(&["opencode"]), Some("pm-x")), None, true)
        })
        .unwrap();
        assert!(out.starts_with("# /pm-x — Demo\n[references/operational-details.md](../../.claude/skills/pm-x/references/operational-details.md)\n\n## 이번 호출 인자\n"), "{out}");
    }

    /// 최소 그리기는 호출 표기와 평탄 명령만 바꾸고 운영 토큰은 그대로 둔다.
    #[test]
    fn minimal_draw_leaves_operational_tokens() {
        let out = with_ctx(|ctx| render_minimal(FLAT_SOURCE.replace("# /pm-x", "# `/pm-x`").as_str(), "k", &draw(DrawKind::Minimal, Some(&["codex"]), None), ctx.skill_names)).unwrap();
        assert_eq!(out, "# `$pm-x` — {{PROJECT_NAME}}\n[references/operational-details.md](references/operational-details.md)\n");
    }

    /// 카드 하네스를 모르는 글에 추론 값을 채우면 멈추고, claude 카드의 허용집합 밖 값은 하네스 계약 표로 거절한다.
    #[test]
    fn reasoning_needs_a_card_harness_and_an_allowed_value() {
        let text = "effort: {{DELEGATE_REASONING_DEVELOPER}}\n";
        let values = conf(&[("delegate.developer.reasoning", "high")]);
        let copy = draw(DrawKind::Full, None, None);
        let error = with_ctx(|ctx| render_full(ctx, "k", text, &values, &copy, None, true)).unwrap_err();
        assert!(error.to_string().contains("카드 하네스를 판정할 수 없어 `delegate.developer.reasoning=high`"), "{error}");
        let out = with_ctx(|ctx| render_full(ctx, "k", text, &values, &copy, Some(".claude/agents/developer.md"), true)).unwrap();
        assert_eq!(out, "effort: high\n");
        let ultra = conf(&[("delegate.developer.reasoning", "ultra")]);
        let error = with_ctx(|ctx| render_full(ctx, "k", text, &ultra, &copy, Some(".claude/agents/developer.md"), true)).unwrap_err();
        assert_eq!(error.type_name(), "RenderLeakError");
        assert!(error.to_string().contains("claude 허용집합(low, medium, high, xhigh, max) 밖이다"), "{error}");
    }
}

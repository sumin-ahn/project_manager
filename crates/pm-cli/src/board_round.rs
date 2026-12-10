//! tier·design·tier-signals (Python `cli/board_round.py` 의 `cmd_tier`·`cmd_design`·`cmd_tier_signals`).

use crate::board::read_home;
use crate::cli::{DesignArgs, ShowArgs, TierArgs};
use pm_core::board_git_rules::mutation_state_suffix;
use pm_core::design_rules::validate_design;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::ticket_rules::TICKET_TIERS;
use pm_infra::ctx::Ctx;
use pm_infra::fs::board_lock;
use pm_infra::round_maintenance::{active_ticket_path, rounds_mutation_sync_paths};
use pm_infra::ticket_store::{dump_ticket, find_ticket_exact, load_ticket_mapping};
use pm_infra::tier_signals::tier_signals;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;

/// 머리말 키 하나를 바꾸거나 끝에 더한다.
fn set_key(fm: &mut Value, key: &str, value: &str) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(text) if text == key)) {
        Some((_, slot)) => *slot = Value::Str(value.to_string()),
        None => entries.push((Value::Str(key.to_string()), Value::Str(value.to_string()))),
    }
}

/// tier·design 의 잠금 안 — 대상 찾기, 엄격 읽기, 키 쓰기. (상태, 경로) 또는 거절 종료.
fn write_key(ctx: &Ctx, id: &str, action: &str, key: &str, value: &str) -> Result<Result<(String, PathBuf), Exit>, PmError> {
    board_lock(&ctx.home, || {
        let (status, path) = match active_ticket_path(&ctx.home, id, action, ctx.out)? {
            Ok(found) => found,
            Err(exit) => return Ok(Err(exit)),
        };
        let (mut fm, body) = load_ticket_mapping(&ctx.home, &path)?;
        set_key(&mut fm, key, value);
        dump_ticket(&path, &fm, &body).map_err(EngineError::from)?;
        Ok(Ok((status, path)))
    })
}

/// `cmd_tier` — 허용값 밖은 파일을 읽기 전에 종료 코드 1.
pub(crate) fn cmd_tier(ctx: &Ctx, args: &TierArgs) -> Result<Exit, PmError> {
    if !TICKET_TIERS.contains(&args.tier.as_str()) {
        let mut allowed = TICKET_TIERS.to_vec();
        allowed.sort_unstable();
        ctx.out.err_line(&format!("cannot tier: {} — 허용값: {}", py_repr_str(&args.tier), allowed.join(", ")));
        return Ok(Exit::Rejected);
    }
    let (_, path) = match write_key(ctx, &args.id, "tier", "tier", &args.tier)? {
        Ok(found) => found,
        Err(exit) => return Ok(exit),
    };
    let message = format!("tier {} {}", args.id, args.tier);
    let ready = rounds_mutation_sync_paths(&ctx.home, ctx.git, ctx.env, ctx.clock, ctx.out, &message, &[path])?;
    ctx.out.line(&format!("tier set {}: {}{}", args.id, args.tier, mutation_state_suffix(ready)));
    Ok(Exit::Success)
}

/// `cmd_design` — 값은 원문 그대로 적는다. draft 는 대시보드·동기 없이 끝난다.
pub(crate) fn cmd_design(ctx: &Ctx, args: &DesignArgs) -> Result<Exit, PmError> {
    if let Some(reason) = validate_design(&args.value) {
        ctx.out.err_line(&reason);
        return Ok(Exit::Rejected);
    }
    let (status, path) = match write_key(ctx, &args.id, "design", "design", &args.value)? {
        Ok(found) => found,
        Err(exit) => return Ok(exit),
    };
    if status == "draft" {
        ctx.out.line(&format!("design set {}: {} (local draft; promote가 출하 소유)", args.id, args.value));
        return Ok(Exit::Success);
    }
    let message = format!("design {} {}", args.id, args.value);
    let ready = rounds_mutation_sync_paths(&ctx.home, ctx.git, ctx.env, ctx.clock, ctx.out, &message, &[path])?;
    ctx.out.line(&format!("design set {}: {}{}", args.id, args.value, mutation_state_suffix(ready)));
    Ok(Exit::Success)
}

/// `cmd_tier_signals` — touches 의 h1·h2·문서 전용 신호(참고용). 없는 티켓은 종료 코드 1(`show` 의 2 와 다르다).
pub(crate) fn cmd_tier_signals(ctx: &Ctx, args: &ShowArgs) -> Result<Exit, PmError> {
    let home = &read_home(&ctx.home, "tier-signals", ctx.out)?;
    let id = args.id.as_str();
    let Some((_, path)) = find_ticket_exact(home, id)? else {
        ctx.out.err_line(&format!("ticket not found: {id}"));
        return Ok(Exit::Rejected);
    };
    let (fm, _) = load_ticket_mapping(home, &path)?;
    let touches: Vec<String> = match fm.get("touches") {
        Some(Value::Seq(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Str(text) if !py_strip(text).is_empty() => Some(py_strip(text).to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let tools = home.root.join(".project_manager").join("tools");
    let signals = tier_signals(ctx.git, ctx.out, &touches, &tools)?;
    let or_none = |items: &[String]| if items.is_empty() { "(none)".to_string() } else { items.join(", ") };
    let yes_no = |flag: bool| if flag { "yes" } else { "no" };
    let unresolved = &signals.unresolved_directories;
    let module_count = if unresolved.is_empty() { signals.tool_modules.len().to_string() } else { "unknown".to_string() };
    let unresolved_note = if unresolved.is_empty() { String::new() } else { format!(" · unresolved={}", unresolved.join(", ")) };
    ctx.out.line(&format!("tier signals {id} (advisory; PM confirms tier)"));
    ctx.out.line(&format!(
        "  h1 tool modules: {module_count} (2+={}) — {}{unresolved_note}",
        yes_no(signals.h1()),
        or_none(&signals.tool_modules)
    ));
    ctx.out.line(&format!("  h2 shared code: {} — {}", yes_no(!signals.shared_code.is_empty()), or_none(&signals.shared_code)));
    ctx.out.line(&format!("  docs-only: {}", yes_no(signals.docs_only)));
    Ok(Exit::Success)
}

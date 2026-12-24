//! section-add·tier·design·tier-signals (Python `cli/board_round.py`).

use crate::board::read_home;
use crate::record::record;
use crate::cli::{DesignArgs, SectionAddArgs, ShowArgs, TierArgs};
use pm_core::design_rules::validate_design;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::ticket_rules::TICKET_TIERS;
use pm_core::round_form::{render_round_form, RoundFormError};
use pm_core::round_rules::{previous_round_of_role, round_form_header_override, section_label};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::read_text_keep_newlines;
use pm_infra::paths::{rel_to_repo, tickets_dir};
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::round_maintenance::active_ticket_path;
use pm_infra::round_store::next_round_path;
use pm_infra::stores::{load_rounds, RoundsLoadError};
use pm_infra::ticket_store::{find_ticket_exact, load_error, load_ticket, load_ticket_mapping, read_ticket, write_ticket};
use pm_infra::tier_signals::docs_only;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyyaml::Value;

/// 머리말 키 하나를 바꾸거나 끝에 더한다.
fn set_key(fm: &mut Value, key: &str, value: &str) {
    let Value::Map(entries) = fm else { unreachable!("매핑 확인을 지난 머리말") };
    match entries.iter_mut().find(|(name, _)| matches!(name, Value::Str(text) if text == key)) {
        Some((_, slot)) => *slot = Value::Str(value.to_string()),
        None => entries.push((Value::Str(key.to_string()), Value::Str(value.to_string()))),
    }
}

/// 활성 티켓의 머리말 값 하나를 바꿔 올린다.
fn write_key(ctx: &Ctx, id: &str, key: &str, value: &str) -> Result<Exit, PmError> {
    record(ctx, Place::Board, &mut |ctx, edits| {
        let path = match active_ticket_path(&ctx.home, id, key, None, ctx.out)? {
            Ok((_, path)) => path,
            Err(exit) => return Ok(Planned::Stop(exit)),
        };
        let (mut fm, body) = read_ticket(edits, &ctx.home, &path)?;
        set_key(&mut fm, key, value);
        write_ticket(edits, &path, &fm, &body)?;
        Ok(Planned::Go { message: format!("{key} {id} {value}"), done: format!("{key} set {id}: {value}") })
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
    write_key(ctx, &args.id, "tier", &args.tier)
}

/// `cmd_design` — 값은 원문 그대로 적는다.
pub(crate) fn cmd_design(ctx: &Ctx, args: &DesignArgs) -> Result<Exit, PmError> {
    if let Some(reason) = validate_design(&args.value) {
        ctx.out.err_line(&reason);
        return Ok(Exit::Rejected);
    }
    write_key(ctx, &args.id, "design", &args.value)
}

/// `cmd_tier_signals` — touches 의 문서 전용 신호(참고용). 없는 티켓은 종료 코드 1(`show` 의 2 와 다르다).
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
    let documents_only = docs_only(ctx.git, ctx.out, &home.root, &touches)?;
    ctx.out.line(&format!("tier signals {id} (advisory; PM confirms tier)"));
    ctx.out.line(&format!("  docs-only: {}", if documents_only { "yes" } else { "no" }));
    Ok(Exit::Success)
}

fn cannot_section_add(ctx: &Ctx, error: impl std::fmt::Display) -> Exit {
    ctx.out.err_line(&format!("cannot section-add: {error}"));
    Exit::Rejected
}

/// `cmd_section_add` — 묶음 기록이 없는 티켓의 다음 라운드를 빈 양식으로 만들어 올린다. 쓰는 것은 `tickets/rounds/<티켓>/NN-<role>.md` 하나다.
pub(crate) fn cmd_section_add(ctx: &Ctx, args: &SectionAddArgs) -> Result<Exit, PmError> {
    let role = args.role.as_str();
    let label = match section_label(role, args.label.as_deref()) {
        Ok(Some(label)) => label,
        Ok(None) => {
            ctx.out.err_line("cannot section-add: --label 은 비어 있거나 개행을 포함할 수 없다");
            return Ok(Exit::Rejected);
        }
        Err(error) => return Ok(cannot_section_add(ctx, error)),
    };
    let today = today_local(ctx.clock)?;
    record(ctx, Place::Board, &mut |ctx, edits| section_plan(ctx, edits, &args.id, role, &label, &today))
}

fn section_plan(ctx: &Ctx, edits: &mut Edits, id: &str, role: &str, label: &str, today: &str) -> Result<Planned<String>, PmError> {
    let path = match active_ticket_path(&ctx.home, id, "section-add", Some(role), ctx.out)? {
        Ok((_, path)) => path,
        Err(exit) => return Ok(Planned::Stop(exit)),
    };
    load_ticket(&path).map_err(load_error)?;
    let spec = read_text_keep_newlines(&path).map_err(EngineError::from)?;
    let tickets = tickets_dir(&ctx.home);
    let rounds = match load_rounds(&tickets, id) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Ok(Planned::Stop(cannot_section_add(ctx, error))),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    let form = match render_round_form(role, &spec, today, previous_round_of_role(&rounds, role), &rounds, None) {
        Ok(form) => form,
        Err(RoundFormError::Rounds(error)) => return Ok(Planned::Stop(cannot_section_add(ctx, error))),
        Err(RoundFormError::Engine(error)) => return Err(error.into()),
    };
    for warning in &form.warnings {
        ctx.out.err_line(warning);
    }
    let round_path = match next_round_path(&tickets, id, role)? {
        Ok(path) => path,
        Err(error) => return Ok(Planned::Stop(cannot_section_add(ctx, error))),
    };
    edits.write(&round_path, round_form_header_override(&form.text, label, role, today).into_bytes())?;
    let shown = rel_to_repo(&ctx.home, &round_path);
    Ok(Planned::Go { message: format!("section-add {id} {role}"), done: format!("section added {id}: {label} ({role} · {today}) → {shown}") })
}

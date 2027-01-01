//! section-add (Python `cli/board_round.py`).

use crate::record::record;
use crate::cli::SectionAddArgs;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::round_form::{render_round_form, RoundFormError};
use pm_core::review_state::reviews_to_confirm;
use pm_core::round_rules::{round_form_header_override, section_label};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::read_text_keep_newlines;
use pm_infra::paths::{rel_to_repo, tickets_dir};
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::round_maintenance::active_ticket_path;
use pm_infra::round_store::next_round_path;
use pm_infra::stores::{load_rounds, RoundsLoadError};
use pm_infra::ticket_store::{load_error, load_ticket};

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
    let form = match render_round_form(role, &spec, today, reviews_to_confirm(&rounds, role), &rounds) {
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

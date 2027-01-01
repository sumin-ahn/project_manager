//! `pm board list` / `pm board show` (Python `cli/board_list.py`·`cli/board_dispatch.py` 대응).
//!
//! 인자 해석은 `cli.rs`(clap)가 한다. 명령 함수는 실행 맥락을 받아 `Result<Exit, PmError>` 를 돌려준다.

use crate::cli::{ListArgs, ShowArgs};
use crate::dispatch::path_failure;
use pm_core::board_command_rules::read_pm_inputs;
use pm_core::board_dashboard::file_ticket_id;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::review_state::{render_pm_review_summary, review_engine_error};
use pm_core::round_rules::render_rounds_for_show;
use pm_core::ticket_access::{
    area_owner_in_use, distinct_area_owners, in_default_view, str_or_empty, ticket_is_mine, with_task_now, ViewInputs,
};
use pm_core::ticket_rules::{tag_values, PyTypeError, ACTIVE_STATUS_DIRS, STATUS_DIRS};
use pm_infra::board_git;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::fnmatch::glob_names;
use pm_infra::git::GitRunner;
use pm_infra::out::Out;
use pm_infra::paths::{
    board_root_at, display, has_area_registry, home_at, rel_to_repo, resolve_read_board, tickets_dir,
};
use pm_infra::lease_store::{session_name, user_name};
use pm_infra::pool_store::read_records;
use pm_infra::session_board::{hidden_line, hidden_rounds};
use pm_infra::session_store::caller;
use pm_infra::stores::{areas_rows, load_rounds, RoundsLoadError};
use pm_infra::ticket_access::{distinct_ticket_users, validate_actor_task};
use pm_infra::ticket_links::{counted, links_to, mentions, relations, row, Mention, Row};
use pm_infra::ticket_store::{find_ticket, load_ticket_mapping, load_ticket_soft, name_order, tickets_numbered, FindTicketError};
use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const DISCARDED: &str = "discarded";

/// Python 이 잡지 않는 `TypeError` — traceback 대신 엔진 오류 한 줄.
fn type_error(error: PyTypeError) -> PmError {
    EngineError::new("형식 오류", error.0).into()
}

/// `_read_home` — 읽기 명령의 Home 과 첫 줄 대상 저장소 안내.
pub(crate) fn read_home(base: &Home, subcommand: &str, out: &Out) -> Result<Home, PmError> {
    home_to_read(base, subcommand, Some(out))
}

/// 읽기 명령의 Home. 대상 저장소의 줄은 `out` 이 있을 때만 낸다(JSON 에는 섞지 않는다).
fn home_to_read(base: &Home, subcommand: &str, out: Option<&Out>) -> Result<Home, PmError> {
    let (root, data_home) = resolve_read_board(base).map_err(path_failure)?;
    let role = if data_home.is_some() {
        "worktree"
    } else if has_area_registry(&base.root)? {
        "PM 홈"
    } else {
        "역할 미상"
    };
    let mut text = format!("대상 저장소: {} ({role})", display(&base.root));
    if let Some(pm_home) = &data_home {
        let inputs = read_pm_inputs(subcommand).expect("읽기 명령의 입력 표");
        text.push_str(&format!(" → PM 입력 대상 저장소: {} (PM 홈 대체 입력: {inputs})", display(pm_home)));
    }
    if let Some(out) = out {
        out.line(&text);
        out.flush();
    }
    if let Some(pm_home) = data_home {
        return Ok(home_at(&base.root, Some(&pm_home), Some(&root))?);
    }
    if root == board_root_at(&base.root)? {
        return Ok(base.clone());
    }
    Ok(home_at(&base.root, Some(&base.root), Some(&root))?)
}

/// `sorted(Path.glob("T-*.md"))` — Path 정렬이라 이 OS 의 이름 순서(`name_order`)를 따른다.
fn ticket_paths(home: &Home, status: &str) -> Result<Vec<PathBuf>, PmError> {
    ticket_paths_in(Os::CURRENT, &tickets_dir(home).join(status))
}

/// `ticket_paths` 의 본체 — `os` 의 Path 순서로 `dir` 안 `T-*.md` 를 늘어놓는다.
fn ticket_paths_in(os: Os, dir: &Path) -> Result<Vec<PathBuf>, PmError> {
    let mut names = glob_names(dir, "T-*.md")?;
    names.sort_by_key(|name| name_order(os, name));
    Ok(names.into_iter().map(|n| dir.join(n)).collect())
}

/// `cmd_list`.
pub fn cmd_list(ctx: &Ctx, args: &ListArgs) -> Result<Exit, PmError> {
    list_tickets(ctx, args, !args.json)
}

/// 티켓 목록. `freshness` 가 거짓이면 board 를 원격과 견준 줄을 만들지 않는다.
pub(crate) fn list_tickets(ctx: &Ctx, args: &ListArgs, freshness: bool) -> Result<Exit, PmError> {
    let home = &home_to_read(&ctx.home, "list", (!args.json).then_some(ctx.out))?;
    let (out, env, git) = (ctx.out, ctx.env, ctx.git);
    let explicit_mine = args.mine;
    let task_lens = args.task.as_deref();
    // areas.md 는 파이썬처럼 처음 필요할 때 읽는다(읽기 실패가 나는 시점을 맞춘다).
    let mut areas_cache: Option<Vec<pm_core::ticket_access::AreaRow>> = None;
    let areas = |cache: &mut Option<Vec<_>>| -> Result<Vec<pm_core::ticket_access::AreaRow>, PmError> {
        if cache.is_none() {
            *cache = Some(areas_rows(home)?);
        }
        Ok(cache.clone().unwrap())
    };
    if let Some(task) = task_lens {
        validate_actor_task(home, task)?;
    }
    if task_lens.is_some() && explicit_mine {
        out.err_line("[중단] --task 는 --mine 과 함께 쓸 수 없다 — 뷰 스코프는 하나만 지정하라.");
        return Ok(Exit::Rejected);
    }
    let mine = explicit_mine || task_lens.is_some();
    if args.all && mine {
        out.err_line("[중단] --all 은 --mine/--task 와 함께 쓸 수 없다 — 뷰 스코프는 하나만 지정하라.");
        return Ok(Exit::Rejected);
    }
    let default_view = !args.all && !mine;
    let session_view = default_view;
    let slot_scoped = task_lens.is_some();
    let (my_user, my_slot): (Option<String>, Option<String>) = if let Some(task) = task_lens {
        (user_name(home, git, None)?, Some(task.to_string()))
    } else {
        let resolve_identity = mine || default_view;
        let my_user = if resolve_identity { user_name(home, git, None)? } else { None };
        let my_slot = if resolve_identity { session_name(home, env, None)? } else { Some(String::new()) };
        if mine && my_slot.is_none() {
            out.err_line("(비바인딩 — 세션 미해소·claim 필터 비활성; `--task <task>` 로 지정)");
        }
        (my_user, my_slot)
    };
    let area_in_use = (mine || default_view) && area_owner_in_use(&areas(&mut areas_cache)?);
    let multi_user = (mine || default_view)
        && (distinct_ticket_users(home, out)? > 1 || distinct_area_owners(&areas(&mut areas_cache)?) > 1);
    let areas = if mine || default_view { areas(&mut areas_cache)? } else { Vec::new() };
    let allowed: Vec<&str> = match args.status.as_deref() {
        Some("all") => STATUS_DIRS.to_vec(),
        Some(s) => vec![STATUS_DIRS.iter().copied().find(|d| *d == s).unwrap()],
        None => ACTIVE_STATUS_DIRS.to_vec(),
    };
    let inputs = ViewInputs {
        areas: &areas,
        my_user: my_user.as_deref(),
        my_slot: my_slot.as_deref(),
        area_owner_in_use: area_in_use,
        multi_user,
    };
    let names = match my_slot.as_deref().filter(|slot| !slot.is_empty()) {
        Some(slot) => read_records(home).map_err(EngineError::from)?.task_names(slot),
        None => Vec::new(),
    };
    let mut rows: Vec<(&str, Value, PathBuf)> = Vec::new();
    let mut strict_exclude_fired = false;
    for status in STATUS_DIRS {
        if !allowed.contains(&status) {
            continue;
        }
        for path in ticket_paths(home, status)? {
            let Some((fm, _)) = load_ticket_soft(home, &path, out) else { continue };
            let fm = with_task_now(fm, &names);
            if let Some(tag) = args.tag.as_deref().filter(|t| !t.is_empty()) {
                if !tag_values(&fm).map_err(type_error)?.iter().any(|t| t == tag) {
                    continue;
                }
            }
            if session_view {
                if in_default_view(&inputs, status, &fm, my_user.as_deref(), multi_user).map_err(type_error)? {
                    rows.push((status, fm, path));
                } else if multi_user && !strict_exclude_fired {
                    strict_exclude_fired =
                        in_default_view(&inputs, status, &fm, my_user.as_deref(), false).map_err(type_error)?
                            || in_default_view(&inputs, status, &fm, None, false).map_err(type_error)?;
                }
                continue;
            }
            if mine
                && !ticket_is_mine(&inputs, status, &fm, my_slot.as_deref(), multi_user, slot_scoped)
                    .map_err(type_error)?
            {
                if multi_user
                    && !strict_exclude_fired
                    && ticket_is_mine(&inputs, status, &fm, my_slot.as_deref(), false, slot_scoped)
                        .map_err(type_error)?
                {
                    strict_exclude_fired = true;
                }
                continue;
            }
            rows.push((status, fm, path));
        }
    }
    if (mine || session_view) && multi_user && (strict_exclude_fired || my_user.is_none()) {
        out.err_line(
            "⚠ 세션격리(strict-exclude): 다중사용자 보드에서 귀속이 미해소되거나 현재 사용자와 어긋난 티켓을 이 뷰에서 제외했다. 단일 사용자인데 email(git config user.email)을 바꿨다면 옛 티켓의 created_by/claimed_by 가 옛 email 이다(머리말을 고쳐 맞춘다). 진짜 다중사용자면 정체성 설정 `pm board init --owner <you>`.",
        );
    }
    if freshness {
        print_board_freshness(home, env, git, out)?;
    }
    if args.json {
        let ctx = &Ctx { home: home.clone(), ..*ctx };
        let records = read_records(home).map_err(EngineError::from)?;
        let tickets = rows.iter().map(|(status, fm, path)| Ok(JValue::Obj(row(ctx, &records, status, fm, path)?.fields()))).collect::<Result<Vec<_>, PmError>>()?;
        print_json(out, vec![("tickets".to_string(), JValue::Arr(tickets))]);
        return Ok(Exit::Success);
    }
    if rows.is_empty() {
        out.line("(no tickets)");
        return Ok(Exit::Success);
    }
    for (status, fm, path) in &rows {
        let tags = tag_values(fm).map_err(type_error)?.join(",");
        let claimed = str_or_empty(fm, "claimed_by").map_err(type_error)?;
        let title = match fm.get("title") {
            None => String::new(),
            Some(v) if !v.truthy() => String::new(),
            Some(Value::Str(s)) => s.chars().take(60).collect(),
            Some(other) => {
                return Err(EngineError::new("형식 오류", format!("글이 아니다 ({})", other.type_name())).into())
            }
        };
        // 머리말에 id 키가 없으면 파일 이름 ID(Python 판은 `KeyError: 'id'`, 다른 동작 1).
        let id = match fm.get("id") {
            Some(id) => py_str(id),
            None => file_ticket_id(&path.file_name().expect("glob 이 돌려준 이름").to_string_lossy()),
        };
        out.line(&format!("  [{status:<7}] {id}  {title:<60}  {claimed:<18}  {tags}"));
    }
    Ok(Exit::Success)
}

/// `_print_board_freshness` — stderr 한 줄, 원격-추적 상태 검증 여부를 돌려준다.
fn print_board_freshness(home: &Home, env: &Env, git: &dyn GitRunner, out: &Out) -> Result<bool, PmError> {
    let (text, verified) = board_git::freshness(git, home, env)?;
    if let Some(text) = text {
        out.err_line(&text);
    }
    Ok(verified)
}

/// `cmd_show`. 티켓이 없으면 `ticket not found: <ID>` 와 인자 오류(2).
pub fn cmd_show(ctx: &Ctx, args: &ShowArgs) -> Result<Exit, PmError> {
    let home = &home_to_read(&ctx.home, "show", (!args.json).then_some(ctx.out))?;
    let (out, env, git) = (ctx.out, ctx.env, ctx.git);
    let numbered;
    let args = if args.id.is_empty() || !args.id.bytes().all(|byte| byte.is_ascii_digit()) {
        args
    } else {
        match numbered_ticket(home, args, out)? {
            Ok(id) => {
                numbered = ShowArgs { id, links: args.links, json: args.json };
                &numbered
            }
            Err(exit) => return Ok(exit),
        }
    };
    let id = args.id.as_str();
    let (status, path) = match find_ticket(home, id, out) {
        Ok(found) => found,
        Err(FindTicketError::NotFound(msg) | FindTicketError::Duplicate(msg)) => {
            out.err_line(&msg);
            return Ok(Exit::UsageError);
        }
        Err(FindTicketError::Engine(error)) => return Err(error.into()),
    };
    let read = &Ctx { home: home.clone(), ..*ctx };
    if args.json {
        return show_json(read, args, &status, &path);
    }
    if board_git::enabled(home, env)? && board_git::upstream(git, home)?.is_some() {
        let verified = print_board_freshness(home, env, git, out)?;
        print_ticket_remote_mismatch(home, env, git, out, id, &status, verified)?;
    }
    out.line(&format!("-- {id} ({status}/) --"));
    relation_lines(read, args, &status, &path)?.iter().for_each(|line| out.line(line));
    out.line("");
    let body = pm_infra::fs::read_text(&path).map_err(EngineError::from)?;
    out.line(&body);
    // 판정을 내지 않은 리뷰 세션에는 그 티켓의 구현 라운드를 보이지 않는다.
    let hidden = match caller(&ctx.home, env)? {
        Some(row) => hidden_rounds(ctx, &row)?,
        None => Vec::new(),
    };
    let mut rounds = match load_rounds(&tickets_dir(home), id) {
        Ok(r) => r,
        Err(RoundsLoadError::Rounds(e)) => {
            out.err_line(&format!("⚠ 라운드 조회 실패: {e}"));
            return Ok(Exit::Success);
        }
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    let all = rounds.len();
    rounds.retain(|round| !hidden.iter().any(|(ticket, file)| ticket == id && *file == round.file_name));
    if rounds.len() < all {
        out.line(&hidden_line(all - rounds.len()));
    }
    if !rounds.is_empty() {
        out.line(&format!("-- 라운드 {}건 --\n", rounds.len()));
        out.line(&render_rounds_for_show(&rounds));
        let summary = render_pm_review_summary(&body, &rounds).map_err(review_engine_error)?;
        if !summary.is_empty() {
            out.line(&summary);
        }
        let pending: Vec<&str> = rounds.iter().filter(|r| r.pending).map(|r| r.file_name.as_str()).collect();
        if !pending.is_empty() {
            out.line(&format!("-- 돌려받지 않은 라운드 {}건: {} --", pending.len(), pending.join(", ")));
        }
    }
    Ok(Exit::Success)
}

/// 숫자만 적은 것의 티켓. 하나가 아니면 보이고 끝낸다.
fn numbered_ticket(home: &Home, args: &ShowArgs, out: &Out) -> Result<Result<String, Exit>, PmError> {
    let found = match args.id.parse() {
        Ok(number) => tickets_numbered(home, out, number)?,
        Err(_) => Vec::new(),
    };
    Ok(Err(match found.as_slice() {
        [] => {
            out.err_line(&format!("번호가 {} 인 티켓이 없다", args.id));
            Exit::UsageError
        }
        [(id, ..)] => return Ok(Ok(id.clone())),
        several => {
            let title = |path: &Path| load_ticket_soft(home, path, out).and_then(|(fm, _)| fm.get("title").map(py_str)).unwrap_or_default();
            let mut lines: Vec<String> = several.iter().map(|(id, status, path)| format!("{id} ({status}) {}", title(path))).collect();
            lines.push(format!("하나를 보려면: `pm board show {}`", several[several.len() - 1].0));
            // JSON 을 읽는 쪽에는 표준 출력을 비운다.
            lines.iter().for_each(|line| if args.json { out.err_line(line) } else { out.line(line) });
            if args.json { Exit::Rejected } else { Exit::Success }
        }
    }))
}

/// 앱이 읽는 JSON 의 판.
const JSON_SCHEMA: i128 = 1;

fn print_json(out: &Out, mut fields: Vec<(String, JValue)>) {
    fields.insert(0, ("schema".to_string(), JValue::Int(JSON_SCHEMA)));
    out.machine_line(&dumps(&JValue::Obj(fields), JsonLayout::OneLine));
}

/// `show` 의 첫머리. 버린 까닭과 이어진 티켓이고, 있는 것만 적는다. `--links` 면 적은 티켓과 적은 곳을 더한다.
fn relation_lines(ctx: &Ctx, args: &ShowArgs, status: &str, path: &Path) -> Result<Vec<String>, PmError> {
    let id = args.id.as_str();
    // 머리말을 읽을 수 없는 티켓도 글은 보인다.
    let Some((fm, _)) = load_ticket_soft(&ctx.home, path, ctx.out) else { return Ok(Vec::new()) };
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let (this, found) = (row(ctx, &records, status, &fm, path)?, relations(ctx, &records, id)?);
    let mut lines = Vec::new();
    lines.extend((status == DISCARDED).then(|| format!("버린 티켓이다. {}", this.ended)));
    let mut part = |head: &str, rows: &[Row]| lines.extend((!rows.is_empty()).then(|| format!("{head}: {}", rows.iter().map(Row::line).collect::<Vec<_>>().join(", "))));
    part("까닭에 적힌 티켓", &found.taken_by);
    part("먼저 끝낼 티켓", &found.waits_for);
    part("이 티켓을 기다리는 티켓", &found.waited_by);
    if !found.cluster_members.is_empty() {
        lines.push(format!("묶음 {}: {}", this.cluster, found.cluster_members.join(", ")));
    }
    if args.links {
        let to = links_to(ctx, &records, id)?;
        lines.push(format!("이 티켓이 적은 티켓 {}", to.len()));
        lines.extend(to.iter().map(|row| format!("  {}", row.line())));
        let from = mentions(ctx, &[id.to_string()])?.remove(id).unwrap_or_default();
        lines.push(format!("이 티켓을 적은 파일 {}{}", from.len(), if from.is_empty() { String::new() } else { format!(" ({})", counted(ctx, &from)) }));
        let more = |count: usize| if count > 1 { format!(" (모두 {count}곳)") } else { String::new() };
        lines.extend(from.iter().map(|found| format!("  {}:{}{}  {}", found.path, found.line, more(found.count), found.text)));
    }
    Ok(lines)
}

fn show_json(ctx: &Ctx, args: &ShowArgs, status: &str, path: &Path) -> Result<Exit, PmError> {
    let id = args.id.as_str();
    let (fm, body) = load_ticket_mapping(&ctx.home, path)?;
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let (mut fields, found) = (row(ctx, &records, status, &fm, path)?.fields(), relations(ctx, &records, id)?);
    let links = |rows: &[Row]| JValue::Arr(rows.iter().map(Row::link).collect());
    let (to, from) = if args.links {
        let from = mentions(ctx, &[id.to_string()])?.remove(id).unwrap_or_default();
        (links(&links_to(ctx, &records, id)?), JValue::Arr(from.iter().map(Mention::json).collect()))
    } else {
        (JValue::Null, JValue::Null)
    };
    let more = [
        ("path", JValue::Str(rel_to_repo(&ctx.home, path).replace('\\', "/"))),
        ("body", JValue::Str(body)),
        ("waits_for", links(&found.waits_for)),
        ("waited_by", links(&found.waited_by)),
        ("taken_by", links(&found.taken_by)),
        ("cluster_members", JValue::Arr(found.cluster_members.into_iter().map(JValue::Str).collect())),
        ("links_to", to),
        ("links_from", from),
    ];
    fields.extend(more.into_iter().map(|(key, value)| (key.to_string(), value)));
    print_json(ctx.out, fields);
    Ok(Exit::Success)
}

/// `_print_ticket_remote_mismatch`.
fn print_ticket_remote_mismatch(
    home: &Home,
    env: &Env,
    git: &dyn GitRunner,
    out: &Out,
    ticket_id: &str,
    local_status: &str,
    snapshot_verified: bool,
) -> Result<(), PmError> {
    if !snapshot_verified || !STATUS_DIRS.contains(&local_status) || !board_git::enabled(home, env)? {
        return Ok(());
    }
    let Some(upstream) = board_git::upstream(git, home)? else { return Ok(()) };
    let tracking = upstream.tracking();
    let Some(remote_status) = board_git::remote_ticket_status(git, home, &tracking, ticket_id)? else { return Ok(()) };
    if remote_status == local_status {
        return Ok(());
    }
    let gap = match board_git::behind(git, home, &tracking)? {
        Some(n) => format!("behind {n}"),
        None => "behind 판정불가".into(),
    };
    out.err_line(&format!(
        "⚠ {ticket_id} 로컬 사본 stale — 로컬 status={local_status} · 원격-추적 status={remote_status}({gap}). `pm board list` 로 board-git freshness 를 확인하거나 `pm bootstrap` 으로 받은 뒤 재조회하라."
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 대소문자만 다른 접두 ID 티켓 — Windows 는 소문자 글 순, 그 밖은 글자 순(대문자가 먼저).
    #[test]
    fn ticket_paths_follow_each_os_path_order() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("cli-ticket-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let written = ["T-pay-002-b.md", "T-PAY-001-a.md", "T-Pay-003-c.md", "T-0001-x.md", "note.md"];
        for name in written {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let listed = |os| -> Vec<String> {
            let paths = ticket_paths_in(os, &dir).unwrap();
            paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        let windows = listed(Os::Windows);
        let other = listed(Os::Other);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(windows, ["T-0001-x.md", "T-PAY-001-a.md", "T-pay-002-b.md", "T-Pay-003-c.md"]);
        assert_eq!(other, ["T-0001-x.md", "T-PAY-001-a.md", "T-Pay-003-c.md", "T-pay-002-b.md"]);
    }
}

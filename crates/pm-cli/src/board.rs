//! `pm board list` / `pm board show`.

use crate::out::{err_line, flush, line};
use pm_pycompat::pyfmt::{py_repr_str, py_str};
use pm_pycompat::pyyaml::Value;
use pm_core::review::render_pm_review_summary;
use pm_core::round_rules::render_rounds_for_show;
use pm_core::ticket_access::{
    area_owner_in_use, distinct_area_owners, in_default_view, str_or_empty, ticket_is_mine, ticket_users,
    validate_task_name, ViewInputs,
};
use pm_core::ticket_rules::{tag_values, PyTypeError, ACTIVE_STATUS_DIRS, STATUS_DIRS};
use pm_infra::board_git;
use pm_infra::fnmatch::glob_names;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::paths::{board_root_at, display, has_area_registry, home_at, resolve_read_board, tickets_dir, Home};
use pm_infra::stores::{areas_rows, load_rounds, session_name, user_name, RoundsLoadError, Uncaught};
use pm_infra::ticket_store::{find_ticket, load_ticket_soft};
use std::path::PathBuf;

const LIST_USAGE: &str =
    "usage: pm board list [-h] [--status {open,claimed,blocked,done,discarded,all}] [--tag TAG] [--mine] [--all] [--task 이름]";
const SHOW_USAGE: &str = "usage: pm board show [-h] T-NNNN";

/// 파이썬에서 잡지 않는 예외로 끝나는 경로 — 원본은 traceback 을 내고 rc 1 이다(문구는 다르다).
enum Fail {
    Uncaught(String),
    Exit(i32),
}

impl From<Uncaught> for Fail {
    fn from(u: Uncaught) -> Self {
        Fail::Uncaught(u.0)
    }
}

impl From<PyTypeError> for Fail {
    fn from(e: PyTypeError) -> Self {
        Fail::Uncaught(format!("TypeError: {}", e.0))
    }
}

pub fn main(args: &[String]) -> i32 {
    let Some(sub) = args.first() else {
        err_line("usage: pm board {list,show} ...");
        err_line("pm board: error: the following arguments are required: cmd");
        return 2;
    };
    let parsed = match sub.as_str() {
        "list" => parse_list(&args[1..]).map(Cmd::List),
        "show" => parse_show(&args[1..]).map(Cmd::Show),
        other => {
            err_line("usage: pm board {list,show} ...");
            err_line(&format!(
                "pm board: error: argument cmd: invalid choice: {} (이 시작품은 'list', 'show' 만 옮겼다)",
                py_repr_str(other)
            ));
            return 2;
        }
    };
    let cmd = match parsed {
        Ok(cmd) => cmd,
        Err(code) => return code,
    };
    let root = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => {
            err_line(&format!("[중단] 현재 폴더를 읽지 못했다: {e}"));
            return 1;
        }
    };
    let base = home_at(&root, None, None);
    let subcommand = match cmd {
        Cmd::List(_) => "list",
        Cmd::Show(_) => "show",
    };
    let home = match read_home(&base, subcommand) {
        Ok(h) => h,
        Err(msg) => {
            err_line(&format!("[중단] 소유 PM 홈을 확정할 수 없습니다: {msg}"));
            return 1;
        }
    };
    let git = RealGit;
    let result = match cmd {
        Cmd::List(a) => cmd_list(&home, &a, &git),
        Cmd::Show(id) => cmd_show(&home, &id, &git),
    };
    match result {
        Ok(code) | Err(Fail::Exit(code)) => code,
        Err(Fail::Uncaught(msg)) => {
            flush();
            err_line(&format!("[엔진 오류] {msg}"));
            1
        }
    }
}

enum Cmd {
    List(ListArgs),
    Show(String),
}

#[derive(Default)]
struct ListArgs {
    status: Option<String>,
    tag: Option<String>,
    mine: bool,
    all: bool,
    task: Option<String>,
}

fn usage_error(usage: &str, prog: &str, msg: &str) -> i32 {
    err_line(usage);
    err_line(&format!("{prog}: error: {msg}"));
    2
}

/// argparse 의 긴 옵션 접두 축약(`--sta` → `--status`)과 `--opt=값` 표기를 받는다.
fn resolve_long(opt: &str, known: &[&'static str]) -> Result<&'static str, String> {
    if let Some(exact) = known.iter().find(|k| **k == opt) {
        return Ok(exact);
    }
    let hits: Vec<&&str> = known.iter().filter(|k| k.starts_with(opt)).collect();
    match hits.len() {
        1 => Ok(hits[0]),
        0 => Err(String::new()),
        _ => Err(format!(
            "ambiguous option: {opt} could match {}",
            hits.iter().map(|h| h.to_string()).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn parse_list(args: &[String]) -> Result<ListArgs, i32> {
    const PROG: &str = "pm board list";
    let known = ["--status", "--tag", "--mine", "--all", "--task", "--help"];
    let mut a = ListArgs::default();
    let mut unknown: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let raw = &args[i];
        i += 1;
        if raw == "-h" {
            print_list_help();
            return Err(0);
        }
        if !raw.starts_with("--") || raw == "--" {
            unknown.push(raw.clone());
            continue;
        }
        let (name, inline) = match raw.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (raw.as_str(), None),
        };
        let opt = match resolve_long(name, &known) {
            Ok(o) => o,
            Err(msg) if msg.is_empty() => {
                unknown.push(raw.clone());
                continue;
            }
            Err(msg) => return Err(usage_error(LIST_USAGE, PROG, &msg)),
        };
        let mut value = |label: &str| -> Result<String, i32> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            match args.get(i) {
                Some(v) if !(v.starts_with('-') && v.len() > 1) => {
                    i += 1;
                    Ok(v.clone())
                }
                _ => Err(usage_error(LIST_USAGE, PROG, &format!("argument {label}: expected one argument"))),
            }
        };
        match opt {
            "--help" => {
                print_list_help();
                return Err(0);
            }
            "--status" => {
                let v = value("--status")?;
                if !STATUS_DIRS.contains(&v.as_str()) && v != "all" {
                    let choices: Vec<String> =
                        STATUS_DIRS.iter().chain(["all"].iter()).map(|c| py_repr_str(c)).collect();
                    return Err(usage_error(
                        LIST_USAGE,
                        PROG,
                        &format!("argument --status: invalid choice: {} (choose from {})", py_repr_str(&v), choices.join(", ")),
                    ));
                }
                a.status = Some(v);
            }
            "--tag" => a.tag = Some(value("--tag")?),
            "--task" => a.task = Some(value("--task")?),
            "--mine" | "--all" if inline.is_some() => {
                return Err(usage_error(LIST_USAGE, PROG, &format!("argument {opt}: ignored explicit argument {}", py_repr_str(inline.as_deref().unwrap()))));
            }
            "--mine" => a.mine = true,
            "--all" => a.all = true,
            _ => unreachable!(),
        }
    }
    if !unknown.is_empty() {
        err_line("usage: pm board [-h] {list,show} ...");
        err_line(&format!("pm board: error: unrecognized arguments: {}", unknown.join(" ")));
        return Err(2);
    }
    Ok(a)
}

fn print_list_help() {
    line(LIST_USAGE);
    line("");
    line("options:");
    line("  -h, --help            show this help message and exit");
    line("  --status {open,claimed,blocked,done,discarded,all}");
    line("  --tag TAG");
    line("  --mine");
    line("  --all");
    line("  --task 이름");
}

fn parse_show(args: &[String]) -> Result<String, i32> {
    const PROG: &str = "pm board show";
    let mut positional: Vec<&String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut only_positional = false;
    for raw in args {
        if !only_positional && (raw == "-h" || raw == "--help") {
            line(SHOW_USAGE);
            line("");
            line("positional arguments:\n  T-NNNN\n\noptions:\n  -h, --help  show this help message and exit");
            return Err(0);
        }
        if !only_positional && raw == "--" {
            only_positional = true;
            continue;
        }
        if !only_positional && raw.starts_with('-') && raw.len() > 1 {
            unknown.push(raw.clone());
        } else {
            positional.push(raw);
        }
    }
    if positional.is_empty() {
        return Err(usage_error(SHOW_USAGE, PROG, "the following arguments are required: T-NNNN"));
    }
    unknown.extend(positional[1..].iter().map(|s| s.to_string()));
    if !unknown.is_empty() {
        err_line("usage: pm board [-h] {list,show} ...");
        err_line(&format!("pm board: error: unrecognized arguments: {}", unknown.join(" ")));
        return Err(2);
    }
    Ok(positional[0].clone())
}

/// `_read_home` — 읽기 명령의 Home 과 첫 줄 대상 저장소 안내.
fn read_home(base: &Home, subcommand: &str) -> Result<Home, String> {
    let (root, data_home) = resolve_read_board(base).map_err(|e| e.0)?;
    let role = if data_home.is_some() {
        "worktree"
    } else if has_area_registry(&base.root) {
        "PM 홈"
    } else {
        "역할 미상"
    };
    let mut text = format!("대상 저장소: {} ({role})", display(&base.root));
    if let Some(pm_home) = &data_home {
        let inputs = if subcommand == "list" { "board·areas·local.conf·lease" } else { "board" };
        text.push_str(&format!(" → PM 입력 대상 저장소: {} (PM 홈 대체 입력: {inputs})", display(pm_home)));
    }
    line(&text);
    flush();
    if let Some(pm_home) = data_home {
        return Ok(home_at(&base.root, Some(&pm_home), Some(&root)));
    }
    if root == board_root_at(&base.root) {
        return Ok(base.clone());
    }
    Ok(home_at(&base.root, Some(&base.root), Some(&root)))
}

/// `sorted(Path.glob("T-*.md"))`.
fn ticket_paths(home: &Home, status: &str) -> Vec<PathBuf> {
    let dir = tickets_dir(home).join(status);
    let mut names = glob_names(&dir, "T-*.md");
    names.sort();
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// `_distinct_ticket_users` — 디렉터리 읽기 순서(정렬 없음)로 훑는다(경고 순서도 같다).
fn distinct_ticket_users(home: &Home) -> Result<usize, Fail> {
    let mut users: Vec<String> = Vec::new();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        for name in glob_names(&dir, "T-*.md") {
            let Some((fm, _)) = load_ticket_soft(home, &dir.join(name)) else { continue };
            users.extend(ticket_users(&fm)?);
        }
    }
    users.sort();
    users.dedup();
    Ok(users.len())
}

fn cmd_list(home: &Home, args: &ListArgs, git: &dyn GitRunner) -> Result<i32, Fail> {
    let explicit_mine = args.mine;
    let task_lens = args.task.as_deref();
    // areas.md 는 파이썬처럼 처음 필요할 때 읽는다(읽기 실패가 나는 시점을 맞춘다).
    let mut areas_cache: Option<Vec<pm_core::ticket_access::AreaRow>> = None;
    let areas = |cache: &mut Option<Vec<_>>| -> Result<Vec<pm_core::ticket_access::AreaRow>, Fail> {
        if cache.is_none() {
            *cache = Some(areas_rows(home)?);
        }
        Ok(cache.clone().unwrap())
    };
    if let Some(task) = task_lens {
        let registered: Vec<String> = areas(&mut areas_cache)?
            .iter()
            .filter_map(|row| pm_core::areas_rules::row_get(row, "repo").filter(|r| !r.is_empty()).map(str::to_string))
            .collect();
        if let Err(e) = validate_task_name(task, &registered) {
            err_line(&format!(
                "[중단] {e} — `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다."
            ));
            return Err(Fail::Exit(1));
        }
    }
    if task_lens.is_some() && explicit_mine {
        err_line("[중단] --task 는 --mine 과 함께 쓸 수 없다 — 뷰 스코프는 하나만 지정하라.");
        return Err(Fail::Exit(1));
    }
    let mine = explicit_mine || task_lens.is_some();
    if args.all && mine {
        err_line("[중단] --all 은 --mine/--task 와 함께 쓸 수 없다 — 뷰 스코프는 하나만 지정하라.");
        return Err(Fail::Exit(1));
    }
    let default_view = !args.all && !mine;
    let session_view = default_view;
    let slot_scoped = task_lens.is_some();
    let (my_user, my_slot): (Option<String>, Option<String>) = if let Some(task) = task_lens {
        (user_name(home, git)?, Some(task.to_string()))
    } else {
        let resolve_identity = mine || default_view;
        let my_user = if resolve_identity { user_name(home, git)? } else { None };
        let my_slot = if resolve_identity { session_name(home) } else { Some(String::new()) };
        if mine && my_slot.is_none() {
            err_line("(비바인딩 — 세션 미해소·claim 필터 비활성; `--task <task>` 로 지정)");
        }
        (my_user, my_slot)
    };
    let area_in_use = (mine || default_view) && area_owner_in_use(&areas(&mut areas_cache)?);
    let multi_user = (mine || default_view)
        && (distinct_ticket_users(home)? > 1 || distinct_area_owners(&areas(&mut areas_cache)?) > 1);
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
    let mut rows: Vec<(&str, Value)> = Vec::new();
    let mut strict_exclude_fired = false;
    for status in STATUS_DIRS {
        if !allowed.contains(&status) {
            continue;
        }
        for path in ticket_paths(home, status) {
            let Some((fm, _)) = load_ticket_soft(home, &path) else { continue };
            if let Some(tag) = args.tag.as_deref().filter(|t| !t.is_empty()) {
                if !tag_values(&fm)?.iter().any(|t| t == tag) {
                    continue;
                }
            }
            if session_view {
                if in_default_view(&inputs, status, &fm, my_user.as_deref(), multi_user)? {
                    rows.push((status, fm));
                } else if multi_user && !strict_exclude_fired {
                    strict_exclude_fired = in_default_view(&inputs, status, &fm, my_user.as_deref(), false)?
                        || in_default_view(&inputs, status, &fm, None, false)?;
                }
                continue;
            }
            if mine && !ticket_is_mine(&inputs, status, &fm, my_slot.as_deref(), multi_user, slot_scoped)? {
                if multi_user
                    && !strict_exclude_fired
                    && ticket_is_mine(&inputs, status, &fm, my_slot.as_deref(), false, slot_scoped)?
                {
                    strict_exclude_fired = true;
                }
                continue;
            }
            rows.push((status, fm));
        }
    }
    if (mine || session_view) && multi_user && (strict_exclude_fired || my_user.is_none()) {
        err_line(
            "⚠ 세션격리(strict-exclude): 다중사용자 보드에서 귀속이 미해소되거나 현재 사용자와 어긋난 티켓을 이 뷰에서 제외했다. 단일 사용자인데 email(git config user.email)을 바꿨다면 옛 티켓 귀속(old→new)이 어긋나 2인으로 오판된 것 — created_by/claimed_by 를 backfill 로 일치시킨다: `python3 .project_manager/tools/board.py migrate-identity --task <task> --dry-run` (단일-세션 op·다른 세션 claim 중 실행 금지). 진짜 다중사용자면 정체성 설정 `board init --owner <you>`.",
        );
    }
    print_board_freshness(home, git);
    if rows.is_empty() {
        line("(no tickets)");
        return Ok(0);
    }
    for (status, fm) in &rows {
        let tags = tag_values(fm)?.join(",");
        let claimed = str_or_empty(fm, "claimed_by")?;
        let title = match fm.get("title") {
            None => String::new(),
            Some(v) if !v.truthy() => String::new(),
            Some(Value::Str(s)) => s.chars().take(60).collect(),
            Some(other) => {
                return Err(Fail::Uncaught(format!("TypeError: '{}' object is not subscriptable", other.type_name())))
            }
        };
        let Some(id) = fm.get("id") else {
            return Err(Fail::Uncaught("KeyError: 'id'".into()));
        };
        line(&format!("  [{status:<7}] {}  {title:<60}  {claimed:<18}  {tags}", py_str(id)));
    }
    Ok(0)
}

/// `_print_board_freshness` — stderr 한 줄, 원격-추적 상태 검증 여부를 돌려준다.
fn print_board_freshness(home: &Home, git: &dyn GitRunner) -> bool {
    let (text, verified) = board_git::freshness(git, home);
    if let Some(text) = text {
        err_line(&text);
    }
    verified
}

fn cmd_show(home: &Home, id: &str, git: &dyn GitRunner) -> Result<i32, Fail> {
    let (status, path) = match find_ticket(home, id) {
        Ok(found) => found,
        Err(msg) => {
            err_line(&msg);
            return Ok(2);
        }
    };
    if board_git::enabled(home) {
        if let Some(upstream) = board_git::upstream(git, home) {
            let verified = print_board_freshness(home, git);
            let _ = upstream;
            print_ticket_remote_mismatch(home, git, id, &status, verified);
        }
    }
    line(&format!("-- {id} ({status}/) --\n"));
    let body = pm_infra::fs::read_text(&path).map_err(Uncaught::from)?;
    line(&body);
    let rounds = match load_rounds(&tickets_dir(home), id) {
        Ok(r) => r,
        Err(RoundsLoadError::Rounds(e)) => {
            err_line(&format!("⚠ 라운드 조회 실패: {e}"));
            return Ok(0);
        }
        Err(RoundsLoadError::Uncaught(u)) => return Err(u.into()),
    };
    if !rounds.is_empty() {
        line(&format!("-- 라운드 {}건 --\n", rounds.len()));
        line(&render_rounds_for_show(&rounds));
        let summary = render_pm_review_summary(&body, &rounds);
        if !summary.is_empty() {
            line(&summary);
        }
        let pending: Vec<&str> = rounds.iter().filter(|r| r.pending).map(|r| r.file_name.as_str()).collect();
        if !pending.is_empty() {
            line(&format!("-- 돌려받지 않은 라운드 {}건: {} --", pending.len(), pending.join(", ")));
        }
    }
    Ok(0)
}

/// `_print_ticket_remote_mismatch`.
fn print_ticket_remote_mismatch(
    home: &Home,
    git: &dyn GitRunner,
    ticket_id: &str,
    local_status: &str,
    snapshot_verified: bool,
) {
    if !snapshot_verified || !STATUS_DIRS.contains(&local_status) || !board_git::enabled(home) {
        return;
    }
    let Some(upstream) = board_git::upstream(git, home) else { return };
    let tracking = upstream.tracking();
    let Some(remote_status) = board_git::remote_ticket_status(git, home, &tracking, ticket_id) else { return };
    if remote_status == local_status {
        return;
    }
    let gap = match board_git::behind(git, home, &tracking) {
        Some(n) => format!("behind {n}"),
        None => "behind 판정불가".into(),
    };
    err_line(&format!(
        "⚠ {ticket_id} 로컬 사본 stale — 로컬 status={local_status} · 원격-추적 status={remote_status}({gap}). `board.py list` 로 board-git freshness 를 확인하거나 board pull 후 재조회하라."
    ));
}

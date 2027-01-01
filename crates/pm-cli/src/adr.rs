//! `pm adr new|edit|discard`.
//!
//! `new` 차례: slug·요약·ID 검사(rc 2) → 발행하지 않는 까닭을 모두 모음(rc 1) → 개정이면 모순 범위를 쓰기 전에 모음(다른 동작 4) →
//! 편집 짜기(대상·README 규칙 위반은 엔진 오류) → 미리보기 또는 올리기 → 새 문서에 이 세션의 표시 → 출력.
//! 경고 줄은 없다(Python 의 경고 다섯은 쓰기 전 엔진 오류, 다른 동작 1). 끝 줄바꿈이 붙은 slug 는 쓰기 전에 rc 2 다(28).

use crate::cli::{fix_reason, flag, list_option, one_line, text, value, PmCommand};
use crate::fix_cmd::{fix_json_flag, given, list_text, run_at_home, Plan};
use crate::text_arg::fix_texts;
use clap::{error::ErrorKind, ArgAction, ArgMatches, Command};
use pm_core::adr_rules::{adr_id, parse_adr_num, summary_problem, validate_slug, BODY_SECTIONS, MISSION};
use pm_core::exit::{Exit, PmError};
use pm_core::fix_rules::{list_edit, ListEdit};
use pm_core::shell_render::shlex_quote;
use crate::session_cmd::{confirmed, labeled, refuse_in_sandbox, shared_note, show_next, stop_if_any};
use pm_infra::adr_contradiction::{collect_reference_scope, default_scope_files, format_advisory};
use pm_infra::adr_fix::{changed_missions, plan_adr_discard, plan_adr_edit, AdrEdit};
use pm_infra::adr_issue::{plan_adr, AdrInput};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::lease_store::identity_tag;
use pm_infra::home_docs::{home_rel, mark_new_doc, spike_problem};
use pm_infra::paths::{decisions_dir, display, log_file};
use pm_infra::session_board::records_of;
use pm_infra::session_store::caller;
use pm_infra::ticket_lint::LintCtx;
use pm_infra::wiki_lint::lint_adr_lifecycle;
use pm_infra::record_push::{push_record, Edits, Place, Planned};
use pm_pycompat::pyfmt::{py_isspace, py_strip};

/// 하위 명령 이름.
pub const ADR_COMMAND: &str = "adr";
const SCOPES: [&str; 2] = ["internal-process", MISSION];
const STATUSES: [&str; 2] = ["proposed", "accepted"];
const README_NAME: &str = "README.md";

/// `pm adr new` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdrNewArgs {
    pub title: String,
    pub summary: String,
    pub slug: String,
    pub scope: String,
    pub author: String,
    pub status: String,
    pub amends: Vec<String>,
    pub supersedes: Vec<String>,
    pub refines: Vec<String>,
    pub related: Vec<String>,
    pub tags: Vec<String>,
    pub user_ack: Option<String>,
    pub dry_run: bool,
}

/// `pm adr edit` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdrEditArgs {
    pub number: u64,
    /// `text` 의 새 글은 적힌 그대로다. `-` 는 부를 때 표준 입력으로 바뀐다.
    pub edit: AdrEdit,
    pub user_ack: Option<String>,
    pub dry_run: bool,
    pub json: bool,
}

/// `pm adr discard` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdrDiscardArgs {
    pub number: u64,
    pub reason: String,
    pub user_ack: Option<String>,
    pub dry_run: bool,
    pub json: bool,
}

/// `pm adr …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdrCommand {
    New(AdrNewArgs),
    Edit(AdrEditArgs),
    Discard(AdrDiscardArgs),
}

/// 되풀이해 모으는 값 인자.
fn repeated(id: &'static str, long: &'static str, name: &'static str) -> clap::Arg {
    value(id).long(long).value_name(name).action(ArgAction::Append)
}

/// 바로잡는 것과 결정을 바꾸는 것을 가르는 기준. `new` 와 `edit` 의 도움말이 같은 글을 쓴다.
const WHEN_NEW: &str = "읽는 사람이 앞으로 다르게 하게 되면 결정이 바뀐 것이다. 새 기록을 낸다(pm adr new --amends, --supersedes)";

fn number() -> clap::Arg {
    value("number").value_name("번호").required(true).value_parser(parse_adr_num).help("결정 기록의 번호. 118, 0118, ADR-0118")
}

fn fix_ack() -> clap::Arg {
    value("user_ack").long("user-ack").value_name("ADR-NNNN").help("사용자가 미션 범위의 결정이 바뀌는 것을 확인했다. 값은 이 명령에 준 번호다")
}

/// 결정 기록의 목록 값. 번호는 `ADR-NNNN` 으로 맞춘다.
fn adr_list(id: &'static str, option: &'static str, help: &'static str) -> clap::Arg {
    let read = move |text: &str| {
        if text.starts_with("--") {
            return Err(format!("{option} 의 값이 없다"));
        }
        let ids = |words: Vec<String>| words.iter().map(|word| parse_adr_num(word).map(adr_id)).collect::<Result<Vec<_>, _>>();
        Ok(match list_edit(option, text)? {
            ListEdit::Set(words) => ListEdit::Set(ids(words)?),
            ListEdit::Change { add, drop } => ListEdit::Change { add: ids(add)?, drop: ids(drop)? },
        })
    };
    list_option(id, option, help).value_name("번호,…|+번호,-번호|none").value_parser(read)
}

fn edit_subcommand() -> Command {
    Command::new("edit")
        .about("올린 결정 기록을 바로잡는다. 예: pm adr edit 0118 '한 시간마다' '하루마다'")
        .after_help(format!("고르는 기준:\n  오타, 제목, 태그, 배경의 글, 빠뜨린 관계는 이 명령으로 고친다\n  {WHEN_NEW}\n  두 번 냈거나 하지 않은 결정은 pm adr discard 로 물린다\n  고칠 글이 길면 파일을 고치고 pm session submit 으로 올린다"))
        .arg(number())
        .arg(value("old").value_name("옛 글").allow_hyphen_values(true).requires("new").help("본문에서 바꿀 글. 한 곳에만 있어야 한다"))
        .arg(value("new").value_name("새 글").allow_hyphen_values(true).help("바꿔 넣을 글. 빈 글이면 지우고, `-` 면 표준 입력에서 읽는다"))
        .arg(value("title").long("title").value_parser(one_line).help("새 제목. 색인도 함께 바뀌고 파일 이름은 그대로다"))
        .arg(value("status").long("status").value_parser(STATUSES).help("accepted 는 정한 것, proposed 는 제안"))
        .arg(adr_list("amends", "--amends", "이 결정이 한 부분을 바꾸는 앞 결정"))
        .arg(adr_list("supersedes", "--supersedes", "이 결정이 통째로 바꾸는 앞 결정"))
        .arg(adr_list("refines", "--refines", "그대로 두고 덧붙이는 앞 결정"))
        .arg(list_option("related", "--related", "함께 볼 결정이나 조사"))
        .arg(list_option("tags", "--tags", "태그"))
        .arg(fix_ack())
        .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"))
        .arg(fix_json_flag())
}

fn discard_subcommand() -> Command {
    Command::new("discard")
        .about("잘못 만든 결정 기록을 물린다. 파일과 번호는 남고, 색인에서 빠지고, 바꾸던 앞 결정이 되돌아온다.")
        .arg(number())
        .arg(fix_reason().help("까닭. 기록의 머리와 log 에 남는다"))
        .arg(fix_ack())
        .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"))
        .arg(fix_json_flag())
}

pub fn adr_command() -> Command {
    let new = Command::new("new")
        .about("결정 기록을 만들어 원격까지 올린다.")
        .after_help("고르는 기준:\n  결정 기록은 까닭을 모르면 나중에 뒤집을 결정에 쓴다. 만드는 방법은 티켓에 적는다\n  앞 결정의 한 부분이 바뀌면 --amends, 통째로 바뀌면 --supersedes, 그대로 두고 덧붙이면 --refines\n  ".to_owned() + WHEN_NEW + "\n  오타나 제목처럼 결정이 그대로면 pm adr edit 로 바로잡는다")
        .arg(value("title").long("title").required(true).help("제목 한 줄"))
        .arg(value("summary").long("summary").value_name("한 줄").required(true).help("무엇을 왜 정했는가 한 줄. 본문 머리, 색인, log 에 든다"))
        .arg(value("slug").long("slug").required(true).help("파일 이름에 들 영어 이름. 예: refund-rule"))
        .arg(value("scope").long("scope").value_parser(SCOPES).default_value(SCOPES[0]).help("mission 은 프로젝트의 목표나 안전 기준을 바꾸는 결정"))
        .arg(value("author").long("author").default_value("").help("적을 사람. 없으면 이 PC 의 사용자와 이 세션의 이름"))
        .arg(value("status").long("status").value_parser(STATUSES).default_value(STATUSES[1]).help("accepted 는 정한 것, proposed 는 제안"))
        .arg(repeated("amends", "amends", "ADR-NNNN").help("이 결정이 한 부분을 바꾸는 앞 결정(되풀이)"))
        .arg(repeated("supersedes", "supersedes", "ADR-NNNN").help("이 결정이 통째로 바꾸는 앞 결정(되풀이)"))
        .arg(repeated("refines", "refines", "ADR-NNNN").help("그대로 두고 덧붙이는 앞 결정(되풀이)"))
        .arg(repeated("related", "related", "ID").help("함께 볼 결정이나 조사. 쉼표로 나누거나 되풀이한다"))
        .arg(repeated("tags", "tags", "TAG").help("태그. 쉼표로 나누거나 되풀이한다"))
        .arg(value("user_ack").long("user-ack").value_name("slug").help("사용자가 미션 범위의 결정을 확인했다. 값은 --slug 와 같다"))
        .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"));
    Command::new(ADR_COMMAND)
        .about("결정 기록(ADR)을 만들고 바로잡는다.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(new)
        .subcommand(edit_subcommand())
        .subcommand(discard_subcommand())
}

fn many(matches: &ArgMatches, id: &str) -> Vec<String> {
    matches.get_many::<String>(id).map(|values| values.cloned().collect()).unwrap_or_default()
}

fn one(matches: &ArgMatches, id: &str) -> String {
    matches.get_one::<String>(id).cloned().expect("clap 이 확인한 인자")
}

pub fn parse_adr(matches: &ArgMatches) -> Result<PmCommand, clap::Error> {
    let (name, m) = matches.subcommand().expect("adr 의 하위 명령은 필수");
    Ok(PmCommand::Adr(match name {
        "new" => AdrCommand::New(AdrNewArgs {
            title: one(m, "title"),
            summary: one(m, "summary"),
            slug: one(m, "slug"),
            scope: one(m, "scope"),
            author: one(m, "author"),
            status: one(m, "status"),
            amends: many(m, "amends"),
            supersedes: many(m, "supersedes"),
            refines: many(m, "refines"),
            related: many(m, "related"),
            tags: many(m, "tags"),
            user_ack: m.get_one::<String>("user_ack").cloned(),
            dry_run: m.get_flag("dry_run"),
        }),
        "edit" => AdrCommand::Edit(parse_edit(m)?),
        "discard" => AdrCommand::Discard(AdrDiscardArgs {
            number: *m.get_one("number").expect("필수 인자"),
            reason: one(m, "reason"),
            user_ack: text(m, "user_ack"),
            dry_run: m.get_flag("dry_run"),
            json: m.get_flag("json"),
        }),
        other => unreachable!("정의하지 않은 adr 하위 명령: {other}"),
    }))
}

fn parse_edit(m: &ArgMatches) -> Result<AdrEditArgs, clap::Error> {
    let number = *m.get_one("number").expect("필수 인자");
    let edit = AdrEdit {
        text: text(m, "old").zip(text(m, "new")),
        title: text(m, "title"),
        status: text(m, "status"),
        amends: m.get_one("amends").cloned(),
        supersedes: m.get_one("supersedes").cloned(),
        refines: m.get_one("refines").cloned(),
        related: m.get_one("related").cloned(),
        tags: m.get_one("tags").cloned(),
    };
    if edit == AdrEdit::default() {
        let text = format!("고칠 것을 적지 않았다. 예: `pm adr edit {number:04} '<옛 글>' '<새 글>'`. 고칠 수 있는 것은 `pm adr edit --help` 에 있다\n");
        return Err(clap::Error::raw(ErrorKind::MissingRequiredArgument, text));
    }
    Ok(AdrEditArgs { number, edit, user_ack: text(m, "user_ack"), dry_run: m.get_flag("dry_run"), json: m.get_flag("json") })
}

pub fn run_adr(ctx: &Ctx, command: &AdrCommand) -> Result<Exit, PmError> {
    match command {
        AdrCommand::New(args) => cmd_new(ctx, args),
        AdrCommand::Edit(args) => cmd_edit(ctx, args),
        AdrCommand::Discard(args) => cmd_discard(ctx, args),
    }
}

/// `re.split(r"[,\s]+", token)` 의 빈 조각을 뺀 앞뒤 공백 없는 조각들.
fn split_tokens(tokens: &[String]) -> Vec<String> {
    tokens
        .iter()
        .flat_map(|token| token.split(|c: char| c == ',' || py_isspace(c)))
        .map(py_strip)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// `_parse_id_list(tokens)` — 조각마다 ADR 번호. 틀린 조각은 Python `ValueError` 글.
fn parse_ids(tokens: &[String]) -> Result<Vec<u64>, String> {
    split_tokens(tokens).iter().map(|part| parse_adr_num(part)).collect()
}

/// 개정 대상 ID 형식 오류 — `[중단]` 한 줄과 종료 코드 2.
fn id_error(ctx: &Ctx, error: &str) -> Exit {
    ctx.out.err_line(&format!("[중단] 개정대상 ID 형식 오류 — {error} (`ADR-NNNN` 또는 숫자만 허용)"));
    Exit::UsageError
}

/// `cmd_new`.
fn cmd_new(ctx: &Ctx, args: &AdrNewArgs) -> Result<Exit, PmError> {
    if let Err(error) = validate_slug(&args.slug) {
        ctx.out.err_line(&format!("[중단] {error}"));
        return Ok(Exit::UsageError);
    }
    if let Some(problem) = summary_problem(&args.summary) {
        ctx.out.err_line(&format!("[중단] {problem}"));
        return Ok(Exit::UsageError);
    }
    let parsed = (|| Ok::<_, String>((parse_ids(&args.amends)?, parse_ids(&args.supersedes)?, parse_ids(&args.refines)?)))();
    let (amends, supersedes, refines) = match parsed {
        Ok(ids) => ids,
        Err(error) => return Ok(id_error(ctx, &error)),
    };
    let author = if args.author.is_empty() { identity_tag(&ctx.home, ctx.env, ctx.git, None, None)?.unwrap_or_default() } else { args.author.clone() };
    let input = AdrInput {
        title: args.title.clone(),
        summary: args.summary.clone(),
        slug: args.slug.clone(),
        scope: args.scope.clone(),
        author,
        status: args.status.clone(),
        amends,
        supersedes,
        refines,
        related: split_tokens(&args.related),
        tags: split_tokens(&args.tags),
    };
    stop_if_any(&issue_problems(ctx, args, &input)?)?;
    let decisions = decisions_dir(&ctx.home);
    let readme = decisions.join(README_NAME);
    let date = today_local(ctx.clock)?;
    let log = log_file(&ctx.home);
    let mut preview = Edits::in_repo(&ctx.home.root);
    let mut plan = plan_adr(&mut preview, &decisions, &readme, &log, &date, &input)?;
    let targets: Vec<u64> = input.amends.iter().chain(&input.supersedes).copied().collect();
    // 모순 범위는 쓰기 전에 모은다(읽기 실패가 ADR 을 쓴 뒤에 나지 않게, 다른 동작 4). 그래서 이 실행이 쓰는 새 ADR·README·log 는
    // 범위에 들지 않는다. 제목에 개정 대상 wikilink 가 들면 Python(쓴 뒤 모음)은 그 셋을 안내하고 여기는 세지 않는다(다른 동작 30).
    let scope = if targets.is_empty() { None } else { Some(collect_reference_scope(&ctx.home.root, &targets, &default_scope_files(&ctx.home)?)?) };
    let amended: Vec<String> = targets.iter().map(|n| adr_id(*n)).collect();
    if args.dry_run {
        ctx.out.line(&format!("[dry-run] 발행 예정: {} → {}", adr_id(plan.number), display(&plan.adr_path)));
        ctx.out.line("\n── 신규 ADR 파일 ──");
        ctx.out.line(&plan.adr_text);
        for path in &plan.targets {
            ctx.out.line(&format!("── back-ref 기록: {} ──", file_name(path)));
        }
        ctx.out.line("\n── log decide entry ──");
        ctx.out.line(plan.log_entry.trim_start_matches('\n'));
        if let Some(scope) = scope {
            ctx.out.line(&format_advisory(&adr_id(plan.number), &amended, &scope));
        }
        return Ok(Exit::Success);
    }
    confirm_missions(ctx, &mut preview, args.user_ack.as_deref(), &args.slug, &format!("새 기록: {}", args.title))?;
    refuse_in_sandbox(ctx)?;
    let recorded = push_record(ctx, Place::Home, &mut |edits| {
        let done = plan_adr(edits, &decisions, &readme, &log, &date, &input)?;
        Ok(Planned::Go { message: format!("adr new {}", adr_id(done.number)), done })
    })?
    .unwrap_or_else(|_| unreachable!("멈추지 않는 plan 이다"));
    let note = shared_note("PM 홈에 올림", &recorded);
    plan = recorded.done;
    let shown = home_rel(&ctx.home, &plan.adr_path);
    ctx.out.line(&format!("{} 발행: {shown}{note}", adr_id(plan.number)));
    ctx.out.line(&labeled("채울 절", &format!("{}. 채운 뒤 `pm session submit '<제목>'`", BODY_SECTIONS.join(", "))));
    if let Some(scope) = scope {
        ctx.out.line(&labeled("개정한 결정", &amended.join(", ")));
        ctx.out.line(&format_advisory(&adr_id(plan.number), &amended, &scope));
    }
    if let Some(row) = caller(&ctx.home, ctx.env)? {
        // 본문을 채울 문서라 이 세션이 고치는 중인 것으로 둔다.
        mark_new_doc(ctx, &records_of(ctx)?, row.id, &shown)?;
        show_next(ctx, Some(&row))?;
    }
    Ok(Exit::Success)
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 발행하지 않는 까닭 전부. 미리보기는 확인을 묻지 않는다.
fn issue_problems(ctx: &Ctx, args: &AdrNewArgs, input: &AdrInput) -> Result<Vec<String>, PmError> {
    let mut problems = Vec::new();
    if args.scope == MISSION && !args.dry_run && !confirmed(ctx, args.user_ack.as_deref(), &args.slug)? {
        problems.push(format!(
            "미션 범위의 결정은 사용자의 확인이 있어야 한다. 사용자에게 물을 것: \"{}\" 을 미션 범위의 결정으로 발행할까? 요약: {}. 그러라고 하면 같은 명령에 `--user-ack {}` 를 붙인다",
            args.title, args.summary, args.slug
        ));
    }
    for related in &input.related {
        problems.extend(spike_problem(&ctx.home, related, false)?);
    }
    let lint = LintCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    problems.extend(lint_adr_lifecycle(&lint)?.into_iter().map(|finding| format!("{}: {}", finding.label, finding.detail)));
    Ok(problems)
}

/// 세션의 편집이 미션 범위의 기록의 상태나 관계를 바꾸면 사용자의 확인을 받는다. 내부 범위의 기록을 고쳐 따라 바뀌는 것도 같다.
fn confirm_missions(ctx: &Ctx, edits: &mut Edits, ack: Option<&str>, target: &str, why: &str) -> Result<(), PmError> {
    let changed = changed_missions(ctx, edits)?;
    if changed.is_empty() || confirmed(ctx, ack, target)? {
        return Ok(());
    }
    Err(PmError::Reject(format!(
        "멈춤: 미션 범위의 결정은 사용자의 확인이 있어야 한다. 사용자에게 물을 것: 미션 범위의 결정 {} 의 상태나 관계를 바꿀까? {why}. 그러라고 하면 같은 명령에 `--user-ack {target}` 를 붙인다\n바뀐 것 없음",
        changed.join(", ")
    )))
}

/// 고치거나 물리기 앞의 확인. 미리보기와 어차피 멈출 고침은 묻지 않는다.
fn confirm_fix(ctx: &Ctx, plan: Plan, dry_run: bool, ack: Option<&str>, number: u64, why: &str) -> Result<(), PmError> {
    if dry_run {
        return Ok(());
    }
    let mut edits = Edits::in_repo(&ctx.home.root);
    if plan(ctx, &mut edits)?.blocked.is_empty() {
        confirm_missions(ctx, &mut edits, ack, &adr_id(number), why)?;
    }
    Ok(())
}

fn edit_line(number: u64, edit: &AdrEdit) -> String {
    let mut line = format!("pm adr edit {number:04}");
    if let Some((old, new)) = &edit.text {
        line += &format!(" {} {}", shlex_quote(old), shlex_quote(new));
    }
    let list = |edit: &Option<ListEdit>| edit.as_ref().map(list_text);
    let options = [
        ("--title", edit.title.clone()),
        ("--status", edit.status.clone()),
        ("--amends", list(&edit.amends)),
        ("--supersedes", list(&edit.supersedes)),
        ("--refines", list(&edit.refines)),
        ("--related", list(&edit.related)),
        ("--tags", list(&edit.tags)),
    ];
    options.into_iter().filter_map(|(option, value)| Some((option, value?))).fold(line, |line, (option, value)| line + &given(option, &value))
}

fn cmd_edit(ctx: &Ctx, args: &AdrEditArgs) -> Result<Exit, PmError> {
    let mut edit = args.edit.clone();
    edit.text = edit.text.map(|(old, new)| fix_texts(&old, &new)).transpose()?;
    if let Some(title) = edit.title.as_ref().filter(|title| title.contains('|')) {
        return Err(PmError::Reject(format!("멈춤: 제목에 `|` 를 쓰지 않는다. 색인 표의 칸에 든다: {title}\n바뀐 것 없음")));
    }
    let plan = |ctx: &Ctx, edits: &mut Edits| plan_adr_edit(ctx, args.number, &edit, edits);
    let command = edit_line(args.number, &edit);
    confirm_fix(ctx, &plan, args.dry_run, args.user_ack.as_deref(), args.number, &format!("부른 명령: {command}"))?;
    run_at_home(ctx, "adr edit", &command, &plan, args.dry_run, args.json)
}

fn cmd_discard(ctx: &Ctx, args: &AdrDiscardArgs) -> Result<Exit, PmError> {
    let plan = |ctx: &Ctx, edits: &mut Edits| plan_adr_discard(ctx, args.number, &args.reason, edits);
    let command = format!("pm adr discard {:04}{}", args.number, given("--reason", &args.reason));
    confirm_fix(ctx, &plan, args.dry_run, args.user_ack.as_deref(), args.number, &format!("부른 명령: {command}"))?;
    run_at_home(ctx, "adr discard", &command, &plan, args.dry_run, args.json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<AdrCommand, clap::Error> {
        let argv = ["pm", ADR_COMMAND].iter().chain(args).map(std::ffi::OsString::from);
        match crate::cli::parse(argv)?.command {
            PmCommand::Adr(command) => Ok(command),
            _ => panic!("adr 가 아니다"),
        }
    }

    /// 인자 기본값·되풀이·쉼표 묶음(설계 5절), 필수 인자와 고정 값 밖은 2.
    #[test]
    fn new_arguments_like_argparse() {
        let AdrCommand::New(args) = parsed(&["new", "--title", "", "--summary", "", "--slug", "s", "--amends", "ADR-1", "--amends", "2,3", "--tags", "a b"]).unwrap() else { panic!() };
        assert_eq!((args.scope.as_str(), args.status.as_str(), args.author.as_str()), ("internal-process", "accepted", ""));
        assert_eq!(args.amends, ["ADR-1", "2,3"]);
        assert_eq!(parse_ids(&args.amends), Ok(vec![1, 2, 3]));
        assert_eq!(split_tokens(&args.tags), ["a", "b"]);
        for bad in [&["new", "--slug", "s", "--summary", "s"][..], &["new", "--title", "t", "--summary", "s"], &["new", "--title", "t", "--slug", "s"], &["new", "--title", "t", "--summary", "s", "--slug", "s", "--scope", "x"], &["new", "--title", "t", "--summary", "s", "--slug", "s", "--status", "superseded"]] {
            assert_eq!(parsed(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
    }

    /// 글과 옵션을 함께 주고, 글은 `-` 로 시작해도 된다. 고칠 것이 없거나 새 글이 빠지거나 번호와 목록의 꼴이 틀리면 2 다.
    #[test]
    fn edit_arguments() {
        let AdrCommand::Edit(args) = parsed(&["edit", "ADR-118", "- 옛", "-", "--amends", "-42,+ADR-0043", "--tags", "none", "--dry-run"]).unwrap() else { panic!() };
        assert_eq!((args.number, args.dry_run, args.edit.text.clone()), (118, true, Some(("- 옛".into(), "-".into()))));
        assert_eq!(args.edit.amends, Some(ListEdit::Change { add: vec!["ADR-0043".into()], drop: vec!["ADR-0042".into()] }));
        assert_eq!(edit_line(118, &args.edit), "pm adr edit 0118 '- 옛' - --amends +ADR-0043,-ADR-0042 --tags none");
        for bad in [&["edit", "118"][..], &["edit", "118", "옛"], &["edit", "x", "--title", "t"], &["edit", "118", "--amends", "x"], &["edit", "118", "--amends", "--tags"], &["edit", "118", "--status", "superseded"], &["edit", "118", "--title", ""], &["discard", "118"], &["discard", "118", "--reason", " "]] {
            assert_eq!(parsed(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
    }
}

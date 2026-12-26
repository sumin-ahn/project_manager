//! `pm adr new|contradiction-lint` (Python `cli/adr_cmd.py`·`cli/contradiction_lint.py`).
//!
//! `new` 차례: slug·요약·ID 검사(rc 2) → 발행하지 않는 까닭을 모두 모음(rc 1) → 개정이면 모순 범위를 쓰기 전에 모음(다른 동작 4) →
//! 편집 짜기(대상·README 규칙 위반은 엔진 오류) → 미리보기 또는 올리기 → 새 문서에 이 세션의 표시 → 출력.
//! 경고 줄은 없다(Python 의 경고 다섯은 쓰기 전 엔진 오류, 다른 동작 1). `contradiction-lint` 는 ID 를 `parse_adr_num` 으로 읽고
//! 틀리면 rc 2(다른 동작 5), 새 ADR 파일이 없으면 엔진 오류(6)다. 끝 줄바꿈이 붙은 slug 는 쓰기 전에 rc 2 다(28).

use crate::cli::{flag, value, PmCommand};
use clap::{ArgAction, ArgMatches, Command};
use pm_core::adr_rules::{adr_id, parse_adr_num, summary_problem, validate_slug, BODY_SECTIONS};
use pm_core::exit::{EngineError, Exit, PmError};
use crate::session_cmd::{confirmed, labeled, refuse_in_sandbox, shared_note, show_next, stop_if_any};
use pm_infra::adr_contradiction::{adr_title, build_prompt, collect_reference_scope, default_scope_files, format_advisory};
use pm_infra::adr_issue::{find_target_file, plan_adr, AdrInput};
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::read_text;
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
const MISSION: &str = "mission";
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

/// `pm adr contradiction-lint` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContradictionArgs {
    pub new_adr: String,
    pub amends: Vec<String>,
    pub supersedes: Vec<String>,
    pub show_prompt: bool,
}

/// `pm adr …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdrCommand {
    New(AdrNewArgs),
    ContradictionLint(ContradictionArgs),
}

/// 되풀이해 모으는 값 인자.
fn repeated(id: &'static str, long: &'static str, name: &'static str) -> clap::Arg {
    value(id).long(long).value_name(name).action(ArgAction::Append)
}

pub fn adr_command() -> Command {
    let new = Command::new("new")
        .about("결정 기록을 만들어 원격까지 올린다.")
        .after_help("고르는 기준:\n  결정 기록은 까닭을 모르면 나중에 뒤집을 결정에 쓴다. 만드는 방법은 티켓에 적는다\n  앞 결정의 한 부분이 바뀌면 --amends, 통째로 바뀌면 --supersedes, 그대로 두고 덧붙이면 --refines")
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
    let lint = Command::new("contradiction-lint")
        .about("바뀐 결정을 가리키는 문서를 찾는다. 틀린 줄이 남았는지는 읽어서 본다.")
        .arg(value("new_adr").long("new-adr").value_name("ADR-NNNN").required(true).help("새로 만든 결정"))
        .arg(repeated("amends", "amends", "ADR-NNNN").help("그 결정이 한 부분을 바꾼 앞 결정(되풀이)"))
        .arg(repeated("supersedes", "supersedes", "ADR-NNNN").help("그 결정이 통째로 바꾼 앞 결정(되풀이)"))
        .arg(flag("show_prompt", "show-prompt").help("문서를 견주어 보게 할 글도 보인다"));
    Command::new(ADR_COMMAND)
        .about("결정 기록(ADR)을 만들고, 바뀐 결정을 가리키는 문서를 찾는다.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(new)
        .subcommand(lint)
}

fn many(matches: &ArgMatches, id: &str) -> Vec<String> {
    matches.get_many::<String>(id).map(|values| values.cloned().collect()).unwrap_or_default()
}

fn one(matches: &ArgMatches, id: &str) -> String {
    matches.get_one::<String>(id).cloned().expect("clap 이 확인한 인자")
}

pub fn parse_adr(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("adr 의 하위 명령은 필수");
    PmCommand::Adr(match name {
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
        "contradiction-lint" => AdrCommand::ContradictionLint(ContradictionArgs {
            new_adr: one(m, "new_adr"),
            amends: many(m, "amends"),
            supersedes: many(m, "supersedes"),
            show_prompt: m.get_flag("show_prompt"),
        }),
        other => unreachable!("정의하지 않은 adr 하위 명령: {other}"),
    })
}

pub fn run_adr(ctx: &Ctx, command: &AdrCommand) -> Result<Exit, PmError> {
    match command {
        AdrCommand::New(args) => cmd_new(ctx, args),
        AdrCommand::ContradictionLint(args) => cmd_contradiction_lint(ctx, args),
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

/// `_load_adr` — 새 ADR 파일의 제목과 글. 파일이 없으면 엔진 오류(다른 동작 6).
fn load_new_adr(ctx: &Ctx, number: u64) -> Result<(String, String), EngineError> {
    let decisions = decisions_dir(&ctx.home);
    let Some(path) = find_target_file(&decisions, number)? else {
        return Err(EngineError::new("OS 오류", format!("새 ADR {} 파일을 decisions/ 에서 못 찾음", adr_id(number))));
    };
    let text = read_text(&path)?;
    Ok((adr_title(&text), text))
}

/// `contradiction_lint.main`.
fn cmd_contradiction_lint(ctx: &Ctx, args: &ContradictionArgs) -> Result<Exit, PmError> {
    let parsed = (|| Ok::<_, String>((parse_ids(&args.amends)?, parse_ids(&args.supersedes)?, parse_adr_num(&args.new_adr)?)))();
    let (amends, supersedes, new_number) = match parsed {
        Ok(ids) => ids,
        Err(error) => return Ok(id_error(ctx, &error)),
    };
    let targets: Vec<u64> = amends.into_iter().chain(supersedes).collect();
    if targets.is_empty() {
        ctx.out.line("[모순 lint] 개정 대상(--amends/--supersedes) 없음 — 신규 plain 발행은 참조 스코프가 없어 no-op(개정만 남은 모순을 만든다).");
        return Ok(Exit::Success);
    }
    let new_id = adr_id(new_number);
    let (title, text) = load_new_adr(ctx, new_number)?;
    let scope = collect_reference_scope(&ctx.home.root, &targets, &default_scope_files(&ctx.home)?)?;
    let target_ids: Vec<String> = targets.iter().map(|n| adr_id(*n)).collect();
    ctx.out.line(&format_advisory(&new_id, &target_ids, &scope));
    if args.show_prompt && !scope.is_empty() {
        ctx.out.line("\n── LLM 탐지 프롬프트 ──");
        ctx.out.line(&build_prompt(&new_id, &title, &text, &scope));
    }
    Ok(Exit::Success)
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
        assert_eq!(parsed(&["contradiction-lint"]).unwrap_err().exit_code(), 2);
    }
}

//! `pm log add|edit|discard|tail|archive|material`.
//!
//! `tail` 과 `material` 밖의 명령은 원격까지 올린 뒤에 파일을 바꾼다. Python 판과 다른 곳(R5-02 설계
//! 10장): `current.md` 가 없으면 rc 2 `(… — migrate 먼저)` 가 아니라 엔진 오류 `기록 파일 없음`(다른 동작 9), 틀린 항목 날짜는
//! traceback 대신 날짜를 적은 엔진 오류(11)다. `migrate` 는 옮기지 않는다.

use crate::cli::{fix_reason, flag, value, PmCommand};
use crate::fix_cmd::{fix_json_flag, given, run_at_home};
use crate::record::record;
use crate::session_cmd::refuse_in_sandbox;
use crate::text_arg::{fix_texts, read_text_arg};
use clap::{ArgMatches, Command};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::log_entries::{build_log_entry, split_entries};
use pm_core::shell_render::shlex_quote;
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_file, read_text_keep_newlines, utf8_error_message, FsError};
use pm_infra::log_fix::{plan_log_discard, plan_log_edit};
use pm_infra::log_material::{code_checkout, materials_since, render_materials, since_instant};
use pm_infra::log_store::{append_entry, next_archive_index, ARCHIVE_DIR_NAME};
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::paths::{log_file, rel_to_repo};
use pm_infra::stores::local_config;
use pm_pycompat::pydate::{date_fromisoformat, PyDate};
use pm_pycompat::pyfmt::{py_int, py_repr_str, py_rstrip};
use std::path::Path;

/// 하위 명령 이름.
pub const LOG_COMMAND: &str = "log";
/// `pm log add` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddArgs {
    pub kind: String,
    pub title: String,
    pub text: Option<String>,
    pub task: Option<String>,
}

/// `pm log edit` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEditArgs {
    pub old: String,
    pub new: String,
    pub dry_run: bool,
    pub json: bool,
}

/// `pm log discard` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogDiscardArgs {
    pub piece: String,
    pub reason: String,
    pub dry_run: bool,
    pub json: bool,
}

/// `pm log archive` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveArgs {
    pub before: Option<String>,
    pub keep_last: Option<i64>,
    pub dry_run: bool,
}

/// `pm log …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogCommand {
    Add(AddArgs),
    Edit(LogEditArgs),
    Discard(LogDiscardArgs),
    Tail,
    Archive(ArchiveArgs),
    /// `material --since <rev>` — 릴리즈 노트의 재료.
    Material { since: String },
}

/// `_positive_int` — Python `int()` 로 읽고 1 이상만(아니면 해석 오류 2).
fn positive_int(text: &str) -> Result<i64, String> {
    let number = py_int(text).ok_or_else(|| format!("정수가 아님: {}", py_repr_str(text)))?;
    if number < 1 {
        return Err(format!("양의 정수여야 함 (≥1): {number}"));
    }
    Ok(number)
}

/// 항목 종류. 소문자와 `-` 로 된 한 낱말이다(항목의 머리에 적힌다).
fn entry_kind(text: &str) -> Result<String, String> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
        return Err("종류는 영어 소문자와 `-` 로 된 한 낱말이다. 예: decide, fix, release".into());
    }
    Ok(text.to_string())
}

/// `pm log` 의 하위 명령.
pub fn log_command() -> Command {
    Command::new(LOG_COMMAND)
        .about("프로젝트의 기록(log)을 적고 읽는다.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(
            Command::new("add")
                .about("항목 하나를 적고 원격까지 올린다. 예: pm log add fix '쿠폰 만료 오류' --task main '만료일을 하루 늦게 읽었다.'")
                .arg(value("kind").value_name("종류").required(true).value_parser(entry_kind).help("영어 소문자 한 낱말(decide, fix, release)"))
                .arg(value("title").value_name("제목").required(true).help("한 줄"))
                .arg(value("text").value_name("글").allow_hyphen_values(true).help("본문. `-` 면 표준 입력에서 읽는다"))
                .arg(value("task").long("task").value_name("이름").help("머리에 적을 task 이름")),
        )
        .subcommand(
            Command::new("edit")
                .about("적은 항목의 글을 고친다. 예: pm log edit '세 번 실패' '두 번 실패'")
                .arg(value("old").value_name("옛 글").required(true).allow_hyphen_values(true).help("바꿀 글. 머리나 본문의 한 곳에만 있어야 한다"))
                .arg(value("new").value_name("새 글").required(true).allow_hyphen_values(true).help("바꿔 넣을 글. 빈 글이면 지우고, `-` 면 표준 입력에서 읽는다"))
                .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"))
                .arg(fix_json_flag()),
        )
        .subcommand(
            Command::new("discard")
                .about("잘못 적은 항목 하나를 지운다. 지운 글은 git 이력에 남고 `pm undo` 로 되돌린다.")
                .arg(value("piece").value_name("글").required(true).allow_hyphen_values(true).help("지울 항목의 글 한 조각. 한 곳에만 있어야 한다"))
                .arg(fix_reason().help("까닭. 커밋 제목에 남는다"))
                .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다"))
                .arg(fix_json_flag()),
        )
        .subcommand(Command::new("tail").about("마지막 항목을 보인다."))
        .subcommand(
            Command::new("archive")
                .about("오래된 항목을 보관 폴더로 옮긴다. `--before` 나 `--keep-last` 하나를 준다.")
                .arg(value("before").long("before").value_name("YYYY-MM-DD").conflicts_with("keep_last").help("이 날짜보다 앞의 항목을 옮긴다"))
                .arg(
                    value("keep_last")
                        .long("keep-last")
                        .value_name("N")
                        .value_parser(positive_int)
                        .help("마지막 N개만 남기고 옮긴다"),
                )
                .arg(flag("dry_run", "dry-run").help("바꾸지 않고 무엇을 할지만 보인다")),
        )
        .subcommand(
            Command::new("material")
                .about("그 커밋 뒤에 끝난 티켓의 목표, 결정, 완료 조건을 낸다. 릴리즈 노트를 쓸 때 본다.")
                .arg(value("since").long("since").value_name("태그|커밋").required(true).help("앞 판의 태그나 커밋. `upstream.path` 의 저장소에서 찾는다")),
        )
}

pub fn parse_log(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("log 의 하위 명령은 필수");
    PmCommand::Log(match name {
        "add" => LogCommand::Add(AddArgs {
            kind: m.get_one::<String>("kind").cloned().expect("필수 인자"),
            title: m.get_one::<String>("title").cloned().expect("필수 인자"),
            text: m.get_one::<String>("text").cloned(),
            task: m.get_one::<String>("task").cloned(),
        }),
        "edit" => LogCommand::Edit(LogEditArgs {
            old: m.get_one::<String>("old").cloned().expect("필수 인자"),
            new: m.get_one::<String>("new").cloned().expect("필수 인자"),
            dry_run: m.get_flag("dry_run"),
            json: m.get_flag("json"),
        }),
        "discard" => LogCommand::Discard(LogDiscardArgs {
            piece: m.get_one::<String>("piece").cloned().expect("필수 인자"),
            reason: m.get_one::<String>("reason").cloned().expect("필수 인자"),
            dry_run: m.get_flag("dry_run"),
            json: m.get_flag("json"),
        }),
        "tail" => LogCommand::Tail,
        "archive" => LogCommand::Archive(ArchiveArgs {
            before: m.get_one::<String>("before").cloned(),
            keep_last: m.get_one::<i64>("keep_last").copied(),
            dry_run: m.get_flag("dry_run"),
        }),
        "material" => LogCommand::Material { since: m.get_one::<String>("since").cloned().expect("필수 인자") },
        other => unreachable!("정의하지 않은 log 하위 명령: {other}"),
    })
}

pub fn run_log(ctx: &Ctx, command: &LogCommand) -> Result<Exit, PmError> {
    match command {
        LogCommand::Add(args) => cmd_add(ctx, args),
        LogCommand::Edit(args) => cmd_edit(ctx, args),
        LogCommand::Discard(args) => cmd_discard(ctx, args),
        LogCommand::Tail => cmd_tail(ctx),
        LogCommand::Archive(args) => cmd_archive(ctx, args),
        LogCommand::Material { since } => cmd_material(ctx, since),
    }
}

/// 기록 파일이 없을 때의 엔진 오류(다른 동작 9).
pub(crate) fn missing_log(ctx: &Ctx, log: &Path) -> EngineError {
    EngineError::new("OS 오류", format!("기록 파일 없음: {}", rel_to_repo(&ctx.home, log)))
}

/// `current.md` 를 바이트 그대로 읽는다. 없으면 엔진 오류.
pub(crate) fn read_log(ctx: &Ctx, log: &Path) -> Result<String, EngineError> {
    if !is_file(log)? {
        return Err(missing_log(ctx, log));
    }
    Ok(read_text_keep_newlines(log)?)
}

/// `cmd_tail` — 마지막 항목을 오른쪽 공백을 떼어 한 번에, 없으면 `(entry 없음)`.
fn cmd_tail(ctx: &Ctx) -> Result<Exit, PmError> {
    let text = read_log(ctx, &log_file(&ctx.home))?;
    let (_, entries) = split_entries(&text);
    match entries.last() {
        Some((_, entry)) => ctx.out.line(py_rstrip(entry)),
        None => ctx.out.line("(entry 없음)"),
    }
    Ok(Exit::Success)
}

/// log 항목의 본문으로 적을 수 없는 까닭.
pub(crate) fn body_problem(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return Some("적을 글이 없다".into());
    }
    (!split_entries(text).1.is_empty()).then(|| "글에 항목 머리(`## [날짜]`)로 읽히는 줄이 있다. 항목은 하나씩 적는다".into())
}

/// `pm log add` — 항목 하나를 적고 올린다. 글이 없거나 항목 머리가 든 글은 적지 않는다.
fn cmd_add(ctx: &Ctx, args: &AddArgs) -> Result<Exit, PmError> {
    let one_line = |name: &str, given: &str| -> Result<String, PmError> {
        let given = given.trim();
        if given.is_empty() || given.contains(['\r', '\n']) {
            return Err(PmError::Reject(format!("멈춤: {name} 은 빈 글이 아닌 한 줄이다")));
        }
        Ok(given.to_string())
    };
    let title = one_line("제목", &args.title)?;
    let task = args.task.as_deref().map(|task| one_line("task 이름", task)).transpose()?;
    let given = args.text.as_deref().map(read_text_arg).transpose()?.unwrap_or_default().replace("\r\n", "\n");
    let body = given.trim_matches('\n');
    if let Some(problem) = body_problem(body) {
        return Err(PmError::Reject(format!("멈춤: {problem}. 무엇을 왜 했는지 적는다: pm log add {} '<제목>' '<글>'. 글이 길면 '<글>' 자리에 - 를 주고 표준 입력으로 준다", args.kind)));
    }
    refuse_in_sandbox(ctx)?;
    let log = log_file(&ctx.home);
    let date = today_local(ctx.clock)?;
    let entry = build_log_entry(&args.kind, task.as_deref(), &title, body, &date);
    record(ctx, Place::Home, &mut |ctx, edits| {
        if edits.read(&log)?.is_none() {
            return Err(missing_log(ctx, &log).into());
        }
        append_entry(edits, &log, &entry)?;
        Ok(Planned::Go { message: format!("log {}: {title}", args.kind), done: format!("✓ log 에 적었다: {date} {}", args.kind) })
    })
}

fn cmd_edit(ctx: &Ctx, args: &LogEditArgs) -> Result<Exit, PmError> {
    let (old, new) = fix_texts(&args.old, &args.new)?;
    let command = format!("pm log edit {} {}", shlex_quote(&old), shlex_quote(&new));
    run_at_home(ctx, "log edit", &command, &|ctx, edits| plan_log_edit(ctx, &old, &new, edits), args.dry_run, args.json)
}

fn cmd_discard(ctx: &Ctx, args: &LogDiscardArgs) -> Result<Exit, PmError> {
    let (piece, _) = fix_texts(&args.piece, "")?;
    let command = format!("pm log discard {}{}", shlex_quote(&piece), given("--reason", &args.reason));
    run_at_home(ctx, "log discard", &command, &|ctx, edits| plan_log_discard(ctx, &piece, &args.reason, edits), args.dry_run, args.json)
}

/// `pm log material` — 앞 판 뒤에 끝난 티켓의 재료. 아무것도 바꾸지 않는다.
fn cmd_material(ctx: &Ctx, since: &str) -> Result<Exit, PmError> {
    let rendered = (|| {
        let checkout = code_checkout(&ctx.home, &local_config(&ctx.home).map_err(EngineError::from)?)?;
        Ok(render_materials(&materials_since(&ctx.home, since_instant(ctx, &checkout, since)?)?))
    })();
    match rendered {
        Ok(text) if text.is_empty() => ctx.out.line(&format!("{since} 뒤에 끝난 티켓이 없다")),
        Ok(text) => ctx.out.text(&text),
        Err(PmError::Reject(text)) => {
            ctx.out.err_line(&format!("오류: log material 실패: {text}"));
            return Ok(Exit::Rejected);
        }
        Err(error) => return Err(error),
    }
    Ok(Exit::Success)
}

/// 보관 갈래 — 날짜(엄격히 미만) 또는 최근 개수.
enum Mode<'a> {
    Before { cutoff: PyDate, text: &'a str },
    KeepLast(usize),
}

/// 항목 날짜를 읽는다(못 읽으면 엔진 오류, 다른 동작 11).
fn entry_date(date: &str) -> Result<PyDate, EngineError> {
    date_fromisoformat(date).ok_or_else(|| EngineError::new("값 오류", format!("log 항목 날짜를 읽을 수 없음: {}", py_repr_str(date))))
}

/// `cmd_archive` — 갈래·날짜 검사 뒤 읽고 나눠, 조각과 줄인 `current.md` 를 함께 올린다.
fn cmd_archive(ctx: &Ctx, args: &ArchiveArgs) -> Result<Exit, PmError> {
    let mode = match (&args.before, args.keep_last) {
        (Some(before), None) => match date_fromisoformat(before) {
            Some(cutoff) => Mode::Before { cutoff, text: before },
            None => {
                ctx.out.err_line(&format!("--before 날짜 형식 오류: {} (YYYY-MM-DD)", py_repr_str(before)));
                return Ok(Exit::Rejected);
            }
        },
        (None, Some(keep)) => Mode::KeepLast(usize::try_from(keep).expect("해석이 1 이상만 받는다")),
        _ => {
            ctx.out.err_line("archive: --before DATE 와 --keep-last N 중 정확히 하나를 지정하세요 (둘 다/둘 다 없음 불가).");
            return Ok(Exit::Rejected);
        }
    };
    let log = log_file(&ctx.home);
    if args.dry_run {
        return Ok(match archive_plan(ctx, &mut Edits::in_repo(&ctx.home.root), &log, &mode, true)? {
            Planned::Stop(exit) => exit,
            Planned::Go { .. } => unreachable!("미리보기는 올리지 않는다"),
        });
    }
    record(ctx, Place::Home, &mut |ctx, edits| archive_plan(ctx, edits, &log, &mode, false))
}

fn archive_plan(ctx: &Ctx, edits: &mut Edits, log: &Path, mode: &Mode, dry_run: bool) -> Result<Planned<String>, PmError> {
    let bytes = edits.read(log)?.ok_or_else(|| missing_log(ctx, log))?;
    let text = String::from_utf8(bytes)
        .map_err(|error| EngineError::from(FsError::Decode(utf8_error_message(error.as_bytes(), &error.utf8_error()))))?;
    let (preamble, entries) = split_entries(&text);
    let (old, keep, mode_line, noop) = match mode {
        Mode::Before { cutoff, text } => {
            let mut old = Vec::new();
            let mut keep = Vec::new();
            for entry in &entries {
                if entry_date(entry.0)? < *cutoff {
                    old.push(*entry);
                } else {
                    keep.push(*entry);
                }
            }
            (old, keep, format!("--before {text}"), format!("옮길 entry 없음 (--before {text} 미만 entry 0개) — no-op."))
        }
        Mode::KeepLast(count) => {
            let split = entries.len().saturating_sub(*count);
            (
                entries[..split].to_vec(),
                entries[split..].to_vec(),
                format!("--keep-last {count}"),
                format!("옮길 entry 없음 (entry {}개 ≤ --keep-last {count}) — no-op.", entries.len()),
            )
        }
    };
    let (Some(first), Some(last)) = (old.first(), old.last()) else {
        ctx.out.line(&noop);
        return Ok(Planned::Stop(Exit::Success));
    };
    let archive = log.parent().expect("log 파일은 폴더 아래에 있다").join(ARCHIVE_DIR_NAME);
    let index = next_archive_index(&archive)?;
    let slice = archive.join(format!("{index:04}-{}_to_{}.md", first.0, last.0));
    let slice_body: String = format!(
        "# Log archive {index:04} ({} ~ {})\n\n> `pm log archive {mode_line}` 로 current.md 에서 옮겨 확정. 수정 금지.\n\n{}",
        first.0,
        last.0,
        old.iter().map(|(_, entry)| *entry).collect::<String>()
    );
    let new_current = format!("{preamble}{}", keep.iter().map(|(_, entry)| *entry).collect::<String>());
    let shown = rel_to_repo(&ctx.home, &slice);
    if dry_run {
        ctx.out.line(&format!("[dry-run] {shown} 로 {} entry 를 옮겨 확정, current.md 는 {} entry 유지.", old.len(), keep.len()));
        return Ok(Planned::Stop(Exit::Success));
    }
    edits.write(&slice, slice_body.into_bytes())?;
    edits.write(log, new_current.into_bytes())?;
    let done = format!("✓ {} entry → {shown} 로 옮겨 확정. current.md {} entry 유지.", old.len(), keep.len());
    Ok(Planned::Go { message: format!("log archive {mode_line}"), done })
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_log.py` 의 파서 시험 셋(1945~1962행)과 인자 해석 실측(L35~L41).
    use super::*;

    fn parsed(args: &[&str]) -> Result<LogCommand, clap::Error> {
        let argv = ["pm", LOG_COMMAND].iter().chain(args).map(std::ffi::OsString::from);
        match crate::cli::parse(argv)?.command {
            PmCommand::Log(command) => Ok(command),
            _ => panic!("log 가 아니다"),
        }
    }

    /// `test_parser_archive_keep_last_and_before_mutually_exclusive`.
    #[test]
    fn parser_archive_keep_last_and_before_mutually_exclusive() {
        assert_eq!(parsed(&["archive", "--before", "2026-01-01", "--keep-last", "2"]).unwrap_err().exit_code(), 2);
    }

    /// `test_parser_archive_keep_last_rejects_non_positive_int` — Python `int()` 꼴은 받는다.
    #[test]
    fn parser_archive_keep_last_rejects_non_positive_int() {
        for bad in ["0", "-1", "x", "1.5", ""] {
            assert_eq!(parsed(&["archive", "--keep-last", bad]).unwrap_err().exit_code(), 2, "{bad:?}");
        }
        assert_eq!(parsed(&["archive", "--keep-last", " +1_0 "]).unwrap(), LogCommand::Archive(ArchiveArgs { before: None, keep_last: Some(10), dry_run: false }));
    }

    /// `test_parser_archive_each_mode_parses_alone` — 앞부분 줄임(`--keep`)과 되풀이(마지막 값)를 받는다. 둘 다 없으면 해석은 통과한다.
    #[test]
    fn parser_archive_each_mode_parses_alone() {
        assert_eq!(
            parsed(&["archive", "--before", "2026-01-01", "--dry-run"]).unwrap(),
            LogCommand::Archive(ArchiveArgs { before: Some("2026-01-01".into()), keep_last: None, dry_run: true })
        );
        assert_eq!(
            parsed(&["archive", "--keep", "3", "--keep-last", "2"]).unwrap(),
            LogCommand::Archive(ArchiveArgs { before: None, keep_last: Some(2), dry_run: false })
        );
        assert_eq!(parsed(&["archive"]).unwrap(), LogCommand::Archive(ArchiveArgs { before: None, keep_last: None, dry_run: false }));
    }

    /// 하위 명령 없음·모르는(없앤 셋 포함) 하위 명령·남는 인자는 2, 도움말은 0(L35~L41, 다른 동작 14).
    #[test]
    fn parser_usage_errors_and_help() {
        for args in [&[][..], &["bogus"], &["tail", "x"], &["migrate"], &["checkpoint", "--task", "a"], &["snapshot"], &["ctx-guidance", "--level", "warn"]] {
            assert_eq!(parsed(args).unwrap_err().exit_code(), 2, "{args:?}");
        }
        assert_eq!(parsed(&["--help"]).unwrap_err().exit_code(), 0);
    }
}

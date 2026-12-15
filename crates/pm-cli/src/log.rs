//! `pm log tail|archive|checkpoint` (Python `cli/log.py` 의 `cmd_tail`·`cmd_archive`·`cmd_checkpoint` 수동 갈래와 파서).
//!
//! log 를 바꾸는 쓰기(조각 쓰기와 `current.md` 교체, checkpoint 덧붙이기)는 모두 log 잠금 안이다. Python 판과 다른 곳(R5-02 설계
//! 10장): `current.md` 가 없으면 rc 2 `(… — migrate 먼저)` 가 아니라 엔진 오류 `기록 파일 없음`(다른 동작 9), 틀린 항목 날짜는
//! traceback 대신 날짜를 적은 엔진 오류(11), 조각을 쓴 뒤 교체가 실패하면 그 조각을 지우고 엔진 오류(12), checkpoint 의 파일 확인이
//! 잠금 안(13), 안내 글의 명령 표기가 `pm log`·`pm bootstrap`(15)이다. `migrate`·`ctx-guidance`·`snapshot` 과 압축 경계 checkpoint
//! 는 옮기지 않거나 7단계 몫이다.

use crate::cli::{flag, value, PmCommand};
use clap::{ArgMatches, Command};
use pm_core::ctx_recovery::{build_checkpoint_entry, CheckpointTrigger};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::validate_task_name;
use pm_core::log_entries::split_entries;
use pm_core::platform::Os;
use pm_infra::areas_store::registered_repo_names;
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_file, read_text_keep_newlines, FsError};
use pm_infra::log_store::{append_log_locked, log_write_lock, next_archive_index, replace_atomic};
use pm_infra::paths::{log_file, rel_to_repo};
use pm_pycompat::pydate::{date_fromisoformat, PyDate};
use pm_pycompat::pyfmt::{py_int, py_repr_str, py_rstrip};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 하위 명령 이름.
pub const LOG_COMMAND: &str = "log";
/// 보관 조각 폴더 이름(log 폴더 아래).
const ARCHIVE_DIR_NAME: &str = "archive";
/// checkpoint `--trigger` 가 받는 값(7단계가 `compaction` 을 더한다).
const TRIGGER_VALUES: [&str; 1] = ["manual"];

/// `pm log archive` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveArgs {
    pub before: Option<String>,
    pub keep_last: Option<i64>,
    pub dry_run: bool,
}

/// `pm log checkpoint` 인자.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointArgs {
    pub task: Option<String>,
    pub trigger: CheckpointTrigger,
}

/// `pm log …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogCommand {
    Tail,
    Archive(ArchiveArgs),
    Checkpoint(CheckpointArgs),
}

/// `_positive_int` — Python `int()` 로 읽고 1 이상만(아니면 해석 오류 2).
fn positive_int(text: &str) -> Result<i64, String> {
    let number = py_int(text).ok_or_else(|| format!("정수가 아님: {}", py_repr_str(text)))?;
    if number < 1 {
        return Err(format!("양의 정수여야 함 (≥1): {number}"));
    }
    Ok(number)
}

/// `build_parser` 의 tail·archive·checkpoint.
pub fn log_command() -> Command {
    Command::new(LOG_COMMAND)
        .about("log 의미단위 읽기 + 아카이브 도구.")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(Command::new("tail").about("current.md 의 마지막 entry 만 출력"))
        .subcommand(
            Command::new("archive")
                .about("entry 를 archive/ 로 옮겨 확정 (--before DATE | --keep-last N)")
                .arg(value("before").long("before").value_name("YYYY-MM-DD").conflicts_with("keep_last").help("이 날짜 미만의 entry 를 아카이브"))
                .arg(
                    value("keep_last")
                        .long("keep-last")
                        .value_name("N")
                        .value_parser(positive_int)
                        .help("최근 N entry 만 남기고 나머지(오래된 쪽)를 아카이브"),
                )
                .arg(flag("dry_run", "dry-run")),
        )
        .subcommand(
            Command::new("checkpoint")
                .about("manual 경계 보충 기록의 빈 양식 append")
                .arg(value("task").long("task").value_name("이름").help("checkpoint 귀속 task 이름"))
                .arg(value("trigger").long("trigger").value_parser(TRIGGER_VALUES).default_value("manual").help("기록 계기 (기본값: manual)")),
        )
}

pub fn parse_log(matches: &ArgMatches) -> PmCommand {
    let (name, m) = matches.subcommand().expect("log 의 하위 명령은 필수");
    PmCommand::Log(match name {
        "tail" => LogCommand::Tail,
        "archive" => LogCommand::Archive(ArchiveArgs {
            before: m.get_one::<String>("before").cloned(),
            keep_last: m.get_one::<i64>("keep_last").copied(),
            dry_run: m.get_flag("dry_run"),
        }),
        "checkpoint" => LogCommand::Checkpoint(CheckpointArgs { task: m.get_one::<String>("task").cloned(), trigger: CheckpointTrigger::Manual }),
        other => unreachable!("정의하지 않은 log 하위 명령: {other}"),
    })
}

pub fn run_log(ctx: &Ctx, command: &LogCommand) -> Result<Exit, PmError> {
    match command {
        LogCommand::Tail => cmd_tail(ctx),
        LogCommand::Archive(args) => cmd_archive(ctx, args),
        LogCommand::Checkpoint(args) => cmd_checkpoint(ctx, args),
    }
}

/// 기록 파일이 없을 때의 엔진 오류(다른 동작 9).
fn missing_log(ctx: &Ctx, log: &Path) -> EngineError {
    EngineError::new("FileNotFoundError", format!("기록 파일 없음: {}", rel_to_repo(&ctx.home, log)))
}

/// `current.md` 를 바이트 그대로 읽는다. 없으면 엔진 오류.
fn read_log(ctx: &Ctx, log: &Path) -> Result<String, EngineError> {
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

/// 보관 갈래 — 날짜(엄격히 미만) 또는 최근 개수.
enum Mode<'a> {
    Before { cutoff: PyDate, text: &'a str },
    KeepLast(usize),
}

/// 항목 날짜를 읽는다(못 읽으면 엔진 오류, 다른 동작 11).
fn entry_date(date: &str) -> Result<PyDate, EngineError> {
    date_fromisoformat(date).ok_or_else(|| EngineError::new("ValueError", format!("log 항목 날짜를 읽을 수 없음: {}", py_repr_str(date))))
}

/// `cmd_archive` — 갈래·날짜 검사 뒤 log 잠금 안에서 읽고 나눠 조각을 쓰고 `current.md` 를 교체한다.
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
    log_write_lock(&log, || archive_locked(ctx, &log, &mode, args.dry_run))
}

fn archive_locked(ctx: &Ctx, log: &Path, mode: &Mode, dry_run: bool) -> Result<Exit, PmError> {
    let text = read_log(ctx, log)?;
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
        return Ok(Exit::Success);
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
        return Ok(Exit::Success);
    }
    std::fs::create_dir_all(&archive).map_err(|error| EngineError::from(fs_error(error, &archive)))?;
    write_new(&slice, &slice_body)?;
    if let Err(error) = replace_atomic(log, &new_current) {
        return Err(undo_slice(&slice, error).into());
    }
    ctx.out.line(&format!("✓ {} entry → {shown} 로 옮겨 확정. current.md {} entry 유지.", old.len(), keep.len()));
    Ok(Exit::Success)
}

/// 경로 하나의 OS 오류(Python `str(OSError)` 꼴로 표시된다).
fn fs_error(error: std::io::Error, path: &Path) -> FsError {
    FsError::Io { error, path: Some(pm_infra::paths::display(path)), path2: None }
}

/// 새 조각 파일을 만들어 쓴다(있으면 `File exists`).
fn write_new(path: &Path, text: &str) -> Result<(), EngineError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| EngineError::from(fs_error(error, path)))?;
    file.write_all(text.as_bytes()).map_err(|error| EngineError::from(fs_error(error, path)))
}

/// `current.md` 교체가 실패한 뒤 이 실행이 만든 조각을 지운다(다른 동작 12). 지우기도 실패하면 두 오류를 함께 적는다.
fn undo_slice(slice: &PathBuf, error: FsError) -> EngineError {
    let engine = EngineError::from(error);
    match std::fs::remove_file(slice) {
        Ok(()) => engine,
        Err(cleanup) => {
            let cleanup = fs_error(cleanup, slice);
            engine.caused_by(format!("이 실행이 만든 조각을 지우지 못했습니다: {} ({}: {cleanup})", pm_infra::paths::display(slice), cleanup.type_name()))
        }
    }
}

/// `cmd_checkpoint` 의 수동 갈래 — task 확인, 이름 검사, log 잠금 안에서 파일 확인과 덧붙이기.
fn cmd_checkpoint(ctx: &Ctx, args: &CheckpointArgs) -> Result<Exit, PmError> {
    let Some(task) = args.task.as_deref().filter(|task| !task.is_empty()) else {
        ctx.out.err_line(
            "[중단] checkpoint 세션 task 미해소: 세션 ID 없음. --task 이름 을 주거나 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.",
        );
        return Ok(Exit::Rejected);
    };
    let registered: Vec<String> = registered_repo_names(&ctx.home)?.into_iter().collect();
    if let Err(invalid) = validate_task_name(task, &registered, Os::CURRENT) {
        ctx.out.err_line(&format!(
            "[중단] {invalid} — `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다."
        ));
        return Ok(Exit::Rejected);
    }
    let payload = format!("\n{}", build_checkpoint_entry(task, args.trigger, &today_local(ctx.clock)?));
    let log = log_file(&ctx.home);
    log_write_lock(&log, || {
        if !is_file(&log).map_err(EngineError::from)? {
            return Err(missing_log(ctx, &log).into());
        }
        append_log_locked(&log, &payload).map_err(|error| EngineError::from(error).into())
    })?;
    ctx.out.line(&format!("✓ checkpoint append: task={task} · trigger={}", args.trigger.as_str()));
    Ok(Exit::Success)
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

    /// 하위 명령 없음·모르는 하위 명령·남는 인자·7단계 인자는 2, 도움말은 0(L35~L41, 다른 동작 14).
    #[test]
    fn parser_usage_errors_and_help() {
        for args in [&[][..], &["bogus"], &["tail", "x"], &["migrate"], &["checkpoint", "--trigger", "compaction"], &["checkpoint", "--session-id", "s"]] {
            assert_eq!(parsed(args).unwrap_err().exit_code(), 2, "{args:?}");
        }
        assert_eq!(parsed(&["--help"]).unwrap_err().exit_code(), 0);
        assert_eq!(parsed(&["checkpoint", "--task", "a", "--task", "b"]).unwrap(), LogCommand::Checkpoint(CheckpointArgs { task: Some("b".into()), trigger: CheckpointTrigger::Manual }));
    }
}

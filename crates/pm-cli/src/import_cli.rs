//! `pm import (--new <대상> | --into <대상>) [...]` 의 인자 정의 (Python `cli/import_cmd.main` 의 argparse, `cli/import_args`, R6-05 설계 표 4.1).
//!
//! `--from` 은 없다(사용자 결정 U1 권고안 A 가정: 출하 파일은 실행 파일 안이다). 하네스 선택의 꼴 오류(빈 항목·모르는 이름)와 `--weight`·
//! `--fill`·`--fill-harness` 의 값 밖은 clap 값 오류(종료 코드 2)다. 뿌리 `--home` 은 받고 쓰지 않는다(홈 찾기 전에 갈린다).

use clap::builder::TypedValueParser;
use clap::error::ErrorKind;
use clap::{value_parser, Arg, ArgAction, ArgGroup, ArgMatches, Command};
use pm_core::import_rules::{FillMode, FILL_CHOICES};
use pm_core::install_rules::{parse_harness_selection, Weight, REGISTERED_HARNESSES};
use std::path::PathBuf;

/// 뿌리 하위 명령 이름.
pub(crate) const IMPORT_COMMAND: &str = "import";
const NEW: &str = "new";
const INTO: &str = "into";
const HARNESS: &str = "harness";
const WEIGHT: &str = "weight";
const UPSTREAM: &str = "upstream";
const NAME: &str = "name";
const FILL: &str = "fill";
const FILL_HARNESS: &str = "fill_harness";
const OPENCODE_MODEL: &str = "opencode_model";
const DRY_RUN: &str = "dry_run";
const BOARD_SUBMODULE: &str = "board_submodule";
const BOARD_REMOTE: &str = "board_remote";
const WEIGHT_CHOICES: [&str; 2] = ["full", "lite"];

/// 설치 대상 — 새 홈(`--new`) 또는 있는 프로젝트(`--into`). 경로는 받은 그대로(현재 폴더 기준 풀기는 차례가 한다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportTarget {
    New(PathBuf),
    Into(PathBuf),
}

/// 해석한 인자.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportArgs {
    pub target: ImportTarget,
    pub harness: Option<Vec<&'static str>>,
    pub weight: Weight,
    pub upstream: Option<String>,
    pub name: Option<String>,
    pub fill: FillMode,
    pub fill_harness: Option<&'static str>,
    pub opencode_model: Option<String>,
    pub dry_run: bool,
    pub board_submodule: bool,
    pub board_remote: Option<String>,
}

impl ImportArgs {
    pub fn is_new(&self) -> bool {
        matches!(self.target, ImportTarget::New(_))
    }

    pub fn target_path(&self) -> &PathBuf {
        match &self.target {
            ImportTarget::New(path) | ImportTarget::Into(path) => path,
        }
    }
}

/// `--harness` 값 — `parse_harness_selection`(등록 차례, 겹침 없음). 거절 사유는 clap 값 오류 글이 된다.
fn harness_value(text: &str) -> Result<Vec<&'static str>, String> {
    parse_harness_selection(text).map_err(|error| error.to_string())
}

/// 받은 값을 오류 글에 그대로 싣지 않는 clap 값 해석기 — clap 기본 꼴(`invalid value '<값>' for …`)은 줄 나눔·제어 문자를 그대로 찍는다.
/// 사유 글 안의 그런 글자는 `\xNN`·`\uNNNN` 꼴로 바꾼다. 종료 코드는 clap 값 오류(2)다.
#[derive(Clone)]
pub(crate) struct QuietParser<T>(pub(crate) fn(&str) -> Result<T, String>);

/// 줄 나눔·제어 문자(탭 포함)를 `\xNN`·`\uNNNN` 꼴로.
pub(crate) fn escape_controls(text: &str) -> String {
    text.chars()
        .map(|c| match pm_core::import_rules::forbidden_char(&c.to_string(), false) {
            Some(_) if (c as u32) < 0x100 => format!("\\x{:02x}", c as u32),
            Some(_) => format!("\\u{:04x}", c as u32),
            None => c.to_string(),
        })
        .collect()
}

impl<T: Clone + Send + Sync + 'static> TypedValueParser for QuietParser<T> {
    type Value = T;

    fn parse_ref(&self, cmd: &Command, arg: Option<&Arg>, value: &std::ffi::OsStr) -> Result<T, clap::Error> {
        let name = arg.map(ToString::to_string).unwrap_or_default();
        let Some(text) = value.to_str() else {
            return Err(clap::Error::raw(ErrorKind::InvalidUtf8, format!("{name} 값이 UTF-8 이 아닙니다\n")).with_cmd(cmd));
        };
        (self.0)(text).map_err(|reason| clap::Error::raw(ErrorKind::ValueValidation, format!("{name}: {}\n", escape_controls(&reason))).with_cmd(cmd))
    }
}

fn value(id: &'static str, long: &'static str, value_name: &'static str) -> Arg {
    Arg::new(id).long(long).value_name(value_name)
}

/// `import` 정의.
pub(crate) fn import_command() -> Command {
    Command::new(IMPORT_COMMAND)
        .arg(value(NEW, "new", "PATH").value_parser(value_parser!(PathBuf)))
        .arg(value(INTO, "into", "PATH").value_parser(value_parser!(PathBuf)))
        .group(ArgGroup::new("target").args([NEW, INTO]).required(true).multiple(false))
        .arg(value(HARNESS, "harness", "HARNESS[,HARNESS...]|all").value_parser(QuietParser(harness_value)))
        .arg(value(WEIGHT, "weight", "WEIGHT").value_parser(WEIGHT_CHOICES).default_value(WEIGHT_CHOICES[0]))
        .arg(value(UPSTREAM, "upstream", "UPSTREAM"))
        .arg(value(NAME, "name", "NAME"))
        .arg(value(FILL, "fill", "FILL").value_parser(FILL_CHOICES).default_value(FillMode::Manual.name()))
        .arg(value(FILL_HARNESS, "fill-harness", "FILL_HARNESS").value_parser(REGISTERED_HARNESSES))
        .arg(value(OPENCODE_MODEL, "opencode-model", "PROVIDER/MODEL"))
        .arg(Arg::new(DRY_RUN).long("dry-run").action(ArgAction::SetTrue))
        .arg(Arg::new(BOARD_SUBMODULE).long("board-submodule").action(ArgAction::SetTrue))
        .arg(value(BOARD_REMOTE, "board-remote", "URL"))
}

fn text(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.get_one::<String>(id).cloned()
}

/// clap 이 받은 값 목록의 그 값(정적 글).
fn static_choice(matches: &ArgMatches, id: &str, choices: &[&'static str]) -> Option<&'static str> {
    let chosen = matches.get_one::<String>(id)?;
    choices.iter().copied().find(|choice| choice == chosen)
}

/// 해석 — 대상은 clap 그룹이 둘 중 하나를 보장한다.
pub(crate) fn parse_import(matches: &ArgMatches) -> ImportArgs {
    let target = match (matches.get_one::<PathBuf>(NEW), matches.get_one::<PathBuf>(INTO)) {
        (Some(path), _) => ImportTarget::New(path.clone()),
        (None, Some(path)) => ImportTarget::Into(path.clone()),
        (None, None) => unreachable!("clap 그룹이 대상 하나를 요구한다"),
    };
    let weight = if static_choice(matches, WEIGHT, &WEIGHT_CHOICES) == Some("lite") { Weight::Lite } else { Weight::Full };
    let fill = if static_choice(matches, FILL, &FILL_CHOICES) == Some(FillMode::Auto.name()) { FillMode::Auto } else { FillMode::Manual };
    ImportArgs {
        target,
        harness: matches.get_one::<Vec<&'static str>>(HARNESS).cloned(),
        weight,
        upstream: text(matches, UPSTREAM),
        name: text(matches, NAME),
        fill,
        fill_harness: static_choice(matches, FILL_HARNESS, &REGISTERED_HARNESSES),
        opencode_model: text(matches, OPENCODE_MODEL),
        dry_run: matches.get_flag(DRY_RUN),
        board_submodule: matches.get_flag(BOARD_SUBMODULE),
        board_remote: text(matches, BOARD_REMOTE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, PmCommand};
    use std::ffi::OsString;

    fn import(args: &[&str]) -> Result<ImportArgs, i32> {
        let argv: Vec<OsString> = ["pm", "--home", "/h", "import"].iter().chain(args).map(OsString::from).collect();
        match parse(argv) {
            Ok(invocation) => match invocation.command {
                PmCommand::Import(args) => Ok(*args),
                _ => panic!("import 가 아니다"),
            },
            Err(error) => Err(error.exit_code()),
        }
    }

    /// 대상은 둘 중 하나가 필수, `--from` 은 없는 인자, 하네스 선택은 등록 차례·겹침 없음이고 빈 항목·모르는 이름은 2, 기본값은
    /// full·manual(Python `test_harness_combination_is_order_independent_and_duplicate_safe`,
    /// `test_unknown_or_empty_harness_selection_fails_loud`, `test_fill_harness_help_lists_and_import_default_are_registry_derived`).
    #[test]
    fn import_arguments_and_their_errors() {
        let parsed = import(&["--new", "x", "--harness", "codex,claude,codex"]).unwrap();
        assert_eq!(parsed.target, ImportTarget::New(PathBuf::from("x")));
        assert_eq!(parsed.harness, Some(vec!["claude", "codex"]));
        assert_eq!((parsed.weight, parsed.fill, parsed.fill_harness, parsed.dry_run), (Weight::Full, FillMode::Manual, None, false));
        assert_eq!(import(&["--into", "y", "--harness", "all"]).unwrap().harness, Some(REGISTERED_HARNESSES.to_vec()));
        let full = import(&[
            "--into", "y", "--weight", "lite", "--fill", "auto", "--fill-harness", "opencode", "--opencode-model", "o/m", "--name", "N",
            "--upstream", "https://e.invalid/r.git", "--dry-run",
        ])
        .unwrap();
        assert_eq!((full.weight, full.fill, full.fill_harness, full.dry_run), (Weight::Lite, FillMode::Auto, Some("opencode"), true));
        assert_eq!((full.opencode_model.as_deref(), full.name.as_deref(), full.upstream.is_some()), (Some("o/m"), Some("N"), true));
        assert!(import(&["--new", "x", "--board-submodule", "--board-remote", "r"]).unwrap().board_submodule);
        for bad in [
            &[][..],
            &["--new", "x", "--into", "y"],
            &["--new", "x", "--from", "s"],
            &["--new", "x", "--harness", "claude,,codex"],
            &["--new", "x", "--harness", "bogus"],
            &["--new", "x", "--harness", ""],
            &["--new", "x", "--weight", "heavy"],
            &["--new", "x", "--fill", "maybe"],
            &["--new", "x", "--fill-harness", "bogus"],
            &["--new", "x", "--target", "t"],
        ] {
            assert_eq!(import(bad), Err(2), "{bad:?}");
        }
    }
}

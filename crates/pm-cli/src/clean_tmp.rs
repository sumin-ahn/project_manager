//! `pm clean-tmp <경로>…` — 프레임워크 임시 폴더(PM 홈과 그 슬롯의 `.project_manager/.local/tmp/`) 아래만 지운다(T-1164).
//!
//! 판정과 지우기는 `pm_infra::temp_clean` 이 한다. 거절이 하나라도 있으면 아무것도 지우지 않고 거절 글과 종료 1 이다. 지운 인자는
//! `삭제: `, 지울 것이 없는 인자는 `없음: ` 한 줄을 인자 차례로 표준 출력에 쓴다. 상대 경로는 실행 폴더에 잇는다.

use clap::{ArgMatches, Command};
use pm_core::exit::{Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::temp_clean::{apply, plan, Cleaned};
use std::ffi::OsString;
use std::path::PathBuf;

/// 최상위 명령 이름.
pub const CLEAN_TMP_COMMAND: &str = "clean-tmp";
const PATHS_ARG: &str = "paths";

pub fn clean_tmp_command() -> Command {
    Command::new(CLEAN_TMP_COMMAND).about("PM 홈과 그 슬롯의 .project_manager/.local/tmp/ 아래 경로만 지운다.").arg(
        clap::Arg::new(PATHS_ARG)
            .value_name("경로")
            .required(true)
            .num_args(1..)
            // `PathBuf` 해석기는 빈 글을 해석 오류(종료 2)로 막는다. 빈 경로는 판정이 `빈 경로` 로 거절한다(설계 판정 규칙 1).
            .value_parser(clap::value_parser!(OsString))
            .help("지울 경로. 하나라도 그 폴더 밖이면 아무것도 지우지 않는다"),
    )
}

pub fn parse_clean_tmp(matches: &ArgMatches) -> Vec<PathBuf> {
    matches.get_many::<OsString>(PATHS_ARG).expect("필수 인자").map(PathBuf::from).collect()
}

pub fn run(ctx: &Ctx, paths: &[PathBuf]) -> Result<Exit, PmError> {
    let planned = plan(&ctx.home, ctx.cwd, paths)?;
    apply(&planned, &mut |cleaned, shown| {
        let head = match cleaned {
            Cleaned::Removed => "삭제",
            Cleaned::Absent => "없음",
        };
        ctx.out.line(&format!("{head}: {shown}"));
    })?;
    Ok(Exit::Success)
}

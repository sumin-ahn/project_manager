//! 기록을 바꾸는 명령의 마무리. 올린 뒤에 끝 줄을 낸다.

use pm_core::exit::{Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::engine_files_push::push_engine_files;
use pm_infra::record_push::{push_record_saying, Edits, Place, Planned};

/// plan 이 짠 편집을 올리고 `done` 에 준 줄을 낸다. 올리지 못하면 그 줄은 나오지 않는다. plan 은 다시 불릴 수 있다.
pub(crate) fn record(ctx: &Ctx, place: Place, plan: &mut dyn FnMut(&Ctx, &mut Edits) -> Result<Planned<String>, PmError>) -> Result<Exit, PmError> {
    Ok(match push_record_saying(ctx, place, plan)? {
        Ok(recorded) => {
            ctx.out.line(&format!("{}{}", recorded.done, recorded.note));
            Exit::Success
        }
        Err(exit) => exit,
    })
}

/// 바꾼 PM 홈의 추적 파일을 올린다. 출력 끝에 붙일 글을 돌려준다(올렸거나 바뀐 추적 파일이 없으면 빈 글).
pub(crate) fn push_files(ctx: &Ctx, written: &[String], message: &str) -> Result<String, PmError> {
    push_engine_files(ctx, written, message)?
        .map_err(|why| PmError::Reject(format!("오류: 바뀐 파일을 올리지 못했다. 파일은 그대로 있고 같은 명령이나 pm update 가 올린다: {why}")))
}

pub(crate) fn reason(error: &PmError) -> &str {
    match error {
        PmError::Engine(error) => &error.detail,
        PmError::Reject(text) => text,
    }
}

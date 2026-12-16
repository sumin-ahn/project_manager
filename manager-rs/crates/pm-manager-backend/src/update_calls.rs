//! 갱신 탭의 엔진 호출 — 그 홈의 `pm update --dry-run` 과 `pm update` 한 번 (Python `bridge_update.update_preview`·`update_apply`).
//!
//! 출력은 엔진이 사람에게 쓰는 여러 줄 글이라 뒤쪽은 종료 코드와 두 흐름을 줄이거나 다듬지 않고 넘긴다. 두 번째 실행과 단계 기록은
//! 없다(K2). 시간 상한을 넘기면 끊고 받은 출력을 오류 값에 싣는다. 다시 돌리지 않는다.

use crate::calls::Backend;
use crate::engine::{completed_json, run_pm};
use crate::failure::Failure;
use crate::home::resolve_home;
use serde_json::Value;

const UPDATE_COMMAND: &str = "update";
const DRY_RUN_FLAG: &str = "--dry-run";

fn update(backend: &Backend, path: &str, args: &[&str]) -> Result<Value, Failure> {
    let home = resolve_home(path, &backend.cwd(path)?)?;
    Ok(completed_json(&run_pm(backend, &home, args, backend.limits.update)?))
}

/// 미리 보기 — `update --dry-run`.
pub(crate) fn update_preview(backend: &Backend, path: &str) -> Result<Value, Failure> {
    update(backend, path, &[UPDATE_COMMAND, DRY_RUN_FLAG])
}

/// 적용 — `update` 한 번.
pub(crate) fn update_apply(backend: &Backend, path: &str) -> Result<Value, Failure> {
    update(backend, path, &[UPDATE_COMMAND])
}

//! 시험 홈의 판 고정(R6-07) — 홈을 읽거나 쓰는 명령은 판 고정이 실행 파일 정체와 같을 때만 돌므로 시험 홈을 만드는 자리는 모두
//! `write_engine_pin` 을 부른다. `tests/common` 을 쓰지 않는 시험 파일은 `#[path = "common/engine_pin.rs"]` 로 이 파일만 넣는다.

use std::path::Path;

/// `<root>/.project_manager/engine.pin` — 이 시험이 띄우는 `pm` 의 정체(판 `ENGINE_REV`, 빌드 커밋), 빈 받는 곳, `shipped` = 커밋.
pub fn write_engine_pin(root: &Path) {
    let path = root.join(".project_manager").join("engine.pin");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, engine_pin_text()).unwrap();
}

/// 시험 홈 판 고정 글.
pub fn engine_pin_text() -> String {
    let identity = pm_cli::engine_identity();
    let pin = pm_core::engine_pin::EnginePin { version: identity.version, release: String::new(), shipped: identity.commit.clone(), commit: identity.commit };
    pm_core::engine_pin::render_pin(&pin)
}

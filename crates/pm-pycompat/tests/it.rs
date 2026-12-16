//! pm-pycompat 통합 시험 실행 파일 하나(T-1166). `tests/` 의 시험 파일은 모두 이 파일의 모듈이다.
//! 새 시험 파일은 `tests/<이름>.rs` 로 두고 아래 시험 파일 목록에 `mod <이름>;` 을 더한다(`Cargo.toml` 의 `autotests = false`:
//! 더하지 않은 파일은 빌드되지 않는다). 하나만 돌리기: `cargo test -p pm-pycompat --test it <이름>::`.

// 시험 파일.
mod difflib_parity;
mod json_parity;
mod pyyaml_parity;
mod width_parity;

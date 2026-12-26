//! 하네스 실행 바탕 (Python `infra/harness` 대응): 하네스 계약과 감시, 자식 프로세스의 환경.

pub mod child_env;
pub mod contract;
pub mod watchdog;

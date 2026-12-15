//! 하네스 실행 바탕 (Python `infra/harness` 대응): 하네스 계약과 감시, 위임 시도 한 번의 환경·격리 폴더·전달·실행.

pub mod contract;
pub mod delegate_env;
#[cfg(test)]
pub(crate) mod delegate_fixture;
pub mod delegate_run;
pub mod delegate_temp;
pub mod delegate_transport;
pub mod reviewer_run;
pub mod watchdog;

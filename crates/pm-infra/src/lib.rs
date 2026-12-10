//! 파일·git·저장·환경·출력 (Python `pm_engine.infra` 대응).

pub mod areas_store;
pub mod board_claim;
pub mod board_git;
pub mod board_root_files;
pub mod board_sync;
pub mod clock;
pub mod conf_store;
pub mod console;
pub mod ctx;
pub mod env;
pub mod exit_report;
pub mod fnmatch;
pub mod fs;
pub mod git;
pub mod git_scope;
pub mod home_lookup;
pub mod install_files;
pub mod lease_store;
pub mod out;
pub mod paths;
pub mod pool_store;
pub mod repo_coordinates;
pub mod repo_files;
pub mod stores;
pub mod task_store;
pub mod ticket_access;
pub mod ticket_store;
#[cfg(unix)]
mod unix_sys;

#[cfg(test)]
pub(crate) mod tempdir;

//! 파일·git·저장·환경·출력 (Python `pm_engine.infra` 대응).

pub mod board_git;
pub mod console;
pub mod ctx;
pub mod env;
pub mod exit_report;
pub mod fnmatch;
pub mod fs;
pub mod git;
pub mod home_lookup;
pub mod lease_store;
pub mod out;
pub mod paths;
pub mod repo_coordinates;
pub mod repo_files;
pub mod stores;
pub mod ticket_access;
pub mod ticket_store;

#[cfg(test)]
pub(crate) mod tempdir;

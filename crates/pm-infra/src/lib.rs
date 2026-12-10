//! 파일·git·저장·환경·출력 (Python `pm_engine.infra` 대응).

pub mod areas_store;
pub mod board_claim;
pub mod board_dashboard;
pub mod board_git;
pub mod board_root_files;
pub mod board_sync;
pub mod bootstrap_slots;
pub mod branch_name;
pub mod branch_store;
pub mod clock;
pub mod cluster_binding;
pub mod conf_store;
pub mod console;
pub mod ctx;
pub mod delegate_records;
pub mod doc_affected;
pub mod doc_coverage;
pub mod doc_git;
pub mod doc_lint;
pub mod doc_page_store;
pub mod doc_staleness;
pub mod env;
pub mod exit_report;
pub mod fnmatch;
pub mod freshness_lint;
pub mod fs;
pub mod git;
pub mod git_scope;
pub mod home_lookup;
pub mod install_files;
pub mod lease_store;
pub mod log_store;
pub mod manifest_store;
pub mod out;
pub mod paths;
pub mod pool_store;
pub mod repo_coordinates;
pub mod repo_files;
pub mod round_maintenance;
pub mod session_identity;
pub mod session_store;
pub mod slot_snapshot;
pub mod sparse_checkout;
pub mod stores;
pub mod submodule_git;
pub mod task_store;
pub mod ticket_access;
pub mod ticket_store;
pub mod tier_signals;
pub mod worktree_git;
#[cfg(unix)]
mod unix_sys;
pub mod user_home;

#[cfg(test)]
pub(crate) mod tempdir;

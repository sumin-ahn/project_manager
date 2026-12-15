//! 파일·git·저장·환경·출력 (Python `pm_engine.infra` 대응).

// 단위 시험이 시험 폴더의 임시 홈(`tests/support/copy_flow.rs`, 바깥 이름 `pm_infra::` 로 적힘)을 함께 쓴다.
#[cfg(test)]
extern crate self as pm_infra;

pub mod areas_lint;
pub mod areas_store;
pub mod board_claim;
pub mod board_dashboard;
pub mod board_git;
pub mod board_root_files;
pub mod board_sync;
pub mod body_lint;
pub mod bootstrap;
pub mod bootstrap_collect;
pub mod bootstrap_slots;
pub mod branch_checkout;
pub mod branch_name;
pub mod branch_store;
pub mod clock;
pub mod cluster_binding;
pub mod completion_check;
pub mod cluster_store;
pub mod codex_observation;
pub mod conf_lint;
pub mod conf_store;
pub mod console;
pub mod ctx;
pub mod delegate_collect;
pub mod delegate_config;
pub mod delegate_copy_git;
pub mod delegate_copy_store;
pub mod delegate_prepare;
pub mod delegate_raw;
pub mod delegate_records;
pub mod doc_affected;
pub mod doc_coverage;
pub mod doc_git;
pub mod doc_lint;
pub mod doc_page_store;
pub mod doc_staleness;
pub mod env;
pub mod finish_git;
pub mod exit_report;
pub mod fnmatch;
pub mod freshness_lint;
pub mod fs;
pub mod git;
pub mod git_scope;
pub mod harness;
pub mod home_lookup;
pub mod install_files;
pub mod lease_store;
pub mod log_store;
pub mod manifest_store;
pub mod out;
pub mod paths;
pub mod pool_store;
pub mod prefix_registry;
pub mod process;
pub mod py_glob;
pub mod random;
pub mod raw_output;
pub mod regression;
pub mod regression_store;
pub mod release;
pub mod relabel;
pub mod render;
pub mod render_lint;
pub mod repo_coordinates;
pub mod repo_files;
pub mod review_command;
pub mod review_diff;
pub mod review_evidence;
pub mod review_rounds;
pub mod reviewer_prompt;
pub mod reviewer_raw;
pub mod reviewer_run;
pub mod reviewer_scope;
pub mod reviewer_target;
pub mod round_maintenance;
pub mod round_store;
pub mod session_identity;
pub mod session_store;
pub mod shell_run;
pub mod shipped;
#[cfg(test)]
mod shipped_collect;
pub mod shipping_targets;
pub mod skill_inventory;
pub mod slot_snapshot;
pub mod slot_resolution;
pub mod sparse_checkout;
pub mod stores;
pub mod submodule_git;
pub mod task_lifecycle;
pub mod task_store;
pub mod ticket_access;
pub mod ticket_lint;
pub mod ticket_scan;
pub mod ticket_store;
pub mod tier_signals;
pub mod verification;
pub mod wiki_lint;
pub mod wikilink_lint;
pub mod worktree_git;
pub mod worktree_pool;
pub mod worktree_status;
#[cfg(unix)]
mod unix_sys;
pub mod user_home;

#[cfg(test)]
pub(crate) mod tempdir;
#[cfg(test)]
#[path = "../tests/support/fake_exec.rs"]
pub(crate) mod fake_exec;

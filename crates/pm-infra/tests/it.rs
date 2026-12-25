//! pm-infra 통합 시험 실행 파일 하나(T-1166). `tests/` 의 시험 파일은 모두 이 파일의 모듈이다.
//! 새 시험 파일은 `tests/<이름>.rs` 로 두고 아래 시험 파일 목록에 `mod <이름>;` 을 더한다(`Cargo.toml` 의 `autotests = false`:
//! 더하지 않은 파일은 빌드되지 않는다). 하나만 돌리기: `cargo test -p pm-infra --test it <이름>::`.

// 공용 도우미(시험 파일은 `use crate::<이름>;` 으로 쓴다).
#[path = "support/areas_edit.rs"]
mod areas_edit;
#[path = "support/copy_flow.rs"]
mod copy_flow;
#[path = "support/fake_exec.rs"]
mod fake_exec;
#[path = "support/ready_gate.rs"]
mod ready_gate;
#[path = "support/session_rig.rs"]
mod session_rig;

// 시험 파일.
mod adapter_config_process;
mod board_cmd_parity;
mod body_lint_facts;
mod clock_process;
mod conf_parity;
mod conf_write_parity;
mod conf_write_process;
mod ctxhooks_parity;
mod delegate_attempt;
mod delegate_copy_flow;
mod delegate_copy_review;
mod dexec_parity;
mod doc_git_equivalence;
mod drecords_process;
mod fill_parity;
mod fs_process;
mod full_test_record;
mod guard_topology;
mod hand_git;
mod halted_rebase;
mod harness_ctx_process;
mod harness_interrupt;
mod harness_process;
mod hook_channel_parity;
mod hook_readers;
mod hook_sets;
mod hrun_parity;
mod install_fill_process;
mod integration_branch;
mod interactive_process;
mod lint_failure_process;
mod lint_home_parity;
mod manager_launch_process;
mod module_docs;
mod overlap_material;
mod prefix_registry;
mod record_parity;
mod raw_output_process;
mod record_process;
mod render_process;
mod release_guard;
mod release_run;
mod reviewer_parity;
mod reviewer_run;
mod session_guard;
mod session_notes;
mod session_records;
mod session_wait;
mod session_watch;
mod shipped_harness_caps;
mod shipped_hooks;
mod shipped_ignore_rules;
mod shipped_permissions;
mod slot_ops_real_git;
mod slot_pool_process;
mod store_parity;
mod temp_clean;
mod test_copy;
mod verify_process;
mod shell_tree;
mod submitted_commits;

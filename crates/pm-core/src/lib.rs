//! 규칙과 자료형 (Python `pm_engine.domain` 과 `app` 의 판정 부분 대응). 파일·프로세스를 건드리지 않는다.

pub mod areas_rules;
pub mod board_command_rules;
pub mod board_git_rules;
pub mod cluster_rules;
pub mod conf_schema;
pub mod design_rules;
pub mod exit;
pub mod git_freshness;
pub mod gitattributes_rules;
pub mod home;
pub mod identity_args;
pub mod markdown_text;
pub mod platform;
pub mod review;
pub mod review_state;
pub mod review_verdict;
pub mod round_form;
pub mod round_rules;
pub mod slot_git_rules;
pub mod task_rules;
pub mod ticket_access;
pub mod ticket_rules;
pub mod verify_rules;
pub mod worktree_records;

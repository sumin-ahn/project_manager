//! pm-core 통합 시험 실행 파일 하나(T-1166). `tests/` 의 시험 파일은 모두 이 파일의 모듈이다.
//! 새 시험 파일은 `tests/<이름>.rs` 로 두고 아래 시험 파일 목록에 `mod <이름>;` 을 더한다(`Cargo.toml` 의 `autotests = false`:
//! 더하지 않은 파일은 빌드되지 않는다). 하나만 돌리기: `cargo test -p pm-core --test it <이름>::`.

// 시험 파일.
mod board_git_parity;
mod body_lint_parity;
mod bootstrap_card_docs;
mod ctxrules_parity;
mod delegate_card_rounds;
mod doc_rules_parity;
mod drules_parity;
mod git_history_parity;
mod git_parse_parity;
mod git_pathspec_parity;
mod handoff_prompt_docs;
mod harness_ctx_parity;
mod hook_rules;
mod hook_set_rules;
mod lint_rules_parity;
mod logrule_parity;
mod prefix_rule_parity;
mod regression_rule_parity;
mod review_collect_rules;
mod review_parity;
mod review_round_trip;
mod review_state_parity;
mod review_verdict_sources;
mod round_form_parity;
mod rule_parity;
mod rvrules_parity;
mod shell_parity;
mod shipcore_rules_parity;
mod slot_ops_parity;
mod temp_clean_rules;
mod toml_parity;
mod upstream_rule_parity;

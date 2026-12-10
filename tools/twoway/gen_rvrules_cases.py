"""리뷰 계약·추가 리뷰어 규칙(R4-02)을 Python 판으로 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_rvrules_cases.py [--engine <엔진 tools>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/rvrules_cases.hex` 다.

한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. JSON 은 `json.dumps(ensure_ascii=False,
separators=(",", ":"))`. 결과는 `{"value": 반환값}`(튜플은 목록, None 은 null, 집합은 정렬 목록, 사전은 [키, 값] 목록),
예외는 `{"raise": 이름, "text": str(예외)}`(PMReviewError 는 `code`·`channels` 도, YAML 오류는 `{"raise": 이름, "yaml": true}`),
표준 오류로 낸 경고는 `"stderr"` 칸이다. 묶음은 11개다(text·const·guidance·budget·result·prompt·contract·forms·state·merge·ids).
state 묶음 기록 안의 40바이트 넘는 글은 `{"text": 번호}` 로 바꾸고 글은 text 묶음에 한 번만 싣는다.

입력 출처는 셋이다. (1) 이 파일의 손 입력. (2) R2-07 자료 `review_state_cases.hex` 의 tests·branch 묶음 입력(읽기만 한다).
(3) 기록 장치 `rvrules_inputs.py` 를 실어 Python 시험(`RECORDED_TESTS`)을 pytest 로 돌려 모은 대상 함수 입력.
pytest 하위 프로세스 환경은 이 생성기가 정한다(빈 HOME, PYTHONHASHSEED=0 등). Python 판과 다르게 가는 입력은 파이썬으로만
돌려 묶음마다 "다른 동작으로 뺀 입력" 수를 찍는다. 끝에 묶음별 줄 수와 바이트, 대상 함수별 지나지 않은 줄과 합계를 찍는다.
실패(rc 1): 0줄 묶음, 모르는 묶음, 기록 장치 0호출, 기록할 시험 실패, 지나지 않은 줄 1 이상, 이름 붙여 뺀 줄을 찾지 못함,
입력에 실행 파일 경로나 임시 폴더 경로가 남음.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다

import argparse  # noqa: E402
import ast  # noqa: E402
import contextlib  # noqa: E402
import inspect  # noqa: E402
import io  # noqa: E402
import json  # noqa: E402
import os  # noqa: E402
import random  # noqa: E402
import re  # noqa: E402
import shlex  # noqa: E402
import subprocess  # noqa: E402
import tempfile  # noqa: E402
import unicodedata  # noqa: E402
from pathlib import Path  # noqa: E402

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "rvrules_cases.hex"
STATE_FIXTURE = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "review_state_cases.hex"
# 실제 보드에서 떠 온 v1 블록 모양(Python 시험 픽스처). 이 글이 든 기록 호출은 싣지 않는다(실제 홈 자료를 비교 자료에 넣지 않는다).
REAL_BOARD_FIXTURE = REPO_ROOT / "tests" / "fixtures" / "legacy_review_blocks_v1.json"
REAL_BOARD_TEXT_MIN = 20
EMAIL_RE = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+\.[A-Za-z0-9.-]+")
RECORDER_PLUGIN = "rvrules_inputs"
RECORDER_OUT_VARIABLE = "RVRULES_INPUTS_OUT"
# 기록 장치가 돌리는 Python 시험(설계 표 9-2 의 시험 133개 가운데 넘김 시험만 있는 파일 둘을 뺀 131개). `test_cluster_close.py` 는
# 픽스처가 시각과 커밋 해시를 담아 기록이 실행마다 달라지고, `test_idle_progress_watchdog.py` 도 넘김 시험뿐이다. 파일 전체를 돌리면
# 이 티켓과 상관없는 시험의 입력이 자료를 세 배로 키운다.
RECORDED_TESTS = (
    "tests/test_additional_reviewer.py::test_failed_result_with_partial_verdict_text_is_still_incomplete",
    "tests/test_additional_reviewer.py::test_output_contamination_reads_old_and_new_raw_prefixes",
    "tests/test_additional_reviewer.py::test_review_ticket_names_skip_the_reserved_session_budget_key",
    "tests/test_additional_reviewer.py::test_review_ticket_entry_detection_survives_the_retired_marker_removal",
    "tests/test_additional_reviewer.py::test_must_fix_count_reads_only_the_answer_channel",
    "tests/test_additional_reviewer.py::test_must_fix_count_is_null_when_the_section_is_absent",
    "tests/test_additional_reviewer.py::test_must_fix_count_is_null_without_a_valid_verdict",
    "tests/test_additional_reviewer_onboarding.py::test_knob_key_constants_match_the_engine_table",
    "tests/test_additional_reviewer_onboarding.py::test_empty_knob_value_is_unset",
    "tests/test_additional_reviewer_onboarding.py::test_broken_knob_value_falls_to_the_engine_default",
    "tests/test_additional_reviewer_onboarding.py::test_engine_guidance_names_the_knob_keys",
    "tests/test_additional_reviewer_output_quality.py::test_detects_old_raw_artifact_citation",
    "tests/test_additional_reviewer_output_quality.py::test_detects_session_transcript_citation",
    "tests/test_additional_reviewer_output_quality.py::test_detects_conflicting_verdict_blocks",
    "tests/test_additional_reviewer_output_quality.py::test_repeated_same_verdict_is_not_flagged",
    "tests/test_additional_reviewer_output_quality.py::test_detector_sees_every_verdict_line_the_parser_can_pick",
    "tests/test_additional_reviewer_output_quality.py::test_prose_verdict_inside_a_sentence_is_not_a_declaration",
    "tests/test_additional_reviewer_output_quality.py::test_prose_fallback_stays_off_when_a_declaration_exists",
    "tests/test_additional_reviewer_output_quality.py::test_unknown_verdict_line_beside_a_real_one_is_ambiguous",
    "tests/test_additional_reviewer_output_quality.py::test_raw_artifact_regex_accepts_underscored_reviewer_names",
    "tests/test_additional_reviewer_output_quality.py::test_transcript_regex_detects_windows_paths",
    "tests/test_additional_reviewer_output_quality.py::test_clean_output_has_no_markers",
    "tests/test_additional_reviewer_output_quality.py::test_parser_alone_reads_the_echoed_pass_as_a_clean_pass",
    "tests/test_additional_reviewer_output_quality.py::test_quoted_and_fenced_verdicts_count_for_neither_parser_nor_detector",
    "tests/test_additional_reviewer_output_quality.py::test_reviewer_output_keeps_channels_structurally_separate",
    "tests/test_additional_reviewer_target.py::test_round_and_session_budget_caps_are_anti_loop_without_round_extension",
    "tests/test_additional_reviewer_ticket_collect.py::test_prompt_says_the_round_file_is_the_collect_target",
    "tests/test_additional_reviewer_ticket_collect.py::test_prompt_requires_concrete_fix_contract_values",
    "tests/test_additional_reviewer_ticket_collect.py::test_legacy_v1_blocks_from_the_live_board_stay_readable",
    "tests/test_additional_reviewer_ticket_collect.py::test_current_generation_block_still_requires_severity",
    "tests/test_additional_reviewer_ticket_collect.py::test_summary_folds_only_the_broken_round_of_a_mixed_ticket",
    "tests/test_additional_reviewer_ticket_collect.py::test_summary_folds_a_broken_json_block_into_its_own_round_row",
    "tests/test_additional_reviewer_ticket_collect.py::test_next_finding_id_sees_the_round_files_not_only_the_spec",
    "tests/test_board_complete_check.py::test_pending_round_does_not_block_completion",
    "tests/test_board_complete_check.py::test_pending_round_survives_a_sibling_collect_in_the_check",
    "tests/test_board_lint.py::test_lint_rounds_surfaces_gap_and_pending",
    "tests/test_board_lint.py::test_lint_rounds_stops_reporting_pending_for_an_engine_marked_round",
    "tests/test_board_lint.py::test_lint_rounds_keeps_reporting_a_round_without_output_after_a_sibling_lands",
    "tests/test_board_lint.py::test_lint_rounds_fail_soft_boundary_is_one_ticket",
    "tests/test_board_promote_content_check.py::test_seed_only_architect_round_is_blocking",
    "tests/test_board_promote_content_check.py::test_collected_architect_round_passes",
    "tests/test_board_promote_content_check.py::test_developer_round_does_not_satisfy_the_review_check",
    "tests/test_cluster_review_round.py::test_observed_excerpt_keeps_the_expected_value_visible",
    "tests/test_cluster_review_round.py::test_t1086_observed_excerpt_keeps_a_count_drift_match_visible",
    "tests/test_cluster_review_round.py::test_pm_owned_terminal_confirmation_rejects_scope_verify_spoof",
    "tests/test_cluster_review_round.py::test_arbitrary_false_verify_remains_reviewer_required_at_terminal_preflight",
    "tests/test_cluster_review_round.py::test_design_change_uses_the_reviewer_machine_test_contract",
    "tests/test_fix_round_prescription_scope.py::test_notice_attaches_once_at_tail_for_accepted_findings",
    "tests/test_fix_round_prescription_scope.py::test_notice_attaches_once_regardless_of_finding_count",
    "tests/test_fix_round_prescription_scope.py::test_empty_accepted_findings_stay_empty",
    "tests/test_pm_delegate.py::test_t0658_review_contract_tracks_parser_token_sources_without_literal_copy",
    "tests/test_pm_delegate.py::test_t0804_seed_only_round_output_stays_unknown",
    "tests/test_pm_delegate_rounds.py::test_t1086_existing_marker_is_an_architect_target_through_the_shared_rule",
    "tests/test_pm_delegate_rounds.py::test_t1017_contract_changed_paths_reads_only_changed_names",
    "tests/test_pm_review_accepted.py::test_classification_disposition_table_3x3",
    "tests/test_pm_review_accepted.py::test_contract_target_binds_only_the_first_token",
    "tests/test_pm_review_accepted.py::test_contract_target_table",
    "tests/test_pm_review_accepted.py::test_contract_target_without_a_separator_is_not_a_path",
    "tests/test_pm_review_accepted.py::test_contract_test_requirement_kinds",
    "tests/test_pm_review_accepted.py::test_architect_target_uses_the_same_first_token_rule",
    "tests/test_pm_review_accepted.py::test_t1086_architect_contract_accepts_existing_targets",
    "tests/test_pm_review_accepted.py::test_contract_value_hints_state_the_first_token_rule",
    "tests/test_pm_review_accepted.py::test_severity_boundary_is_the_block_generation_not_the_ticket_state",
    "tests/test_pm_review_accepted.py::test_legacy_block_may_also_include_severity_from_the_transition_window",
    "tests/test_pm_review_accepted.py::test_accepted_render_exposes_severity_and_channel",
    "tests/test_pm_review_accepted.py::test_accepted_only_filter_and_confirmation_state_transitions",
    "tests/test_pm_review_accepted.py::test_finding_zero_requires_cross_checked_pass_and_compact_pm_acceptance",
    "tests/test_pm_review_accepted.py::test_a_list_form_judgment_on_a_finding_zero_round_points_to_the_finding_zero_form",
    "tests/test_pm_review_accepted.py::test_pending_seed_review_round_is_excluded_from_the_judgment_surface",
    "tests/test_pm_review_accepted.py::test_pending_seed_round_does_not_shadow_a_legitimate_trailing_round",
    "tests/test_pm_review_accepted.py::test_pending_seed_round_leaves_accepted_output_bytes_unchanged",
    "tests/test_pm_review_accepted.py::test_review_accepted_cli_ignores_a_pending_seed_round",
    "tests/test_pm_review_accepted.py::test_review_verify_template_cli_ignores_a_pending_seed_round",
    "tests/test_pm_review_accepted.py::test_pm_verified_evidence_problem_ignores_a_pending_seed_round",
    "tests/test_pm_review_block_form.py::test_every_round_role_seed_comes_from_the_delegate_renderer",
    "tests/test_pm_review_block_form.py::test_review_seed_follows_parser_class_status_and_key_constants",
    "tests/test_pm_review_block_form.py::test_review_seed_pins_current_parser_schema_contract",
    "tests/test_pm_review_block_form.py::test_confirmation_round_prefills_every_id_from_previous_round_file",
    "tests/test_pm_review_block_form.py::test_confirmation_seed_excludes_previous_rejected_findings",
    "tests/test_pm_review_block_form.py::test_first_round_seed_has_no_previous_input",
    "tests/test_pm_review_block_form.py::test_unedited_seed_is_malformed_review_output",
    "tests/test_pm_review_block_form.py::test_seed_round_is_judged_pending_by_the_rounds_function",
    "tests/test_pm_review_block_form.py::test_review_seed_renders_parser_owned_concrete_contract_rule",
    "tests/test_pm_review_block_form.py::test_pending_judgment_reads_only_the_round_body",
    "tests/test_pm_review_block_form.py::test_legacy_previous_round_prefill_degrades_to_placeholder",
    "tests/test_pm_review_block_form.py::test_a_marked_round_leaves_the_surface_whatever_its_role",
    "tests/test_pm_review_block_form.py::test_disposition_template_prefills_all_pending_ids_and_filled_block_passes",
    "tests/test_pm_review_block_form.py::test_disposition_template_preserves_existing_rows_and_replaces_partial_block",
    "tests/test_pm_review_block_form.py::test_disposition_template_defaults_latest_and_honors_explicit_ordinal",
    "tests/test_pm_review_block_form.py::test_t0981_external_prompt_uses_the_native_test_rule",
    "tests/test_pm_review_verify.py::test_seed_prefills_a_verify_row_per_accepted_finding",
    "tests/test_pm_review_verify.py::test_seed_has_no_fence_when_accepted_is_empty",
    "tests/test_pm_review_verify.py::test_seed_degrades_without_fence_when_review_output_is_malformed",
    "tests/test_pm_review_verify.py::test_pending_judgment_reads_only_the_round_body",
    "tests/test_pm_review_verify.py::test_verify_template_uses_reviewer_test_contract_even_for_design_change",
    "tests/test_pm_review_verify.py::test_verify_template_reports_missing_verify_rows",
    "tests/test_pm_review_verify.py::test_verify_template_output_reparses_through_the_confirmation_parser",
    "tests/test_pm_review_verify.py::test_accepted_zero_developer_seed_bytes_are_pinned",
    "tests/test_pm_review_verify.py::test_native_confirmation_round_seed_embeds_scope_rule_as_html_comment",
    "tests/test_pm_review_verify.py::test_native_initial_review_round_seed_has_no_scope_rule_comment",
    "tests/test_pm_review_verify.py::test_scope_rule_states_where_existing_finding_ids_belong",
    "tests/test_pm_review_verify.py::test_confirmation_round_seed_scope_comment_survives_pending_round_trip",
    "tests/test_pm_review_verify.py::test_review_seed_with_an_old_scope_comment_is_pending",
    "tests/test_pm_review_verify.py::test_shape1_all_resolved_renders_one_block_for_every_accepted_id",
    "tests/test_pm_review_verify.py::test_shape2_gap_report_does_not_block_the_resolved_finding",
    "tests/test_pm_review_verify.py::test_shape3_all_gap_reports_render_nothing_and_still_succeed",
    "tests/test_pm_review_verify.py::test_shape5_split_rounds_render_one_block_per_source_round_ascending",
    "tests/test_pm_review_verify.py::test_shape6_confirmed_ids_leave_both_the_render_and_the_seed_alone",
    "tests/test_pm_review_verify.py::test_shape7_reviewer_only_row_carries_forward_into_a_later_round",
    "tests/test_pm_review_verify.py::test_shape8_gap_row_carries_forward_when_the_next_round_is_silent",
    "tests/test_pm_review_verify.py::test_unfilled_seed_row_in_a_later_round_buries_the_earlier_gap_row",
    "tests/test_pm_review_verify.py::test_filled_row_wins_over_a_leftover_placeholder_in_the_same_round",
    "tests/test_pm_review_verify.py::test_pristine_pending_round_does_not_bury_an_earlier_gap_row",
    "tests/test_pm_review_verify.py::test_shape9_row_past_the_confirmation_cursor_is_stale_and_rc1",
    "tests/test_pm_review_verify.py::test_explicit_round_option_replays_the_cumulative_view_at_that_ordinal",
    "tests/test_pm_review_verify.py::test_pending_developer_round_is_not_part_of_the_cumulative_view",
    "tests/test_pm_review_verify.py::test_non_string_field_placeholders_are_zero_across_every_seeded_skeleton",
    "tests/test_pm_review_verify.py::test_pending_seed_round_and_a_collected_placeholder_hold_both_invariants",
    "tests/test_pm_review_verify.py::test_machine_confirmation_cannot_bind_to_a_pending_developer_round",
    "tests/test_round_budget.py::test_architect_contract_accepts_empty_tests_with_a_concrete_reason",
    "tests/test_round_budget.py::test_architect_contract_refuses_empty_tests_without_a_concrete_reason",
    "tests/test_round_budget.py::test_architect_contract_refuses_a_reason_next_to_tests",
    "tests/test_round_budget.py::test_an_untouched_contract_skeleton_is_no_contract",
    "tests/test_round_budget.py::test_architect_contract_rejects_placeholder_in_every_string_field",
    "tests/test_target_repo_resolution.py::test_comma_guidance_requires_comma_and_missing_element",
    "tests/test_ticket_design_stage.py::test_design_promotes_a_blocked_draft_so_promote_now_flips_from_reject_to_pass",
    "tests/test_ticket_rounds.py::test_round_seed_is_the_role_header_plus_the_delegate_skeleton",
    "tests/test_ticket_rounds.py::test_review_round_seed_carries_the_review_block_skeleton",
    "tests/test_ticket_rounds.py::test_round_seed_labels_are_the_authority_board_reads",
    "tests/test_ticket_rounds.py::test_round_seed_refuses_a_header_date_outside_the_fixed_format",
    "tests/test_ticket_rounds.py::test_round_seed_refuses_roles_outside_the_round_role_set",
)
# pytest 하위 프로세스에 넘기는 OS 필수 변수(Windows 하위 프로세스가 이것 없이는 뜨지 않는다). 세션·표시 언어 변수는 넘기지 않는다.
PASSED_VARIABLES = ("PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT")
BUNDLES = ("text", "const", "guidance", "budget", "result", "prompt", "contract", "forms", "state", "merge", "ids")
LONG_TEXT_BYTES = 40
RANDOM_SEED = 1122
RANDOM_TEXTS = 400
# 시험이 실행 파일 경로로 만든 명령은 OS 마다 다른 글이다. 자료가 어느 OS 에서 만들어도 같은 바이트가 되도록 고정 꼴로 바꾼다.
PORTABLE_INTERPRETER = "python3"
# 셸 소비자용 명령(OS 마다 따옴표가 다르다)을 만드는 시험 인자.
SHELL_COMMAND_ARGS = (("-c", "print('3 passed')"),)
# 대상 함수와 메서드(설계 표 1-1 의 "이 티켓" 정의 가운데 함수·클래스 72개).
TARGET_NAMES = (
    "app.round_form:_render_round_form_body", "app.round_form:_warn_uncollected_developer_round",
    "app.round_form:render_round_form", "app.round_form:uncollected_developer_round",
    "app.round_form:render_ticket_growth_section_form",
    "domain.review_contract:ArchitectTest", "domain.review_contract:ContractTarget",
    "domain.review_contract:_contract_changed_paths", "domain.review_contract:_contract_target",
    "domain.review_contract:_contract_test_requirement", "domain.review_contract:_internal_review_format_preamble",
    "domain.review_contract:_internal_verdict_declaration_forms", "domain.review_contract:_merge_pm_review_confirmation_section",
    "domain.review_contract:_pm_review_confirmation_blocks_for_merge", "domain.review_contract:_pm_review_observed_excerpt",
    "domain.review_contract:_render_pm_review_confirmation_block", "domain.review_contract:_review_id_collisions",
    "domain.review_contract:_review_missing_confirmation_targets", "domain.review_contract:_round_text_with_refused_marker",
    "domain.review_contract:_round_text_without_refused_marker", "domain.review_contract:parse_architect_tests",
    "domain.review_contract:pm_review_refused_line", "domain.review_contract:render_pm_review_accepted",
    "domain.review_contract:render_pm_review_confirmation_section", "domain.review_contract:render_pm_review_disposition_template",
    "domain.review_contract:render_pm_review_verify_template", "domain.review_contract:review_collect_problem",
    "domain.review_contract:validate_review_block",
    "domain.review_form:_pm_review_pm_owned_contract_ids", "domain.review_form:_pm_review_prescription",
    "domain.review_form:_pm_review_verify_form_values",
    "domain.review_state:PMReviewVerifyTemplate", "domain.review_state:_pm_review_block_for_round",
    "domain.review_state:_pm_review_latest_verify_rows", "domain.review_state:_pm_review_round_ids",
    "domain.review_state:collect_review_finding_ids", "domain.review_state:next_review_finding_id",
    "domain.review_state:pm_review_verify_template", "domain.review_state:pm_verified_resolution_input_problem",
    "domain.review_state:review_resolution_input_problem",
    "domain.reviewer_budget:_approval_notes", "domain.reviewer_budget:_empty_diff_guidance",
    "domain.reviewer_budget:_first_output_line", "domain.reviewer_budget:_format_must_fix_series",
    "domain.reviewer_budget:_must_fix_count", "domain.reviewer_budget:_recorded_round_outcomes",
    "domain.reviewer_budget:_reserved_review_ticket_error", "domain.reviewer_budget:_review_ticket_names",
    "domain.reviewer_budget:_round_has_verdict", "domain.reviewer_budget:_round_must_fix_items",
    "domain.reviewer_budget:_session_budget_corruption_note", "domain.reviewer_budget:_session_budget_frame_corruption",
    "domain.reviewer_budget:_session_budget_spent_corruption", "domain.reviewer_budget:_target_rev_fingerprint",
    "domain.reviewer_budget:_versioned_block_requirement", "domain.reviewer_budget:determine_exit_code",
    "domain.reviewer_prompt:TicketBodySelection", "domain.reviewer_prompt:_select_ticket_body_for_review",
    "domain.reviewer_result:OutputContamination", "domain.reviewer_result:_conf_default_int",
    "domain.reviewer_result:_extract_must_fix_items", "domain.reviewer_result:_is_none_items",
    "domain.reviewer_result:_knob_raw", "domain.reviewer_result:_unique", "domain.reviewer_result:detect_output_contamination",
    "domain.reviewer_result:knob_value_key", "domain.reviewer_result:parse_verdict",
    "domain.round_rules:_round_form_header_override", "domain.round_rules:_section_label",
    "domain.round_rules:latest_round_of_role", "domain.round_rules:previous_round_of_role",
    "domain.round_rules:render_round_header",
)

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine.resolve()))
import yaml  # noqa: E402
from pm_engine.app import round_form  # noqa: E402
from pm_engine.domain import delegate_errors, round_rules  # noqa: E402
from pm_engine.domain import review_contract as rc  # noqa: E402
from pm_engine.domain import review_form as rf  # noqa: E402
from pm_engine.domain import review_state as rs  # noqa: E402
from pm_engine.domain import reviewer_budget as rb  # noqa: E402
from pm_engine.domain import reviewer_prompt as rp  # noqa: E402
from pm_engine.domain import reviewer_result as rr  # noqa: E402

MODULES = {"app.round_form": round_form, "domain.review_contract": rc, "domain.review_form": rf, "domain.review_state": rs,
           "domain.reviewer_budget": rb, "domain.reviewer_prompt": rp, "domain.reviewer_result": rr,
           "domain.round_rules": round_rules}


# ── 대상 함수와 지나지 않은 줄 ───────────────────────────────────────────

def target_codes():
    targets = []
    for key in TARGET_NAMES:
        module_name, name = key.split(":")
        module = MODULES[module_name]
        obj = getattr(module, name)
        if isinstance(obj, type):
            for attr in vars(obj).values():
                func = attr.fget if isinstance(attr, property) else attr
                code = getattr(func, "__code__", None)
                if code is not None and Path(code.co_filename).resolve() == Path(module.__file__).resolve():
                    targets.append((f"{key}.{func.__name__}", code))
        else:
            targets.append((key, obj.__code__))
    return targets


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


TARGETS = target_codes()
FILES = {code.co_filename for _, code in TARGETS}
SEEN = set()


def tracer(frame, event, _arg):
    if frame.f_code.co_filename in FILES:
        if event == "line":
            SEEN.add((frame.f_code.co_filename, frame.f_lineno))
        return tracer
    return None


# ── 줄 만들기 ────────────────────────────────────────────────────────────

rows = []
python_only = {}
ROW_KEYS = set()


def dumps(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def make_rounds(items):
    return [round_rules.Round(ordinal=o, role=r, path=Path(f"{o:02d}-{r}.md"), text=t, pending=p) for o, r, t, p in items]


def enc(value):
    if isinstance(value, rf.PMReviewVerifyRow):
        return ["row", value.id, value.machine_verifiable, value.command, value.expected, value.before, value.reason]
    if isinstance(value, rs.PMReviewVerifyTemplate):
        return {"machine": enc(value.machine_rows), "reviewer_required": enc(value.reviewer_required), "gap": enc(value.gap),
                "stale": enc(value.stale), "missing": enc(value.missing), "prefill": enc(value.prefill_rows),
                "pm_owned": enc(value.pm_owned_rows)}
    if isinstance(value, rr.OutputContamination):
        return {"verdicts": list(value.verdicts), "raw_artifacts": list(value.raw_artifacts),
                "transcripts": list(value.transcripts), "verdict_conflict": value.verdict_conflict,
                "contaminated": value.contaminated, "markers": list(value.markers)}
    if isinstance(value, rp.TicketBodySelection):
        return {"text": value.text, "omitted_rounds": value.omitted_rounds}
    if isinstance(value, rc.ContractTarget):
        return {"path": value.path, "in_tree": value.in_tree}
    if isinstance(value, rc.ArchitectTest):
        return list(value)
    if isinstance(value, round_rules.Round):
        return [value.ordinal, value.role, value.text, value.pending]
    if isinstance(value, (list, tuple)):
        return [enc(item) for item in value]
    if isinstance(value, (set, frozenset)):
        return sorted(enc(item) for item in value)
    if isinstance(value, dict):
        return [[k, enc(v)] for k, v in value.items()]
    return value


def call(func, *args, **kwargs):
    err = io.StringIO()
    try:
        with contextlib.redirect_stderr(err):
            value = {"value": enc(func(*args, **kwargs))}
    except (NameError, AttributeError, TypeError, KeyError, AssertionError):
        raise
    except rf.PMReviewError as exc:
        value = {"raise": "PMReviewError", "code": exc.code, "text": str(exc), "channels": [list(c) for c in exc.channels]}
    except (delegate_errors.DelegateError, round_rules.RoundsError, ValueError) as exc:
        value = {"raise": type(exc).__name__, "text": str(exc)}
    except yaml.YAMLError as exc:
        value = {"raise": type(exc).__name__, "yaml": True}
    if err.getvalue():
        value["stderr"] = err.getvalue()
    return value


def case(bundle, rust_name, args, func, *call_args, **call_kwargs):
    key = (bundle, rust_name, dumps(args))
    if key in ROW_KEYS:
        return
    ROW_KEYS.add(key)
    rows.append((bundle, rust_name, args, call(func, *call_args, **call_kwargs)))


def py_only(bundle, func, *args, expected=(), **kwargs):
    """Python 판과 다르게 가는 입력 — 파이썬으로만 돌려 수를 센다(자료에 싣지 않는다). 함수가 내는 예외만 삼키고 생성기 결함
    (NameError·AttributeError·TypeError·KeyError)은 그대로 터뜨린다. `expected` 는 그 입력에서 Python 판이 내는 것이 동작인
    예외(D3 의 모르는 역할 KeyError)다."""
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            func(*args, **kwargs)
    except expected:
        pass
    except (NameError, AttributeError, TypeError, KeyError):
        raise
    except Exception:
        pass
    python_only[bundle] = python_only.get(bundle, 0) + 1


# ── 입력 글 모음 ─────────────────────────────────────────────────────────

def native_shell_command(*args):
    """`tests/_test_exec.python_shell_command` 와 같은 글(OS 마다 따옴표가 다르다)."""
    argv = (sys.executable, *args)
    return subprocess.list2cmdline(argv) if os.name == "nt" else shlex.join(argv)


def portable(value):
    """실행 파일 경로가 든 글을 고정 꼴로: 셸 명령 전체(`SHELL_COMMAND_ARGS`), 따옴표 친 경로, 맨 경로 차례로 바꾼다."""
    if isinstance(value, str):
        for args in SHELL_COMMAND_ARGS:
            value = value.replace(native_shell_command(*args), shlex.join((PORTABLE_INTERPRETER, *args)))
        for head in sorted({shlex.quote(sys.executable), subprocess.list2cmdline([sys.executable]), sys.executable}, key=len, reverse=True):
            value = value.replace(head, PORTABLE_INTERPRETER)
        return value
    if isinstance(value, list):
        return [portable(item) for item in value]
    if isinstance(value, dict):
        return {key: portable(item) for key, item in value.items()}
    return value


def machine_paths():
    """이 기계·사용자·작업 폴더에 매인 경로 글(그대로 실으면 기계마다 다른 자료가 되고 실제 경로가 자료에 남는다). 시험의 임시
    폴더는 저장소 아래(`tests/conftest.py`)이고 Windows 임시 폴더는 사용자 홈 아래라 따로 두지 않는다(`/tmp` 같은 짧은 글은 시험
    본문의 글과 겹친다)."""
    roots = {str(REPO_ROOT.parents[1]), REPO_ROOT.parents[1].as_posix(), str(Path.home()), Path.home().as_posix()}
    return sorted(root for root in roots if len(root) > len(Path(root).anchor))


def real_board_texts():
    """실제 보드 픽스처의 글 조각(짧은 낱말은 시험 글과 겹치므로 `REAL_BOARD_TEXT_MIN` 글자 이상만)."""
    found = set()

    def walk(value):
        if isinstance(value, str):
            if len(value) >= REAL_BOARD_TEXT_MIN:
                found.add(value)
        elif isinstance(value, list):
            for item in value:
                walk(item)
        elif isinstance(value, dict):
            for item in value.values():
                walk(item)
    walk(json.loads(REAL_BOARD_FIXTURE.read_text(encoding="utf-8")))
    return found


def recorded_inputs():
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / "inputs.json"
        home = Path(folder) / "home"
        home.mkdir()
        environment = {name: os.environ[name] for name in PASSED_VARIABLES if name in os.environ}
        # 모듈 경로는 이 생성기 인터프리터의 것(사용자 site 의 pytest·PyYAML 도 빈 HOME 에서 찾게).
        module_paths = [str(TWOWAY_DIR)] + [entry for entry in sys.path if entry and Path(entry).is_dir()]
        environment.update({"HOME": str(home), "USERPROFILE": str(home), "PYTHONPATH": os.pathsep.join(module_paths),
                            "PYTHONHASHSEED": "0", "PYTHONDONTWRITEBYTECODE": "1", RECORDER_OUT_VARIABLE: str(out)})
        completed = subprocess.run(
            [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "-p", "no:xdist", "-p", RECORDER_PLUGIN,
             *RECORDED_TESTS],
            cwd=REPO_ROOT, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        if completed.returncode != 0:
            sys.stderr.write(completed.stdout.decode("utf-8", "replace"))
            raise SystemExit(f"기록할 Python 시험이 실패했다(rc {completed.returncode})")
        print("기록한 시험:", completed.stdout.decode("utf-8", "replace").strip().splitlines()[-1])
        recorded = json.loads(out.read_text(encoding="utf-8"))
    if not recorded["rows"]:
        raise SystemExit("기록 장치 입력이 0개")
    # 시험의 작업 폴더·임시 폴더·PM 홈 기록 경로가 든 호출은 싣지 않는다(손 입력이 같은 갈래를 지난다).
    kept, dropped, real = [], 0, 0
    board_texts = real_board_texts()
    for row in portable(recorded["rows"]):
        text = dumps(row)
        if any(root in text for root in machine_paths()):
            dropped += 1
            continue
        if EMAIL_RE.search(text) or any(piece in text for piece in board_texts):
            real += 1
            continue
        kept.append(row)
    print("기록 호출:", len(recorded["rows"]), "기계 경로가 들어 뺀 호출:", dropped, "실제 보드 자료가 들어 뺀 호출:", real,
          "실은 호출:", len(kept))
    return kept


def state_corpus():
    corpus = []
    for line in STATE_FIXTURE.read_text(encoding="utf-8").splitlines():
        bundle, data, _ = line.split("\t")
        if bundle in ("tests", "branch"):
            _name, ticket_text, items = json.loads(bytes.fromhex(data).decode("utf-8"))
            corpus.append((ticket_text, [tuple(x) for x in items]))
    return corpus


STATE = state_corpus()
RECORDED = recorded_inputs()


def rec_args(module, name):
    return [args for module_name, function, args in RECORDED if module_name == module and function == name]


def dec(value):
    if isinstance(value, list) and value and value[0] == "mc":
        return rf.PMReviewMachineConfirmation(*value[1:])
    if isinstance(value, list):
        return [dec(item) for item in value]
    return value


def plain_rounds(value):
    return [[r[1], r[2], r[3], r[4]] if r[0] == "round" else [r[2], r[1], r[3], False] for r in value]


sys.settrace(tracer)

# ── const 묶음 ───────────────────────────────────────────────────────────
CONSTS = {
    "review::ARCHITECT_TEST_NO_TESTS_REASON_KEY": rf.ARCHITECT_TEST_NO_TESTS_REASON_KEY,
    "review_state::PM_DIRECT_TIER": rs.PM_DIRECT_TIER,
    "review_state::PREPARE_REOPEN_ORDINAL_FLAG": rs.PREPARE_REOPEN_ORDINAL_FLAG,
    "review_contract::PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT": rc.PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT,
    "review_contract::PM_REVIEW_CONFIRMATION_SECTION": rc.PM_REVIEW_CONFIRMATION_SECTION,
    "round_form::REVIEW_SUBJECT_ROLE": round_form.REVIEW_SUBJECT_ROLE,
    "reviewer_budget::ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY": rb.ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY,
    "reviewer_budget::ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY": rb.ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY,
    "reviewer_budget::ADDITIONAL_REVIEWER_TIMEOUT_KEY": rb.ADDITIONAL_REVIEWER_TIMEOUT_KEY,
    "reviewer_budget::ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY": rb.ADDITIONAL_REVIEWER_IDLE_TIMEOUT_KEY,
    "reviewer_budget::REVIEW_ROUNDS_MAX_KEY": rb.REVIEW_ROUNDS_MAX_KEY,
    "reviewer_budget::SESSION_BUDGET_SECTION_KEY": rb.SESSION_BUDGET_SECTION_KEY,
    "reviewer_budget::RESERVED_RECORD_KEYS": sorted(rb._RESERVED_RECORD_KEYS),
    "reviewer_budget::AUTHORITATIVE_TICKET_CONTEXT": rb._AUTHORITATIVE_TICKET_CONTEXT,
    "reviewer_budget::DEFAULT_CONTEXT_HEADER": rb._DEFAULT_CONTEXT_HEADER,
    "reviewer_budget::OUTPUT_FORMAT_BLOCK": rb._OUTPUT_FORMAT_BLOCK,
    "reviewer_budget::REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE": rb._REVIEW_TICKET_ACCOUNTING_REQUIRED_GUIDANCE,
    "reviewer_budget::UNACCOUNTED_OPT_OUT_NOTICE": rb._UNACCOUNTED_OPT_OUT_NOTICE,
    "reviewer_budget::SUMMARY_UNACCOUNTED_REVIEW_TICKET": rb._SUMMARY_UNACCOUNTED_REVIEW_TICKET,
}
for name, value in CONSTS.items():
    case("const", name, [], lambda v=value: v)
for kind in (rb.CONVERGENCE_DIVERGING, rb.CONVERGENCE_CAP_UNRESOLVED, rb.CONVERGENCE_CAP_REACHED):
    case("const", "reviewer_budget::Convergence::reason", [kind], lambda k=kind: rb._CONVERGENCE_REASONS[k])
case("const", "review_contract::internal_review_format_preamble", [], rc._internal_review_format_preamble)

# ── guidance 묶음: 글 틀을 채우는 공개 함수 ─────────────────────────────
RECORD_PATH = "/r/rounds.json"
DEFAULT_ROUNDS_MAX = rr._conf_default_int(rb.REVIEW_ROUNDS_MAX_KEY)
for ticket in ("T-0001", "C-rust-x-v2.0.0", "묶음 이름", "", "따옴표 \" 와 \\ 와 {중괄호}"):
    case("guidance", "reviewer_budget::round_limit_guidance", [ticket, 3, 2, 1, 2, RECORD_PATH, 3],
         lambda t=ticket: rb._ROUND_LIMIT_GUIDANCE.format(review_ticket=t, unacked=3, verdicts=2, incomplete=1, incomplete_limit=2,
                                                          record_path=RECORD_PATH, count=3))
    for kind, series in ((rb.CONVERGENCE_DIVERGING, [2, None, 5]), (rb.CONVERGENCE_CAP_REACHED, []), (rb.CONVERGENCE_CAP_UNRESOLVED, [0])):
        case("guidance", "reviewer_budget::convergence_guidance",
             [ticket, kind, 4, 3, 1, 4, series, DEFAULT_ROUNDS_MAX, RECORD_PATH],
             lambda t=ticket, k=kind, s=series: rb._CONVERGENCE_GUIDANCE.format(
                 review_ticket=t, reason=rb._CONVERGENCE_REASONS[k], rounds=4, completed=3, inflight=1, limit=4,
                 series=rb._format_must_fix_series(s), knob=rb.REVIEW_ROUNDS_MAX_KEY, default=DEFAULT_ROUNDS_MAX,
                 record_path=RECORD_PATH))
    case("guidance", "reviewer_budget::review_ticket_derived_notice", [ticket, False],
         lambda t=ticket: rb._REVIEW_TICKET_DERIVED_NOTICE.format(review_ticket=t))
    case("guidance", "reviewer_budget::review_ticket_derived_notice", [ticket, True],
         lambda t=ticket: rb._REVIEW_TICKET_DERIVED_DRY_RUN_NOTICE.format(review_ticket=t))
    case("guidance", "reviewer_budget::review_ticket_opt_out_conflict_guidance", [ticket],
         lambda t=ticket: rb._REVIEW_TICKET_OPT_OUT_CONFLICT_GUIDANCE.format(review_ticket=t))
    for started in ("2026-12-10T00:00:00Z", None, ""):
        case("guidance", "reviewer_budget::session_budget_guidance", [ticket, 24, 24, started, RECORD_PATH],
             lambda t=ticket, s=started: rb._SESSION_BUDGET_GUIDANCE.format(review_ticket=t, spent=24, budget=24,
                                                                            started=s or "미기록", record_path=RECORD_PATH))
    case("guidance", "reviewer_budget::resolve_review_pm_verified_guidance", [ticket, "남은 지적 1건"],
         lambda t=ticket: rb._RESOLVE_REVIEW_PM_VERIFIED_GUIDANCE.format(review_ticket=t, detail="남은 지적 1건"))
    case("guidance", "reviewer_budget::resolve_review_unknown_guidance", [ticket, RECORD_PATH],
         lambda t=ticket: rb._RESOLVE_REVIEW_UNKNOWN_GUIDANCE.format(review_ticket=t, record_path=RECORD_PATH))
    case("guidance", "reviewer_budget::resolve_review_dry_run_guidance", [ticket],
         lambda t=ticket: rb._RESOLVE_REVIEW_DRY_RUN_GUIDANCE.format(review_ticket=t))
    for residual in (0, 7, None):
        case("guidance", "reviewer_budget::resolve_review_no_residual_guidance", [ticket, residual],
             lambda t=ticket, r=residual: rb._RESOLVE_REVIEW_NO_RESIDUAL_GUIDANCE.format(
                 review_ticket=t, residual="미상" if r is None else r))
    case("guidance", "reviewer_budget::resolve_review_mode_guidance", [ticket],
         lambda t=ticket: rb._RESOLVE_REVIEW_MODE_GUIDANCE.format(review_ticket=t))
for flag, value in (("--pm-verified", ""), ("--note", " <글>")):
    case("guidance", "reviewer_budget::resolve_review_required_guidance", [flag, value],
         lambda f=flag, v=value: rb._RESOLVE_REVIEW_REQUIRED_GUIDANCE.format(flag=f, value=v))
for ticket, name, latest in (("T-0001", "02-developer.md", "01-developer.md"), ("T-0002", "01-developer.md", "없음")):
    case("guidance", "reviewer_prompt::spawn_empty_form_developer_round_warning", [ticket, name, latest],
         lambda t=ticket, n=name, l=latest: rp._SPAWN_EMPTY_FORM_DEVELOPER_ROUND_WARNING.format(ticket=t, name=n, latest=l))

# ── budget 묶음 ──────────────────────────────────────────────────────────
BUDGET_KEY = rb.SESSION_BUDGET_SECTION_KEY
RECORD_VALUES = [None, {}, {"id": "a", "started": None, "spent": 0}, {"spent": 3}, {"spent": -1}, {"spent": True},
                 {"spent": 2.5}, {"spent": "3"}, {"spent": None}, {"spent": 10 ** 30}, {"spent": -(10 ** 30)}, [], BUDGET_KEY, 3,
                 True, 1.5, {"count": 4, "acked_through": 2, "records": [], "rounds": []}, {"records": []}, {"rounds": 1}]
for raw in RECORD_VALUES:
    case("budget", "reviewer_budget::session_budget_frame_corruption", [raw], rb._session_budget_frame_corruption, raw)
    case("budget", "reviewer_budget::session_budget_corruption_note", [raw], rb._session_budget_corruption_note, raw)
for spent in (None, 0, 5, -1, True, False, 2.0, "1", "따옴표 '", [1], {"a": 1}, 10 ** 30, -(10 ** 30)):
    case("budget", "reviewer_budget::session_budget_spent_corruption", [spent], rb._session_budget_spent_corruption, spent)
RECORDS = [
    {},
    {"T-1": {"count": 1, "rounds": [{"ts": "2026-12-10T00:00:00Z"}, {"ts": "2026-12-09T00:00:00Z"}, {"ts": 5}, "x", {}]},
     BUDGET_KEY: {"spent": 1, "rounds": [{"ts": "2026-12-10T00:00:00Z"}]}, "T-2": {"rounds": "x"}, "T-0": 3,
     "C-a": {"rounds": [{"ts": "2026-12-11T00:00:00Z"}]}},
    {BUDGET_KEY: {"id": "x"}, "가": {"rounds": [{}]}, "T-10": {"rounds": []}, "T-9": {"rounds": [{"ts": None}]}},
]
for record in RECORDS:
    case("budget", "reviewer_budget::review_ticket_names", [record], rb._review_ticket_names, record)
    for since in (None, "2026-12-10T00:00:00Z", "2026-12-12T00:00:00Z", ""):
        case("budget", "reviewer_budget::recorded_round_outcomes", [record, since], rb._recorded_round_outcomes, record, since=since)
for name in (None, BUDGET_KEY, BUDGET_KEY.capitalize(), "T-1", ""):
    for flag in ("--review-ticket", "--resolve-review"):
        case("budget", "reviewer_budget::reserved_review_ticket_error", [name, flag], rb._reserved_review_ticket_error, name, flag=flag)
for reset in (False, True):
    for resumed in (False, True):
        case("budget", "reviewer_budget::approval_notes", [reset, 24, resumed], rb._approval_notes,
             session_budget_reset=reset, session_budget=24, resumed=resumed)
for series in ([], [None], [0, 1, None, 3], [12]):
    case("budget", "reviewer_budget::format_must_fix_series", [series], rb._format_must_fix_series, series)
for output in (None, "", "  \n첫 줄\n둘째", "x" * 250, "\u2028a\u2029b", "가" * 201 + "\n끝", "\x1c 줄 \x1d", "\x85앞\u3000"):
    case("budget", "reviewer_budget::first_output_line", [output], rb._first_output_line, {"output": output})
for failed in (False, True):
    for any_must_fix in (False, True):
        for all_pass in (False, True):
            case("budget", "reviewer_budget::determine_exit_code", [failed, any_must_fix, all_pass], rb.determine_exit_code,
                 {"failed": failed, "any_must_fix": any_must_fix, "all_pass": all_pass})
ANSWERS = [None, "판정: 통과\n\n**must-fix**:\n- 없음\n", "판정: 반려\n\n**must-fix** (반드시 수정):\n- F-001 락 순서\n- F-002\n",
           "판정: 반려\n\n리뷰 본문: 락 순서가 위험합니다.\n", "MUST-FIX: 한 줄 항목\n", "**must fix**: N/A\n"]
for ok in (True, False):
    for contaminated in (False, True):
        for verdict in (None, {"has_pass": True, "has_must_fix": False}, {"has_pass": False, "has_must_fix": True},
                        {"has_pass": False, "has_must_fix": False}):
            for answer in ANSWERS:
                result = {"ok": ok, "answer": answer, "output": "**must-fix**:\n- 로그 줄\n"}
                if contaminated:
                    result["contamination"] = ("raw.txt",)
                if verdict is not None:
                    result["verdict"] = verdict
                args = [ok, contaminated, None if verdict is None else [verdict["has_must_fix"], verdict["has_pass"]], answer]
                case("budget", "reviewer_budget::round_has_verdict", args, rb._round_has_verdict, result)
                case("budget", "reviewer_budget::round_must_fix_items", args, rb._round_must_fix_items, result)
                case("budget", "reviewer_budget::must_fix_count", args, rb._must_fix_count, result)
for diff in ("", "diff --git a/x b/x\n", "한글 diff\r\n\u2028끝", "a" * 1000, "\U0001F600", "b" * 55, "c" * 56, "d" * 64):
    case("budget", "reviewer_budget::target_rev_fingerprint", [diff], rb._target_rev_fingerprint, diff)
for path in ("templates/claude_code/.project_manager/tools/x.py", "templates/x/.project_manager/", "templates//.project_manager/a",
             "templates/a/b/.project_manager/x", ".opencode/node_modules/x", "a/.opencode/node_modules/x", "templates/\n/.project_manager/x",
             "Templates/x/.project_manager/y", "templates/x/.project_manager"):
    case("budget", "reviewer_budget::is_machine_mirror_path", [path], lambda p=path: rb._MACHINE_MIRROR_RE.match(p) is not None)
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    for name in ("exists.py", "valid,name.py", "second.py"):
        (root / name).write_text("", encoding="utf-8")
    for paths in (["exists.py,second.py"], ["missing.py"], ["valid,name.py"], ["a,b", "c,d", "exists.py"], [], ["x'y,z"]):
        existing = sorted(p for p in paths if (root / p).exists())
        case("budget", "reviewer_budget::empty_diff_guidance", [paths, existing], rb._empty_diff_guidance, paths, root=root)

# ── result 묶음 ──────────────────────────────────────────────────────────
OUTPUTS = [
    "판정: 통과\n\n**must-fix**:\n- 없음\n", "판정: 반려\n\n**must-fix** (반드시 수정):\n- F-001\n\n**suggestion**:\n- 없음\n",
    "must-fix: 바로 뒤 항목\n- 둘째\n## 제목\n* 셋째\n**suggestion**:\n- x\n", "MUST FIX:\n- none\n- N/A\n", "**must-fix**:\n\n- na\n",
    "판정: 통과\n\n**must-fix**:\n- 없음\n- F-002\n", "그냥 반려 합니다\n", "REJECT\n", "판정: PASS\n", "판정: approve\n**must-fix**:\n- x\n",
    "판정: [통과 | 반려]\n", "판정: 통과\n판정: 반려\n", "```\n판정: 반려\n```\n판정: 통과\n", "> 판정: 반려\n\n판정: 통과\n",
    "must-fix (괄호 설명): 항목\n", "*must_fix*: 항목\n", "must-fix :\n- 공백 앞 콜론\n", "**must-fix**:\n**다음 절** 설명:\n- y\n",
    "additional_reviewer_codex_20260806_040406_11_ab.txt 와 pm_delegate_claude_x_20260101.txt 인용\n",
    "pm_delegate_a_123.txt additional_reviewer_a_1234_b.txt.bak xadditional_reviewer_a_1234.txt\n",
    "/home/u/.claude/projects/-r/9f.jsonl C:\\Users\\u\\.codex\\sessions\\2026\\a.jsonl ~/.claude/projects/x @y\n",
    "**must-fix**:\n- a\n**suggestion**: 권장 한 줄\n- b\n",
    "판정: 통과\n" + "".join(f"additional_reviewer_r{i}_20260101.txt\n" for i in range(7)), "", "\n\n",
]
OUTPUTS += [a.get("output") for a in rec_args("reviewer_result", "parse_verdict") + rec_args("reviewer_result", "detect_output_contamination")
            + rec_args("reviewer_result", "_extract_must_fix_items") if isinstance(a.get("output"), str)]
RETIRED_RAW_PREFIX = "external_review_"
for output in OUTPUTS:
    if RETIRED_RAW_PREFIX in output:  # D1: 옛 raw 접두는 Rust 가 raw 인용으로 세지 않는다
        py_only("result", rr.detect_output_contamination, output)
        continue
    case("result", "reviewer_result::parse_verdict", [output], rr.parse_verdict, output)
    case("result", "reviewer_result::detect_output_contamination", [output], rr.detect_output_contamination, output)
    case("result", "reviewer_result::extract_must_fix_items", [output], rr._extract_must_fix_items, output)
for items in ([], [""], ["없음"], ["N/A", "none", "na"], ["없음", "x"], ["n/a "], ["NONE"]):
    case("result", "reviewer_result::is_none_items", [items], rr._is_none_items, items)
for value in (None, "", "   ", "3", "abc", " 5 ", "\x1f"):
    conf = {} if value is None else {"k": value}
    case("result", "reviewer_result::knob_value_key", [value], rr.knob_value_key, conf, "k")
    case("result", "reviewer_result::knob_raw", [value], rr._knob_raw, conf, "k")
for key in (rb.ADDITIONAL_REVIEWER_INCOMPLETE_ROUND_LIMIT_KEY, rb.ADDITIONAL_REVIEWER_SESSION_BUDGET_KEY, rb.REVIEW_ROUNDS_MAX_KEY):
    case("result", "reviewer_result::conf_default_int", [key], rr._conf_default_int, key)
# 다른 동작(D4·D5·D1): \s 의 U+001F, 대소문자 무시의 ı, 옛 이름 raw 인용
for output in ("must-fix\x1f:\n- a\n", "must-fıx:\n- a\n", "external_review_codex_20260807_1.txt\n"):
    py_only("result", rr.parse_verdict, output)

# ── prompt 묶음 ──────────────────────────────────────────────────────────
for next_id in (None, "", "X-007"):
    for ids in (None, ["X-001", "X-003"], []):
        case("prompt", "reviewer_budget::versioned_block_requirement", [next_id, ids], rb._versioned_block_requirement, next_id, ids)
BODIES = ["---\nid: T-1\n---\n\n# T-1\n", "끝 줄바꿈 없음"]
ROUND_SETS = [[], [(1, "developer", "## 구현 보충 (developer · 2026-01-02)\n\n산출\n", False)],
              [(1, "developer", "a\n", False), (2, "code-reviewer", "b", False), (3, "developer", "c\n", False), (4, "developer", "d\n", True)],
              [(1, "developer", "a\n", True)], [(2, "architect", "x\r", False), (1, "architect", "y\n", False), (0, "researcher", "z", False)]]
for body in BODIES:
    for items in ROUND_SETS:
        case("prompt", "reviewer_prompt::select_ticket_body_for_review", [body, items], rp._select_ticket_body_for_review, body, make_rounds(items))
for args in rec_args("reviewer_prompt", "_select_ticket_body_for_review"):
    items = plain_rounds(args["rounds"])
    case("prompt", "reviewer_prompt::select_ticket_body_for_review", [args["body"], items], rp._select_ticket_body_for_review,
         args["body"], make_rounds(items))

# ── contract 묶음 ────────────────────────────────────────────────────────
TARGET_VALUES = sorted({r["value"] for r in rec_args("review_contract", "_contract_target")}
                       | {r["value"] for r in rec_args("review_contract", "_contract_test_requirement")} | {
    "tests/a.py", "existing: tests/a.py", "./", "a\\b.py", "C:\\x\\y.ps1", "c:/x", "D:x/y", "/abs", "../x", "a/../..", "a//b/./c/",
    "tests/a.py.", "tests/a.py에서", "x/y：", "\u3000tests/a.py", "tests/a.py\x1ftail", "", "   ", "existing:\u2028tests/a.py 기존"})
for value in TARGET_VALUES:
    for required in (False, True):
        case("contract", "review_contract::contract_target", [value, "f", required], rc._contract_target, value, "f", required=required)
        case("contract", "review_contract::contract_test_requirement", [value, "f", required], rc._contract_test_requirement, value, "f", required=required)
for args in rec_args("review_contract", "_contract_changed_paths"):
    case("contract", "review_contract::contract_changed_paths", [args["value"], args["changed_paths"]], rc._contract_changed_paths,
         args["value"], frozenset(args["changed_paths"]))
ARCH = [a["text"] for a in rec_args("review_contract", "parse_architect_tests")]
ARCH += [
    "", "```pm-architect-tests-v1\n", "```pm-architect-tests-v1\n{}\n```\n```pm-architect-tests-v1\n{}\n```\n", "x pm-architect-tests-v1 x\n",
    "```pm-architect-tests-v1\n```\n```\n", "```pm-architect-tests-v1\n[1]\n```\n", "```pm-architect-tests-v1\n{\"version\":1}\n```\n",
    "```pm-architect-tests-v1\n{\"version\":2,\"tests\":[]}\n```\n", "```pm-architect-tests-v1\n{\"version\":1,\"tests\":{}}\n```\n",
    "```pm-architect-tests-v1\n{\"version\":1,\"tests\":[1]}\n```\n", "```pm-architect-tests-v1\n{\"version\":1,\"tests\":[{}]}\n```\n",
    "```pm-architect-tests-v1\n{\"version\":1,\"version\":1,\"tests\":[]}\n```\n", "```pm-architect-tests-v1\n{not json\n```\n",
    "```pm-architect-tests-v1\n{\"version\":true,\"tests\":[]}\n```\n", "```pm-architect-tests-v1\n{\"version\":1.0,\"tests\":[]}\n```\n",
    "```pm-architect-tests-v1\n```inner\n```\n",
    "```pm-architect-tests-v1\r\n{\"version\":1,\"tests\":[],\"no_tests_reason\":\"문서만\"}\r\n```\r\n",
]
_row = {"id": "AT-001", "target": "tests/a.py", "command": "python3 -m pytest tests/a.py -q", "expected": "1 passed", "negative": "음성"}
for change in ({}, {"id": "AT-1"}, {"command": "a | b"}, {"target": "산문"}, {"target": "existing: 산문"}, {"expected": " "}, {"negative": 3},
               {"expected": "따옴표 \" 역빗금 \\ \x1f \u2028 \U0001F600"}):
    payload = {"version": 1, "tests": [dict(_row, **change)]}
    ARCH.append(f"```pm-architect-tests-v1\n{json.dumps(payload, ensure_ascii=False)}\n```\n")
ARCH.append("```pm-architect-tests-v1\n" + json.dumps({"version": 1, "tests": [_row, _row]}) + "\n```\n")
for text in ARCH:
    case("contract", "review_contract::parse_architect_tests", [text], rc.parse_architect_tests, text)
for args in rec_args("review_contract", "_pm_review_observed_excerpt"):
    case("contract", "review_contract::pm_review_observed_excerpt", [args["text"], args["expected"]], rc._pm_review_observed_excerpt,
         args["text"], args["expected"])
limit = rc.PM_REVIEW_CONFIRMATION_OBSERVED_LIMIT
for text, expected in (("짧음", "x"), ("a" * limit, "zz"), ("a" * (limit + 1), "zz"), ("가" * 3000 + "찾음" + "나" * 10, "찾음"),
                       ("찾음" + "x" * 3000, "찾음"), ("x" * 3000 + "찾음", "찾음"), ("x" * 1500 + " 12 passed " + "y" * 1500, "3 passed"),
                       ("x" * 2500, ""), ("\U0001F600" * 2500, "\U0001F600"),
                       ("x" + "찾" + "y" * 1999, "찾")):  # 창 시작이 1(앞 줄임표만)
    case("contract", "review_contract::pm_review_observed_excerpt", [text, expected], rc._pm_review_observed_excerpt, text, expected)
for role in ("code-reviewer", "additional-reviewer", "x"):
    case("contract", "review_contract::pm_review_refused_line", [role], rc.pm_review_refused_line, role)
    for text in ("", "a", "a\n", "a\r\n", "a\r\nb", "a\r", f"a\n{rc.pm_review_refused_line(role)}\n", f"a{rc.pm_review_refused_line(role)}",
                 f"a\r\n{rc.pm_review_refused_line(role)}\r\n", f"a\n{rc.pm_review_refused_line(role)}\n\n"):
        case("contract", "review_contract::round_text_with_refused_marker", [text, role], rc._round_text_with_refused_marker, text, role)
        case("contract", "review_contract::round_text_without_refused_marker", [text, role], rc._round_text_without_refused_marker, text, role)

# ── forms 묶음 ───────────────────────────────────────────────────────────
for role in ("architect", "developer", "code-reviewer", "researcher", "additional-reviewer", "dev"):
    for today in ("2026-01-02", "2026-1-2", "", "２０２６-０１-０２", "2026-01-02\n", None):
        if today is None:  # Rust 는 &str 이라 None 꼴이 없다(형이 막는 입력)
            py_only("forms", round_rules.render_round_header, role, today=today)
            continue
        case("forms", "round_rules::render_round_header", [role, today], round_rules.render_round_header, role, today=today)
    for override in (None, "  재설계 ", "", "a\nb", "a\rb", " ", "\x1f"):
        if role == "dev":  # D3: 모르는 역할은 Rust 가 오류로 끝낸다(Python 은 KeyError 나 덧이름 그대로)
            py_only("forms", round_rules._section_label, role, override, expected=(KeyError,))
            continue
        case("forms", "round_rules::section_label", [role, override], round_rules._section_label, role, override)
for form, label, role, today in (("## 설계 (architect · 2026-01-02)\n\nbody", "재설계", "architect", "2026-01-02"),
                                 ("## 설계 (architect · 2026-01-02)\n\nbody", "설계", "architect", "2026-01-02"),
                                 ("한 줄뿐", "x", "architect", "2026-01-02"), ("", "x", "developer", "2026-01-02")):
    case("forms", "round_rules::round_form_header_override", [form, label, role, today], round_rules._round_form_header_override,
         form, label, role, today)
for args in rec_args("round_form", "render_round_form"):
    items = plain_rounds(args.get("rounds", []))
    prev = args.get("previous_round")
    if args.get("today") is None:  # Rust 는 &str 이라 None 꼴이 없다(형이 막는 입력, T5)
        py_only("forms", round_form.render_round_form, args["role"], args["ticket_text"], today=None)
        continue
    case("forms", "round_form::render_round_form",
         [args["role"], args["ticket_text"], args.get("today"), prev, items, args.get("regression_command")],
         round_form.render_round_form, args["role"], args["ticket_text"], today=args.get("today"),
         previous_round=None if prev is None else tuple(prev), rounds=make_rounds(items), regression_command=args.get("regression_command"))
for args in rec_args("round_form", "render_ticket_growth_section_form"):
    items = plain_rounds(args.get("rounds", []))
    prev = args.get("previous_round")
    case("forms", "round_form::render_ticket_growth_section_form",
         [args["role"], args["ticket_text"], prev, items, args.get("regression_command")],
         round_form.render_ticket_growth_section_form, args["role"], args["ticket_text"],
         previous_round=None if prev is None else tuple(prev), rounds=make_rounds(items), regression_command=args.get("regression_command"))
for role in ("dev", "code-reviewer"):
    case("forms", "round_form::render_ticket_growth_section_form", [role, "", None, [], None],
         round_form.render_ticket_growth_section_form, role, "")

# ── state 묶음: 명세·라운드 입력 글 하나에 판정 기록 하나 ─────────────────
CELLS = [(role, floor) for role in rf.REVIEW_ROLES for floor in (None, 0, 1, 3)] + [("developer", 0)]
ARCHITECT_EVIDENCE = (0, "architect", "## 설계 (architect · 2026-01-02)\n\n실산출\n", False)
EVIDENCE_FRONTMATTER = "---\nid: T-0001\n---\n"


def mc_rows(template):
    rows_ = [(src, rf.PMReviewMachineConfirmation(row.id, "resolved", row.command, row.expected, src)) for src, row in template.machine_rows]
    rows_ += [(src, rf.PMReviewMachineConfirmation(row.id, "resolved", rf.PM_REVIEW_PM_OWNED_CONFIRMATION_COMMAND, row.expected, src))
              for src, row in template.pm_owned_rows]
    return rows_


def state_record(ticket_text, items):
    """기록 칸 차례는 설계 표 10-2 와 같다. Rust `rvrules_parity.rs` 의 state_record 가 같은 칸을 같은 차례로 만든다."""
    rounds = make_rounds(items)
    record = {}
    record["verify_template"] = call(rs.pm_review_verify_template, ticket_text, rounds)
    record["verify_render"] = call(lambda: rc.render_pm_review_verify_template(rs.pm_review_verify_template(ticket_text, rounds)))
    record["accepted_render"] = call(lambda: rc.render_pm_review_accepted("T-0001", rs.parse_pm_review_accepted(ticket_text, rounds)))
    record["cursor"] = call(lambda: rs.parse_pm_review_accepted(ticket_text, rounds).confirmation_cursor)
    record["disposition"] = [call(rc.render_pm_review_disposition_template, ticket_text, rounds, None, reviewer_role=role)
                             for role in (None, *rf.REVIEW_ROLES, "developer")]
    record["disposition_at"] = [[o, call(rc.render_pm_review_disposition_template, ticket_text, rounds, o)]
                                for o in sorted({o for o, r, _t, _p in items if r in rf.REVIEW_ROLES}) + [99]]
    record["verify_at"] = [[o, call(rs.pm_review_verify_template, ticket_text, rounds, round_ordinal=o)]
                           for o in sorted({o for o, r, _t, _p in items if r == "developer"}) + [99]]
    record["next_id"] = [call(rs.next_review_finding_id, ticket_text, role, rounds) for role in rf.REVIEW_ROLES]
    record["finding_ids"] = [call(rs.collect_review_finding_ids, ticket_text, role) for role in rf.REVIEW_ROLES]
    record["review_forms"] = [call(round_form.render_ticket_growth_section_form, role, ticket_text,
                                   previous_round=round_rules.previous_round_of_role(rounds, role), rounds=rounds)
                              for role in rf.REVIEW_ROLES]
    record["latest"] = [call(lambda role=role: getattr(round_rules.latest_round_of_role(rounds, role), "ordinal", None))
                        for role in ("developer", "code-reviewer", "additional-reviewer", "architect")]
    record["developer_form"] = call(round_form.render_ticket_growth_section_form, "developer", ticket_text, rounds=rounds,
                                    regression_command="make check")
    evidence_text = ticket_text if ticket_text.startswith("---\n") else EVIDENCE_FRONTMATTER + ticket_text
    record["developer_form_evidence"] = call(round_form.render_ticket_growth_section_form, "developer", evidence_text,
                                             rounds=make_rounds(list(items) + [ARCHITECT_EVIDENCE]))
    record["uncollected_warning"] = call(round_form._warn_uncollected_developer_round, rounds)
    record["resolution"] = call(rs.review_resolution_input_problem, ticket_text, rounds)
    record["pm_verified_resolution"] = [call(rs.pm_verified_resolution_input_problem, ticket_text, rounds, reviewer_role=role,
                                             surface_floor=floor) for role, floor in CELLS]
    record["collect_problems"] = [
        [item.ordinal, item.role, call(rc.review_collect_problem, item.text, ticket_text=ticket_text,
                                       rounds=[r for r in rounds if r is not item], reviewer_role=item.role)]
        for item in sorted(rounds, key=lambda r: (r.ordinal, r.role)) if item.role in rf.REVIEW_ROLES and not item.pending]
    try:
        template = rs.pm_review_verify_template(ticket_text, rounds)
        accepted = rs.parse_pm_review_accepted(ticket_text, rounds)
    except rf.PMReviewError:
        template = accepted = None
    if template is not None:
        latest_rows = {fid: entry[1] for fid, entry in rs._pm_review_latest_verify_rows(rounds).items()}
        record["pm_owned_required"] = call(rf._pm_review_pm_owned_contract_ids, accepted, latest_rows, require_marked=True)
        confirmations = mc_rows(template)
        section = rc.render_pm_review_confirmation_section(confirmations)
        record["confirmation_section"] = section
        merged = call(rc._merge_pm_review_confirmation_section, ticket_text, section, rounds=rounds)
        record["merge"] = merged
        if "value" in merged and confirmations:
            record["merge_again"] = call(rc._merge_pm_review_confirmation_section, merged["value"][0], section, rounds=rounds)
    return record


ESCAPES = "따옴표 \" 역빗금 \\ 구분 \x1f 줄 \u2028 그림 \U0001F600"


def pm_owned_shape(scope, reason, expected="PM 확인 실값", evidence="rc=1", disposition_reason="수락"):
    """PM-owned 이중 연결 손 입력 — 리뷰 1(F-001), 판정(accepted, scope), developer 2(verify 행)."""
    finding = {"id": "F-001", "class": "implementation-defect", "severity": "must-fix", "authority": "설계 §경계", "evidence": evidence,
               "recommendation": "고친다", "fix_contract": {"location": "src/a.py:1", "failure": "틀린 거동", "design": "고친 설계",
               "test": "tests/test_a.py", "command": "python3 -m pytest tests/test_a.py -q", "expected": "1 passed"}, "design_change": False}
    review = "## 리뷰 (code-reviewer · 2026-01-02)\n\n## 판정\n판정: 반려\n\n```pm-review-v1\n" + dumps(
        {"version": 3, "findings": [finding], "confirmations": []}) + "\n```\n"
    disposition = "```pm-review-disposition-v1\n" + dumps({"version": 1, "reviewer_role": "code-reviewer", "reviewer_ordinal": 1,
        "dispositions": [{"id": "F-001", "decision": "accepted", "reason": disposition_reason, "scope": scope,
                          "prerequisite": ""}]}) + "\n```\n"
    verify = "## 구현 보충 (developer · 2026-01-02)\n\n```pm-review-verify-v1\n" + dumps({"version": 1, "verifications": [
        {"id": "F-001", "machine_verifiable": False, "command": "", "expected": expected, "before": "", "reason": reason}]}) + "\n```\n"
    return disposition, [(1, "code-reviewer", review, False), (2, "developer", verify, False)]


def machine_shape(expected, before):
    """기계 확인 행 손 입력(쓰기 escape) — 리뷰 1(F-001, 판정 전 행 하나 F-002 미판정), 판정(F-001 accepted), developer 2(기계 행)."""
    findings = [{"id": fid, "class": "implementation-defect", "severity": "must-fix", "authority": "설계", "evidence": ESCAPES,
                 "recommendation": ESCAPES, "fix_contract": {"location": "src/a.py:1", "failure": ESCAPES, "design": "d",
                 "test": "tests/test_a.py", "command": "python3 -m pytest tests/test_a.py -q", "expected": "1 passed"},
                 "design_change": False} for fid in ("F-001", "F-002")]
    review = "## 리뷰 (code-reviewer · 2026-01-02)\n\n## 판정\n판정: 반려\n\n```pm-review-v1\n" + dumps(
        {"version": 3, "findings": findings, "confirmations": []}) + "\n```\n"
    disposition = "```pm-review-disposition-v1\n" + dumps({"version": 1, "reviewer_role": "code-reviewer", "reviewer_ordinal": 1,
        "dispositions": [{"id": "F-001", "decision": "accepted", "reason": ESCAPES, "scope": ESCAPES, "prerequisite": ""}]}) + "\n```\n"
    verify = "## 구현 보충 (developer · 2026-01-02)\n\n```pm-review-verify-v1\n" + dumps({"version": 1, "verifications": [
        {"id": "F-001", "machine_verifiable": True, "command": "python3 -m pytest tests/test_a.py -q", "expected": expected,
         "before": before, "reason": ""}]}) + "\n```\n"
    return disposition, [(1, "code-reviewer", review, False), (2, "developer", verify, False)]


SHAPES = [pm_owned_shape("pm-owned: 문서 정리", "pm-owned"), pm_owned_shape("pm-owned: 문서 정리", "design-judgment"),
          pm_owned_shape("F-001 범위", "pm-owned"), pm_owned_shape("pm-owned: 문서", "pm-owned", expected=""),
          pm_owned_shape("pm-owned: " + ESCAPES, "pm-owned", expected=ESCAPES, evidence=ESCAPES, disposition_reason=ESCAPES),
          machine_shape(ESCAPES, ESCAPES), machine_shape("1 passed", "")]
SHAPES.append(("---\nid: T-0001\ntier: pm-direct\n---\n본문\n", []))
SHAPES.append(("---\nid: T-0001\n---\n", [(1, "code-reviewer", "x\n<!-- pm-review-refused role=code-reviewer -->\n", False)]))
SHAPES.append(("---\nid: T-0001\n---\n", [(1, "code-reviewer", "## 리뷰 (code-reviewer · 2026-01-02)\n\n## must-fix\n- F-001\n\n## 판정\n판정: 반려\n\n"
                                          "```pm-review-v1\n{\"version\":3,\"findings\":[1],\"confirmations\":[]}\n```\n", False)]))
SHAPES.append(("---\nid: T-0001\n---\n", [(1, "code-reviewer", "## 리뷰\n", True)]))
SHAPES.append(("---\nid: [깨짐\n---\n", []))
# 같은 역할·같은 순번 라운드 둘(직전 라운드 고르기는 Python `max` 처럼 먼저 나온 것)
SHAPES.append(("", [(1, "code-reviewer", pm_owned_shape("x", "x")[1][0][2], False),
                    (1, "code-reviewer", pm_owned_shape("x", "x")[1][0][2].replace("F-001", "F-002"), False)]))
corpus, seen_inputs = [], set()
recorded_states = [(a["ticket_text"], [tuple(x) for x in plain_rounds(a["rounds"])])
                   for a in rec_args("review_state", "parse_pm_review_accepted") + rec_args("review_state", "pm_review_verify_template")
                   + rec_args("review_state", "pm_verified_resolution_input_problem")
                   + rec_args("review_contract", "render_pm_review_disposition_template")]
for ticket_text, items in STATE + recorded_states + SHAPES:
    key = dumps([ticket_text, [list(i) for i in items]])
    if key in seen_inputs:
        continue
    seen_inputs.add(key)
    corpus.append((ticket_text, items))
def frontmatter_yaml_fails(ticket_text):
    """머리말이 YAML 로 읽히지 않는가 — PyYAML 오류 글과 예외 이름은 Rust YAML 과 다르다(두 판 대조 규칙의 YAML 오류 문구)."""
    if not ticket_text.startswith("---\n") or "\n---" not in ticket_text[3:]:
        return False
    try:
        yaml.safe_load(ticket_text[4:ticket_text.index("\n---", 3)])
    except yaml.YAMLError:
        return True
    return False


for ticket_text, items in corpus:
    if any(t.count("[") > 128 for _o, _r, t, _p in items):  # D8: JSON 깊이 초과의 오류 글은 두 판이 다르다
        py_only("state", rs.parse_pm_review_accepted, ticket_text, make_rounds(items))
        continue
    if frontmatter_yaml_fails(ticket_text):
        py_only("state", rs.review_resolution_input_problem, ticket_text, make_rounds(items))
        continue
    rows.append(("state", "state_record", [ticket_text, [list(i) for i in items]], state_record(ticket_text, items)))
case("state", "review_contract::render_pm_review_confirmation_section", [[]], rc.render_pm_review_confirmation_section, [])
for args in rec_args("review_contract", "render_pm_review_confirmation_section"):
    case("state", "review_contract::render_pm_review_confirmation_section", [args["rows"]], rc.render_pm_review_confirmation_section,
         [(src, dec(row)) for src, row in args["rows"]])
ESCAPE_ROWS = [[2, ["mc", "F-001", "resolved", "echo " + ESCAPES, ESCAPES, 2]], [3, ["mc", "F-002", "resolved", "pm-owned", ESCAPES, 3]]]
case("state", "review_contract::render_pm_review_confirmation_section", [ESCAPE_ROWS], rc.render_pm_review_confirmation_section,
     [(src, dec(row)) for src, row in ESCAPE_ROWS])
case("state", "round_form::render_round_form", ["developer", "본문 머리말 없음", "2026-01-02", None, [], None], round_form.render_round_form,
     "developer", "본문 머리말 없음", today="2026-01-02")


# ── merge 묶음: 기존 블록에 행 합치기·충돌·중복, 블록 검증, 해결 안내 글 ───
def mc_block(round_no, rows_):
    payload = {"version": 1, "round": round_no, "confirmations": [{"id": i, "status": s, "command": c, "observed": o} for i, s, c, o in rows_]}
    return f"```pm-review-confirmation-v1\n{json.dumps(payload, ensure_ascii=False, separators=(',', ':'))}\n```\n"


MERGE = [
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", "hi")]), mc_block(2, [("F-002", "resolved", "pm-owned", "PM 확인")])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", "hi")]), mc_block(2, [("F-001", "resolved", "echo hi", "hi")])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", "hi")]), mc_block(2, [("F-001", "resolved", "echo hi", "다름")])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", "hi")]), mc_block(2, [("F-003", "resolved", "echo x", "x")])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", "hi")]) + mc_block(2, [("F-009", "resolved", "echo hi", "hi")]), mc_block(3, [])),
    ("명세", mc_block(2, [])), ("명세", "글뿐\n"), ("명세", mc_block(2, []) + mc_block(2, [])),
    ("명세", "```pm-review-v1\n{}\n```\n"), ("명세", "```pm-review-confirmation-v1\n{\"version\":1,\"round\":0,\"confirmations\":[]}\n```\n"),
    ("명세", "```pm-review-confirmation-v1\n{\"version\":1,\"round\":true,\"confirmations\":[]}\n```\n"),
    ("명세", "```pm-review-confirmation-v1\n{\"version\":1,\"round\":2,\"confirmations\":{}}\n```\n"),
    ("명세", mc_block(2, [("F-001", "resolved", "echo", "x"), ("F-001", "resolved", "echo", "x")])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", ESCAPES)]), mc_block(2, [("F-002", "resolved", "pm-owned", ESCAPES)])),
    ("명세\n" + mc_block(2, [("F-001", "resolved", "echo hi", ESCAPES)]), mc_block(2, [("F-001", "resolved", "echo hi", ESCAPES)])),
]
for body, section in MERGE:
    case("merge", "review_contract::merge_pm_review_confirmation_section", [body, section, []], rc._merge_pm_review_confirmation_section,
         body, section, rounds=[])
for text in ("판정: 통과\n```pm-review-v1\n{\"version\":3,\"findings\":[],\"confirmations\":[]}\n```\n", "블록 없음",
             "<!-- pm-review-refused role=code-reviewer -->\n", "```pm-review-disposition-v1\n{}\n```\n```pm-review-v1\n{}\n```\n",
             "```pm-review-v1\n{\"version\":3,\"findings\":{},\"confirmations\":[]}\n```\n", "```pm-review-v1\n[]\n```\n"):
    for role in rf.REVIEW_ROLES:
        case("merge", "review_contract::validate_review_block", [text, role], rc.validate_review_block, text, reviewer_role=role)
        case("merge", "review_contract::review_collect_problem", [text, "", [], role], rc.review_collect_problem, text,
             ticket_text="", rounds=[], reviewer_role=role)
for code in ("unsealed", "malformed", "pending", "decision-required", "repeated-unresolved"):
    for channels in ((), (("code-reviewer", 3), ("additional-reviewer", 1))):
        case("merge", "review::pm_review_prescription", [code, "T-0001", [list(c) for c in channels]], rf._pm_review_prescription,
             code, "T-0001", channels=channels)

# ── ids 묶음: 둘러보기 손 검사(결정적 무작위) ─────────────────────────────
rng = random.Random(RANDOM_SEED)
pieces = ["F-", "X-", "F", "X", "-", "_", "0", "1", "7", "12", "001", "1234567", "a", "Z", "가", " ", "\n", ".", "(", "`", ":", "/",
          "\u3000", "AF-", "x_F-", "\u0661", "\uff11"]
for _ in range(RANDOM_TEXTS):
    text = "".join(rng.choice(pieces) for _ in range(rng.randrange(0, 10)))
    if any(unicodedata.category(c) == "Nd" and not c.isascii() for c in text):  # D2: ASCII 밖 숫자
        py_only("ids", rs.next_review_finding_id, text, "code-reviewer")
        continue
    case("ids", "review_state::next_review_finding_id", [text, "code-reviewer", []], rs.next_review_finding_id, text, "code-reviewer")
    case("ids", "review_state::collect_review_finding_ids", [text, "additional-reviewer"], rs.collect_review_finding_ids,
         text, "additional-reviewer")
for args in rec_args("review_state", "next_review_finding_id"):
    items = plain_rounds(args.get("rounds", []))
    case("ids", "review_state::next_review_finding_id", [args["ticket_text"], args["reviewer_role"], items], rs.next_review_finding_id,
         args["ticket_text"], args["reviewer_role"], make_rounds(items))
for args in rec_args("review_state", "collect_review_finding_ids"):
    case("ids", "review_state::collect_review_finding_ids", [args["ticket_text"], args["reviewer_role"]], rs.collect_review_finding_ids,
         args["ticket_text"], args["reviewer_role"])
case("ids", "review_state::next_review_finding_id", ["", "developer", []], rs.next_review_finding_id, "", "developer")
for role, ordinal in (("code-reviewer", 2), ("additional-reviewer", 1)):
    text = f"x\n{rc.pm_review_refused_line(role)}\nF-009 X-009\n"
    case("ids", "review_state::next_review_finding_id", ["F-001", role, [[ordinal, role, text, False]]], rs.next_review_finding_id,
         "F-001", role, make_rounds([(ordinal, role, text, False)]))

sys.settrace(None)


# ── 지나지 않은 줄 ───────────────────────────────────────────────────────

def docstring_lines(path, code):
    tree = ast.parse(path.read_text(encoding="utf-8"))
    for node in ast.walk(tree):
        if (isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == code.co_name
                and node.lineno <= code.co_firstlineno <= node.lineno + len(node.decorator_list) + 1):
            body = node.body
            if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant) and isinstance(body[0].value.value, str):
                return set(range(body[0].lineno, body[0].end_lineno + 1))
    return set()


def lines_with(func, needles):
    source_lines, first = inspect.getsourcelines(func)
    found = {first + i for i, text in enumerate(source_lines) if any(n in text for n in needles)}
    if not found:
        raise SystemExit(f"이름 붙여 뺄 줄을 찾지 못함: {func.__name__} {needles}")
    return found


def lines_after(func, conditions):
    """조건 줄 바로 다음 줄(그 조건의 돌려주기)."""
    source_lines, first = inspect.getsourcelines(func)
    found = {first + i + 1 for i, text in enumerate(source_lines) if any(c in text for c in conditions)}
    if len(found) != len(conditions):
        raise SystemExit(f"이름 붙여 뺄 줄을 찾지 못함: {func.__name__} {conditions}")
    return found


# 옮기지 않는 줄(설계 표 2-1 의 3번): 같은 회신을 validate_review_block 이 이미 통과시킨 뒤의 블록 수·꼴 재확인, 앞 갈래들이
# 모두 돌려보낸 뒤 남을 수 없는 갈래. 줄 글로 찾아 엔진이 바뀌면 실패한다.
NOT_PORTED = {
    "domain.review_contract:_review_id_collisions": lines_after(rc._review_id_collisions, ["len(blocks) != 1", "not isinstance(findings, list)"]),
    "domain.review_contract:_review_missing_confirmation_targets": lines_after(
        rc._review_missing_confirmation_targets, ["len(blocks) != 1", "not isinstance(confirmations, list)"]),
    "domain.review_state:review_resolution_input_problem": lines_with(
        rs.review_resolution_input_problem, ["except review_form.PMReviewError", "남은 리뷰 지적 판정 입력 손상"]),
}
# 옮기되 입력이 닿지 않는 줄(설계 7장): 앞 네 갈래가 수락 ID 를 모두 나눈 뒤라 닿지 않는다. 종결 판정의 안전 확인이라 지우지 않는다.
UNREACHED_PORTED = {
    "domain.review_state:pm_verified_resolution_input_problem": lines_with(
        rs.pm_verified_resolution_input_problem, ["return f\"terminal 확인 입력으로 분류되지 않은 finding"]),
}
missed = {}
for key, code in TARGETS:
    lines = ({line for line in code_lines(code) if (code.co_filename, line) not in SEEN} - docstring_lines(Path(code.co_filename), code)
             - NOT_PORTED.get(key, set()) - UNREACHED_PORTED.get(key, set()))
    if lines:
        missed[key] = sorted(lines)

# ── 긴 글 표와 쓰기 ──────────────────────────────────────────────────────
TEXTS = {}


def shrink(value):
    if isinstance(value, str) and len(value.encode("utf-8")) > LONG_TEXT_BYTES:
        return {"text": TEXTS.setdefault(value, len(TEXTS))}
    if isinstance(value, list):
        return [shrink(item) for item in value]
    if isinstance(value, dict):
        return {k: shrink(v) for k, v in value.items()}
    return value


rows = [(b, n, a, shrink(r) if b == "state" else r) for b, n, a, r in rows]
rows = [("text", "글", [i], t) for t, i in sorted(TEXTS.items(), key=lambda kv: kv[1])] + rows
counts = {}
for bundle, _n, _a, _r in rows:
    counts[bundle] = counts.get(bundle, 0) + 1
unknown = sorted(set(counts) - set(BUNDLES))
empty = [bundle for bundle in BUNDLES if not counts.get(bundle)]
if unknown or empty:
    raise SystemExit(f"모르는 묶음 {unknown}, 0줄 묶음 {empty}")
for leak in [sys.executable, *machine_paths()]:
    if any(leak in dumps(a) or leak in dumps(r) for _b, _n, a, r in rows):
        raise SystemExit(f"자료에 이 기계의 경로가 남았다: {leak!r}")
if any(EMAIL_RE.search(dumps(a)) or EMAIL_RE.search(dumps(r)) for _b, _n, a, r in rows):
    raise SystemExit("자료에 전자우편 주소 꼴이 남았다")
out_lines = [f"{b}\t{n}\t{dumps(a).encode().hex()}\t{dumps(r).encode().hex()}" for b, n, a, r in rows]
arguments.out.write_text("\n".join(out_lines) + "\n", encoding="utf-8", newline="\n")
print("묶음별 줄:", {bundle: counts[bundle] for bundle in BUNDLES}, "합", len(rows), "바이트", arguments.out.stat().st_size)
print("다른 동작으로 뺀 입력:", python_only, "합", sum(python_only.values()))
print("대상 함수", len(TARGETS), "지나지 않은 줄 합계", sum(len(v) for v in missed.values()))
for key, lines in missed.items():
    print("  ", key, lines)
if missed:
    raise SystemExit(1)

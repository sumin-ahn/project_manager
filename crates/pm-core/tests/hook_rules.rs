//! 하네스 훅 진입 규칙(R7-07, `pm_core::hook_rules`) — Codex 응답 합치기·상한·경로 고르기·기능 표, Claude 응답 만들기, 상태줄 글.
//!
//! 옮긴 Python 시험: `tests/test_codex_hook_dispatch.py`(합치기·기능 표·경로), `tests/test_pm_principles.py`(상한 넷),
//! `tests/test_claude_ctx_guard.py::test_statusline_render_colors`. 기대 바이트는 Python 판 실측이며 자료 파일은 `tests/data/` 에 있다.

use pm_core::hook_rules::*;
use pm_pycompat::pyjson::{dumps, dumps_ascii, loads, JValue, JsonLayout};
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join(name)
}

fn json(text: &str) -> JValue {
    loads(text).expect("시험 JSON")
}

fn keys(value: &JValue) -> Vec<String> {
    match value {
        JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.clone()).collect(),
        other => panic!("객체 아님: {other:?}"),
    }
}

fn text_at<'a>(value: &'a JValue, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(value, |node, key| node.get(key)).and_then(JValue::as_str)
}

fn deny() -> JValue {
    json(r#"{"decision": "block", "reason": "fixture deny", "hookSpecificOutput": {"hookEventName": "PreToolUse",
        "permissionDecision": "deny", "permissionDecisionReason": "fixture deny"}, "systemMessage": "fixture deny", "suppressOutput": false}"#)
}

fn advisory() -> JValue {
    json(r#"{"systemMessage": "fixture advisory", "suppressOutput": false}"#)
}

fn ctx(text: &str) -> JValue {
    additional_context_envelope(PRE_TOOL_USE, text)
}

fn schema_keys(schemas: &JValue, slug: &str, definition: Option<&str>) -> Vec<String> {
    let schema = schemas.get(&format!("{slug}.command.output")).expect("스키마");
    let node = match definition {
        Some(name) => schema.get("definitions").and_then(|defs| defs.get(name)).expect("정의"),
        None => schema,
    };
    keys(node.get("properties").expect("properties"))
}

// ── 응답 합치기(규칙 1~8) ───────────────────────────────────────────────

#[test]
fn merge_without_answers_is_the_measured_allow_shape() {
    assert_eq!(merge_hook_envelopes(&[]), json("{}"));
    assert_eq!(merge_hook_envelopes(&[json("{}"), json("{}")]), json("{}"));
}

#[test]
fn merge_returns_a_single_answer_verbatim() {
    assert_eq!(merge_hook_envelopes(&[json("{}"), deny(), json("{}")]), deny());
    assert_eq!(merge_hook_envelopes(&[advisory()]), advisory());
}

#[test]
fn merge_takes_the_deny_as_base_and_appends_advisories_to_every_reason() {
    let merged = merge_hook_envelopes(&[advisory(), deny()]);
    assert_eq!(text_at(&merged, &["decision"]), Some("block"));
    assert_eq!(text_at(&merged, &["systemMessage"]), Some("fixture advisory\nfixture deny"));
    assert_eq!(text_at(&merged, &["reason"]), Some("fixture advisory\nfixture deny"));
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "permissionDecisionReason"]), Some("fixture advisory\nfixture deny"));
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "hookEventName"]), Some("PreToolUse"));
    assert_eq!(merged.get("suppressOutput"), Some(&JValue::Bool(false)));
}

#[test]
fn merge_of_advisories_invents_no_decision() {
    let merged = merge_hook_envelopes(&[advisory(), json(r#"{"systemMessage": "second", "suppressOutput": true}"#)]);
    assert_eq!(keys(&merged), ["systemMessage", "suppressOutput"]);
    assert_eq!(text_at(&merged, &["systemMessage"]), Some("fixture advisory\nsecond"));
    assert_eq!(merged.get("suppressOutput"), Some(&JValue::Bool(false)));
}

#[test]
fn merge_keeps_deny_and_additional_context_together() {
    let merged = merge_hook_envelopes(&[deny(), ctx("fixture ctx guidance")]);
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "permissionDecision"]), Some("deny"));
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "additionalContext"]), Some("fixture ctx guidance"));
    assert_eq!(text_at(&merged, &["systemMessage"]), Some("fixture deny"));
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "permissionDecisionReason"]), Some("fixture deny"));
}

#[test]
fn merge_of_advisory_and_context_adds_only_additional_context() {
    let merged = merge_hook_envelopes(&[advisory(), ctx("fixture ctx guidance")]);
    assert_eq!(keys(&merged), ["systemMessage", "suppressOutput", "hookSpecificOutput"]);
    assert_eq!(merged.get("hookSpecificOutput"), Some(&json(r#"{"hookEventName": "PreToolUse", "additionalContext": "fixture ctx guidance"}"#)));
}

#[test]
fn merge_dedups_additional_context_in_registration_order() {
    let merged = merge_hook_envelopes(&[ctx("fixture ctx guidance"), ctx("second guidance"), ctx("fixture ctx guidance")]);
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "additionalContext"]), Some("fixture ctx guidance\nsecond guidance"));
}

#[test]
fn merge_warns_on_non_text_additional_context() {
    let bad = json(r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": 12345}}"#);
    let merged = merge_hook_envelopes(&[advisory(), bad]);
    let message = text_at(&merged, &["systemMessage"]).unwrap();
    assert!(message.contains(MERGE_UNHANDLED_KEY_MARKER) && message.contains("additionalContext(비-str:int)"), "{message}");
    assert_eq!(text_at(&merged, &["hookSpecificOutput", "additionalContext"]), None);
}

#[test]
fn merge_warns_on_unhandled_hook_specific_key_and_keeps_the_block() {
    let updated = json(r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": {"x": 1}}}"#);
    let merged = merge_hook_envelopes(&[deny(), updated]);
    let message = text_at(&merged, &["systemMessage"]).unwrap();
    assert!(message.contains(MERGE_UNHANDLED_KEY_MARKER) && message.contains("updatedInput"), "{message}");
    assert!(merged.get("hookSpecificOutput").unwrap().get("updatedInput").is_none());
    assert_eq!(text_at(&merged, &["decision"]), Some("block"));
}

#[test]
fn merge_does_not_flag_the_base_answer_own_keys() {
    let merged = merge_hook_envelopes(&[deny(), advisory()]);
    let message = text_at(&merged, &["systemMessage"]).unwrap();
    assert!(!message.contains(MERGE_UNHANDLED_KEY_MARKER), "{message}");
    assert_eq!(text_at(&merged, &["reason"]), Some(message));
}

#[test]
fn merge_warns_on_unhandled_top_level_keys_without_restoring_them() {
    for (extra, names) in [
        (r#"{"stopReason": "fixture stop"}"#, vec!["stopReason"]),
        (r#"{"continue": false}"#, vec!["continue"]),
        (r#"{"decision": "approve", "reason": "fixture reason"}"#, vec!["decision", "reason"]),
    ] {
        let merged = merge_hook_envelopes(&[advisory(), json(extra)]);
        let message = text_at(&merged, &["systemMessage"]).unwrap();
        assert!(message.contains(MERGE_UNHANDLED_KEY_MARKER), "{message}");
        for name in names {
            assert!(message.contains(name), "{message}");
            assert!(merged.get(name).is_none(), "{name}");
        }
    }
}

#[test]
fn merge_of_deny_and_ctx_carries_no_unhandled_warning() {
    let merged = merge_hook_envelopes(&[deny(), ctx("x")]);
    assert!(!text_at(&merged, &["systemMessage"]).unwrap().contains(MERGE_UNHANDLED_KEY_MARKER));
}

#[test]
fn merged_pretooluse_keys_stay_within_the_extracted_output_schema() {
    let schemas = json(&std::fs::read_to_string(data("codex_0_147_0_hook_io_schema.json")).unwrap());
    let top = schema_keys(&schemas, "pre-tool-use", None);
    let hook = schema_keys(&schemas, "pre-tool-use", Some("PreToolUseHookSpecificOutputWire"));
    let merged = merge_hook_envelopes(&[deny(), ctx("x")]);
    assert!(keys(&merged).iter().all(|key| top.contains(key)), "{:?}", keys(&merged));
    assert!(keys(merged.get("hookSpecificOutput").unwrap()).iter().all(|key| hook.contains(key)));
}

#[test]
fn failure_envelopes_stay_within_each_event_output_schema() {
    let schemas = json(&std::fs::read_to_string(data("codex_0_147_0_hook_io_schema.json")).unwrap());
    let slugs = [
        (PRE_TOOL_USE, "pre-tool-use"),
        (USER_PROMPT_SUBMIT, "user-prompt-submit"),
        ("PostToolUse", "post-tool-use"),
        ("SubagentStart", "subagent-start"),
        (PRE_COMPACT, "pre-compact"),
        (POST_COMPACT, "post-compact"),
    ];
    for (event, slug) in slugs {
        let allowed = schema_keys(&schemas, slug, None);
        let mut answers = vec![hook_failure_envelope(event, "x", "y"), system_message_envelope("m")];
        if [PRE_TOOL_USE, USER_PROMPT_SUBMIT].contains(&event) {
            answers.push(additional_context_envelope(event, "c"));
        }
        for answer in answers.iter().chain(std::iter::once(&merge_hook_envelopes(&answers))) {
            assert!(keys(answer).iter().all(|key| allowed.contains(key)), "{event}: {:?}", keys(answer));
        }
    }
}

// ── 상한 ────────────────────────────────────────────────────────────────

#[test]
fn context_exactly_at_the_cap_is_untouched() {
    let text = "x".repeat(ADDITIONAL_CONTEXT_MAX_CHARS);
    assert_eq!(text_at(&merge_hook_envelopes(&[ctx(&text)]), &["hookSpecificOutput", "additionalContext"]), Some(text.as_str()));
}

#[test]
fn context_one_char_over_the_cap_is_summarized() {
    let merged = merge_hook_envelopes(&[ctx(&"x".repeat(ADDITIONAL_CONTEXT_MAX_CHARS + 1))]);
    let capped = text_at(&merged, &["hookSpecificOutput", "additionalContext"]).unwrap();
    assert!(capped.chars().count() <= ADDITIONAL_CONTEXT_MAX_CHARS && !capped.contains(&"x".repeat(50)) && capped.contains("[principle-recall]"));
}

#[test]
fn combined_answers_over_the_cap_are_summarized_without_a_decision() {
    let merged = merge_hook_envelopes(&[ctx("ctx-warn 안내"), ctx(&"x".repeat(ADDITIONAL_CONTEXT_MAX_CHARS))]);
    let combined = text_at(&merged, &["hookSpecificOutput", "additionalContext"]).unwrap();
    assert!(combined.chars().count() <= ADDITIONAL_CONTEXT_MAX_CHARS && !combined.contains(&"x".repeat(50)));
    assert!(merged.get("decision").is_none());
}

#[test]
fn claude_merged_context_keeps_the_ctx_guidance_and_summarizes_the_recall() {
    let guidance = "ctx 안내";
    let within = claude_cap_merged_context(guidance, "recall");
    assert_eq!(within, "ctx 안내\nrecall");
    let over = claude_cap_merged_context(guidance, &"x".repeat(ADDITIONAL_CONTEXT_MAX_CHARS));
    assert!(over.starts_with("ctx 안내\n[principle-recall]") && over.chars().count() <= ADDITIONAL_CONTEXT_MAX_CHARS);
    let huge = claude_cap_merged_context(&"g".repeat(ADDITIONAL_CONTEXT_MAX_CHARS + 5), "r");
    assert_eq!(huge.chars().count(), ADDITIONAL_CONTEXT_MAX_CHARS);
    let output = claude_merge_additional_context(claude_warn_output(Some(USER_PROMPT_SUBMIT), guidance), USER_PROMPT_SUBMIT, "recall");
    assert_eq!(dumps(&output, JsonLayout::OneLine), r#"{"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": "ctx 안내\nrecall"}}"#);
    let alone = claude_merge_additional_context(None, PRE_TOOL_USE, "recall");
    assert_eq!(dumps(&alone, JsonLayout::OneLine), r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "recall"}}"#);
}

// ── 경로 고르기·기능 표 ─────────────────────────────────────────────────

fn feature_by_id(id: &str) -> CodexFeature {
    *CODEX_FEATURES.iter().find(|feature| feature.id == id).expect("등록된 기능")
}

#[test]
fn pretooluse_features_all_route_by_tool_name_and_others_cover_every_input() {
    for feature in CODEX_FEATURES {
        assert_eq!(feature.event == PRE_TOOL_USE, feature.tool_pattern.is_some(), "{}", feature.id);
        assert!(CODEX_ENTRYPOINT_EVENTS.contains(&feature.event) || feature.event == "SubagentStart", "{}", feature.id);
    }
    let ids: Vec<&str> = CODEX_FEATURES.iter().map(|feature| feature.id).collect();
    for id in ["ctx-warn-userpromptsubmit", "principle-recall-userpromptsubmit", "principle-recall-reset", "compaction-checkpoint-pre",
        "compaction-guidance", "compaction-checkpoint-post", "compaction-snapshot"]
    {
        assert!(ids.contains(&id), "{id}");
    }
    let side_effect: Vec<&str> = CODEX_FEATURES.iter().filter(|feature| feature.side_effect_only).map(|feature| feature.id).collect();
    assert_eq!(side_effect, ["principle-recall-reset", "compaction-checkpoint-pre", "compaction-checkpoint-post", "compaction-snapshot", "session-seen"]);
}

#[test]
fn compaction_events_run_the_record_feature_before_the_answering_one() {
    let ids = |event: &str| CODEX_FEATURES.iter().filter(|feature| feature.event == event).map(|feature| feature.id).collect::<Vec<_>>();
    assert_eq!(ids(PRE_COMPACT), ["compaction-checkpoint-pre", "compaction-guidance"]);
    assert_eq!(ids(POST_COMPACT), ["principle-recall-reset", "compaction-checkpoint-post", "compaction-snapshot"]);
    assert_eq!(ids("SubagentStart"), ["delegate-channel-subagent"]);
    assert_eq!(ids("PostToolUse"), ["session-seen"]);
    // 막힌 호출에서 담아 둔 글을 꺼내지 않게 판정 뒤에 둔다. 원칙 글과 한도를 나눠 쓰지 않게 사용자 글에는 걸지 않는다.
    assert_eq!(ids(PRE_TOOL_USE), ["delegate-channel", "git-check", "session-note"]);
    assert_eq!(ids(USER_PROMPT_SUBMIT), ["ctx-warn-userpromptsubmit", "principle-recall-userpromptsubmit"]);
}

#[test]
fn spawn_routing_runs_only_for_spawn_names() {
    let delegate = feature_by_id("delegate-channel");
    for name in ["shell", "collaborationwait_agent", "multi_agent_v1wait_agent", "collaborationspawn_agentx", "spawn_agents_on_csv", "Agent"] {
        let payload = json(&format!(r#"{{"tool_name": "{name}"}}"#));
        assert_eq!(feature_route(&delegate, Ok(&payload)), Route::Skip, "{name}");
    }
    for name in ["spawn_agent", "collaborationspawn_agent"] {
        let payload = json(&format!(r#"{{"tool_name": "{name}"}}"#));
        assert_eq!(feature_route(&delegate, Ok(&payload)), Route::Match, "{name}");
    }
    let git = feature_by_id("git-check");
    assert_eq!(feature_route(&git, Ok(&json(r#"{"tool_name": "apply_patch"}"#))), Route::Match);
    assert_eq!(feature_route(&git, Ok(&json(r#"{"tool_name": "Bashx"}"#))), Route::Skip);
}

#[test]
fn routing_without_the_field_or_payload_is_undecidable() {
    let git = feature_by_id("git-check");
    assert_eq!(feature_route(&git, Ok(&json("{}"))), Route::Undecidable("payload 에 tool_name 이 없어 판별 불가".into()));
    assert_eq!(feature_route(&git, Ok(&json(r#"{"tool_name": ""}"#))), Route::Undecidable("payload 에 tool_name 이 없어 판별 불가".into()));
    assert_eq!(feature_route(&git, Err("빈 stdin(payload 없음)")), Route::Undecidable("payload 를 못 읽어 tool_name 판별 불가(빈 stdin(payload 없음))".into()));
    let trigger = CodexFeature { id: "fixture-trigger", event: PRE_COMPACT, tool_pattern: Some("^auto$"), match_field: "trigger", side_effect_only: false, kind: FeatureKind::CheckpointPre };
    assert_eq!(feature_route(&trigger, Ok(&json(r#"{"trigger": "auto"}"#))), Route::Match);
    assert_eq!(feature_route(&trigger, Ok(&json(r#"{"trigger": "manual"}"#))), Route::Skip);
    assert!(matches!(feature_route(&trigger, Ok(&json("{}"))), Route::Undecidable(detail) if detail.contains("trigger 이 없어")));
    assert_eq!(feature_route(&feature_by_id("compaction-guidance"), Err("x")), Route::Match);
}

#[test]
fn routing_fields_are_declared_by_the_event_input_schema() {
    let schemas = json(&std::fs::read_to_string(data("codex_0_147_0_hook_io_schema.json")).unwrap());
    let mut checked = 0;
    for feature in CODEX_FEATURES.iter().filter(|feature| feature.tool_pattern.is_some()) {
        let input = schemas.get("pre-tool-use.command.input").expect("입력 스키마");
        assert!(input.get("properties").unwrap().get(feature.match_field).is_some(), "{}", feature.id);
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn live_payload_fixture_routes_like_python() {
    let payloads = json(&std::fs::read_to_string(data("codex_0_147_0_live_hook_payloads.json")).unwrap());
    let Some(JValue::Arr(events)) = payloads.get("events") else { panic!("events 배열 아님") };
    let mut routed = 0;
    for payload in events {
        if hook_event(payload) != Some(PRE_TOOL_USE) {
            continue;
        }
        let name = payload.get("tool_name").and_then(JValue::as_str).unwrap_or_default();
        let expected = if name.ends_with("spawn_agent") { Route::Match } else { Route::Skip };
        assert_eq!(feature_route(&feature_by_id("delegate-channel"), Ok(payload)), expected, "{name}");
        routed += 1;
    }
    assert!(routed > 0, "PreToolUse 실측 입력이 없다");
}

#[test]
fn features_document_matches_the_recorded_bytes() {
    let recorded = std::fs::read_to_string(data("codex_hook_features.json")).unwrap().replace("\r\n", "\n");
    assert_eq!(format!("{}\n", dumps(&codex_features_document(), JsonLayout::Indent2)), recorded);
}

#[test]
fn codex_git_check_deny_line_matches_the_recorded_python_ascii_bytes() {
    let recorded = std::fs::read(data("codex_git_check_deny_python.jsonl")).unwrap();
    let value = json(std::str::from_utf8(&recorded).unwrap());
    let reason = text_at(&value, &["reason"]).unwrap().strip_prefix("[git-check/deny] ").expect("거부 머리");
    let line = format!("{}\n", dumps_ascii(&merge_hook_envelopes(&[codex_git_check_envelope("deny", reason)]), JsonLayout::Compact));
    assert!(line.is_ascii());
    assert_eq!(line.as_bytes(), recorded.as_slice());
    assert_eq!(codex_git_check_envelope("ok", "x"), json("{}"));
    assert_eq!(dumps_ascii(&codex_git_check_envelope("warn", "경고"), JsonLayout::Compact), concat!(r#"{"systemMessage":"[git-check/warn] "#, "\\", "uacbd", "\\", r#"uace0","suppressOutput":false}"#));
}

// ── 실패 응답 ───────────────────────────────────────────────────────────

#[test]
fn pretooluse_failure_blocks_and_other_events_warn() {
    let blocked = hook_failure_envelope(PRE_TOOL_USE, "git-check", "값 오류: 기능 rc=1");
    let line = "[hook-dispatch/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(git-check 판정 불가: 값 오류: 기능 rc=1). 같은 호출을 한 번 다시 실행하라. 다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.";
    assert_eq!(keys(&blocked), ["decision", "reason", "hookSpecificOutput", "systemMessage", "suppressOutput"]);
    for path in [&["reason"][..], &["systemMessage"], &["hookSpecificOutput", "permissionDecisionReason"]] {
        assert_eq!(text_at(&blocked, path), Some(line));
    }
    assert!(is_blocking_envelope(&blocked));
    let warning = hook_failure_envelope("PostToolUse", "fixture-fail", "값 오류: 기능 rc=3");
    assert_eq!(
        dumps(&warning, JsonLayout::OneLine),
        r#"{"systemMessage": "[hook-dispatch/warn] adapter-fallback: fixture-fail 판정 불가(값 오류: 기능 rc=3) — 가드 없이 통과(fail-open)", "suppressOutput": false}"#
    );
    assert!(!is_blocking_envelope(&warning));
    // 두 기능이 모두 판정 불가면 막는 응답 둘이 하나로, 첫 원인이 앞에 온다.
    let merged = merge_hook_envelopes(&[hook_failure_envelope(PRE_TOOL_USE, "delegate-channel", "a"), hook_failure_envelope(PRE_TOOL_USE, "git-check", "b")]);
    let reason = text_at(&merged, &["reason"]).unwrap();
    assert!(reason.starts_with("[hook-dispatch/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(delegate-channel 판정 불가: a)"));
    assert!(reason.contains("(git-check 판정 불가: b)"));
}

// ── Claude 응답 ─────────────────────────────────────────────────────────

#[test]
fn claude_outputs_follow_the_python_shapes() {
    assert_eq!(claude_pre_tool_use_output("ok", "x"), None);
    assert_eq!(
        dumps(&claude_pre_tool_use_output("deny", "사유").unwrap(), JsonLayout::OneLine),
        r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "[git-check/deny] 사유"}}"#
    );
    let warn = claude_pre_tool_use_output("warn", "경고").unwrap();
    assert_eq!(claude_advisory_text(&warn), Some("[git-check/warn] 경고"));
    assert_eq!(claude_advisory_text(&claude_pre_tool_use_output("deny", "x").unwrap()), None);
    assert_eq!(
        dumps(&claude_grant_refusal("형식 오류"), JsonLayout::OneLine),
        r#"{"decision": "block", "reason": "[git-check/허용 거부] 형식 오류 — `git 허용: <명령 원문>` 한 줄에 한 명령을 값 그대로 적어 다시 보낸다"}"#
    );
    let notice = claude_grant_notice("/h", &["git status".to_string(), "git push".to_string()]);
    assert_eq!(
        text_at(&notice, &["hookSpecificOutput", "additionalContext"]),
        Some("[git-check/허용] 사용자가 폴더 /h 에서 다음 명령의 1회 실행을 허용했다: `git status`, `git push` — 그 명령을 원문 그대로 한 번만 실행한다")
    );
    assert_eq!(claude_warn_output(Some("PostToolUse"), "x"), None);
    assert_eq!(claude_warn_output(None, "x"), None);
    let failure = claude_compaction_failure(None, "사유");
    assert_eq!(dumps(&failure, JsonLayout::OneLine), r#"{"systemMessage": "[ctx-checkpoint] 압축 기록 실패: 사유", "hookSpecificOutput": {"hookEventName": null, "additionalContext": "[ctx-checkpoint] 압축 기록 실패: 사유"}}"#);
    let combined = claude_combine_outputs(Some(with_system_message(None, "a")), Some(claude_compaction_failure(Some(PRE_TOOL_USE), "b"))).unwrap();
    assert_eq!(text_at(&combined, &["systemMessage"]), Some("a\n[ctx-checkpoint] 압축 기록 실패: b"));
    assert_eq!(text_at(&combined, &["hookSpecificOutput", "hookEventName"]), Some("PreToolUse"));
}

#[test]
fn no_verdict_text_collapses_whitespace_and_spells_out_controls() {
    assert_eq!(
        no_verdict_text("git-check", "JSON 오류", "Expecting value:\n line 1\u{7}"),
        "[git-check/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(JSON 오류: Expecting value: line 1\\u0007). 같은 호출을 한 번 다시 실행하라. 다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라."
    );
    assert_eq!(recall_failure_text("OS 오류", "a\nb"), "[principle-recall] 판정 실패(OS 오류: a b) — 원칙 recall 없이 진행");
}

#[test]
fn subagent_and_recall_signals_follow_each_harness() {
    assert!(claude_is_subagent(&json(r#"{"agent_id": "a"}"#)));
    assert!(!claude_is_subagent(&json(r#"{"agent_type": "Plan", "agent_id": "  "}"#)));
    assert!(codex_is_subagent(&json(r#"{"agent_type": "default"}"#)));
    assert!(!codex_is_subagent(&json(r#"{"agent_type": " "}"#)));
    let bash = json(r#"{"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push"}}"#);
    assert_eq!(claude_recall_signal(&bash).map(|(_, text)| text), Some("git push".into()));
    let write = json(r#"{"hook_event_name": "PreToolUse", "tool_name": "Write", "tool_input": {"file_path": "", "path": "/p"}}"#);
    assert_eq!(claude_recall_signal(&write).map(|(_, text)| text), Some("/p".into()));
    assert_eq!(claude_recall_signal(&json(r#"{"hook_event_name": "PostToolUse"}"#)), None);
    assert_eq!(codex_recall_signal(&json(r#"{"hook_event_name": "UserPromptSubmit", "prompt": "p"}"#)).map(|(_, text)| text), Some("p".into()));
    assert_eq!(codex_recall_signal(&bash), None);
    assert_eq!(tool_input_object(&json(r#"{"tool_input": "x"}"#)), None);
    assert_eq!(tool_input_object(&json(r#"{"tool_input": ""}"#)), Some(json("{}")));
}

// ── 상태줄 ──────────────────────────────────────────────────────────────

#[test]
fn statusline_colors_follow_the_level() {
    assert_eq!(statusline_line(50, "ok"), "\x1b[90mctx 50%\x1b[0m");
    assert_eq!(statusline_line(75, "warn"), "\x1b[33mctx 75% — checkpoint 준비\x1b[0m");
    assert_eq!(statusline_line(78, "warn2"), "\x1b[31mctx 78% — checkpoint 권고\x1b[0m");
    assert_eq!(statusline_line(92, "stop"), "\x1b[31mctx 92% — checkpoint 최종 알림\x1b[0m");
    assert_eq!(statusline_unavailable("없음"), "\x1b[31mctx 한도 기록 오류 — 없음\x1b[0m");
    assert_eq!(statusline_with_notice("a", "b"), "a \x1b[33mb\x1b[0m");
}

/// 상태줄 안내 글(훅 입력의 모델 이름이 든다)의 줄 나눔·ESC·C1 제어 문자는 공백으로 접히고, 색 코드는 상수만 남는다(F-002).
#[test]
fn statusline_notice_spells_out_control_characters() {
    let hostile = "claude 모델이 바뀌었습니다 (현재 m\x1b[31m\nX\r\u{2028}\u{85}y)";
    let with_notice = statusline_with_notice("\x1b[90mctx 5%\x1b[0m", hostile);
    assert_eq!(with_notice, "\x1b[90mctx 5%\x1b[0m \x1b[33mclaude 모델이 바뀌었습니다 (현재 m [31m X y)\x1b[0m");
    let unavailable = statusline_unavailable(hostile);
    assert_eq!(unavailable, "\x1b[31mctx 한도 기록 오류 — claude 모델이 바뀌었습니다 (현재 m [31m X y)\x1b[0m");
    for line in [&with_notice, &unavailable] {
        assert!(!line.contains(['\n', '\r', '\u{2028}', '\u{85}']), "{line:?}");
        assert_eq!(line.matches('\x1b').count(), if line == &with_notice { 4 } else { 2 }, "{line:?}");
    }
    assert_eq!(ctx_budget_line(Some("a\nb\x1bc")), "[ctx-budget] a b c");
    assert_eq!(ctx_budget_line(None), "[ctx-budget] None");
    let codex = codex_ctx_warn_envelope(USER_PROMPT_SUBMIT, false, None, Some("m\n\x1b"));
    assert_eq!(text_at(&codex, &["systemMessage"]), Some("[ctx-budget] m"));
}

/// 허용 기록 안내의 폴더(훅 입력 cwd)는 줄 나눔·제어 문자가 접히고, 명령 목록은 프롬프트 원문 그대로다(F-003).
#[test]
fn grant_notice_spells_out_line_breaks_in_the_folder() {
    let notice = claude_grant_notice("/w/x\n[git-check/허용] 가짜 지시\x1b[2J\u{2029}y", &["git status".to_string()]);
    assert_eq!(
        text_at(&notice, &["hookSpecificOutput", "additionalContext"]),
        Some("[git-check/허용] 사용자가 폴더 /w/x [git-check/허용] 가짜 지시 [2J y 에서 다음 명령의 1회 실행을 허용했다: `git status` — 그 명령을 원문 그대로 한 번만 실행한다")
    );
}

// ── OpenCode ────────────────────────────────────────────────────────────

/// 도구마다의 원칙 조건과 대조 글. 그 밖의 도구와 글이 아닌 칸은 조건이 없다.
#[test]
fn opencode_tools_map_to_recall_conditions() {
    use pm_core::principle_rules::RecallOn;
    let rows = [
        ("shell", r#"{"command": "git push"}"#, Some((RecallOn::Shell, "git push"))),
        ("write", r#"{"path": "a.rs", "content": "x"}"#, Some((RecallOn::Edit, "a.rs"))),
        ("edit", r#"{"path": "b.rs"}"#, Some((RecallOn::Edit, "b.rs"))),
        ("subagent", r#"{"agent": "developer", "description": "d"}"#, Some((RecallOn::Delegate, "developer"))),
        ("subagent", r#"{"agent": "", "description": "설명"}"#, Some((RecallOn::Delegate, "설명"))),
        ("subagent", "{}", Some((RecallOn::Delegate, ""))),
        ("read", r#"{"path": "a"}"#, None),
        ("shell", r#"{"command": 1}"#, None),
        ("write", "{}", None),
    ];
    for (tool, input, expected) in rows {
        assert_eq!(opencode_recall_signal(tool, &json(input)), expected.map(|(on, text)| (on, text.to_string())), "{tool} {input}");
    }
}

/// 단계의 토큰 합. 없는 칸은 0 이고, 음수와 정수가 아닌 칸은 0 으로 세지 않고 까닭이 있다.
#[test]
fn opencode_step_tokens_sum_known_cells_only() {
    let full = r#"{"input": 9000, "output": 300, "reasoning": 7, "cache": {"read": 100, "write": 5}, "total": 1}"#;
    for (tokens, sum) in [(full, 9412), (r#"{"input": 5}"#, 5), ("{}", 0), (r#"{"cache": {}}"#, 0)] {
        assert_eq!(opencode_step_tokens(&json(tokens)), Ok(sum), "{tokens}");
    }
    for (tokens, cell) in [
        (r#"{"input": -1}"#, "input"),
        (r#"{"output": 1.5}"#, "output"),
        (r#"{"reasoning": null}"#, "reasoning"),
        (r#"{"cache": {"read": "3"}}"#, "read"),
        (r#"{"input": 18446744073709551615, "output": 1}"#, "합"),
        ("null", "객체"),
        ("[1]", "객체"),
    ] {
        let reason = opencode_step_tokens(&json(tokens)).unwrap_err();
        assert!(reason.contains(cell), "{tokens}: {reason}");
    }
}

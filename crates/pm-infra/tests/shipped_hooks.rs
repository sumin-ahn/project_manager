//! 출하본 훅 설정(R7-09) — 실행 파일 안 출하본 `settings.json`·`hooks.json` 의 훅 명령이 PATH 의 `pm` 을 R7-07 의 이름으로 부르고,
//! 래퍼·Python 낱말과 절대경로가 없고, 진입점·대체 응답·시간 층·기능 표가 맞는지 본다. 출하 설정 아홉 파일에 홈 실행 파일 자리와
//! 진입 스크립트 이름이 없는지도 본다(T-1183).
//!
//! 옮긴 Python 시험(바꿔 옮김): `test_adapter_feature_parity.py` 다섯(`feature_table_matches_shipped_trees`,
//! `known_intentional_asymmetries_do_not_leak_into_other_harnesses`, `removing_a_shipped_codex_card_trips_red`,
//! `removing_a_shipped_opencode_plugin_trips_red`, `unregistered_harness_is_loud_fail`), `test_adapter_hook_set_generation.py` 다섯
//! (`same_generation_set_is_silent`, `shipped_claude_template_flag_demand_is_not_vacuous`, `feature_column_reuses_the_entrypoint_presence_judgment`,
//! `hook_event_units_keep_matcher_and_arguments`, `removing_one_matcher_group_is_a_feature_difference`),
//! `test_claude_adapter_parity.py::hook_registration_sets_asymmetric_both_autocompact_on`, `test_claude_ctx_guard.py` 넷(`settings_*`),
//! `test_codex_hook_dispatch.py` 여섯(`engine_reverse_declaration_names_the_same_entrypoints`, `every_registered_feature_has_a_shipped_entrypoint`,
//! `extracted_schema_fixture_covers_every_entrypoint_event`, `no_hook_event_is_left_outside_the_entrypoint_set`,
//! `shipped_hooks_json_opens_one_entrypoint_per_declared_event`, `timeout_layers_are_ordered_dispatcher_host`), `test_git_check_guard.py` 둘
//! (`claude_settings_and_self_resolving_wrapper_are_wired`, `codex_execpolicy_stays_static_while_the_hook_path_carries_the_dynamic_guard`).

use pm_core::adapter_documents::parse_adapter_config;
use pm_core::adapter_features::{feature_rows, FEATURE_SAME};
use pm_core::hook_rules::{CLAUDE_HOOK_NAMES, CODEX_ENTRYPOINT_EVENTS, CODEX_FEATURES, HOOK_BUDGET_SECS};
use pm_core::hook_set_rules::{expected_entrypoints, hook_set, invoked_names, invokes_pm, judge_config, judge_entrypoints, HookUnit};
use pm_core::install_rules::{ADD_HARNESS_ADAPTER, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use pm_infra::hook_sets::shipped_units;
use pm_infra::shipped::{file, files};
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::{BTreeMap, BTreeSet};

const CLAUDE_SETTINGS: &str = "templates/claude_code/.claude/settings.json";
const CODEX_HOOKS: &str = "templates/codex/.codex/hooks.json";
const SCHEMA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../pm-core/tests/data/codex_0_147_0_hook_io_schema.json");
const HOOK_TIMEOUT_SECS: i128 = 15;
const WAIT_TIMEOUT_SECS: i128 = 86_400;
const CLAUDE_COMMAND_HEAD: &str = r#"pm --home "${CLAUDE_PROJECT_DIR}" hook claude "#;
const STATUSLINE_COMMAND: &str = "pm hook claude statusline";
/// Codex POSIX 명령 틀(T-1183 설계 표 S1-3). `FALLBACK` 은 그 이벤트의 대체 JSON, `EVENT` 는 이벤트 이름. 홈은 pm 이 위로 찾는다.
const CODEX_POSIX_TEMPLATE: &str = r#"fallback='FALLBACK'; out=$(pm hook codex EVENT); rc=$?; if [ "$rc" -eq 0 ] && [ -n "$out" ]; then printf '%s\n' "$out"; else printf '%s\n' "$fallback"; fi"#;
/// Codex Windows 명령 틀(T-1183 설계 표 S1-3) — 2026-12-15 W1·W2 로 잰 글에서 홈 찾기 반복을 지우고 `& pm` 으로 바꾼 것. PowerShell 5.1
/// 에서 다시 재는 일은 T-1183 의 W-2(PM)다.
const CODEX_WINDOWS_TEMPLATE: &str = r#"$fallback = 'FALLBACK'; $out = & pm hook codex EVENT; if ($LASTEXITCODE -eq 0 -and $null -ne $out -and @($out).Count -gt 0) { Write-Output $out } else { Write-Output $fallback }"#;
/// 출하 설정 아홉 파일 — Claude settings, Codex 설정 셋, OpenCode 설정과 lib 둘·plugins 둘.
const SHIPPED_SETTING_FILES: [&str; 5] = [
    CLAUDE_SETTINGS,
    CODEX_HOOKS,
    "templates/codex/.codex/config.toml",
    "templates/codex/.codex/rules/default.rules",
    "templates/opencode/.opencode/opencode.jsonc",
];
const OPENCODE_LIB: &str = "templates/opencode/.opencode/lib/";
const OPENCODE_PLUGINS: &str = "templates/opencode/.opencode/plugins/";
/// 홈 실행 파일 자리와 진입 스크립트 이름(출하 설정에 없어야 한다).
const RETIRED_LAUNCHERS: [&str; 3] = [".project_manager/bin", "pm-config", "pm-update"];
const BLOCKING_KEYS: [&str; 5] = ["decision", "reason", "hookSpecificOutput", "systemMessage", "suppressOutput"];
const WARNING_KEYS: [&str; 2] = ["systemMessage", "suppressOutput"];
const RETIRED_WORDS: [&str; 6] = ["ctx_stop_hook", "pm_orch_", "python", "delegate_channel_guard_hook", "ctx_statusline", ".sh"];
const ABSOLUTE_MARKERS: [&str; 5] = ["/home/", "/Users/", "/tmp/", ":\\", "C:/"];

fn document(key: &str) -> JValue {
    let shipped = file(key).unwrap();
    parse_adapter_config(key, shipped.bytes).unwrap()
}

fn keys(value: &JValue) -> Vec<&str> {
    match value {
        JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.as_str()).collect(),
        other => panic!("객체 아님: {other:?}"),
    }
}

fn groups<'a>(document: &'a JValue, event: &str) -> &'a [JValue] {
    match document.get("hooks").and_then(|hooks| hooks.get(event)) {
        Some(JValue::Arr(groups)) => groups,
        other => panic!("{event}: {other:?}"),
    }
}

/// 묶음 안 훅 항목 전부(이벤트, matcher, 항목).
fn entries(document: &JValue) -> Vec<(String, Option<String>, JValue)> {
    let mut out = Vec::new();
    for event in keys(document.get("hooks").unwrap()) {
        for group in groups(document, event) {
            let matcher = group.get("matcher").and_then(JValue::as_str).map(str::to_string);
            let Some(JValue::Arr(items)) = group.get("hooks") else { panic!("{event} 항목") };
            out.extend(items.iter().map(|item| (event.to_string(), matcher.clone(), item.clone())));
        }
    }
    out
}

fn kebab(event: &str) -> String {
    let mut out = String::new();
    for (index, c) in event.chars().enumerate() {
        if c.is_ascii_uppercase() && index > 0 {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// 대체 JSON 글을 명령 글에서 꺼낸다(`head` 와 `tail` 사이).
fn between<'a>(text: &'a str, head: &str, tail: &str) -> &'a str {
    let start = text.find(head).unwrap_or_else(|| panic!("{head} 없음")) + head.len();
    let end = text[start..].find(tail).unwrap_or_else(|| panic!("{tail} 없음")) + start;
    &text[start..end]
}

/// 하네스 기능 표 — 훅 이름·이벤트 기능·플러그인·역할 카드·lite 진입 문서·상태줄. 모르는 하네스는 실패다.
fn harness_features(harness: &str, keys: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let (_, dirs) = HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).ok_or(format!("판 폴더 없는 하네스: {harness}"))?;
    let (_, adapter_dirs, entry_doc) = ADD_HARNESS_ADAPTER.iter().find(|(name, _, _)| *name == harness).ok_or(format!("어댑터 없는 하네스: {harness}"))?;
    let root = format!("templates/{}/", dirs[0]);
    let mut rows = BTreeSet::new();
    match harness {
        "claude" => {
            let settings = document(CLAUDE_SETTINGS);
            for unit in pm_core::hook_set_rules::hook_units(".claude/settings.json", &settings) {
                for name in invoked_names(&unit.command, "claude") {
                    let mapped: &[&str] = match name.as_str() {
                        "ctx" => &["ctx-guard", "principle-recall"],
                        "git-check" => &["git-check"],
                        "delegate-channel" => &["delegate-channel"],
                        "stop" => &["mail-wait"],
                        _ => &[],
                    };
                    rows.extend(mapped.iter().map(|row| row.to_string()));
                    if mapped.is_empty() {
                        rows.insert(name);
                    }
                }
            }
            if settings.get("statusLine").is_some() {
                rows.insert("statusline".into());
            }
        }
        "codex" => {
            let events: BTreeSet<String> = expected_entrypoints(&shipped_units(hook_set("codex").unwrap()).unwrap(), "codex").into_iter().map(|e| e.event).collect();
            for feature in CODEX_FEATURES.iter().filter(|feature| events.contains(feature.event)) {
                rows.insert(
                    match feature.id {
                        "delegate-channel" | "delegate-channel-subagent" => "delegate-channel",
                        "principle-recall-userpromptsubmit" | "principle-recall-reset" => "principle-recall",
                        "git-check" => "git-check",
                        "ctx-warn-userpromptsubmit" | "compaction-checkpoint-pre" | "compaction-guidance" | "compaction-checkpoint-post"
                        // 다른 두 하네스에서는 `ctx` 훅과 플러그인의 `context` 가 함께 한다.
                        | "compaction-snapshot" | "session-note" | "session-seen" => "ctx-guard",
                        other => other,
                    }
                    .to_string(),
                );
            }
        }
        "opencode" => {
            let prefix = format!("{root}.opencode/plugins/");
            for name in keys.iter().filter_map(|key| key.strip_prefix(&prefix)).filter_map(|name| name.strip_suffix(".js")) {
                match name {
                    // 플러그인 하나가 훅의 값을 `pm hook opencode` 에 넘기고, 셋의 판정은 엔진이 한다.
                    "pm" => rows.extend(["ctx-guard", "principle-recall", "git-check"].map(str::to_string)),
                    other => drop(rows.insert(other.to_string())),
                }
            }
        }
        "agy" => {
            for unit in shipped_units(hook_set("agy").unwrap()).unwrap() {
                rows.extend(invoked_names(&unit.command, "agy").into_iter().flat_map(|name| match name.as_str() {
                    "pre-tool" => vec!["git-check".to_string()],
                    "pre-invocation" => vec!["ctx-guard".into(), "principle-recall".into()],
                    "stop" => vec!["mail-wait".into()],
                    _ => vec![name],
                }));
            }
        }
        other => return Err(format!("기능 판독기가 없는 하네스: {other}")),
    }
    let agents = format!("{root}{}/agents/", adapter_dirs[0]);
    for name in keys.iter().filter_map(|key| key.strip_prefix(&agents)).filter(|name| !name.contains('/') && *name != ".gitignore") {
        rows.insert(name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_string());
    }
    if keys.contains(&format!("{root}{}", entry_doc.replace(".md", ".lite.md"))) {
        rows.insert("lite-root-doc".into());
    }
    Ok(rows)
}

/// 기능 표 선언 — 기능 → 보유 하네스(전부가 아닌 행은 의도 사유와 함께).
fn declared() -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let mut table = BTreeMap::new();
    for row in ["ctx-guard", "principle-recall", "git-check"] {
        table.insert(row, REGISTERED_HARNESSES.into_iter().collect::<BTreeSet<_>>());
    }
    // 의도: agy 에는 위임 통로와 역할 카드를 싣지 않는다.
    for row in ["delegate-channel", "architect", "code-reviewer", "developer", "developer-hard", "researcher"] {
        table.insert(row, ["claude", "codex", "opencode"].into());
    }
    // 의도: orchestrator 가 PM 세션을 띄우는 카드는 opencode 에서만 동작한다.
    table.insert("pm", ["opencode"].into());
    // 의도: codex 는 lite 진입 문서를 출하하지 않는다.
    table.insert("lite-root-doc", ["claude", "opencode"].into());
    // 의도: 상태줄 명령을 바꿔 끼우는 설정은 claude 에만 있다.
    table.insert("statusline", ["claude"].into());
    // 의도: 턴의 끝에서 메시지를 기다리게 하는 훅은 claude(훅이 기다림)와 agy(기다리는 명령이 도는지 봄)에만 있다.
    table.insert("mail-wait", ["claude", "agy"].into());
    table
}

fn violations(actual: &BTreeMap<&str, BTreeSet<String>>) -> Vec<String> {
    let table = declared();
    let mut out = Vec::new();
    for (row, expected) in &table {
        let found: BTreeSet<&str> = actual.iter().filter(|(_, rows)| rows.contains(*row)).map(|(harness, _)| *harness).collect();
        if &found != expected {
            out.push(format!("{row}: 선언={expected:?} 실측={found:?}"));
        }
    }
    let undeclared: BTreeSet<&String> = actual.values().flatten().filter(|row| !table.contains_key(row.as_str())).collect();
    if !undeclared.is_empty() {
        out.push(format!("표에 없는 기능: {undeclared:?}"));
    }
    out
}

#[test]
fn shipped_hook_configs_call_the_home_binary() {
    let claude = document(CLAUDE_SETTINGS);
    let codex = document(CODEX_HOOKS);

    // ── 모든 훅 명령이 PATH 의 pm 을 R7-07 의 이름으로 부르고, 래퍼·Python 낱말·절대경로가 없다(J-7) ──
    for (harness, doc, supported) in [("claude", &claude, &CLAUDE_HOOK_NAMES[..]), ("codex", &codex, &CODEX_ENTRYPOINT_EVENTS[..])] {
        for (event, _, item) in entries(doc) {
            // 기다리는 훅의 상한은 하루이고 턴 뒤에서 돈다. 다른 항목이 뒤에서 돌면 판정이 늦는다.
            let waits = event == "Stop";
            let timeout = if waits { WAIT_TIMEOUT_SECS } else { HOOK_TIMEOUT_SECS };
            assert_eq!(item.get("timeout"), Some(&JValue::Int(timeout)), "{harness} {event}");
            assert_eq!(item.get("asyncRewake"), waits.then_some(&JValue::Bool(true)), "{harness} {event}");
            assert_eq!(item.get("type").and_then(JValue::as_str), Some("command"));
            for key in ["command", "commandWindows"] {
                let Some(command) = item.get(key).and_then(JValue::as_str) else { continue };
                assert!(invokes_pm(command), "{harness} {event} {key}");
                let names = invoked_names(command, harness);
                assert_eq!(names.len(), 1, "{harness} {event} {key}: {names:?}");
                assert!(supported.contains(&names[0].as_str()), "{harness} {event}: {}", names[0]);
                let lowered = command.to_lowercase();
                for word in RETIRED_WORDS {
                    assert!(!lowered.contains(word), "{harness} {event} {key}: {word}");
                }
                for marker in ABSOLUTE_MARKERS {
                    assert!(!command.contains(marker), "{harness} {event} {key}: {marker}");
                }
            }
        }
    }

    // ── Claude: 명령 글자 그대로, 가드 두 항목만 onFailure block, 상태줄, 이벤트는 셋 ──
    let found: Vec<(String, Option<String>, String, Option<String>)> = entries(&claude)
        .into_iter()
        .map(|(event, matcher, item)| {
            (event, matcher, item.get("command").and_then(JValue::as_str).unwrap().to_string(), item.get("onFailure").and_then(JValue::as_str).map(str::to_string))
        })
        .collect();
    let command = |name: &str| format!("{CLAUDE_COMMAND_HEAD}{name}");
    let block = Some("block".to_string());
    assert_eq!(
        found,
        [
            ("PreToolUse".into(), Some("*".into()), command("ctx"), None),
            ("PreToolUse".into(), Some("Bash|PowerShell|Write|Edit|MultiEdit|NotebookEdit|Agent|Task|SendMessage".into()), command("git-check"), block.clone()),
            ("PreToolUse".into(), Some("Agent".into()), command("delegate-channel"), block),
            ("UserPromptSubmit".into(), None, command("ctx"), None),
            ("UserPromptSubmit".into(), None, command("git-check"), None),
            ("Stop".into(), None, command("stop"), None),
        ]
    );
    assert_eq!(claude.get("statusLine").and_then(|line| line.get("command")).and_then(JValue::as_str), Some(STATUSLINE_COMMAND));
    assert_eq!(claude.get("autoCompactEnabled"), Some(&JValue::Bool(true)));
    let comment = claude.get("_comment").and_then(JValue::as_str).unwrap();
    for retired in ["ctx_stop_hook", "pm_orch_claude.py", "delegate_channel_guard_hook.sh", "self-resolve"] {
        assert!(!comment.contains(retired), "_comment: {retired}");
    }

    // ── Codex: 이벤트 여섯이 R7-07 상수와 같고, 이벤트마다 묶음 하나·항목 하나, 명령 글이 틀과 같다 ──
    assert_eq!(keys(codex.get("hooks").unwrap()), CODEX_ENTRYPOINT_EVENTS);
    let description = codex.get("description").and_then(JValue::as_str).unwrap();
    assert!(description.starts_with("Every hook event runs this PC's pm from PATH as `pm hook codex` followed by the event name; pm takes the home as the nearest folder holding .project_manager/install.json from the session folder up"), "{description}");
    assert!(description.ends_with("Execpolicy remains argv-only and cannot enforce spawn metadata."), "뒤 세 문장은 그대로");
    for event in CODEX_ENTRYPOINT_EVENTS {
        let groups = groups(&codex, event);
        assert_eq!(groups.len(), 1, "{event}");
        let matcher = if event == "PreToolUse" { "^(Bash|apply_patch|.*spawn_agent)$" } else { ".*" };
        assert_eq!(groups[0].get("matcher").and_then(JValue::as_str), Some(matcher), "{event}");
        let Some(JValue::Arr(items)) = groups[0].get("hooks") else { panic!("{event}") };
        assert_eq!(items.len(), 1);
        let posix = items[0].get("command").and_then(JValue::as_str).unwrap();
        let windows = items[0].get("commandWindows").and_then(JValue::as_str).unwrap();
        let fallback = between(posix, "fallback='", "'; out=");
        assert_eq!(between(windows, "$fallback = '", "'; $out ="), fallback, "{event}: 두 OS 의 대체 JSON");
        assert!(!fallback.contains('\''), "{event}: 작은따옴표 없음(두 셸의 글 안)");
        assert_eq!(posix, CODEX_POSIX_TEMPLATE.replace("FALLBACK", fallback).replace("EVENT", event), "{event} POSIX");
        assert_eq!(windows, CODEX_WINDOWS_TEMPLATE.replace("FALLBACK", fallback).replace("EVENT", event), "{event} Windows");
        for command in [posix, windows] {
            assert!(!command.contains("install.json") && !command.contains("--home"), "{event}: 홈은 pm 이 찾는다: {command}");
        }
        let parsed = loads(fallback).unwrap_or_else(|error| panic!("{event}: {error:?}"));
        if event == "PreToolUse" {
            assert_eq!(keys(&parsed), BLOCKING_KEYS, "막는 5키");
            assert_eq!(parsed.get("decision").and_then(JValue::as_str), Some("block"));
            let specific = parsed.get("hookSpecificOutput").unwrap();
            assert_eq!(specific.get("permissionDecision").and_then(JValue::as_str), Some("deny"));
            assert_eq!(specific.get("hookEventName").and_then(JValue::as_str), Some("PreToolUse"));
            let reason = parsed.get("reason").and_then(JValue::as_str).unwrap();
            assert!(reason.contains("dispatch:PreToolUse 판정 불가: pm 실행 파일 없음 또는 비정상 종료"), "{reason}");
            assert_eq!(specific.get("permissionDecisionReason").and_then(JValue::as_str), Some(reason));
            assert_eq!(parsed.get("systemMessage").and_then(JValue::as_str), Some(reason));
        } else {
            assert_eq!(keys(&parsed), WARNING_KEYS, "{event}: 경고 2키");
            assert_eq!(
                parsed.get("systemMessage").and_then(JValue::as_str).unwrap(),
                format!("[hook-dispatch/warn] adapter-fallback: pm missing or exited abnormally; {event} guards skipped fail-open.")
            );
            assert_eq!(parsed.get("suppressOutput"), Some(&JValue::Bool(false)));
        }
    }
    // ── agy: 이벤트 셋, 같은 상한. 명령은 `sh -c` 와 `cmd /c` 에서 같은 글이다(따옴표, 변수, 이음 기호가 없다) ──
    let agy_units = shipped_units(hook_set("agy").unwrap()).unwrap();
    let agy_found: Vec<(&str, &str)> = agy_units.iter().map(|unit| (unit.event.as_str(), unit.command.as_str())).collect();
    assert_eq!(agy_found, [("PreInvocation", "pm --home .. hook agy pre-invocation"), ("PreToolUse", "pm --home .. hook agy pre-tool"), ("Stop", "pm --home .. hook agy stop")]);
    let agy = document("templates/agy/.agents/hooks.json");
    assert_eq!((keys(&agy), keys(agy.get("pm").unwrap())), (vec!["pm"], vec!["PreInvocation", "PreToolUse", "Stop"]));
    let item = |value: &JValue| match value {
        JValue::Arr(items) if items.len() == 1 => items[0].clone(),
        other => panic!("항목 하나가 아님: {other:?}"),
    };
    let group = item(agy.get("pm").and_then(|hook| hook.get("PreToolUse")).unwrap());
    assert_eq!(group.get("matcher").and_then(JValue::as_str), Some(""), "모든 도구");
    for entry in [item(agy.get("pm").and_then(|hook| hook.get("PreInvocation")).unwrap()), item(agy.get("pm").and_then(|hook| hook.get("Stop")).unwrap()), item(group.get("hooks").unwrap())] {
        assert_eq!((entry.get("type").and_then(JValue::as_str), entry.get("timeout")), (Some("command"), Some(&JValue::Int(HOOK_TIMEOUT_SECS))));
    }

    // 시간 층: 진입 예산(R7-07) < 하네스 훅 상한.
    assert!((HOOK_BUDGET_SECS as i128) < HOOK_TIMEOUT_SECS);
    // 등록 기능마다 진입 이벤트가 있다. 복사한 스키마 자료가 진입 이벤트 여섯을 덮는다.
    for feature in CODEX_FEATURES {
        assert!(CODEX_ENTRYPOINT_EVENTS.contains(&feature.event), "{}", feature.id);
    }
    let schema = loads(&std::fs::read_to_string(SCHEMA).unwrap()).unwrap();
    for event in CODEX_ENTRYPOINT_EVENTS {
        assert!(schema.get(&format!("{}.command.output", kebab(event))).is_some(), "스키마: {event}");
    }

    // ── 출하본은 소견 0, 기대 진입점이 비지 않는다 ──
    for (harness, least) in [("claude", 5), ("codex", 5), ("agy", 3)] {
        let spec = hook_set(harness).unwrap();
        let units: Vec<HookUnit> = shipped_units(spec).unwrap();
        let expected = expected_entrypoints(&units, harness);
        assert!(expected.len() >= least, "{harness}");
        assert!(judge_config(spec, &units).is_empty());
        assert!(judge_entrypoints(spec, &units, &expected).is_empty());
    }

    // ── R6-03 기능 표: 출하본 대 출하본은 모두 same, 진입점 단위가 실린다, 묶음 하나를 지우면 다름 ──
    let rows = feature_rows(".claude/settings.json", &claude, &claude).unwrap();
    assert!(rows.iter().all(|row| row.verdict == FEATURE_SAME));
    let pre_tool = rows.iter().find(|row| row.name == "hooks.PreToolUse").unwrap();
    let units = pre_tool.project.as_ref().and_then(JValue::as_str).unwrap();
    for unit in ["*:pm hook claude ctx", "Agent:pm hook claude delegate-channel"] {
        assert!(units.split(", ").any(|item| item == unit), "{unit}: {units}");
    }
    let settings_text = file(CLAUDE_SETTINGS).unwrap().text().unwrap();
    let narrowed = loads(&settings_text.replacen("\"matcher\": \"Agent\"", "\"matcher\": \"Agent2\"", 1)).unwrap();
    let rows = feature_rows(".claude/settings.json", &narrowed, &claude).unwrap();
    assert_eq!(rows.iter().filter(|row| row.verdict != FEATURE_SAME).map(|row| row.name.as_str()).collect::<Vec<_>>(), ["hooks.PreToolUse"]);
    let rows = feature_rows(".codex/hooks.json", &codex, &codex).unwrap();
    assert!(rows.iter().all(|row| row.verdict == FEATURE_SAME));
    assert_eq!(rows.len(), CODEX_ENTRYPOINT_EVENTS.len());

    // ── 하네스 기능 표: 출하 트리와 선언이 같고, 카드·플러그인을 빼면 어긋나고, 모르는 하네스는 실패 ──
    let shipped_keys: BTreeSet<String> = files().map(|file| file.key.to_string()).collect();
    let actual = |keys: &BTreeSet<String>| -> BTreeMap<&str, BTreeSet<String>> {
        REGISTERED_HARNESSES.iter().map(|harness| (*harness, harness_features(harness, keys).unwrap())).collect()
    };
    assert_eq!(violations(&actual(&shipped_keys)), Vec::<String>::new());
    for removed in ["templates/codex/.codex/agents/researcher.toml", "templates/opencode/.opencode/plugins/pm.js"] {
        assert!(shipped_keys.contains(removed), "{removed}");
        let mut keys = shipped_keys.clone();
        keys.remove(removed);
        assert!(!violations(&actual(&keys)).is_empty(), "{removed} 를 빼도 같음");
    }
    let mut leaked = actual(&shipped_keys);
    leaked.get_mut("claude").unwrap().insert("pm".into());
    assert!(violations(&leaked).iter().any(|line| line.starts_with("pm:")), "의도된 비대칭이 다른 하네스로 새면 어긋남");
    assert!(harness_features("gemini", &shipped_keys).is_err());
}

#[test]
fn shipped_settings_hold_no_home_binary_or_entry_script() {
    let keys: Vec<String> = files()
        .map(|file| file.key.to_string())
        .filter(|key| {
            SHIPPED_SETTING_FILES.contains(&key.as_str())
                || key.strip_prefix(OPENCODE_LIB).is_some_and(|name| name.ends_with(".cjs") && !name.contains('/'))
                || key.strip_prefix(OPENCODE_PLUGINS).is_some_and(|name| name.ends_with(".js") && !name.contains('/'))
        })
        .collect();
    assert_eq!(keys.len(), 9, "{keys:?}");
    for key in &keys {
        // 역사선 꼴(`.project_manager\bin`)도 같은 자리로 읽는다.
        let text = file(key).unwrap().text().unwrap().replace('\\', "/");
        for retired in RETIRED_LAUNCHERS {
            assert!(!text.contains(retired), "{key}: {retired}");
        }
    }
}

/// 플러그인 두 파일의 줄 상한. 판정이 JS 로 돌아오지 않게 한다.
const PLUGIN_MAX_LINES: usize = 170;

/// 줄 주석을 뺀 글.
fn without_comments(text: &str) -> String {
    text.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

/// `head` 뒤에서 다음 큰따옴표까지의 글들.
fn quoted_after<'a>(text: &'a str, head: &str) -> Vec<&'a str> {
    text.match_indices(head).map(|(at, _)| text[at + head.len()..].split('"').next().unwrap()).collect()
}

/// OpenCode 플러그인은 `pm` 을 부르고 답을 전하기만 한다 — 파일을 쓰지 않고, 답을 풀거나 글을 가르지 않고, 세션마다의 상태를 들지 않는다.
#[test]
fn opencode_plugin_only_calls_pm() {
    let found: BTreeSet<String> = files().map(|file| file.key.to_string()).filter(|key| key.starts_with(OPENCODE_LIB) || key.starts_with(OPENCODE_PLUGINS)).collect();
    let expected = [format!("{OPENCODE_LIB}delegate-channel-core.cjs"), format!("{OPENCODE_LIB}pm-hook.cjs"), format!("{OPENCODE_PLUGINS}delegate-channel.js"), format!("{OPENCODE_PLUGINS}pm.js")];
    assert_eq!(found, expected.into_iter().collect());
    let core = file(&format!("{OPENCODE_LIB}pm-hook.cjs")).unwrap().text().unwrap();
    let entry = file(&format!("{OPENCODE_PLUGINS}pm.js")).unwrap().text().unwrap();
    let lines = core.lines().count() + entry.lines().count();
    assert!(lines <= PLUGIN_MAX_LINES, "{lines}줄");
    let code = without_comments(&core);
    assert_eq!(quoted_after(&code, "require(\""), ["node:fs", "node:path", "node:child_process"]);
    assert_eq!(code.matches("require(").count(), 3);
    assert_eq!(quoted_after(&without_comments(&entry), "from \""), ["../lib/pm-hook.cjs"]);
    assert_eq!(without_comments(&entry).lines().filter(|line| !line.is_empty()).count(), 2, "{entry}");
    for (at, _) in code.match_indices("fs.") {
        let name: String = code[at + 3..].chars().take_while(|c| c.is_alphanumeric()).collect();
        assert!(["statSync", "accessSync", "constants"].contains(&name.as_str()), "fs.{name}");
    }
    for word in ["JSON.parse", ".test(", ".match(", "new Map", "timeout:", "shell:"] {
        assert!(!code.contains(word), "{word}");
    }
    assert_eq!(code.matches("spawnSync(").count(), 1, "띄우는 자리는 하나다");
    let options = code.split("{encoding: ").nth(1).and_then(|rest| rest.split('}').next()).unwrap();
    assert_eq!(options, "\"utf8\", input: JSON.stringify(payload), maxBuffer: MAX_REPLY_BYTES");
}

//! 어댑터 훅 세트 판정 규칙(R7-09, `pm_core::hook_set_rules`) — 이름 읽기, 출하본에서 뽑은 기대 진입점, 진입점 있음, 정방향 판정,
//! 소견 글 바이트.
//!
//! 옮긴 Python 시험(`tests/test_adapter_hook_set_generation.py`): `adopter_own_hook_script_is_out_of_judgment_scope`,
//! `dispatcher_path_and_event_must_live_in_the_same_command`, `entrypoint_pointing_at_another_command_is_not_credited`,
//! `entrypoint_that_does_not_actually_fire_is_reported`, `event_split_preserves_the_hook_command_inventory`,
//! `every_registered_harness_declares_a_hook_set`, `full_entrypoint_set_is_silent`, `missing_entrypoint_is_reported_with_the_event_named`,
//! `narrowed_matcher_is_not_a_universal_entrypoint`, `new_config_with_old_driver_is_detected_as_lockout`,
//! `old_config_with_new_driver_is_not_flagged`, `real_invocations_are_credited_across_shell_notations`,
//! `windows_command_key_is_scanned_like_the_posix_one`(바꿔 옮김: 래퍼·드라이버·플래그 대신 pm 낱말과 `hook <하네스> <이름>`).

use pm_core::adapter_specs::ADAPTER_CONFIG_CHANNEL;
use pm_core::agy_hook_rules::AGY_HOOK_NAMES;
use pm_core::hook_rules::{CLAUDE_HOOK_NAMES, CODEX_ENTRYPOINT_EVENTS};
use pm_core::hook_set_rules::*;
use pm_pycompat::pyjson::{dumps_str, loads};
use std::path::PathBuf;

fn template(key: &str) -> Vec<HookUnit> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    path.extend(key.split('/'));
    let spec = HOOK_SETS.iter().find(|spec| spec.template_key == key).expect("훅 세트");
    hook_units(spec.config_relpath, &loads(&std::fs::read_to_string(&path).expect("출하 설정")).expect("출하 설정 JSON"))
}

fn unit(event: &str, matcher: Option<&str>, command: &str) -> HookUnit {
    HookUnit { event: event.into(), matcher: matcher.map_or(Matcher::Absent, |text| Matcher::Text(text.into())), command: command.into() }
}

fn entry(event: &str, matcher: Option<&str>, name: &str) -> Entrypoint {
    Entrypoint { event: event.into(), matcher: matcher.map_or(Matcher::Absent, |text| Matcher::Text(text.into())), name: name.into() }
}

fn names(command: &str) -> Vec<String> {
    invoked_names(command, "claude")
}

const CLAUDE_PM: &str = r#"pm --home "${CLAUDE_PROJECT_DIR}" hook claude "#;

#[test]
fn hook_set_rules_judge_binary_names_and_entrypoints() {
    // ── 이름 읽기: 이름이 pm 인 낱말과 `hook claude <이름>` 이 같은 명령 글에 있어야 한다 ──
    assert_eq!(names(&format!("{CLAUDE_PM}ctx")), ["ctx"]);
    assert_eq!(names("pm --home . hook claude ctx"), ["ctx"]);
    assert_eq!(names("pm hook claude statusline"), ["statusline"]);
    assert_eq!(names("/usr/local/bin/pm hook claude ctx"), ["ctx"], "경로 꼴 pm 낱말");
    assert_eq!(names(r#""${CLAUDE_PROJECT_DIR}/.project_manager/bin/pm" --home "${CLAUDE_PROJECT_DIR}" hook claude ctx"#), ["ctx"], "옛 홈 실행 파일 꼴");
    assert!(names("echo hook claude ctx").is_empty());
    for text in ["npm install && pmx run hook claude ctx", "mytool hook claude ctx", "./pm.sh hook claude ctx", "$CLAUDE_PROJECT_DIR/my_hook.sh"] {
        assert!(!invokes_pm(text), "{text}");
        assert!(names(text).is_empty(), "{text}");
    }
    assert_eq!(names(&format!("{CLAUDE_PM}ctxx")), ["ctxx"], "ctxx 를 ctx 로 세지 않는다");
    assert_eq!(names(&format!("{CLAUDE_PM}'git-check'")), ["git-check"]);
    assert_eq!(names(&format!("{CLAUDE_PM}\"delegate-channel\"; true")), ["delegate-channel"]);
    assert_eq!(names(r"C:\Users\u\AppData\Local\project_manager\bin\PM.exe hook claude statusline"), ["statusline"], "역슬래시 경로, 대소문자, .exe");
    assert_eq!(names("pm hook claude ctx && pm hook claude git-check"), ["ctx", "git-check"]);
    assert!(names("pm hook claude ctx.x").is_empty(), "이름 뒤 글자가 경계가 아니다");
    assert!(names("pm xhook claude ctx").is_empty());
    assert_eq!(names("pm hook claude ct\nx"), ["ct"], "줄바꿈은 이름에 들지 않는다");
    assert!(invoked_names("pm hook claude ctx", "codex").is_empty(), "다른 하네스");
    assert!(invokes_pm(r"$out = & pm hook codex PreToolUse;"));
    for text in ["", "hook", "\u{0}", "hook claude", "pm hook claude", "\"'\"'", "hook claude 9x pm"] {
        let _ = names(text);
    }

    // ── 지원 이름과 훅 세트 표 ──
    assert_eq!(supported_names("claude"), CLAUDE_HOOK_NAMES);
    assert_eq!(supported_names("codex"), CODEX_ENTRYPOINT_EVENTS);
    assert_eq!(supported_names("agy"), AGY_HOOK_NAMES);
    assert!(supported_names("opencode").is_empty());
    for (harness, _) in ADAPTER_CONFIG_CHANNEL {
        assert_eq!(hook_set(harness).is_some(), harness != "opencode", "{harness}");
    }
    assert_eq!(hook_set_for_config(".codex/hooks.json").map(|spec| spec.harness), Some("codex"));

    // ── 출하본에서 뽑은 기대 진입점: Claude 6, Codex 6, agy 3 ──
    let claude = hook_set("claude").unwrap();
    let codex = hook_set("codex").unwrap();
    let claude_units = template(claude.template_key);
    let codex_units = template(codex.template_key);
    let guarded = "Bash|PowerShell|Write|Edit|MultiEdit|NotebookEdit|Agent|Task|SendMessage";
    assert_eq!(
        expected_entrypoints(&claude_units, "claude"),
        [
            entry("PreToolUse", Some("*"), "ctx"),
            entry("PreToolUse", Some(guarded), "git-check"),
            entry("PreToolUse", Some("Agent"), "delegate-channel"),
            entry("UserPromptSubmit", None, "ctx"),
            entry("UserPromptSubmit", None, "git-check"),
            entry("Stop", None, "stop"),
        ]
    );
    let codex_expected = expected_entrypoints(&codex_units, "codex");
    let mut wanted = vec![entry("PreToolUse", Some("^(Bash|apply_patch|.*spawn_agent)$"), "PreToolUse")];
    wanted.extend(CODEX_ENTRYPOINT_EVENTS[1..].iter().map(|event| entry(event, Some(".*"), event)));
    assert_eq!(codex_expected, wanted);
    assert_eq!(codex_units.len(), 12, "이벤트 여섯의 command·commandWindows");
    for unit in &codex_units {
        assert_eq!(invoked_names(&unit.command, "codex"), [unit.event.clone()], "command·commandWindows 가 같은 이름: {}", unit.event);
    }

    let agy = hook_set("agy").unwrap();
    let agy_units = template(agy.template_key);
    let agy_expected = expected_entrypoints(&agy_units, "agy");
    assert_eq!(agy_expected, [entry("PreInvocation", None, "pre-invocation"), entry("PreToolUse", Some(""), "pre-tool"), entry("Stop", None, "stop")]);
    let unknown = [unit("PreToolUse", Some(""), "pm --home .. hook agy pre-tools")];
    assert_eq!(judge_config(agy, &unknown).len(), 1, "모르는 이름");
    assert_eq!(judge_entrypoints(agy, &unknown, &agy_expected).len(), 3);

    // ── 출하본과 같은 설정은 소견 0 ──
    for (spec, units) in [(claude, &claude_units), (codex, &codex_units), (agy, &agy_units)] {
        assert!(judge_config(spec, units).is_empty(), "{}", spec.harness);
        assert!(judge_entrypoints(spec, units, &expected_entrypoints(units, spec.harness)).is_empty(), "{}", spec.harness);
    }

    // ── 진입점 있음: 좁힌 matcher, 다른 명령, 경로와 이름이 다른 명령에 나뉨, 그 밖 matcher 값, 이벤트가 다름 ──
    let ctx = entry("PreToolUse", Some("*"), "ctx");
    let present = |units: &[HookUnit]| entrypoint_is_present(units, "claude", &ctx);
    assert!(present(&[unit("PreToolUse", Some("*"), &format!("{CLAUDE_PM}ctx"))]));
    assert!(!present(&[unit("PreToolUse", Some("Bash"), &format!("{CLAUDE_PM}ctx"))]), "좁힌 matcher");
    assert!(!present(&[unit("PreToolUse", Some("*"), &format!("{CLAUDE_PM}git-check"))]), "다른 이름");
    assert!(!present(&[unit("PreToolUse", Some("*"), "x.sh hook claude ctx"), unit("PreToolUse", Some("*"), "pm")]), "나뉨");
    assert!(!present(&[HookUnit { event: "PreToolUse".into(), matcher: Matcher::Other, command: format!("{CLAUDE_PM}ctx") }]), "그 밖 matcher");
    assert!(!present(&[unit("UserPromptSubmit", Some("*"), &format!("{CLAUDE_PM}ctx"))]), "다른 이벤트");
    assert!(!entrypoint_is_present(&[unit("UserPromptSubmit", Some("x"), &format!("{CLAUDE_PM}ctx"))], "claude", &entry("UserPromptSubmit", None, "ctx")));
    assert!(entrypoint_is_present(&[unit("UserPromptSubmit", None, &format!("{CLAUDE_PM}ctx"))], "claude", &entry("UserPromptSubmit", None, "ctx")));

    // ── 묶음 하나를 지운 설정: 그 진입점만 빠짐 ──
    let without_agent: Vec<HookUnit> = claude_units.iter().filter(|unit| unit.matcher != Matcher::Text("Agent".into())).cloned().collect();
    let missing = judge_entrypoints(claude, &without_agent, &expected_entrypoints(&claude_units, "claude"));
    assert_eq!(missing.iter().map(|finding| finding.entrypoint.clone()).collect::<Vec<_>>(), [entry("PreToolUse", Some("Agent"), "delegate-channel")]);

    // ── 정방향 판정: 모르는 이름(처음 나온 차례, 겹침 없음), 채택자 훅은 판정 밖 ──
    let units = vec![
        unit("PreToolUse", Some("*"), &format!("{CLAUDE_PM}zeta")),
        unit("PreToolUse", Some("*"), "$CLAUDE_PROJECT_DIR/my_hook.sh hook claude nope"),
        unit("Stop", None, &format!("{CLAUDE_PM}alpha; {CLAUDE_PM}zeta; {CLAUDE_PM}ctx")),
    ];
    let found = judge_config(claude, &units);
    let summary: Vec<(HookSetKind, &str)> = found.iter().map(|finding| (finding.kind, finding.subject.as_str())).collect();
    assert_eq!(summary, [(HookSetKind::UnsupportedName, "zeta"), (HookSetKind::UnsupportedName, "alpha")]);
    assert!(judge_config(claude, &[unit("PreToolUse", None, "$CLAUDE_PROJECT_DIR/my_hook.sh")]).is_empty(), "채택자 훅");
    assert!(judge_config(claude, &[]).is_empty());

    // ── 소견 글 바이트 ──
    assert_eq!(
        finding_detail(&found[0]),
        ".claude/settings.json 이 부르는 훅 이름 `zeta` 을 이 판의 pm 이 모른다 — 그 훅은 실행될 때마다 실패한다(Claude 가드 항목과 Codex PreToolUse 는 그 도구 호출을 막는다)"
    );
    assert_eq!(finding_fix_lines(&found[0]), ["pm config sync-adapter-config --accept .claude/settings.json (백업 후 이 판의 config 로 되돌린다)"]);
    let advisory = EntrypointFinding { harness: "claude", config_relpath: ".claude/settings.json", entrypoint: ctx.clone() };
    assert_eq!(
        entrypoint_detail(&advisory),
        ".claude/settings.json 에 PreToolUse 진입점(matcher '*' → pm hook claude ctx)이 없다 — 이 진입점의 가드는 실행되지 않는다"
    );
    let absent = EntrypointFinding { entrypoint: entry("UserPromptSubmit", None, "git-check"), ..advisory.clone() };
    assert!(entrypoint_detail(&absent).contains("(matcher None → pm hook claude git-check)"));
    assert_eq!(
        entrypoint_fix_lines(&advisory),
        [
            "pm config sync-adapter-config --accept .claude/settings.json (이 판의 진입점을 담은 config 로 되돌린다)".to_string(),
            "채택자가 그 이벤트의 훅을 의도적으로 끈 상태면 이 줄은 무시해도 된다(차단 아님)".to_string(),
        ]
    );
    assert_eq!(feature_unit(&ctx, "claude"), "*:pm hook claude ctx");
    assert_eq!(feature_unit(&entry("UserPromptSubmit", None, "ctx"), "claude"), ":pm hook claude ctx");

    // ── 문서 → 단위: matcher 없음·null 은 없음, 글이 아닌 값은 그 밖, 꼴이 어긋난 항목은 빠짐 ──
    let document = loads(&format!(
        r#"{{"hooks": {{"A": [{{"hooks": [{{"command": {c}}}]}}, {{"matcher": null, "hooks": [{{"commandWindows": {c}}}]}},
            {{"matcher": 3, "hooks": [{{"command": {c}}}]}}, {{"matcher": "m", "hooks": "x"}}, 7], "B": 1}}}}"#,
        c = dumps_str(&format!("{CLAUDE_PM}ctx"))
    ))
    .unwrap();
    let matchers: Vec<Matcher> = hook_units(".claude/settings.json", &document).into_iter().map(|unit| unit.matcher).collect();
    assert_eq!(matchers, [Matcher::Absent, Matcher::Absent, Matcher::Other]);
}

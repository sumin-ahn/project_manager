//! 파이썬 대조: `tools/twoway/gen_reviewer_cases.py` 가 Python 판 추가 리뷰어 실행 바탕(R4-07)을 입력마다 돌린 결과와 Rust 판 결과가
//! 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 이 파일은 공개 함수로 닿는 묶음(target·settings·rawhead·cap·
//! bases·profile·prompt)을 대조한다. crate 안 함수로만 닿는 outtext 묶음은 `harness::reviewer_run::tests::outtext_rows_match_python` 이
//! 같은 자료를 읽는다. `every_bundle_has_rows` 가 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_infra::env::Env;
use pm_infra::harness::reviewer_run::{harness_cap_advisory, reviewer_settings, ReviewerSettings};
use pm_infra::review_diff::{diff_bases, slot_selection_bases};
use pm_infra::reviewer_prompt::{build_prompt, PromptInput};
use pm_infra::reviewer_target::{resolve_reviewer_target, resolved_reviewer_profile, review_raw_content, ReviewerTarget};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::py_float_repr;
use std::path::Path;

const FIXTURE: &str = include_str!("fixtures/reviewer_cases.hex");
const BUNDLES: [&str; 8] = ["target", "settings", "rawhead", "outtext", "cap", "bases", "profile", "prompt"];
/// 자료의 프롬프트 트리(상수).
const TREE: &str = "/w/tree";

struct Row {
    bundle: &'static str,
    name: &'static str,
    args: Vec<JValue>,
    expected: String,
    line: usize,
}

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let cells: Vec<&'static str> = line.split('\t').collect();
            assert_eq!(cells.len(), 4, "자료 {}번째 줄 칸 수", index + 1);
            let JValue::Arr(args) = loads(&unhex(cells[2])).expect("입력 JSON") else { panic!("입력이 목록이 아님") };
            Row { bundle: cells[0], name: cells[1], args, expected: unhex(cells[3]), line: index + 1 }
        })
        .collect()
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`(자료에 나오는 꼴만).
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

/// 자료는 Linux 의 Python 판이 만든 값이다. 프롬프트의 트리 줄은 Python `Path(TREE).resolve()` 라 Windows 에서는 현재 드라이브가
/// 붙은 `\` 표기(`D:\w\tree`)가 된다. 그 줄의 트리 경로만 이 OS 의 절대 경로로 바꾼다(Unix 는 자료 그대로).
#[cfg(not(windows))]
fn expected_on_this_os(expected: &str) -> String {
    expected.to_string()
}

#[cfg(windows)]
fn expected_on_this_os(expected: &str) -> String {
    let absolute = std::path::absolute(TREE).expect("트리 절대 경로");
    let quoted = dumps_str(&absolute.display().to_string());
    let replacement = format!("- 리뷰 대상 트리: {} (", &quoted[1..quoted.len() - 1]);
    expected.replace(&format!("- 리뷰 대상 트리: {TREE} ("), &replacement)
}

fn check_bundle(bundle: &str, run: &dyn Fn(&Row) -> JValue) {
    let mut count = 0;
    let mut failures = Vec::new();
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        count += 1;
        let actual = compact(&run(row));
        let expected = expected_on_this_os(&row.expected);
        if actual != expected {
            failures.push(format!("{}번째 줄 {} {:?}\n  Python {}\n  Rust   {}", row.line, row.name, row.args, row.expected, actual));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

fn s(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn text(value: &JValue) -> &str {
    value.as_str().expect("글 인자")
}

fn opt_text(value: &JValue) -> Option<&str> {
    value.as_str()
}

fn strings(value: &JValue) -> Vec<String> {
    let JValue::Arr(items) = value else { panic!("목록 인자: {value:?}") };
    items.iter().map(|item| text(item).to_string()).collect()
}

/// 쌍 목록(`[[키, 값], …]`).
fn pairs(value: &JValue) -> Vec<(String, String)> {
    let JValue::Arr(items) = value else { panic!("쌍 목록 인자: {value:?}") };
    items
        .iter()
        .map(|item| {
            let JValue::Arr(pair) = item else { panic!("쌍: {item:?}") };
            (text(&pair[0]).to_string(), text(&pair[1]).to_string())
        })
        .collect()
}

fn env_of(value: &JValue) -> Env {
    Env::from_pairs(pairs(value))
}

fn float_arg(value: &JValue) -> Option<f64> {
    match value {
        JValue::Null => None,
        other => Some(other.get("float").and_then(JValue::as_str).expect("실수 인자").parse().expect("실수")),
    }
}

fn float_value(value: Option<f64>) -> JValue {
    value.map_or(JValue::Null, |number| JValue::Obj(vec![("float".to_string(), s(&py_float_repr(number)))]))
}

fn int_arg(value: &JValue) -> Option<u64> {
    value.as_int().map(|number| u64::try_from(number).expect("양의 정수"))
}

fn raised(kind: &str, detail: &str) -> JValue {
    JValue::Obj(vec![("raise".to_string(), s(kind)), ("text".to_string(), s(detail))])
}

fn engine_raised(error: EngineError) -> JValue {
    raised(&error.kind, &error.detail)
}

/// 하네스 이름의 기본 대상 설정(Python `base_conf`) 위에 `extra` 를 얹는다.
fn full_conf(harness: &str, model: &str, extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut conf = vec![("additional_reviewer.harness".to_string(), harness.to_string()), ("additional_reviewer.model".to_string(), model.to_string())];
    for (key, value) in extra {
        conf.retain(|(known, _)| known != key);
        conf.push((key.clone(), value.clone()));
    }
    conf
}

fn target_of(conf: &JValue) -> ReviewerTarget {
    resolve_reviewer_target(&pairs(conf)).expect("자료의 대상은 해소된다")
}

fn settings_row(harness: &str, conf: &[(String, String)], env: &Env, timeout: Option<u64>, idle: Option<f64>) -> Result<ReviewerSettings, EngineError> {
    let target = resolve_reviewer_target(conf).expect("대상");
    let _ = harness;
    reviewer_settings(env, conf, &target, timeout, idle)
}

#[test]
fn every_bundle_has_rows() {
    let all = rows();
    for bundle in BUNDLES {
        assert!(all.iter().any(|row| row.bundle == bundle), "{bundle} 묶음에 줄이 없다");
    }
    for row in &all {
        assert!(BUNDLES.contains(&row.bundle), "{}번째 줄 모르는 묶음 {}", row.line, row.bundle);
    }
}

#[test]
fn target_rows_match_python() {
    check_bundle("target", &|row| {
        assert_eq!(row.name, "reviewer_target::resolve_reviewer_target");
        match resolve_reviewer_target(&pairs(&row.args[0])) {
            Ok(target) => JValue::Arr(vec![s(&target.command()), s(target.name()), s(&target.profile_tail())]),
            Err(error) => raised("ReviewerTargetError", error.message()),
        }
    });
}

#[test]
fn settings_rows_match_python() {
    check_bundle("settings", &|row| {
        assert_eq!(row.name, "harness::reviewer_run::reviewer_settings");
        let harness = text(&row.args[0]);
        let conf = full_conf(harness, "m", &pairs(&row.args[1]));
        match settings_row(harness, &conf, &env_of(&row.args[2]), int_arg(&row.args[3]), float_arg(&row.args[4])) {
            Ok(settings) => JValue::Arr(vec![
                s(settings.progress_signal),
                JValue::Int(settings.wall_timeout.into()),
                float_value(settings.idle_timeout),
                float_value(settings.first_event_timeout),
                JValue::Int(settings.retries.into()),
                JValue::Int(pm_infra::harness::reviewer_run::reviewer_execution_budget(&settings).into()),
            ]),
            Err(error) => engine_raised(error),
        }
    });
}

#[test]
fn rawhead_rows_match_python() {
    check_bundle("rawhead", &|row| {
        assert_eq!(row.name, "reviewer_target::review_raw_content");
        let conf_path = opt_text(&row.args[1]).map(Path::new);
        s(&review_raw_content(text(&row.args[0]), conf_path, opt_text(&row.args[2]), &target_of(&row.args[3])))
    });
}

#[test]
fn cap_rows_match_python() {
    check_bundle("cap", &|row| {
        assert_eq!(row.name, "harness::reviewer_run::harness_cap_advisory");
        let env = env_of(&row.args[0]);
        let conf = full_conf(text(&row.args[1]), "m", &pairs(&row.args[2]));
        let settings = settings_row(text(&row.args[1]), &conf, &Env::from_pairs(Vec::<(String, String)>::new()), None, None).expect("설정");
        harness_cap_advisory(&env, &settings).map_or(JValue::Null, |advice| s(&advice))
    });
}

#[test]
fn bases_rows_match_python() {
    check_bundle("bases", &|row| {
        let base = text(&row.args[0]);
        let stages = match row.name {
            "review_diff::diff_bases" => diff_bases(base),
            "review_diff::slot_selection_bases" => slot_selection_bases(base),
            other => panic!("모르는 이름 {other}"),
        };
        JValue::Arr(stages.into_iter().map(s).collect())
    });
}

#[test]
fn profile_rows_match_python() {
    check_bundle("profile", &|row| {
        assert_eq!(row.name, "reviewer_target::resolved_reviewer_profile");
        let idle = match &row.args[2] {
            JValue::Null => None,
            other => float_arg(other),
        };
        s(&resolved_reviewer_profile(&target_of(&row.args[0]), int_arg(&row.args[1]), idle))
    });
}

#[test]
fn prompt_rows_match_python() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reviewer-parity-{}", std::process::id()));
    let home = pm_infra::paths::home_at(&dir.join("home"), None, None).unwrap();
    check_bundle("prompt", &|row| {
        assert_eq!(row.name, "reviewer_prompt::build_prompt");
        let a = &row.args;
        let os = if a[0] == JValue::Bool(true) { Os::Windows } else { Os::Other };
        let adrs = strings(&a[2]);
        let changed = strings(&a[6]);
        let JValue::Arr(command_items) = &a[7] else { panic!("명령 목록") };
        let commands: Vec<Vec<String>> = command_items.iter().map(strings).collect();
        let confirmations = match &a[10] {
            JValue::Null => None,
            other => Some(strings(other)),
        };
        let JValue::Arr(body_items) = &a[11] else { panic!("본문 목록") };
        let bodies: Vec<(Option<String>, String)> = body_items
            .iter()
            .map(|item| {
                let JValue::Arr(pair) = item else { panic!("본문 쌍") };
                (opt_text(&pair[0]).map(str::to_string), text(&pair[1]).to_string())
            })
            .collect();
        let input = PromptInput {
            ticket_body: opt_text(&a[1]),
            adr_refs: &adrs,
            review_ticket: opt_text(&a[3]),
            tree: Path::new(TREE),
            base: text(&a[4]),
            target: text(&a[5]),
            changed_paths: &changed,
            read_commands: &commands,
            ticket_id: opt_text(&a[8]),
            next_finding_id: opt_text(&a[9]),
            confirmation_ids: confirmations.as_deref(),
            ticket_bodies: &bodies,
            focus: opt_text(&a[12]),
            versioned_block: a[13] == JValue::Bool(true),
        };
        match build_prompt(&home, &input, os) {
            Ok(prompt) => s(&prompt),
            Err(error) => engine_raised(error),
        }
    });
}

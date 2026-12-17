//! 파이썬 대조: `tools/twoway/gen_harness_ctx_cases.py` 가 Python 판 하네스 설정 반영의 순수 규칙(JSONC·TOML 편집, 경로 표기, 같음 규칙,
//! 값 검사, 기록 항목 계산, 목표값·지울 키, 문서 합치기, opencode 대상 모델·객체 자리, 출처 한 줄, 기록 문서, 설정 풀기, 편집과 다시 읽기
//! 확인)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가 (T-1151 설계 9.6절).
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 거부는 `{"error": 글 또는 위반 목록}` 이다. 비교는 JSON 글자(한 줄 꼴)로 한다.

use pm_core::harness_ctx_rules::{
    basis_text, check_claude_confirm, check_claude_range, check_codex, check_objects, claude_window, dotted, edit_settings, entry, entry_json,
    merged, opencode_targets, parse_settings, record_document, removals, same, targets, undotted, validate, without_managed_input, Basis,
    CtxEntry, CtxHarness, CtxValue, HarnessCtxError, ModelRow,
};
use pm_core::jsonc_edit::{remove_member, set_value};
use pm_core::toml_line_edit::{first_table_header, set_top_level_integer};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};

const FIXTURE: &str = include_str!("fixtures/harness_ctx_cases.hex");
/// 자료의 묶음 이름(생성기 `GROUPS` 와 같은 차례).
const GROUPS: [&str; 17] = [
    "jsonc_set_value", "jsonc_remove_member", "toml_first_table_header", "toml_set_top_level_integer", "dotted", "same", "validate", "entry",
    "targets", "merged", "without_managed_input", "opencode_targets", "check_objects", "basis_text", "record_document", "parse", "edit",
];

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn rows() -> Vec<(&'static str, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let mut parts = line.split('\t');
            let group = parts.next().unwrap();
            let args = loads(&unhex(parts.next().unwrap())).unwrap();
            let result = loads(&unhex(parts.next().unwrap())).unwrap();
            (group, args, result)
        })
        .collect()
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

fn pairs(value: &JValue) -> &[(String, JValue)] {
    match value {
        JValue::Obj(pairs) => pairs,
        other => panic!("객체가 아니다: {other:?}"),
    }
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap()
}

fn int(value: &JValue) -> i128 {
    value.as_int().unwrap()
}

fn strings(value: &JValue) -> Vec<String> {
    items(value).iter().map(|item| text(item).to_string()).collect()
}

fn ctx_value(value: &JValue) -> CtxValue {
    match value {
        JValue::Bool(flag) => CtxValue::Bool(*flag),
        other => CtxValue::Int(int(other)),
    }
}

fn harness(value: &JValue) -> CtxHarness {
    text(value).parse().unwrap()
}

fn conf_pairs(value: &JValue) -> Vec<(String, String)> {
    items(value).iter().map(|pair| (text(&items(pair)[0]).to_string(), text(&items(pair)[1]).to_string())).collect()
}

fn optional(value: Option<&JValue>) -> Option<i128> {
    match value {
        None | Some(JValue::Null) => None,
        Some(other) => Some(int(other)),
    }
}

fn model_row(value: &JValue) -> ModelRow {
    let basis = value.get("basis").unwrap();
    let field = |key: &str| int(basis.get(key).unwrap());
    let basis = if basis.get("auto_compact_threshold").is_some() {
        Basis::Claude { model_window: field("model_window"), auto_compact_threshold: field("auto_compact_threshold") }
    } else if basis.get("percent").is_some() {
        Basis::Codex {
            context_window: field("context_window"),
            max_context_window: optional(basis.get("max_context_window")),
            model_context_window: optional(basis.get("model_context_window")),
            percent: field("percent"),
        }
    } else {
        Basis::Opencode { context: field("context"), output: field("output"), input: optional(basis.get("input")) }
    };
    ModelRow { id: text(value.get("id").unwrap()).into(), provider: text(value.get("provider").unwrap()).into(), c: int(value.get("C").unwrap()), basis }
}

fn ctx_entry(value: &JValue) -> CtxEntry {
    let field = |key: &str| int(value.get(key).unwrap());
    CtxEntry {
        models: items(value.get("models").unwrap()).iter().map(model_row).collect(),
        w: field("W"),
        c: field("C"),
        e: field("E"),
        p: field("P"),
        checkpoint: field("checkpoint"),
        precompact: field("precompact"),
        settings: value.get("settings").map(|settings| pairs(settings).iter().map(|(key, item)| (key.clone(), ctx_value(item))).collect()).unwrap_or_default(),
    }
}

fn error_of(error: HarnessCtxError) -> JValue {
    JValue::Obj(vec![("error".into(), JValue::Arr(error.violations.into_iter().map(JValue::Str).collect()))])
}

fn error_text(message: String) -> JValue {
    JValue::Obj(vec![("error".into(), JValue::Str(message))])
}

fn optional_text(value: Option<String>) -> JValue {
    value.map_or(JValue::Null, JValue::Str)
}

fn path_json(path: &[String]) -> JValue {
    JValue::Arr(path.iter().cloned().map(JValue::Str).collect())
}

fn key_targets(value: &JValue) -> Vec<(Vec<String>, CtxValue)> {
    items(value).iter().map(|pair| (strings(&items(pair)[0]), ctx_value(&items(pair)[1]))).collect()
}

fn paths(value: &JValue) -> Vec<Vec<String>> {
    items(value).iter().map(strings).collect()
}

/// 기록 항목 계산과 하네스별 설정 형식 검사(Claude 확인 조회는 그 창의 압축 기준을 P 로 돌려준다).
fn checked_entry(harness: CtxHarness, values: &[(String, String)], rows: Vec<ModelRow>) -> Result<CtxEntry, HarnessCtxError> {
    let computed = entry(harness, values, rows)?;
    match harness {
        CtxHarness::Claude => {
            let window = check_claude_range(&computed)?;
            check_claude_confirm(&computed, window, claude_window(&computed) - (window - computed.p))?;
        }
        CtxHarness::Codex => check_codex(&computed)?,
        CtxHarness::Opencode => {}
    }
    Ok(computed)
}

fn without_settings(value: JValue) -> JValue {
    match value {
        JValue::Obj(pairs) => JValue::Obj(pairs.into_iter().filter(|(key, _)| key != "settings").collect()),
        other => other,
    }
}

fn labelled(value: &JValue) -> Vec<(String, JValue)> {
    items(value).iter().map(|pair| (text(&items(pair)[0]).to_string(), items(pair)[1].clone())).collect()
}

fn actual(group: &str, args: &JValue) -> JValue {
    let arg = |index: usize| &items(args)[index];
    match group {
        "jsonc_set_value" => match set_value(text(arg(0)), &strings(arg(1)), &ctx_value(arg(2))) {
            Ok((new, old)) => JValue::Arr(vec![JValue::Str(new), optional_text(old)]),
            Err(error) => error_text(error.0),
        },
        "jsonc_remove_member" => match remove_member(text(arg(0)), &strings(arg(1))) {
            Ok((new, old)) => JValue::Arr(vec![JValue::Str(new), optional_text(old)]),
            Err(error) => error_text(error.0),
        },
        "toml_first_table_header" => {
            let source = text(arg(0));
            first_table_header(source).map_or(JValue::Null, |range| {
                JValue::Arr(vec![JValue::Str(source[..range.start].into()), JValue::Str(source[range].into())])
            })
        }
        "toml_set_top_level_integer" => {
            let (new, old) = set_top_level_integer(text(arg(0)), text(arg(1)), int(arg(2)));
            JValue::Arr(vec![JValue::Str(new), optional_text(old)])
        }
        "dotted" => match arg(0) {
            JValue::Str(notation) => JValue::Arr(undotted(notation).into_iter().map(JValue::Str).collect()),
            path => {
                let shown = dotted(&strings(path));
                let back = path_json(&undotted(&shown));
                JValue::Arr(vec![JValue::Str(shown), back])
            }
        },
        "same" => JValue::Bool(same((*arg(0) == JValue::Bool(true)).then_some(arg(1)), ctx_value(arg(2)))),
        "validate" => {
            let present: Vec<CtxHarness> = items(arg(1)).iter().map(harness).collect();
            validate(&conf_pairs(arg(0)), &present).map_or_else(error_of, |()| JValue::Arr(Vec::new()))
        }
        "entry" => match checked_entry(harness(arg(0)), &conf_pairs(arg(1)), items(arg(2)).iter().map(model_row).collect()) {
            Ok(computed) => without_settings(entry_json(&computed)),
            Err(error) => error_of(error),
        },
        "targets" => {
            let entries: Vec<(CtxHarness, CtxEntry)> = items(arg(0)).iter().map(|pair| (harness(&items(pair)[0]), ctx_entry(&items(pair)[1]))).collect();
            let found = targets(&entries);
            let shown = found
                .iter()
                .map(|(relpath, keys)| {
                    let keys = keys.iter().map(|(path, value)| JValue::Arr(vec![path_json(path), value.to_json()])).collect();
                    JValue::Arr(vec![JValue::Str(relpath.to_string()), JValue::Arr(keys)])
                })
                .collect();
            let removed = removals(&found)
                .into_iter()
                .map(|(relpath, paths)| JValue::Arr(vec![JValue::Str(relpath.into()), JValue::Arr(paths.iter().map(|path| path_json(path)).collect())]))
                .collect();
            JValue::Arr(vec![JValue::Arr(shown), JValue::Arr(removed)])
        }
        "merged" => {
            let documents: Vec<&JValue> = items(arg(0)).iter().collect();
            merged(&documents)
        }
        "without_managed_input" => without_managed_input(arg(0)),
        "check_objects" => check_objects(text(arg(0)), arg(1)).map_or_else(error_of, |()| JValue::Null),
        "opencode_targets" => {
            let (project, global) = (labelled(arg(0)), labelled(arg(1)));
            let borrow = |documents: &[(String, JValue)]| -> Vec<(String, JValue)> { documents.to_vec() };
            let project: Vec<(String, &JValue)> = project.iter().map(|(label, document)| (label.clone(), document)).collect();
            let global_owned = borrow(&global);
            let global: Vec<(String, &JValue)> = global_owned.iter().map(|(label, document)| (label.clone(), document)).collect();
            match opencode_targets(&project, &global) {
                Ok(order) => JValue::Arr(order.into_iter().map(|(provider, model)| JValue::Arr(vec![JValue::Str(provider), JValue::Str(model)])).collect()),
                Err(error) => error_of(error),
            }
        }
        "basis_text" => JValue::Str(basis_text(&model_row(arg(0)))),
        "record_document" => {
            let entries: Vec<(CtxHarness, CtxEntry)> = items(arg(2)).iter().map(|pair| (harness(&items(pair)[0]), ctx_entry(&items(pair)[1]))).collect();
            let mut payload = dumps(&record_document(&conf_pairs(arg(0)), text(arg(1)), &entries), JsonLayout::Indent2);
            payload.push('\n');
            JValue::Str(payload)
        }
        "parse" => parse_settings(text(arg(0)), text(arg(1))).unwrap_or_else(error_of),
        "edit" => match edit_settings(text(arg(0)), text(arg(1)), &key_targets(arg(2)), &paths(arg(3))) {
            Ok((new, lines)) => JValue::Arr(vec![JValue::Str(new), JValue::Arr(lines.into_iter().map(JValue::Str).collect())]),
            Err(error) => error_of(error),
        },
        other => panic!("모르는 묶음 {other}"),
    }
}

/// 묶음마다 Rust 결과가 Python 결과와 JSON 글자로 같고, 자료에 0건인 묶음이 없다.
#[test]
fn rust_matches_python_rules() {
    let rows = rows();
    let mut failures = Vec::new();
    for group in GROUPS {
        assert!(rows.iter().any(|(name, _, _)| *name == group), "자료에 0건인 묶음: {group}");
    }
    for (group, args, expected) in &rows {
        assert!(GROUPS.contains(group), "모르는 묶음 {group}");
        let found = actual(group, args);
        let (want, got) = (dumps(expected, JsonLayout::Compact), dumps(&found, JsonLayout::Compact));
        let same_value = want == got;
        if !same_value {
            failures.push(format!("{group} {}\n  python {want}\n  rust   {got}", dumps(args, JsonLayout::Compact)));
        }
    }
    assert!(failures.is_empty(), "{} 사례 다름:\n{}", failures.len(), failures.join("\n"));
}

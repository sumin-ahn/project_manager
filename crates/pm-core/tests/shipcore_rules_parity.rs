//! 파이썬 대조: `tools/twoway/gen_shipcore_rules_cases.py` 가 Python 판 출하 핵심 순수 규칙(그리기·중화·채우기·누출, 카드 하네스,
//! local.conf 값, 평탄 명령·codex 상세, manifest 글 규칙, 하네스 고르기, lite 고르기, 표)을 입력마다 돌려 적은 결과와 Rust 결과가
//! 같은가. 합친 manifest 절 머리의 명령 이름은 지금 표기(`pm import/pm update`)로 맞췄다.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 `[함수 이름, 인자…]`, Python 예외는
//! `{"raise": 이름, "message": 글}` 이다. 카드 추론 값의 허용집합은 claude·codex 정적 표와 opencode 의 "모델 값 없음" 거절만
//! 쓴다(자료는 opencode 모델 목록을 조회하지 않는다). 파일에서 읽는 Python 함수의 입력 글은 범용 개행으로 바꿔 넘긴다.

use pm_core::conf_schema::REASONING_ALLOWED;
use pm_core::install_rules::{
    lite_selection, parse_harness_selection, Weight, FREE_FORM_TOKENS, HARNESS_ALL, HARNESS_TEMPLATE_DIRS, INSTANCE_OWNED_ADAPTER_FILES,
    LITE_SUFFIX, REGISTERED_HARNESSES,
};
use pm_core::manifest_rules::{
    core_manifest_paths, dest_relpath_for, extract_added_harness_block, manifest_entry_line, manifest_marker_key, manifest_owner_index,
    merge_manifest_texts, notation_template_map, parse_manifest_text, path_owned_by, strip_added_harness_block, ManifestEntry,
    ADDED_HARNESS_MANIFEST_BEGIN, ADDED_HARNESS_MANIFEST_END, MANIFEST_SELF_REL,
};
use pm_core::markdown_text::normalized_newlines;
use pm_core::render_rules::{
    assert_no_leak, card_adapter_dir, card_harness_from_path, codex_operational_skill_name, delegate_harness_conf_keys,
    delegate_harness_from_local_conf, fill_operational, flat_command_skill_name, local_conf_operational_map, neutralize_delegate_model_todo,
    neutralize_model_todo, operational_from_local_conf, operational_keys, render_adapter, render_codex_operational_detail,
    render_flat_command_reference, render_full_text, unused_delegate_profiles, Draw, DrawKind, ReasoningLookupError, RenderError,
    RenderInput, CARD_FIELD_TOKEN_PREFIXES, CARD_HARNESS_BY_ADAPTER_DIR, DELEGATE_MODEL_CONF_KEYS,
};
use pm_core::shipped_rules::{COPY_EXCLUDE_DIR_NAMES, COPY_EXCLUDE_RELPATHS};
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyjson::{loads, JValue};

const FIXTURE: &str = include_str!("fixtures/shipcore_rules_cases.hex");
const GROUPS: [&str; 10] = ["constants", "card", "neutralize", "fill", "render", "conf", "minimal", "manifest", "harness", "lite"];
/// 원본 표기가 없을 때 쓰는 합성 이름(`_render_text` 자료의 원본 파일 이름).
const RENDER_TEXT_SOURCE: &str = "card.md";

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

fn all_rows() -> Vec<(String, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            assert_eq!(parts.len(), 3, "자료 줄 꼴: {line}");
            assert!(GROUPS.contains(&parts[0]), "모르는 묶음: {}", parts[0]);
            (parts[0].to_string(), loads(&unhex(parts[1])).unwrap(), loads(&unhex(parts[2])).unwrap())
        })
        .collect()
}

fn rows(group: &str) -> Vec<(JValue, JValue)> {
    all_rows().into_iter().filter(|(name, _, _)| name == group).map(|(_, args, want)| (args, want)).collect()
}

// ── JSON 꼴 ──

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아니다: {value:?}"))
}

fn opt(value: &JValue) -> Option<&str> {
    match value {
        JValue::Null => None,
        other => Some(text(other)),
    }
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

fn boolean(value: &JValue) -> bool {
    match value {
        JValue::Bool(flag) => *flag,
        other => panic!("참거짓이 아니다: {other:?}"),
    }
}

fn strings(value: &JValue) -> Vec<String> {
    items(value).iter().map(|item| text(item).to_string()).collect()
}

fn pairs_arg(value: &JValue) -> Vec<(String, String)> {
    items(value).iter().map(|pair| (text(&items(pair)[0]).to_string(), text(&items(pair)[1]).to_string())).collect()
}

fn s(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn o(value: Option<&str>) -> JValue {
    value.map_or(JValue::Null, s)
}

fn list<I: IntoIterator<Item = JValue>>(values: I) -> JValue {
    JValue::Arr(values.into_iter().collect())
}

fn strs<S: AsRef<str>>(values: &[S]) -> JValue {
    list(values.iter().map(|value| s(value.as_ref())))
}

fn pairs<A: AsRef<str>, B: AsRef<str>>(values: &[(A, B)]) -> JValue {
    list(values.iter().map(|(a, b)| list([s(a.as_ref()), s(b.as_ref())])))
}

fn raised(name: &str, message: &str) -> JValue {
    JValue::Obj(vec![("raise".to_string(), s(name)), ("message".to_string(), s(message))])
}

fn render_result(result: Result<String, RenderError>) -> JValue {
    match result {
        Ok(out) => s(&out),
        Err(error) => raised(error.type_name(), &error.to_string()),
    }
}

fn entry_of(value: &JValue) -> ManifestEntry {
    let parts = items(value);
    ManifestEntry { path: text(&parts[0]).to_string(), render: boolean(&parts[1]), target_owned: boolean(&parts[2]), source_rel: opt(&parts[3]).map(str::to_string) }
}

fn entry_json(entry: &ManifestEntry) -> JValue {
    list([s(&entry.path), JValue::Bool(entry.render), JValue::Bool(entry.target_owned), o(entry.source_rel.as_deref())])
}

/// 하네스 계약의 정적 부분 — claude·codex 는 표, opencode 는 모델 값이 없을 때 거절(그 밖의 조회는 자료에 없다).
fn static_reasoning(harness: &str, model: Option<&str>) -> Result<Vec<String>, ReasoningLookupError> {
    if let Some((_, values)) = REASONING_ALLOWED.iter().find(|(name, _)| *name == harness) {
        return Ok(values.iter().map(|value| value.to_string()).collect());
    }
    assert!(py_strip(model.unwrap_or("")).is_empty(), "자료는 {harness} 모델 목록을 조회하지 않는다");
    Err(ReasoningLookupError::Contract(format!(
        "{harness} 추론 강도는 모델마다 다르다 — 모델 값이 없어 허용집합을 정할 수 없다. 같은 프로필의 모델을 채운다."
    )))
}

fn check(group: &str, run: impl Fn(&str, &[JValue]) -> JValue) {
    let mut failures = Vec::new();
    let found = rows(group);
    for (input, want) in &found {
        let args = items(input);
        let got = run(text(&args[0]), &args[1..]);
        if &got != want {
            failures.push(format!("{input:?}\n  Python: {want:?}\n  Rust:   {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{group} {}건 다름(전체 {}):\n{}", failures.len(), found.len(), failures.iter().take(5).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn every_bundle_has_rows() {
    let all = all_rows();
    for group in GROUPS {
        assert!(all.iter().any(|(name, _, _)| name == group), "{group} 묶음 0건");
    }
}

#[test]
fn constants_match_python() {
    check("constants", |name, _| match name {
        "DELEGATE_MODEL_CONF_KEYS" => pairs(&DELEGATE_MODEL_CONF_KEYS),
        "CARD_FIELD_TOKEN_PREFIXES" => list(CARD_FIELD_TOKEN_PREFIXES.iter().map(|(dir, fields)| list([s(dir), pairs(fields)]))),
        "CARD_HARNESS_BY_ADAPTER_DIR" => pairs(&CARD_HARNESS_BY_ADAPTER_DIR),
        "DELEGATE_HARNESS_CONF_KEYS" => pairs(&delegate_harness_conf_keys()),
        "OPERATIONAL_KEYS" => strs(&operational_keys()),
        "local_conf_operational_map" => pairs(&local_conf_operational_map()),
        "HARNESS_TEMPLATE_DIRS" => list(HARNESS_TEMPLATE_DIRS.iter().map(|(name, dirs)| list([s(name), strs(dirs)]))),
        "REGISTERED_HARNESSES" => strs(&REGISTERED_HARNESSES),
        "HARNESS_ALL" => s(HARNESS_ALL),
        "WEIGHT_CHOICES" => strs(&[Weight::Full.name(), Weight::Lite.name()]),
        "LITE_SUFFIX" => s(LITE_SUFFIX),
        "FREE_FORM_TOKENS" => strs(&FREE_FORM_TOKENS),
        "INSTANCE_OWNED_ADAPTER_FILES" => list(INSTANCE_OWNED_ADAPTER_FILES.iter().map(|(name, files)| list([s(name), strs(files)]))),
        "ADDED_HARNESS_MANIFEST" => strs(&[ADDED_HARNESS_MANIFEST_BEGIN, ADDED_HARNESS_MANIFEST_END]),
        "MANIFEST_SELF_REL" => s(MANIFEST_SELF_REL),
        "COPY_EXCLUDE_DIR_NAMES" => {
            let mut names = COPY_EXCLUDE_DIR_NAMES;
            names.sort();
            strs(&names)
        }
        "COPY_EXCLUDE_RELPATHS" => strs(&COPY_EXCLUDE_RELPATHS),
        other => panic!("모르는 표: {other}"),
    });
}

#[test]
fn card_harness_matches_python() {
    check("card", |name, args| match name {
        "card_harness_from_path" => o(card_harness_from_path(opt(&args[0]))),
        "card_adapter_dir" => o(card_adapter_dir(opt(&args[0]))),
        "unused_delegate_profiles" => pairs(&unused_delegate_profiles(opt(&args[0]), &pairs_arg(&args[1]))),
        other => panic!("모르는 이름: {other}"),
    });
}

#[test]
fn neutralize_matches_python() {
    check("neutralize", |name, args| {
        let (out, marked) = match name {
            "neutralize_model_todo" => neutralize_model_todo(text(&args[0])),
            "neutralize_delegate_model_todo" => {
                neutralize_delegate_model_todo(text(&args[0]), &strings(&args[1]), &pairs_arg(&args[2]), opt(&args[3]))
            }
            other => panic!("모르는 이름: {other}"),
        };
        list([s(&out), JValue::Bool(marked)])
    });
}

#[test]
fn fill_and_leak_match_python() {
    check("fill", |name, args| match name {
        "fill_operational" => {
            let (out, empty) = fill_operational(text(&args[0]), &pairs_arg(&args[1]));
            list([s(&out), strs(&empty)])
        }
        "assert_no_leak" => match assert_no_leak(text(&args[0]), opt(&args[1]), &strings(&args[2])) {
            Ok(()) => JValue::Null,
            Err(error) => raised("RenderLeakError", &error.0),
        },
        other => panic!("모르는 이름: {other}"),
    });
}

fn template_dirs_arg(value: &JValue) -> Option<Vec<String>> {
    match value {
        JValue::Null => None,
        JValue::Str(dir) => Some(vec![dir.clone()]),
        other => Some(strings(other)),
    }
}

#[test]
fn render_matches_python() {
    check("render", |name, args| match name {
        "render_adapter" => {
            let operational = pairs_arg(&args[1]);
            let empty = strings(&args[2]);
            let dirs = template_dirs_arg(&args[3]);
            let harness = pairs_arg(&args[5]);
            let skills = strings(&args[7]);
            let input = RenderInput {
                operational: &operational,
                empty_keys: &empty,
                template_dirs: dirs.as_deref(),
                source: opt(&args[4]),
                delegate_harness: &harness,
                card_path: opt(&args[6]),
                skill_names: &skills,
                check_reasoning: boolean(&args[8]),
            };
            render_result(render_adapter(text(&args[0]), &input, &mut static_reasoning))
        }
        "render_text" => {
            let draw = Draw {
                kind: DrawKind::Full,
                notation: template_dirs_arg(&args[2]),
                flat_command: opt(&args[3]).map(str::to_string),
                codex_detail: opt(&args[4]).map(|skill| codex_skill(skill)),
            };
            let skills = strings(&args[6]);
            let source = normalized_newlines(text(&args[0]));
            render_result(render_full_text(&source, RENDER_TEXT_SOURCE, &pairs_arg(&args[1]), &draw, opt(&args[5]), true, &skills, &mut static_reasoning))
        }
        other => panic!("모르는 이름: {other}"),
    });
}

/// 자료의 codex 상세 스킬 이름을 `Draw` 의 정적 이름으로.
fn codex_skill(skill: &str) -> &'static str {
    ["pm-dev-delegate", "pm-review"].into_iter().find(|known| *known == skill).unwrap_or_else(|| panic!("모르는 codex 상세: {skill}"))
}

#[test]
fn conf_values_match_python() {
    check("conf", |name, args| match name {
        "operational_from_local_conf" => {
            let (operational, empty) = operational_from_local_conf(&pairs_arg(&args[0]));
            list([pairs(&operational), strs(&empty)])
        }
        "delegate_harness_from_local_conf" => pairs(&delegate_harness_from_local_conf(&pairs_arg(&args[0]))),
        other => panic!("모르는 이름: {other}"),
    });
}

#[test]
fn minimal_rewrites_match_python() {
    check("minimal", |name, args| match name {
        "flat_command_skill_name" => o(flat_command_skill_name(text(&args[0])).as_deref()),
        "render_flat_command_reference" => render_result(render_flat_command_reference(text(&args[0]), text(&args[1]))),
        "codex_operational_skill_name" => o(codex_operational_skill_name(text(&args[0]))),
        "render_codex_operational_detail" => render_result(render_codex_operational_detail(text(&args[0]), text(&args[1]))),
        other => panic!("모르는 이름: {other}"),
    });
}

fn manifest_texts(value: &JValue) -> Vec<(String, String)> {
    items(value).iter().map(|pair| (text(&items(pair)[0]).to_string(), normalized_newlines(text(&items(pair)[1])))).collect()
}

#[test]
fn manifest_rules_match_python() {
    check("manifest", |name, args| match name {
        "parse_manifest_text" => list(parse_manifest_text(&normalized_newlines(text(&args[0]))).iter().map(entry_json)),
        "merge_manifest_texts" => {
            let texts = manifest_texts(&args[0]);
            let refs: Vec<(&str, &str)> = texts.iter().map(|(name, body)| (name.as_str(), body.as_str())).collect();
            match merge_manifest_texts(&refs) {
                Ok(merged) => JValue::Obj(vec![
                    ("entries".to_string(), list(merged.entries.iter().map(entry_json))),
                    ("text".to_string(), s(&merged.text)),
                    ("conflicts".to_string(), strs(&merged.conflicts)),
                ]),
                Err(error) => raised("값 오류", &error.to_string()),
            }
        }
        "notation_template_map" => {
            let texts = manifest_texts(&args[0]);
            let parsed: Vec<(String, Vec<ManifestEntry>)> = texts.iter().map(|(name, body)| (name.clone(), parse_manifest_text(body))).collect();
            let refs: Vec<(&str, &[ManifestEntry])> = parsed.iter().map(|(name, entries)| (name.as_str(), entries.as_slice())).collect();
            list(notation_template_map(&refs).into_iter().map(|(rel, names)| list([s(&rel), strs(&names)])))
        }
        "manifest_entry_line" => s(&manifest_entry_line(&entry_of(&args[0]))),
        "manifest_marker_key" => {
            let entry = entry_of(&args[0]);
            let (render, owned, source) = manifest_marker_key(&entry);
            list([JValue::Bool(render), JValue::Bool(owned), o(source)])
        }
        "extract_added_harness_block" => o(extract_added_harness_block(text(&args[0])).as_deref()),
        "strip_added_harness_block" => s(&strip_added_harness_block(text(&args[0]))),
        "core_manifest_paths" => strs(&core_manifest_paths(text(&args[0])).into_iter().collect::<Vec<_>>()),
        "path_owned_by" => {
            let owners = strings(&args[1]);
            JValue::Bool(path_owned_by(text(&args[0]), &owners.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        "dest_relpath_for" => s(&dest_relpath_for(text(&args[0]), boolean(&args[1]))),
        "manifest_owner_index" => {
            let manifest: Vec<ManifestEntry> =
                strings(&args[0]).into_iter().map(|path| ManifestEntry { path, render: false, target_owned: false, source_rel: None }).collect();
            manifest_owner_index(&manifest, text(&args[1]), boolean(&args[2])).map_or(JValue::Null, |index| JValue::Int(index as i128))
        }
        other => panic!("모르는 이름: {other}"),
    });
}

#[test]
fn harness_selection_matches_python() {
    check("harness", |name, args| match name {
        "parse_harness_selection" => match parse_harness_selection(text(&args[0])) {
            Ok(selected) => strs(&selected),
            Err(error) => raised("값 오류", &error.to_string()),
        },
        other => panic!("모르는 이름: {other}"),
    });
}

#[test]
fn lite_selection_matches_python() {
    check("lite", |name, args| match name {
        "lite_selection" => {
            let rels = strings(&args[0]);
            let refs: Vec<&str> = rels.iter().map(String::as_str).collect();
            let weight = match text(&args[1]) {
                "full" => Weight::Full,
                "lite" => Weight::Lite,
                other => panic!("모르는 무게: {other}"),
            };
            list(lite_selection(&refs, weight).into_iter().map(|(dest, rel)| list([s(&dest), s(rel)])))
        }
        other => panic!("모르는 이름: {other}"),
    });
}

//! 파이썬 대조: `tools/twoway/gen_drules_cases.py` 가 Python 판 묶음·종결 순수 규칙(R4-01)을 입력마다 돌린 결과와 Rust 판
//! 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 `[인자 목록, 키워드 인자 객체]` 이고 결과는
//! `json.dumps(ensure_ascii=False, separators=(",", ":"))` 꼴이다. 묶음마다 시험 하나가 그 묶음 줄을 모두 대조하고,
//! `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::{
    cluster_rules, conf_schema, finish_rules as finish, identity_args,
};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};

const FIXTURE: &str = include_str!("fixtures/drules_cases.hex");
const BUNDLES: [&str; 5] = ["const", "cluster", "conf", "finish", "identity"];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`.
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

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s(text: Option<impl Into<String>>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn pairs<A: AsRef<str>, B: AsRef<str>>(items: &[(A, B)]) -> JValue {
    JValue::Arr(items.iter().map(|(a, b)| JValue::Arr(vec![s(a.as_ref()), s(b.as_ref())])).collect())
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    JValue::Obj(vec![("raise".into(), s(name)), ("text".into(), s(text.to_string()))])
}

/// 입력 한 칸.
struct Args<'a> {
    positional: &'a [JValue],
    keywords: &'a JValue,
}

impl<'a> Args<'a> {
    fn at(&self, index: usize) -> &'a JValue {
        &self.positional[index]
    }
    fn text(&self, index: usize) -> &'a str {
        self.at(index).as_str().expect("글 인자")
    }
    fn keyword(&self, key: &str) -> Option<&'a JValue> {
        self.keywords.get(key)
    }
    fn keyword_text(&self, key: &str) -> &'a str {
        self.keyword(key).and_then(JValue::as_str).expect("글 키워드")
    }
    fn keyword_count(&self, key: &str) -> usize {
        self.keyword(key).and_then(JValue::as_int).map(|n| usize::try_from(n).expect("개수")).expect("개수 키워드")
    }
    /// `{"yaml": 글}` 인자를 읽은 문서(Python `yaml.safe_load(text) or {}`).
    fn yaml(&self, index: usize) -> Value {
        safe_load(self.at(index).get("yaml").and_then(JValue::as_str).expect("yaml 인자")).expect("자료의 YAML 은 두 판 모두 읽힌다")
    }
}

fn list_pairs(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Arr(items) => items
            .iter()
            .map(|item| match item {
                JValue::Arr(pair) if pair.len() == 2 => (pair[0].as_str().expect("키").to_string(), pair[1].as_str().expect("값").to_string()),
                other => panic!("쌍이 아님: {other:?}"),
            })
            .collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

/// 상수 줄의 Rust 값(Python 값의 JSON 꼴).
fn constant(name: &str) -> Option<JValue> {
    let text = |value: &str| Some(s(value));
    match name {
        "cluster_rules::CLUSTER_BRANCH_PREFIX" => text(cluster_rules::CLUSTER_BRANCH_PREFIX),
        "cluster_rules::CLUSTER_MEMBER_REJECT_STATUSES" => Some(strings(&cluster_rules::CLUSTER_MEMBER_REJECT_STATUSES)),
        "cluster_rules::CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT" => Some(JValue::Int(cluster_rules::CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT as i128)),
        "conf_schema::PROGRESS_SIGNAL_EVENT_STREAM" => text(conf_schema::PROGRESS_SIGNAL_EVENT_STREAM),
        "conf_schema::PROGRESS_SIGNAL_PLAINTEXT" => text(conf_schema::PROGRESS_SIGNAL_PLAINTEXT),
        "conf_schema::PROGRESS_SIGNAL_NONE" => text(conf_schema::PROGRESS_SIGNAL_NONE),
        "conf_schema::PROGRESS_SIGNAL_KINDS" => Some(strings(&conf_schema::PROGRESS_SIGNAL_KINDS)),
        "delegate_prompt_rules::pm_review_fix_scope_notice()" => Some(s(pm_core::review_contract::pm_review_fix_scope_notice())),
        "identity_args::NO_WORK_FOLDER_FIX" => text(identity_args::NO_WORK_FOLDER_FIX),
        _ => None,
    }
}

/// 함수 줄의 Rust 결과. 모르는 이름이면 None.
fn call(name: &str, args: &Args) -> Option<JValue> {
    Some(match name {
        "cluster_rules::cluster_name_of" => s(cluster_rules::cluster_name_of(args.text(0))),
        "cluster_rules::cluster_branch_name" => s(cluster_rules::cluster_branch_name(args.text(0))),
        "cluster_rules::is_auto_cluster_id" => opt_s(cluster_rules::is_auto_cluster_id(args.text(0))),
        "cluster_rules::validate_cluster_name" => opt_s(cluster_rules::validate_cluster_name(args.text(0))),
        "conf_schema::platform_test_commands" => match conf_schema::platform_test_commands(&list_pairs(args.at(0))) {
            Ok(resolved) => pairs(&resolved),
            Err(error) => raised(conf_schema::PlatformCommandsError::TYPE_NAME, error),
        },
        "finish_rules::parse_utc_iso" => match finish::parse_utc_iso(args.text(0)) {
            None => JValue::Null,
            Some(stamp) => {
                let fraction = if stamp.microsecond == 0 { String::new() } else { format!(".{:06}", stamp.microsecond) };
                let iso = format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}+00:00",
                    stamp.year, stamp.month, stamp.day, stamp.hour, stamp.minute, stamp.second
                );
                JValue::Obj(vec![("iso".into(), s(iso))])
            }
        },
        "finish_rules::clean_touches" => match finish::clean_touches(args.yaml(0).get("touches")) {
            Ok(touches) => strings(&touches),
            Err(error) => raised(finish::TouchesValueError::TYPE_NAME, error),
        },
        "finish_rules::close_tree_ambiguous" => {
            s(finish::close_tree_ambiguous(args.keyword_text("branch"), args.keyword_count("count"), args.keyword_text("trees")))
        }
        "identity_args::no_work_folder_fix" => s(identity_args::no_work_folder_fix()),
        _ => return None,
    })
}

/// 줄 하나의 Rust 결과 글. 모르는 이름이면 오류 글.
fn rust_result(bundle: &str, name: &str, input: &str) -> Result<String, String> {
    if bundle == "const" {
        return constant(name).map(|value| compact(&value)).ok_or_else(|| format!("모르는 상수 {name}"));
    }
    let parsed = loads(input).map_err(|error| format!("입력 JSON: {error}"))?;
    let JValue::Arr(parts) = &parsed else { return Err("입력이 목록이 아님".into()) };
    let JValue::Arr(positional) = &parts[0] else { return Err("인자가 목록이 아님".into()) };
    let args = Args { positional, keywords: &parts[1] };
    call(name, &args).map(|value| compact(&value)).ok_or_else(|| format!("모르는 함수 {name}"))
}

/// `bundle` 줄을 모두 대조해 (줄 수, 불일치 글) 을 돌려준다.
fn check(bundle: &str) -> (usize, Vec<String>) {
    let mut count = 0;
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 4, "{}번째 줄의 칸 수", index + 1);
        if parts[0] != bundle {
            continue;
        }
        count += 1;
        let (input, want) = (unhex(parts[2]), unhex(parts[3]));
        match rust_result(bundle, parts[1], &input) {
            Ok(got) if got == want => {}
            Ok(got) => failures.push(format!("{}번째 줄 {} {input}\n  Python: {want}\n  Rust:   {got}", index + 1, parts[1])),
            Err(message) => failures.push(format!("{}번째 줄 {} {input}\n  Rust 오류: {message}", index + 1, parts[1])),
        }
    }
    (count, failures)
}

fn assert_bundle(bundle: &str) {
    let (count, failures) = check(bundle);
    assert!(count > 0, "{bundle} 묶음 0줄");
    assert!(failures.is_empty(), "{bundle} {}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn every_bundle_has_rows() {
    let mut counts = std::collections::BTreeMap::new();
    for line in FIXTURE.lines() {
        let bundle = line.split('\t').next().unwrap_or_default();
        assert!(BUNDLES.contains(&bundle), "묶음 목록 밖 줄: {bundle}");
        *counts.entry(bundle).or_insert(0usize) += 1;
    }
    for bundle in BUNDLES {
        assert!(counts.get(bundle).copied().unwrap_or(0) > 0, "{bundle} 묶음 0줄");
    }
}

#[test]
fn const_rows_match_python() {
    assert_bundle("const");
}

#[test]
fn cluster_rows_match_python() {
    assert_bundle("cluster");
}

#[test]
fn conf_rows_match_python() {
    assert_bundle("conf");
}

#[test]
fn finish_rows_match_python() {
    assert_bundle("finish");
}

#[test]
fn identity_rows_match_python() {
    assert_bundle("identity");
}

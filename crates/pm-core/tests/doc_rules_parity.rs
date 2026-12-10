//! 파이썬 대조: `tools/twoway/gen_doc_rules_cases.py` 가 Python 판 문서 검사의 순수 규칙(covers 글롭, 날짜, 본문 이력 lead-in,
//! coverage 산문, manifest 줄)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. Rust 결과를 Python `json.dumps(..., ensure_ascii=False,
//! separators=(",", ":"))` 와 같은 글로 만들어 결과 글과 맞댄다. pm-infra 함수 몫 묶음(`INFRA_GROUPS`)은 pm-infra 단위 시험
//! (`freshness_lint::tests::doc_rules_fixture_infra_groups`)이 같은 파일로 대조하고, 이 시험은 그 밖의 모든 줄을 대조했는지와
//! 묶음 이름이 두 목록 밖에 없는지를 본다.

use pm_core::doc_coverage_rules::{claim_intent_count, claim_values, has_engine_coverage_context, numeric_coverage_prose};
use pm_core::doc_pages::{
    covers_glob_pathspec, escape_glob_literals, history_detail, history_leadins, is_supported_covers_glob,
    markdown_without_fenced_code, page_slug, parse_commit_date, parse_updated_date, path_matches_covers, wikilink_targets,
};
use pm_core::manifest_rules::{empty_shipping_inventory_text, parse_manifest_line, remap_to_dest, source_root_rel};
use pm_pycompat::pydate::{date_fromisoformat, PyDate};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};
use std::path::Path;

const FIXTURE: &str = include_str!("fixtures/doc_rules_cases.hex");
const CORE_GROUPS: [&str; 20] = [
    "covers_glob_pathspec",
    "is_supported_covers_glob",
    "escape_glob_literals",
    "path_matches_covers",
    "parse_updated_date",
    "parse_commit_date",
    "date_fromisoformat",
    "page_slug",
    "markdown_without_fenced_code",
    "wikilink_targets",
    "history_leadins",
    "history_detail",
    "claim_values",
    "claim_intent_count",
    "numeric_coverage_prose",
    "has_engine_coverage_context",
    "parse_manifest_line",
    "remap_to_dest",
    "source_root_rel",
    "empty_shipping_inventory_text",
];
/// pm-infra 단위 시험이 대조하는 묶음.
const INFRA_GROUPS: [&str; 5] = ["is_hex_sha", "unverifiable_sha_reason", "owner_reason", "upstream_kind", "expanduser"];

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

struct Row {
    line: usize,
    group: String,
    args: Vec<JValue>,
    result: String,
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let mut fields = line.split('\t');
            let group = fields.next().unwrap().to_string();
            let JValue::Arr(args) = loads(&unhex(fields.next().unwrap())).unwrap() else { panic!("{}번 줄 입력", index + 1) };
            let result = unhex(fields.next().unwrap());
            Row { line: index + 1, group, args, result }
        })
        .collect()
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
}

fn texts(value: &JValue) -> Vec<String> {
    let JValue::Arr(items) = value else { panic!("목록이 아님: {value:?}") };
    items.iter().map(|item| text(item).to_string()).collect()
}

fn flag(value: &JValue) -> bool {
    matches!(value, JValue::Bool(true))
}

// ── Python json.dumps 와 같은 글 ──

fn null() -> String {
    "null".into()
}

fn boolean(value: bool) -> String {
    (if value { "true" } else { "false" }).into()
}

fn string(value: &str) -> String {
    dumps_str(value)
}

fn optional(value: Option<String>) -> String {
    value.as_deref().map_or_else(null, string)
}

fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

fn strings(items: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    list(items.into_iter().map(|item| string(item.as_ref())))
}

fn date(value: Option<PyDate>) -> String {
    optional(value.map(|d| format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)))
}

/// 줄 하나의 Rust 결과 글(맡은 묶음이 아니면 None).
fn rust(row: &Row) -> Option<String> {
    let a = &row.args;
    Some(match row.group.as_str() {
        "covers_glob_pathspec" => optional(covers_glob_pathspec(text(&a[0]))),
        "is_supported_covers_glob" => boolean(is_supported_covers_glob(text(&a[0]))),
        "escape_glob_literals" => string(&escape_glob_literals(text(&a[0]))),
        "path_matches_covers" => boolean(path_matches_covers(text(&a[0]), &texts(&a[1]))),
        "parse_updated_date" => {
            let document = safe_load(text(&a[0])).unwrap();
            date(parse_updated_date(document.get("updated").unwrap_or(&Value::Null)))
        }
        "parse_commit_date" => date(parse_commit_date(text(&a[0]))),
        "date_fromisoformat" => date(date_fromisoformat(text(&a[0]))),
        "page_slug" => string(&page_slug(Path::new(text(&a[0])))),
        "markdown_without_fenced_code" => string(&markdown_without_fenced_code(text(&a[0]))),
        "wikilink_targets" => {
            let mut targets: Vec<String> = wikilink_targets(text(&a[0])).into_iter().collect();
            targets.sort();
            strings(targets)
        }
        "history_leadins" => strings(history_leadins(text(&a[0]))),
        "history_detail" => string(&history_detail(&texts(&a[0]))),
        "claim_values" => strings(claim_values(text(&a[0]))),
        "claim_intent_count" => claim_intent_count(text(&a[0])).to_string(),
        "numeric_coverage_prose" => boolean(numeric_coverage_prose(text(&a[0]))),
        "has_engine_coverage_context" => boolean(has_engine_coverage_context(text(&a[0]))),
        "parse_manifest_line" => match parse_manifest_line(text(&a[0])) {
            None => null(),
            Some(entry) => list([
                string(&entry.path),
                boolean(entry.render),
                boolean(entry.target_owned),
                optional(entry.source_rel.clone()),
            ]),
        },
        "source_root_rel" => string(source_root_rel(&parse_manifest_line(text(&a[0])).expect("항목 줄"))),
        "remap_to_dest" => string(&remap_to_dest(text(&a[0]), text(&a[1]), text(&a[2]))),
        "empty_shipping_inventory_text" => string(&empty_shipping_inventory_text(text(&a[0]), text(&a[1]), flag(&a[2]))),
        _ => return None,
    })
}

#[test]
fn doc_rules_match_python() {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for row in rows() {
        let Some(got) = rust(&row) else { continue };
        checked += 1;
        if got != row.result {
            failures.push(format!("{}번 줄 {} {:?}\n  Rust   {got}\n  Python {}", row.line, row.group, row.args, row.result));
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

/// 모든 줄이 알려진 묶음이고 묶음 스물다섯이 모두 있으며, pm-core 묶음의 모든 줄이 이 시험의 대조를 지난다.
#[test]
fn every_fixture_row_is_checked() {
    let rows = rows();
    for group in CORE_GROUPS.iter().chain(&INFRA_GROUPS) {
        assert!(rows.iter().any(|row| row.group == *group), "0행 묶음: {group}");
    }
    for row in &rows {
        let core = CORE_GROUPS.contains(&row.group.as_str());
        assert!(core || INFRA_GROUPS.contains(&row.group.as_str()), "{}번 줄 모르는 묶음 {}", row.line, row.group);
        assert_eq!(rust(row).is_some(), core, "{}번 줄 {}", row.line, row.group);
    }
}

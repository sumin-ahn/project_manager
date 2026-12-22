//! 파이썬 대조: `tools/twoway/gen_lint_rules_cases.py` 가 Python 판 lint 순수 판정을 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일을 읽는 Python 함수는 생성기가 그 자리를 입력 값으로
//! 바꿔 끼워 돌렸고, 여기서는 같은 입력으로 `pm_core` 의 순수 함수를 부른다. 시험 하나가 자료의 모든 줄을 맞대고, 모르는 묶음이나
//! 줄이 0개인 묶음이 있으면 실패한다.

use pm_core::areas_lint::duplicate_repo_findings;
use pm_core::codex_observation::{matcher_miss_finding, observation_misses};
use pm_core::conf_lint::restated_conf_comments;
use pm_core::lint_report::{render_lint_report, LintFinding, ADVISORY_LINT_KINDS};
use pm_core::model_lint::lint_same_model;
use pm_core::render_rules::{render_skill_entry_notation, render_tokens, HARNESS_LABEL_BY_TEMPLATE_DIR, SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR};
use pm_core::ticket_lint::{claim_residue_finding, dependency_findings, find_cycles, has_legacy_growth_markers, DepTicket};
use pm_core::wiki_lint::{
    adr_author_finding, adr_id_from_file_name, adr_lifecycle_findings, as_id_list, parse_adr_author, scope_finding, status_done_rows,
    status_finding,
};
use pm_core::wikilink_rules::{
    dangling_findings, is_scaffold_src, leading_num, link_facts, unstable_findings, FileLinks, StructPath, Targets,
};
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};
use std::collections::{BTreeMap, BTreeSet};

const FIXTURE: &str = include_str!("fixtures/lint_rules_cases.hex");
/// Rust 판에서 지운 권고 종류 — 어댑터 어긋남(`adapter-drift`)은 맞춘 판 기록에 `shipped=` 가 없어져 지웠다(T-1181 PM-2). 문서 덮음
/// (`coverage`)은 `pm domain coverage` 와 함께 지웠다(T-1174 PM-2). Python 자료의
/// `advisory_kinds` 묶음에서만 뺀다.
const REMOVED_ADVISORY_KINDS: [&str; 2] = ["adapter-drift", "coverage"];
const AREAS_REL: &str = ".project_manager/areas.md";
/// 생성기의 고정 스킬 카드 이름.
const SKILLS: [&str; 8] = ["pm-adr", "pm-bootstrap", "pm-cluster-claim", "pm-handoff", "spike-new", "pm", "pm-x", "pm x"];
const GROUPS: [&str; 24] = [
    "advisory_kinds", "entry_tables", "find_cycles", "dependency_findings", "claim_residue", "legacy_markers", "link_facts",
    "leading_num", "is_scaffold_src", "wikilinks", "unstable_refs", "status", "as_id_list", "parse_adr_author", "adr_lifecycle",
    "adr_author", "scope", "same_model", "restated", "render_tokens", "render", "duplicate_repo", "codex", "report",
];

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn arr(items: impl IntoIterator<Item = JValue>) -> JValue {
    JValue::Arr(items.into_iter().collect())
}

fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> JValue {
    arr(items.into_iter().map(|item| s(item.as_ref())))
}

fn findings(items: &[LintFinding]) -> JValue {
    arr(items.iter().map(|f| strings([&f.label, &f.kind, &f.detail])))
}

fn raised(kind: &str, message: &str) -> JValue {
    JValue::Obj(vec![("raise".into(), s(kind)), ("message".into(), s(message))])
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아니다: {value:?}"))
}

fn yaml(value: &JValue) -> Value {
    safe_load(text(value)).unwrap()
}

fn text_list(value: &JValue) -> Vec<String> {
    items(value).iter().map(|item| text(item).to_string()).collect()
}

fn set(value: &JValue) -> BTreeSet<String> {
    text_list(value).into_iter().collect()
}

fn is_marked(value: &JValue, key: &str) -> bool {
    matches!(value.get(key), Some(JValue::Bool(true)))
}

/// (이름, 글) 목록에서 표시가 붙은 항목(없는 파일)을 뺀 링크 조각.
fn file_links(files: &JValue) -> Vec<FileLinks> {
    items(files)
        .iter()
        .filter_map(|pair| {
            let pair = items(pair);
            pair[1].as_str().map(|content| FileLinks { src: text(&pair[0]).to_string(), facts: link_facts(content) })
        })
        .collect()
}

/// (파일 이름, 머리말 YAML 또는 오류 표시) — 이름 순서, 오류는 뺀다.
fn front_matters(entries: &JValue) -> Vec<(String, Value)> {
    let mut docs: Vec<(String, Value)> = items(entries)
        .iter()
        .filter_map(|pair| {
            let pair = items(pair);
            pair[1].as_str().map(|fm| (text(&pair[0]).to_string(), safe_load(fm).unwrap()))
        })
        .collect();
    docs.sort_by(|a, b| a.0.cmp(&b.0));
    docs
}

fn adr_docs(case: &JValue) -> Vec<(String, Value)> {
    match case {
        JValue::Obj(_) => Vec::new(),
        entries => front_matters(entries)
            .into_iter()
            .map(|(name, fm)| (adr_id_from_file_name(&name), if fm.truthy() { fm } else { Value::Map(Vec::new()) }))
            .collect(),
    }
}

fn pairs(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Obj(entries) => entries.iter().map(|(k, v)| (k.clone(), text(v).to_string())).collect(),
        JValue::Arr(rows) => rows
            .iter()
            .map(|row| {
                let row = items(row);
                (text(&row[0]).to_string(), text(&row[1]).to_string())
            })
            .collect(),
        other => panic!("짝 목록이 아니다: {other:?}"),
    }
}

/// 묶음 하나의 Rust 결과.
fn rust_result(group: &str, input: &JValue) -> JValue {
    match group {
        "advisory_kinds" => {
            let mut kinds = ADVISORY_LINT_KINDS.to_vec();
            kinds.sort_unstable();
            strings(kinds)
        }
        "entry_tables" => {
            let table = |rows: &[(&str, &str)]| {
                let mut rows = rows.to_vec();
                rows.sort_unstable();
                arr(rows.into_iter().map(|(k, v)| strings([k, v])))
            };
            arr([table(&SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR), table(&HARNESS_LABEL_BY_TEMPLATE_DIR)])
        }
        "find_cycles" => {
            let names: Vec<String> = items(input).iter().map(|node| text(&items(node)[0]).to_string()).collect();
            let at = |name: &str| names.iter().position(|known| known == name).unwrap();
            let graph: Vec<Vec<usize>> =
                items(input).iter().map(|node| items(&items(node)[1]).iter().map(|n| at(text(n))).collect()).collect();
            arr(find_cycles(&graph).into_iter().map(|cycle| strings(cycle.iter().map(|i| names[*i].clone()))))
        }
        "dependency_findings" => {
            let tickets: Vec<DepTicket> = items(input)
                .iter()
                .map(|fm| {
                    let fm = yaml(fm);
                    DepTicket { id: fm.get("id").cloned().unwrap(), fm }
                })
                .collect();
            match dependency_findings(&tickets) {
                Ok(found) => findings(&found),
                Err(error) => raised("형식 오류", &error.0),
            }
        }
        "claim_residue" => findings(&claim_residue_finding(&yaml(input)).into_iter().collect::<Vec<_>>()),
        "legacy_markers" => JValue::Bool(has_legacy_growth_markers(text(input))),
        "link_facts" => {
            let facts = link_facts(text(input));
            arr([strings(&facts.names), strings(&facts.md_targets), arr(facts.num_lead.iter().map(|(n, k)| strings([n, k])))])
        }
        "leading_num" => leading_num(text(input)).map_or(JValue::Null, |num| s(&num)),
        "is_scaffold_src" => JValue::Bool(is_scaffold_src(text(input))),
        "wikilinks" => {
            let targets = Targets {
                ticket_ids: set(input.get("tickets").unwrap()),
                adr_nums: set(input.get("adrs").unwrap()),
                idea_nums: set(input.get("ideas").unwrap()),
            };
            findings(&dangling_findings(&file_links(input.get("files").unwrap()), &targets))
        }
        "unstable_refs" => {
            let targets = Targets {
                ticket_ids: BTreeSet::new(),
                adr_nums: set(input.get("adrs").unwrap()),
                idea_nums: set(input.get("ideas").unwrap()),
            };
            let (decisions, tickets, ideas) =
                (set(input.get("decisions").unwrap()), set(input.get("tickets_exist").unwrap()), set(input.get("ideas_exist").unwrap()));
            let found = unstable_findings::<()>(&file_links(input.get("files").unwrap()), &targets, |path| {
                Ok(match path {
                    StructPath::Decision(file) => decisions.contains(file),
                    StructPath::Ticket(file) => tickets.contains(file),
                    StructPath::Idea(file) => ideas.contains(file),
                })
            })
            .unwrap();
            findings(&found)
        }
        "status" => {
            if is_marked(input, "absent") {
                return arr([]);
            }
            let rows = input.get("rows").and_then(JValue::as_int).unwrap() as usize;
            let mut body = input.get("text").map(|t| text(t).to_string()).unwrap_or_default();
            for index in 0..rows {
                body.push_str(&format!("| | mod{index} | f{index}.py | ✅ | done |\n"));
            }
            findings(&status_finding(status_done_rows(&body)).into_iter().collect::<Vec<_>>())
        }
        "as_id_list" => strings(as_id_list(Some(&yaml(input)))),
        "parse_adr_author" => parse_adr_author(Some(&yaml(input))).map_or(JValue::Null, |(u, slot)| strings([u, slot])),
        "adr_lifecycle" => findings(&adr_lifecycle_findings(&adr_docs(input))),
        "adr_author" => {
            findings(&adr_docs(input).iter().filter_map(|(id, fm)| adr_author_finding(id, fm.get("author"))).collect::<Vec<_>>())
        }
        "scope" => {
            let known = set(input.get("known").unwrap());
            let mut found = Vec::new();
            for key in ["docs", "specs"] {
                let entries = input.get(key).unwrap();
                if *entries == JValue::Null {
                    continue;
                }
                for (name, fm) in front_matters(entries) {
                    if let (Value::Map(_), Some(raw)) = (&fm, fm.get("family_scope")) {
                        found.extend(scope_finding(&name, raw, &known));
                    }
                }
            }
            findings(&found)
        }
        "same_model" => arr(lint_same_model(&pairs(input)).into_iter().map(|(label, detail)| strings([label, detail]))),
        "restated" => arr(restated_conf_comments(text(input)).into_iter().map(|(k, v)| strings([k, v]))),
        "render_tokens" => strings(render_tokens(text(input))),
        "render" => {
            let case = items(input);
            let dirs = text_list(&case[1]);
            let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let source = case.get(2).and_then(JValue::as_str);
            let skills: Vec<String> = match case.get(3) {
                Some(list) => text_list(list),
                None => SKILLS.iter().map(|name| name.to_string()).collect(),
            };
            match render_skill_entry_notation(text(&case[0]), &dirs, source, &skills) {
                Ok(rendered) => s(&rendered),
                Err(error) => raised("RenderLeakError", &error.0),
            }
        }
        "duplicate_repo" => {
            let rows: Vec<Vec<(String, String)>> = items(input).iter().map(pairs).collect();
            findings(&duplicate_repo_findings(&rows, AREAS_REL))
        }
        "codex" => {
            let files: Vec<Vec<String>> = items(input.get("files").unwrap())
                .iter()
                .filter_map(|file| file.as_str().map(|t| py_splitlines(t, false).into_iter().map(str::to_string).collect()))
                .collect();
            let misses = observation_misses(&files).expect("비교 자료의 관측 줄은 Rust 판이 읽는다");
            arr([arr(misses.clone()), findings(&matcher_miss_finding(&misses).into_iter().collect::<Vec<_>>())])
        }
        "report" => {
            let case = items(input);
            let given: Vec<LintFinding> = items(&case[0])
                .iter()
                .map(|f| {
                    let f = items(f);
                    LintFinding::new(text(&f[0]), text(&f[1]), text(&f[2]))
                })
                .collect();
            let report = render_lint_report(&given, matches!(case[1], JValue::Bool(true)));
            arr([strings(&report.stdout), JValue::Int(i128::from(report.exit))])
        }
        other => panic!("모르는 묶음: {other}"),
    }
}

#[test]
fn lint_rules_match_python() {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    for line in FIXTURE.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "자료 줄 꼴: {line}");
        let (group, input, mut want) = (parts[0], loads(&unhex(parts[1])).unwrap(), loads(&unhex(parts[2])).unwrap());
        if group == "advisory_kinds" {
            if let JValue::Arr(kinds) = &mut want {
                kinds.retain(|kind| !kind.as_str().is_some_and(|kind| REMOVED_ADVISORY_KINDS.contains(&kind)));
            }
        }
        assert!(GROUPS.contains(&group), "모르는 묶음: {group}");
        *counts.entry(group.to_string()).or_default() += 1;
        let got = rust_result(group, &input);
        if got != want {
            failures.push(format!("[{group}] {input:?}\nwant {want:?}\ngot  {got:?}"));
        }
    }
    for group in GROUPS {
        assert!(counts.get(group).copied().unwrap_or(0) > 0, "묶음 {group} 0건");
    }
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

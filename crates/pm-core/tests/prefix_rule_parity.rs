//! 파이썬 대조: `tools/twoway/gen_prefix_rule_cases.py` 가 Python 판 접두 규칙(고쳐 쓰기, rename·merge 맵, 충돌, 등록부 접두 칸
//! 비우기, 작은 글 규칙)을 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 모든 줄이 네 묶음 가운데 하나에 맡겨졌는지는
//! `rewrite_matches_python` 이 본다.

use pm_core::areas_rules::clear_prefix_cell_text;
use pm_core::idea_rules::{idea_list_line, NO_IDEAS_LINE};
use pm_core::prefix_rules::{
    detect_collisions, format_ticket_id, merge_append_map, merge_reorder_map, parse_prefix_arg, prefix_list_lines, rename_map,
    rewrite_ids, validate_dst_prefix, IdMap, PrefixBucket, PrefixTicket,
};
use pm_core::ticket_rules::{ticket_id_number, ticket_prefix};
use pm_core::wiki_lint::{family_scope, valid_family_scope};
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};

const FIXTURE: &str = include_str!("fixtures/prefix_rule_cases.hex");
const GROUPS: [&str; 4] = ["rewrite", "maps", "areas_clear", "small"];

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

fn rows(group: &str) -> Vec<(JValue, JValue)> {
    let mut found = Vec::new();
    for line in FIXTURE.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "자료 줄 꼴: {line}");
        assert!(GROUPS.contains(&parts[0]), "모르는 묶음: {}", parts[0]);
        if parts[0] == group {
            found.push((loads(&unhex(parts[1])).unwrap(), loads(&unhex(parts[2])).unwrap()));
        }
    }
    assert!(!found.is_empty(), "{group} 묶음 0건");
    found
}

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

fn pairs(value: &JValue) -> IdMap {
    items(value).iter().map(|pair| (text(&items(pair)[0]).to_string(), text(&items(pair)[1]).to_string())).collect()
}

fn strings(value: &JValue) -> Vec<String> {
    items(value).iter().map(|item| text(item).to_string()).collect()
}

fn options(value: &JValue) -> Vec<Option<String>> {
    items(value).iter().map(|item| opt(item).map(str::to_string)).collect()
}

#[test]
fn rewrite_matches_python() {
    let mut failures = Vec::new();
    for (input, want) in rows("rewrite") {
        let args = items(&input);
        let (source, id_map) = (text(&args[0]), pairs(&args[1]));
        let want = items(&want);
        let want_counts: Vec<(String, usize)> = items(&want[1])
            .iter()
            .map(|pair| (text(&items(pair)[0]).to_string(), items(pair)[1].as_int().unwrap() as usize))
            .collect();
        let (got, counts) = rewrite_ids(source, &id_map);
        if got != text(&want[0]) || counts != want_counts {
            failures.push(format!("{source:?} {id_map:?}\nwant {want:?}\ngot {got:?} {counts:?}"));
        }
    }
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

fn tickets(value: &JValue) -> Vec<PrefixTicket> {
    items(value)
        .iter()
        .map(|ticket| PrefixTicket {
            id: text(ticket.get("id").unwrap()).to_string(),
            num: ticket.get("num").unwrap().as_int().unwrap() as u64,
            prefix: opt(ticket.get("prefix").unwrap()).map(str::to_string),
            created: text(ticket.get("created").unwrap()).to_string(),
        })
        .collect()
}

#[test]
fn maps_match_python() {
    let mut failures = Vec::new();
    for (input, want) in rows("maps") {
        let args = items(&input);
        let (kind, set, extra) = (text(&args[0]), tickets(&args[1]), items(&args[2]));
        let got: Vec<String> = match kind {
            "rename" => flat(rename_map(opt(&extra[0]), opt(&extra[1]), &set)),
            "append" => flat(merge_append_map(&options(&extra[0]), opt(&extra[1]), &set)),
            "reorder" => flat(merge_reorder_map(&options(&extra[0]), opt(&extra[1]), &set)),
            "collisions" => detect_collisions(&pairs(&extra[0]), &strings(&extra[1])).unwrap(),
            other => panic!("모르는 맵 종류: {other}"),
        };
        let want: Vec<String> = if kind == "collisions" { strings(&want) } else { flat(pairs(&want)) };
        if got != want {
            failures.push(format!("{kind} {extra:?}\nwant {want:?}\ngot {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

fn flat(map: IdMap) -> Vec<String> {
    map.into_iter().map(|(old, new)| format!("{old}→{new}")).collect()
}

/// Python 의 줄바꿈 번역 읽기(`\r\n`·`\r` → `\n`).
fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[test]
fn areas_clear_matches_python() {
    for (input, want) in rows("areas_clear") {
        let args = items(&input);
        let (raw, prefix) = (text(&args[0]), text(&args[1]));
        let want = items(&want);
        let (got, cleared) = clear_prefix_cell_text(&universal_newlines(raw), prefix);
        assert_eq!(Some(cleared as i128), want[1].as_int(), "{raw:?} {prefix}");
        // 비운 행이 없으면 Python 은 쓰지 않는다(파일은 원래 바이트, Rust 도 쓰지 않는다).
        if cleared > 0 {
            assert_eq!(got, text(&want[0]), "{raw:?} {prefix}");
        } else {
            assert_eq!(raw, text(&want[0]));
        }
    }
}

#[test]
fn small_rules_match_python() {
    let mut kinds = std::collections::BTreeSet::new();
    for (input, want) in rows("small") {
        let args = items(&input);
        let kind = text(&args[0]);
        kinds.insert(kind.to_string());
        match kind {
            "parse" => assert_eq!(parse_prefix_arg(text(&args[1])).as_deref(), opt(&want), "{args:?}"),
            "format" => {
                let num = args[2].as_int().unwrap() as u64;
                assert_eq!(format_ticket_id(opt(&args[1]), num), text(&want), "{args:?}");
            }
            "validate_dst" => {
                let raw = text(&args[1]);
                let parsed = parse_prefix_arg(raw);
                assert_eq!(validate_dst_prefix(raw, parsed.as_deref()).as_deref(), opt(&want), "{raw:?}");
            }
            "prefix_list" => {
                let mut buckets: Vec<PrefixBucket> = Vec::new();
                for entry in items(&args[1]) {
                    let tid = text(&items(entry)[1]).to_string();
                    let num = ticket_id_number(&tid).unwrap().unwrap();
                    let prefix = ticket_prefix(&tid);
                    match buckets.iter_mut().find(|(p, _)| *p == prefix) {
                        Some((_, entries)) => entries.push((num, tid)),
                        None => buckets.push((prefix, vec![(num, tid)])),
                    }
                }
                assert_eq!(prefix_list_lines(&buckets), strings(&want), "{args:?}");
            }
            "idea_list" => {
                let entries = items(&args[1]);
                let got: Vec<String> = if entries.is_empty() {
                    vec![NO_IDEAS_LINE.to_string()]
                } else {
                    entries
                        .iter()
                        .map(|entry| {
                            let e = items(entry);
                            idea_list_line(text(&e[0]), text(&e[1]), text(&e[2]), text(&e[3]))
                        })
                        .collect()
                };
                assert_eq!(got, strings(&want));
            }
            "family_scope" => {
                let fm = safe_load(text(&args[1])).unwrap();
                let fm = if fm == Value::Null { Value::Map(Vec::new()) } else { fm };
                assert_eq!(family_scope(&fm), text(&want), "{args:?}");
            }
            "scope_valid" => assert_eq!(JValue::Bool(valid_family_scope(text(&args[1]))), want, "{args:?}"),
            other => panic!("모르는 small 종류: {other}"),
        }
    }
    let expected = ["family_scope", "format", "idea_list", "parse", "prefix_list", "scope_valid", "validate_dst"];
    assert_eq!(kinds.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}

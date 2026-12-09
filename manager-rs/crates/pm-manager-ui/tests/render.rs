//! 문자열 그리기 시험 (네이티브) — `StatusTab.test.tsx` 의 그리기만 보는 단언 7개. 누름이 있는 시험은 `browser.rs` 다.
#![cfg(not(target_arch = "wasm32"))]

use dioxus::prelude::*;
use pm_manager_model::{Entry, SlotParent, SlotRemote as SlotRemoteValue, StatusDocument};
use pm_manager_ui::{SlotLine, StatusTab};
use serde_json::{json, Map, Value};

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../../../manager/ui/src/fixtures/status.sample.json"))
        .expect("시험 자료 status.sample.json")
}

fn entry(document: StatusDocument) -> Option<Entry> {
    Some(Entry { status: Some(document), ..Default::default() })
}

fn record(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("기록은 JSON 객체다: {other}"),
    }
}

/// HTML 글에서 `data-testid` 가 `testid` 인 요소 하나의 HTML (여는 태그부터 짝이 맞는 닫는 태그까지).
fn element(html: &str, testid: &str) -> Option<String> {
    let marker = format!(r#"data-testid="{testid}""#);
    let attribute = html.find(&marker)?;
    let start = html[..attribute].rfind('<').expect("속성 앞에 여는 태그가 있다");
    let mut depth = 0usize;
    let mut cursor = start;
    while let Some(offset) = html[cursor..].find('<') {
        let tag_start = cursor + offset;
        if html[tag_start..].starts_with("<!--") {
            cursor = tag_start + html[tag_start..].find("-->").expect("닫히지 않은 주석") + 3;
            continue;
        }
        let tag_end = tag_start + html[tag_start..].find('>').expect("닫히지 않은 태그") + 1;
        let tag = &html[tag_start..tag_end];
        if tag.starts_with("</") {
            depth -= 1;
        } else if !tag.ends_with("/>") {
            depth += 1;
        }
        cursor = tag_end;
        if depth == 0 {
            return Some(html[start..cursor].to_string());
        }
    }
    panic!("{testid} 요소가 닫히지 않았다");
}

/// 요소의 글 (`textContent` 처럼 태그를 빼고 공백을 하나로 접는다).
fn text(fragment: &str) -> String {
    let mut plain = String::new();
    let mut inside_tag = false;
    for character in fragment.chars() {
        match character {
            '<' => inside_tag = true,
            '>' => inside_tag = false,
            other if !inside_tag => plain.push(other),
            _ => {}
        }
    }
    let unescaped = plain.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'")
        .replace("&amp;", "&");
    unescaped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn status_tab(light: Option<Entry>, heavy: Option<Entry>) -> String {
    dioxus_ssr::render_element(rsx! { StatusTab { light, heavy, remote: None } })
}

/// StatusTab 1 — 슬롯 행 아래에 그 슬롯의 대조가 선다.
#[test]
fn slot_row_shows_its_lineage_and_remote_below() {
    let document = fixture();
    let mut row = document.slots[0].clone();
    row.parent = Some(SlotParent { name: "main".to_string(), fork: "e4f2436f55d79f70147d19fd65187f88fd3650be".to_string(),
                                   r#ref: Some("origin/main".to_string()), ahead: Some(0), behind: Some(1) });
    let mut remote_document = document.clone();
    remote_document.slots[0].remote = Some(SlotRemoteValue { url: "git@example.invalid:app.git".to_string(), upstream: None });
    let remote = entry(remote_document);
    let html = dioxus_ssr::render_element(rsx! { table { tbody { SlotLine { row: row.clone(), remote } } } });
    let cell = text(&element(&html, &format!("slot-remote-{}", row.slot)).expect("슬롯 대조 칸"));
    assert!(cell.contains("부모 main@e4f2436f · 1 커밋 뒤"), "{cell}");
    assert!(cell.contains("origin git@example.invalid:app.git"), "{cell}");
}

/// StatusTab 2 — 슬롯 행마다 엔진 값 그대로의 점을 보인다.
#[test]
fn slot_rows_show_engine_value_dots() {
    let document = fixture();
    for (slot, dot) in [("work/app_1", "blue"), ("work/app_2", "orange"), ("work/app_3", "gray"), (".", "orange")] {
        let row = document.slots.iter().find(|row| row.slot == slot).expect(slot).clone();
        let html = dioxus_ssr::render_element(rsx! { table { tbody { SlotLine { row, remote: None } } } });
        let marker = element(&html, &format!("slot-dot-{slot}")).expect(slot);
        assert!(marker.contains(&format!(r#"data-dot="{dot}""#)), "{slot}: {marker}");
        if slot == "." {
            assert!(text(&element(&html, "slot-.").expect("slot-.")).contains("작업 중"));
        }
    }
}

/// StatusTab 3 — 보드 counts·lint 수는 무거운 절이 왔을 때만 보인다.
#[test]
fn board_counts_appear_only_after_heavy_section() {
    let html = status_tab(entry(fixture()), None);
    assert!(element(&html, "board-counts").is_none());
    assert!(text(&html).contains("선택 시 1회 조회"));

    let html = status_tab(entry(fixture()), entry(fixture()));
    let counts = text(&element(&html, "board-counts").expect("board-counts"));
    assert!(counts.contains("open 3"), "{counts}");
    assert!(counts.contains("lint 22"), "{counts}");
}

/// StatusTab 4 (처음 탭 부분) — task 행은 열림 표시·prefix 를 그대로 보이고, 다른 task 는 그 탭을 골라야 나온다.
#[test]
fn first_task_tab_shows_open_state_and_prefix() {
    let html = status_tab(entry(fixture()), entry(fixture()));
    let demo = text(&element(&html, "task-demo").expect("task-demo"));
    assert!(demo.contains("닫힘"), "{demo}");
    assert!(demo.contains("prefix 없음"), "{demo}");
    assert!(element(&html, "task-live").is_none());
}

/// StatusTab 7 — 회귀·라이브 시험은 사람이 읽는 한 줄이고 원문은 접혀 있다.
#[test]
fn machine_records_are_one_line_with_folded_original() {
    let mut document = fixture();
    let board = document.board.as_mut().expect("시험 자료의 보드");
    board.regression = Some(record(json!({
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0, "scope": "full",
        "collected": 12882, "command": "python3 -m pytest tests/ -q -n auto",
        "conf_anchor": "/projects/framework",
        "ts": "2026-09-04T07:34:00+00:00",
        "platforms": [{ "name": "windows", "command": "/projects/ops/win-qa", "status": "pass", "rc": 0 }],
    })));
    board.live_test = Some(record(json!({
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0,
        "ts": "2026-09-06T10:42:33+00:00", "conf_anchor": "/projects/framework",
        "platforms": [{ "name": "windows", "command": "/projects/ops/win-qa", "status": "pass", "rc": 0 }],
    })));
    let html = status_tab(entry(fixture()), entry(document));

    let regression = element(&html, "record-regression").expect("record-regression");
    assert!(text(&regression).contains("회귀 pass · python3 -m pytest tests/ -q -n auto · 2026-09-04T07:34:00+00:00"),
            "{regression}");
    let opening = &regression[..regression.find('>').expect("여는 태그")];
    assert!(opening.starts_with("<details") && !opening.contains("open"), "{opening}");
    assert!(text(&regression).contains("conf_anchor"));
    let live_test = text(&element(&html, "record-live-test").expect("record-live-test"));
    assert!(live_test.contains("라이브 시험 pass · 2026-09-06T10:42:33+00:00"), "{live_test}");
}

/// StatusTab 8 — 기록이 없으면 그 줄 자체가 없다.
#[test]
fn missing_records_draw_no_line() {
    let document = fixture();
    assert!(document.board.as_ref().expect("시험 자료의 보드").regression.is_none());
    let html = status_tab(entry(document.clone()), entry(document));
    assert!(element(&html, "record-regression").is_none());
    assert!(element(&html, "record-live-test").is_none());
}

/// StatusTab 13 — 쥔 슬롯이 없는 task 탭은 빈 표 대신 다음 할 일을 말한다.
#[test]
fn task_tab_without_held_slots_says_what_to_do_next() {
    let mut document = fixture();
    let first = document.slots[0].slot.clone();
    document.slots[0].task = Some("live".to_string());
    for task in document.tasks.iter_mut().filter(|task| task.name == "live") {
        task.slots = vec![first.clone()];
    }
    let html = status_tab(entry(document.clone()), entry(document));
    assert!(element(&html, "task-demo").is_some());
    assert!(text(&html).contains("이 task 가 쥔 슬롯이 없습니다"));
}

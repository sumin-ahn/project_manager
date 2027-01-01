//! 문자열 그리기 시험 (네이티브) — `StatusTab.test.tsx`·`StatusRowActions.test.tsx`·`ConfigTab.test.tsx` 의 그리기만 보는 단언. 누름이 있는 시험은
//! `browser.rs` 다. 행 동작은 실행 값 컨텍스트가 있어야 그려지므로 모든 그림을 `WithRun` 안에서 그린다(컨텍스트가 빠지면
//! Dioxus 가 그 부품의 panic 을 빈 그림으로 바꿔 부재 단언이 거짓으로 통과한다).
#![cfg(not(target_arch = "wasm32"))]

use dioxus::prelude::*;
use pm_manager_model::{BridgeError, CheckEntry, ConfKeysDocument, Project, ConfSection, ConfValues, Edits, Entry, Progress, RenameTarget, SessionsEntry, SettingsEntry, SlotParent, Turn,
                       SlotRemote as SlotRemoteValue, SlotUpstream, StatusDocument, VerifyEffective, VerifySource};
use pm_manager_ui::{AppBridge, AppCalls, AreaState, ConfigTab, ConfirmDialog, Header, NewProjectDialog, ProgressSection, ProjectList, RefreshBar, ProjectRun, ProjectRunProvider, QuestionMode, ReceivedOutput, Runner, HomeBridge, HomeCalls,
                    SessionTable, SettingsBridge, SettingsCalls,
                    SettingsTab, SlotLine, SlotRowActions, SlotTableAllocate, StatusTab, TaskRowActions, UpdateBridge,
                    UpdateCalls, UpdateTab};
use serde_json::{json, Map, Value};

const DEMO: &str = "/projects/demo";
const NOW_MS: f64 = 1_789_689_600_000.0;

/// 문자열 그리기 시험의 실행 값 — 누르지 않으므로 뒤쪽과 다시 읽기는 불리면 멈춘다.
#[component]
fn WithRun(document: StatusDocument, children: Element) -> Element {
    let on_changed = use_callback(|_: String| panic!("문자열 그리기 시험은 다시 읽기를 부르지 않는다"));
    let runner = use_hook(|| Runner::new(|_, _| panic!("문자열 그리기 시험은 뒤쪽을 부르지 않는다")));
    let run = ProjectRun { runner, path: DEMO.to_string(), status: Some(document), on_changed, now: NOW_MS,
                           home: still_sessions(), visible: true };
    rsx! { ProjectRunProvider { run: Some(run), {children} } }
}

/// 문자열 그리기 시험의 세션 바깥: 효과가 돌지 않으므로 불리면 멈춘다.
fn still_sessions() -> HomeBridge {
    HomeBridge::new(HomeCalls {
        sessions: Box::new(|_| panic!("문자열 그리기 시험은 세션 목록을 읽지 않는다")),
        tickets: Box::new(|_, _| panic!("문자열 그리기 시험은 티켓을 읽지 않는다")),
        ticket: Box::new(|_, _, _| panic!("문자열 그리기 시험은 티켓을 읽지 않는다")),
        preview: Box::new(|_, _| panic!("문자열 그리기 시험은 미리보기를 부르지 않는다")),
        copy: Box::new(|_| panic!("문자열 그리기 시험은 복사하지 않는다")),
    })
}

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json"))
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
    dioxus_ssr::render_element(rsx! { WithRun { document: fixture(), StatusTab { light, heavy, remote: None } } })
}

fn in_run(element: Element) -> String {
    dioxus_ssr::render_element(rsx! { WithRun { document: fixture(), {element} } })
}

/// 요소의 여는 태그에 그 속성이 있는가.
fn has_attribute(fragment: &str, name: &str) -> bool {
    let opening = &fragment[..fragment.find('>').expect("여는 태그")];
    opening.split_whitespace().any(|part| part == name || part.starts_with(&format!("{name}=")))
}

fn slot_row(name: &str) -> pm_manager_model::SlotRow {
    fixture().slots.into_iter().find(|row| row.slot == name).expect(name)
}

/// StatusTab 1 — 슬롯 행 아래에 그 슬롯의 대조가 선다.
#[test]
fn slot_row_shows_its_lineage_and_remote_below() {
    let document = fixture();
    let mut row = document.slots[0].clone();
    row.parent = Some(SlotParent { name: "main".to_string(), fork: Some("e4f2436f55d79f70147d19fd65187f88fd3650be".to_string()),
                                   r#ref: Some("origin/main".to_string()), ahead: Some(0), behind: Some(1) });
    let mut remote_document = document.clone();
    remote_document.slots[0].remote = Some(SlotRemoteValue { url: "git@example.invalid:app.git".to_string(), upstream: None });
    let remote = entry(remote_document);
    let html = in_run(rsx! { table { tbody { SlotLine { row: row.clone(), remote } } } });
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
        let html = in_run(rsx! { table { tbody { SlotLine { row, remote: None } } } });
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
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0, "seconds": 262,
        "command": "python3 -m pytest tests/ -q -n auto", "place": "work/app_1", "after_failure": null,
        "at": "2026-09-04T07:34:00+00:00",
    })));
    board.live_test = Some(record(json!({
        "head": "e4f2436f55d79f70147d19fd65187f88fd3650be", "status": "pass", "rc": 0,
        "at": "2026-09-06T10:42:33+00:00", "place": "work/app_1", "approved": null,
    })));
    let html = status_tab(entry(fixture()), entry(document));

    let regression = element(&html, "record-regression").expect("record-regression");
    assert!(text(&regression).contains("회귀 pass · python3 -m pytest tests/ -q -n auto · 2026-09-04T07:34:00+00:00"),
            "{regression}");
    let opening = &regression[..regression.find('>').expect("여는 태그")];
    assert!(opening.starts_with("<details") && !opening.contains("open"), "{opening}");
    assert!(text(&regression).contains("after_failure"));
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

/// StatusRowActions 2 — 고를 수 있는 repo 는 그 사본의 registry 행 전부다.
#[test]
fn table_head_repo_choices_are_all_registry_rows() {
    let html = in_run(rsx! { SlotTableAllocate {} });
    let start = html.find(r#"aria-label="대여할 repo""#).expect("대여할 repo 고르기");
    let select = &html[start..start + html[start..].find("</select>").expect("고르기 끝")];
    let values: Vec<&str> = select.split(r#"<option value=""#).skip(1)
        .map(|rest| &rest[..rest.find('"').expect("값 끝")]).collect();
    let mut expected = vec![""];
    let document = fixture();
    expected.extend(document.repos.iter().map(|row| row.repo.as_str()));
    assert_eq!(values, expected);
}

/// StatusRowActions 3 — 아이들 행에는 대여 단추가 없다(누른 행과 대여되는 행이 갈리지 않는다).
#[test]
fn idle_row_has_no_allocate_button() {
    let html = in_run(rsx! { SlotRowActions { row: slot_row("work/app_3") } });
    assert!(element(&html, "release-work/app_3").is_some(), "{html}");
    assert!(element(&html, "alloc-work/app_3").is_none());
}

/// StatusRowActions 7 — 작업 중 행은 비활성이고 사유가 세션 이름이다.
#[test]
fn working_row_is_off_with_session_reason() {
    let html = in_run(rsx! { SlotRowActions { row: slot_row("work/app_2") } });
    assert!(has_attribute(&element(&html, "release-work/app_2").expect("반납 단추"), "disabled"), "{html}");
    assert!(!html.contains("work/app_2 반납 task"));
    assert_eq!(text(&element(&html, "row-reason").expect("사유")), "세션 proj1_2 사용 중");
}

/// StatusRowActions 8 — task 로 연 슬롯은 사유가 task 이름이다(엔진이 session 에도 task 이름을 싣는다).
#[test]
fn task_held_slot_reason_names_the_task() {
    let mut held = slot_row("work/app_2");
    held.session = Some("hermes".to_string());
    held.task = Some("hermes".to_string());
    let html = in_run(rsx! { SlotRowActions { row: held } });
    let reason = text(&element(&html, "row-reason").expect("사유"));
    assert_eq!(reason, "task hermes 사용 중");
    assert!(!reason.contains("세션"));
}

/// StatusRowActions 11 — 살아 있는 세션이 잡은 task 행은 prefix·종료가 둘 다 비활성이다.
#[test]
fn live_task_row_freezes_prefix_and_end() {
    let live = fixture().tasks.into_iter().find(|row| row.name == "live").expect("live");
    let html = in_run(rsx! { TaskRowActions { row: live } });
    assert!(has_attribute(&element(&html, "prefix-live").expect("prefix 단추"), "disabled"), "{html}");
    assert!(has_attribute(&element(&html, "end-live").expect("종료 단추"), "disabled"));
    assert_eq!(text(&element(&html, "row-reason").expect("사유")), "task live 사용 중");
}

/// StatusTab 12 — task 탭에서 그 task 명의로 슬롯을 더 대여한다(repo 만 고른다). 공용 탭의 대여와 다른 자리다.
#[test]
fn task_tab_allocates_more_with_repo_only() {
    let html = status_tab(entry(fixture()), entry(fixture()));
    assert!(has_attribute(&element(&html, "task-alloc-demo").expect("task 대여 단추"), "disabled"), "{html}");
    assert!(element(&html, "alloc").is_none());
}

// ── ConfigTab.test.tsx (그리기만 보는 단언) ──────────────────────────────────

fn config_tab(document: StatusDocument, remote: Option<Entry>) -> String {
    dioxus_ssr::render_element(rsx! { WithRun { document, ConfigTab { remote } } })
}

/// `ConfigTab.test.tsx` 의 `verifyDocument` — 저장소 app 은 명령 실행, work/app_1 은 슬롯 값 none, work/app_2 는 저장소 값 물려받음.
fn verify_document() -> StatusDocument {
    let mut document = fixture();
    for repo in document.repos.iter_mut().filter(|repo| repo.repo == "app") {
        repo.verify = Some("command: make test".to_string());
    }
    for slot in document.slots.iter_mut() {
        if slot.slot == "work/app_1" {
            slot.verify = Some("none".to_string());
            slot.verify_effective = VerifyEffective { value: Some("none".to_string()), source: Some(VerifySource::Slot) };
        } else if slot.slot == "work/app_2" {
            slot.verify_effective =
                VerifyEffective { value: Some("command: make test".to_string()), source: Some(VerifySource::Repo) };
        }
    }
    document
}

/// ConfigTab 1 — repo 행에 등록된 git 주소, 슬롯 행에 브랜치와 원격 대조가 선다.
#[test]
fn config_rows_show_repo_git_and_slot_branch_with_remote() {
    let mut remote_document = fixture();
    for slot in remote_document.slots.iter_mut().filter(|slot| slot.slot == "work/app_2") {
        slot.remote = Some(SlotRemoteValue {
            url: "/projects/remote/app.git".to_string(),
            upstream: Some(SlotUpstream { name: "origin/app_2".to_string(),
                                          head: Some("ea647d3cd6aadae80919108ac6315487c5b0c9b2".to_string()),
                                          ahead: Some(0), behind: Some(0) }),
        });
    }
    let html = config_tab(fixture(), entry(remote_document));
    assert!(text(&element(&html, "repo-app").expect("repo-app")).contains("/projects/remote/app.git"), "{html}");
    assert!(text(&element(&html, "repo-proj1").expect("repo-proj1")).contains("git 주소 없음"));
    let slot = text(&element(&html, "config-slot-work/app_2").expect("config-slot-work/app_2"));
    assert!(slot.contains("app_2 @ea647d3c"), "{slot}");
    assert!(slot.contains("부모 기록 없음"), "{slot}");
    assert!(slot.contains("추적 원격 브랜치 origin/app_2@ea647d3c · 같음"), "{slot}");
    assert!(text(&element(&html, "config-slot-work/app_1").expect("config-slot-work/app_1")).contains("브랜치 없음"));
}

/// ConfigTab 3 — 등록 폼에 시험 명령 칸이 없다.
#[test]
fn repo_form_has_no_test_command_field() {
    let html = config_tab(fixture(), None);
    assert!(html.contains(r#"aria-label="repo --git""#), "{html}");
    assert!(!html.contains(r#"aria-label="repo --test""#));
}

/// ConfigTab 12 — 보존 브랜치는 이름·쓰던 슬롯·보존 시각·사유·합쳐지지 않은 커밋 수를 보이고 단추가 없다.
#[test]
fn preserved_branches_show_name_slot_time_reason_and_count_without_buttons() {
    let html = config_tab(fixture(), None);
    let kept = element(&html, "preserved-app:app_6").expect("preserved-app:app_6");
    let kept_text = text(&kept);
    for part in ["app_6", "work/app_6", "2026-09-15T01:02:03+00:00", "합쳐지지 않은 커밋 있음", "합쳐지지 않은 커밋 2개"] {
        assert!(kept_text.contains(part), "{part}: {kept_text}");
    }
    assert!(!kept.contains("<button"), "{kept}");
    let loose = element(&html, "preserved-app:task/old").expect("preserved-app:task/old");
    assert!(text(&loose).contains("work/app_7"));
    assert!(text(&loose).contains("부모 기록 없음 · 판정 불가"));
    assert!(!loose.contains("<button"), "{loose}");
    assert!(element(&html, "preserved-empty").is_none());
}

/// ConfigTab 13 — 보존 브랜치가 없으면 (없음) 한 줄이다.
#[test]
fn no_preserved_branch_is_one_none_line() {
    let mut document = fixture();
    document.preserved_branches.clear();
    let html = config_tab(document, None);
    assert_eq!(text(&element(&html, "preserved-empty").expect("preserved-empty")), "(없음)");
    assert!(element(&html, "preserved-app:app_6").is_none());
}

/// ConfigTab 18 — 프로젝트를 고르기 전에는 안내만 있다(실행 값 자리는 있고 값이 없다).
#[test]
fn before_a_project_is_picked_only_the_notice_shows() {
    let html = dioxus_ssr::render_element(rsx! { ProjectRunProvider { run: None, ConfigTab { remote: None } } });
    assert!(text(&element(&html, "ConfigTab").expect("ConfigTab")).contains("프로젝트를 고르면"), "{html}");
    assert!(element(&html, "repo-add").is_none());
}

/// ConfigTab 19 — 저장소 검증 칸은 원문이고 없으면 경고 색 "정하지 않음" 이다.
#[test]
fn repo_verify_cell_is_raw_or_amber_unset() {
    let html = config_tab(verify_document(), None);
    assert!(text(&element(&html, "repo-verify-app").expect("repo-verify-app")).contains("command: make test"));
    let unset = element(&html, "repo-verify-proj1").expect("repo-verify-proj1");
    assert!(text(&unset).contains("정하지 않음"), "{unset}");
    let badge = &unset[unset.find("<span").expect("표시 span")..];
    let opening = &badge[..badge.find('>').expect("여는 태그")];
    assert!(opening.contains("bg-amber-100") && opening.contains("text-amber-700"), "{opening}");
}

/// ConfigTab 20 — 슬롯 검증 칸은 적용 값과 출처를 보인다.
#[test]
fn slot_verify_cell_shows_value_and_source() {
    let html = config_tab(verify_document(), None);
    assert!(text(&element(&html, "slot-verify-work/app_1").expect("app_1")).contains("none (슬롯 값)"));
    assert!(text(&element(&html, "slot-verify-work/app_2").expect("app_2"))
        .contains("command: make test (저장소 값 물려받음)"));
    assert!(text(&element(&html, "slot-verify-work/app_3").expect("app_3")).contains("정하지 않음"));
}

// ── 갈라진 커밋이 없는 readonly 슬롯 ─────────────────────────────────────────

/// 시험 자료에 시험 홈의 readonly 슬롯 행(엔진 응답 그대로, `parent.fork` 가 null)을 더한 문서.
fn with_readonly_slot_without_fork() -> StatusDocument {
    let mut value: Value =
        serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json")).expect("시험 자료");
    let row: Value = serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/readonly-slot-without-fork.json"))
        .expect("readonly 행");
    value["slots"].as_array_mut().expect("슬롯 목록").push(row);
    serde_json::from_value(value).expect("fork 가 null 인 문서")
}

/// 갈라진 커밋이 없는 readonly 슬롯도 현황 탭 행(파란 점, 새로고침만)과 구성 탭 행(제거 단추 없음)으로 그려지고, 부모 줄은
/// 커밋 없이 부모 이름과 관계다. 현황 탭 전체와 구성 탭 전체가 그 문서로 그려진다.
#[test]
fn readonly_slot_without_fork_draws_in_status_and_config_tabs() {
    let document = with_readonly_slot_without_fork();
    let row = document.slots.iter().find(|row| row.slot == "work/code_3").expect("work/code_3").clone();
    let line = dioxus_ssr::render_element(rsx! {
        WithRun { document: document.clone(), table { tbody { SlotLine { row, remote: None } } } }
    });
    assert!(element(&line, "slot-dot-work/code_3").expect("점").contains(r#"data-dot="blue""#), "{line}");
    assert!(element(&line, "refresh-work/code_3").is_some(), "{line}");
    assert!(element(&line, "release-work/code_3").is_none());
    let lineage = text(&element(&line, "slot-remote-work/code_3").expect("슬롯 대조 칸"));
    assert!(lineage.contains("부모 main · 같음"), "{lineage}");
    assert!(!lineage.contains("부모 main@"), "{lineage}");

    let light = entry(document.clone());
    let status = dioxus_ssr::render_element(rsx! {
        WithRun { document: document.clone(), StatusTab { light: light.clone(), heavy: light, remote: None } }
    });
    assert!(element(&status, "task-tab-shared").is_some(), "{status}");

    let config = config_tab(document, None);
    let slot = element(&config, "config-slot-work/code_3").expect("구성 탭 readonly 행");
    assert!(text(&slot).contains("브랜치 없음 @1a857e55"), "{slot}");
    assert!(text(&slot).contains("부모 main · 같음"), "{slot}");
    assert!(element(&config, "verify-edit-work/code_3").is_some());
    assert!(element(&config, "slot-remove-work/code_3").is_none());
}

// ── 설정 탭과 질문형 (UI-4) ─────────────────────────────────────────────

fn settings_keys() -> ConfKeysDocument {
    serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/conf-keys.sample.json"))
        .expect("시험 자료 conf-keys.sample.json")
}

fn conf_values(pairs: &[(&str, &str)]) -> ConfValues {
    ConfValues::new(pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect())
}

fn demo_values() -> ConfValues {
    conf_values(&[("qa.live.cmd", "python3"), ("ctx.checkpoint_at_pct", "75"), ("delegate_enabled", "true"),
                  ("nope.nope", "1"), ("upstream.path", "/projects/framework"), ("delegate.developer.harness", "claude")])
}

fn settings_conf(missing_required: &[&str], missing_for_latest: Value) -> ConfSection {
    serde_json::from_value(json!({
        "ctx_budget": {"claude": {"status": "error", "reason": "claude 기록 없음"}},
        "missing_required": missing_required,
        "unknown": ["delegate_enabled", "nope.nope"],
        "nonstandard": [{"key": "ctx.checkpoint_at_pct", "value": "75", "default": "70"}],
        "missing_for_latest": missing_for_latest,
    })).expect("판정 절")
}

/// 문자열 그리기 시험의 설정 바깥 — 누르지 않으므로 뒤쪽은 불리면 멈춘다. 보기 선택 저장소 값만 정한다.
fn still_bridge(show_unset: bool) -> SettingsBridge {
    SettingsBridge::new(SettingsCalls {
        conf_save: Box::new(|_, _| panic!("문자열 그리기 시험은 저장을 부르지 않는다")),
        conf_reset: Box::new(|_, _| panic!("문자열 그리기 시험은 되돌리기를 부르지 않는다")),
        delegate_models: Box::new(|_, _| panic!("문자열 그리기 시험은 모델 목록을 부르지 않는다")),
        upstream_set: Box::new(|_, _| panic!("문자열 그리기 시험은 원본 위치를 바꾸지 않는다")),
        load_show_unset: Box::new(move || show_unset),
        save_show_unset: Box::new(|_| panic!("문자열 그리기 시험은 보기 선택을 적지 않는다")),
        local_time: Box::new(|iso| format!("현지 {iso}")),
    })
}

fn no_reload(_: String) {
    panic!("문자열 그리기 시험은 다시 읽기를 부르지 않는다");
}

/// 문자열 그리기 시험의 갱신·어댑터 바깥 — 누르지 않으므로 불리면 멈춘다.
fn still_update_bridge() -> UpdateBridge {
    UpdateBridge::new(UpdateCalls {
        update_preview: Box::new(|_| panic!("문자열 그리기 시험은 미리 보기를 부르지 않는다")),
        update_apply: Box::new(|_| panic!("문자열 그리기 시험은 적용을 부르지 않는다")),
        adapters: Box::new(|_| panic!("문자열 그리기 시험은 어댑터 판정을 부르지 않는다")),
        adapter_accept: Box::new(|_, _| panic!("문자열 그리기 시험은 수용을 부르지 않는다")),
        adapter_matrix: Box::new(|| panic!("문자열 그리기 시험은 전체 보기를 부르지 않는다")),
    })
}

fn no_adapter_conf(_: ConfSection) {
    panic!("문자열 그리기 시험은 어댑터 판정을 받지 않는다");
}

#[component]
fn SettingsIn(light: Option<Entry>, settings: Option<SettingsEntry>, show_unset: bool, adapter_conf: Option<ConfSection>) -> Element {
    let bridge = use_hook(|| still_bridge(show_unset));
    let update_bridge = use_hook(still_update_bridge);
    rsx! { SettingsTab { light, settings, bridge, on_reload: no_reload, update_bridge, adapter_conf, on_adapter_conf: no_adapter_conf,
                         start_asking: false } }
}

fn settings_tab(conf: ConfSection, values: ConfValues, show_unset: bool) -> String {
    settings_tab_with(conf, values, show_unset, None)
}

fn settings_tab_with(conf: ConfSection, values: ConfValues, show_unset: bool, adapter_conf: Option<ConfSection>) -> String {
    let mut document = fixture();
    document.conf = conf;
    let light = entry(document);
    let settings = Some(SettingsEntry { keys: Some(settings_keys()), values: Some(values), ..Default::default() });
    in_run(rsx! { SettingsIn { light, settings, show_unset, adapter_conf } })
}

/// SettingsTab 5·6·8·10 — 첫 진입은 배지가 있는 첫 절(runtime)이고 그 절의 행만 선다. 왼쪽 목록은 레지스트리 그룹 순서 + 그 밖의
/// 키 + 어댑터 파일이고 배지 수가 붙는다. 배너는 넷을 세고 모름을 말한다. 필수 누락 행에 표시가 선다.
#[test]
fn first_view_is_the_first_marked_group_with_nav_marks_and_banner() {
    let html = settings_tab(settings_conf(&["qa.live.cmd"], Value::Null), demo_values(), false);
    let nav = text(&element(&html, "settings-nav").expect("settings-nav"));
    assert_eq!(nav, "프로젝트 정보실행·테스트1사용자업데이트컨텍스트 한도도구별 설정작업 위임그 밖의 키2어댑터 파일");
    assert_eq!(text(&element(&html, "nav-marks-runtime").expect("배지 수")), "1");
    assert!(element(&html, "nav-marks-ctx").is_none());
    assert!(element(&html, "group-runtime").is_some() && element(&html, "conf-qa.live.cmd").is_some(), "{html}");
    assert!(element(&html, "conf-ctx.checkpoint_at_pct").is_none());
    assert!(text(&element(&html, "conf-qa.live.cmd").expect("qa.live.cmd")).contains("! 필수 누락"));
    assert_eq!(text(&element(&html, "settings-banner").expect("배너")),
               "필수 누락 1 · 표준과 다른 값 1 · 갱신하면 필요 모름");
    assert!(element(&html, "settings-command").is_none() && !html.contains(r#"role="alert""#));
}

/// SettingsTab 10 — 앞 절에 배지가 없으면 첫 진입은 그 밖의 키 절이고, 모르는 항목 표시가 선다(v1.10 구표기 키도 모르는 항목, 폐지 배지
/// 없음). 갱신하면 필요 목록이 있으면 그 행에 표시가 선다.
#[test]
fn extra_keys_show_unknown_marks() {
    let html = settings_tab(settings_conf(&[], json!(["qa.platforms"])), demo_values(), true);
    assert!(text(&element(&html, "conf-qa.platforms").expect("qa.platforms")).contains("갱신하면 필요"), "{html}");
    let html = settings_tab(settings_conf(&[], Value::Null), demo_values(), false);
    assert!(element(&html, "group-그 밖의 키").is_some(), "{html}");
    let old = text(&element(&html, "conf-delegate_enabled").expect("구표기 키 행"));
    assert!(old.contains("모르는 항목") && !old.contains("폐지") && !old.contains("대체"), "{old}");
    assert!(text(&element(&html, "conf-nope.nope").expect("모르는 행")).contains("모르는 항목"));
}

/// 모듈마다의 줄이 접히지 않고, 비어 있으면 물려받을 값을 보인다. 물려주는 줄에는 그 설명이, 절의 머리에는 엔진의 글이 선다.
#[test]
fn module_rows_show_the_values_they_take() {
    let marked = settings_conf(&["delegate.idle_timeout"], Value::Null);
    let values = conf_values(&[("delegate.developer.harness", "claude"), ("delegate.developer.model", "sonnet"),
                               ("delegate.developer.order.harness", "codex")]);
    let html = settings_tab(marked, values, false);
    let line = |unit: &str| text(&element(&html, &format!("unit-{unit}")).unwrap_or_else(|| panic!("{unit}: {html}")));
    assert!(line("delegate.developer.coupon").contains("구현 coupon(보통)")
            && line("delegate.developer.coupon").contains("구현(보통) 값을 씀: claude, sonnet"), "{}", line("delegate.developer.coupon"));
    for unit in ["delegate.developer.coupon.hard", "delegate.developer.order.hard"] {
        assert!(line(unit).contains("구현(어려움) 값을 씀: 지금 비어 있음. 기본 동작: "), "{}", line(unit));
    }
    assert!(!line("delegate.developer.order").contains("값을 씀"), "직접 정한 줄: {}", line("delegate.developer.order"));
    assert!(line("delegate.developer").contains("비어 있는 모듈 줄도 이 값을 쓴다"));
    assert!(element(&html, "unit-delegate.architect").is_none_or(|row| !row.contains("모듈 줄도")));
    assert_eq!(text(&element(&html, "group-note-delegate").expect("절의 글")), "저장한 값은 다음에 새로 띄우는 세션부터 씁니다.");
}

/// SettingsTab 14·22 — 행은 키 문자열을 글자로 세우지 않고(설명 줄 툴팁에만), 새 키 칸은 runtime 절 하나에만 군 이름과 선다.
#[test]
fn rows_hide_key_strings_and_one_free_input_stands_in_runtime() {
    let html = settings_tab(settings_conf(&["qa.live.cmd"], Value::Null), demo_values(), true);
    for key in ["qa.live.cmd", "qa.platforms"] {
        let row = element(&html, &format!("conf-{key}")).expect(key);
        assert!(!text(&row).contains(key), "{key}: {row}");
        assert!(row.contains(&format!(r#"title="{key}""#)), "{key}: {row}");
    }
    assert_eq!(html.matches(r#"data-testid="new-key-input""#).count(), 1);
    assert!(text(&element(&html, "new-key-runtime").expect("새 키 자리")).contains("운영체제별 테스트 명령"));
}

/// SettingsTab 45·46 — 설정 조회가 실패했거나 판정을 나르는 가벼운 절이 없으면 사유만 서고 배지·표는 없다. 읽기 전에는 불러오는 중이다.
#[test]
fn failed_or_missing_reads_show_the_reason_only() {
    let failure = |message: &str| BridgeError { kind: "old-generation".to_string(), message: message.to_string(),
                                                stderr: String::new(), rc: Some(2) };
    let settings = Some(SettingsEntry { error: Some(failure("먼저 갱신하라.")), ..Default::default() });
    let html = in_run(rsx! { SettingsIn { light: entry(fixture()), settings, show_unset: false, adapter_conf: None } });
    assert!(text(&html).contains("설정을 읽지 못했습니다. 먼저 갱신하라."), "{html}");
    assert!(element(&html, "settings-banner").is_none());
    let light = Some(Entry { error: Some(failure("10초 안에 응답이 없다")), ..Default::default() });
    let settings = Some(SettingsEntry { keys: Some(settings_keys()), values: Some(demo_values()), ..Default::default() });
    let html = in_run(rsx! { SettingsIn { light, settings, show_unset: false, adapter_conf: None } });
    assert!(text(&html).contains("설정을 읽지 못했습니다. 10초 안에 응답이 없다"), "{html}");
    assert!(element(&html, "settings-nav").is_none());
    let html = in_run(rsx! { SettingsIn { light: None, settings: None, show_unset: false, adapter_conf: None } });
    assert!(text(&html).contains("설정을 불러오는 중입니다."), "{html}");
    let html = dioxus_ssr::render_element(rsx! { ProjectRunProvider { run: None,
        SettingsIn { light: None, settings: None, show_unset: false, adapter_conf: None } } });
    assert!(text(&html).contains("프로젝트를 고르면 설정이 나타납니다."), "{html}");
}

/// 질문형 하나 — 끝내기 처리기는 부품 안에서 만든다(런타임 밖에서 만들면 Dioxus 가 멈춘다).
#[component]
fn QuestionIn(rows: Vec<pm_manager_model::SettingRow>, values: ConfValues) -> Element {
    rsx! { QuestionMode { rows, values, on_finish: move |_: Edits| {} } }
}

/// QuestionMode 1·2·4 — 권장값이 있는 항목은 미리 채우고 사람 값은 덮지 않는다. 제목은 사람 말 이름이고 키는 툴팁에만 있다.
#[test]
fn question_mode_prefills_recommended_and_titles_by_label() {
    let rows = pm_manager_model::question_rows(&pm_manager_model::build_sections(&settings_keys(), &[]));
    let recommended: Vec<_> = rows.iter().filter(|row| row.recommended.is_some()).cloned().collect();
    let row = recommended[0].clone();
    let html = dioxus_ssr::render_element(rsx! { QuestionIn { rows: vec![row.clone()], values: conf_values(&[]) } });
    assert!(html.contains(&format!(r#"value="{}""#, row.recommended.clone().expect("권장값"))), "{html}");
    let html = dioxus_ssr::render_element(rsx! {
        QuestionIn { rows: vec![row.clone()], values: conf_values(&[(&row.key, "사람이 정한 값")]) } });
    assert!(html.contains(r#"value="사람이 정한 값""#), "{html}");
    let html = dioxus_ssr::render_element(rsx! { QuestionIn { rows: rows.clone(), values: conf_values(&[]) } });
    let title = element(&html, "question-key").expect("question-key");
    assert_eq!(text(&title), rows[0].label);
    assert!(title.contains(&format!(r#"title="{}""#, rows[0].key)));
    assert!(text(&element(&html, "fill-recommended").expect("권장값 채우기")).contains(&format!("({}개)", recommended.len())));
}

// ── 갱신 탭과 어댑터 절 (UI-5) ──────────────────────────────────────────

#[component]
fn UpdateIn(light: Option<Entry>, adapter_conf: Option<ConfSection>, check: Option<CheckEntry>) -> Element {
    let bridge = use_hook(still_update_bridge);
    rsx! { UpdateTab { light, check, adapter_conf, bridge, on_applied: no_reload } }
}

fn update_tab(adapter_conf: Option<ConfSection>) -> String {
    in_run(rsx! { UpdateIn { light: entry(fixture()), adapter_conf, check: None } })
}

const LATEST_COMMIT: &str = "1111111111112222222222222222222222222222";

/// 엔진 `update --check --json` 꼴의 답(`latest` 는 `no-release` 에서 null).
fn check_entry(state: &str) -> CheckEntry {
    let latest = if state == "no-release" { Value::Null } else { json!({"version": "v2.1.0", "commit": LATEST_COMMIT}) };
    let release = if state == "no-release" { "" } else { "https://example.invalid/o/r/releases" };
    let document = json!({"schema": 1, "state": state, "release": release,
                          "current": {"version": "v2.0.0", "commit": "0".repeat(40)}, "latest": latest});
    CheckEntry { reply: Ok(serde_json::from_value(document).expect("확인 문서")), at: NOW_MS }
}

fn failed_check() -> CheckEntry {
    let error = BridgeError { kind: "engine".to_string(), message: "pm 이 종료 코드 1 로 끝났다: [중단] 받는 곳의 최신 판을 확인하지 못했다".to_string(),
                              stderr: "[중단] 받는 곳의 최신 판을 확인하지 못했다: x (curl 종료 코드 6: 못 닿음)\n".to_string(), rc: Some(1) };
    CheckEntry { reply: Err(error), at: NOW_MS }
}

/// 갱신 탭 머리는 `<지금 판> ↔ <최신 칸>` 이고 최신 칸은 확인 결과 여섯 꼴이다 — 확인 전, 갱신 있음, 최신, 최신보다 높음, 받는 곳 없음,
/// 모름(아래 줄에 까닭). 배지가 없는 꼴은 같은 그림에 최신 칸 글이 있다.
#[test]
fn update_tab_head_tells_the_six_check_states() {
    let head = |check: Option<CheckEntry>| {
        let html = in_run(rsx! { UpdateIn { light: entry(fixture()), adapter_conf: None, check } });
        let latest = text(&element(&html, "update-latest").expect("최신 칸"));
        let badge = element(&html, "update-badge").map(|badge| (text(&badge), badge.contains("amber")));
        let failure = element(&html, "check-failure").map(|line| text(&line));
        let tab = text(&element(&html, "UpdateTab").expect("갱신 탭"));
        assert!(tab.starts_with(&format!("{}↔{latest}", fixture().engine_rev)), "{tab}");
        (latest, badge, failure)
    };
    assert_eq!(head(None), ("확인 전".to_string(), None, None));
    assert_eq!(head(Some(check_entry("newer"))), ("v2.1.0".to_string(), Some(("갱신 있음 ↑".to_string(), true)), None));
    assert_eq!(head(Some(check_entry("same"))), ("v2.1.0".to_string(), Some(("최신".to_string(), false)), None));
    assert_eq!(head(Some(check_entry("older"))), ("v2.1.0".to_string(), Some(("최신보다 높음".to_string(), false)), None));
    assert_eq!(head(Some(check_entry("no-release"))), ("받는 곳 없음(개발 판 고정)".to_string(), None, None));
    assert_eq!(head(Some(failed_check())),
               ("모름".to_string(), None,
                Some("최신 판을 확인하지 못했다 — pm 이 종료 코드 1 로 끝났다: [중단] 받는 곳의 최신 판을 확인하지 못했다".to_string())));
}

/// 머리글은 받는 곳의 최신을 읽었을 때만 `최신 <판>` 을 보인다(같음·새 판·낮은 최신). 받는 곳 없음·실패·확인 전은 그 글이 없고 이름과
/// 판은 그대로다.
#[test]
fn header_shows_the_latest_version_only_after_a_comparison() {
    let latest = |check: Option<CheckEntry>| {
        let html = dioxus_ssr::render_element(rsx! { Header { name: "demo", entry: entry(fixture()), check } });
        assert!(text(&html).starts_with(&format!("demo{}", fixture().engine_rev)), "{html}");
        element(&html, "header-latest").map(|span| text(&span))
    };
    for state in ["newer", "same", "older"] {
        assert_eq!(latest(Some(check_entry(state))).as_deref(), Some("최신 v2.1.0"), "{state}");
    }
    assert_eq!(latest(Some(check_entry("no-release"))), None);
    assert_eq!(latest(Some(failed_check())), None);
    assert_eq!(latest(None), None);
}

#[component]
fn BarWithCheck(clock: String, busy: bool) -> Element {
    let area = |clock: &str, busy: bool| AreaState { clock: clock.to_string(), error: None, busy };
    rsx! { RefreshBar { light: area("10:00:00", false), heavy: area("조회 전", false), check: area(&clock, busy), on_refresh: move |_| {} } }
}

/// 새로고침 줄의 `최신 판` 영역 — 조회 시각 글과 조회 중 흐림이고, 확인 못 함의 오류 글은 이 영역에 없다(행과 탭이 보인다).
#[test]
fn refresh_bar_has_a_latest_version_area() {
    let html = dioxus_ssr::render_element(rsx! { BarWithCheck { clock: "10:00:01", busy: true } });
    let check = element(&html, "area-check").expect("최신 판 영역");
    assert_eq!(text(&check), "최신 판 10:00:01");
    assert!(check.contains(r#"data-busy="true""#) && check.contains("opacity-50"), "{check}");
    let idle = dioxus_ssr::render_element(rsx! { BarWithCheck { clock: "조회 전", busy: false } });
    let idle = element(&idle, "area-check").expect("최신 판 영역");
    assert_eq!(text(&idle), "최신 판 조회 전");
    assert!(idle.contains(r#"data-busy="false""#) && !idle.contains("opacity-50"), "{idle}");
}

/// 시간 상한에 걸린 호출의 받은 출력(오류의 `stderr` 칸)은 시간 초과일 때만 실패 글 아래에 보인다(T-1158 P-7).
#[test]
fn received_output_shows_only_for_a_timeout_that_received_something() {
    let failure = |kind: &str, stderr: &str| BridgeError { kind: kind.to_string(), message: "글".to_string(),
                                                           stderr: stderr.to_string(), rc: None };
    let shown = dioxus_ssr::render_element(rsx! { ReceivedOutput { failure: failure("timeout", "받기: 1/3\n") } });
    let received = text(&element(&shown, "received-output").expect("받은 출력"));
    assert!(received.starts_with("끊기 전까지 받은 출력") && received.contains("받기: 1/3"), "{received}");
    for (kind, stderr) in [("timeout", ""), ("engine", "표준 오류"), ("spawn", "x")] {
        let html = dioxus_ssr::render_element(rsx! { ReceivedOutput { failure: failure(kind, stderr) } });
        assert!(element(&html, "received-output").is_none(), "{kind}: {html}");
    }
}

/// UpdateTab 4 — "갱신하면 필요한 설정" 줄은 어댑터 절이 받아 온 판정이 목록일 때만 선다(가벼운 절의 목록은 보지 않는다).
#[test]
fn missing_for_latest_line_comes_only_from_the_adapter_reply() {
    assert_eq!(fixture().conf.missing_for_latest, Some(Vec::new()));
    let without = update_tab(None);
    assert!(element(&without, "missing-for-latest").is_none() && element(&without, "update-preview").is_some());
    let loaded = update_tab(Some(settings_conf(&[], json!(["qa.platforms"]))));
    assert_eq!(text(&element(&loaded, "missing-for-latest").expect("줄")), "갱신하면 필요한 설정 1");
    let unknown = update_tab(Some(settings_conf(&[], Value::Null)));
    assert!(element(&unknown, "missing-for-latest").is_none() && element(&unknown, "update-apply").is_some());
}

/// 진행 중인 세션 수 글은 세션이 있을 때만 [적용] 옆에 선다(시험 자료는 열린 기록 둘).
#[test]
fn live_session_count_shows_only_while_sessions_run() {
    let busy = update_tab(None);
    assert!(text(&element(&busy, "UpdateTab").expect("갱신 탭")).contains("적용진행 중인 세션 2"), "{busy}");
    let mut document = fixture();
    document.slots.retain(|row| !row.alive);
    let quiet = in_run(rsx! { UpdateIn { light: entry(document), adapter_conf: None, check: None } });
    assert!(element(&quiet, "update-apply").is_some() && !quiet.contains("진행 중인 세션"), "{quiet}");
}

/// UpdateTab 12 — 고른 프로젝트가 없으면 안내만 있고 단추가 없다.
#[test]
fn update_tab_without_project_has_no_buttons() {
    let html = dioxus_ssr::render_element(rsx! {
        ProjectRunProvider { run: None, UpdateIn { light: None, adapter_conf: None, check: None } }
    });
    assert_eq!(text(&element(&html, "UpdateTab").expect("갱신 탭")), "프로젝트를 고르면 갱신 상태가 온다");
    assert!(element(&html, "update-apply").is_none() && element(&html, "update-preview").is_none());
}

/// 설정 탭의 다섯 번째 목록은 어댑터 절이 받아 온 판정으로 바뀐다 — 가벼운 절의 null(모름)을 목록이 덮고 행 표시가 선다.
#[test]
fn settings_banner_takes_the_fifth_list_from_the_adapter_reply() {
    let before = settings_tab(settings_conf(&["qa.live.cmd"], Value::Null), demo_values(), false);
    assert!(text(&element(&before, "settings-banner").expect("배너")).ends_with("갱신하면 필요 모름"));
    let after = settings_tab_with(settings_conf(&["qa.live.cmd"], Value::Null), demo_values(), false,
                                  Some(settings_conf(&[], json!(["qa.live.cmd"]))));
    assert_eq!(text(&element(&after, "settings-banner").expect("배너")),
               "필수 누락 1 · 표준과 다른 값 1 · 갱신하면 필요 1");
    assert!(text(&element(&after, "conf-qa.live.cmd").expect("행")).contains("갱신하면 필요"), "{after}");
}

// ── 새 프로젝트 대화와 확인 대화 (T-1112) ──

/// 그리기만 보는 앱 묶음 — 기본값 조회는 답하지 않고(대화의 첫 그림), 나머지는 불리면 멈춘다.
fn still_app_bridge() -> AppBridge {
    AppBridge::new(AppCalls {
        list_projects: Box::new(|| panic!("그리기 시험은 목록을 부르지 않는다")),
        add_project: Box::new(|_| panic!("그리기 시험은 등록하지 않는다")),
        remove_project: Box::new(|_| panic!("그리기 시험은 해제하지 않는다")),
        status: Box::new(|_, _, _, _| panic!("그리기 시험은 현황을 부르지 않는다")),
        conf_keys: Box::new(|_| panic!("그리기 시험은 설정을 부르지 않는다")),
        conf_values: Box::new(|_| panic!("그리기 시험은 설정을 부르지 않는다")),
        update_check: Box::new(|_| panic!("그리기 시험은 새 판을 확인하지 않는다")),
        apply_defaults: Box::new(|| Box::pin(futures::future::pending())),
        apply_new: Box::new(|_| panic!("그리기 시험은 적용하지 않는다")),
        choose_folder: Box::new(|| panic!("그리기 시험은 폴더를 고르지 않는다")),
        subscribe_changes: Box::new(|_| panic!("그리기 시험은 알림을 듣지 않는다")),
        visible: Box::new(|| panic!("그리기 시험은 창 보임을 묻지 않는다")),
        on_visibility: Box::new(|_| panic!("그리기 시험은 창 보임을 듣지 않는다")),
        sleep: Box::new(|_| panic!("그리기 시험은 기다리지 않는다")),
    })
}

#[component]
fn NewProjectIn() -> Element {
    let bridge = use_hook(still_app_bridge);
    rsx! { NewProjectDialog { bridge, on_close: move |_| {}, on_applied: move |_: String| {} } }
}

/// NewProjectDialog 첫 그림 — 제목·닫기 이름표·`(고르지 않음)`·[폴더 선택]·이름표 넷이 React 와 같고, 폴더를 고르기 전에는
/// [적용] 이 꺼져 있다. 기본값이 오기 전이라 하네스 라디오와 경고·로그·확인 대화는 없다.
#[test]
fn new_project_first_render_matches_react() {
    let html = dioxus_ssr::render_element(rsx! { NewProjectIn {} });
    let dialog = element(&html, "new-project").expect("대화");
    assert!(dialog.contains("<h2 class=\"font-medium\">새 프로젝트 적용</h2>"), "{dialog}");
    assert!(dialog.contains(r#"aria-label="새 프로젝트 닫기""#), "{dialog}");
    assert_eq!(text(&element(&html, "new-dest").expect("폴더 칸")), "(고르지 않음)");
    assert_eq!(text(&dialog), "새 프로젝트 적용폴더(고르지 않음)폴더 선택하네스이름prefixareaowner적용");
    for label in ["이름", "prefix", "area", "owner"] {
        assert!(dialog.contains(&format!(r#"aria-label="{label}""#)), "{label}");
    }
    assert!(!dialog.contains("upstream"), "{dialog}");
    let apply = element(&html, "new-apply").expect("적용 단추");
    assert!(has_attribute(&apply, "disabled") && text(&apply) == "적용", "{apply}");
    assert!(!dialog.contains(r#"type="radio""#) && !dialog.contains("role=\"alert\""), "{dialog}");
    assert!(element(&html, "new-log").is_none() && element(&html, "prefix-confirm").is_none());
}

/// 강제 닫기 대화(`value` 없음)는 승인 값 줄을 그리지 않는다 — 그 명령에는 `--user-ack` 가 붙지 않는다. 승인 값을 쓰는 대화는
/// 같은 부품에서 값 줄을 그린다.
#[component]
fn ConfirmIn(title: String, value: Option<String>) -> Element {
    rsx! { ConfirmDialog { title, note: "설명", value, on_confirm: move |_| {}, on_cancel: move |_| {} } }
}

#[test]
fn force_close_dialog_has_no_ack_value_line() {
    let without = dioxus_ssr::render_element(rsx! { ConfirmIn { title: "work/app_3 의 열린 기록을 닫는다 — 계속?", value: None } });
    let dialog = element(&without, "confirm-dialog").expect("확인 대화");
    assert_eq!(text(&dialog), "work/app_3 의 열린 기록을 닫는다 — 계속?설명승인취소");
    assert!(element(&without, "confirm-value").is_none(), "{without}");
    let with = dioxus_ssr::render_element(rsx! {
        ConfirmIn { title: "슬롯 work/app_3 을 제거한다 — 승인?", value: Some("work/app_3".to_string()) }
    });
    assert_eq!(text(&element(&with, "confirm-value").expect("값 줄")), "--user-ack work/app_3");
}

/// 목록 행의 맞춤 상태 배지(T-1182 PM-9, 확정 설계 3.4절) — 기록이 옛 판(`behind`)이면 `맞출 것`, 새 판(`ahead`)이면 `pm 이 옛 판`
/// (amber), 같으면 없다. 마우스 글은 두 판과 할 일이다. 모르는 `state` 는 현황을 읽지 못한 것이다.
#[test]
fn row_sync_badges_follow_the_engine_state() {
    let with_state = |state: &str, recorded: &str| {
        let mut value: Value = serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/status.sample.json")).expect("자료");
        value["sync"]["state"] = json!(state);
        value["sync"]["recorded"]["version"] = json!(recorded);
        serde_json::from_value::<StatusDocument>(value)
    };
    let badge = |document: StatusDocument| {
        let html = dioxus_ssr::render_element(rsx! { ListRow { light: entry(document).expect("값"), check: None } });
        element(&element(&html, "project-demo").expect("demo 행"), "sync-demo")
    };
    assert_eq!(badge(with_state("same", "v1.7.13").expect("같음")), None);
    let behind = badge(with_state("behind", "v0.0.1").expect("옛 판")).expect("맞출 것 배지");
    assert_eq!(text(&behind), "맞출 것");
    assert!(behind.contains(r#"title="맞춘 판 v0.0.1 (0123456789ab) 이 이 PC 의 pm v1.7.13 (0123456789ab) 보다 옛 판이다. 다음 명령이 맞춘다""#), "{behind}");
    let ahead = badge(with_state("ahead", "v9.0.0").expect("새 판")).expect("pm 이 옛 판 배지");
    assert_eq!(text(&ahead), "pm 이 옛 판");
    assert!(ahead.contains("amber") && ahead.contains("pm update 로 올린다"), "{ahead}");
    assert!(with_state("later", "v1.7.13").is_err(), "모르는 갈래를 받았다");
}

/// 목록 행의 오류 배지 — 문서 판이 낮은 `old-generation` 만 "먼저 갱신" 이고, 종료 코드·시간 초과 같은 그 밖의 오류는
/// "읽기 실패" 다(갱신으로 풀리지 않는 실패에 갱신을 권하지 않는다). 배지 title 은 오류의 자세한 쪽 그대로다.
#[component]
fn ListWithRowError(kind: String) -> Element {
    let error = BridgeError { kind, message: "글".to_string(), stderr: "표준 오류".to_string(), rc: Some(1) };
    rsx! { ListRow { light: Entry { error: Some(error), ..Default::default() }, check: None } }
}

/// demo 행 하나의 목록 — 가벼운 절 값과 새 판 확인 값.
#[component]
fn ListRow(light: Entry, check: Option<CheckEntry>) -> Element {
    let light = std::collections::HashMap::from([(DEMO.to_string(), light)]);
    let check = check.map(|check| (DEMO.to_string(), check)).into_iter().collect();
    let projects = vec![Project { path: DEMO.to_string(), name: "demo".to_string() }];
    rsx! {
        ProjectList { projects, light, check, selected: None, list_error: None, on_select: move |_: String| {},
                      on_open_matrix: move |_| {}, on_new: move |_| {}, on_add: move |_| {}, on_remove: move |_: String| {} }
    }
}

/// 목록 행의 새 판 배지 — 새 판은 `갱신 있음 ↑`(amber, 마우스 글은 최신 판과 커밋 12자), 받는 곳 없음은 `받는 곳 없음`, 확인 못 함은
/// `갱신 모름`(마우스 글은 표준 오류). 같음·낮은 최신·확인 전은 배지가 없고(행의 판 글은 있다), 현황 오류 배지가 선 행에는 `갱신 모름`
/// 을 더 내지 않는다.
#[test]
fn row_check_badges_follow_the_engine_state() {
    let row = |light: Entry, check: Option<CheckEntry>| {
        let html = dioxus_ssr::render_element(rsx! { ListRow { light, check } });
        let row = element(&html, "project-demo").expect("demo 행");
        (row.clone(), element(&row, "check-demo"))
    };
    let read = || entry(fixture()).expect("값");
    let (_, newer) = row(read(), Some(check_entry("newer")));
    let newer = newer.expect("갱신 있음 배지");
    assert_eq!(text(&newer), "갱신 있음 ↑");
    assert!(newer.contains(r#"title="v2.1.0 (111111111111)""#) && newer.contains("amber"), "{newer}");
    let (_, no_release) = row(read(), Some(check_entry("no-release")));
    let no_release = no_release.expect("받는 곳 없음 배지");
    assert!(text(&no_release) == "받는 곳 없음" && no_release.contains("slate"), "{no_release}");
    let (_, unknown) = row(read(), Some(failed_check()));
    let unknown = unknown.expect("갱신 모름 배지");
    assert_eq!(text(&unknown), "갱신 모름");
    assert!(unknown.contains("curl 종료 코드 6"), "{unknown}");
    for check in [Some(check_entry("same")), Some(check_entry("older")), None] {
        let (html, badge) = row(read(), check.clone());
        assert!(badge.is_none() && text(&html).contains(&fixture().engine_rev), "{check:?}: {html}");
    }
    let status_error = BridgeError { kind: "engine".to_string(), message: "글".to_string(), stderr: String::new(), rc: Some(1) };
    let (html, badge) = row(Entry { error: Some(status_error), ..Default::default() }, Some(failed_check()));
    assert!(badge.is_none() && text(&html).contains("읽기 실패"), "{html}");
}

fn row_badges(kind: &str) -> String {
    let html = dioxus_ssr::render_element(rsx! { ListWithRowError { kind: kind.to_string() } });
    element(&html, "project-demo").expect("demo 행")
}

#[test]
fn only_an_old_generation_row_error_asks_to_update_first() {
    let old = row_badges("old-generation");
    assert!(old.contains("먼저 갱신") && !old.contains("읽기 실패"), "{old}");
    assert!(old.contains(r#"title="표준 오류""#), "{old}");
    for kind in ["engine", "timeout", "spawn", "not-json", "invalid-path"] {
        let row = row_badges(kind);
        assert!(row.contains("읽기 실패") && !row.contains("먼저 갱신"), "{kind}: {row}");
    }
}

// ── 세션 표 ──

fn no_rename(_: RenameTarget) {
    panic!("문자열 그리기 시험은 이름 바꾸기 창을 열지 않는다");
}

#[component]
fn SessionsIn(task: String, entry: SessionsEntry) -> Element {
    rsx! { SessionTable { task, entry, on_rename: no_rename } }
}

fn session_entry() -> SessionsEntry {
    let document = serde_json::from_str(include_str!("../../pm-manager-model/tests/fixtures/session-list.sample.json")).expect("시험 자료");
    SessionsEntry { document: Some(document), error: None }
}

fn session_table(task: &str, entry: SessionsEntry) -> String {
    let task = task.to_string();
    in_run(rsx! { SessionsIn { task, entry } })
}

/// 확인할 세션이 첫 줄의 빨간 점이고, 줄 아래에는 있는 것만 붙는다. PM 의 줄은 바꾸거나 끝낼 수 없다.
#[test]
fn session_rows_show_what_to_check_first() {
    let mut entry = session_entry();
    entry.document.as_mut().expect("목록").sessions[3].attention = Some("움직임이 없다".into());
    let html = session_table("demo", entry);
    assert!(text(&html).starts_with("세션 5개"), "{}", text(&html));
    let order: Vec<&str> = html.match_indices(r#"data-testid="session-dot-"#).map(|(at, found)| &html[at + found.len()..at + found.len() + 1]).collect();
    assert_eq!(order, ["4", "1", "2", "3", "6"]);
    let row = |id: i64| element(&html, &format!("session-{id}")).unwrap_or_else(|| panic!("{id}: {html}"));
    let dot = |id: i64| element(&html, &format!("session-dot-{id}")).expect("점");
    assert!(dot(4).contains(r#"data-dot="red""#) && dot(3).contains(r#"data-dot="orange""#) && dot(6).contains(r#"data-dot="gray""#));
    assert!(text(&row(4)).contains("움직임이 없다"), "{}", text(&row(4)));
    let order_row = text(&row(3));
    for part in ["developer-order", "claude sonnet high", "일하는 중", "63%", "T-0012 구현 (65분)", "2분 전",
                 "고치는 중: work/shop_1/api/order/coupon.rs, work/shop_1/db/coupon.sql", "설정은 claude opus high. 새로 띄우는 세션부터 쓴다"] {
        assert!(order_row.contains(part), "{part}: {order_row}");
    }
    let unknown = text(&row(2));
    assert!(unknown.contains("모름") && unknown.contains("상태를 모른다. `codex` 를 띄우지 못했다"), "{unknown}");
    assert!(!text(&row(4)).contains("설정은") && !text(&row(4)).contains("고치는 중"));
    assert!(element(&html, "session-end-1").is_none() && element(&html, "session-rename-1").is_none() && element(&html, "session-copy-1").is_none());
    assert_eq!(text(&element(&html, "session-end-6").expect("사용자의 세션")), "등록 지우기");
    assert!(element(&html, "session-copy-6").is_none() && element(&html, "session-copy-3").is_some());
    assert_eq!(text(&element(&html, "session-end-3").expect("끝내기")), "끝내기");
}

/// 프로젝트의 Reviewer 는 task 의 표가 아니라 `공용` 의 표에 있다.
#[test]
fn the_reviewer_has_its_own_table() {
    let html = session_table("", session_entry());
    assert!(text(&html).starts_with("세션 1개") && element(&html, "sessions-shared").is_some(), "{html}");
    let row = text(&element(&html, "session-5").expect("Reviewer"));
    for part in ["code-reviewer", "허용 대기", "C-refund 리뷰 (12분, demo)", "허용을 기다린다. 여는 명령으로 창을 열어 정한다", "이름 바꾸기", "끝내기"] {
        assert!(row.contains(part), "{part}: {row}");
    }
    let mut entry = session_entry();
    entry.document.as_mut().expect("목록").sessions.retain(|row| !row.task.is_empty());
    assert!(text(&session_table("", entry)).starts_with("리뷰어 세션이 없다"));
}

/// 고치는 중인 파일이 많으면 접고, 목록이 없거나 비었거나 실패했을 때의 말이 다르다.
#[test]
fn session_table_folds_files_and_tells_missing_from_empty() {
    let mut entry = session_entry();
    let document = entry.document.as_mut().expect("목록");
    document.sessions[2].editing = (0..5).map(|at| format!("work/shop_1/f{at}.rs")).collect();
    let folded = element(&session_table("demo", entry.clone()), "session-3").expect("줄");
    assert!(folded.contains("<details") && text(&folded).contains("고치는 중인 파일 5개"), "{folded}");
    assert!(text(&session_table("none", entry.clone())).starts_with("이 task 에 등록한 세션이 없다"));
    assert!(text(&session_table("demo", SessionsEntry::default())).starts_with("세션 목록을 읽는 중"));
    entry.error = Some(BridgeError { kind: "engine".into(), message: "pm 이 종료 코드 1 로 끝났다: 까닭".into(), stderr: "까닭\n".into(), rc: Some(1) });
    let failed = session_table("demo", entry);
    assert!(element(&failed, "session-3").is_some(), "마지막 목록은 남는다");
    let error = Some(BridgeError { kind: "engine".into(), message: "까닭".into(), stderr: String::new(), rc: Some(1) });
    assert!(text(&session_table("demo", SessionsEntry { document: None, error })).starts_with("세션 목록을 읽지 못했다"));
}

// ── 티켓 ──

/// 차례는 일의 진행, 보드, 티켓, task 탭이다. 읽기 전에는 읽는 중이라고 하고, 버튼은 고른 것이 있어야 나온다.
#[test]
fn tickets_stand_between_the_board_and_the_tasks() {
    let html = in_run(rsx! { StatusTab { light: entry(fixture()), heavy: entry(fixture()), remote: None } });
    let at = |testid: &str| html.find(&format!(r#"data-testid="{testid}""#)).unwrap_or_else(|| panic!("{testid}: {html}"));
    let first_task = html.find(r#"data-testid="task-tab-"#).expect("task 탭");
    assert!(at("progress") < html.find("보드").expect("보드") && text(&element(&html, "progress").expect("진행")) == "일의 진행을 읽는 중");
    assert!(!text(&html).contains("확인 필요"), "{}", text(&html));
    assert!(html.find("보드").expect("보드") < at("tickets") && at("tickets") < first_task);
    let section = text(&element(&html, "tickets").expect("티켓 절"));
    assert!(section.contains("읽는 중") && !section.contains("없다") && element(&html, "tickets-move").is_none() && element(&html, "ticket-detail").is_none(), "{section}");
}

// ── 일의 진행 ──

#[component]
fn ProgressIn(entry: SessionsEntry) -> Element {
    let opened = use_signal(|| None::<String>);
    rsx! { ProgressSection { entry, opened } }
}

/// 요소마다 띄어 읽은 글.
fn words(fragment: &str) -> String {
    text(&fragment.replace('<', " <"))
}

fn progress(entry: SessionsEntry) -> String {
    in_run(rsx! { ProgressIn { entry } })
}

/// 단계마다의 말이 글로 있고, 할 것은 수와 함께 맨 위다. 누르는 것은 복사와 번호뿐이다.
#[test]
fn progress_is_told_in_words() {
    let html = progress(session_entry());
    let shown = words(&html);
    assert!(shown.starts_with("내가 할 것 1 환불 오류 code-reviewer 가 허용을 기다린다. 창을 열어 정한다 여는 명령 복사 PM 이 쉬고 있다(마지막 움직임 12분 전)."), "{shown}");
    let work = element(&html, "work-C-coupon").expect("일");
    let line = words(&work);
    for part in ["demo", "쿠폰 만료 외 1건", "T-0421", "쿠폰 화면", "설계 없음", "구현 중 (1/2 끝)", "리뷰 전", "합치기 전", "developer-order 가 하는 중 (9분)"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert!(work.contains(r#"aria-current="step""#) && work.matches("aria-current").count() == 1, "{work}");
    assert!(shown.contains("진행 중인 일 4") && shown.contains("시작하지 않은 일 1") && !html.contains("C-refund<"), "{shown}");
    assert_eq!(html.matches("<button").count(), 1 + 6, "복사 하나와 티켓 번호");
    let waiting = element(&html, "works-waiting").expect("시작하지 않은 일");
    assert!(!has_attribute(&waiting, "open"), "진행 중인 일이 있으면 접는다");
}

/// 빨간색은 사용자가 할 일에만 쓴다.
#[test]
fn only_my_turn_is_red() {
    let mut entry = session_entry();
    for (turn, mine) in [(Turn::User, true), (Turn::Stuck, false), (Turn::Pm, false), (Turn::Working, false)] {
        let works = &mut entry.document.as_mut().expect("목록").progress.works;
        works.iter_mut().find(|work| work.id == "C-coupon").expect("일").turn = turn;
        let work = element(&progress(entry.clone()), "work-C-coupon").expect("일");
        assert_eq!((work.contains("text-red-700"), work.contains("text-amber-800")), (mine, turn == Turn::Stuck), "{work}");
    }
}

/// 비었을 때, 읽는 중일 때, 읽지 못했을 때의 말이 다르다. 읽지 못했으면 할 것이 없다고 하지 않는다.
#[test]
fn progress_tells_empty_from_unread() {
    let mut entry = session_entry();
    let progress_of = |entry: &mut SessionsEntry, change: &dyn Fn(&mut Progress)| change(&mut entry.document.as_mut().expect("목록").progress);
    progress_of(&mut entry, &|progress| {
        progress.todo.clear();
        progress.works.retain(|work| !work.begun);
    });
    let html = progress(entry.clone());
    assert!(words(&html).contains("내가 할 것 없음") && words(&html).contains("진행 중인 일 없음") && !words(&html).contains("PM 창에서 할 일을 말하면"), "{html}");
    assert!(has_attribute(&element(&html, "works-waiting").expect("시작하지 않은 일"), "open"));
    assert!(!element(&html, "work-C-later").expect("일").contains("demo"), "task 가 하나면 이름을 붙이지 않는다");
    progress_of(&mut entry, &|progress| progress.works.clear());
    assert!(words(&progress(entry)).ends_with("진행 중인 일 없음 PM 창에서 할 일을 말하면 여기에 보인다"));

    let error = Some(BridgeError { kind: "engine".into(), message: "종료 코드 1".into(), stderr: String::new(), rc: Some(1) });
    let failed = words(&progress(SessionsEntry { document: None, error: error.clone() }));
    assert_eq!(failed, "일의 진행과 세션을 읽지 못했다. 종료 코드 1");
    let kept = words(&progress(SessionsEntry { error, ..session_entry() }));
    assert!(kept.starts_with("일의 진행과 세션을 읽지 못했다. 종료 코드 1 내가 할 것 1"), "{kept}");
}

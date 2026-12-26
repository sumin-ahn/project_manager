//! 설정 탭의 행 만들기·판정과 질문형 순서 (`SettingsTab.test.tsx`·`QuestionMode.test.tsx` 가운데 판정 부분), 설정 탭이 읽는
//! 문서 칸, 설정 호출의 이름·인자. 키 레지스트리는 TypeScript 화면과 같은 시험 자료(실 엔진 산출)를 읽는다.

use pm_manager_model::*;
use serde_json::json;
use std::collections::BTreeSet;

fn keys() -> ConfKeysDocument {
    serde_json::from_str(include_str!("fixtures/conf-keys.sample.json"))
        .expect("시험 자료 conf-keys.sample.json")
}

fn values(pairs: &[(&str, &str)]) -> ConfValues {
    ConfValues::new(pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect())
}

/// `SettingsTab.test.tsx` 의 VALUES — 필수 누락 1(runtime 절 밖)·모르는 2(v1.10 구표기 키 포함)·원본 위치·값이 있는 위임 도구.
fn demo_values() -> ConfValues {
    values(&[("qa.live.cmd", "python3"), ("ctx.checkpoint_at_pct", "75"), ("delegate_enabled", "true"), ("nope.nope", "1"),
             ("upstream.path", "/projects/framework"), ("delegate.developer.harness", "claude")])
}

fn conf(missing_for_latest: serde_json::Value) -> ConfSection {
    serde_json::from_value(json!({
        "ctx_budget": {"claude": {"status": "error", "reason": "기록 없음"}},
        "missing_required": ["qa.live.cmd"],
        "unknown": ["delegate_enabled", "nope.nope"],
        "nonstandard": [{"key": "ctx.checkpoint_at_pct", "value": "75", "default": "70"}],
        "missing_for_latest": missing_for_latest,
    })).expect("판정 절")
}

fn rows() -> Vec<SettingRow> {
    build_sections(&keys(), &[]).into_iter().flat_map(|section| section.rows).collect()
}

fn row(key: &str) -> SettingRow {
    rows().into_iter().find(|row| row.key == key).unwrap_or_else(|| panic!("행 {key}"))
}

// ── 항목 목록 구성 ──

/// 패턴 군은 전개된 실명으로 펼쳐지고 conf 에만 있는 키는 "그 밖의 키" 절에 값 순서대로 모인다. 군 이름 자체와
/// `upstream.path` 는 행이 아니고(레지스트리가 아는 키라 그 밖의 키로도 가지 않는다), 절 순서는 레지스트리 그룹 순서다.
#[test]
fn sections_expand_patterns_and_gather_conf_only_keys_in_registry_order() {
    let keys = keys();
    let names = value_names(&demo_values(), &Edits::default());
    let sections = build_sections(&keys, &names);
    let all: Vec<&str> = sections.iter().flat_map(|section| section.rows.iter().map(|row| row.key.as_str())).collect();
    assert!(all.contains(&"harness.claude.ctx_window_tokens") && all.contains(&"delegate.developer.model"), "{all:?}");
    assert!(!all.contains(&FREE_INPUT_FAMILY) && !all.contains(&UPSTREAM_PATH_KEY), "{all:?}");
    let extra = sections.last().expect("절");
    assert_eq!(extra.group, EXTRA_GROUP);
    assert_eq!(extra.rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(), ["delegate_enabled", "nope.nope"]);
    assert_eq!((extra.rows[0].label.as_str(), extra.rows[0].default.clone(), extra.rows[0].unset.clone()),
               ("delegate_enabled", None, None));
    let groups: Vec<&str> = sections.iter().map(|section| section.group.as_str()).collect();
    assert_eq!(groups, ["project", "runtime", "identity", "upstream", "ctx", "harness", "delegate", "additional_reviewer",
                        EXTRA_GROUP]);
    let free: Vec<(&str, Option<&str>)> =
        sections.iter().map(|section| (section.group.as_str(), section.free_input_family.as_deref())).collect();
    assert_eq!(free.iter().filter(|(_, family)| family.is_some()).collect::<Vec<_>>(), [&("runtime", Some(FREE_INPUT_FAMILY))]);
    // 값이 없으면 그 밖의 키 절이 없다.
    assert_eq!(build_sections(&keys, &[]).last().map(|section| section.group.as_str()), Some("additional_reviewer"));
}

/// 값 칸 이름은 파일 값 순서 다음에 고친 것 가운데 새 키다(`{...values, ...edits}` 의 키 순서).
#[test]
fn value_names_keep_file_order_then_new_edits() {
    let mut edits = Edits::default();
    edits.set("test.windows.cmd", Some(String::new()));
    edits.set("a", None);
    edits.set("gone", None);
    assert_eq!(value_names(&values(&[("b", "1"), ("a", "2")]), &edits), ["b", "a", "test.windows.cmd", "gone"]);
}

/// 세트 행은 엔진이 준 `unit` 이 처음 나온 자리에서 한 줄이 되고 칸 순서는 엔진 순서다. 마지막 점 뒤가 칸 이름이다.
#[test]
fn items_group_unit_rows_in_engine_order() {
    let section = build_sections(&keys(), &[]).into_iter().find(|section| section.group == "delegate").expect("위임 절");
    let items = build_items(&section.rows);
    let units: Vec<(&str, &Vec<SettingRow>)> = items.iter().filter_map(|item| match item {
        GroupItem::Unit { unit, cells } => Some((unit.as_str(), cells)),
        GroupItem::Key(_) => None,
    }).collect();
    let (first, cells) = units[0];
    assert_eq!(first, "delegate.developer");
    assert_eq!(cells.iter().map(|cell| field_of(&cell.key)).collect::<Vec<_>>(), ["harness", "model", "reasoning"]);
    assert!(matches!(&items[0], GroupItem::Key(row) if row.key == "delegate.enabled"), "{:?}", items[0]);
    // 모듈의 줄은 역할의 줄들 뒤에 모듈마다 보통, 어려움의 차례로 선다.
    let modules: Vec<&str> = units.iter().skip_while(|(_, cells)| cells[0].inherits.is_none()).map(|(unit, _)| *unit).collect();
    assert_eq!(modules, ["delegate.developer.coupon", "delegate.developer.coupon.hard", "delegate.developer.order",
                         "delegate.developer.order.hard"]);
}

// ── 배너·배지·접기·안 정함 글 ──

/// 배너는 셋을 세고 `갱신하면 필요` 는 모름(null)과 수를 가른다(폐지 칸 없음, 다른 동작 D4).
#[test]
fn banner_counts_three_lists_and_tells_unknown_from_none() {
    assert_eq!(banner_text(&conf(json!(null))), "필수 누락 1 · 표준과 다른 값 1 · 갱신하면 필요 모름");
    assert_eq!(banner_text(&conf(json!([]))), "필수 누락 1 · 표준과 다른 값 1 · 갱신하면 필요 0");
    assert_eq!(banner_text(&conf(json!(["qa.platforms"]))), "필수 누락 1 · 표준과 다른 값 1 · 갱신하면 필요 1");
}

/// 배지는 규칙표가 세는 목록(필수 누락·모르는 항목·갱신하면 필요)만이다. 표준과 다른 값은 배지가 아니고, 모름인 목록은 건너뛴다.
#[test]
fn marked_keys_read_listed_lists_only() {
    let expected: BTreeSet<String> = ["qa.live.cmd", "delegate_enabled", "nope.nope"].map(String::from).into();
    assert_eq!(marked_keys(&conf(json!(null))), expected);
    let mut latest = expected.clone();
    latest.insert("qa.platforms".to_string());
    assert_eq!(marked_keys(&conf(json!(["qa.platforms"]))), latest);
}

/// 네 기준(값 없음·필수 아님·기본값 없음·배지 없음)이 전부 참인 행만 접힌다.
#[test]
fn foldable_needs_all_four_criteria() {
    let plain = SettingRow { key: "some.key".to_string(), required: false, default: None, ..row("project.name") };
    let none = BTreeSet::new();
    assert!(foldable(&plain, "", &none));
    assert!(!foldable(&plain, "값", &none));
    assert!(!foldable(&SettingRow { required: true, ..plain.clone() }, "", &none));
    assert!(!foldable(&SettingRow { default: Some("30".to_string()), ..plain.clone() }, "", &none));
    assert!(!foldable(&plain, "", &["some.key".to_string()].into()));
    // 비어 있는 모듈 줄은 물려받을 값을 보여야 하므로 접지 않는다.
    assert!(!foldable(&row("delegate.developer.order.model"), "", &none));
}

/// 켜지 않은 칸의 한 줄 — 기본값이 있으면 그 값, 없으면 엔진 동작 문장, 둘 다 없으면(conf 에만 있는 키) 빈 글.
#[test]
fn unset_hint_says_default_or_behavior() {
    assert_eq!(unset_hint(&row("ctx.compact_at_pct")), "기본값: 90");
    let name = row("project.name");
    assert_eq!(unset_hint(&name), format!("기본 동작: {}", name.unset.clone().expect("동작 문장")));
    assert_eq!(unset_hint(&SettingRow { default: None, unset: None, ..name }), "");
    assert_eq!((set_toggle_label(), pick_label()), ("직접 정함", "고르세요"));
}

/// 비어 있는 모듈 줄은 같은 난이도의 범용 줄의 지금 값을 보인다. 저장하지 않은 편집이 들고, 빈 칸은 뺀다.
#[test]
fn inherited_text_follows_the_giving_unit_and_edits() {
    let (all, units) = (rows(), keys().units);
    let file = values(&[("delegate.developer.harness", "claude"), ("delegate.developer.model", "sonnet"), ("delegate.developer.reasoning", "high")]);
    let mut edits = Edits::default();
    let text = |key: &str, edits: &Edits| inherited_text(&row(key), &all, &units, &file, edits);
    assert_eq!(text("delegate.developer.order.harness", &edits).as_deref(), Some("구현(보통) 값을 씀: claude, sonnet, high"));
    let hard = format!("구현(어려움) 값을 씀: 지금 비어 있음. {}", unset_hint(&row("delegate.developer.hard.harness")));
    assert_eq!(text("delegate.developer.order.hard.harness", &edits), Some(hard));
    edits.set("delegate.developer.model", Some("opus".to_string()));
    edits.set("delegate.developer.reasoning", None);
    assert_eq!(text("delegate.developer.order.harness", &edits).as_deref(), Some("구현(보통) 값을 씀: claude, opus"));
    assert_eq!(text("delegate.developer.harness", &edits), None);
}

/// 스위치 판정 — 켜짐 목록이 없으면 값이 있을 때 켜짐, 있으면 그 목록 안(앞뒤 공백·대소문자 무시)만 켜짐. 빈 값은 스위치의
/// 기본값으로 읽는다. 스위치가 없는 행은 늘 None 이다.
#[test]
fn off_reason_reads_switch_value_or_its_default() {
    let delegate = row("delegate.timeout").governed_by.expect("위임 사용 스위치");
    assert_eq!(off_reason(Some(&delegate), "false", Some("true")), Some(delegate.reason.clone()));
    assert_eq!(off_reason(Some(&delegate), " TRUE ", Some("true")), None);
    assert_eq!(off_reason(Some(&delegate), "", Some("true")), None);
    assert_eq!(off_reason(Some(&delegate), "", None), Some(delegate.reason.clone()));
    let reviewer = row("additional_reviewer.rounds_max").governed_by.expect("교차 검토 도구 스위치");
    assert_eq!(off_reason(Some(&reviewer), "", None), Some(reviewer.reason.clone()));
    assert_eq!(off_reason(Some(&reviewer), "claude", None), None);
    assert_eq!(off_reason(None, "", None), None);
}

/// 스위치 값의 앞뒤 공백도 JS `trim` 과 같은 글자 집합으로 뺀다 — U+FEFF 만 있는 값은 빈 값(기본값)으로 읽는다.
#[test]
fn off_reason_trims_the_javascript_set() {
    let delegate = row("delegate.timeout").governed_by.expect("위임 사용 스위치");
    assert_eq!(off_reason(Some(&delegate), "\u{feff}TRUE\u{3000}", Some("false")), None);
    assert_eq!(off_reason(Some(&delegate), "\u{feff}", Some("true")), None);
    assert_eq!(off_reason(Some(&delegate), "\u{85}true", Some("true")), Some(delegate.reason.clone()));
}

/// "직접 정함" 끄기는 파일에 있던 줄만 지움으로 두고, 켜기는 파일에 없고 기본값이 있는 키만 그 값을 넣는다. 다시 넣은 키는
/// 끝으로 간다(JS 객체에서 지운 뒤 넣은 키와 같다).
#[test]
fn toggle_edits_delete_present_lines_and_fill_defaults() {
    let file = values(&[("ctx.checkpoint_at_pct", "75"), ("delegate.developer.harness", "claude")]);
    let mut edits = Edits::default();
    toggle_edits(&mut edits, &[row("ctx.checkpoint_at_pct")], &file, false);
    assert_eq!(edits.to_json(), json!({"ctx.checkpoint_at_pct": null}));
    toggle_edits(&mut edits, &[row("qa.platforms")], &file, true);
    toggle_edits(&mut edits, &[row("ctx.compact_at_pct")], &file, true);
    assert_eq!(edits.to_json(), json!({"ctx.checkpoint_at_pct": null, "ctx.compact_at_pct": "90"}));
    let unit: Vec<SettingRow> = ["delegate.developer.harness", "delegate.developer.model", "delegate.developer.reasoning"]
        .map(row).into();
    toggle_edits(&mut edits, &unit, &file, false);
    toggle_edits(&mut edits, &[row("ctx.checkpoint_at_pct")], &file, false);
    assert_eq!(serde_json::to_string(&edits.to_json()).expect("글"),
               r#"{"ctx.compact_at_pct":"90","delegate.developer.harness":null,"ctx.checkpoint_at_pct":null}"#);
}

/// 지금 값과 줄 있음 — 고친 값이 먼저이고 지움은 빈 값·줄 없음이다.
#[test]
fn value_and_presence_prefer_edits() {
    let file = values(&[("a", "1"), ("b", "")]);
    let mut edits = Edits::default();
    edits.set("a", None);
    edits.set("c", Some("3".to_string()));
    assert_eq!((value_of(&file, &edits, "a"), value_of(&file, &edits, "b"), value_of(&file, &edits, "c"), value_of(&file, &edits, "d")),
               ("", "", "3", ""));
    assert_eq!((is_present(&file, &edits, "a"), is_present(&file, &edits, "b"), is_present(&file, &edits, "c"),
                is_present(&file, &edits, "d")), (false, true, true, false));
}

// ── 값 칸 꼴 ──

fn view(key: &str, value: &str, depends: Option<&str>, variants_model: Option<&str>, fetched: Option<&DelegateModelsDocument>,
        manual: bool) -> FieldView {
    let row = row(key);
    field_view(&FieldInput { row: &row, value, depends_value: depends, variants_model, fetched, manual })
}

/// 목록 원천 규칙 하나 — 선택지 없음은 글 칸, 버킷은 고르기(목록 밖 값은 맨 앞에 남김), 조회 칸은 응답 전에 [목록 불러오기]
/// (직접 입력 칸은 글 칸·아니면 회색), 응답 뒤에는 고르기(직접 입력 칸만 "직접 입력"), 변형이 비면 없음, 응답에 모델이 없으면 알림.
/// 앞 칸이 비면 직접 입력이 없는 칸은 빈 고르기다.
#[test]
fn field_view_follows_one_list_source_rule() {
    let alias = DelegateModelsDocument { models: vec!["opus".to_string(), "sonnet".to_string()], variants: None };
    let live = DelegateModelsDocument {
        models: vec!["glm".to_string(), "ornith".to_string()],
        variants: Some([("glm".to_string(), vec![]), ("ornith".to_string(), vec!["low".to_string(), "high".to_string()])].into()),
    };
    let ladder: Vec<String> = ["low", "medium", "high", "xhigh", "max"].map(String::from).into();
    assert_eq!(view("project.name", "", None, None, None, false), FieldView::Text);
    assert_eq!(view("delegate.developer.reasoning", "", Some("claude"), Some("sonnet"), None, false),
               FieldView::Select { items: ladder.clone(), manual_option: false });
    let kept: Vec<String> = std::iter::once("odd".to_string()).chain(ladder).collect();
    assert_eq!(view("delegate.developer.reasoning", "odd", Some("claude"), Some("sonnet"), None, false),
               FieldView::Select { items: kept, manual_option: false });
    assert_eq!(view("delegate.developer.model", "x", Some("opencode"), None, None, false), FieldView::Fetch { free_text: true });
    assert_eq!(view("delegate.developer.reasoning", "high", Some("opencode"), Some("ornith"), None, false),
               FieldView::Fetch { free_text: false });
    assert_eq!(view("delegate.developer.model", "", Some("claude"), None, Some(&alias), false),
               FieldView::Select { items: alias.models.clone(), manual_option: true });
    assert_eq!(view("delegate.developer.model", "", Some("claude"), None, Some(&alias), true), FieldView::Fetch { free_text: true });
    assert_eq!(view("delegate.developer.reasoning", "", Some("opencode"), Some("ornith"), Some(&live), false),
               FieldView::Select { items: vec!["low".to_string(), "high".to_string()], manual_option: false });
    assert_eq!(view("delegate.developer.reasoning", "high", Some("opencode"), Some("glm"), Some(&live), false), FieldView::NoVariant);
    assert_eq!(view("delegate.developer.reasoning", "high", Some("opencode"), Some("qwen"), Some(&live), false), FieldView::NotListed);
    // 버킷이 있으면 받아 온 응답보다 버킷이다.
    assert_eq!(view("delegate.developer.reasoning", "high", Some("claude"), Some("x"), Some(&alias), false),
               FieldView::Select { items: ["low", "medium", "high", "xhigh", "max"].map(String::from).into(), manual_option: false });
    assert_eq!(view("delegate.developer.reasoning", "", Some(""), Some(""), None, false),
               FieldView::Select { items: vec![], manual_option: false });
    assert_eq!(view("delegate.developer.model", "", Some(""), None, None, false), FieldView::Fetch { free_text: true });
}

/// 앞 칸 막힘 — 종속 키가 있고 그 값이 빈 글일 때만.
#[test]
fn field_is_blocked_only_by_an_empty_depends_value() {
    let model = row("delegate.developer.model");
    let input = |depends| FieldInput { row: &model, value: "", depends_value: depends, variants_model: None, fetched: None, manual: false };
    assert!(field_blocked(&input(Some(""))));
    assert!(!field_blocked(&input(Some("claude"))));
    let harness = row("delegate.developer.harness");
    assert!(!field_blocked(&FieldInput { row: &harness, value: "", depends_value: None, variants_model: None, fetched: None,
                                         manual: false }));
}

// ── 저장 결과·압축 한도 글 ──

#[test]
fn applied_text_lists_lines_or_nothing() {
    assert_eq!(applied_text(&[]), None);
    assert_eq!(applied_text(&["a 다시 그림".to_string(), "b".to_string()]).as_deref(), Some("반영:\na 다시 그림\nb"));
}

/// 기록과 다른 설정 파일 값 — 경로마다 쉼표로 잇고, 키가 없으면 없음, 글 값은 따옴표로 그린다(이 머신 값은 글 그대로).
#[test]
fn mismatch_text_joins_paths_and_marks_missing_or_text_values() {
    let rows: Vec<CtxBudgetMismatch> = serde_json::from_value(json!([
        {"path": "compaction.reserved", "file": 13000, "record": 12000},
        {"path": "provider.ollama.models.\"glm-5.2:cloud\".limit.input", "file": null, "record": 200000}])).expect("차이");
    assert_eq!(mismatch_text(&rows), "compaction.reserved 설정 파일 값 13000 · 이 머신 값 12000, \
        provider.ollama.models.\"glm-5.2:cloud\".limit.input 설정 파일 값 없음 · 이 머신 값 200000 · \
        [한도 다시 읽고 적용]으로 이 머신 값에 맞춥니다");
    let text: Vec<CtxBudgetMismatch> =
        serde_json::from_value(json!([{"path": "model_auto_compact_token_limit", "file": "535800", "record": 535800}])).expect("차이");
    assert_eq!(mismatch_text(&text),
               "model_auto_compact_token_limit 설정 파일 값 \"535800\" · 이 머신 값 535800 · [한도 다시 읽고 적용]으로 이 머신 값에 맞춥니다");
}

/// 압축 한도 블록의 하네스는 키에서 읽는다(화면에 이름 목록이 없다). 블록이 서는지는 판정의 `ctx_budget` 과 설치된 하네스가
/// 정한다(설정 탭 시험).
#[test]
fn budget_block_reads_the_harness_from_the_window_key() {
    assert_eq!(budget_harness("harness.claude.ctx_window_tokens"), Some("claude"));
    assert_eq!(budget_harness("harness.opencode.ctx_window_tokens"), Some("opencode"));
    assert_eq!(budget_harness("harness.other.ctx_window_tokens"), Some("other"));
    assert_eq!(budget_harness("harness.claude.wall_timeout"), None);
    assert_eq!(budget_harness("harness..ctx_window_tokens"), None);
    assert_eq!(budget_harness("harness.a.b.ctx_window_tokens"), None);
}

// ── 새 키 ──

/// [항목 추가] 는 앞뒤 공백을 뺀 이름으로 키를 만든다. 빈 이름과 `=` 가 든 이름(저장 명령의 가름표)은 키가 없다.
#[test]
fn new_platform_key_trims_and_refuses_empty_or_separator() {
    assert_eq!(new_platform_key(" windows ").as_deref(), Some("test.windows.cmd"));
    assert_eq!(new_platform_key("   "), None);
    assert_eq!(new_platform_key("a=b"), None);
    assert_eq!(new_platform_key("win dows").as_deref(), Some("test.win dows.cmd"));
}

/// 사람이 친 이름의 앞뒤 공백은 JS `trim` 과 같은 글자 집합으로 뺀다 — U+FEFF 는 빠지고 U+0085 는 이름에 남는다.
#[test]
fn new_platform_key_trims_the_javascript_set() {
    assert_eq!(new_platform_key("\u{feff}windows\u{3000}").as_deref(), Some("test.windows.cmd"));
    assert_eq!(new_platform_key("\u{feff} \u{feff}"), None);
    assert_eq!(new_platform_key("\u{85}win").as_deref(), Some("test.\u{85}win.cmd"));
}

// ── 질문형 ──

/// 질문형은 편집형의 목록에서 모듈의 줄만 뺀 것이다(원본 위치는 애초에 행이 없고, 엔진이 적는 키 `upstream.rev`·`upstream.seen_rev` 는 키 표에서 지웠다).
#[test]
fn question_rows_match_the_edit_rows() {
    let asked = question_rows(&build_sections(&keys(), &[]));
    assert!(asked.iter().all(|row| row.key != UPSTREAM_PATH_KEY && !row.key.starts_with("upstream.")));
    let without_modules: Vec<SettingRow> = rows().into_iter().filter(|row| !row.key.starts_with("delegate.developer.order.")
        && !row.key.starts_with("delegate.developer.coupon.")).collect();
    assert_eq!(asked, without_modules);
    let filled = recommended_updates(&asked, &values(&[]));
    assert!(filled.contains("delegate.developer.harness") && filled.iter().all(|(key, _)| !key.contains(".order.")), "{filled:?}");
    assert_eq!(asked[0].key, "project.name");
}

/// 미리 채울 값은 값이 없을 때만 권장값이다. [권장값으로 모두 채우기] 는 값이 없던 권장 행 전부(행 순서)이고 사람 값은 남긴다.
#[test]
fn prefill_and_recommended_updates_keep_human_values() {
    let developer = row("delegate.developer.harness");
    assert_eq!(prefill(&developer, &values(&[])), "claude");
    assert_eq!(prefill(&developer, &values(&[("delegate.developer.harness", "사람이 정한 값")])), "사람이 정한 값");
    let all = rows();
    let recommended: Vec<&SettingRow> = all.iter().filter(|row| row.recommended.is_some()).collect();
    let file = values(&[("delegate.developer.harness", "사람이 정한 값")]);
    let updates = recommended_updates(&all, &file);
    let keys: Vec<&str> = updates.iter().map(|(key, _)| key).collect();
    let wanted: Vec<&str> = recommended.iter().map(|row| row.key.as_str()).filter(|key| *key != "delegate.developer.harness").collect();
    assert_eq!(keys, wanted);
    assert!(updates.iter().all(|(key, value)| value == all.iter().find(|row| row.key == key).and_then(|row| row.recommended.as_deref())));
}

/// Enter 만으로 끝까지 물은 키 — 스위치를 끄는 값이면 그 스위치가 잠그는 행은 건너뛰고, 스위치가 기본값(켜짐)이면 묻는다.
fn asked_keys(file: &ConfValues) -> Vec<String> {
    let rows = question_rows(&build_sections(&keys(), &[]));
    let mut asked = Vec::new();
    let mut index = next_asked(&rows, 0, file, &Edits::default());
    while index < rows.len() {
        asked.push(rows[index].key.clone());
        index = next_asked(&rows, index + 1, file, &Edits::default());
    }
    asked
}

#[test]
fn next_asked_skips_rows_switched_off_by_answers() {
    let governed: Vec<String> = question_rows(&build_sections(&keys(), &[])).into_iter()
        .filter(|row| row.governed_by.as_ref().is_some_and(|governor| governor.on.is_some()))
        .map(|row| row.key).collect();
    assert!(!governed.is_empty());
    let off = asked_keys(&values(&[("delegate.enabled", "false")]));
    assert!(off.contains(&"delegate.enabled".to_string()));
    assert!(governed.iter().all(|key| !off.contains(key)), "{off:?}");
    let on = asked_keys(&values(&[]));
    assert!(governed.iter().all(|key| on.contains(key)), "{on:?}");
    // 앞에서 한 답이 파일 값을 덮는다 — 끄는 답을 하면 그 뒤를 건너뛴다.
    let rows = question_rows(&build_sections(&keys(), &[]));
    let switch = rows.iter().position(|row| row.key == "delegate.enabled").expect("위임 사용 행");
    let mut answers = Edits::default();
    answers.set("delegate.enabled", Some("false".to_string()));
    let next = next_asked(&rows, switch + 1, &values(&[]), &answers);
    assert!(rows[next].governed_by.as_ref().is_none_or(|governor| governor.key != "delegate.enabled"), "{}", rows[next].key);
}

// ── App 의 설정 두 조회 ──

fn failure(message: &str) -> BridgeError {
    BridgeError { kind: "timeout".to_string(), message: message.to_string(), stderr: String::new(), rc: None }
}

/// 두 조회가 성공하면 그 값, 실패한 쪽은 마지막 값을 두고 오류를 붙인다(키 레지스트리 오류가 먼저). 받아 둔 모델 목록은 남는다.
#[test]
fn merged_settings_keep_last_values_and_attach_the_error() {
    let fresh = merged_settings(None, Ok(keys()), Ok(ConfValuesDocument { values: values(&[("a", "1")]) }), true);
    assert_eq!((fresh.values.clone(), fresh.error.clone()), (Some(values(&[("a", "1")])), None));
    let mut last = fresh.clone();
    last.models.insert("claude".to_string(), DelegateModelsDocument { models: vec!["opus".to_string()], variants: None });
    let failed = merged_settings(Some(&last), Err(failure("키")), Err(failure("값")), true);
    assert_eq!((failed.keys.is_some(), failed.values.clone(), failed.error.map(|error| error.message), failed.models.len()),
               (true, Some(values(&[("a", "1")])), Some("키".to_string()), 1));
    let none = merged_settings(None, Ok(keys()), Err(failure("값")), true);
    assert_eq!((none.keys.is_some(), none.values, none.error.map(|error| error.message)), (true, None, Some("값".to_string())));
}

/// 배경 조회(서버 알림)의 실패는 말하지 않는다 — 두 조회가 모두 실패해도 마지막 값(오류·모델 목록 포함)이 그대로다.
#[test]
fn merged_settings_background_failure_keeps_the_last_entry() {
    let mut last = merged_settings(None, Ok(keys()), Ok(ConfValuesDocument { values: values(&[("a", "1")]) }), true);
    last.models.insert("claude".to_string(), DelegateModelsDocument { models: vec!["opus".to_string()], variants: None });
    assert_eq!(merged_settings(Some(&last), Err(failure("키")), Err(failure("값")), false), last);
}

/// 한쪽만 실패한 배경 조회도 성공한 쪽을 넣지 않는다 — 판정이 어긋난 두 조회를 섞지 않는다(React 의 `return previous`).
#[test]
fn merged_settings_background_failure_of_one_side_keeps_both() {
    let last = merged_settings(None, Ok(keys()), Ok(ConfValuesDocument { values: values(&[("a", "1")]) }), true);
    let mut newer = keys();
    newer.keys.truncate(1);
    let next = merged_settings(Some(&last), Ok(newer), Err(failure("값")), false);
    assert_eq!(next, last);
}

/// 마지막 값이 없을 때 배경 조회가 실패하면 빈 값이다(오류를 붙이지 않는다).
#[test]
fn merged_settings_background_failure_without_previous_is_empty() {
    assert_eq!(merged_settings(None, Err(failure("키")), Ok(ConfValuesDocument { values: values(&[]) }), false),
               SettingsEntry::default());
}

/// 배경 조회도 성공하면 새 값으로 바꾸고 앞 오류를 지운다.
#[test]
fn merged_settings_background_success_replaces_the_values() {
    let failed = merged_settings(None, Ok(keys()), Err(failure("값")), true);
    let next = merged_settings(Some(&failed), Ok(keys()), Ok(ConfValuesDocument { values: values(&[("a", "2")]) }), false);
    assert_eq!((next.values, next.error), (Some(values(&[("a", "2")])), None));
}

/// 배경으로 받아 둘 모델 목록 — 조회가 있고 종속 키가 있는 행의 종속 키 값(빈 값은 뺌·처음 나온 순서·중복 없음).
#[test]
fn prefetch_asks_each_chosen_harness_once() {
    let file = values(&[("delegate.developer.harness", "claude"), ("delegate.researcher.harness", "opencode"),
                        ("delegate.architect.harness", "claude"), ("additional_reviewer.harness", "")]);
    assert_eq!(prefetch_harnesses(&keys(), &file), ["claude", "opencode"]);
    assert!(prefetch_harnesses(&keys(), &values(&[])).is_empty());
}

// ── 설정 탭이 읽는 문서와 설정 호출 ──

/// 설정 호출의 이름과 인자 — `conf_save` 의 값 표는 고친 순서이고 지움은 null 이다.
#[test]
fn settings_calls_keep_names_and_argument_order() {
    let mut updates = Edits::default();
    updates.set("z.key", Some("1".to_string()));
    updates.set("a.key", None);
    let calls = [
        (Call::ConfKeys { path: "/p".to_string() }, "conf_keys", json!(["/p"])),
        (Call::ConfValues { path: "/p".to_string() }, "conf_values", json!(["/p"])),
        (Call::ConfReset { path: "/p".to_string(), key: "k".to_string() }, "conf_reset", json!(["/p", "k"])),
        (Call::DelegateModels { path: "/p".to_string(), harness: "claude".to_string() }, "delegate_models", json!(["/p", "claude"])),
        (Call::UpstreamSet { path: "/p".to_string(), value: " /x ".to_string() }, "upstream_set", json!(["/p", " /x "])),
    ];
    for (call, name, args) in calls {
        assert_eq!((call.name(), call.args()), (name, args));
    }
    let save = Call::ConfSave { path: "/p".to_string(), updates };
    assert_eq!(save.name(), "conf_save");
    assert_eq!(serde_json::to_string(&save.args()).expect("글"), r#"["/p",{"z.key":"1","a.key":null}]"#);
}

/// 실 엔진 응답 꼴(시험 홈 측정): 폐지 키의 대체가 null, 소스 없는 조회의 `missing_for_latest` null, 오류 하네스 기록,
/// 빈 값이 든 값 파일, 별칭 원천의 `variants` null 이 그대로 읽힌다.
#[test]
fn settings_documents_read_measured_shapes() {
    let section: ConfSection = serde_json::from_value(json!({
        "ctx_budget": {
            "claude": {"status": "error", "reason": "claude 설정 파일(.claude/settings.json)이 이 홈에 없어 사용 한도를 반영하지 않습니다."},
            "codex": {"status": "ok", "E": 200000, "P": 180000, "checkpoint": 140000, "precompact": 160000, "checkpoint_at_pct": 70,
                      "precompact_at_pct": 80, "models": ["fixture-model"], "applied_at": "2026-12-09T16:29:30+00:00", "warning": null,
                      "C": 200000, "basis_text": "Codex 모델 목록 · 창 200,000 × 100%", "settings_mismatch": []}},
        "missing_required": [], "unknown": ["additional_reviewer.enabled", "nope.nope"], "nonstandard": [],
        "missing_for_latest": null})).expect("판정 절");
    assert_eq!((section.unknown.len(), section.missing_for_latest.clone()), (2, None));
    assert!(matches!(&section.ctx_budget["codex"], CtxBudget::Ok { e: 200000, .. }));
    let file: ConfValuesDocument = serde_json::from_value(json!({"values": {"project.date": "", "qa.live.cmd": "python3"}})).expect("값");
    assert_eq!(file.values.keys().collect::<Vec<_>>(), ["project.date", "qa.live.cmd"]);
    let models: DelegateModelsDocument =
        serde_json::from_value(json!({"harness": "claude", "kind": "alias", "models": ["fable", "opus", "sonnet"], "variants": null}))
            .expect("모델 목록");
    assert_eq!(models.variants, None);
    let saved: ConfSaveResult = serde_json::from_value(json!({"changed": true, "conf": {}, "applied": []})).expect("저장 결과");
    assert!(saved.applied.is_empty());
    assert!(keys().keys.iter().any(|entry| entry.choices.as_ref().and_then(|choices| choices.fetch.as_ref())
        .is_some_and(|fetch| fetch.variants_of.is_some() && fetch.value.is_none())));
}

/// 뒤쪽이 늘 싣는 키는 빠지면 읽기가 실패한다(None 이나 빈 값으로 채우지 않는다). 조회 칸의 `value`·`variants_of` 만 그
/// 경우에만 키가 있는 칸이라 빠져도 읽힌다. 값 파일의 값이 글이 아니거나, 기록의 `status` 가 표에 없으면 실패한다.
#[test]
fn settings_documents_fail_when_an_always_sent_key_is_missing() {
    let base_keys: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/conf-keys.sample.json")).expect("시험 자료");
    let reasoning = base_keys["keys"].as_array().expect("행").iter()
        .position(|entry| entry["key"] == "additional_reviewer.reasoning").expect("교차 검토 생각 깊이");
    let rounds = base_keys["keys"].as_array().expect("행").iter()
        .position(|entry| entry["key"] == "additional_reviewer.rounds_max").expect("교차 검토 최대 횟수");
    let pattern = base_keys["keys"].as_array().expect("행").iter()
        .position(|entry| entry["kind"] == "pattern" && entry["members"].as_array().is_some_and(|members| !members.is_empty()))
        .expect("전개된 군");
    let row = format!("/keys/{reasoning}");
    let member = format!("/keys/{pattern}/members/0");
    let governor = format!("/keys/{rounds}/governed_by");
    let choices = format!("/keys/{reasoning}/choices");
    let mut cases: Vec<(&str, &str)> = ["groups", "group_labels", "units", "unit_fields", "group_notes", "keys"].iter().map(|key| ("", *key)).collect();
    for key in ["key", "group", "label", "description", "unit_labels", "default", "unset", "required", "kind", "choices", "recommended",
                "members", "unit", "governed_by"] {
        cases.push((row.as_str(), key));
    }
    for key in ["key", "default", "unset", "choices", "recommended", "unit", "governed_by", "inherits"] {
        cases.push((member.as_str(), key));
    }
    for key in ["depends_on", "values", "fetch", "free_text"] {
        cases.push((choices.as_str(), key));
    }
    for key in ["key", "on", "reason"] {
        cases.push((governor.as_str(), key));
    }
    for (pointer, key) in cases {
        let mut value = base_keys.clone();
        value.pointer_mut(pointer).and_then(|row| row.as_object_mut()).expect(pointer).remove(key)
            .unwrap_or_else(|| panic!("시험 문서에 {pointer}/{key} 키가 있다"));
        let error = serde_json::from_value::<ConfKeysDocument>(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{pointer}/{key}: {error}");
    }
    let mut no_fetch_extras = base_keys.clone();
    let fetch = no_fetch_extras.pointer_mut(&format!("{choices}/fetch")).and_then(|fetch| fetch.as_object_mut()).expect("조회");
    fetch.remove("variants_of").expect("variants_of");
    serde_json::from_value::<ConfKeysDocument>(no_fetch_extras).expect("조회 칸의 variants_of 는 그 경우에만 있다");

    let section = json!({
        "ctx_budget": {"claude": {"status": "ok", "models": ["m"], "C": 1, "E": 1, "P": 1, "applied_at": "t", "basis_text": "b",
                                  "settings_mismatch": [{"path": "p", "file": null, "record": 1}]},
                       "codex": {"status": "error", "reason": "r"}},
        "missing_required": [], "unknown": [], "nonstandard": [{"key": "n"}],
        "missing_for_latest": null});
    serde_json::from_value::<ConfSection>(section.clone()).expect("판정 절");
    let mut section_cases: Vec<(&str, &str)> = ["ctx_budget", "missing_required", "unknown", "nonstandard",
                                                "missing_for_latest"].iter().map(|key| ("", *key)).collect();
    for key in ["models", "C", "E", "P", "applied_at", "basis_text", "settings_mismatch"] {
        section_cases.push(("/ctx_budget/claude", key));
    }
    section_cases.extend([("/ctx_budget/codex", "reason"),
                          ("/nonstandard/0", "key"), ("/ctx_budget/claude/settings_mismatch/0", "path"),
                          ("/ctx_budget/claude/settings_mismatch/0", "file"), ("/ctx_budget/claude/settings_mismatch/0", "record")]);
    for (pointer, key) in section_cases {
        let mut value = section.clone();
        value.pointer_mut(pointer).and_then(|row| row.as_object_mut()).expect(pointer).remove(key)
            .unwrap_or_else(|| panic!("시험 문서에 {pointer}/{key} 키가 있다"));
        let error = serde_json::from_value::<ConfSection>(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{pointer}/{key}: {error}");
    }
    let mut unknown_status = section.clone();
    unknown_status["ctx_budget"]["codex"]["status"] = json!("stale");
    assert!(serde_json::from_value::<ConfSection>(unknown_status).is_err());

    let error = serde_json::from_value::<ConfValuesDocument>(json!({"values": {"a": 1}})).expect_err("글 아닌 값");
    assert!(error.to_string().contains("설정 값 a 가 글이 아니다"), "{error}");
    for (document, key) in [(json!({"models": ["m"]}), "variants"), (json!({"variants": null}), "models")] {
        let error = serde_json::from_value::<DelegateModelsDocument>(document).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{key}: {error}");
    }
    let error = serde_json::from_value::<ConfSaveResult>(json!({"changed": true})).expect_err("applied");
    assert!(error.to_string().contains("missing field `applied`"), "{error}");
    let error = serde_json::from_value::<ConfValuesDocument>(json!({})).expect_err("values");
    assert!(error.to_string().contains("missing field `values`"), "{error}");
}

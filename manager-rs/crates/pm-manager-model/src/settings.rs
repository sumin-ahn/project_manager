//! 설정 탭의 행 만들기와 판정 (`SettingsTab.tsx` 의 `registryRows`·`buildSections`·`buildItems`·`fieldOf`·`bannerText`·
//! `mismatchText`·`appliedText`·`ValueField` 의 칸 꼴 판정·`toggle`, `QuestionMode.tsx` 의 `prefill`·`recommendedUpdates`·
//! `nextAsked`, `lib/settings-rows.ts` 의 접기·안 정함 글·스위치 판정, `App.tsx` 의 설정 두 조회 합치기와 모델 목록 선읽기 대상).
//! 값은 엔진 레지스트리·판정 그대로이고 화면이 새로 판정하지 않는다. 접기 규칙은 TypeScript 화면과 같은 파일 하나다.

use crate::app::trim_input;
use crate::api::{BridgeError, ConfChoices, ConfGovernor, ConfKeyKind, ConfKeysDocument, ConfSection, ConfValues,
                 ConfValuesDocument, CtxBudgetMismatch, DelegateModelsDocument, Edits};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// 접기·안 정함 규칙표(사본을 두지 않는다).
const RULES_JSON: &str = include_str!("settings-rows.json");

/// 표에도 질문형에도 행이 없는 키 — 그 자리는 원본 위치 절(`upstream_set`) 하나다.
pub const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// 이름을 자유롭게 칠 수 있는 유일한 군.
pub const FREE_INPUT_FAMILY: &str = "test.<platform>.cmd";
/// 그 군에서 사람이 치는 자리.
const FREE_INPUT_SLOT: &str = "<platform>";
/// 레지스트리 밖 키(conf 에만 있는 키)의 절.
pub const EXTRA_GROUP: &str = "그 밖의 키";
/// 왼쪽 목록의 마지막 항목 — 어댑터 파일 절(UI-5).
pub const ADAPTER_NAV: &str = "어댑터 파일";
/// 압축 한도 블록의 다시 적용 단추 글.
pub const REAPPLY_LABEL: &str = "한도 다시 읽고 적용";

#[derive(Deserialize)]
struct FoldRule {
    value: String,
    required: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    default: Option<String>,
    marks: Vec<String>,
}

#[derive(Deserialize)]
struct UnsetRule {
    default: String,
    behavior: String,
    toggle: String,
    pick: String,
}

#[derive(Deserialize)]
struct Rules {
    fold: FoldRule,
    unset: UnsetRule,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| serde_json::from_str(RULES_JSON).expect("설정 행 규칙 파일(settings-rows.json)을 읽지 못했다"))
}

/// 그 키를 직접 정하겠다는 체크박스의 이름("직접 정함").
pub fn set_toggle_label() -> &'static str {
    &rules().unset.toggle
}

/// 켠 목록 칸에서 아직 아무것도 고르지 않았을 때의 항목("고르세요").
pub fn pick_label() -> &'static str {
    &rules().unset.pick
}

/// 설정 탭의 행 하나 (`SettingsTab.tsx` 의 `Row`) — 레지스트리 행, 패턴 군의 전개 행, conf 에만 있는 행이 같은 꼴이다.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingRow {
    pub key: String,
    pub group: String,
    pub label: String,
    pub description: String,
    pub default: Option<String>,
    pub unset: Option<String>,
    pub required: bool,
    pub choices: Option<ConfChoices>,
    pub recommended: Option<String>,
    pub unit: Option<String>,
    pub governed_by: Option<ConfGovernor>,
    /// 직접 정하지 않았을 때 값을 물려주는 세트.
    pub inherits: Option<String>,
}

/// 그룹별 절 하나 — 레지스트리 순서 그대로이고, 마지막 절은 conf 에만 있는 키다.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingSection {
    pub group: String,
    pub rows: Vec<SettingRow>,
    /// 이름을 쳐서 행을 더하는 군 — `test.<platform>.cmd` 가 선언된 절에만 있다.
    pub free_input_family: Option<String>,
}

/// 절 안에서 그리는 단위 — 행 하나 또는 한 줄로 묶는 세트(칸은 엔진 전개 순서).
#[derive(Clone, Debug, PartialEq)]
pub enum GroupItem {
    Key(SettingRow),
    Unit { unit: String, cells: Vec<SettingRow> },
}

/// 레지스트리 행 — 실명 키와 패턴 군의 전개된 실명.
fn registry_rows(keys: &ConfKeysDocument) -> Vec<SettingRow> {
    let mut rows = Vec::new();
    for entry in &keys.keys {
        if entry.kind == ConfKeyKind::Key {
            rows.push(SettingRow {
                key: entry.key.clone(), group: entry.group.clone(), label: entry.label.clone(),
                description: entry.description.clone(), default: entry.default.clone(), unset: entry.unset.clone(),
                required: entry.required, choices: entry.choices.clone(), recommended: entry.recommended.clone(),
                unit: entry.unit.clone(), governed_by: entry.governed_by.clone(), inherits: None,
            });
            continue;
        }
        for member in entry.members.iter().flatten() {
            rows.push(SettingRow {
                key: member.key.clone(), group: entry.group.clone(), label: entry.label.clone(),
                description: entry.description.clone(), default: member.default.clone(), unset: member.unset.clone(),
                required: entry.required, choices: member.choices.clone(), recommended: member.recommended.clone(),
                unit: member.unit.clone(), governed_by: member.governed_by.clone(), inherits: member.inherits.clone(),
            });
        }
    }
    rows
}

/// 값 칸 이름 — 파일 값의 키 순서 다음에 고친 것 가운데 새 키(`{...values, ...edits}` 의 키 순서).
pub fn value_names(values: &ConfValues, edits: &Edits) -> Vec<String> {
    let mut names: Vec<String> = values.keys().map(str::to_string).collect();
    for (key, _) in edits.iter() {
        if !values.contains(key) {
            names.push(key.to_string());
        }
    }
    names
}

/// 레지스트리 행 + conf 에만 있는 행(레지스트리 밖 키·전개되지 않는 군의 실키). `upstream.path` 는 행이 없고 그 절은 행이 없어도 선다
/// (원본 위치 칸이 그 절에 선다).
pub fn build_sections(keys: &ConfKeysDocument, names: &[String]) -> Vec<SettingSection> {
    let registered = registry_rows(keys);
    let known: BTreeSet<&str> = registered.iter().map(|row| row.key.as_str()).collect();
    let upstream_group = registered.iter().find(|row| row.key == UPSTREAM_PATH_KEY).map(|row| row.group.clone());
    let rows: Vec<&SettingRow> = registered.iter().filter(|row| row.key != UPSTREAM_PATH_KEY).collect();
    let free_group = keys.keys.iter()
        .find(|entry| entry.kind == ConfKeyKind::Pattern && entry.key == FREE_INPUT_FAMILY)
        .map(|entry| entry.group.as_str());
    let mut sections: Vec<SettingSection> = keys.groups.iter().map(|group| SettingSection {
        group: group.clone(),
        rows: rows.iter().filter(|row| &row.group == group).map(|row| (*row).clone()).collect(),
        free_input_family: (free_group == Some(group.as_str())).then(|| FREE_INPUT_FAMILY.to_string()),
    }).filter(|section| !section.rows.is_empty() || section.free_input_family.is_some() || upstream_group.as_ref() == Some(&section.group)).collect();
    let extra: Vec<SettingRow> = names.iter().filter(|key| !known.contains(key.as_str())).map(|key| SettingRow {
        key: key.clone(), group: EXTRA_GROUP.to_string(), label: key.clone(), description: String::new(), default: None,
        unset: None, required: false, choices: None, recommended: None, unit: None, governed_by: None, inherits: None,
    }).collect();
    if !extra.is_empty() {
        sections.push(SettingSection { group: EXTRA_GROUP.to_string(), rows: extra, free_input_family: None });
    }
    sections
}

/// [항목 추가] 가 만들 키 — 친 이름의 앞뒤 공백을 빼고 군의 이름 자리에 넣는다. 빈 이름과 `=` 가 든 이름은 None 이다
/// (`=` 는 저장 명령 `--set 키=값` 의 가름표라 다른 키가 적힌다).
pub fn new_platform_key(typed: &str) -> Option<String> {
    let name = trim_input(typed);
    (!name.is_empty() && !name.contains('=')).then(|| FREE_INPUT_FAMILY.replace(FREE_INPUT_SLOT, name))
}

/// 질문형이 묻는 행 — 편집형의 목록에서 값을 물려받는 행을 뺀 것(절 순서 그대로). 그 행은 비워 두는 것이 보통이다.
pub fn question_rows(sections: &[SettingSection]) -> Vec<SettingRow> {
    sections.iter().flat_map(|section| section.rows.iter()).filter(|row| row.inherits.is_none()).cloned().collect()
}

/// 그룹의 행을 그리는 단위로 묶는다 — 엔진이 같은 `unit` 을 준 행이 처음 나온 자리에서 한 줄이 된다.
pub fn build_items(rows: &[SettingRow]) -> Vec<GroupItem> {
    let mut items: Vec<GroupItem> = Vec::new();
    for row in rows {
        let Some(unit) = &row.unit else {
            items.push(GroupItem::Key(row.clone()));
            continue;
        };
        let existing = items.iter_mut().find_map(|item| match item {
            GroupItem::Unit { unit: name, cells } if name == unit => Some(cells),
            _ => None,
        });
        match existing {
            Some(cells) => cells.push(row.clone()),
            None => items.push(GroupItem::Unit { unit: unit.clone(), cells: vec![row.clone()] }),
        }
    }
    items
}

/// 키의 마지막 점 뒤 — 그 칸의 이름(엔진이 전개한 접미사 그대로).
pub fn field_of(key: &str) -> &str {
    key.rsplit('.').next().expect("rsplit 은 조각을 하나 이상 낸다")
}

/// 배너 — 셋을 세고, `갱신하면 필요` 는 모름(None)과 수를 가른다.
pub fn banner_text(conf: &ConfSection) -> String {
    let latest = match &conf.missing_for_latest {
        None => "갱신하면 필요 모름".to_string(),
        Some(list) => format!("갱신하면 필요 {}", list.len()),
    };
    [format!("필수 누락 {}", conf.missing_required.len()), format!("표준과 다른 값 {}", conf.nonstandard.len()), latest].join(" · ")
}

/// 배지가 붙는 키 전부 — 규칙표가 세는 목록만 훑는다. 모름(None)인 목록은 건너뛴다. 규칙표에 판정에 없는 목록 이름이
/// 있으면 멈춘다(규칙표와 판정 꼴이 갈렸다).
pub fn marked_keys(conf: &ConfSection) -> BTreeSet<String> {
    let mut marked = BTreeSet::new();
    for name in &rules().fold.marks {
        match name.as_str() {
            "missing_required" => marked.extend(conf.missing_required.iter().cloned()),
            "unknown" => marked.extend(conf.unknown.iter().cloned()),
            "nonstandard" => marked.extend(conf.nonstandard.iter().map(|entry| entry.key.clone())),
            "missing_for_latest" => marked.extend(conf.missing_for_latest.iter().flatten().cloned()),
            other => panic!("접기 규칙표(settings-rows.json)의 배지 목록 {other} 이 설정 판정에 없다"),
        }
    }
    marked
}

/// 그 행을 접는가 — 네 기준(값 없음·필수 아님·기본값 없음·배지 없음)이 전부 규칙표의 값과 같을 때만 접는다. 값을 물려받는 행은
/// 지금 쓰는 값을 보이므로 접지 않는다.
pub fn foldable(row: &SettingRow, value: &str, marked: &BTreeSet<String>) -> bool {
    let rule = &rules().fold;
    row.inherits.is_none() && value == rule.value && row.required == rule.required && row.default == rule.default && !marked.contains(&row.key)
}

/// 켜지 않은 칸에 서는 한 줄 — 엔진 기본값이 있으면 그 값, 없으면 엔진이 준 동작 문장, 둘 다 없으면 빈 글.
pub fn unset_hint(row: &SettingRow) -> String {
    let rule = &rules().unset;
    match (&row.default, &row.unset) {
        (Some(default), _) => format!("{}: {default}", rule.default),
        (None, Some(unset)) => format!("{}: {unset}", rule.behavior),
        (None, None) => String::new(),
    }
}

/// 직접 정하지 않은 줄이 물려받는 값의 글. 저장하지 않은 편집도 든다. 물려받지 않는 행이면 None 이다.
pub fn inherited_text(row: &SettingRow, rows: &[SettingRow], units: &BTreeMap<String, String>, values: &ConfValues, edits: &Edits)
    -> Option<String> {
    let from = row.inherits.as_ref()?;
    let givers: Vec<&SettingRow> = rows.iter().filter(|row| row.unit.as_ref() == Some(from)).collect();
    let given: Vec<&str> = givers.iter().map(|giver| value_of(values, edits, &giver.key)).filter(|value| !value.is_empty()).collect();
    let name = units.get(from).unwrap_or(from);
    Some(if given.is_empty() {
        let then = givers.first().map(|giver| unset_hint(giver)).unwrap_or_default();
        format!("{name} 값을 씀: 지금 비어 있음. {then}")
    } else {
        format!("{name} 값을 씀: {}", given.join(", "))
    })
}

/// 그 절을 켜는 스위치가 꺼져 있으면 엔진이 준 그 한 줄, 켜져 있으면 None. 빈 값은 스위치의 기본값으로 읽고, 앞뒤 공백과
/// 대소문자는 무시한다(엔진의 `delegate.enabled` 읽기와 같다).
pub fn off_reason(governor: Option<&ConfGovernor>, value: &str, fallback: Option<&str>) -> Option<String> {
    let governor = governor?;
    let chosen = if trim_input(value).is_empty() { fallback.unwrap_or("") } else { value };
    let effective = trim_input(chosen).to_lowercase();
    let on = match &governor.on {
        None => !effective.is_empty(),
        Some(list) => list.iter().any(|item| *item == effective),
    };
    (!on).then(|| governor.reason.clone())
}

/// 지금 값 — 고친 값이 있으면 그것(지움은 빈 글), 없으면 파일 값, 둘 다 없으면 빈 글.
pub fn value_of<'a>(values: &'a ConfValues, edits: &'a Edits, key: &str) -> &'a str {
    match edits.get(key) {
        Some(edited) => edited.as_deref().unwrap_or(""),
        None => values.get(key).unwrap_or(""),
    }
}

/// conf 에 그 줄이 있는가(저장하면 있을 것인가) — 고친 값이 지움이 아니거나, 고치지 않았으면 파일에 있는가.
pub fn is_present(values: &ConfValues, edits: &Edits, key: &str) -> bool {
    match edits.get(key) {
        Some(edited) => edited.is_some(),
        None => values.contains(key),
    }
}

/// "직접 정함" 을 켜고 끈 뒤의 고친 값 — 끄면 파일에 있던 줄을 지우고, 켜면 파일에 없고 기본값이 있는 키만 그 값을 넣는다.
pub fn toggle_edits(edits: &mut Edits, rows: &[SettingRow], values: &ConfValues, next: bool) {
    for row in rows {
        edits.remove(&row.key);
        if !next && values.contains(&row.key) {
            edits.set(&row.key, None);
        }
        if next && !values.contains(&row.key) {
            if let Some(default) = &row.default {
                edits.set(&row.key, Some(default.clone()));
            }
        }
    }
}

/// 저장이 파생 파일(하네스 설정 파일·다시 그린 렌더 산출물)에 반영한 줄 — 없으면 None(결과 칸을 비운다).
pub fn applied_text(applied: &[String]) -> Option<String> {
    (!applied.is_empty()).then(|| format!("반영:\n{}", applied.join("\n")))
}

/// JS 템플릿 글과 같은 값 글 — 글은 그대로, 그 밖은 JSON 표기.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 기록과 다른 설정 파일 값 한 줄 — 경로마다 "설정 파일 값 · 이 머신 값" 을 쉼표로 잇고 다시 적용 안내를 붙인다.
pub fn mismatch_text(rows: &[CtxBudgetMismatch]) -> String {
    let items: Vec<String> = rows.iter().map(|row| {
        let file = if row.file.is_null() { "없음".to_string() } else { row.file.to_string() };
        format!("{} 설정 파일 값 {file} · 이 머신 값 {}", row.path, plain(&row.record))
    }).collect();
    format!("{} · [{REAPPLY_LABEL}]으로 이 머신 값에 맞춥니다", items.join(", "))
}

/// 압축 한도 기록 블록이 설 수 있는 키면 그 하네스(`harness.<하네스>.ctx_window_tokens` 의 가운데 한 조각). 하네스 이름의
/// 주인은 키 레지스트리라 화면이 이름 목록을 들지 않는다 — 블록은 판정의 `ctx_budget` 에 그 하네스가 있고 설치된 하네스일
/// 때만 선다(설정 탭).
pub fn budget_harness(key: &str) -> Option<&str> {
    let middle = key.strip_prefix("harness.")?.strip_suffix(".ctx_window_tokens")?;
    (!middle.is_empty() && !middle.contains('.')).then_some(middle)
}

/// 질문형이 미리 채울 값 — 값이 없을 때만 권장값이 들어간다.
pub fn prefill(row: &SettingRow, values: &ConfValues) -> String {
    match values.get(&row.key).unwrap_or("") {
        "" => row.recommended.clone().unwrap_or_default(),
        stored => stored.to_string(),
    }
}

/// 값이 없어 권장값이 들어간 행 전부 — [권장값으로 모두 채우기] 가 보내는 그대로다(행 순서).
pub fn recommended_updates(rows: &[SettingRow], values: &ConfValues) -> Edits {
    let mut updates = Edits::default();
    for row in rows {
        let filled = prefill(row, values);
        if filled != values.get(&row.key).unwrap_or("") {
            updates.set(&row.key, Some(filled));
        }
    }
    updates
}

/// `from` 부터 물을 첫 항목의 자리 — 지금까지의 답(`answers` 가 파일 값 위에 덮인다)으로 스위치가 꺼진 항목은 건너뛴다.
/// 스위치 항목이 목록에 없으면 건너뛰지 않는다. 끝까지 건너뛰면 `rows.len()` 이다.
pub fn next_asked(rows: &[SettingRow], from: usize, values: &ConfValues, answers: &Edits) -> usize {
    let mut index = from;
    while index < rows.len() {
        let Some(governor) = &rows[index].governed_by else { break };
        let Some(master) = rows.iter().find(|row| row.key == governor.key) else { break };
        if off_reason(Some(governor), value_of(values, answers, &governor.key), master.default.as_deref()).is_none() {
            break;
        }
        index += 1;
    }
    index
}

/// 값 칸의 꼴 (`ValueField`) — 목록 원천 규칙 하나로 정한다. 하네스 이름으로 가르지 않는다.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldView {
    /// 선택지가 없는 키 — 글 칸.
    Text,
    /// 고르기 — 첫 항목은 "고르세요"(빈 값), 고른 값이 목록 밖이면 그 값을 맨 앞에 남긴다. `manual_option` 이면 끝에 "직접 입력".
    Select { items: Vec<String>, manual_option: bool },
    /// 목록을 받기 전(또는 직접 입력) — 직접 입력이 되는 칸은 글 칸, 아니면 지금 값(회색). 뒤에 [목록 불러오기].
    Fetch { free_text: bool },
    /// 받은 응답에 지금 모델이 없다 — 값을 지우지 않고 알린다.
    NotListed,
    /// 그 모델이 받는 변형이 없다 — "없음" 이고 값을 비운다(저장이 그 줄을 지운다).
    NoVariant,
}

/// 값 칸 판정의 입력 — 지금 값, 버킷 목록, 종속 키·변형 모델 키의 지금 값, 받아 온 응답, 직접 입력으로 바꿨는지.
pub struct FieldInput<'a> {
    pub row: &'a SettingRow,
    pub value: &'a str,
    pub depends_value: Option<&'a str>,
    pub variants_model: Option<&'a str>,
    pub fetched: Option<&'a DelegateModelsDocument>,
    pub manual: bool,
}

/// 앞 칸이 비어 고를 수 없는가 — 종속 키가 있고 그 값이 빈 글.
pub fn field_blocked(input: &FieldInput) -> bool {
    input.row.choices.as_ref().is_some_and(|choices| choices.depends_on.is_some()) && input.depends_value == Some("")
}

/// 버킷 목록 — 종속 키가 없으면 `""` 칸, 있으면 그 키의 지금 값 칸(없으면 None 이고 조회 응답이 대신한다).
fn bucket<'a>(choices: &'a ConfChoices, depends_value: Option<&str>) -> Option<&'a Vec<String>> {
    let name = if choices.depends_on.is_none() { "" } else { depends_value.unwrap_or("") };
    choices.values.get(name)
}

/// 값 칸의 꼴 — 버킷이 있으면 그 목록, 없고 조회가 있으면 받은 응답(변형 모델 키가 있으면 그 모델의 변형), 직접 입력은
/// `free_text` 행에만 둔다.
pub fn field_view(input: &FieldInput) -> FieldView {
    let Some(choices) = &input.row.choices else { return FieldView::Text };
    let blocked = field_blocked(input);
    let options = bucket(choices, input.depends_value);
    let listed = |items: &[String]| -> Vec<String> {
        if input.value.is_empty() || items.iter().any(|item| item == input.value) {
            items.to_vec()
        } else {
            std::iter::once(input.value.to_string()).chain(items.iter().cloned()).collect()
        }
    };
    // 받아 온 응답에서 이 칸이 고를 목록 — Err 는 응답에 그 모델이 없음, None 은 응답을 쓰지 않는 칸.
    let fetched_items: Option<Result<&Vec<String>, ()>> = match input.fetched {
        Some(fetched) if options.is_none() && choices.fetch.is_some() && !input.manual && !blocked
            && input.variants_model != Some("") => Some(match input.variants_model {
                None => Ok(&fetched.models),
                Some(model) => fetched.variants.as_ref().and_then(|variants| variants.get(model)).ok_or(()),
            }),
        _ => None,
    };
    if options.is_some() || choices.fetch.is_none() {
        return FieldView::Select { items: listed(options.map(Vec::as_slice).unwrap_or(&[])), manual_option: false };
    }
    if !choices.free_text && (blocked || input.variants_model == Some("")) {
        return FieldView::Select { items: listed(&[]), manual_option: false };
    }
    if input.fetched.is_none() || input.manual {
        return FieldView::Fetch { free_text: choices.free_text };
    }
    match fetched_items {
        Some(Err(())) => FieldView::NotListed,
        Some(Ok(list)) if list.is_empty() => FieldView::NoVariant,
        Some(Ok(list)) => FieldView::Select { items: listed(list), manual_option: choices.free_text },
        None => FieldView::Select { items: listed(&[]), manual_option: choices.free_text },
    }
}

/// 프로젝트별 설정 두 조회의 마지막 값 (`App.tsx` 의 `SettingsEntry`). 다시 읽는 동안에도 마지막 값을 지우지 않는다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsEntry {
    pub keys: Option<ConfKeysDocument>,
    pub values: Option<ConfValues>,
    /// 하네스별 모델 목록 — 설정을 읽은 뒤 배경으로 받아 둔다.
    pub models: BTreeMap<String, DelegateModelsDocument>,
    pub error: Option<BridgeError>,
}

/// 설정 두 조회의 결과를 마지막 값에 합친다 — 실패한 쪽은 마지막 값을 두고 오류를 붙인다(키 레지스트리 오류가 먼저).
/// 모델 목록은 그대로 둔다. 배경 조회(`explicit` 거짓: 서버 알림)의 실패는 말하지 않고 마지막 값을 그대로 둔다(없으면 빈 값,
/// `entry::merged` 와 같은 규칙).
pub fn merged_settings(previous: Option<&SettingsEntry>, keys: Result<ConfKeysDocument, BridgeError>,
                       values: Result<ConfValuesDocument, BridgeError>, explicit: bool) -> SettingsEntry {
    let error = match (&keys, &values) {
        (Err(error), _) | (Ok(_), Err(error)) => Some(error.clone()),
        _ => None,
    };
    if error.is_some() && !explicit {
        return previous.cloned().unwrap_or_default();
    }
    SettingsEntry {
        keys: keys.ok().or_else(|| previous.and_then(|last| last.keys.clone())),
        values: values.ok().map(|document| document.values).or_else(|| previous.and_then(|last| last.values.clone())),
        models: previous.map(|last| last.models.clone()).unwrap_or_default(),
        error,
    }
}

/// 설정을 읽은 뒤 배경으로 모델 목록을 받아 둘 하네스 — 조회가 있고 종속 키가 있는 행의 종속 키 값(빈 값은 뺌, 처음 나온 순서).
pub fn prefetch_harnesses(keys: &ConfKeysDocument, values: &ConfValues) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for entry in &keys.keys {
        let choices: Vec<&ConfChoices> = if entry.kind == ConfKeyKind::Key {
            entry.choices.iter().collect()
        } else {
            entry.members.iter().flatten().filter_map(|member| member.choices.as_ref()).collect()
        };
        for choices in choices {
            let (Some(_), Some(depends_on)) = (&choices.fetch, &choices.depends_on) else { continue };
            let harness = values.get(depends_on).unwrap_or("");
            if !harness.is_empty() && !wanted.iter().any(|known| known == harness) {
                wanted.push(harness.to_string());
            }
        }
    }
    wanted
}

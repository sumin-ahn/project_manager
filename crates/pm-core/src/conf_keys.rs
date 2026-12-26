//! local.conf 키 표 — 사람 표(`--keys`)와 기계 JSON(`--keys --json`) (Python `cli/local_conf.py`).
//!
//! 키 선언과 판정은 `conf_schema` 가 갖고, 이 모듈은 그것을 표와 JSON 으로 낸다. 글과 칸 순서는 Python 판 그대로이고, `runtime.py`
//! 행은 없다(키 표에 그 키가 없다, 3단계 설계 P4). 파일을 읽지 않는 순수 함수다. 모듈 이름은 부르는 쪽이 준다.

use crate::agy_session_rules::{AGY_COMPACT_ENV, AGY_COMPACT_TOKENS};
use crate::conf_schema::{
    default_for, harness_suffixes, key_spec, pattern_for, recommended_for, role_tiers, unset_for, KeySpec, DELEGATE_ENABLED_VALUES,
    DELEGATE_ROLE_PATTERN, HARNESS_CHOICES, HARNESS_PATTERN, KEY_GROUPS, KEY_REGISTRY, MASTER_SWITCHES, PATTERN_REGISTRY,
    PROGRESS_SIGNAL_EVENT_STREAM, PROGRESS_SIGNAL_NONE, PROGRESS_SIGNAL_PLAINTEXT, REASONING_ALLOWED, REVIEWER_UNIT, ROLE_CHOICES,
    ROLE_SUFFIXES,
};
use pm_pycompat::pyfmt::py_rstrip;
use pm_pycompat::pyjson::JValue;
use pm_pycompat::width::local_conf_display_width;

/// `KEY_JSON_SCHEMA` — 키 표 기계 JSON 의 판 번호.
pub const KEY_JSON_SCHEMA: i64 = 7;

/// 절 이름의 사람 말(`GROUP_LABELS`, `KEY_GROUPS` 순서).
pub const GROUP_LABELS: [(&str, &str); 8] = [
    ("project", "프로젝트 정보"),
    ("runtime", "실행·테스트"),
    ("identity", "사용자"),
    ("upstream", "업데이트"),
    ("ctx", "컨텍스트 한도"),
    ("harness", "도구별 설정"),
    ("delegate", "작업 위임"),
    ("additional_reviewer", "교차 검토"),
];

/// 사람 표의 머리 칸(`_KEY_TABLE_HEADERS`).
const KEY_TABLE_HEADERS: [&str; 4] = ["키", "필수", "기본값", "설명"];
/// 폭을 맞추는 앞 칸 수(설명 칸은 맞추지 않는다).
const ALIGNED_COLUMNS: usize = 3;
const COLUMN_GAP: &str = "  ";
const REQUIRED_MARK: &str = "필수";
const NOT_DECLARED: &str = "-";
const TABLE_HEAD: [&str; 2] = [
    "local.conf 키 — 정본은 엔진 키 표다(`pm local-conf --keys`)(문서는 이 표를 복제하지 않는다).",
    "필수 = 없으면 핵심 명령(회귀·init)이 못 도는 키 · 기본값 `-` = 선언된 고정 기본값 없음.",
];
const PATTERN_TABLE_HEAD: &str = "패턴 키군 (`<...>` 자리 목록은 코드·선언이 소유한다)";

/// 모델 목록을 불러오는 조회 명령(`_MODEL_FETCH`).
const MODEL_FETCH: [(&str, &str); 2] = [("command", "delegate models"), ("arg", "harness")];
/// 역할 묶음의 줄 이름(`_ROLE_LABELS`).
const ROLE_LABELS: [(&str, &str); 5] =
    [("developer", "구현"), ("researcher", "조사"), ("architect", "설계"), ("code-reviewer", "검토"), ("qa", "시험")];
/// 묶음 칸 이름(`_ROLE_FIELD_LABELS`).
const ROLE_FIELD_LABELS: [(&str, &str); 3] = [("harness", "도구"), ("model", "모델"), ("reasoning", "생각 깊이")];
/// 티어 이름(`_TIER_LABELS`).
const TIER_LABELS: [(&str, &str); 4] = [("", "보통"), (".hard", "어려움"), (".fallback", "대체"), (".hard.fallback", "어려움 대체")];
/// 도구 군의 칸 이름(`_HARNESS_SUFFIX_LABELS`).
const HARNESS_SUFFIX_LABELS: [(&str, &str); 4] = [
    ("idle_timeout", "응답 없을 때 대기 (초)"),
    ("wall_timeout", "최대 실행 시간 (초)"),
    ("ctx_window_tokens", "사용 한도 (토큰)"),
    ("pro_model", "안내 문서에 적을 모델"),
];
/// 고를 값 종류 이름(`KeySpec.choices`).
const CHOICE_HARNESS: &str = "harness";
const CHOICE_MODEL: &str = "model";
const CHOICE_REASONING: &str = "reasoning";
const CHOICE_PROGRESS_SIGNAL: &str = "progress_signal";
/// 위임 사용 스위치 키.
const DELEGATE_ENABLED_KEY: &str = "delegate.enabled";
/// 모듈마다 자기 줄을 갖는 역할.
const DEVELOPER: &str = "developer";
const HARNESS_GROUP: &str = "harness";
const DELEGATE_GROUP: &str = "delegate";
const SAVED_VALUE_NOTE: &str = "저장한 값은 다음에 새로 띄우는 세션부터 씁니다.";
const KIND_KEY: &str = "key";
const KIND_PATTERN: &str = "pattern";

fn label(table: &[(&'static str, &'static str)], key: &str) -> &'static str {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value).expect("닫힌 표의 이름")
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt(text: Option<&str>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn strings(items: &[&str]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item)).collect())
}

// ── 사람 표 (`--keys`) ────────────────────────────────────────────────────

/// 표 한 벌의 행 — 필수는 `필수`/`-`, 선언 없는 기본값은 `-`.
fn key_table_rows(registry: &[(&str, KeySpec)]) -> Vec<[String; 4]> {
    registry
        .iter()
        .map(|(key, spec)| {
            [
                key.to_string(),
                (if spec.required { REQUIRED_MARK } else { NOT_DECLARED }).to_string(),
                spec.default.unwrap_or(NOT_DECLARED).to_string(),
                spec.description.to_string(),
            ]
        })
        .collect()
}

/// 앞 세 칸만 local_conf 폭으로 맞추고 두 칸 공백으로 잇는다(오른쪽 공백은 지운다).
fn render_key_rows(rows: &[[String; 4]]) -> Vec<String> {
    let header: [String; 4] = KEY_TABLE_HEADERS.map(str::to_string);
    let table: Vec<&[String; 4]> = std::iter::once(&header).chain(rows).collect();
    let widths: Vec<usize> =
        (0..ALIGNED_COLUMNS).map(|i| table.iter().map(|row| local_conf_display_width(&row[i])).max().unwrap_or(0)).collect();
    table
        .iter()
        .map(|row| {
            let mut cells: Vec<String> = (0..ALIGNED_COLUMNS)
                .map(|i| format!("{}{}", row[i], " ".repeat(widths[i].saturating_sub(local_conf_display_width(&row[i])))))
                .collect();
            cells.push(row[ALIGNED_COLUMNS].clone());
            py_rstrip(&cells.join(COLUMN_GAP)).to_string()
        })
        .collect()
}

/// `_declared_groups()` — 실명 키 선언에 쓰인 묶음(`KEY_GROUPS` 순서).
fn declared_groups() -> Vec<&'static str> {
    KEY_GROUPS.iter().copied().filter(|group| KEY_REGISTRY.iter().any(|(_, spec)| spec.group == *group)).collect()
}

/// `render_key_table()` — 실명 키 표(묶음마다)와 패턴 키군 표. 끝 줄바꿈은 없다(출력이 붙인다).
pub fn render_key_table() -> String {
    let mut lines: Vec<String> = TABLE_HEAD.iter().map(|line| line.to_string()).collect();
    for group in declared_groups() {
        let registry: Vec<(&str, KeySpec)> = KEY_REGISTRY.iter().filter(|(_, spec)| spec.group == group).copied().collect();
        let rows = key_table_rows(&registry);
        if rows.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(format!("[{group}]"));
        lines.extend(render_key_rows(&rows));
    }
    lines.push(String::new());
    lines.push(PATTERN_TABLE_HEAD.to_string());
    lines.extend(render_key_rows(&key_table_rows(PATTERN_REGISTRY)));
    lines.join("\n")
}

// ── 기계 JSON (`--keys --json`) ───────────────────────────────────────────

/// `_choice_values(kind)` — `{버킷: 고를 수 있는 값}`(모델은 닫힌 목록이 없어 빈 표).
fn choice_values(kind: &str) -> JValue {
    let bucket = |values: &[&str]| JValue::Obj(vec![(String::new(), strings(values))]);
    match kind {
        CHOICE_HARNESS => bucket(&HARNESS_CHOICES),
        CHOICE_REASONING => {
            JValue::Obj(REASONING_ALLOWED.iter().map(|(harness, values)| (harness.to_string(), strings(values))).collect())
        }
        CHOICE_PROGRESS_SIGNAL => bucket(&progress_signal_kinds()),
        _ => JValue::Obj(Vec::new()),
    }
}

/// `_progress_signal_kinds()` — 화면에 세울 순서(강함 → 없음).
fn progress_signal_kinds() -> [&'static str; 3] {
    [PROGRESS_SIGNAL_EVENT_STREAM, PROGRESS_SIGNAL_PLAINTEXT, PROGRESS_SIGNAL_NONE]
}

/// `_harness_of(key)` — 키에 도구 이름이 박힌 군이면 그 이름.
fn harness_of(key: &str) -> Option<&str> {
    (pattern_for(key) == Some(HARNESS_PATTERN)).then(|| key.split('.').nth(1).expect("도구 군 키는 세 마디다"))
}

/// 마지막 점 앞(`key.rsplit('.', 1)[0]`).
fn key_prefix(key: &str) -> &str {
    key.rsplit_once('.').map_or(key, |(prefix, _)| prefix)
}

/// `_choices_json(key)` — 이 키가 고를 수 있는 값(고를 값 종류가 없는 키는 null).
fn choices_json(key: &str) -> JValue {
    let Some(kind) = key_spec(key).and_then(|spec| spec.choices) else { return JValue::Null };
    let harness = harness_of(key);
    let fetch = if kind == CHOICE_MODEL || kind == CHOICE_REASONING {
        let mut pairs: Vec<(String, JValue)> = MODEL_FETCH.iter().map(|(name, value)| (name.to_string(), s(value))).collect();
        if kind == CHOICE_REASONING {
            pairs.push(("variants_of".to_string(), s(&format!("{}.model", key_prefix(key)))));
        }
        if let (CHOICE_MODEL, Some(harness)) = (kind, harness) {
            pairs.push(("value".to_string(), s(harness)));
        }
        JValue::Obj(pairs)
    } else {
        JValue::Null
    };
    let depends_on = (harness.is_none() && kind != CHOICE_HARNESS && kind != CHOICE_PROGRESS_SIGNAL)
        .then(|| format!("{}.harness", key_prefix(key)));
    obj(vec![
        ("depends_on", opt(depends_on.as_deref())),
        ("values", choice_values(kind)),
        ("fetch", fetch),
        ("free_text", JValue::Bool(kind == CHOICE_MODEL)),
    ])
}

/// 도구 군 멤버 키(`HARNESS_CHOICES` × 그 도구의 접미).
fn harness_members() -> Vec<(String, &'static str, &'static str)> {
    HARNESS_CHOICES
        .iter()
        .flat_map(|name| harness_suffixes(name).into_iter().map(move |suffix| (format!("harness.{name}.{suffix}"), *name, suffix)))
        .collect()
}

/// `_pattern_unit_labels(pattern)` — 군 안에서 행마다 갈리는 이름(도구 군만).
fn pattern_unit_labels(pattern: &str) -> JValue {
    if pattern != HARNESS_PATTERN {
        return JValue::Obj(Vec::new());
    }
    JValue::Obj(
        harness_members()
            .into_iter()
            .map(|(key, name, suffix)| (key, s(&format!("{name} {}", label(&HARNESS_SUFFIX_LABELS, suffix)))))
            .collect(),
    )
}

/// 도구, 모델, 생각 깊이를 함께 정하는 줄 하나.
struct RoleUnit {
    unit: String,
    label: String,
    /// 이 줄이 비었을 때 값을 물려주는 줄. 모듈의 줄에만 있다.
    inherits: Option<String>,
}

/// 역할과 등급마다의 줄 다음에 모듈마다 보통과 어려움의 줄.
fn role_units(modules: &[String]) -> Vec<RoleUnit> {
    let name = |role: &str, module: &str, tier: &str| format!("{}{module}({})", label(&ROLE_LABELS, role), label(&TIER_LABELS, tier));
    let mut units: Vec<RoleUnit> = ROLE_CHOICES
        .iter()
        .flat_map(|role| role_tiers(role).into_iter().map(move |tier| RoleUnit { unit: format!("delegate.{role}{tier}"), label: name(role, "", tier), inherits: None }))
        .collect();
    for module in modules {
        let own = ["", ".hard"].map(|tier| RoleUnit {
            unit: format!("delegate.{DEVELOPER}.{module}{tier}"),
            label: name(DEVELOPER, &format!(" {module}"), tier),
            inherits: Some(format!("delegate.{DEVELOPER}{tier}")),
        });
        // 이름이 `fallback` 인 모듈의 키는 대체 줄의 키와 같아 모듈의 값으로 읽히지 않는다.
        if !units.iter().any(|unit| unit.unit == own[0].unit) {
            units.extend(own);
        }
    }
    units
}

/// `_pattern_members(pattern)` — 패턴 군의 전개된 실명과 칸(전개 값이 없는 군은 빈 목록). `inherits` 는 값을 물려주는 줄이다.
fn pattern_members(pattern: &str, units: &[RoleUnit]) -> JValue {
    let keys: Vec<(String, Option<&str>)> = if pattern == HARNESS_PATTERN {
        harness_members().into_iter().map(|(key, _, _)| (key, None)).collect()
    } else if pattern == DELEGATE_ROLE_PATTERN {
        units.iter().flat_map(|unit| ROLE_SUFFIXES.iter().map(|suffix| (format!("{}.{suffix}", unit.unit), unit.inherits.as_deref()))).collect()
    } else {
        Vec::new()
    };
    JValue::Arr(
        keys.iter()
            .map(|(key, inherits)| {
                let mut pairs = vec![
                    ("key", s(key)),
                    ("default", opt(default_for(key))),
                    ("unset", opt(unset_for(key))),
                    ("choices", choices_json(key)),
                    ("recommended", opt(recommended_for(key))),
                ];
                pairs.extend(row_fields(key));
                pairs.push(("inherits", opt(*inherits)));
                obj(pairs)
            })
            .collect(),
    )
}

/// `_row_fields(key)` — 묶음 이름과 스위치(엔진이 적는 키 칸 `readonly` 는 R9-03 으로 지웠다).
fn row_fields(key: &str) -> Vec<(&'static str, JValue)> {
    let spec = key_spec(key);
    vec![
        ("unit", opt(unit_of(key).as_deref())),
        ("governed_by", governed_json(spec.as_ref())),
    ]
}

/// `unit_of(key)` — 도구·모델·생각 깊이를 한 세트로 읽는 묶음이면 그 이름(키의 마지막 점 앞).
pub fn unit_of(key: &str) -> Option<String> {
    let (prefix, suffix) = key.rsplit_once('.').unwrap_or(("", key));
    if !ROLE_SUFFIXES.contains(&suffix) {
        return None;
    }
    (prefix == REVIEWER_UNIT || pattern_for(key) == Some(DELEGATE_ROLE_PATTERN)).then(|| prefix.to_string())
}

/// `_units_json()` — 묶음 이름 → 줄 이름.
fn units_json(units: &[RoleUnit]) -> JValue {
    let mut pairs: Vec<(String, JValue)> = units.iter().map(|unit| (unit.unit.clone(), s(&unit.label))).collect();
    pairs.push((REVIEWER_UNIT.to_string(), s(label(&GROUP_LABELS, REVIEWER_UNIT))));
    JValue::Obj(pairs)
}

/// `_governed_json(spec)` — 그 절을 켜는 스위치(`on` 이 null 이면 "값이 있으면 켜짐").
fn governed_json(spec: Option<&KeySpec>) -> JValue {
    let Some(master) = spec.and_then(|spec| spec.governed_by) else { return JValue::Null };
    let on = if master == DELEGATE_ENABLED_KEY { strings(&DELEGATE_ENABLED_VALUES) } else { JValue::Null };
    obj(vec![("key", s(master)), ("on", on), ("reason", s(label(&MASTER_SWITCHES, master)))])
}

/// 절의 머리에 보일 글. 글이 없는 절은 넣지 않는다.
fn group_notes(unread: &[String]) -> JValue {
    let compact = format!("agy 의 압축 한도는 환경 변수 {AGY_COMPACT_ENV} 가 정합니다. pm 이 띄우는 agy 세션은 {AGY_COMPACT_TOKENS} 토큰입니다.");
    let missing = unread.iter().map(|problem| s(&format!("모듈 문서를 읽지 못해 그 모듈의 줄이 없습니다. {problem}")));
    obj(vec![
        (HARNESS_GROUP, JValue::Arr(vec![s(&compact)])),
        (DELEGATE_GROUP, JValue::Arr(std::iter::once(s(SAVED_VALUE_NOTE)).chain(missing).collect())),
    ])
}

/// `key_registry_json()` — 실명 키와 패턴 키군을 `kind` 로 가른 한 벌. `modules` 는 모듈 이름(문서 경로 차례), `unread` 는 읽지 못한 모듈
/// 문서마다의 글이다.
pub fn key_registry_json(modules: &[String], unread: &[String]) -> JValue {
    let units = role_units(modules);
    let mut keys: Vec<JValue> = KEY_REGISTRY
        .iter()
        .map(|(key, spec)| {
            let mut pairs = vec![
                ("key", s(key)),
                ("group", s(spec.group)),
                ("label", s(spec.label)),
                ("description", s(spec.description)),
                ("default", opt(spec.default)),
                ("unset", opt(spec.unset)),
                ("required", JValue::Bool(spec.required)),
                ("kind", s(KIND_KEY)),
                ("members", JValue::Null),
                ("unit_labels", JValue::Obj(Vec::new())),
                ("choices", choices_json(key)),
                ("recommended", opt(recommended_for(key))),
            ];
            pairs.extend(row_fields(key));
            obj(pairs)
        })
        .collect();
    keys.extend(PATTERN_REGISTRY.iter().map(|(pattern, spec)| {
        obj(vec![
            ("key", s(pattern)),
            ("group", s(spec.group)),
            ("label", s(spec.label)),
            ("description", s(spec.description)),
            ("default", opt(spec.default)),
            ("unset", opt(spec.unset)),
            ("required", JValue::Bool(spec.required)),
            ("kind", s(KIND_PATTERN)),
            ("members", pattern_members(pattern, &units)),
            ("unit_labels", pattern_unit_labels(pattern)),
            ("choices", JValue::Null),
            ("recommended", JValue::Null),
            ("unit", JValue::Null),
            ("governed_by", governed_json(Some(spec))),
        ])
    }));
    obj(vec![
        ("schema", JValue::Int(i128::from(KEY_JSON_SCHEMA))),
        ("groups", strings(&KEY_GROUPS)),
        ("group_labels", JValue::Obj(KEY_GROUPS.iter().map(|group| (group.to_string(), s(label(&GROUP_LABELS, group)))).collect())),
        ("units", units_json(&units)),
        ("unit_fields", JValue::Obj(ROLE_FIELD_LABELS.iter().map(|(name, value)| (name.to_string(), s(value))).collect())),
        ("group_notes", group_notes(unread)),
        ("keys", JValue::Arr(keys)),
    ])
}

#[cfg(test)]
mod tests {
    //! 옮긴 Python 시험(`test_local_conf_keys.py` 의 키 표 몫, 설계 11장): 표 글, JSON 구조와 칸, 행 표(T4 합침).
    use super::*;
    use crate::conf_schema::is_known_key;

    fn rows(document: &JValue) -> Vec<&JValue> {
        let JValue::Arr(keys) = document.get("keys").unwrap() else { panic!("keys 는 배열") };
        let mut out = Vec::new();
        for row in keys {
            out.push(row);
            if let Some(JValue::Arr(members)) = row.get("members") {
                out.extend(members.iter());
            }
        }
        out
    }

    fn key(row: &JValue) -> &str {
        row.get("key").and_then(JValue::as_str).unwrap()
    }

    /// `test_keys_cli_lists_all_keys`, `test_the_human_table_is_byte_identical_with_or_without_the_json_flag`(표 글 몫),
    /// `test_keys_json_carries_both_registries_split_by_kind`, `test_every_row_carries_unit_switch_and_readonly`(readonly 칸 지움, PM-4),
    /// `test_harness_window_member_label_default_and_rule`, T4 합침(`harness_budget_keys_are_documented_in_the_registry`,
    /// `live_test_command_key_is_registered_without_a_default`, `the_registry_documents_the_keys_the_conf_no_longer_explains`) —
    /// 묶음 순서·행 칸·폭(local_conf 폭)·`runtime.py` 행 없음.
    #[test]
    fn key_table_text_and_json() {
        let table = render_key_table();
        assert!(!table.ends_with('\n'));
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines[..2], TABLE_HEAD);
        for (name, _) in KEY_REGISTRY.iter().chain(PATTERN_REGISTRY) {
            assert!(lines.iter().any(|line| line.starts_with(&format!("{name} "))), "{name}");
        }
        assert!(!table.contains("runtime.py"));
        for value in ["70", "80", "90", "24", "필수"] {
            assert!(table.contains(value), "{value}");
        }
        let headers: Vec<String> = lines.iter().filter(|line| line.starts_with('[')).map(|line| line.to_string()).collect();
        let want: Vec<String> = declared_groups().iter().map(|group| format!("[{group}]")).collect();
        assert_eq!(headers, want);
        // 폭은 local_conf 폭: 머리 줄 `키` 뒤 공백은 가장 긴 키 폭 - 2, `기본값` 칸은 한글 2칸.
        let head = lines.iter().position(|line| *line == "[ctx]").unwrap() + 1;
        let width = KEY_REGISTRY.iter().filter(|(_, spec)| spec.group == "ctx").map(|(name, _)| name.len()).max().unwrap();
        assert!(lines[head].starts_with(&format!("키{}  필수  기본값  설명", " ".repeat(width - 2))), "{}", lines[head]);
        assert!(lines.iter().all(|line| line.trim_end() == *line));

        let document = key_registry_json(&[], &[]);
        assert_eq!(document.get("schema"), Some(&JValue::Int(7)));
        assert_eq!(document.get("groups"), Some(&strings(&KEY_GROUPS)));
        let JValue::Arr(keys) = document.get("keys").unwrap() else { panic!() };
        let named: Vec<&str> = keys.iter().filter(|row| row.get("kind") == Some(&s("key"))).map(key).collect();
        let patterns: Vec<&str> = keys.iter().filter(|row| row.get("kind") == Some(&s("pattern"))).map(key).collect();
        assert_eq!(named, KEY_REGISTRY.iter().map(|(name, _)| *name).collect::<Vec<_>>());
        assert_eq!(patterns, PATTERN_REGISTRY.iter().map(|(name, _)| *name).collect::<Vec<_>>());
        let field_order = ["key", "group", "label", "description", "default", "unset", "required", "kind", "members", "unit_labels",
            "choices", "recommended", "unit", "governed_by"];
        for row in keys {
            let JValue::Obj(pairs) = row else { panic!() };
            assert_eq!(pairs.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), field_order, "{}", key(row));
        }
        let all = rows(&document);
        assert!(all.iter().all(|row| ["unit", "governed_by"].iter().all(|name| row.get(name).is_some()) && row.get("readonly").is_none()));
        assert!(!all.iter().any(|row| ["upstream.rev", "upstream.seen_rev"].contains(&key(row))));
        let reviewer: Vec<&str> = all.iter().filter(|row| row.get("unit") == Some(&s(REVIEWER_UNIT))).map(|row| key(row)).collect();
        assert_eq!(reviewer, ROLE_SUFFIXES.map(|suffix| format!("additional_reviewer.{suffix}")));
        let JValue::Obj(units) = document.get("units").unwrap() else { panic!() };
        for row in &all {
            if let Some(JValue::Str(unit)) = row.get("unit") {
                assert!(units.iter().any(|(name, _)| name == unit), "{unit}");
            }
        }
        let switches: Vec<&str> =
            all.iter().filter_map(|row| row.get("governed_by")).filter_map(|g| g.get("key")).filter_map(JValue::as_str).collect();
        for (master, _) in MASTER_SWITCHES {
            assert!(switches.contains(&master) && is_known_key(master), "{master}");
        }
        // 도구 군: 사용 한도 멤버의 기본값·줄 이름, 패턴 설명의 규칙 문장.
        let harness = keys.iter().find(|row| key(row) == HARNESS_PATTERN).unwrap();
        let rule = "설정한 희망 기준을 보존하며, 실제 적용 기준은 독립 근거로 확인한 모델의 가용 한도 이하로 제한합니다.";
        assert!(harness.get("description").and_then(JValue::as_str).unwrap().contains(rule));
        for name in crate::ctx_recovery::CtxHarness::ALL.map(|harness| harness.as_str()) {
            let member = format!("harness.{name}.ctx_window_tokens");
            assert_eq!(harness.get("unit_labels").unwrap().get(&member), Some(&s(&format!("{name} 사용 한도 (토큰)"))));
            let JValue::Arr(members) = harness.get("members").unwrap() else { panic!() };
            let row = members.iter().find(|row| key(row) == member).unwrap();
            assert_eq!(row.get("default"), Some(&s("200000")));
        }
        // 행 표(T4 합침): 키마다 기대 칸(묶음, 기본값 유무, 필수 아님). 라이브 시험 명령 키는 기본값 없이 실행 묶음에 있다.
        for (name, group, has_default) in [("ctx.compact_at_pct", "ctx", true), ("qa.live.cmd", "runtime", false)] {
            let row = keys.iter().find(|row| key(row) == name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(row.get("group"), Some(&s(group)), "{name}");
            assert_eq!(row.get("default").is_some_and(|v| *v != JValue::Null), has_default, "{name}");
            assert_eq!(row.get("required"), Some(&JValue::Bool(false)), "{name}");
        }
        // 도구별 시간 키는 설명이 있고 안 채우면 도구 기본 시간을 쓴다(표에 패턴 이름이 있다). 모든 실명 키는 설명이 있다.
        for name in HARNESS_CHOICES {
            for suffix in ["idle_timeout", "wall_timeout"] {
                let spec = key_spec(&format!("harness.{name}.{suffix}")).unwrap();
                assert!(!spec.description.is_empty() && spec.unset == Some("도구마다 정해진 기본 시간을 씁니다."), "{name}.{suffix}");
            }
        }
        assert!(table.contains("idle_timeout,wall_timeout"));
        assert!(KEY_REGISTRY.iter().all(|(_, spec)| !spec.description.trim().is_empty()));
        // 추론 강도 키의 조회 칸: 같은 세트 모델의 variant, 종속 키는 같은 세트 도구.
        let choices = choices_json("delegate.developer.reasoning");
        assert_eq!(choices.get("depends_on"), Some(&s("delegate.developer.harness")));
        assert_eq!(choices.get("fetch").unwrap().get("variants_of"), Some(&s("delegate.developer.model")));
        assert_eq!(choices_json("harness.opencode.pro_model").get("fetch").unwrap().get("value"), Some(&s("opencode")));
        assert_eq!(choices_json("project.name"), JValue::Null);
        assert_eq!(unit_of("delegate.developer.hard.model").as_deref(), Some("delegate.developer.hard"));
        assert_eq!(unit_of("model"), None);
    }

    /// 모듈마다 보통과 어려움의 줄이 뒤에 서고, 같은 난이도의 범용 줄을 물려받는다. 다른 행은 그대로다.
    #[test]
    fn modules_add_their_own_units_after_the_roles() {
        let owned = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let members = |document: &JValue| -> Vec<JValue> {
            let JValue::Arr(keys) = document.get("keys").unwrap() else { panic!() };
            match keys.iter().find(|row| key(row) == DELEGATE_ROLE_PATTERN).unwrap().get("members") {
                Some(JValue::Arr(members)) => members.clone(),
                other => panic!("{other:?}"),
            }
        };
        let plain = key_registry_json(&[], &[]);
        let document = key_registry_json(&owned(&["coupon", "order"]), &[]);
        let (before, after) = (members(&plain), members(&document));
        assert!(!before.is_empty() && before.iter().all(|row| row.get("inherits") == Some(&JValue::Null)));
        assert_eq!(after[..before.len()], before[..]);
        let added: Vec<(&str, &str)> = after[before.len()..].iter().map(|row| (key(row), row.get("inherits").and_then(JValue::as_str).unwrap())).collect();
        let want: Vec<(String, &str)> = ["coupon", "order"]
            .iter()
            .flat_map(|module| [("", "delegate.developer"), (".hard", "delegate.developer.hard")].map(|(tier, from)| (format!("delegate.developer.{module}{tier}"), from)))
            .flat_map(|(unit, from)| ROLE_SUFFIXES.map(|suffix| (format!("{unit}.{suffix}"), from)))
            .collect();
        assert_eq!(added, want.iter().map(|(key, from)| (key.as_str(), *from)).collect::<Vec<_>>());
        for row in &after[before.len()..] {
            assert!(is_known_key(key(row)) || pattern_for(key(row)).is_some(), "{}", key(row));
            assert_eq!((row.get("default"), row.get("unset"), row.get("recommended")), (Some(&JValue::Null), Some(&JValue::Null), Some(&JValue::Null)));
        }
        let units = document.get("units").unwrap();
        assert_eq!(units.get("delegate.developer.order"), Some(&s("구현 order(보통)")));
        assert_eq!(units.get("delegate.developer.order.hard"), Some(&s("구현 order(어려움)")));
        // 대체 줄과 키가 같은 이름은 줄을 더하지 않는다.
        assert_eq!(members(&key_registry_json(&owned(&["fallback"]), &[])), before);
    }

    /// 절의 머리 글. agy 의 값은 띄울 때 쓰는 상수이고, 읽지 못한 문서마다 한 줄이다.
    #[test]
    fn group_notes_name_the_agy_limit_and_unread_documents() {
        let notes = |unread: &[&str], group: &str| -> Vec<String> {
            let unread: Vec<String> = unread.iter().map(|text| text.to_string()).collect();
            match key_registry_json(&[], &unread).get("group_notes").unwrap().get(group) {
                Some(JValue::Arr(lines)) => lines.iter().map(|line| line.as_str().unwrap().to_string()).collect(),
                other => panic!("{other:?}"),
            }
        };
        let agy = notes(&[], "harness");
        assert!(agy.len() == 1 && agy[0].contains(AGY_COMPACT_ENV) && agy[0].contains(&format!(" {AGY_COMPACT_TOKENS} 토큰")), "{agy:?}");
        assert_eq!(notes(&[], "delegate"), [SAVED_VALUE_NOTE]);
        let unread = notes(&["domain/a.md: 가", "domain/b.md: 나"], "delegate");
        assert_eq!(unread[1..], ["domain/a.md: 가", "domain/b.md: 나"].map(|text| format!("모듈 문서를 읽지 못해 그 모듈의 줄이 없습니다. {text}")));
    }
}

//! 설치 기록(`install.json`, schema 3)의 출하 파일 기록 절 `shipped` — 항목 꼴, 읽기 검사, 고칠 내용 적용, 그리기(R6-03 설계 6장).
//!
//! 항목 종류는 경로가 정한다: managed·report 설정은 `AdapterConfig`(`sha256`, `template`, `template_sha256`, `version`), 진입 문서는
//! `EntryDocument`(`template`, `template_sha256`, `version`), 그 밖은 `EngineOwned`(`sha256`). 읽을 때 `schema` 값, 해시 꼴, 남는 칸은
//! 보지 않는다(기록의 꼴만 보고 막는 장치를 두지 않는다, 사용자 지시 2026-12-11). 막는 것은 형이 틀린 칸과 홈 밖을 가리키는 경로 키뿐이다.
//! 그리기는 키 정렬, 들여쓰기 2, 글자 그대로, 끝 `\n` 이다(Python `json.dumps(…, ensure_ascii=False, indent=2, sort_keys=True) + "\n"`).

use crate::adapter_specs::{adapter_config_mode, ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_REPORT};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::collections::BTreeMap;

/// 이 엔진이 쓰는 설치 기록 schema.
pub const RECEIPT_SCHEMA_WRITTEN: i64 = 3;
pub const SHIPPED_KEY: &str = "shipped";
pub const HARNESSES_KEY: &str = "harnesses";
pub const SCHEMA_KEY: &str = "schema";
const FIELD_SHA256: &str = "sha256";
const FIELD_TEMPLATE: &str = "template";
const FIELD_TEMPLATE_SHA256: &str = "template_sha256";
const FIELD_VERSION: &str = "version";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    AdapterConfig,
    EntryDocument,
    EngineOwned,
}

/// 경로의 항목 종류 — managed·report 는 설정, none 은 진입 문서, 그 밖은 엔진 소유.
pub fn entry_kind(relpath: &str) -> EntryKind {
    match adapter_config_mode(relpath) {
        Some(ADAPTER_CONFIG_MANAGED | ADAPTER_CONFIG_REPORT) => EntryKind::AdapterConfig,
        Some(_) => EntryKind::EntryDocument,
        None => EntryKind::EngineOwned,
    }
}

/// 출하 파일 기록 항목 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShippedEntry {
    AdapterConfig { sha256: String, template: String, template_sha256: String, version: String },
    EntryDocument { template: String, template_sha256: String, version: String },
    EngineOwned { sha256: String },
}

impl ShippedEntry {
    /// 항목 객체(키 이름 차례).
    pub fn to_json(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let pairs: Vec<(&str, JValue)> = match self {
            ShippedEntry::AdapterConfig { sha256, template, template_sha256, version } => vec![
                (FIELD_SHA256, text(sha256)),
                (FIELD_TEMPLATE, text(template)),
                (FIELD_TEMPLATE_SHA256, text(template_sha256)),
                (FIELD_VERSION, text(version)),
            ],
            ShippedEntry::EntryDocument { template, template_sha256, version } => {
                vec![(FIELD_TEMPLATE, text(template)), (FIELD_TEMPLATE_SHA256, text(template_sha256)), (FIELD_VERSION, text(version))]
            }
            ShippedEntry::EngineOwned { sha256 } => vec![(FIELD_SHA256, text(sha256))],
        };
        JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
    }

    /// dest 기준 해시(진입 문서는 없다).
    pub fn sha256(&self) -> Option<&str> {
        match self {
            ShippedEntry::AdapterConfig { sha256, .. } | ShippedEntry::EngineOwned { sha256 } => Some(sha256),
            ShippedEntry::EntryDocument { .. } => None,
        }
    }

    /// 기록된 출하본 내용 해시와 출하 파일 키(엔진 소유는 없다).
    pub fn template(&self) -> Option<(&str, &str, &str)> {
        match self {
            ShippedEntry::AdapterConfig { template, template_sha256, version, .. }
            | ShippedEntry::EntryDocument { template, template_sha256, version } => Some((template, template_sha256, version)),
            ShippedEntry::EngineOwned { .. } => None,
        }
    }
}

/// 경로 키가 홈 안 상대 POSIX 경로인가(빈 글, `/` 시작, `\`·`:` 포함, 빈·`.`·`..` 조각이면 아니다).
fn is_home_relative(relpath: &str) -> bool {
    !relpath.is_empty()
        && !relpath.starts_with('/')
        && !relpath.contains('\\')
        && !relpath.contains(':')
        && relpath.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn field(entry: &JValue, relpath: &str, name: &str) -> Result<String, String> {
    match entry.get(name) {
        Some(JValue::Str(value)) => Ok(value.clone()),
        _ => Err(format!("{SHIPPED_KEY}.{relpath}.{name} 은 글이어야 합니다")),
    }
}

/// 문서의 `shipped` 절을 읽는다. 칸이 없으면 항목 0. 오류는 사유 글이다(부르는 쪽이 `Corrupt` 로 감싼다).
pub fn parse_shipped(document: &JValue) -> Result<BTreeMap<String, ShippedEntry>, String> {
    let entries = match document.get(SHIPPED_KEY) {
        None => return Ok(BTreeMap::new()),
        Some(JValue::Obj(entries)) => entries,
        Some(_) => return Err(format!("{SHIPPED_KEY} 는 객체여야 합니다")),
    };
    let mut out = BTreeMap::new();
    for (relpath, entry) in entries {
        if !is_home_relative(relpath) {
            return Err(format!("{SHIPPED_KEY} 의 경로가 홈 안 상대 경로가 아닙니다: {relpath}"));
        }
        if !matches!(entry, JValue::Obj(_)) {
            return Err(format!("{SHIPPED_KEY}.{relpath} 는 객체여야 합니다"));
        }
        let parsed = match entry_kind(relpath) {
            EntryKind::AdapterConfig => ShippedEntry::AdapterConfig {
                sha256: field(entry, relpath, FIELD_SHA256)?,
                template: field(entry, relpath, FIELD_TEMPLATE)?,
                template_sha256: field(entry, relpath, FIELD_TEMPLATE_SHA256)?,
                version: field(entry, relpath, FIELD_VERSION)?,
            },
            EntryKind::EntryDocument => ShippedEntry::EntryDocument {
                template: field(entry, relpath, FIELD_TEMPLATE)?,
                template_sha256: field(entry, relpath, FIELD_TEMPLATE_SHA256)?,
                version: field(entry, relpath, FIELD_VERSION)?,
            },
            EntryKind::EngineOwned => ShippedEntry::EngineOwned { sha256: field(entry, relpath, FIELD_SHA256)? },
        };
        out.insert(relpath.clone(), parsed);
    }
    Ok(out)
}

/// 기록에 적용할 고칠 내용 — 하네스 바꾸기(주어졌을 때), 항목 통째 바꾸기, 항목 지우기.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiptPatch {
    pub harnesses: Option<Vec<&'static str>>,
    pub set: Vec<(String, ShippedEntry)>,
    pub remove: Vec<String>,
}

/// 기록이 없을 때 시작하는 문서.
pub fn new_receipt_document() -> JValue {
    JValue::Obj(vec![
        (HARNESSES_KEY.to_string(), JValue::Arr(Vec::new())),
        (SCHEMA_KEY.to_string(), JValue::Int(i128::from(RECEIPT_SCHEMA_WRITTEN))),
        (SHIPPED_KEY.to_string(), JValue::Obj(Vec::new())),
    ])
}

fn set_key(pairs: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    match pairs.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

/// 고칠 내용을 적용한다 — `schema` = 3, 다른 칸과 손대지 않은 항목은 그대로. 문서가 객체가 아니거나 `shipped` 가 객체가 아니면 그 사유.
pub fn apply_receipt_patch(document: &mut JValue, patch: &ReceiptPatch) -> Result<(), String> {
    let JValue::Obj(pairs) = document else { return Err("기록 최상위는 객체여야 합니다".to_string()) };
    set_key(pairs, SCHEMA_KEY, JValue::Int(i128::from(RECEIPT_SCHEMA_WRITTEN)));
    if let Some(harnesses) = &patch.harnesses {
        set_key(pairs, HARNESSES_KEY, JValue::Arr(harnesses.iter().map(|name| JValue::Str(name.to_string())).collect()));
    }
    if !pairs.iter().any(|(name, _)| name == SHIPPED_KEY) {
        pairs.push((SHIPPED_KEY.to_string(), JValue::Obj(Vec::new())));
    }
    let Some((_, JValue::Obj(entries))) = pairs.iter_mut().find(|(name, _)| name == SHIPPED_KEY) else {
        return Err(format!("{SHIPPED_KEY} 는 객체여야 합니다"));
    };
    for (relpath, entry) in &patch.set {
        set_key(entries, relpath, entry.to_json());
    }
    entries.retain(|(relpath, _)| !patch.remove.contains(relpath));
    Ok(())
}

fn sorted(value: &JValue) -> JValue {
    match value {
        JValue::Obj(pairs) => {
            let mut pairs: Vec<(String, JValue)> = pairs.iter().map(|(key, item)| (key.clone(), sorted(item))).collect();
            pairs.sort_by(|left, right| left.0.cmp(&right.0));
            JValue::Obj(pairs)
        }
        JValue::Arr(items) => JValue::Arr(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// 기록 바이트 — 키 정렬, 들여쓰기 2, 끝 `\n`. 같은 문서면 같은 바이트다.
pub fn render_install_receipt(document: &JValue) -> String {
    let mut text = dumps(&sorted(document), JsonLayout::Indent2);
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    fn config_entry() -> ShippedEntry {
        ShippedEntry::AdapterConfig { sha256: "d".into(), template: "templates/codex/.codex/hooks.json".into(), template_sha256: "t".into(), version: "v".into() }
    }

    /// 6.2절 검사 줄마다 거절 하나, 세 종류, schema 값·남는 칸을 보지 않음, 고칠 내용이 다른 칸과 손대지 않은 항목을 지킴, 그리기 바이트.
    #[test]
    fn parse_patch_and_render() {
        let parse = |text: &str| parse_shipped(&loads(text).unwrap());
        assert_eq!(parse(r#"{"schema": 99}"#), Ok(BTreeMap::new()));
        assert_eq!(parse(r#"{"shipped": []}"#), Err("shipped 는 객체여야 합니다".into()));
        for bad in ["", "/x", "a\\\\b", "a//b", "./a", "a/../b", "C:x"] {
            let text = format!(r#"{{"shipped": {{"{bad}": {{"sha256": "x"}}}}}}"#);
            assert_eq!(parse(&text), Err(format!("shipped 의 경로가 홈 안 상대 경로가 아닙니다: {}", bad.replace("\\\\", "\\"))), "{bad}");
        }
        assert_eq!(parse(r#"{"shipped": {"x": 1}}"#), Err("shipped.x 는 객체여야 합니다".into()));
        assert_eq!(parse(r#"{"shipped": {"AGENTS.md": {"template": 1}}}"#), Err("shipped.AGENTS.md.template 은 글이어야 합니다".into()));
        assert_eq!(parse(r#"{"shipped": {".codex/hooks.json": {"template": "a", "template_sha256": "b", "version": "c"}}}"#),
            Err("shipped..codex/hooks.json.sha256 은 글이어야 합니다".into()));
        let parsed = parse(
            r#"{"shipped": {"AGENTS.md": {"template": "a", "template_sha256": "b", "version": "c", "extra": 1},
                "x/y.md": {"sha256": "e"}, ".codex/hooks.json": {"sha256": "d", "template": "templates/codex/.codex/hooks.json", "template_sha256": "t", "version": "v"}}}"#,
        )
        .unwrap();
        assert_eq!(parsed["AGENTS.md"], ShippedEntry::EntryDocument { template: "a".into(), template_sha256: "b".into(), version: "c".into() });
        assert_eq!(parsed["x/y.md"], ShippedEntry::EngineOwned { sha256: "e".into() });
        assert_eq!(parsed[".codex/hooks.json"], config_entry());
        assert_eq!(entry_kind(".claude/settings.json"), EntryKind::AdapterConfig);
        assert_eq!(entry_kind("CLAUDE.md"), EntryKind::EntryDocument);

        let mut document = loads(r#"{"schema": 2, "engine": {"v": 1}, "harnesses": ["codex"], "shipped": {"keep": {"sha256": "k"}, "gone": {"sha256": "g"}}}"#).unwrap();
        let patch = ReceiptPatch { harnesses: None, set: vec![(".codex/hooks.json".into(), config_entry())], remove: vec!["gone".into()] };
        apply_receipt_patch(&mut document, &patch).unwrap();
        let rendered = render_install_receipt(&document);
        assert_eq!(
            rendered,
            "{\n  \"engine\": {\n    \"v\": 1\n  },\n  \"harnesses\": [\n    \"codex\"\n  ],\n  \"schema\": 3,\n  \"shipped\": {\n    \".codex/hooks.json\": {\n      \"sha256\": \"d\",\n      \"template\": \"templates/codex/.codex/hooks.json\",\n      \"template_sha256\": \"t\",\n      \"version\": \"v\"\n    },\n    \"keep\": {\n      \"sha256\": \"k\"\n    }\n  }\n}\n"
        );
        apply_receipt_patch(&mut document, &patch).unwrap();
        assert_eq!(render_install_receipt(&document), rendered);
        let mut fresh = new_receipt_document();
        apply_receipt_patch(&mut fresh, &ReceiptPatch { harnesses: Some(vec!["claude", "codex"]), ..ReceiptPatch::default() }).unwrap();
        assert_eq!(render_install_receipt(&fresh), "{\n  \"harnesses\": [\n    \"claude\",\n    \"codex\"\n  ],\n  \"schema\": 3,\n  \"shipped\": {}\n}\n");
        let mut broken = loads(r#"{"shipped": 1}"#).unwrap();
        assert_eq!(apply_receipt_patch(&mut broken, &ReceiptPatch::default()), Err("shipped 는 객체여야 합니다".into()));
    }
}

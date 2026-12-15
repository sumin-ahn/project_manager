//! 파이썬 대조: `tools/twoway/gen_toml_cases.py` 가 적은 `tomllib.loads` 결과(키 정렬 JSON, 날짜는 `str()`)와 오류 글이 Rust
//! `pytomllib::loads` 와 같은가. 읽히는 입력은 `adapter_documents::parse_adapter_config`(`.codex/config.toml`) 로도 같은 값이다.

use pm_core::adapter_documents::parse_adapter_config;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use pm_pycompat::pytomllib::loads;

const FIXTURE: &str = include_str!("fixtures/toml_cases.txt");
/// 대조하는 묶음(생성기의 `GROUPS`).
const GROUPS: [&str; 7] = ["values", "strings", "tables", "arrays", "datetimes", "shipped", "reject"];

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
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

#[test]
fn toml_matches_tomllib() {
    let mut seen = [0usize; GROUPS.len()];
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "{}행 칸 수", index + 1);
        let group = GROUPS.iter().position(|name| *name == parts[0]).unwrap_or_else(|| panic!("{}행 모르는 묶음", index + 1));
        seen[group] += 1;
        let text = unhex(parts[1]);
        let context = format!("{}행 {text:?}", index + 1);
        match parts[2].split_once(':').unwrap() {
            ("ok", expected) => {
                let value = loads(&text).unwrap_or_else(|error| panic!("{context}: {error}"));
                assert_eq!(dumps(&sorted(&value), JsonLayout::OneLine), unhex(expected), "{context}");
                let document = parse_adapter_config(".codex/config.toml", text.as_bytes()).unwrap();
                assert_eq!(dumps(&sorted(&document), JsonLayout::OneLine), dumps(&sorted(&value), JsonLayout::OneLine), "{context}");
            }
            ("error", expected) => {
                assert_eq!(loads(&text).map(|_| ()).unwrap_err().to_string(), unhex(expected), "{context}");
                // 설정 읽기는 범용 줄바꿈 뒤에 푼다(Python `read_text`) — 홀로 선 `\r` 은 줄바꿈이 되어 읽힌다.
                assert_eq!(parse_adapter_config(".codex/config.toml", text.as_bytes()).is_err(), !text.contains('\r'), "{context}");
            }
            (other, _) => panic!("{context}: 모르는 결과 {other}"),
        }
    }
    for (name, count) in GROUPS.iter().zip(seen) {
        assert!(count > 0, "묶음 {name} 이 자료에 없다");
    }
}

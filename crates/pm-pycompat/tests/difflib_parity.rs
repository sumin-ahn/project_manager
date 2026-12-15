//! 파이썬 대조: `tools/twoway/gen_difflib_cases.py` 가 적은 `difflib` 결과와 Rust `pydifflib` 의 opcodes(autojunk 켬·끔), 묶은 opcodes,
//! `unified_diff` 바이트가 같은가. 두 글은 `py_splitlines(keepends)` 로 줄을 나눈다(Python `splitlines(keepends=True)`).

use pm_pycompat::pydifflib::{unified_diff, Opcode, SequenceMatcher};
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::{loads, JValue};

const FIXTURE: &str = include_str!("fixtures/difflib_cases.txt");
/// 대조하는 묶음(생성기의 `GROUPS`).
const GROUPS: [&str; 7] = ["same", "empty", "no_eol", "popular", "unicode", "formfeed", "random"];
const CONTEXT: usize = 3;

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn code_json(code: &Opcode) -> JValue {
    let int = |value: usize| JValue::Int(value as i128);
    JValue::Arr(vec![JValue::Str(code.tag.name().into()), int(code.i1), int(code.i2), int(code.j1), int(code.j2)])
}

fn codes_json(codes: &[Opcode]) -> JValue {
    JValue::Arr(codes.iter().map(code_json).collect())
}

#[test]
fn difflib_matches_python() {
    let mut seen = [0usize; GROUPS.len()];
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 7, "{}행 칸 수", index + 1);
        let group = GROUPS.iter().position(|name| *name == parts[0]).unwrap_or_else(|| panic!("{}행 모르는 묶음 {}", index + 1, parts[0]));
        seen[group] += 1;
        let (text_a, text_b) = (unhex(parts[1]), unhex(parts[2]));
        let (a, b) = (py_splitlines(&text_a, true), py_splitlines(&text_b, true));
        let context = format!("{}행 {:?} → {:?}", index + 1, text_a, text_b);
        let on = SequenceMatcher::new(&a, &b, true);
        assert_eq!(codes_json(&on.get_opcodes()), loads(&unhex(parts[3])).unwrap(), "{context} autojunk 켬");
        let off = SequenceMatcher::new(&a, &b, false);
        assert_eq!(codes_json(&off.get_opcodes()), loads(&unhex(parts[4])).unwrap(), "{context} autojunk 끔");
        let grouped = JValue::Arr(on.get_grouped_opcodes(CONTEXT).iter().map(|group| codes_json(group)).collect());
        assert_eq!(grouped, loads(&unhex(parts[5])).unwrap(), "{context} 묶음");
        assert_eq!(unified_diff(&a, &b, "a", "b@latest"), unhex(parts[6]), "{context} unified");
    }
    for (name, count) in GROUPS.iter().zip(seen) {
        assert!(count > 0, "묶음 {name} 이 자료에 없다");
    }
}

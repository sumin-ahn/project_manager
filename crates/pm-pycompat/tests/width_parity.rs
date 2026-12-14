//! console 폭과 local_conf 폭을 Python 3.12 `console._display_width`·`local_conf._display_width` 와 모든 코드 포인트에서 맞댄다(비교
//! 자료는 `tools/twoway/gen_width_table.py`).
//!
//! 자료 줄은 `묶음<TAB>시작 hex<TAB>끝 hex<TAB>값` 이다. 묶음마다 구간들이 U+0000~U+10FFFF(대리 코드 제외)를 빈틈과 겹침 없이
//! 덮는지 보고, 모든 코드 포인트에서 그 묶음의 폭 함수가 값과 같은지 본다. 모르는 묶음, 빠진 묶음, 0줄이면 실패다.

use pm_pycompat::width::{char_width, local_conf_width};

const CASES: &str = include_str!("fixtures/width_cases.txt");
const SURROGATE_START: u32 = 0xD800;
const SURROGATE_END: u32 = 0xDFFF;
const LAST_CODE_POINT: u32 = 0x10FFFF;
/// 묶음 이름과 폭 함수(자료 순서).
const GROUPS: [(&str, fn(char) -> usize); 2] = [("console", char_width), ("local_conf", local_conf_width)];

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap_or_else(|e| panic!("{text:?}: {e}"))
}

#[test]
fn console_width_matches_python_on_every_code_point() {
    for (group, width) in GROUPS {
        let mut next = 0u32;
        let mut lines = 0usize;
        let mut checked = 0usize;
        for line in CASES.lines() {
            let cells: Vec<&str> = line.split('\t').collect();
            assert_eq!(cells.len(), 4, "{line:?}");
            assert!(GROUPS.iter().any(|(name, _)| *name == cells[0]), "모르는 묶음: {line:?}");
            if cells[0] != group {
                continue;
            }
            let (start, end, want) = (hex(cells[1]), hex(cells[2]), cells[3].parse::<usize>().unwrap());
            if next == SURROGATE_START {
                next = SURROGATE_END + 1;
            }
            assert_eq!(start, next, "빈틈이나 겹침: {line:?}");
            assert!(start <= end, "{line:?}");
            for code in start..=end {
                let c = char::from_u32(code).unwrap_or_else(|| panic!("U+{code:04X} 는 글자가 아니다"));
                assert_eq!(width(c), want, "{group} U+{code:04X}");
                checked += 1;
            }
            next = end + 1;
            lines += 1;
        }
        assert!(lines > 0, "{group} 비교 자료가 비었다");
        assert_eq!(next, LAST_CODE_POINT + 1, "{group} 끝까지 덮지 않았다");
        assert_eq!(checked, 1_112_064, "{group}");
    }
}

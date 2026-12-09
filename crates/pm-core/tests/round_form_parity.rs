//! 파이썬 대조: `tools/twoway/gen_round_form_cases.py` 가 렌더한 빈 양식과 그 변형에 대해 무편집 판정이 같은가.

use pm_core::round_form::text_is_pending;

fn unhex(s: &str) -> String {
    String::from_utf8((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()).unwrap()
}

#[test]
fn pending_judgment_matches_python_on_rendered_forms() {
    let mut failures = Vec::new();
    let mut pending = 0;
    let lines: Vec<&str> = include_str!("fixtures/round_form_cases.hex").lines().collect();
    for line in &lines {
        let parts: Vec<&str> = line.split('\t').collect();
        let (role, text, want) = (parts[0], unhex(parts[1]), parts[2] == "1");
        pending += want as usize;
        if text_is_pending(role, &text) != Ok(want) {
            failures.push(format!("role={role} want={want}\n{text}"));
        }
    }
    assert!(pending > 0 && lines.len() > 100);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n----\n"));
}

//! 앱 나머지의 판정 — 등록·해제 뒤의 조회 대상과 고른 프로젝트(`App.tsx`), 새 프로젝트 대화의 폴더명과 prefix 확인 여부
//! (`NewProjectDialog.tsx`), 사람이 친 글의 앞뒤 공백 빼기(화면 칸들과 경로 입력 창의 `trim`).

use crate::api::Project;

/// 사람이 친 글의 앞뒤 공백을 뺀다 — JS `String.prototype.trim` 과 같은 글자 집합이다(U+FEFF 를 빼고 U+0085 는 남긴다.
/// Rust `str::trim` 은 거꾸로다).
pub fn trim_input(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// JS 의 공백(WhiteSpace)과 줄 끝(LineTerminator) 글자.
fn is_js_space(character: char) -> bool {
    matches!(character,
             '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
             | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// 폴더명 — 이름 칸의 기본값이다(`\` 도 나눈다). 빈 조각을 빼고 마지막 조각, 없으면 빈 글.
pub fn folder_name(path: &str) -> String {
    path.split(['/', '\\']).filter(|part| !part.is_empty()).last().unwrap_or("").to_string()
}

/// [적용] 이 prefix 확인 대화를 여는가 — 앞뒤 공백을 뺀 prefix 가 비지 않았을 때다.
pub fn asks_prefix(prefix: &str) -> bool {
    !trim_input(prefix).is_empty()
}

/// 등록 뒤 새로 읽을 행 — 등록부가 돌려준 목록에서 앞 목록에 없던 경로(등록부 표기 그대로).
pub fn new_rows(before: &[Project], after: &[Project]) -> Vec<String> {
    after.iter().filter(|project| !before.iter().any(|known| known.path == project.path))
        .map(|project| project.path.clone()).collect()
}

/// 해제 뒤 고른 프로젝트 — 해제한 것이 고른 것이었으면 남은 목록의 첫 행(없으면 None), 아니면 그대로.
pub fn selected_after_remove(current: Option<&str>, removed: &str, remaining: &[Project]) -> Option<String> {
    match current {
        Some(path) if path == removed => remaining.first().map(|project| project.path.clone()),
        other => other.map(str::to_string),
    }
}

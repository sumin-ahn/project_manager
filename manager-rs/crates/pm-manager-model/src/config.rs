//! 구성 탭의 글 줄 (`ConfigTab.tsx`) — 슬롯 행의 브랜치 줄, 슬롯 검증 칸, 슬롯 없는 보존 브랜치의 사유·합쳐지지 않은 커밋 줄.
//! 값은 `status --json` 그대로이고 다시 계산하지 않는다.

use crate::api::{PreservedBranchRow, SlotRow, VerifyEffective, VerifySource};
use crate::slot_lines::short;

/// 구성 탭 슬롯 행 셋째 칸의 첫 줄 — 브랜치(없으면 "브랜치 없음") 뒤에 HEAD 가 있으면 ` @<앞 8자>`.
pub fn slot_branch_line(row: &SlotRow) -> String {
    let mut line = row.branch.clone().unwrap_or_else(|| "브랜치 없음".to_string());
    if let Some(head) = row.head.as_deref().filter(|head| !head.is_empty()) {
        line.push_str(&format!(" @{}", short(head)));
    }
    line
}

/// 슬롯 검증 칸의 글 — 적용 값이 없으면 None(화면은 "정하지 않음" 표시를 그린다), 있으면 값 뒤에 출처.
pub fn slot_verify_text(effective: &VerifyEffective) -> Option<String> {
    let value = effective.value.as_ref()?;
    Some(match effective.source {
        None => value.clone(),
        Some(VerifySource::Slot) => format!("{value} (슬롯 값)"),
        Some(VerifySource::Repo) => format!("{value} (저장소 값 물려받음)"),
    })
}

/// 삭제 판정 사유 코드(엔진 `BRANCH_REASON_*`)의 사람 말 — 표에 없는 코드는 코드 그대로 보인다.
pub fn preserved_reason_label(reason: &str) -> String {
    match reason {
        "protected" => "보호 브랜치",
        "default-branch" => "공용 저장소 기본 브랜치",
        "children" => "자식 브랜치 있음",
        "no-parent" => "부모 기록 없음",
        "parent-gone" => "부모 브랜치 없음",
        "unmerged" => "합쳐지지 않은 커밋 있음",
        "tip-moved" => "판정 뒤 끝 커밋이 바뀜",
        "delete-refused" => "git 이 삭제를 거부함",
        other => other,
    }
    .to_string()
}

/// 합쳐지지 않은 커밋 수 — 엔진이 셀 수 없었으면(부모 기록 없음·부모 브랜치 없음) 그 까닭이다.
pub fn unmerged_text(row: &PreservedBranchRow) -> String {
    match (row.unmerged, &row.parent) {
        (Some(count), _) => format!("합쳐지지 않은 커밋 {count}개"),
        (None, None) => "부모 기록 없음 · 판정 불가".to_string(),
        (None, Some(parent)) => format!("부모 {parent} 없음 · 판정 불가"),
    }
}

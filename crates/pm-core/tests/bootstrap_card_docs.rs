//! 부트스트랩 카드가 가리키는 출하 문서 절(Python `test_pm_ops_skill_discipline.py::test_card_pointer_targets_live_pm_role_section` 옮김).
//! 카드의 `pm_role §스킬 우선 운영 규율` 이 가리키는 `## 스킬 우선 운영 규율` 머리가 제품 방법론과 출하 템플릿 셋의 pm_role.md 에 있다.

use pm_core::bootstrap_card::{command_card_markdown, CARD_POINTER};
use std::path::Path;

const ROLE_FILES: [&str; 4] = [
    ".project_manager/wiki/pm_role.md",
    "templates/claude_code/.project_manager/wiki/pm_role.md",
    "templates/codex/.project_manager/wiki/pm_role.md",
    "templates/opencode/.project_manager/wiki/pm_role.md",
];

#[test]
fn card_pointer_targets_live_pm_role_section() {
    assert!(command_card_markdown("t1", "/", false).contains(CARD_POINTER), "카드에 규율 포인터가 없다");
    let section = CARD_POINTER.strip_prefix("pm_role §").expect("카드 포인터 꼴");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for rel in ROLE_FILES {
        let text = std::fs::read_to_string(root.join(rel)).unwrap_or_else(|error| panic!("{rel}: {error}"));
        assert!(text.lines().any(|line| line.starts_with(&format!("## {section}"))), "{rel} 에 `## {section}` 절이 없다");
    }
}

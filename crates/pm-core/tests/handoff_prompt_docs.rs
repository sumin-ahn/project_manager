//! 출하 플레이북 네 벌(저장소 `wiki/pm_playbook.md` 와 템플릿 셋)의 인계 프롬프트 절이 트리거 넣기를 견디는가 (Python
//! `tests/test_pm_handoff.py::test_shipped_playbook_real_files_keep_trigger_injection` 바꿔 옮김, 설계 18.2절).
//!
//! 파일마다 템플릿을 꺼내 `/pm-bootstrap` 맨 트리거 줄이 있고, task 를 넣으면 `/pm-bootstrap --task mytask` 가 되는지 본다. 파일은
//! 읽기만 하고 범용 개행으로 읽는다(Python `read_text`).

use pm_core::handoff_prompt::{extract_handoff_prompt_template, inject_task_into_template};
use std::path::Path;

/// 출하 플레이북 자리(저장소 뿌리 기준)와 그 템플릿의 트리거 표기 접두.
const SHIPPED_PLAYBOOKS: [(&str, &str); 4] = [
    (".project_manager/wiki/pm_playbook.md", "/"),
    ("templates/claude_code/.project_manager/wiki/pm_playbook.md", "/"),
    ("templates/codex/.project_manager/wiki/pm_playbook.md", "/"),
    ("templates/opencode/.project_manager/wiki/pm_playbook.md", "/"),
];

#[test]
fn shipped_playbook_real_files_keep_trigger_injection() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (relative, prefix) in SHIPPED_PLAYBOOKS {
        let raw = std::fs::read_to_string(root.join(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"));
        let text = raw.replace("\r\n", "\n");
        let template = extract_handoff_prompt_template(&text).unwrap_or_else(|| panic!("{relative}: 템플릿 절 없음"));
        assert!(template.contains(&format!("{prefix}pm-bootstrap\n")), "{relative}: {template:?}");
        let injected = inject_task_into_template(template, "mytask");
        assert!(injected.contains(&format!("{prefix}pm-bootstrap --task mytask")), "{relative}: {injected:?}");
    }
}

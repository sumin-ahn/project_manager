//! 기록 경계 보충 항목 (Python `domain/ctx_recovery.py` 의 `build_checkpoint_entry`).
//!
//! 수동 checkpoint 항목의 빈 양식만 둔다. 압축 경계(`compaction`)와 그 안내 상수는 훅이 부르는 기록 쪽이라 7단계가 더한다.
//! 머리 꼴은 핸드오프 수집(`handoff_text::collect_session_entries`)이 읽는 꼴과 같아야 한다.

/// log 머리의 task 태그 앞머리(`(task:<이름>)`). 핸드오프 수집과 같은 값이다.
pub use crate::handoff_text::TASK_TAG_PREFIX;

/// checkpoint 를 남긴 계기. 7단계가 압축 경계를 더한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointTrigger {
    Manual,
}

impl CheckpointTrigger {
    /// 머리 끝의 계기 글(`--trigger` 값과 같다).
    pub fn as_str(self) -> &'static str {
        match self {
            CheckpointTrigger::Manual => "manual",
        }
    }
}

/// `build_checkpoint_entry(task, trigger, date)` — `## [<날짜>] checkpoint | (task:<task>) — <계기>` 머리와 뼈대 두 줄. 앞 빈 줄은
/// 부르는 쪽이 붙인다.
pub fn build_checkpoint_entry(task: &str, trigger: CheckpointTrigger, date: &str) -> String {
    format!(
        "## [{date}] checkpoint | ({TASK_TAG_PREFIX}{task}) — {}\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n",
        trigger.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_build_checkpoint_entry_explicit_date_is_deterministic`.
    #[test]
    fn build_checkpoint_entry_explicit_date_is_deterministic() {
        let entry = build_checkpoint_entry("t1", CheckpointTrigger::Manual, "2026-08-05");
        assert_eq!(entry, build_checkpoint_entry("t1", CheckpointTrigger::Manual, "2026-08-05"));
        assert!(entry.starts_with("## [2026-08-05] checkpoint | (task:t1) — manual\n"), "{entry}");
    }

    /// `test_checkpoint_task_header_remains_byte_compatible` — 머리와 뼈대 두 줄의 바이트(측정 L24 의 덧붙임에서 앞 개행을 뺀 값).
    #[test]
    fn checkpoint_task_header_remains_byte_compatible() {
        assert_eq!(
            build_checkpoint_entry("main", CheckpointTrigger::Manual, "2026-12-11"),
            "## [2026-12-11] checkpoint | (task:main) — manual\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n"
        );
    }
}

//! 이름 바꾸기 창: 창의 칸으로 만드는 명령. 실행은 언제나 미리보기에서 엔진이 준 낱말(`argv`)이다.

use crate::app::trim_input;

/// 창이 바꾸는 것.
#[derive(Clone, Debug, PartialEq)]
pub enum RenameTarget {
    Task { name: String },
    /// 모듈을 맡은 세션이면 모듈 문서와 설정의 이름도 함께 바뀐다. `task` 가 빈 글이면 프로젝트의 세션이다.
    Session { task: String, name: String },
    /// 티켓의 번호나 프리픽스. `prefix` 는 그 task 의 프리픽스다.
    Tickets { prefix: Option<String> },
}

/// 창의 칸으로 만든 명령. 앞뒤 공백을 뺀 칸이 비어 있으면 None 이다. `by_prefix` 는 티켓에서만 본다.
pub fn rename_argv(target: &RenameTarget, by_prefix: bool, old: &str, new: &str) -> Option<Vec<String>> {
    let (old, new) = (trim_input(old), trim_input(new));
    if old.is_empty() || new.is_empty() {
        return None;
    }
    let pair = format!("{old}={new}");
    let words = match target {
        RenameTarget::Task { .. } => vec!["config", "task", "rename", old, new],
        RenameTarget::Session { task, .. } if task.is_empty() => vec!["session", "rename", old, new],
        RenameTarget::Session { task, .. } => vec!["session", "rename", old, new, "--task", task],
        RenameTarget::Tickets { .. } if by_prefix => vec!["board", "prefix", "rename", old, new],
        RenameTarget::Tickets { .. } => vec!["board", "reid", &pair],
    };
    Some(words.into_iter().map(str::to_string).collect())
}

/// 성공 한 줄(`바뀐 이름: T-0012 → T-0112`). 여럿이면 처음 것과 수다.
pub fn renamed_text(changes: &[(String, String)]) -> String {
    let first = changes.first().map(|(old, new)| format!("{old} → {new}")).unwrap_or_default();
    let more = if changes.len() > 1 { format!(" 등 {}개", changes.len()) } else { String::new() };
    format!("바뀐 이름: {first}{more}")
}

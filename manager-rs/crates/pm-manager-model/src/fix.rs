//! 만든 것을 고치는 명령(`board edit`, `board discard`, `board reopen`, `board prefix set`, `undo`)과 이름 바꾸기의 미리보기, 실행할 낱말, 답.

use crate::api::CommandResult;
use serde::Deserialize;

/// 미리보기. `argv` 는 할 수 있는 것만의 명령에서 `pm` 을 뗀 낱말이고, 할 수 있는 것이 없으면 빈다. 바꿀 것이 없으면 `changes` 가 비고 까닭은
/// `lines` 에 있다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Preview {
    /// 고치는 명령은 (번호, 바뀔 것), 이름 바꾸기는 (옛것, 새것).
    pub changes: Vec<(String, String)>,
    /// 사람에게 보일 글.
    pub lines: Vec<String>,
    /// 실행할 `pm` 뒤의 낱말.
    pub argv: Vec<String>,
    /// (번호, 못 하는 까닭).
    #[serde(default)]
    pub blocked: Vec<(String, String)>,
}

impl Preview {
    /// 바뀔 것의 수. 한 티켓에서 여러 칸이 바뀌어도 하나다.
    pub fn changed_count(&self) -> usize {
        self.changes.iter().map(|(id, _)| id).collect::<std::collections::BTreeSet<_>>().len()
    }
}

/// 고치는 명령의 답. 종료 0 과 1 에서 표준 출력이 이것이다.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct FixDone {
    pub changes: Vec<(String, String)>,
    pub lines: Vec<String>,
    /// 되돌리는 명령의 낱말.
    #[serde(deserialize_with = "Option::deserialize")]
    pub undo: Option<Vec<String>>,
    pub blocked: Vec<(String, String)>,
}

/// 답을 JSON 으로 받는 명령. 이름 바꾸기는 글로 답한다.
pub const FIX_COMMANDS: [&[&str]; 5] = [&["board", "edit"], &["board", "discard"], &["board", "reopen"], &["board", "prefix", "set"], &["undo"]];

/// 실행할 낱말. 고치는 명령이면 명령의 낱말 바로 뒤에 `--json` 을 넣는다. 사람이 친 글보다 앞이라 그 글이 무엇이든 듣는다.
pub fn run_words(argv: &[String]) -> Vec<String> {
    let command = FIX_COMMANDS.iter().find(|command| argv.len() >= command.len() && argv.iter().zip(command.iter()).all(|(word, known)| word == known));
    let mut words = argv.to_vec();
    if let Some(command) = command {
        words.insert(command.len(), "--json".to_string());
    }
    words
}

/// 고치는 명령의 답. 그 꼴이 아니면 None 이고, 화면은 출력 그대로를 보인다.
pub fn fix_done(done: &CommandResult) -> Option<FixDone> {
    serde_json::from_str(done.stdout.trim()).ok()
}

//! 슬롯 행 아래의 브랜치 관계·원격 줄 (`SlotRemote.tsx`). 값은 엔진이 센 그대로다.

use crate::api::{SlotRemote, SlotRow};
use crate::entry::Entry;

/// 커밋 이름을 줄여 보이는 글자 수.
const SHORT_COMMIT_CHARS: usize = 8;

/// 커밋 이름 앞 8자 — 슬롯 줄과 보유자 줄이 같이 쓴다.
pub(crate) fn short(commit: &str) -> String {
    commit.chars().take(SHORT_COMMIT_CHARS).collect()
}

/// 슬롯이 상대 브랜치보다 앞/뒤 몇 커밋인지. 상대 브랜치가 있으면 엔진은 두 수를 함께 싣는다.
fn relation(ahead: Option<i64>, behind: Option<i64>) -> String {
    let ahead = ahead.expect("상대 브랜치가 있는 관계에 ahead 수가 없다");
    let behind = behind.expect("상대 브랜치가 있는 관계에 behind 수가 없다");
    match (ahead, behind) {
        (0, 0) => "같음".to_string(),
        (0, behind) => format!("{behind} 커밋 뒤"),
        (ahead, 0) => format!("{ahead} 커밋 앞"),
        (ahead, behind) => format!("갈라짐 (앞 {ahead} · 뒤 {behind})"),
    }
}

/// 부모 브랜치 · 자식 브랜치 · stash. 브랜치 없이 커밋에 멈춘 작업 슬롯은 부모 줄을 내지 않는다.
pub fn lineage_lines(row: &SlotRow) -> Vec<String> {
    let mut lines = Vec::new();
    match &row.parent {
        None => {
            if row.branch.is_some() || row.role == "readonly" {
                lines.push("부모 기록 없음".to_string());
            }
        }
        Some(parent) => {
            // 갈라진 커밋이 기록에 없으면(readonly 슬롯의 옛 기준 기록) 부모 이름만 쓴다.
            let named = match &parent.fork {
                Some(fork) => format!("부모 {}@{}", parent.name, short(fork)),
                None => format!("부모 {}", parent.name),
            };
            lines.push(match parent.r#ref {
                None => format!("{named} · 부모 브랜치 없음"),
                Some(_) => format!("{named} · {}", relation(parent.ahead, parent.behind)),
            });
        }
    }
    if !row.children.is_empty() {
        lines.push(format!("자식 브랜치 {}", row.children.join(", ")));
    }
    if row.stashes > 0 {
        lines.push(format!("stash {}개", row.stashes));
    }
    lines
}

/// 원격 정보 — origin 주소 · 추적 원격 브랜치. 조회가 아직 없거나 실패하면 그 사실 한 줄이다.
pub fn remote_lines(value: Option<&SlotRemote>, entry: Option<&Entry>) -> Vec<String> {
    let Some(value) = value else {
        return vec![match entry.and_then(|last| last.error.as_ref()) {
            Some(error) => format!("원격 확인 실패 — {}", error.message),
            None => "원격 확인 전".to_string(),
        }];
    };
    let tracked = match &value.upstream {
        None => "추적 원격 브랜치 없음".to_string(),
        Some(upstream) => match &upstream.head {
            None => format!("추적 원격 브랜치 {} · 원격에 없음", upstream.name),
            Some(head) => format!("추적 원격 브랜치 {}@{} · {}", upstream.name, short(head),
                                  relation(upstream.ahead, upstream.behind)),
        },
    };
    vec![format!("origin {}", value.url), tracked]
}

//! 설치 규칙 가운데 4단계 몫 (Python `domain/install_rules.py` 의 어댑터 등록부와 폴더 목록).
//!
//! Python 은 등록부 값의 모양을 실행 때 확인한다. Rust 등록부는 형이 정해진 상수라 그 확인이 없다.

/// `ADD_HARNESS_ADAPTER` — (하네스, 어댑터 폴더, 뿌리 문서). 등록 순서 그대로.
pub const ADD_HARNESS_ADAPTER: [(&str, &[&str], &str); 3] = [
    ("claude", &[".claude"], "CLAUDE.md"),
    ("opencode", &[".opencode"], "AGENTS.md"),
    ("codex", &[".codex", ".agents"], "AGENTS.md"),
];

/// `adapter_directories()` — 어댑터 폴더를 등록 순서로, 겹침은 처음 것만.
pub fn adapter_directories() -> Vec<&'static str> {
    let mut directories: Vec<&'static str> = Vec::new();
    for (_, adapter_dirs, _) in ADD_HARNESS_ADAPTER {
        for directory in adapter_dirs {
            if !directories.contains(directory) {
                directories.push(directory);
            }
        }
    }
    directories
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_directories_keep_registry_order_without_duplicates() {
        assert_eq!(adapter_directories(), [".claude", ".opencode", ".codex", ".agents"]);
    }
}

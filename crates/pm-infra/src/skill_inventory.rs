//! 설치된 스킬 카드 이름 (Python `infra/skill_inventory._installed_skill_entry_names`).

use crate::fnmatch::glob_names;
use crate::fs::is_dir;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use std::collections::BTreeSet;

/// 스킬 카드 뿌리 — Claude·OpenCode 는 `.claude/skills`, Codex 는 `.agents/skills`.
const SKILL_ROOTS: [[&str; 2]; 2] = [[".claude", "skills"], [".agents", "skills"]];
const SKILL_CARD: &str = "SKILL.md";
const ANY_NAME: &str = "*";

/// 두 뿌리의 `*/SKILL.md` 가 있는 폴더 이름의 글 정렬(중복 없음). 뿌리가 없으면 그 뿌리는 0개이고, 폴더 읽기 실패는 엔진
/// 오류다(Python `glob` 은 조용히 뺀다).
pub fn installed_skill_entry_names(home: &Home) -> Result<Vec<String>, EngineError> {
    let mut names = BTreeSet::new();
    for [top, sub] in SKILL_ROOTS {
        let root = home.root.join(top).join(sub);
        if !is_dir(&root)? {
            continue;
        }
        for name in glob_names(&root, ANY_NAME)? {
            let folder = root.join(&name);
            if is_dir(&folder)? && !glob_names(&folder, SKILL_CARD)?.is_empty() {
                names.insert(name);
            }
        }
    }
    Ok(names.into_iter().collect())
}

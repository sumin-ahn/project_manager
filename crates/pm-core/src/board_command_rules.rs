//! 보드 명령 분류 (Python `domain/board_command_rules.py`).

pub const MUTATION_SUBCOMMANDS: &[&str] = &[
    "new", "promote", "claim", "complete", "discard", "reopen", "block", "unclaim", "unblock", "section-add", "tier",
    "design", "init", "migrate-identity", "promote-scope", "reid", "refresh", "verified-at-repin", "idea new",
    "idea promote", "idea kill", "prefix rename", "prefix strip", "prefix merge", "prefix delete", "cluster new",
];

pub const READ_SUBCOMMANDS: &[&str] = &["list", "show", "lint", "tier-signals", "idea list", "prefix list", "cluster show"];

pub const SIDECAR_SUBCOMMANDS: &[&str] = &["regression", "live-test", "git-grant", "hook-context", "hook-tool"];

/// `_READ_PM_INPUTS_BY_SUBCOMMAND` — 읽기 명령이 PM 홈 대체로 읽는 입력.
const READ_PM_INPUTS_BY_SUBCOMMAND: &[(&str, &str)] = &[
    ("list", "board·areas·local.conf·lease"),
    ("show", "board"),
    ("lint", "board·areas·wiki(decisions·ideas·specs·domain·current-truth)·hooks·local.conf"),
    ("tier-signals", "board"),
    ("idea list", "ideas"),
    ("prefix list", "board"),
    ("cluster show", "board"),
];

/// `_SUBCOMMAND_GROUP_DESTS`.
const SUBCOMMAND_GROUP_DESTS: &[(&str, &str)] = &[("idea", "idea_cmd"), ("prefix", "prefix_cmd"), ("cluster", "cluster_cmd")];

/// 두 단어 분류 키를 만드는 묶음 명령 (`_board_mutation_subcommand` 의 `{'idea', 'prefix'}`).
const TWO_WORD_MUTATION_GROUPS: &[&str] = &["idea", "prefix"];

pub fn read_pm_inputs(subcommand: &str) -> Option<&'static str> {
    READ_PM_INPUTS_BY_SUBCOMMAND.iter().find(|(name, _)| *name == subcommand).map(|(_, inputs)| *inputs)
}

pub fn subcommand_group_dest(group: &str) -> Option<&'static str> {
    SUBCOMMAND_GROUP_DESTS.iter().find(|(name, _)| *name == group).map(|(_, dest)| *dest)
}

/// `_board_mutation_subcommand(args)` — argv 에서 변경 명령 분류 키, 변경 명령이 아니면 빈 문자열.
pub fn board_mutation_subcommand(args: &[&str]) -> String {
    let Some(first) = args.first() else { return String::new() };
    let command = match args.get(1) {
        Some(second) if TWO_WORD_MUTATION_GROUPS.contains(first) => format!("{first} {second}"),
        _ => first.to_string(),
    };
    if MUTATION_SUBCOMMANDS.contains(&command.as_str()) {
        command
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_key_handles_two_word_groups() {
        assert_eq!(board_mutation_subcommand(&[]), "");
        assert_eq!(board_mutation_subcommand(&["claim", "T-1"]), "claim");
        assert_eq!(board_mutation_subcommand(&["idea", "new", "x"]), "idea new");
        assert_eq!(board_mutation_subcommand(&["prefix", "rename"]), "prefix rename");
        assert_eq!(board_mutation_subcommand(&["idea", "list"]), "");
        assert_eq!(board_mutation_subcommand(&["idea"]), "");
        assert_eq!(board_mutation_subcommand(&["cluster", "new"]), "");
        assert_eq!(board_mutation_subcommand(&["list"]), "");
    }

    #[test]
    fn read_inputs_and_group_dests() {
        assert_eq!(read_pm_inputs("list"), Some("board·areas·local.conf·lease"));
        assert_eq!(read_pm_inputs("show"), Some("board"));
        assert_eq!(read_pm_inputs("claim"), None);
        assert_eq!(subcommand_group_dest("cluster"), Some("cluster_cmd"));
        assert_eq!(subcommand_group_dest("list"), None);
        assert_eq!((MUTATION_SUBCOMMANDS.len(), READ_SUBCOMMANDS.len(), SIDECAR_SUBCOMMANDS.len()), (26, 7, 5));
    }
}

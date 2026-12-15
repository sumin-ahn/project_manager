//! 어댑터 설정 채널 선언과 훅 진입점 선언 (Python `domain/install_rules.py` 의 `ADAPTER_CONFIG_*`·`ADAPTER_SETTINGS_KEYS`,
//! `domain/adapter_specs.py` 의 `_HOOK_COMMAND_ROOT_TOKENS`·`AdapterHookEntrypoint`·`ADAPTER_HOOK_SET[…].entrypoints`).
//!
//! 훅 세트의 다른 칸(`live_files`, `flag_support`, `coupled_groups`)과 판정은 7단계가 같은 파일을 넓힌다.

/// 무편집이면 백업 뒤 자동 갱신하는 설정.
pub const ADAPTER_CONFIG_MANAGED: &str = "managed";
/// 갱신하지 않고 차이만 알리는 설정(채택자 노브가 있는 파일).
pub const ADAPTER_CONFIG_REPORT: &str = "report";
/// 채널 없음(루트 진입 문서).
pub const ADAPTER_CONFIG_NO_CHANNEL: &str = "none";

/// `ADAPTER_CONFIG_CHANNEL` — 하네스 → (경로, 채널). Python 표 차례.
pub const ADAPTER_CONFIG_CHANNEL: [(&str, &[(&str, &str)]); 3] = [
    ("claude", &[("CLAUDE.md", ADAPTER_CONFIG_NO_CHANNEL), (".claude/settings.json", ADAPTER_CONFIG_REPORT)]),
    ("opencode", &[("AGENTS.md", ADAPTER_CONFIG_NO_CHANNEL), (".opencode/opencode.jsonc", ADAPTER_CONFIG_REPORT)]),
    (
        "codex",
        &[("AGENTS.md", ADAPTER_CONFIG_NO_CHANNEL), (".codex/config.toml", ADAPTER_CONFIG_REPORT), (".codex/hooks.json", ADAPTER_CONFIG_MANAGED)],
    ),
];

/// `ADAPTER_CONFIG_REAPPROVAL_NOTE` — managed 갱신 뒤 채택자가 할 일(Python 글 그대로).
pub const ADAPTER_CONFIG_REAPPROVAL_NOTE: [(&str, &str); 1] = [(
    ".codex/hooks.json",
    "codex 세션에서 `/hooks` 로 훅을 다시 승인해야 새 정의가 실행된다. 승인 전까지 바뀐 훅은 실행되지 않는다(대화형 codex 는 시작할 때 \
     묻고, codex exec 와 다른 하네스가 Codex 로 위임한 실행은 묻지 않고 건너뛴다)",
)];

/// `ADAPTER_SETTINGS_KEYS` — 설정 파일 → 기능 표의 점 경로 키(Python 차례).
pub const ADAPTER_SETTINGS_KEYS: [(&str, &[&str]); 3] = [
    (".claude/settings.json", &["autoCompactEnabled", "env", "permissions.allow", "permissions.deny", "statusLine"]),
    (".opencode/opencode.jsonc", &["instructions", "permission.bash", "provider", "tool_output.max_lines", "tool_output.max_bytes"]),
    (
        ".codex/config.toml",
        &["sandbox_mode", "approval_policy", "approvals_reviewer", "features.multi_agent", "features.hooks", "sandbox_workspace_write.network_access"],
    ),
];

/// `_HOOK_COMMAND_ROOT_TOKENS` — 훅 명령에서 스크립트 경로를 뽑을 때 떼는 앞붙임(하네스가 푸는 뿌리 변수).
pub const HOOK_COMMAND_ROOT_TOKENS: [&str; 3] = ["${CLAUDE_PROJECT_DIR}/", "$CLAUDE_PROJECT_DIR/", "./"];

/// codex 진입점의 이벤트(Python 차례).
const CODEX_ENTRYPOINT_EVENTS: [&str; 6] = ["PreToolUse", "UserPromptSubmit", "PostToolUse", "SubagentStart", "PreCompact", "PostCompact"];
const CODEX_PRE_TOOL_MATCHER: &str = "^(Bash|apply_patch|.*spawn_agent)$";
const CODEX_ANY_MATCHER: &str = ".*";
const CODEX_DISPATCHER: &str = ".codex/pm_orch_codex.py";
const CODEX_DISPATCH_FLAG: &str = "--hook-dispatch";
const CLAUDE_SETTINGS: &str = ".claude/settings.json";
const CODEX_HOOKS: &str = ".codex/hooks.json";

/// `AdapterHookEntrypoint` — 이 엔진이 채택자 설정에 있어야 한다고 보는 훅 진입점 하나.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterHookEntrypoint {
    pub event: &'static str,
    /// 없으면 matcher 키 없음(JSON null 도 같다).
    pub matcher: Option<&'static str>,
    pub dispatcher: &'static str,
    pub flag: Option<&'static str>,
}

/// 하네스와 무관한 경로의 채널(어느 하네스 표에서든 처음 나온 값). 표에 없으면 None.
pub fn adapter_config_mode(relpath: &str) -> Option<&'static str> {
    ADAPTER_CONFIG_CHANNEL.iter().flat_map(|(_, rows)| rows.iter()).find(|(path, _)| *path == relpath).map(|(_, mode)| *mode)
}

/// 그 하네스의 채널 표(없으면 빈 표).
pub fn harness_channel(harness: &str) -> &'static [(&'static str, &'static str)] {
    ADAPTER_CONFIG_CHANNEL.iter().find(|(name, _)| *name == harness).map_or(&[], |(_, rows)| *rows)
}

/// 그 경로의 다시 승인 안내.
pub fn reapproval_note(relpath: &str) -> Option<&'static str> {
    ADAPTER_CONFIG_REAPPROVAL_NOTE.iter().find(|(path, _)| *path == relpath).map(|(_, note)| *note)
}

/// 그 설정 파일의 기능 표 키(없으면 빈 목록).
pub fn settings_keys(relpath: &str) -> &'static [&'static str] {
    ADAPTER_SETTINGS_KEYS.iter().find(|(path, _)| *path == relpath).map_or(&[], |(_, keys)| *keys)
}

/// 그 설정 파일이 선언하는 훅 진입점(`ADAPTER_HOOK_SET` 에서 `config_relpath` 가 그 파일인 하네스의 `entrypoints`).
pub fn hook_entrypoints(config_relpath: &str) -> Vec<AdapterHookEntrypoint> {
    match config_relpath {
        CLAUDE_SETTINGS => {
            vec![AdapterHookEntrypoint { event: "PreToolUse", matcher: Some("*"), dispatcher: ".claude/ctx_stop_hook.sh", flag: None }]
        }
        CODEX_HOOKS => CODEX_ENTRYPOINT_EVENTS
            .iter()
            .map(|event| AdapterHookEntrypoint {
                event,
                matcher: Some(if *event == "PreToolUse" { CODEX_PRE_TOOL_MATCHER } else { CODEX_ANY_MATCHER }),
                dispatcher: CODEX_DISPATCHER,
                flag: Some(CODEX_DISPATCH_FLAG),
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_rules::INSTANCE_OWNED_ADAPTER_FILES;
    use std::collections::BTreeSet;

    /// `test_instance_owned_declaration_and_channel_classification_agree`(R6-01 넘김) — 소유 선언과 채널 표의 하네스·경로 집합이 같고,
    /// 모르는 채널이 없고, 다시 승인 안내는 managed 경로에만 붙는다. 진입점 선언 수는 settings.json 1, hooks.json 6, 그 밖 0.
    #[test]
    fn declarations_and_channels_agree() {
        let declared: BTreeSet<&str> = INSTANCE_OWNED_ADAPTER_FILES.iter().map(|(name, _)| *name).collect();
        let channels: BTreeSet<&str> = ADAPTER_CONFIG_CHANNEL.iter().map(|(name, _)| *name).collect();
        assert_eq!(declared, channels);
        for (harness, files) in INSTANCE_OWNED_ADAPTER_FILES {
            let classified: BTreeSet<&str> = harness_channel(harness).iter().map(|(path, _)| *path).collect();
            assert_eq!(files.iter().copied().collect::<BTreeSet<_>>(), classified, "{harness}");
            for (path, mode) in harness_channel(harness) {
                assert!([ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_REPORT, ADAPTER_CONFIG_NO_CHANNEL].contains(mode), "{harness} {path}");
            }
        }
        for (path, _) in ADAPTER_CONFIG_REAPPROVAL_NOTE {
            assert_eq!(adapter_config_mode(path), Some(ADAPTER_CONFIG_MANAGED), "{path}");
        }
        assert_eq!(adapter_config_mode("AGENTS.md"), Some(ADAPTER_CONFIG_NO_CHANNEL));
        assert_eq!(adapter_config_mode(".codex/nope.json"), None);
        assert_eq!(hook_entrypoints(".claude/settings.json").len(), 1);
        assert_eq!(hook_entrypoints(".codex/hooks.json").len(), 6);
        assert_eq!(hook_entrypoints(".codex/config.toml").len(), 0);
        for (path, _) in ADAPTER_SETTINGS_KEYS {
            assert_ne!(adapter_config_mode(path), Some(ADAPTER_CONFIG_NO_CHANNEL), "{path}");
        }
    }
}

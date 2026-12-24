//! 출하 파일 넣기 규칙 (Python `infra/install_source.py` 의 `COPY_EXCLUDE_*`·`_iter_source_files` 걸러내기를 빌드 때 일로,
//! `tests/test_manifest_shipped_paths.py` 의 어댑터 파일 분류를 빌드 확인으로). 파일 IO 가 없다.
//!
//! 빌드 스크립트(`pm-infra/build.rs`)와 실행 때 출하 파일 표(`pm_infra::shipped`)가 같은 규칙을 쓴다. 출하 파일 키는 공개 제품
//! 뿌리 기준 상대 경로(`/` 구분)다. 템플릿 파일 키는 `templates/<판>/<판 기준 경로>` 다.

use crate::install_rules::{ADD_HARNESS_ADAPTER, FREE_FORM_TOKENS, HARNESS_TEMPLATE_DIRS, INSTANCE_OWNED_ADAPTER_FILES};
use crate::manifest_rules::{source_root_rel, ManifestEntry};
use crate::render_rules::{operational_keys, token_names};

/// 판 폴더들이 있는 뿌리 기준 폴더.
pub const TEMPLATES_DIR: &str = "templates";
/// 넣지 않는 이름의 마디(`COPY_EXCLUDE_DIR_NAMES`): 의존 설치물, 낡은 바이트코드, VCS 메타.
pub const COPY_EXCLUDE_DIR_NAMES: [&str; 3] = ["node_modules", "__pycache__", ".git"];
/// 넣지 않는 판 기준 경로(`COPY_EXCLUDE_RELPATHS`): 판 맨 위 설명서.
pub const COPY_EXCLUDE_RELPATHS: [&str; 1] = ["README.md"];
/// 1.x 엔진 사본 자리. 출하 표에 넣지 않고 1.x 에서 온 홈 manifest 의 그 행도 받지 않는다. 다리와 함께 지운다(v2.1.0).
pub const ENGINE_COPY_PREFIX: &str = ".project_manager/tools/";
/// 판 manifest 의 판 기준 자리.
pub const TEMPLATE_MANIFEST_REL: &str = ".project_manager/engine.manifest";
/// 스킬 카드 자리(판 기준 `<뿌리>/<하위>/<이름>/SKILL.md`).
const SKILL_ROOTS: [(&str, &str); 2] = [(".claude", "skills"), (".agents", "skills")];
const SKILL_CARD: &str = "SKILL.md";

/// 경로가 엔진 사본인가(`_is_engine_code`, `\` 를 `/` 로).
pub fn is_engine_copy(rel: &str) -> bool {
    rel.replace('\\', "/").starts_with(ENGINE_COPY_PREFIX)
}

/// 판 기준 경로가 넣는 템플릿 파일인가 — 엔진 사본, 판 맨 위 `README.md`, 이름이 넣지 않는 이름인 마디가 든 경로를 뺀다.
pub fn is_template_file(template_rel: &str) -> bool {
    !is_engine_copy(template_rel)
        && !COPY_EXCLUDE_RELPATHS.contains(&template_rel)
        && !template_rel.split('/').any(|part| COPY_EXCLUDE_DIR_NAMES.contains(&part))
}

/// 등록 하네스의 판 폴더 이름들(`HARNESS_TEMPLATE_DIRS` 차례, 겹침 없음).
pub fn template_dirs() -> Vec<&'static str> {
    let mut dirs: Vec<&'static str> = Vec::new();
    for (_, names) in HARNESS_TEMPLATE_DIRS {
        for name in names {
            if !dirs.contains(name) {
                dirs.push(name);
            }
        }
    }
    dirs
}

/// 판 기준 경로의 출하 파일 키.
pub fn template_key(template_dir: &str, template_rel: &str) -> String {
    format!("{TEMPLATES_DIR}/{template_dir}/{template_rel}")
}

/// 출하 파일 키가 그 판의 템플릿 파일 자리면 판 기준 경로.
pub fn template_rel<'k>(key: &'k str, template_dir: &str) -> Option<&'k str> {
    key.strip_prefix(TEMPLATES_DIR)?.strip_prefix('/')?.strip_prefix(template_dir)?.strip_prefix('/')
}

/// 출하 키 `templates/<판>/{.claude,.agents}/skills/<이름>/SKILL.md` 의 이름(그리기의 스킬 이름표).
pub fn template_skill_name(key: &str) -> Option<&str> {
    let rest = key.strip_prefix(TEMPLATES_DIR)?.strip_prefix('/')?;
    match rest.split('/').collect::<Vec<_>>()[..] {
        [_, top, sub, name, SKILL_CARD] if SKILL_ROOTS.contains(&(top, sub)) => Some(name),
        _ => None,
    }
}

/// 경로가 원본과 같거나 그 아래인가.
pub fn is_under(path: &str, source: &str) -> bool {
    path == source || path.strip_prefix(source).is_some_and(|rest| rest.starts_with('/'))
}

/// 판 manifest 항목 가운데 넣을 원본이 있는 항목의 원본(`@source` 값 또는 항목 경로, `\` 를 `/` 로) — 엔진 사본은 뺀다.
pub fn shipped_sources(manifest: &[ManifestEntry]) -> Vec<(String, bool)> {
    manifest
        .iter()
        .map(|entry| (source_root_rel(entry).replace('\\', "/"), entry.target_owned))
        .filter(|(source, _)| !is_engine_copy(source))
        .collect()
}

/// 판 manifest 가 뿌리(판 폴더 밖)에서 읽는 원본 — 넣을 원본 가운데 `templates/` 밖인 것.
pub fn root_sources(manifest: &[ManifestEntry]) -> Vec<String> {
    shipped_sources(manifest)
        .into_iter()
        .map(|(source, _)| source)
        .filter(|source| !is_under(source, TEMPLATES_DIR))
        .collect()
}

/// 넣는 글에서 알 수 있는 자리 표시 이름 — 운영 토큰과 자유서술 토큰.
pub fn known_placeholder_names() -> Vec<String> {
    operational_keys()
        .into_iter()
        .map(str::to_string)
        .chain(FREE_FORM_TOKENS.iter().map(|token| token.trim_start_matches("{{").trim_end_matches("}}").to_string()))
        .collect()
}

/// 글 안의 모르는 자리 표시 이름(정렬, 겹침 없음).
pub fn unknown_placeholders(text: &str) -> Vec<String> {
    let known = known_placeholder_names();
    token_names(text).into_iter().filter(|name| !known.contains(name)).collect()
}

/// 판 폴더를 쓰는 하네스들(`HARNESS_TEMPLATE_DIRS` 를 거꾸로).
fn template_harnesses(template_dir: &str) -> Vec<&'static str> {
    HARNESS_TEMPLATE_DIRS.iter().filter(|(_, dirs)| dirs.contains(&template_dir)).map(|(harness, _)| *harness).collect()
}

/// 그 판 manifest 가 덮는 판 기준 경로 — 항목 경로와, 원본이 그 판 안인 `@source` 의 판 기준 경로.
fn manifest_covered(template_dir: &str, manifest: &[ManifestEntry]) -> Vec<String> {
    let mut covered = Vec::new();
    for entry in manifest {
        covered.push(entry.path.replace('\\', "/"));
        if let Some(source) = &entry.source_rel {
            let source = source.replace('\\', "/");
            if let Some(rel) = template_rel(&source, template_dir) {
                covered.push(rel.to_string());
            }
        }
    }
    covered
}

/// 판 하네스의 어댑터 자리의 맨 위 폴더와 뿌리 문서 아래 파일 가운데 그 판 manifest 에도 인스턴스 소유 선언에도 없는 판 기준 경로(입력 차례).
pub fn uncovered_adapter_files(template_dir: &str, template_rels: &[&str], manifest: &[ManifestEntry]) -> Vec<String> {
    let covered = manifest_covered(template_dir, manifest);
    let harnesses = template_harnesses(template_dir);
    template_rels
        .iter()
        .filter(|rel| {
            harnesses.iter().any(|harness| {
                let in_namespace = ADD_HARNESS_ADAPTER
                    .iter()
                    .filter(|(name, _, _)| name == harness)
                    .any(|(_, dirs, root_doc)| *rel == root_doc || dirs.iter().any(|dir| is_under(rel, dir.split('/').next().unwrap_or(dir))));
                let owned = INSTANCE_OWNED_ADAPTER_FILES.iter().any(|(name, files)| name == harness && files.contains(rel));
                in_namespace && !owned && !covered.iter().any(|path| is_under(rel, path))
            })
        })
        .map(|rel| rel.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest_rules::parse_manifest_line;

    fn manifest(lines: &[&str]) -> Vec<ManifestEntry> {
        lines.iter().filter_map(|line| parse_manifest_line(line)).collect()
    }

    /// 템플릿 파일 규칙: 엔진 사본, 판 맨 위 README, 빼는 이름 마디를 뺀다(경로 경계를 지킨다).
    #[test]
    fn template_file_rule() {
        for rel in ["CLAUDE.md", "a/README.md", ".claude/x.sh", "node_modulesx/a"] {
            assert!(is_template_file(rel), "{rel}");
        }
        for rel in ["README.md", ".project_manager/tools/board.py", "a/node_modules/b", "__pycache__/x.pyc", ".git/HEAD"] {
            assert!(!is_template_file(rel), "{rel}");
        }
        assert_eq!(template_rel("templates/codex/AGENTS.md", "codex"), Some("AGENTS.md"));
        assert_eq!(template_rel("templates/codexx/AGENTS.md", "codex"), None);
        assert!(is_under("a/b", "a") && !is_under("ab", "a"));
    }

    /// 스킬 이름은 판의 두 스킬 폴더 바로 아래 `SKILL.md` 에서만 나온다.
    #[test]
    fn template_skill_name_reads_only_skill_cards() {
        assert_eq!(template_skill_name("templates/claude_code/.claude/skills/pm-x/SKILL.md"), Some("pm-x"));
        assert_eq!(template_skill_name("templates/codex/.agents/skills/pm-y/SKILL.md"), Some("pm-y"));
        for key in [
            ".claude/skills/pm-x/SKILL.md",
            "templates/claude_code/.claude/skills/SKILL.md",
            "templates/claude_code/.claude/skills/pm-x/references/SKILL.md",
            "templates/claude_code/.claude/skills/pm-x/README.md",
            "templates/opencode/.opencode/skills/pm-x/SKILL.md",
            "templates/opencode/.opencode/command/pm-x.md",
        ] {
            assert_eq!(template_skill_name(key), None, "{key}");
        }
    }

    /// 뿌리 원본은 판 밖 원본만, 엔진 사본은 빼고, 자리 표시는 아는 열넷과 자유서술 셋만 받는다.
    #[test]
    fn root_sources_and_placeholders() {
        let entries = manifest(&[".project_manager/tools/pm_engine", ".claude/skills @render", ".x @source=templates/c/.x", ".gitattributes"]);
        assert_eq!(root_sources(&entries), [".claude/skills", ".gitattributes"]);
        assert_eq!(known_placeholder_names().len(), 17);
        assert_eq!(unknown_placeholders("{{PROJECT_NAME}} {{FOO}} {{PROTECTED_PATHS}} {{A_B}} {{FOO}}"), ["A_B", "FOO"]);
    }

    /// 어댑터 파일 분류(Python `test_reverse_guard_is_sensitive_to_an_unclassified_shipped_file` 와 같은 갈래): 폴더 항목 아래,
    /// 파일 항목, 판 안 `@source`, 인스턴스 소유 선언은 덮이고 경로 경계를 지킨다. 어댑터 폴더 밖은 보지 않는다.
    #[test]
    fn adapter_file_coverage() {
        let entries = manifest(&[".codex/agents @render @source=templates/codex/.codex/agents", ".codex/pm_orch_codex.py", ".agents/skills @source=.claude/skills"]);
        let rels = [".codex/agents/a.toml", ".codex/agentsX/b.toml", ".codex/pm_orch_codex.py", ".codex/config.toml", "AGENTS.md", ".agents/skills/x/SKILL.md", ".agents/other", "docs/x"];
        assert_eq!(uncovered_adapter_files("codex", &rels, &entries), [".codex/agentsX/b.toml", ".agents/other"]);
        // 어댑터 자리가 `.agents` 의 일부인 판도 `.agents` 전체를 본다.
        let entries = manifest(&[".agents/skills @render @source=.claude/skills"]);
        assert_eq!(uncovered_adapter_files("agy", &["AGENTS.md", ".agents/skills/x/SKILL.md", ".agents/hooks.json", ".agents/x.json"], &entries), [".agents/x.json"]);
    }
}

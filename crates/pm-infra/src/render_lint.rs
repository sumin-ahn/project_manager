//! render 산출물의 미해소 토큰 누출 검사 (Python `app/render_lint.py` 의 `lint_render_leak`).
//!
//! 홈 뿌리 `.project_manager/local.conf` 가 파일일 때만 본다(없으면 토큰 꼴 원본 트리). 대상은 뿌리 `engine.manifest` 의
//! `@render` 경로 아래 파일이고, 토큰이 남은 파일은 모두 지적한다. UTF-8 이 아닌 대상은 건너뛰고, OS 실패는 엔진 오류다(Python 은
//! 건너뜀, 다른 동작 11).

use crate::fs::{is_dir, is_file, read_text, FsError};
use crate::manifest_store::read_manifest;
use crate::paths::rel_to_repo;
use crate::py_glob::rglob;
use crate::ticket_lint::LintCtx;
use crate::ticket_store::name_order;
use pm_core::exit::EngineError;
use pm_core::lint_report::LintFinding;
use pm_core::platform::Os;
use pm_core::render_rules::render_tokens;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const PM_DIR_NAME: &str = ".project_manager";
const LOCAL_CONF_NAME: &str = "local.conf";
const MANIFEST_NAME: &str = "engine.manifest";
const KIND_RENDER_LEAK: &str = "render-leak";
const ANY_NAME: &str = "";

/// manifest 의 `@render` 항목 경로(`\` → `/`).
fn render_paths(manifest: &Path) -> Result<BTreeSet<String>, EngineError> {
    Ok(read_manifest(manifest)?
        .into_iter()
        .filter(|entry| entry.render)
        .map(|entry| entry.path.replace('\\', "/"))
        .collect())
}

/// 대상 경로 아래 파일 — 폴더면 모든 파일을 Python `sorted(Path)` 순서(마디 단위)로, 파일이면 그 하나.
fn target_files(target: &Path) -> Result<Vec<PathBuf>, EngineError> {
    if is_dir(target)? {
        let mut files = Vec::new();
        for hit in rglob(target, ANY_NAME, Os::CURRENT)? {
            if is_file(&hit.path)? {
                files.push(hit.path);
            }
        }
        files.sort_by_key(|path| {
            path.strip_prefix(target)
                .unwrap_or(path)
                .components()
                .map(|part| name_order(Os::CURRENT, &part.as_os_str().to_string_lossy()))
                .collect::<Vec<_>>()
        });
        return Ok(files);
    }
    Ok(if is_file(target)? { vec![target.to_path_buf()] } else { Vec::new() })
}

/// `lint_render_leak` — `@render` 산출물에 남은 `{{대문자}}` 토큰.
pub fn lint_render_leak(ctx: &LintCtx) -> Result<Vec<LintFinding>, EngineError> {
    let home = ctx.home;
    let pm_dir = home.root.join(PM_DIR_NAME);
    if !is_file(&pm_dir.join(LOCAL_CONF_NAME))? {
        return Ok(Vec::new());
    }
    let root_manifest = pm_dir.join(MANIFEST_NAME);
    let managed = if is_file(&root_manifest)? { render_paths(&root_manifest)? } else { BTreeSet::new() };
    if managed.is_empty() {
        return Ok(Vec::new());
    }
    let mut findings = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for managed_rel in &managed {
        for path in target_files(&home.root.join(managed_rel))? {
            let rel_posix = rel_to_repo(home, &path).replace('\\', "/");
            if !seen.insert(rel_posix.clone()) {
                continue;
            }
            let text = match read_text(&path) {
                Ok(text) => text,
                Err(FsError::Decode(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            let leaked = render_tokens(&text);
            if leaked.is_empty() {
                continue;
            }
            findings.push(LintFinding::new(
                &rel_posix,
                KIND_RENDER_LEAK,
                format!("render 산출물에 미해소 토큰 잔존: {} (@render 관리 path — overlay/local.conf 채널 누락 또는 미등록 토큰)", leaked.join(", ")),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_pm_render.py` 의 render-leak 시험(`@render` 경로만, 다 그렸으면 지적 없음).
    use super::*;
    use crate::board_git::testhome::captured;
    use crate::env::Env;
    use crate::git::scripted::ScriptedGit;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;

    /// 산출물 트리(local.conf 있음)에 manifest 와 어댑터 하나를 둔 홈의 render-leak 지적.
    fn leak_findings(manifest: &str, adapter: &str) -> Vec<LintFinding> {
        let dir = TempDir::new();
        let pm = dir.path().join(PM_DIR_NAME);
        std::fs::create_dir_all(&pm).unwrap();
        std::fs::write(pm.join(MANIFEST_NAME), manifest).unwrap();
        std::fs::write(pm.join(LOCAL_CONF_NAME), "project.name=acme\n").unwrap();
        let agents = dir.path().join(".claude").join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("developer.md"), adapter).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let env = Env::from_pairs::<&str, &str>([]);
        let (out, _) = captured();
        let git = ScriptedGit::new();
        let ctx = LintCtx::new(&home, &env, &out, &git);
        lint_render_leak(&ctx).unwrap()
    }

    /// `@render` 경로가 없으면 토큰이 남은 어댑터도 보지 않는다(Python `test_render_leak_silent_when_no_render_path`).
    #[test]
    fn render_leak_silent_when_no_render_path() {
        assert_eq!(leak_findings(".project_manager/tools/board.py\n.claude/agents\n", "- {{PROTECTED_PATHS}}\n"), Vec::new());
    }

    /// `@render` 경로 산출물에 `{{토큰}}` 이 남으면 그 파일의 render-leak 지적 하나(Python `test_render_leak_flags_token_in_render_managed_path`).
    #[test]
    fn render_leak_flags_token_in_render_managed_path() {
        let findings = leak_findings(".claude/agents @render\n", "- {{PROTECTED_PATHS}}\nbody\n");
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].kind, KIND_RENDER_LEAK);
        assert!(findings[0].detail.contains("{{PROTECTED_PATHS}}"), "{findings:?}");
        assert!(findings[0].label.ends_with("developer.md"), "{findings:?}");
    }

    /// 다 그린 `@render` 산출물은 지적이 없다(Python `test_render_leak_clean_when_render_path_fully_rendered`).
    #[test]
    fn render_leak_clean_when_render_path_fully_rendered() {
        assert_eq!(leak_findings(".claude/agents @render\n", "- core/**\nbody\n"), Vec::new());
    }
}

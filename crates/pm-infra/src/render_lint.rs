//! render 산출물의 미해소 토큰 누출 검사 (Python `app/render_lint.py` 의 `lint_render_leak` 와 출하 템플릿 대조).
//!
//! 홈 뿌리 `.project_manager/local.conf` 가 파일일 때만 본다(없으면 토큰 꼴 원본 트리). 대상은 뿌리 `engine.manifest` 의
//! `@render` 경로 아래 파일이다. 토큰이 남은 파일은 출하 템플릿의 같은 상대 경로 사본과 대조해 바이트가 같으면(템플릿 표기로
//! 렌더한 값 기준) 면제한다. UTF-8 이 아닌 대상은 건너뛰고, 사본이 파일이 아니거나 렌더 오류면 어긋남이며, OS 실패는 엔진
//! 오류다(Python 은 건너뜀·`absent`·어긋남, 다른 동작 11).

use crate::fs::{is_dir, is_file, read_bytes, read_text, FsError};
use crate::manifest_store::read_manifest;
use crate::paths::{rel_to_repo, resolve_lenient};
use crate::py_glob::rglob;
use crate::shipping_targets::{discover_target_names, resolve_target_root};
use crate::skill_inventory::installed_skill_entry_names;
use crate::ticket_lint::{cached, LintCtx};
use crate::ticket_store::name_order;
use pm_core::exit::EngineError;
use pm_core::lint_report::LintFinding;
use pm_core::platform::Os;
use pm_core::render_rules::{render_skill_entry_notation, render_tokens};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const PM_DIR_NAME: &str = ".project_manager";
const LOCAL_CONF_NAME: &str = "local.conf";
const MANIFEST_NAME: &str = "engine.manifest";
const KIND_RENDER_LEAK: &str = "render-leak";
const ANY_NAME: &str = "";

/// 템플릿 사본 대조 결과.
enum Mirror {
    /// 사본과 같다(토큰 꼴 출하 원본, 면제).
    Identical,
    /// 어긋난 템플릿 이름(정렬).
    Differs(Vec<String>),
    /// 판정한 사본이 없다(일반 산출물).
    Absent,
}

/// 템플릿 하나 — (해소한 뿌리, 그 manifest 의 `@render` 경로 가운데 `@source=` 가 없는 것).
struct TemplateScope {
    root: PathBuf,
    render_managed: BTreeSet<String>,
}

/// manifest 의 `@render` 항목 경로(`\` → `/`). `with_source` 가 거짓이면 `@source=` 항목을 뺀다.
fn render_paths(manifest: &Path, with_source: bool) -> Result<BTreeSet<String>, EngineError> {
    Ok(read_manifest(manifest)?
        .into_iter()
        .filter(|entry| entry.render && (with_source || entry.source_rel.is_none()))
        .map(|entry| entry.path.replace('\\', "/"))
        .collect())
}

/// `_is_render_managed` — 정확 일치 또는 폴더 앞머리.
fn is_render_managed(rel_posix: &str, managed: &BTreeSet<String>) -> bool {
    managed.iter().any(|m| rel_posix == m || rel_posix.starts_with(&format!("{}/", m.trim_end_matches('/'))))
}

/// `_shipping_template_render_scopes` — manifest 가 파일이고 `@render` 가 있는 템플릿만.
fn template_scopes(ctx: &LintCtx) -> Result<Vec<TemplateScope>, EngineError> {
    let mut scopes = Vec::new();
    for name in discover_target_names(ctx.home)? {
        let root = resolve_target_root(ctx.home, &name)?;
        let manifest = root.join(PM_DIR_NAME).join(MANIFEST_NAME);
        if !is_file(&manifest)? {
            continue;
        }
        let render_managed = render_paths(&manifest, false)?;
        if !render_managed.is_empty() {
            scopes.push(TemplateScope { root, render_managed });
        }
    }
    Ok(scopes)
}

fn skill_names<'c>(ctx: &'c LintCtx) -> Result<&'c Vec<String>, EngineError> {
    cached(&ctx.skills, || installed_skill_entry_names(ctx.home))
}

fn root_name(root: &Path) -> String {
    root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `_template_mirror_report` — 범위가 맞는 템플릿 사본을 모두 본다. 하나라도 어긋나면 `Differs`.
/// 렌더 원본은 개행을 바꾸지 않은 바이트다(Python `read_bytes_shared` 뒤 `decode`).
fn mirror_report(ctx: &LintCtx, path: &Path, rel_posix: &str, scopes: &[TemplateScope]) -> Result<Mirror, EngineError> {
    let source = String::from_utf8(read_bytes(path)?);
    let source_resolved = resolve_lenient(path)?;
    let mut matched = 0;
    let mut drifted: Vec<String> = Vec::new();
    for scope in scopes {
        if !is_render_managed(rel_posix, &scope.render_managed) {
            continue;
        }
        let name = root_name(&scope.root);
        let candidate = scope.root.join(rel_posix);
        let exists = is_file(&candidate)?;
        let resolved = if exists { Some(resolve_lenient(&candidate)?) } else { None };
        let drift = match resolved {
            Some(resolved) if !resolved.starts_with(&scope.root) => {
                if resolved == source_resolved {
                    continue;
                }
                true
            }
            _ => match &source {
                Err(_) => true,
                Ok(source) => match render_skill_entry_notation(source, &[name.as_str()], Some(&crate::paths::display(path)), skill_names(ctx)?) {
                    Err(_) => true,
                    Ok(expected) => !exists || read_bytes(&candidate)? != expected.into_bytes(),
                },
            },
        };
        matched += 1;
        if drift {
            drifted.push(name);
        }
    }
    Ok(if !drifted.is_empty() {
        drifted.sort();
        Mirror::Differs(drifted)
    } else if matched > 0 {
        Mirror::Identical
    } else {
        Mirror::Absent
    })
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
    let managed = if is_file(&root_manifest)? { render_paths(&root_manifest, true)? } else { BTreeSet::new() };
    if managed.is_empty() {
        return Ok(Vec::new());
    }
    let scopes = template_scopes(ctx)?;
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
            let cause = match mirror_report(ctx, &path, &rel_posix, &scopes)? {
                Mirror::Identical => continue,
                Mirror::Differs(targets) => format!(
                    "@render 관리 path — 출하 템플릿 사본과 불일치({}): 루트 어댑터 수정 후 `pm_update --all-targets` 미전파 가능성 (또는 overlay/local.conf 채널 누락·미등록 토큰)",
                    targets.join(", ")
                ),
                Mirror::Absent => "@render 관리 path — overlay/local.conf 채널 누락 또는 미등록 토큰".to_string(),
            };
            findings.push(LintFinding::new(
                &rel_posix,
                KIND_RENDER_LEAK,
                format!("render 산출물에 미해소 토큰 잔존: {} ({cause})", leaked.join(", ")),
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

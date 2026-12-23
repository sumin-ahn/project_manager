//! 갱신 계획 manifest 와 표기 맥락 (Python `app/update_manifest.py` 의 `shipped_manifest`·`_installed_entry_notation_manifests`, R6-06 설계
//! 6장). 판 manifest 글은 실행 파일 안 출하본(`templates/<판>/.project_manager/engine.manifest`)이고 고르기는 pm-core
//! `update_rules::select_plan_manifest` 다. 홈 manifest 가 없으면(N5) 거절, 자기 행이 판을 가리키지 않으면(N7, K9) 거절이다. 미등재 판
//! 경고(C4)와 은퇴 지시 OLD 빼기(C1)는 옮기지 않는다.

use crate::fs::{is_absent, read_text, FsError};
use crate::paths::display;
use crate::shipped::{self, ShippedError};
use pm_core::exit::EngineError;
use pm_core::manifest_rules::{parse_manifest_text, ManifestEntry, MergeManifestError, MergedManifest};
use pm_core::shipped_rules::{template_dirs, template_key, TEMPLATE_MANIFEST_REL};
use pm_core::update_rules::{manifest_missing_line, not_variant_line, select_plan_manifest, self_variant, SelectError};
use std::path::{Path, PathBuf};

/// 홈 manifest 자리.
const HOME_MANIFEST_PARTS: [&str; 2] = [".project_manager", "engine.manifest"];

/// 계획 manifest 를 정하지 못함 — 홈 manifest 없음(N5), 자기 행이 판을 가리키지 않음(N7), 그 밖(읽기·없는 판·합치기)은 엔진 오류.
#[derive(Debug)]
pub enum PlanManifestError {
    Missing(PathBuf),
    NotVariant(PathBuf),
    Engine(EngineError),
}

impl PlanManifestError {
    /// 거절 줄(`[중단] …`). 엔진 오류는 None.
    pub fn refusal_line(&self) -> Option<String> {
        match self {
            PlanManifestError::Missing(path) => Some(manifest_missing_line(&display(path))),
            PlanManifestError::NotVariant(path) => Some(not_variant_line(&display(path))),
            PlanManifestError::Engine(_) => None,
        }
    }
}

/// 홈 `engine.manifest` 경로.
pub fn home_manifest_path(root: &Path) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(HOME_MANIFEST_PARTS);
    path
}

/// 홈 manifest 글(없으면 None, 읽기 실패·UTF-8 아님은 오류).
pub fn read_home_manifest(root: &Path) -> Result<Option<String>, FsError> {
    match read_text(&home_manifest_path(root)) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// 실행 파일에 넣은 판마다 (판 이름, 판 manifest 글) — 이름 차례.
pub fn shipped_variant_manifests() -> Result<Vec<(&'static str, String)>, ShippedError> {
    template_dirs()
        .into_iter()
        .map(|dir| {
            let key = template_key(dir, TEMPLATE_MANIFEST_REL);
            let file = shipped::file(&key).ok_or_else(|| ShippedError::UnknownTemplate(dir.to_string()))?;
            Ok((dir, file.text()?))
        })
        .collect()
}

fn engine(kind: &str, detail: impl ToString) -> PlanManifestError {
    PlanManifestError::Engine(EngineError::new(kind, detail.to_string()))
}

fn select_failure(root: &Path, error: SelectError) -> PlanManifestError {
    match error {
        SelectError::NotVariant => PlanManifestError::NotVariant(home_manifest_path(root)),
        SelectError::UnknownVariant(_) => engine("실행 오류", error),
        SelectError::Merge(merge) => engine(MergeManifestError::TYPE_NAME, merge),
    }
}

/// 출하본 판 manifest 를 (판 이름, 글)로 빌려 `select` 에 넘긴다.
fn with_variants<T>(root: &Path, select: impl FnOnce(&[(&str, &str)]) -> Result<T, SelectError>) -> Result<T, PlanManifestError> {
    let variants = shipped_variant_manifests().map_err(|error| engine("실행 오류", error))?;
    let pairs: Vec<(&str, &str)> = variants.iter().map(|(name, text)| (*name, text.as_str())).collect();
    select(&pairs).map_err(|error| select_failure(root, error))
}

/// 홈 manifest 자기 행이 출하본의 판을 가리키는가(1.x 홈 이전이 본다) — 아니면 N7, 없는 판이면 엔진 오류.
pub fn check_self_row(root: &Path, home_text: &str) -> Result<(), PlanManifestError> {
    with_variants(root, |pairs| self_variant(home_text, pairs).map(|_| ()))
}

/// 홈을 읽어 깔린 하네스(`harnesses`, 설치 기록)의 계획 manifest 를 고른다(홈 manifest 항목도 돌려준다 — 출하에서 빠진 파일의 지우기 범위).
pub fn load_plan_manifest(root: &Path, harnesses: &[&str]) -> Result<(MergedManifest, Vec<ManifestEntry>), PlanManifestError> {
    let home_text = read_home_manifest(root)
        .map_err(|error| PlanManifestError::Engine(error.into()))?
        .ok_or_else(|| PlanManifestError::Missing(home_manifest_path(root)))?;
    let installed = shipped::template_dirs(harnesses).map_err(|error| engine("실행 오류", error))?;
    let plan = with_variants(root, |pairs| select_plan_manifest(&home_text, &installed, pairs))?;
    Ok((plan, parse_manifest_text(&home_text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    use pm_core::install_rules::REGISTERED_HARNESSES;
    use pm_core::manifest_rules::{merge_manifest_texts, ADDED_HARNESS_MANIFEST_BEGIN, ADDED_HARNESS_MANIFEST_END, MANIFEST_SELF_REL};

    fn self_row(dir: &str) -> String {
        format!("{MANIFEST_SELF_REL}    @source=templates/{dir}/.project_manager/engine.manifest\n")
    }

    fn variant_text(dir: &str) -> String {
        shipped::file(&template_key(dir, TEMPLATE_MANIFEST_REL)).unwrap().text().unwrap()
    }

    /// 실행 파일 안 출하본으로 하네스 하나와 여럿을 깐 홈의 계획 manifest 가 판 manifest 합집합과 같고, 추가 하네스 구획은 홈 사본
    /// 줄이 아니라 출하본에서 다시 만들며, 홈 manifest 없음은 N5, 뿌리 manifest 꼴은 N7 이다(Python
    /// `test_shipped_manifest_follows_variant_self_prop_not_root`, `test_multi_harness_*`, `test_added_harness_*`, `test_shipped_manifest_without_copy_manifest_is_root`
    /// 바꿔 옮김(N5), `test_pm_home_root_manifest_ignores_three_full_stray_adapter_trees` 바꿔 옮김(N7)). 출하본에 뿌리 manifest 가 없다(K9 전제).
    #[test]
    fn plan_manifest_from_embedded_variants() {
        assert!(shipped::file(MANIFEST_SELF_REL).is_none(), "출하본에 공개 제품 뿌리 manifest 가 들어 있다(K9 전제)");
        let d = TempDir::new();
        let root = d.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        // 깔린 하네스는 설치 기록이 정한다 — 홈 manifest 에 그 판의 행이 없어도(함께 읽는 자리만 가진 agy) 계획에 든다.
        for harnesses in [&["claude"][..], &["codex"], &["opencode"], &["agy"], &["claude", "agy"], &["codex", "agy"], &REGISTERED_HARNESSES] {
            let dirs = shipped::template_dirs(harnesses).unwrap();
            let home = self_row(dirs[0]);
            std::fs::write(home_manifest_path(&root), &home).unwrap();
            let (plan, entries) = load_plan_manifest(&root, harnesses).unwrap();
            let texts: Vec<String> = dirs.iter().map(|dir| variant_text(dir)).collect();
            let pairs: Vec<(&str, &str)> = dirs.iter().copied().zip(texts.iter().map(String::as_str)).collect();
            let merged = merge_manifest_texts(&pairs).unwrap();
            assert_eq!((plan.entries.clone(), plan.text.clone()), (merged.entries, merged.text), "{dirs:?}");
            assert_eq!(entries.len(), home.lines().count());
            // 실제 판끼리는 자기 행 말고 표지가 갈리는 공유 경로가 없다(경고 줄 없음, Python `test_selected_manifest_order_*`).
            assert!(plan.conflicts.is_empty(), "{dirs:?}: {:?}", plan.conflicts);
        }
        // codex 홈에 opencode 옛 구획(`.claude/skills` 처럼 다른 판 이름 공간의 렌더물 포함) — claude_code 판 행이 생기지 않고 opencode 의
        // 엔진 행이 들어온다(Python `test_shipped_manifest_cross_namespace_added_harness_names_no_foreign_variant`).
        let home = format!(
            "{}\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.opencode/agents    @render @target-owned\n.claude/skills    @render @target-owned\n{ADDED_HARNESS_MANIFEST_END}\n",
            self_row("codex")
        );
        std::fs::write(home_manifest_path(&root), &home).unwrap();
        let (plan, _) = load_plan_manifest(&root, &["opencode", "codex"]).unwrap();
        assert!(plan.text.starts_with(variant_text("codex").trim_end()) && plan.text.contains(ADDED_HARNESS_MANIFEST_BEGIN), "{}", plan.text);
        let paths: Vec<&str> = plan.entries.iter().map(|entry| entry.path.as_str()).collect();
        assert!(!paths.contains(&".claude/agents") && !paths.contains(&".claude/settings.json"), "{paths:?}");
        assert!(paths.contains(&".opencode/lib") && paths.contains(&".opencode/plugins"), "{paths:?}");
        // claude 홈에 codex 를 더한 구획 — 홈 사본 줄(`.codex/stale.toml`)은 버리고 codex 판 manifest 에서 다시 만든다.
        let home = format!("{}\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.codex/agents    @render    @target-owned\n.codex/stale.toml    @target-owned\n{ADDED_HARNESS_MANIFEST_END}\n", self_row("claude_code"));
        std::fs::write(home_manifest_path(&root), &home).unwrap();
        let (plan, _) = load_plan_manifest(&root, &["claude", "codex"]).unwrap();
        assert!(plan.text.contains(".codex/agents    @render    @target-owned    @source=templates/codex/.codex/agents\n"), "{}", plan.text);
        assert!(plan.text.contains(".codex/rules/default.rules    @target-owned    @source=templates/codex/.codex/rules/default.rules\n"));
        assert!(!plan.text.contains(".codex/stale.toml") && !plan.text.contains(".project_manager/wiki/pm_role.md    @target-owned"), "{}", plan.text);
        // 자기 행의 하네스를 기록에서 빼면 남은 하네스의 판이 첫 판이고, 구획에 있던 하네스가 핵심이 된다.
        let (plan, _) = load_plan_manifest(&root, &["codex"]).unwrap();
        assert_eq!(plan.text, variant_text("codex"));
        // N7(뿌리 manifest 사본 꼴: 자기 행에 `@source` 없음), N5(홈 manifest 없음).
        std::fs::write(home_manifest_path(&root), format!("{MANIFEST_SELF_REL}\n.claude/agents    @render\n")).unwrap();
        let error = load_plan_manifest(&root, &["claude"]).unwrap_err();
        assert_eq!(error.refusal_line().unwrap(), format!("[중단] 홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않아 이 실행 파일의 출하본으로 맞출 수 없다: {}", display(&home_manifest_path(&root))));
        std::fs::remove_file(home_manifest_path(&root)).unwrap();
        let error = load_plan_manifest(&root, &["claude"]).unwrap_err();
        assert_eq!(error.refusal_line().unwrap(), format!("[중단] 홈에 .project_manager/engine.manifest 가 없어 설치된 하네스별 판을 알 수 없다: {}", display(&home_manifest_path(&root))));
        // 없는 판과 UTF-8 아닌 홈 manifest 는 엔진 오류(거절 줄 없음).
        std::fs::write(home_manifest_path(&root), self_row("nope")).unwrap();
        assert!(matches!(load_plan_manifest(&root, &["claude"]), Err(PlanManifestError::Engine(_))));
        std::fs::write(home_manifest_path(&root), b"\xff\xfe").unwrap();
        assert!(load_plan_manifest(&root, &["claude"]).unwrap_err().refusal_line().is_none());
    }

    /// 1.x 갱신기를 멈추는 줄(확정 설계 4.8절): 뿌리와 세 판 manifest 마다 첫 줄 하나이고, 1.11 이 읽는 판은 엔진 판이며,
    /// 받는 주소는 릴리즈 기준 주소의 저장소다. 엔진 행(`.project_manager/tools/`)은 없다.
    #[test]
    fn stop_line_is_the_first_line_of_every_manifest_and_names_the_engine_rev() {
        const STOP_HEAD: &str = "# pm-retired-path: ../[중단] 이 상류는 pm ";
        const STOP_TAIL: &str = " -> .";
        let repository = format!("{}.git", pm_core::release_rules::DEFAULT_RELEASE_BASE.strip_suffix("/releases").unwrap());
        let mut manifests: Vec<(String, String)> =
            vec![(".project_manager/engine.manifest".to_string(), include_str!("../../../.project_manager/engine.manifest").replace("\r\n", "\n"))];
        for dir in ["claude_code", "codex", "opencode"] {
            let key = format!("templates/{dir}/.project_manager/engine.manifest");
            let text = crate::shipped::file(&key).unwrap().text().unwrap();
            manifests.push((key, text));
        }
        for (key, text) in &manifests {
            let stops: Vec<&str> = text.lines().filter(|line| line.starts_with("# pm-retired-path:")).collect();
            assert_eq!(stops.len(), 1, "{key}: {stops:?}");
            let line = text.lines().next().unwrap();
            assert_eq!(line, stops[0], "{key}: 멈춤 줄은 첫 줄이다");
            let rest = line.strip_prefix(STOP_HEAD).unwrap_or_else(|| panic!("{key}: {line}"));
            let version = rest.split(' ').next().unwrap();
            assert_eq!(version, pm_core::ENGINE_REV, "{key}");
            assert!(rest.starts_with(&format!("{version} 이다.")) && line.ends_with(STOP_TAIL) && line.matches(" -> ").count() == 1, "{key}: {line}");
            assert!(!line.contains('\\'), "{key}: {line}");
            let clone = format!("git clone -q --single-branch -b v1.11.0 {repository} .project_manager/.local/pm-v1.11.0");
            assert!(line.contains(&clone) && line.contains("./pm-update.sh --from .project_manager/.local/pm-v1.11.0"), "{key}: {line}");
            let engine_rows: Vec<String> =
                parse_manifest_text(text).into_iter().map(|entry| entry.path).filter(|path| path.starts_with(".project_manager/tools/")).collect();
            assert_eq!(engine_rows, Vec::<String>::new(), "{key}");
        }
    }
}

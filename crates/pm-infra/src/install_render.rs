//! 설치 그리기 채널 (Python `app/import_render.render_managed_files`·`_install_selected_manifest_union`, `app/add_harness.py` 의 그대로 두는
//! 파일 안내, R6-04).
//!
//! 그리기는 이번 설치가 쓴 복사분만 성분 차례로 읽고, 대상 manifest 의 `@render` 선언(확장자 무관)으로 고른다. 읽기·쓰기는 R6-02 의 링크를
//! 거절하는 대상 열기이고, 사라지거나 바뀐 복사분과 읽기 OS 오류는 엔진 오류다(D7·D8).

use crate::install_files::{read_dest_bytes, read_dest_text, write_dest_text_keeping_newlines, write_text_preserving_newline, DestRoot};
use crate::render::{render_adapter, RenderCtx};
use pm_core::adapter_judgment::ADAPTER_CONFIG_ACCEPT_HINT;
use pm_core::adapter_specs::{adapter_config_mode, ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_REPORT};
use pm_core::exit::EngineError;
use pm_core::fill_rules::path_order;
use pm_core::install_rules::{is_render_managed, HARNESS_TEMPLATE_DIRS};
use pm_core::manifest_rules::{parse_manifest_text, MergedManifest, MANIFEST_SELF_REL};
use pm_core::render_rules::{delegate_harness_from_local_conf, operational_from_local_conf, RenderError, RenderInput};
use std::collections::{BTreeMap, BTreeSet};

const LF: &str = "\n";

/// 그리기 실패 → 엔진 오류(누출은 `RenderLeakError`, 하네스 계약 조회의 엔진 실패는 그대로).
fn render_engine_error(error: RenderError) -> EngineError {
    match error {
        RenderError::Engine(error) => error,
        other => EngineError::new(other.type_name().to_string(), other.to_string()),
    }
}

/// Python 사전 넣기 — 있는 키는 그 자리에서 바꾸고 없으면 끝에 더한다.
fn dict_insert(entries: &mut Vec<(String, String)>, key: String, value: String) {
    match entries.iter_mut().find(|(name, _)| *name == key) {
        Some((_, existing)) => *existing = value,
        None => entries.push((key, value)),
    }
}

/// 설치 그리기 한 번의 입력. `conf` 는 이 홈 local.conf 값이다.
pub struct RenderRun<'a> {
    pub ctx: &'a RenderCtx<'a>,
    pub dest: &'a DestRoot,
    pub subs: &'a [(&'a str, &'a str)],
    pub copied: &'a [String],
    pub conf: &'a [(String, String)],
}

/// `_render_managed_relpaths` — 대상 manifest 의 `@render` 경로(`/` 표기). manifest 가 없으면 `FileNotFoundError`(C4).
fn render_managed_relpaths(dest: &DestRoot) -> Result<BTreeSet<String>, EngineError> {
    Ok(parse_manifest_text(&read_dest_text(dest, MANIFEST_SELF_REL)?)
        .into_iter()
        .filter(|entry| entry.render)
        .map(|entry| entry.path.replace('\\', "/"))
        .collect())
}

/// `render_managed_files` — 복사분 가운데 `@render` 파일을 이 홈 local.conf 값 위에 이번 치환 값을 얹어 그린다. 바뀐 파일 수를 돌려준다.
pub fn render_managed_files(run: &RenderRun) -> Result<usize, EngineError> {
    let managed = render_managed_relpaths(run.dest)?;
    let (mut operational, empty_keys) = operational_from_local_conf(run.conf);
    for (token, value) in run.subs {
        dict_insert(&mut operational, token.trim_matches(['{', '}']).to_string(), value.to_string());
    }
    let delegate_harness = delegate_harness_from_local_conf(run.conf);
    let mut changed = 0;
    for rel in path_order(run.copied) {
        if !is_render_managed(rel, &managed) {
            continue;
        }
        let Ok(text) = String::from_utf8(read_dest_bytes(run.dest, rel)?) else { continue };
        let input = RenderInput {
            operational: &operational,
            empty_keys: &empty_keys,
            source: None,
            delegate_harness: &delegate_harness,
            card_path: Some(rel),
            check_reasoning: true,
        };
        let rendered = render_adapter(run.ctx, &text, &input).map_err(render_engine_error)?;
        if rendered != text {
            write_dest_text_keeping_newlines(run.dest, rel, &rendered)?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// `_install_selected_manifest_union` — 합친 manifest(하네스 둘 이상)를 대상 engine.manifest 에 쓴다. 링크인 자리는 따라가지 않고
/// 거절한다(D13). 항목 수를 돌려준다.
pub fn install_selected_manifest_union(dest: &DestRoot, merged: Option<&MergedManifest>) -> Result<usize, EngineError> {
    let Some(merged) = merged else { return Ok(0) };
    write_text_preserving_newline(dest, MANIFEST_SELF_REL, &merged.text, LF)?;
    Ok(merged.entries.len())
}

/// 판 이름 → 하네스 이름(`HARNESS_TEMPLATE_DIRS` 를 거꾸로).
fn harness_of_template(template_dir: &str) -> &str {
    HARNESS_TEMPLATE_DIRS.iter().find(|(_, dirs)| dirs.contains(&template_dir)).map_or(template_dir, |(harness, _)| harness)
}

/// `_print_kept_notice(lacking)` — 그대로 두는 파일 가운데 출하본이 들어 있지 않은 것의 안내 한 줄(없으면 None). `lacking` 은 대상
/// 상대 경로 → 판 이름이다. 출하본 위치는 빈 폴더에 설치해 보는 명령으로 안내한다(PM 판단 2, Python 은 판 폴더 경로).
pub fn kept_notice_line(lacking: &BTreeMap<String, &'static str>) -> Option<String> {
    if lacking.is_empty() {
        return None;
    }
    let names: Vec<&str> = lacking.keys().map(String::as_str).collect();
    let harnesses: BTreeSet<&str> = lacking.values().map(|dir| harness_of_template(dir)).collect();
    let commands: Vec<String> = harnesses.iter().map(|harness| format!("`pm import --new <빈 폴더> --harness {harness}`")).collect();
    let mut line = format!(
        "⚠️  그대로 두는 파일 {}개({})는 이 홈의 PM 설치가 쓴 파일이 아니고 출하본과도 달라 출하본의 PM 지침·설정이 들어 있지 않다. 출하본은 빈 폴더에 {} 로 설치하면 같은 경로에 생기니 필요한 내용을 손으로 옮긴다",
        lacking.len(),
        names.join(", "),
        commands.join(" 또는 ")
    );
    if lacking.keys().any(|rel| adapter_config_mode(rel).is_some_and(|mode| mode == ADAPTER_CONFIG_MANAGED || mode == ADAPTER_CONFIG_REPORT)) {
        line.push_str(&format!(
            "(하네스 설정 파일은 `{ADAPTER_CONFIG_ACCEPT_HINT} <경로>` 로 통째로 출하본으로 바꿀 수 있고 원래 파일은 백업된다)"
        ));
    }
    line.push('.');
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Env;
    use crate::harness::contract::{ListingCtx, ModelListings};
    use crate::process::{ChildEnv, SystemClock};
    use crate::tempdir::TempDir;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::Arc;

    const OUTSIDE: &str = "EXTERNAL\n";

    struct Home {
        _tmp: TempDir,
        root: PathBuf,
        outside: PathBuf,
    }

    impl Home {
        fn new(manifest: Option<&str>) -> Home {
            let tmp = TempDir::new();
            // 시험 임시 폴더는 canonicalize 결과라 Windows 에서 `\\?\` 가 붙는다. 제품이 받는 보통 경로로 쓴다(UNC 꼴은 그대로).
            let text = tmp.path().to_string_lossy().into_owned();
            let base = match text.strip_prefix(r"\\?\") {
                Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
                _ => tmp.path().to_path_buf(),
            };
            let home = Home { root: base.join("inst"), outside: base.join("outside.md"), _tmp: tmp };
            std::fs::create_dir_all(home.path(".project_manager/wiki")).unwrap();
            std::fs::write(&home.outside, OUTSIDE).unwrap();
            if let Some(manifest) = manifest {
                home.write(MANIFEST_SELF_REL, manifest);
            }
            home
        }
        fn path(&self, rel: &str) -> PathBuf {
            rel.split('/').fold(self.root.clone(), |path, part| path.join(part))
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.path(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.path(rel)).unwrap()
        }
        fn pin(&self) -> DestRoot {
            DestRoot::pin(&self.root).unwrap()
        }
    }

    /// 모델 목록 조회 없이 그리기 한 번.
    fn render(home: &Home, subs: &[(&str, &str)], copied: &[&str]) -> Result<usize, EngineError> {
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let base = home.root.clone();
        let listing = ListingCtx { listings: RefCell::new(&mut listings), env: &env, base: &base, clock: Arc::new(SystemClock), interrupt: None };
        let child_env: ChildEnv = Vec::new();
        let ctx = RenderCtx { home_root: &base, child_env: &child_env, listing: &listing };
        let dest = home.pin();
        let copied: Vec<String> = copied.iter().map(|rel| rel.to_string()).collect();
        render_managed_files(&RenderRun { ctx: &ctx, dest: &dest, subs, copied: &copied, conf: &[] })
    }

    /// 그리기 대상은 `@render` 선언만으로 고른다(확장자 무관, Python `test_render_managed_files_covers_non_md_declared_paths`).
    /// 대상 manifest 에 등재된 추가 하네스 `@render` 도 그린다(Python `test_render_managed_files_covers_added_harness_when_registered`).
    /// 선언 밖 파일은 토큰이 있어도 건드리지 않는다. 사라진 복사분은 엔진 오류다(D7).
    #[test]
    fn render_targets_follow_render_declarations() {
        let manifest = format!(
            ".codex/agents    @render\n{}\n.claude/agents    @render\n{}\n",
            pm_core::manifest_rules::ADDED_HARNESS_MANIFEST_BEGIN,
            pm_core::manifest_rules::ADDED_HARNESS_MANIFEST_END
        );
        let home = Home::new(Some(&manifest));
        home.write(".codex/agents/pm.toml", "name = \"{{PROJECT_NAME}}\"\n");
        home.write(".claude/agents/pm.md", "# {{PROJECT_NAME}}\r\n");
        home.write("notes.txt", "{{PROJECT_NAME}}\n");
        let result = render(&home, &[("{{PROJECT_NAME}}", "Demo")], &[".codex/agents/pm.toml", ".claude/agents/pm.md", "notes.txt"]);
        assert_eq!(result.unwrap(), 2);
        assert_eq!(home.read(".codex/agents/pm.toml"), "name = \"Demo\"\n");
        assert_eq!(home.read(".claude/agents/pm.md"), "# Demo\r\n", "CRLF 그대로");
        assert_eq!(home.read("notes.txt"), "{{PROJECT_NAME}}\n");
        assert_eq!(render(&home, &[], &[".claude/agents/gone.md"]).unwrap_err().kind, "OS 오류");
    }

    /// 빈 이름은 비운 채 그리지 않고 `RenderLeakError` 와 빈 값 힌트로 멈춘다(Python
    /// `test_import_order_empty_name_leaks_at_render_not_silently_emptied`). 대상 manifest 가 없으면 `FileNotFoundError`(C4).
    #[test]
    fn empty_name_leaks_at_render() {
        let home = Home::new(Some("CLAUDE.md    @render\n"));
        home.write("CLAUDE.md", "# {{PROJECT_NAME}}\n");
        let error = render(&home, &[("{{PROJECT_NAME}}", "")], &["CLAUDE.md"]).unwrap_err();
        assert_eq!(error.kind, "RenderLeakError");
        assert!(error.detail.contains("{{PROJECT_NAME}}") && error.detail.contains("local.conf `project.name=` 가 빈값이라 미해소"), "{error:?}");
        assert_eq!(home.read("CLAUDE.md"), "# {{PROJECT_NAME}}\n");
        std::fs::remove_file(home.path(MANIFEST_SELF_REL)).unwrap();
        assert_eq!(render(&home, &[], &["CLAUDE.md"]).unwrap_err().kind, "OS 오류");
    }

    /// 링크인 engine.manifest 에 합집합을 쓰지 않고 거절한다(D13). 합친 manifest 가 없으면 0.
    #[cfg(unix)]
    #[test]
    fn manifest_union_refuses_a_linked_manifest() {
        let home = Home::new(None);
        std::os::unix::fs::symlink(&home.outside, home.path(MANIFEST_SELF_REL)).unwrap();
        let merged = MergedManifest { entries: Vec::new(), text: "NEW\n".to_string(), conflicts: Vec::new() };
        let error = install_selected_manifest_union(&home.pin(), Some(&merged)).unwrap_err();
        assert_eq!(error.kind, "UnsafeDestPathError", "{error:?}");
        assert_eq!(std::fs::read_to_string(&home.outside).unwrap(), OUTSIDE);
        assert_eq!(install_selected_manifest_union(&home.pin(), None).unwrap(), 0);
        let fresh = Home::new(None);
        assert_eq!(install_selected_manifest_union(&fresh.pin(), Some(&merged)).unwrap(), 0);
        assert_eq!(fresh.read(MANIFEST_SELF_REL), "NEW\n");
    }

    /// 그대로 두는 파일 안내 — 없으면 None, 출하본 위치는 빈 폴더 설치 명령으로, 설정 파일이 있으면 받아들이기 안내를 붙인다.
    #[test]
    fn kept_notice_names_files_and_install_commands() {
        assert_eq!(kept_notice_line(&BTreeMap::new()), None);
        let lacking: BTreeMap<String, &'static str> = [("CLAUDE.md".to_string(), "claude_code"), (".codex/config.toml".to_string(), "codex")].into();
        let line = kept_notice_line(&lacking).unwrap();
        assert!(line.starts_with("⚠️  그대로 두는 파일 2개(.codex/config.toml, CLAUDE.md)는"), "{line}");
        assert!(line.contains("빈 폴더에 `pm import --new <빈 폴더> --harness claude` 또는 `pm import --new <빈 폴더> --harness codex` 로 설치하면"), "{line}");
        assert!(line.ends_with("원래 파일은 백업된다)."), "{line}");
        let plain = kept_notice_line(&[("CLAUDE.md".to_string(), "claude_code")].into()).unwrap();
        assert!(plain.ends_with("손으로 옮긴다."), "{plain}");
    }
}

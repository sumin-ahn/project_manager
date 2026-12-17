//! 설치 그리기 채널과 공유 표기 다시 그리기 (Python `app/import_render.render_managed_files`·`_install_selected_manifest_union`,
//! `app/add_harness.py` 의 다시 그리기 계획·문맥·출하 wiki 목록·그대로 두는 파일 안내, R6-04).
//!
//! 그리기는 이번 설치가 쓴 복사분만 성분 차례로 읽고, 대상 manifest 의 `@render` 선언(확장자 무관)과 표기 문맥으로 고른다. 읽기·쓰기는
//! R6-02 의 링크를 거절하는 대상 열기이고, 사라지거나 바뀐 복사분과 읽기 OS 오류는 엔진 오류다(D7·D8). 다시 그리기 계획은 복사 전에
//! 위험 경로(링크·`..`·폴더·FIFO)를 모아 오류로, 백업 자리 막힘은 그 자리에서 오류로 멈춘다(D10, Python 은 그 문서를 빼고 경고).

use crate::install_files::{check_ancestor_safe, inplace_candidate, read_dest_bytes, read_dest_text, write_dest_text_keeping_newlines, write_text_preserving_newline, DestError, DestRoot};
use crate::out::Out;
use crate::paths::display;
use crate::render::{render_adapter, RenderCtx};
use crate::shipped::{template_dirs, template_files, ShippedError};
use pm_core::adapter_judgment::{ADAPTER_CONFIG_ACCEPT_HINT, ADAPTER_CONFIG_WINDOWS_HINT};
use pm_core::adapter_specs::{adapter_config_mode, ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_REPORT};
use pm_core::exit::EngineError;
use pm_core::fill_rules::{generated_template_sibling, path_order};
use pm_core::install_rules::{is_notation_fallback_scope, is_render_managed, Weight, HARNESS_TEMPLATE_DIRS, INSTANCE_SHARED_WIKI_PREFIX};
use pm_core::manifest_rules::{parse_manifest_text, MergedManifest, MANIFEST_SELF_REL};
use pm_core::render_rules::{delegate_harness_from_local_conf, operational_from_local_conf, render_skill_entry_notation, RenderError, RenderInput};
use std::collections::{BTreeMap, BTreeSet};

/// 공유 진입 문서(인스턴스 wiki 밖에서 표기를 그리는 유일한 자리).
const SHARED_ENTRY_DOC: &str = "AGENTS.md";
const LF: &str = "\n";

/// 그리기 실패 → 엔진 오류(누출은 `RenderLeakError`, 하네스 계약 조회의 엔진 실패는 그대로).
fn render_engine_error(error: RenderError) -> EngineError {
    match error {
        RenderError::Engine(error) => error,
        other => EngineError::new(other.type_name().to_string(), other.to_string()),
    }
}

/// 출하 파일 표 실패 → 엔진 오류.
fn shipped_engine_error(error: ShippedError) -> EngineError {
    match error {
        ShippedError::Render(error) => render_engine_error(error),
        ShippedError::Merge(error) => EngineError::new("ValueError", error.to_string()),
        other => EngineError::new("ShippedError", other.to_string()),
    }
}

/// Python 사전 넣기 — 있는 키는 그 자리에서 바꾸고 없으면 끝에 더한다.
fn dict_insert(entries: &mut Vec<(String, String)>, key: String, value: String) {
    match entries.iter_mut().find(|(name, _)| *name == key) {
        Some((_, existing)) => *existing = value,
        None => entries.push((key, value)),
    }
}

/// 설치 그리기 한 번의 입력. `notation` 은 R6-01 `notation_templates`(항목 경로 → 판 이름), `fallback` 은 이 홈을 읽는 하네스 전체의
/// 판 이름(등록 차례), `conf` 는 이 홈 local.conf 값이다.
pub struct RenderRun<'a> {
    pub ctx: &'a RenderCtx<'a>,
    pub dest: &'a DestRoot,
    pub subs: &'a [(&'a str, &'a str)],
    pub copied: &'a [String],
    pub notation: &'a BTreeMap<String, Vec<String>>,
    pub fallback: &'a [String],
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

/// 경로를 가장 길게 소유하는 manifest 항목의 표기 문맥.
fn notation_context<'n>(notation: &'n BTreeMap<String, Vec<String>>, rel: &str) -> Option<&'n [String]> {
    let mut best: Option<(usize, &[String])> = None;
    for (owner, context) in notation {
        let owner = owner.trim_end_matches('/');
        let owns = rel == owner || rel.strip_prefix(owner).is_some_and(|rest| rest.starts_with('/'));
        if owns && best.is_none_or(|(length, _)| owner.len() > length) {
            best = Some((owner.len(), context.as_slice()));
        }
    }
    best.map(|(_, context)| context)
}

/// `render_managed_files` — 복사분 가운데 `@render` 파일은 이 홈 local.conf 값 위에 이번 치환 값을 얹어 전면 그리고, 인스턴스 wiki·
/// `AGENTS.md` 는 표기만 그린다. manifest 소유자가 없는 인스턴스 wiki 는 `fallback` 표기로 대신 그리고 그 사실을 표준 오류 한 줄로
/// 알린다. 바뀐 파일 수를 돌려준다.
pub fn render_managed_files(run: &RenderRun, out: &Out) -> Result<usize, EngineError> {
    let managed = render_managed_relpaths(run.dest)?;
    if managed.is_empty() && run.notation.is_empty() && run.fallback.is_empty() {
        return Ok(0);
    }
    let (mut operational, empty_keys) = operational_from_local_conf(run.conf);
    for (token, value) in run.subs {
        dict_insert(&mut operational, token.trim_matches(['{', '}']).to_string(), value.to_string());
    }
    let delegate_harness = delegate_harness_from_local_conf(run.conf);
    let mut changed = 0;
    let mut fallback_rendered: Vec<&str> = Vec::new();
    for rel in path_order(run.copied) {
        let file_render = is_render_managed(rel, &managed);
        let mut context = notation_context(run.notation, rel);
        let notation_managed = file_render || rel.starts_with(INSTANCE_SHARED_WIKI_PREFIX) || rel == SHARED_ENTRY_DOC;
        let mut used_fallback = false;
        if context.is_none() && !file_render && !run.fallback.is_empty() && is_notation_fallback_scope(rel) {
            context = Some(run.fallback);
            used_fallback = true;
        }
        let has_context = context.is_some_and(|context| !context.is_empty());
        if !file_render && !(has_context && notation_managed) {
            continue;
        }
        let Ok(text) = String::from_utf8(read_dest_bytes(run.dest, rel)?) else { continue };
        let rendered = if file_render {
            let input = RenderInput {
                operational: &operational,
                empty_keys: &empty_keys,
                template_dirs: context,
                source: None,
                delegate_harness: &delegate_harness,
                card_path: Some(rel),
                skill_names: run.ctx.skill_names,
                check_reasoning: true,
            };
            render_adapter(run.ctx, &text, &input).map_err(render_engine_error)?
        } else {
            let dirs: Vec<&str> = context.unwrap_or_default().iter().map(String::as_str).collect();
            render_skill_entry_notation(&text, &dirs, None, run.ctx.skill_names).map_err(|error| render_engine_error(error.into()))?
        };
        if rendered != text {
            write_dest_text_keeping_newlines(run.dest, rel, &rendered)?;
            changed += 1;
            if used_fallback {
                fallback_rendered.push(rel);
            }
        }
    }
    if !fallback_rendered.is_empty() {
        out.err_line(&format!(
            "  ⚠️ manifest 미소유 인스턴스 wiki {}건 — 설치 하네스 전체({}) 표기로 대신 렌더: {}",
            fallback_rendered.len(),
            run.fallback.join(", "),
            fallback_rendered.join(", ")
        ));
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

/// `_unowned_shipped_wiki_relpaths` — 고른 하네스 판이 출하하는 인스턴스 wiki 경로 가운데 manifest 소유자가 없는 것(정렬). 출하 파일
/// 표에서 모은다(git 0회, U1-A).
pub fn unowned_shipped_wiki_relpaths(harnesses: &[&str], notation: &BTreeMap<String, Vec<String>>) -> Result<Vec<String>, EngineError> {
    let owners: Vec<&str> = notation.keys().map(|owner| owner.trim_end_matches('/')).collect();
    let mut unowned: BTreeSet<String> = BTreeSet::new();
    for dir in template_dirs(harnesses).map_err(shipped_engine_error)? {
        for (rel, _) in template_files(dir, Weight::Full).map_err(shipped_engine_error)? {
            let owned = owners.iter().any(|owner| rel == *owner || rel.strip_prefix(owner).is_some_and(|rest| rest.starts_with('/')));
            if is_notation_fallback_scope(&rel) && !owned {
                unowned.insert(rel);
            }
        }
    }
    Ok(unowned.into_iter().collect())
}

/// `_notation_rerender_contexts` — 다시 그리기 후보: 둘 이상 하네스가 읽는 manifest 소유 문서, 인스턴스 wiki 템플릿의 산출물
/// (`x.template.md` → `x.md`), manifest 미소유 출하 wiki. 뒤 둘의 문맥은 설치 하네스 전체다.
pub fn notation_rerender_contexts(
    notation: &BTreeMap<String, Vec<String>>,
    unowned: &[String],
    installed: &[String],
) -> BTreeMap<String, Vec<String>> {
    let mut contexts: BTreeMap<String, Vec<String>> =
        notation.iter().filter(|(_, context)| context.len() > 1).map(|(rel, context)| (rel.clone(), context.clone())).collect();
    for (rel, context) in notation {
        if !is_notation_fallback_scope(rel) {
            continue;
        }
        if let Some(sibling) = generated_template_sibling(rel) {
            contexts.entry(sibling).or_insert_with(|| if installed.is_empty() { context.clone() } else { installed.to_vec() });
        }
    }
    for rel in unowned {
        contexts.entry(rel.clone()).or_insert_with(|| installed.to_vec());
    }
    contexts
}

/// 위험 경로 거절(계획 단계에서 모아 한 번에 알린다)인가.
fn is_refusal(error: &DestError) -> bool {
    matches!(error, DestError::Unsafe(_) | DestError::Refused(_))
}

/// `_shared_notation_rerender_plan` — 공유 문서(인스턴스 wiki·`AGENTS.md`) 가운데 대상에 있고 표기 다시 그리기로 실제로 바뀌는 것.
/// 위험 경로(링크·조상 링크·`..`·폴더·FIFO)는 모아서 복사 전에 `UnsafeDestPathError` 로, 백업 자리가 막혔으면(git 이 되돌릴 수 있는
/// 파일 제외) 그 자리에서 `AncestorConflict` 로 멈춘다(D10). 미리보기 읽기의 OS 오류도 엔진 오류다(D8). UTF-8 이 아니면 바뀌지 않는
/// 파일이다. `backup_root` 는 대상 기준 백업 폴더다.
pub fn shared_notation_rerender_plan(
    dest: &DestRoot,
    contexts: &BTreeMap<String, Vec<String>>,
    skill_names: &[String],
    backup_root: Option<&str>,
    git_safe: Option<&BTreeSet<String>>,
) -> Result<Vec<String>, EngineError> {
    let mut unsafe_paths: Vec<&str> = Vec::new();
    let mut planned = Vec::new();
    let mut checked = BTreeSet::new();
    for (rel, context) in contexts {
        if context.is_empty() || !(rel.starts_with(INSTANCE_SHARED_WIKI_PREFIX) || rel == SHARED_ENTRY_DOC) {
            continue;
        }
        let read = inplace_candidate(dest, rel).and_then(|candidate| if candidate { read_dest_bytes(dest, rel).map(Some) } else { Ok(None) });
        let bytes = match read {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(error) if is_refusal(&error) => {
                unsafe_paths.push(rel);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let shown = rel.split('/').fold(dest.path().to_path_buf(), |path, part| path.join(part));
        let dirs: Vec<&str> = context.iter().map(String::as_str).collect();
        let rendered = render_skill_entry_notation(&text, &dirs, Some(&display(&shown)), skill_names)
            .map_err(|error| render_engine_error(error.into()))?;
        if rendered == text {
            continue;
        }
        if let Some(backup_root) = backup_root {
            if !git_safe.is_some_and(|safe| safe.contains(rel)) {
                check_ancestor_safe(dest.path(), &format!("{backup_root}/{rel}"), &mut checked)?;
            }
        }
        planned.push(rel.clone());
    }
    if !unsafe_paths.is_empty() {
        return Err(EngineError::new(
            "UnsafeDestPathError",
            format!(
                "add-harness 거부: 공유 문서 재렌더 대상 경로가 안전하지 않습니다 ({}) — symlink·조상 symlink·repo 밖. 링크를 직접 옮기거나 제거한 뒤 다시 시도하세요(복사 시작 전 중단 — 외부 파일을 건드리지 않습니다).",
                unsafe_paths.join(", ")
            ),
        ));
    }
    Ok(planned)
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
            "(하네스 설정 파일은 `{ADAPTER_CONFIG_ACCEPT_HINT} <경로>` 로 통째로 출하본으로 바꿀 수 있고 원래 파일은 백업된다. {ADAPTER_CONFIG_WINDOWS_HINT})"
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
    use crate::out::{Encoding, Sink};
    use crate::process::{ChildEnv, SystemClock};
    use crate::tempdir::TempDir;
    use pm_core::install_rules::BACKUP_DIR_NAME;
    use std::cell::RefCell;
    use std::io::Write;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;

    const SHARED_DOC: &str = ".project_manager/wiki/pm_role.md";
    const OUTSIDE: &str = "EXTERNAL\n";

    #[derive(Clone, Default)]
    struct Capture(Rc<RefCell<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn memory_out() -> (Out, Capture) {
        let stderr = Capture::default();
        let sink = |capture: Capture| Sink { writer: Box::new(capture), terminal: false, encoding: Encoding::Utf8 };
        (Out::new(sink(Capture::default()), sink(stderr.clone())), stderr)
    }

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

    fn skills() -> Vec<String> {
        vec!["pm-bootstrap".to_string(), "spike-new".to_string()]
    }

    fn contexts(rel: &str, dirs: &[&str]) -> BTreeMap<String, Vec<String>> {
        [(rel.to_string(), dirs.iter().map(|dir| dir.to_string()).collect())].into()
    }

    /// 모델 목록 조회 없이 그리기 한 번.
    fn render(home: &Home, subs: &[(&str, &str)], copied: &[&str], notation: &BTreeMap<String, Vec<String>>, fallback: &[&str]) -> (Result<usize, EngineError>, String) {
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let base = home.root.clone();
        let listing = ListingCtx { listings: RefCell::new(&mut listings), env: &env, base: &base, clock: Arc::new(SystemClock), interrupt: None };
        let child_env: ChildEnv = Vec::new();
        let skill_names = skills();
        let ctx = RenderCtx { home_root: &base, child_env: &child_env, listing: &listing, skill_names: &skill_names };
        let dest = home.pin();
        let copied: Vec<String> = copied.iter().map(|rel| rel.to_string()).collect();
        let fallback: Vec<String> = fallback.iter().map(|dir| dir.to_string()).collect();
        let run = RenderRun { ctx: &ctx, dest: &dest, subs, copied: &copied, notation, fallback: &fallback, conf: &[] };
        let (out, stderr) = memory_out();
        let result = render_managed_files(&run, &out);
        let text = String::from_utf8(stderr.0.borrow().clone()).unwrap();
        (result, text)
    }

    /// 그리기 대상은 `@render` 선언만으로 고른다(확장자 무관, Python `test_render_managed_files_covers_non_md_declared_paths`).
    /// 대상 manifest 에 등재된 추가 하네스 `@render` 도 그린다(Python `test_render_managed_files_covers_added_harness_when_registered`).
    /// 선언 밖 파일은 토큰이 있어도 건드리지 않는다.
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
        let (result, stderr) =
            render(&home, &[("{{PROJECT_NAME}}", "Demo")], &[".codex/agents/pm.toml", ".claude/agents/pm.md", "notes.txt"], &BTreeMap::new(), &[]);
        assert_eq!(result.unwrap(), 2);
        assert_eq!(home.read(".codex/agents/pm.toml"), "name = \"Demo\"\n");
        assert_eq!(home.read(".claude/agents/pm.md"), "# Demo\r\n", "CRLF 그대로");
        assert_eq!(home.read("notes.txt"), "{{PROJECT_NAME}}\n");
        assert_eq!(stderr, "");
    }

    /// 빈 이름은 비운 채 그리지 않고 `RenderLeakError` 와 빈 값 힌트로 멈춘다(Python
    /// `test_import_order_empty_name_leaks_at_render_not_silently_emptied`). 대상 manifest 가 없으면 `FileNotFoundError`(C4).
    #[test]
    fn empty_name_leaks_at_render() {
        let home = Home::new(Some("CLAUDE.md    @render\n"));
        home.write("CLAUDE.md", "# {{PROJECT_NAME}}\n");
        let (result, _) = render(&home, &[("{{PROJECT_NAME}}", "")], &["CLAUDE.md"], &BTreeMap::new(), &[]);
        let error = result.unwrap_err();
        assert_eq!(error.kind, "RenderLeakError");
        assert!(error.detail.contains("{{PROJECT_NAME}}") && error.detail.contains("local.conf `project.name=` 가 빈값이라 미해소"), "{error:?}");
        assert_eq!(home.read("CLAUDE.md"), "# {{PROJECT_NAME}}\n");
        std::fs::remove_file(home.path(MANIFEST_SELF_REL)).unwrap();
        assert_eq!(render(&home, &[], &["CLAUDE.md"], &BTreeMap::new(), &[]).0.unwrap_err().kind, "FileNotFoundError");
    }

    /// manifest 소유자가 없는 인스턴스 wiki 는 설치 하네스 전체 표기로 그리고 표준 오류 한 줄로 알린다. 사라진 복사분은 엔진 오류다(D7).
    #[test]
    fn unowned_wiki_uses_fallback_and_is_loud() {
        let home = Home::new(Some(".claude/agents    @render\n"));
        home.write(".project_manager/wiki/raw/README.md", "`/spike-new` 로 박제\n");
        let (result, stderr) = render(&home, &[], &[".project_manager/wiki/raw/README.md"], &BTreeMap::new(), &["claude_code", "codex"]);
        assert_eq!(result.unwrap(), 1);
        assert_eq!(home.read(".project_manager/wiki/raw/README.md"), "`/spike-new`(claude) / `$spike-new`(codex) 로 박제\n");
        assert_eq!(
            stderr,
            "  ⚠️ manifest 미소유 인스턴스 wiki 1건 — 설치 하네스 전체(claude_code, codex) 표기로 대신 렌더: .project_manager/wiki/raw/README.md\n"
        );
        let (result, _) = render(&home, &[], &[".project_manager/wiki/raw/gone.md"], &BTreeMap::new(), &["codex"]);
        assert_eq!(result.unwrap_err().kind, "FileNotFoundError");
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

    fn plan(home: &Home, contexts: &BTreeMap<String, Vec<String>>, backup: Option<&str>, git_safe: Option<&BTreeSet<String>>) -> Result<Vec<String>, EngineError> {
        shared_notation_rerender_plan(&home.pin(), contexts, &skills(), backup, git_safe)
    }

    /// 다시 그리기 계획 — 바뀌는 공유 문서만 고르고, 없는 경로는 대상이 아니다. git 이 되돌릴 수 있는 문서는 백업 자리를 보지 않는다
    /// (Python `test_shared_docs_are_not_backed_up_when_git_can_restore`). 백업 자리가 막혔으면 쓰기 전 `AncestorConflict`(D10, Python
    /// `test_unbackupable_shared_doc_is_dropped_from_rerender` 를 바꿔 옮김).
    #[test]
    fn rerender_plan_selects_changes_and_checks_backup_place() {
        let home = Home::new(None);
        home.write(SHARED_DOC, "`/pm-bootstrap`\n");
        home.write(".project_manager/wiki/same.md", "글\n");
        let mut contexts = contexts(SHARED_DOC, &["codex", "opencode"]);
        contexts.insert(".project_manager/wiki/same.md".into(), vec!["codex".into(), "opencode".into()]);
        contexts.insert(".project_manager/wiki/absent.md".into(), vec!["codex".into(), "opencode".into()]);
        contexts.insert("CLAUDE.md".into(), vec!["codex".into(), "opencode".into()]);
        assert_eq!(plan(&home, &contexts, None, None).unwrap(), [SHARED_DOC]);
        home.write(BACKUP_DIR_NAME, "not a directory");
        let backup = format!("{BACKUP_DIR_NAME}/2026-01-01");
        let safe: BTreeSet<String> = [SHARED_DOC.to_string()].into();
        assert_eq!(plan(&home, &contexts, Some(&backup), Some(&safe)).unwrap(), [SHARED_DOC]);
        let error = plan(&home, &contexts, Some(&backup), Some(&BTreeSet::new())).unwrap_err();
        assert_eq!(error.kind, "AncestorConflict", "{error:?}");
    }

    /// `..` 탈출 경로는 계획 단계에서 거절하고 밖 파일은 그대로다(Python `test_shared_rerender_plan_rejects_parent_escape`).
    #[test]
    fn rerender_plan_rejects_parent_escape() {
        let home = Home::new(None);
        let error = plan(&home, &contexts(".project_manager/wiki/../../../outside.md", &["codex", "opencode"]), None, None).unwrap_err();
        assert_eq!(error.kind, "UnsafeDestPathError");
        assert!(error.detail.contains("안전하지 않"), "{error:?}");
        assert_eq!(std::fs::read_to_string(&home.outside).unwrap(), OUTSIDE);
    }

    /// 링크·끊긴 링크·FIFO 인 공유 문서는 조용히 건너뛰지 않고 계획 단계에서 거절한다(멈추지 않는다, Python
    /// `test_symlinked_shared_doc_is_rejected_not_silently_skipped`·`test_planned_target_swapped_to_broken_symlink_fails_the_plan`·
    /// `test_plan_preview_refuses_a_fifo_swapped_after_precheck`).
    #[cfg(unix)]
    #[test]
    fn rerender_plan_rejects_links_and_fifos() {
        let missing = |home: &Home| home.outside.parent().unwrap().join("NOT_THERE.md");
        let setups: [(&str, fn(&Home, &std::path::Path)); 3] = [
            ("링크", |home, target| std::os::unix::fs::symlink(target, home.path(SHARED_DOC)).unwrap()),
            ("끊긴 링크", |home, _| std::os::unix::fs::symlink(home.outside.parent().unwrap().join("NOT_THERE.md"), home.path(SHARED_DOC)).unwrap()),
            ("FIFO", |home, _| {
                let status = std::process::Command::new("mkfifo").arg(home.path(SHARED_DOC)).status().unwrap();
                assert!(status.success());
            }),
        ];
        for (name, setup) in setups {
            let home = Home::new(None);
            setup(&home, &home.outside);
            let error = plan(&home, &contexts(SHARED_DOC, &["codex", "opencode"]), None, None).unwrap_err();
            assert_eq!(error.kind, "UnsafeDestPathError", "{name}: {error:?}");
            assert_eq!(std::fs::read_to_string(&home.outside).unwrap(), OUTSIDE, "{name}");
            assert!(!missing(&home).exists(), "{name}");
        }
    }

    /// 미소유 출하 wiki 목록은 출하 파일 표에서 모으고 manifest 소유분은 빠진다(Python
    /// `test_unowned_shipped_wiki_relpaths_exclude_manifest_owned`·`test_production_derives_the_same_unowned_set_as_the_records` 를 바꿔
    /// 옮김, U1-A, git 0회).
    #[test]
    fn unowned_wiki_comes_from_the_shipped_table() {
        let notation = crate::shipped::notation_templates(&["claude_code"]).unwrap();
        let unowned = unowned_shipped_wiki_relpaths(&["claude"], &notation).unwrap();
        assert!(unowned.contains(&".project_manager/wiki/raw/README.md".to_string()), "{unowned:?}");
        assert!(unowned.iter().all(|rel| rel.starts_with(INSTANCE_SHARED_WIKI_PREFIX)));
        for owner in notation.keys() {
            let owner = owner.trim_end_matches('/');
            assert!(!unowned.iter().any(|rel| rel == owner || rel.starts_with(&format!("{owner}/"))), "{owner}");
        }
        assert!(!unowned.iter().any(|rel| rel == SHARED_DOC));
        assert_eq!(unowned_shipped_wiki_relpaths(&["gemini"], &notation).unwrap_err().kind, "ShippedError");
        let contexts = notation_rerender_contexts(&notation, &unowned, &["claude_code".to_string(), "codex".to_string()]);
        assert_eq!(contexts.get(".project_manager/wiki/raw/README.md").unwrap(), &["claude_code", "codex"]);
        assert_eq!(contexts.get(".project_manager/wiki/pm_state.md").unwrap(), &["claude_code", "codex"], "템플릿 산출물");
    }

    /// 그대로 두는 파일 안내 — 없으면 None, 출하본 위치는 빈 폴더 설치 명령으로, 설정 파일이 있으면 받아들이기 안내를 붙인다.
    #[test]
    fn kept_notice_names_files_and_install_commands() {
        assert_eq!(kept_notice_line(&BTreeMap::new()), None);
        let lacking: BTreeMap<String, &'static str> = [("CLAUDE.md".to_string(), "claude_code"), (".codex/config.toml".to_string(), "codex")].into();
        let line = kept_notice_line(&lacking).unwrap();
        assert!(line.starts_with("⚠️  그대로 두는 파일 2개(.codex/config.toml, CLAUDE.md)는"), "{line}");
        assert!(line.contains("빈 폴더에 `pm import --new <빈 폴더> --harness claude` 또는 `pm import --new <빈 폴더> --harness codex` 로 설치하면"), "{line}");
        assert!(line.ends_with("Windows 는 `.\\pm-config.cmd`)."), "{line}");
        let plain = kept_notice_line(&[("CLAUDE.md".to_string(), "claude_code")].into()).unwrap();
        assert!(plain.ends_with("손으로 옮긴다."), "{plain}");
    }
}

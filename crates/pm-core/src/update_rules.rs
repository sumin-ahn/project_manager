//! `pm update` 의 순수 규칙 (R6-06 설계 9장·10장): 출하 파일의 3방향 판정(출하본 new, 출하 파일 기록 base, 홈 파일 dest), 출하에서
//! 빠진 파일의 판정, 계획 manifest 고르기(Python `app/update_manifest.shipped_manifest` 의 고르기와 `_variant_exclusive_paths`), 출력 줄.
//!
//! 판정의 "같음" 은 내용 해시(`adapter_judgment::content_sha256`, UTF-8 이면 CRLF 를 LF 로 접은 뒤의 sha256)가 같음이다(K5). 고르기는 판
//! manifest 글을 인자로 받는다(시험은 합성 판을 넘긴다). 자기 행이 하네스별 판을 가리키지 않는 홈은 거절한다(K9, 출하본에 뿌리 manifest 가
//! 없다). 은퇴 지시와 미등재 판 경고는 옮기지 않는다(C1, C4).

use crate::install_rules::{ADD_HARNESS_ADAPTER, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use crate::manifest_rules::{
    added_harness_manifest_lines, extract_added_harness_block, merge_manifest_texts, parse_manifest_line, parse_manifest_text, path_owned_by,
    source_root_rel, ManifestEntry, MergeManifestError, MergedManifest, ADDED_HARNESS_MANIFEST_BEGIN, ADDED_HARNESS_MANIFEST_END,
    MANIFEST_SELF_REL,
};
use crate::render_rules::CARD_HARNESS_BY_ADAPTER_DIR;
use crate::shipped_rules::{TEMPLATES_DIR, TEMPLATE_MANIFEST_REL};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// 계획 줄의 종류.
pub const KIND_NEW: &str = "new";
pub const KIND_UPDATE: &str = "update";
pub const KIND_RENDER: &str = "render";
pub const KIND_DELETE: &str = "delete";
/// 변경 0 의 끝 줄(Python 글 그대로).
pub const UNCHANGED_LINE: &str = "최신 — 변경 없음.";
/// 카드 폴더 이름과 카드 경로의 성분 수(`<어댑터>/agents/<파일>`).
const CARD_FOLDER: &str = "agents";
const CARD_PATH_PARTS: usize = 3;
/// 다시 실행하라는 안내의 명령 표기.
const RERUN_HINT: &str = "위 해결 방법을 적용한 뒤 `pm update` 를 다시 실행하고 `pm config sync-adapter-config --check`를 통과시켜라.";

/// 사용자 파일을 덮기 전 백업하는 까닭 — 기록과 다르게 고친 엔진 소유 파일(U4 가정 A), 기록이 없는 자리의 파일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupReason {
    UserModified,
    NewlyOwned,
}

/// 경로 하나의 처리 — 그대로, 씀, 백업 뒤 씀, 지움(출하에서 빠졌고 기록과 같음), 놓아줌(빠졌고 사용자가 고침), 잊음(빠졌고 없음).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAction {
    Keep,
    Write,
    BackupThenWrite(BackupReason),
    Delete,
    Release,
    Forget,
}

/// 표 9-1 — 출하 파일(계획에 있는 경로). `base`·`dest` 는 내용 해시, `new_matches_dest` 는 new 와 dest 의 내용 해시가 같음,
/// `per_clone` 은 클론마다 그리는 카드(기록에 없고 다르면 백업 없이 다시 그린다, K4).
pub fn judge_shipped(base: Option<&str>, dest: Option<&str>, new_matches_dest: bool, per_clone: bool) -> FileAction {
    let Some(dest) = dest else { return FileAction::Write };
    if new_matches_dest {
        return FileAction::Keep;
    }
    if per_clone {
        return FileAction::Write;
    }
    match base {
        Some(base) if base == dest => FileAction::Write,
        Some(_) => FileAction::BackupThenWrite(BackupReason::UserModified),
        None => FileAction::BackupThenWrite(BackupReason::NewlyOwned),
    }
}

/// 표 9-2 — 출하에서 빠진 경로(기록에는 있고 계획에는 없음). 기록과 같으면 지우고, 다르면 사용자 파일로 남기고, 없으면 기록만 지운다.
pub fn judge_dropped(base: &str, dest: Option<&str>) -> FileAction {
    match dest {
        None => FileAction::Forget,
        Some(dest) if dest == base => FileAction::Delete,
        Some(_) => FileAction::Release,
    }
}

/// 클론마다 그리는 에이전트 카드인가 — `<어댑터>/agents/<파일>`(점으로 시작하는 파일은 카드가 아니다).
pub fn is_agent_card(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.len() == CARD_PATH_PARTS
        && parts[1] == CARD_FOLDER
        && !parts[2].is_empty()
        && !parts[2].starts_with('.')
        && CARD_HARNESS_BY_ADAPTER_DIR.iter().any(|(dir, _)| *dir == parts[0])
}

/// 고르기 실패 — 자기 행이 하네스별 판을 가리키지 않음(N7), 행이 가리킨 판이 출하본에 없음, 합치기 실패.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectError {
    NotVariant,
    UnknownVariant(String),
    Merge(MergeManifestError),
}

impl fmt::Display for SelectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SelectError::NotVariant => f.write_str("홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않는다"),
            SelectError::UnknownVariant(name) => write!(f, "홈 engine.manifest 가 이 실행 파일에 없는 하네스별 판을 가리킨다: {TEMPLATES_DIR}/{name}"),
            SelectError::Merge(error) => write!(f, "{error}"),
        }
    }
}

/// 판 manifest 원본 경로(`templates/<판>/.project_manager/engine.manifest`)의 판 이름.
fn manifest_variant(source: &str) -> Option<&str> {
    let rest = source.strip_prefix(TEMPLATES_DIR)?.strip_prefix('/')?;
    let (name, tail) = rest.split_once('/')?;
    (tail == TEMPLATE_MANIFEST_REL && !name.is_empty()).then_some(name)
}

/// 판 이름의 하네스(등록 표).
fn harness_of(template_dir: &str) -> Option<&'static str> {
    HARNESS_TEMPLATE_DIRS.iter().find(|(_, dirs)| dirs.contains(&template_dir)).map(|(harness, _)| *harness)
}

/// 홈 manifest 의 자기 행이 가리키는 판 이름. 자기 행이 없거나 판을 가리키지 않으면 N7, 출하본에 없는 판이면 오류다.
pub fn self_variant(home_text: &str, variants: &[(&str, &str)]) -> Result<String, SelectError> {
    let row = parse_manifest_text(home_text).into_iter().find(|row| row.path.replace('\\', "/") == MANIFEST_SELF_REL).ok_or(SelectError::NotVariant)?;
    let source = source_root_rel(&row).replace('\\', "/");
    let name = manifest_variant(&source).ok_or(SelectError::NotVariant)?;
    if !variants.iter().any(|(known, _)| *known == name) {
        return Err(SelectError::UnknownVariant(name.to_string()));
    }
    Ok(name.to_string())
}

/// 계획 manifest — 깔린 하네스(설치 기록)의 판(`installed`, 등록 차례)을 합친다. 첫 판은 홈 자기 행의 판이고, 그 판이 깔린 하네스의 것이
/// 아니면 `installed` 의 처음이다. 홈의 추가 하네스 구획에 오른 판은 그 판 manifest 로 구획을 다시 만들고(핵심이 가진 경로는 뺀다),
/// 나머지는 핵심 합집합이다. 홈 행의 글은 계획에 쓰지 않는다. `variants` 는 (판 이름, 판 manifest 글)이다.
pub fn select_plan_manifest(home_text: &str, installed: &[&str], variants: &[(&str, &str)]) -> Result<MergedManifest, SelectError> {
    let own = self_variant(home_text, variants)?;
    let parsed = |name: &str| -> Result<(&str, Vec<ManifestEntry>), SelectError> {
        let (_, text) = variants.iter().find(|(known, _)| *known == name).ok_or_else(|| SelectError::UnknownVariant(name.to_string()))?;
        Ok((text, parse_manifest_text(text)))
    };
    let first = installed.iter().copied().find(|name| *name == own).or(installed.first().copied());
    let first_paths = match first {
        Some(name) => manifest_paths(&parsed(name)?.1),
        None => BTreeSet::new(),
    };
    let block = parse_manifest_text(&extract_added_harness_block(home_text).unwrap_or_default());
    let block: BTreeSet<String> = manifest_paths(&block).difference(&first_paths).cloned().collect();
    let mut core = Vec::new();
    let mut added = Vec::new();
    for name in first.into_iter().chain(installed.iter().copied().filter(|name| Some(*name) != first)) {
        let (text, entries) = parsed(name)?;
        if Some(name) != first && !manifest_paths(&entries).is_disjoint(&block) {
            added.push((name, entries));
        } else {
            core.push((name, text));
        }
    }
    let merged = merge_manifest_texts(&core).map_err(SelectError::Merge)?;
    let core_paths = manifest_paths(&merged.entries);
    let core_list: Vec<&str> = core_paths.iter().map(String::as_str).collect();
    let mut lines: BTreeMap<String, String> = BTreeMap::new();
    for (name, entries) in &added {
        let (_, adapter_dirs, root_doc) = harness_of(name)
            .and_then(|harness| ADD_HARNESS_ADAPTER.iter().find(|(known, _, _)| *known == harness))
            .ok_or_else(|| SelectError::UnknownVariant(name.to_string()))?;
        for line in added_harness_manifest_lines(entries, adapter_dirs, root_doc, &core_paths) {
            let path = line.split_whitespace().next().unwrap_or("").to_string();
            if !path_owned_by(&path, &core_list) {
                lines.entry(path).or_insert(line);
            }
        }
    }
    if lines.is_empty() {
        return Ok(merged);
    }
    let block: Vec<&str> = lines.values().map(String::as_str).collect();
    let text = format!("{}\n\n{ADDED_HARNESS_MANIFEST_BEGIN}\n{}\n{ADDED_HARNESS_MANIFEST_END}\n", merged.text.trim_end_matches('\n'), block.join("\n"));
    let mut entries = merged.entries;
    entries.extend(block.iter().filter_map(|line| parse_manifest_line(line)));
    Ok(MergedManifest { entries, text, conflicts: merged.conflicts })
}

/// 항목 경로 집합(`\` 를 `/` 로).
fn manifest_paths(entries: &[ManifestEntry]) -> BTreeSet<String> {
    entries.iter().map(|entry| entry.path.replace('\\', "/")).collect()
}

// ── 출력 줄 (10장) ──

/// 계획 줄 `  [{종류}] {경로}`.
pub fn plan_line(kind: &str, shown: &str) -> String {
    format!("  [{kind}] {shown}")
}

/// 이름 목록 줄(`    - {경로}`)을 머리 줄 뒤에 붙인다. 목록이 비면 줄 없음.
fn listed(head: String, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    std::iter::once(head).chain(paths.iter().map(|path| format!("    - {path}"))).collect()
}

/// N1 — 사용자가 고친 엔진 소유 파일을 백업 뒤 덮는다는 알림(U4 가정 A).
pub fn user_modified_lines(paths: &[String]) -> Vec<String> {
    listed(
        format!(
            "→ 사용자가 고친 엔진 소유 파일 {}개는 백업한 뒤 출하본으로 덮는다(git 이 추적하고 바뀌지 않은 파일은 git 으로 되돌릴 수 있어 백업하지 않는다):",
            paths.len()
        ),
        paths,
    )
}

/// N2 — 출하본에서 빠졌지만 사용자가 고쳐 남기는 파일(K2).
pub fn released_lines(paths: &[String]) -> Vec<String> {
    listed(format!("→ 출하본에서 빠진 파일 {}개는 사용자가 고쳐 지우지 않고 관리에서 뺀다:", paths.len()), paths)
}

/// 미리보기 끝 줄(계획 줄이 하나 이상일 때만).
pub fn dry_run_line(count: usize) -> String {
    format!("[dry-run] {count} 파일 변경 예정 (적용 안 함).")
}

/// 쓰기 끝 줄.
pub fn synced_line(count: usize) -> String {
    format!("✓ {count} 파일 동기화")
}

/// `--changes` 머리 줄(P4).
pub fn changes_header(count: usize) -> String {
    let shown = if count == 0 { "없음".to_string() } else { format!("{count}개") };
    format!("출하본 차이(홈 ↔ 이 실행 파일의 출하본): {shown}")
}

/// 백업 줄.
pub fn backup_line(rel: &str, written: &str) -> String {
    format!("  백업: {rel} → {written}")
}

/// 합집합 표지 충돌 경고(표준 오류).
pub fn conflict_warning(conflicts: &[String]) -> String {
    format!("경고: 선택 manifest 중복 경로의 마커/@source 불일치 — 선언 순서상 첫 하네스별 판을 우선함 ({}건): {}", conflicts.len(), conflicts.join(", "))
}

/// 안전하지 않은 출하 파일 자리 — 거절 글마다 한 줄(R6-02 거절 글).
pub fn unsafe_place_lines(refusals: &[String]) -> Vec<String> {
    let mut lines = vec!["[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:".to_string()];
    lines.extend(refusals.iter().map(|refusal| format!("    {refusal}")));
    lines.push("  고친 뒤 pm update 를 다시 실행하십시오.".to_string());
    lines
}

/// 그리기 실패(Python `update_cmd.main` 글 그대로).
pub fn render_failure_line(error: &str) -> String {
    format!("[중단] 갱신을 마치지 못했습니다: {error} 고친 뒤 pm update 를 다시 실행하십시오.")
}

/// N5 — 홈 manifest 없음.
pub fn manifest_missing_line(shown: &str) -> String {
    format!("[중단] 홈에 .project_manager/engine.manifest 가 없어 설치된 하네스별 판을 알 수 없다: {shown}")
}

/// N6 — 설치 기록 없음.
pub fn receipt_missing_line(shown: &str) -> String {
    format!("[중단] {}", receipt_missing_text(shown))
}

/// 설치 기록 없음의 글(`[중단]` 뒤) — 되살리는 방법을 함께 적는다.
pub fn receipt_missing_text(shown: &str) -> String {
    format!(
        "홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: {shown}. git 이 추적하는 파일이므로 사용자가 터미널에서 git 으로 되살린 뒤 같은 명령을 다시 실행한다 (예: git checkout HEAD -- .project_manager/install.json). 1.x 에서 올리다 멈춘 홈이면 pm update 를 다시 실행한다"
    )
}

/// 설치 기록에 등록되지 않은 하네스 이름이 있음 — 그 하네스를 뺀 것으로 보고 기록을 새로 쓰거나 파일을 지우지 않게 명령 전체를 멈춘다.
pub fn unregistered_harness_line(names: &[String], shown_receipt: &str) -> String {
    format!(
        "[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: {}. {shown_receipt} 의 `harnesses` 를 고친 뒤 같은 명령을 다시 실행한다 (쓸 수 있는 이름: {})",
        names.join(", "),
        REGISTERED_HARNESSES.join(", ")
    )
}

/// N7 — 자기 행이 하네스별 판을 가리키지 않음.
pub fn not_variant_line(shown: &str) -> String {
    format!("[중단] 홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않아 이 실행 파일의 출하본으로 맞출 수 없다: {shown}")
}

/// managed 어댑터 설정이 수렴하지 않은 끝 줄 — 쓴 파일 수가 0 이면 변경 0 글.
pub fn unconverged_line(written: usize) -> String {
    if written == 0 {
        format!("[중단] 엔진 manifest 변경은 0건이지만 managed 어댑터 config가 아직 일치하지 않는다 — {RERUN_HINT}")
    } else {
        format!("[중단] 엔진 파일 {written}건은 적용됐지만 managed 어댑터 config가 아직 일치하지 않는다 — {RERUN_HINT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest_rules::manifest_entry_line;

    const SELF_ROW: &str = ".project_manager/engine.manifest";

    fn variant(name: &str, rows: &[&str]) -> String {
        let mut text = format!("# {name}\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        text.push_str(&format!("{SELF_ROW}    @source=templates/{name}/.project_manager/engine.manifest\n"));
        text
    }

    fn paths(plan: &MergedManifest) -> Vec<String> {
        plan.entries.iter().map(manifest_entry_line).collect()
    }

    /// 표 9-1 다섯 행 × 카드 여부, 표 9-2 세 행, 카드 판정, 고르기(합성 판: 자기 행·덮이지 않은 행·고유 경로·구획 다시 만들기·다른 판 섞임
    /// 없음·충돌·N7), 줄 바이트(Python `test_shipped_manifest_*`·`test_selected_manifest_order_*`·`test_bare_self_prop_copy_follows_root_and_named_variants`
    /// 바꿔 옮김 꼴).
    #[test]
    fn judgments_selection_and_lines() {
        use BackupReason::*;
        use FileAction::*;
        for per_clone in [false, true] {
            assert_eq!(judge_shipped(Some("b"), None, false, per_clone), Write);
            assert_eq!(judge_shipped(None, None, false, per_clone), Write);
            assert_eq!(judge_shipped(Some("b"), Some("d"), true, per_clone), Keep);
            assert_eq!(judge_shipped(None, Some("d"), true, per_clone), Keep);
            assert_eq!(judge_shipped(Some("d"), Some("d"), false, per_clone), Write);
            let edited = judge_shipped(Some("b"), Some("d"), false, per_clone);
            let unrecorded = judge_shipped(None, Some("d"), false, per_clone);
            if per_clone {
                assert_eq!((edited, unrecorded), (Write, Write));
            } else {
                assert_eq!((edited, unrecorded), (BackupThenWrite(UserModified), BackupThenWrite(NewlyOwned)));
            }
        }
        assert_eq!(judge_dropped("b", None), Forget);
        assert_eq!(judge_dropped("b", Some("b")), Delete);
        assert_eq!(judge_dropped("b", Some("d")), Release);
        for (rel, card) in [
            (".claude/agents/developer.md", true),
            (".codex/agents/developer.toml", true),
            (".opencode/agents/pm.md", true),
            (".claude/agents/.gitignore", false),
            (".claude/skills/pm-x/SKILL.md", false),
            (".claude/agents/sub/x.md", false),
            (".other/agents/x.md", false),
            ("agents/x.md", false),
        ] {
            assert_eq!(is_agent_card(rel), card, "{rel}");
        }

        let first = variant("first", &["shared.md", "first-only    @render", ".first/agents    @render"]);
        let second = variant("second", &["shared.md", "second-only", ".second/tool.py    @source=templates/second/.second/tool.py"]);
        let variants = [("first", first.as_str()), ("second", second.as_str())];
        let own = |name: &str| format!("{SELF_ROW}    @source=templates/{name}/.project_manager/engine.manifest\n");
        // 깔린 판 하나 — 그 판 글 그대로. 홈에 다른 판의 행이 있어도 섞이지 않는다.
        let only_first = select_plan_manifest(&format!("{}second-only\n", own("first")), &["first"], &variants).unwrap();
        assert_eq!(only_first.text, first);
        assert!(paths(&only_first).iter().all(|line| !line.contains("second")), "{:?}", paths(&only_first));
        // 깔린 판은 홈 행이 없어도 더한다. 첫 판은 자기 행의 판이다.
        let both = select_plan_manifest(&own("second"), &["first", "second"], &variants).unwrap();
        assert!(both.text.starts_with(&second) && both.text.contains("# ── 선택한 하네스별 판 합집합: first (pm import/pm update 생성) ──\nfirst-only    @render\n"));
        // 자기 행의 판이 깔린 하네스의 것이 아니면(하네스를 뺀 홈) 깔린 첫 판이 첫 판이다.
        let removed = select_plan_manifest(&own("first"), &["second"], &variants).unwrap();
        assert_eq!(removed.text, second);
        // 깔린 판이 없으면 합칠 것이 없다는 오류다.
        assert_eq!(select_plan_manifest(&own("first"), &[], &variants), Err(SelectError::Merge(MergeManifestError::Empty)));
        // 추가 하네스 구획: 구획 행이 가리키는 판 manifest 로 다시 만들고 홈 사본의 줄은 쓰지 않는다. 핵심이 가진 경로는 뺀다.
        let claude = variant("claude_code", &["shared.md", ".claude/agents    @render", ".claude/ctx.py    @source=templates/claude_code/.claude/ctx.py", "wiki/x.md"]);
        let codex = variant("codex", &["shared.md", ".codex/agents    @render @source=templates/codex/.codex/agents", "wiki/x.md"]);
        let real = [("claude_code", claude.as_str()), ("codex", codex.as_str())];
        let home = format!(
            "{SELF_ROW}    @source=templates/codex/.project_manager/engine.manifest\n\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.claude/agents    @render @target-owned\n.claude/stale.md    @target-owned\n{ADDED_HARNESS_MANIFEST_END}\n"
        );
        let plan = select_plan_manifest(&home, &["claude_code", "codex"], &real).unwrap();
        assert!(plan.text.ends_with(&format!(
            "\n\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.claude/agents    @render    @target-owned\n.claude/ctx.py    @target-owned    @source=templates/claude_code/.claude/ctx.py\n{ADDED_HARNESS_MANIFEST_END}\n"
        )), "{}", plan.text);
        assert!(!plan.text.contains("stale") && !plan.text.contains("wiki/x.md    @target-owned"));
        assert_eq!(plan.entries.last().map(|entry| entry.path.as_str()), Some(".claude/ctx.py"));
        // 충돌 목록은 합집합 표지 차이다.
        let marked = variant("second", &["shared.md    @render", "second-only"]);
        let conflicted = select_plan_manifest(
            &own("first"),
            &["first", "second"],
            &[("first", first.as_str()), ("second", marked.as_str())],
        )
        .unwrap();
        assert_eq!(conflicted.conflicts, ["shared.md"]);
        // N7: 자기 행 없음, `@source` 없음(공개 제품 뿌리 manifest 꼴), 판이 아닌 원본. 없는 판은 따로.
        for home in ["shared.md\n", &format!("{SELF_ROW}\nfirst-only\n"), &format!("{SELF_ROW}    @source=.project_manager/engine.manifest\n")] {
            assert_eq!(select_plan_manifest(home, &["first"], &variants), Err(SelectError::NotVariant), "{home}");
        }
        assert_eq!(
            select_plan_manifest(&own("nope"), &["first"], &variants),
            Err(SelectError::UnknownVariant("nope".into()))
        );

        // 줄 바이트.
        assert_eq!(plan_line(KIND_RENDER, ".claude/agents/a.md"), "  [render] .claude/agents/a.md");
        assert_eq!(
            user_modified_lines(&["a.md".into()]),
            ["→ 사용자가 고친 엔진 소유 파일 1개는 백업한 뒤 출하본으로 덮는다(git 이 추적하고 바뀌지 않은 파일은 git 으로 되돌릴 수 있어 백업하지 않는다):", "    - a.md"]
        );
        assert_eq!(released_lines(&["b.md".into()]), ["→ 출하본에서 빠진 파일 1개는 사용자가 고쳐 지우지 않고 관리에서 뺀다:", "    - b.md"]);
        assert!(user_modified_lines(&[]).is_empty() && released_lines(&[]).is_empty());
        assert_eq!(dry_run_line(5), "[dry-run] 5 파일 변경 예정 (적용 안 함).");
        assert_eq!(synced_line(3), "✓ 3 파일 동기화");
        assert_eq!(changes_header(0), "출하본 차이(홈 ↔ 이 실행 파일의 출하본): 없음");
        assert_eq!(changes_header(2), "출하본 차이(홈 ↔ 이 실행 파일의 출하본): 2개");
        assert_eq!(backup_line("a.md", ".pm_import_backups/d/a.md"), "  백업: a.md → .pm_import_backups/d/a.md");
        assert_eq!(conflict_warning(&["a".into(), "b".into()]), "경고: 선택 manifest 중복 경로의 마커/@source 불일치 — 선언 순서상 첫 하네스별 판을 우선함 (2건): a, b");
        assert_eq!(unsafe_place_lines(&["x".into()]), ["[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:", "    x", "  고친 뒤 pm update 를 다시 실행하십시오."]);
        assert_eq!(render_failure_line("누출."), "[중단] 갱신을 마치지 못했습니다: 누출. 고친 뒤 pm update 를 다시 실행하십시오.");
        assert_eq!(manifest_missing_line("/h"), "[중단] 홈에 .project_manager/engine.manifest 가 없어 설치된 하네스별 판을 알 수 없다: /h");
        assert_eq!(receipt_missing_line("/h"), "[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: /h. git 이 추적하는 파일이므로 사용자가 터미널에서 git 으로 되살린 뒤 같은 명령을 다시 실행한다 (예: git checkout HEAD -- .project_manager/install.json). 1.x 에서 올리다 멈춘 홈이면 pm update 를 다시 실행한다");
        assert_eq!(not_variant_line("/h/m"), "[중단] 홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않아 이 실행 파일의 출하본으로 맞출 수 없다: /h/m");
        assert!(unconverged_line(0).starts_with("[중단] 엔진 manifest 변경은 0건이지만 managed 어댑터 config가 아직 일치하지 않는다 — 위 해결 방법을"));
        assert!(unconverged_line(2).starts_with("[중단] 엔진 파일 2건은 적용됐지만 managed 어댑터 config가"));
    }
}

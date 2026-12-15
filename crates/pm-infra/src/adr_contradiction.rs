//! 결정 개정 뒤 남은 모순 lint (Python `app/adr_contradiction.py` 의 범위 모으기·발췌·프롬프트·안내).
//!
//! 개정 대상 ADR 을 wikilink 로 가리키는 문서를 모으고 LLM 에 줄 프롬프트와 사람이 읽는 안내를 만든다. LLM 은 부르지 않는다(LLM 실행
//! 갈래와 후보 읽기는 옮기지 않음, 5단계 결정 P6). Python 판과 다른 곳: 범위 파일의 읽기 실패는 폴더·없음만 건너뛰고 나머지는 엔진
//! 오류이고(다른 동작 7), 재생성 명령 표기가 `pm adr contradiction-lint` 다(다른 동작 15).

use crate::fs::{is_absent, read_text, FsError};
use crate::paths::{display, resolve_lenient};
use crate::wikilink_lint::collect_wikilink_files;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::wikilink_rules::wikilink_re;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 개정 대상을 가리키는 문서 하나 — 홈 기준 경로(`/`), 맞은 대상 ID, LLM 대조용 발췌, 참조 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeHit {
    pub path: String,
    pub matched_ids: Vec<String>,
    pub excerpt: String,
    pub ref_lines: Vec<String>,
}

/// 이 줄 수 이하인 파일은 통째로 발췌한다.
const WHOLE_FILE_LINE_CAP: usize = 200;
/// 큰 파일에서 참조 줄 앞뒤로 남기는 줄 수.
const EXCERPT_CONTEXT_LINES: usize = 15;
/// 큰 파일 발췌의 줄 수 상한.
const MAX_EXCERPT_LINES: usize = 200;
/// 생략 자리 표지.
const EXCERPT_GAP: &str = "  … (생략) …";
/// LLM 출력 계약의 "후보 없음" 낱말.
pub const NO_CONTRADICTIONS: &str = "NO_CONTRADICTIONS";

fn adr_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\AADR-([0-9]+)\z").expect("고정 정규식"))
}

/// `_adr_num(name)` — wikilink 이름(앞뒤 공백 뗌)이 `ADR-<숫자>`(대문자만)면 번호.
fn adr_num(name: &str) -> Option<u64> {
    adr_name_re().captures(py_strip(name)).and_then(|found| found[1].parse().ok())
}

fn title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^title:\s*(.+)$").expect("고정 정규식"))
}

/// `_load_adr` 의 제목 — 여러 줄 모드 `^title:\s*(.+)$` 첫 맞음을 앞뒤 공백·`'`·`"` 를 떼어(없으면 빈 글).
pub fn adr_title(text: &str) -> String {
    title_re().captures(text).map(|found| py_strip(&found[1]).trim_matches(['\'', '"']).to_string()).unwrap_or_default()
}

/// `_default_scope_files(home)` — wikilink lint 의 대상 파일 차례(폴더는 뺀다). 열거 실패는 엔진 오류다(Python 은 빈 목록).
pub fn default_scope_files(home: &Home) -> Result<Vec<PathBuf>, EngineError> {
    Ok(collect_wikilink_files(home)?.into_iter().filter(|hit| !hit.is_dir).map(|hit| hit.path).collect())
}

/// `_build_excerpt(file_lines, ref_idxs)` — 200줄 이하는 전체, 넘으면 참조 줄 ±15줄 창을 합쳐 앞 200줄, 끊긴 자리와 끝에 표지.
pub fn build_excerpt(lines: &[&str], ref_idxs: &[usize]) -> String {
    let count = lines.len();
    if count <= WHOLE_FILE_LINE_CAP {
        return lines.join("\n");
    }
    let mut keep: BTreeSet<usize> = BTreeSet::new();
    for &index in ref_idxs {
        keep.extend(index.saturating_sub(EXCERPT_CONTEXT_LINES)..count.min(index + EXCERPT_CONTEXT_LINES + 1));
    }
    let ordered: Vec<usize> = keep.into_iter().take(MAX_EXCERPT_LINES).collect();
    let mut out: Vec<&str> = Vec::new();
    let mut previous: Option<usize> = None;
    for &index in &ordered {
        if previous.is_some_and(|before| index != before + 1) {
            out.push(EXCERPT_GAP);
        }
        out.push(lines[index]);
        previous = Some(index);
    }
    if ordered.last().is_some_and(|&last| last < count - 1) {
        out.push(EXCERPT_GAP);
    }
    out.join("\n")
}

/// 범위 파일 글. 없음·폴더(목록을 만든 뒤 사라지거나 바뀐 항목)는 None, 그 밖의 OS 오류와 UTF-8 아님은 엔진 오류.
fn read_scope_file(path: &Path) -> Result<Option<String>, EngineError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if is_absent(&error) || error.kind() == std::io::ErrorKind::IsADirectory => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// 홈 뿌리 기준 상대 경로(`/`). 뿌리 밖이면 경로 그대로(`\` 는 `/`).
fn scope_path(base: &Path, path: &Path) -> Result<String, EngineError> {
    let resolved = resolve_lenient(path)?;
    let root = resolve_lenient(base)?;
    let shown = match resolved.strip_prefix(&root) {
        Ok(relative) => display(relative),
        Err(_) => display(path),
    };
    Ok(shown.replace('\\', "/"))
}

/// `collect_reference_scope(home, target_ids, files, repo=)` — 대상 번호를 `[[ADR-N]]` 로 가리키는 파일들(경로 글 순).
pub fn collect_reference_scope(base: &Path, targets: &[u64], files: &[PathBuf]) -> Result<Vec<ScopeHit>, EngineError> {
    let targets: BTreeSet<u64> = targets.iter().copied().collect();
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let mut hits = Vec::new();
    for path in files {
        let Some(text) = read_scope_file(path)? else { continue };
        let lines = py_splitlines(&text, false);
        let mut matched: BTreeSet<u64> = BTreeSet::new();
        let mut ref_idxs = Vec::new();
        let mut ref_lines: Vec<String> = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let mut line_hit = false;
            for found in wikilink_re().captures_iter(line) {
                if let Some(number) = adr_num(&found[1]).filter(|number| targets.contains(number)) {
                    matched.insert(number);
                    line_hit = true;
                }
            }
            if line_hit {
                ref_idxs.push(index);
                let snippet = py_strip(line);
                if !snippet.is_empty() && !ref_lines.iter().any(|known| known == snippet) {
                    ref_lines.push(snippet.to_string());
                }
            }
        }
        if !matched.is_empty() {
            hits.push(ScopeHit {
                path: scope_path(base, path)?,
                matched_ids: matched.iter().map(|number| format!("ADR-{number:04}")).collect(),
                excerpt: build_excerpt(&lines, &ref_idxs),
                ref_lines,
            });
        }
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(hits)
}

/// `build_prompt(...)` — 새 결정, 범위 문서 발췌, 출력 계약.
pub fn build_prompt(new_adr_id: &str, title: &str, text: &str, scope: &[ScopeHit]) -> String {
    let mut lines: Vec<String> = vec![
        "당신은 결정(ADR) 개정 직후의 **남은 모순 서술**을 찾는 검토자다. 방금 아래 결정이 발행/개정됐다.".into(),
        "옛 결정을 전제로 쓰인 다른 문서의 서술이 이 새 결정과 **모순되게 남았는지** 후보를 찾아라.".into(),
        "판정은 사람이 하므로 확실치 않아도 후보로 제시하라(오탐은 사람이 거른다).".into(),
        String::new(),
        format!("## 새 결정 — {new_adr_id}: {title}"),
        String::new(),
        py_strip(text).to_string(),
        String::new(),
        "## 개정 대상을 참조하는 문서 (이 범위만 대조·남은 모순은 참조 줄이 아닌 다른 문단일 수 있다)".into(),
        String::new(),
    ];
    for hit in scope {
        lines.push(format!("### {}  (참조: {})", hit.path, hit.matched_ids.join(", ")));
        if !hit.ref_lines.is_empty() {
            lines.push(format!("참조 지점: {}", hit.ref_lines.join("; ")));
        }
        lines.push(String::new());
        lines.push(py_strip(&hit.excerpt).to_string());
        lines.push(String::new());
    }
    lines.extend([
        "## 출력".into(),
        String::new(),
        "각 문서 excerpt 전체를 새 결정과 대조하라(참조 줄뿐 아니라 다른 문단·절의 남은 모순도 찾아라).".into(),
        "모순 후보를 다음 형식으로 한 줄씩 출력하라:".into(),
        "  - [<파일경로>] <옛 결정을 전제로 남은 서술> — <새 결정과 어떻게 모순되나>".into(),
        format!("모순 후보가 하나도 없으면 정확히 `{NO_CONTRADICTIONS}` 한 줄만 출력하라."),
    ]);
    lines.join("\n")
}

/// `format_advisory(...)` 의 LLM 을 부르지 않는 갈래 — 범위가 없으면 한 줄, 있으면 머리·문서 줄·안내·재생성 명령.
pub fn format_advisory(new_adr_id: &str, target_ids: &[String], scope: &[ScopeHit]) -> String {
    let tids = target_ids.join(", ");
    if scope.is_empty() {
        return format!("[모순 lint] {new_adr_id} 개정 대상({tids})을 참조하는 문서가 없음 — 남은 모순 스코프 없음.");
    }
    let mut lines = vec![format!(
        "[모순 lint] {new_adr_id} 가 개정한 결정({tids})을 참조하는 문서 {}개 — 새 결정과 모순되는 남은 서술이 있는지 대조하라(판정=사람·차단 아님):",
        scope.len()
    )];
    for hit in scope {
        lines.push(format!("  · {}  (참조: {})", hit.path, hit.matched_ids.join(", ")));
    }
    let flags: Vec<String> = target_ids.iter().map(|target| format!("--amends {target}")).collect();
    lines.push("  탐지 = LLM(기본 dry·미호출). 위 문서를 새 결정과 대조해 남은 모순을 확인하라.".into());
    lines.push(format!("  프롬프트 재생성: pm adr contradiction-lint --new-adr {new_adr_id} {} --show-prompt", flags.join(" ")));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    //! Python `test_contradiction_lint.py` 의 단위 시험(50~253행, LLM 실행 갈래 넷은 옮기지 않음).
    use super::*;
    use crate::tempdir::TempDir;

    struct Docs {
        dir: TempDir,
    }

    impl Docs {
        fn new() -> Docs {
            Docs { dir: TempDir::new() }
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = name.split('/').fold(self.dir.path().to_path_buf(), |path, part| path.join(part));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        fn scope(&self, targets: &[u64], files: &[PathBuf]) -> Vec<ScopeHit> {
            collect_reference_scope(self.dir.path(), targets, files).unwrap()
        }
    }

    fn paths(hits: &[ScopeHit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.path.as_str()).collect()
    }

    /// `test_collect_scope_only_referencing_files` — 대상을 가리키는 파일만, 경로는 홈 기준 `/`.
    #[test]
    fn collect_scope_only_referencing_files() {
        let docs = Docs::new();
        let a = docs.write("wiki/a.md", "앞\n이 문서는 [[ADR-0061]] 을 따른다.\n뒤\n");
        let b = docs.write("wiki/b.md", "[[ADR-0099]] 만\n");
        let c = docs.write("c.md", "참조 없음\n");
        let hits = docs.scope(&[61], &[a, b, c]);
        assert_eq!(paths(&hits), ["wiki/a.md"]);
        assert_eq!(hits[0].matched_ids, ["ADR-0061"]);
        assert_eq!(hits[0].ref_lines, ["이 문서는 [[ADR-0061]] 을 따른다."]);
        assert_eq!(hits[0].excerpt, "앞\n이 문서는 [[ADR-0061]] 을 따른다.\n뒤");
    }

    /// `test_collect_scope_excerpt_spans_separated_sections` — 작은 파일은 다른 절까지 통째로.
    #[test]
    fn collect_scope_excerpt_spans_separated_sections() {
        let docs = Docs::new();
        let text = "## 절 1\n[[ADR-0061]] 참조\n\n## 절 2\n옛 결정 전제 서술\n";
        let a = docs.write("a.md", text);
        let hits = docs.scope(&[61], &[a]);
        assert_eq!(hits[0].excerpt, text.trim_end());
        assert!(hits[0].excerpt.contains("옛 결정 전제 서술"));
    }

    /// `test_collect_scope_large_file_windows_around_reference` — 201줄 파일은 참조 ±15줄 창과 생략 표지.
    #[test]
    fn collect_scope_large_file_windows_around_reference() {
        let docs = Docs::new();
        let mut lines: Vec<String> = (0..201).map(|n| format!("줄 {n}")).collect();
        lines[100] = "[[ADR-0061]] 여기".into();
        let a = docs.write("big.md", &(lines.join("\n") + "\n"));
        let excerpt = docs.scope(&[61], &[a])[0].excerpt.clone();
        let excerpt_lines: Vec<&str> = excerpt.split('\n').collect();
        // 앞쪽 생략은 표지 없이 창의 첫 줄부터, 끝쪽 생략은 표지 하나.
        assert_eq!(excerpt_lines.len(), 31 + 1);
        assert_eq!((excerpt_lines[0], excerpt_lines[30], excerpt_lines[31]), ("줄 85", "줄 115", EXCERPT_GAP));
        assert!(!excerpt.contains("줄 84\n") && !excerpt.contains("줄 116"));
    }

    /// `test_collect_scope_id_normalization` — 앞 0 무관, 별칭 꼴, 소문자 `adr-` 는 맞지 않음.
    #[test]
    fn collect_scope_id_normalization() {
        let docs = Docs::new();
        let a = docs.write("a.md", "[[ADR-61]]\n");
        let b = docs.write("b.md", "[[ADR-001|별칭]] [[ADR-0061 ]]\n");
        let c = docs.write("c.md", "[[adr-61]] [[ADR-061x]]\n");
        let hits = docs.scope(&[61, 1], &[a, b, c]);
        assert_eq!(paths(&hits), ["a.md", "b.md"]);
        assert_eq!(hits[1].matched_ids, ["ADR-0001", "ADR-0061"]);
    }

    /// `test_collect_scope_multiple_targets_and_refline_dedup` — 같은 참조 줄은 한 번.
    #[test]
    fn collect_scope_multiple_targets_and_refline_dedup() {
        let docs = Docs::new();
        let a = docs.write("a.md", "[[ADR-0001]] 와 [[ADR-0002]]\n  [[ADR-0001]] 와 [[ADR-0002]]  \n다른 [[ADR-0002]]\n");
        let hits = docs.scope(&[1, 2], &[a]);
        assert_eq!(hits[0].matched_ids, ["ADR-0001", "ADR-0002"]);
        assert_eq!(hits[0].ref_lines, ["[[ADR-0001]] 와 [[ADR-0002]]", "다른 [[ADR-0002]]"]);
    }

    /// `test_collect_scope_empty_targets_returns_empty`.
    #[test]
    fn collect_scope_empty_targets_returns_empty() {
        let docs = Docs::new();
        let a = docs.write("a.md", "[[ADR-0001]]\n");
        assert!(docs.scope(&[], &[a]).is_empty());
    }

    /// `test_collect_scope_sorted_by_path` — 경로 글 순.
    #[test]
    fn collect_scope_sorted_by_path() {
        let docs = Docs::new();
        let files: Vec<PathBuf> = ["z.md", "a/b.md", "m.md"].iter().map(|name| docs.write(name, "[[ADR-0001]]\n")).collect();
        assert_eq!(paths(&docs.scope(&[1], &files)), ["a/b.md", "m.md", "z.md"]);
    }

    /// 다른 동작 7 — 없는 파일은 건너뛰고 UTF-8 아닌 파일은 엔진 오류(Python 은 traceback). 폴더는 Unix 에서 `IsADirectoryError` 라
    /// 건너뛰고, Windows 는 폴더 열기가 `PermissionError` 라 엔진 오류다(Python 은 `OSError` 를 모두 건너뛴다).
    #[test]
    fn unreadable_scope_file_is_engine_error() {
        let docs = Docs::new();
        let gone = docs.dir.path().join("gone.md");
        let folder = docs.dir.path().join("folder.md");
        std::fs::create_dir(&folder).unwrap();
        let a = docs.write("a.md", "[[ADR-0001]]\n");
        assert_eq!(paths(&docs.scope(&[1], &[gone, a.clone()])), ["a.md"]);
        let with_folder = collect_reference_scope(docs.dir.path(), &[1], &[folder, a.clone()]);
        if cfg!(windows) {
            assert_eq!(with_folder.unwrap_err().kind, "PermissionError");
        } else {
            assert_eq!(paths(&with_folder.unwrap()), ["a.md"]);
        }
        let bad = docs.dir.path().join("bad.md");
        std::fs::write(&bad, b"[[ADR-0001]] \xff\n").unwrap();
        let error = collect_reference_scope(docs.dir.path(), &[1], &[a, bad]).unwrap_err();
        assert_eq!(error.kind, "UnicodeDecodeError");
    }

    /// 홈 밖 파일은 경로 그대로.
    #[test]
    fn outside_base_keeps_path() {
        let docs = Docs::new();
        let other = TempDir::new();
        let path = other.path().join("x.md");
        std::fs::write(&path, "[[ADR-0001]]\n").unwrap();
        assert_eq!(docs.scope(&[1], &[path.clone()])[0].path, display(&path).replace('\\', "/"));
    }

    fn hit(path: &str) -> ScopeHit {
        ScopeHit { path: path.into(), matched_ids: vec!["ADR-0061".into()], excerpt: "  발췌 본문\n".into(), ref_lines: vec!["[[ADR-0061]] 줄".into()] }
    }

    /// `test_build_prompt_contains_decision_scope_and_contract`.
    #[test]
    fn build_prompt_contains_decision_scope_and_contract() {
        let prompt = build_prompt("ADR-0062", "새 결정", "\n본문\n", &[hit("wiki/a.md")]);
        assert!(prompt.contains("\n## 새 결정 — ADR-0062: 새 결정\n\n본문\n\n## 개정 대상을 참조하는 문서"), "{prompt}");
        assert!(prompt.contains("\n### wiki/a.md  (참조: ADR-0061)\n참조 지점: [[ADR-0061]] 줄\n\n발췌 본문\n\n## 출력\n"), "{prompt}");
        assert!(prompt.ends_with("모순 후보가 하나도 없으면 정확히 `NO_CONTRADICTIONS` 한 줄만 출력하라."));
    }

    /// `test_lint_dry_builds_prompt_no_llm_call` — 범위가 있으면 프롬프트를 만들 수 있다(LLM 은 부르지 않는다).
    #[test]
    fn lint_dry_builds_prompt_no_llm_call() {
        let docs = Docs::new();
        let a = docs.write("a.md", "[[ADR-0061]]\n");
        let scope = docs.scope(&[61], &[a]);
        assert_eq!(scope.len(), 1);
        assert!(build_prompt("ADR-0062", "t", "x", &scope).contains("### a.md  (참조: ADR-0061)"));
    }

    /// `test_lint_no_scope_returns_empty_no_call`.
    #[test]
    fn lint_no_scope_returns_empty_no_call() {
        let docs = Docs::new();
        let a = docs.write("a.md", "참조 없음\n");
        assert!(docs.scope(&[61], &[a]).is_empty());
    }

    /// `test_format_advisory_dry_lists_scope_and_human_note`.
    #[test]
    fn format_advisory_dry_lists_scope_and_human_note() {
        let text = format_advisory("ADR-0062", &["ADR-0061".into()], &[hit("wiki/a.md"), hit("b.md")]);
        assert!(text.starts_with("[모순 lint] ADR-0062 가 개정한 결정(ADR-0061)을 참조하는 문서 2개 — "), "{text}");
        assert!(text.contains("\n  · wiki/a.md  (참조: ADR-0061)\n  · b.md  (참조: ADR-0061)\n  탐지 = LLM(기본 dry·미호출)."));
    }

    /// `test_format_advisory_dry_emits_full_standalone_command` — 대상을 모두 `--amends` 로(명령 표기 `pm`, 다른 동작 15).
    #[test]
    fn format_advisory_dry_emits_full_standalone_command() {
        let text = format_advisory("ADR-0062", &["ADR-0061".into(), "ADR-0003".into()], &[hit("a.md")]);
        assert!(text.ends_with("\n  프롬프트 재생성: pm adr contradiction-lint --new-adr ADR-0062 --amends ADR-0061 --amends ADR-0003 --show-prompt"), "{text}");
    }

    /// `test_format_advisory_empty_scope`.
    #[test]
    fn format_advisory_empty_scope() {
        assert_eq!(
            format_advisory("ADR-0062", &["ADR-0061".into(), "ADR-0003".into()], &[]),
            "[모순 lint] ADR-0062 개정 대상(ADR-0061, ADR-0003)을 참조하는 문서가 없음 — 남은 모순 스코프 없음."
        );
    }
}

//! 결정을 바꾼 뒤 그 결정을 적은 문서 찾기 (Python `app/adr_contradiction.py` 의 범위 모으기와 안내).
//!
//! 개정 대상 ADR 을 wikilink 로 가리키는 문서를 모으고 사람이 읽는 안내를 만든다. Python 판과 다른 곳: 범위 파일의 읽기 실패는
//! 폴더·없음만 건너뛰고 나머지는 엔진 오류다(다른 동작 7).

use crate::fs::{is_absent, read_text, FsError};
use crate::paths::{display, resolve_lenient};
use crate::wikilink_lint::collect_wikilink_files;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::wikilink_rules::wikilink_re;
use pm_pycompat::pyfmt::py_strip;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 개정 대상을 가리키는 문서 하나 — 홈 기준 경로(`/`)와 맞은 대상 ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeHit {
    pub path: String,
    pub matched_ids: Vec<String>,
}

fn adr_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\AADR-([0-9]+)\z").expect("고정 정규식"))
}

/// `_adr_num(name)` — wikilink 이름(앞뒤 공백 뗌)이 `ADR-<숫자>`(대문자만)면 번호.
fn adr_num(name: &str) -> Option<u64> {
    adr_name_re().captures(py_strip(name)).and_then(|found| found[1].parse().ok())
}

/// `_default_scope_files(home)` — wikilink lint 의 대상 파일 차례(폴더는 뺀다). 열거 실패는 엔진 오류다(Python 은 빈 목록).
pub fn default_scope_files(home: &Home) -> Result<Vec<PathBuf>, EngineError> {
    Ok(collect_wikilink_files(home)?.into_iter().filter(|hit| !hit.is_dir).map(|hit| hit.path).collect())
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
        let links = wikilink_re().captures_iter(&text).filter_map(|found| adr_num(&found[1]));
        let matched: BTreeSet<u64> = links.filter(|number| targets.contains(number)).collect();
        if !matched.is_empty() {
            hits.push(ScopeHit {
                path: scope_path(base, path)?,
                matched_ids: matched.iter().map(|number| format!("ADR-{number:04}")).collect(),
            });
        }
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(hits)
}

/// 바뀐 결정을 적은 문서의 안내 — 범위가 없으면 한 줄, 있으면 머리·문서 줄·할 일.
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
    lines.push("  위 문서를 새 결정과 대조해 남은 모순을 확인한다.".into());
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

    /// `test_collect_scope_multiple_targets_and_refline_dedup` — 한 문서가 여러 대상을 적으면 한 번 나온다.
    #[test]
    fn collect_scope_multiple_targets() {
        let docs = Docs::new();
        let a = docs.write("a.md", "[[ADR-0001]] 와 [[ADR-0002]]\n  [[ADR-0001]] 와 [[ADR-0002]]  \n다른 [[ADR-0002]]\n");
        let hits = docs.scope(&[1, 2], &[a]);
        assert_eq!(hits[0].matched_ids, ["ADR-0001", "ADR-0002"]);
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
            assert_eq!(with_folder.unwrap_err().kind, "OS 오류");
        } else {
            assert_eq!(paths(&with_folder.unwrap()), ["a.md"]);
        }
        let bad = docs.dir.path().join("bad.md");
        std::fs::write(&bad, b"[[ADR-0001]] \xff\n").unwrap();
        let error = collect_reference_scope(docs.dir.path(), &[1], &[a, bad]).unwrap_err();
        assert_eq!(error.kind, "UTF-8 오류");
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
        ScopeHit { path: path.into(), matched_ids: vec!["ADR-0061".into()] }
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
        assert!(text.contains("\n  · wiki/a.md  (참조: ADR-0061)\n  · b.md  (참조: ADR-0061)\n  위 문서를 새 결정과 대조해 남은 모순을 확인한다."));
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

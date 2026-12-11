//! 티켓 본문의 사실 검사 — 인용한 `파일:줄`, touches 실재, architect 점검 라운드 (Python `app/body_lint.py` 의 파일 몫).
//!
//! 형식 검사와 글은 `pm_core::body_lint` 다. 소유 트리는 PM 홈과 대여 기록의 슬롯 폴더이고, 대여 기록은 명령 처음에 한 번 읽은
//! 값(`LeaseRows`)을 받는다. Python 이 실패를 값으로 바꾸는 자리(대여 기록 손상, 경로 판정의 OS 오류, 인용 파일 읽기 실패)는
//! 엔진 오류다(다른 동작 5·7, 공통 규칙 "없음").

use crate::fs::{is_absent, is_dir, is_file, read_text_lossy, FsError};
use crate::git::GitRunner;
use crate::lease_store::LeaseRows;
use crate::out::Out;
use crate::paths::tickets_dir;
use crate::repo_coordinates::{normalize_repo_path, require_slot_git, RepoCoordError, RepoPath};
use crate::repo_files::{list_repo_owned_files, RepoFileMode};
use crate::stores::{load_rounds, RoundsLoadError};
use pm_core::body_lint::{
    architect_round_missing_issue, architect_round_pending_issue, citation_missing_issue, citation_range_issue, citations,
    format_issues, touches_missing_issue, unverifiable_issue, LintIssue, ARCHITECT_ROLE, CITATION_INDEX_PRUNE_DIRS,
};
use pm_core::design_rules::{design_state, DESIGN_DONE, DESIGN_REQUIRED};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::markdown_text::strip_fenced;
use pm_pycompat::pyfmt::{py_splitlines, py_str, py_strip};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// `_body_lint_issues` 의 선택 — 엄격 절, 설계 값, touches, 사실 검사 켜기.
#[derive(Clone, Copy, Default)]
pub struct LintOptions<'a> {
    pub strict_sections: bool,
    pub design: Option<&'a Value>,
    pub touches: Option<&'a Value>,
    pub content_facts: bool,
}

/// 사실 검사에 쓰는 바깥 것 — git(파일 열거), 홈, 대여 기록, 출력(열거 경고).
pub struct FactSources<'a> {
    pub git: &'a dyn GitRunner,
    pub home: &'a Home,
    pub leases: &'a LeaseRows,
    pub out: &'a Out,
}

/// `_body_lint_issues(home, tid, body, …)` — 형식 검사와(켜면) 사실 검사.
pub fn body_lint_issues(sources: &FactSources, tid: &str, body: &str, opts: &LintOptions) -> Result<Vec<LintIssue>, EngineError> {
    let mut issues = format_issues(tid, body, opts.strict_sections, opts.design);
    if opts.content_facts {
        issues.extend(content_fact_issues(sources, tid, body, opts)?);
    }
    Ok(issues)
}

/// 있는가 — 없음은 `NotFound`·`NotADirectory` 뿐, 그 밖의 OS 오류는 엔진 오류(링크를 따라간다).
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::Io { error, path: Some(crate::paths::display(path)), path2: None }.into()),
    }
}

/// `_content_search_roots` — PM 홈과, 대여 기록 행의 비지 않은 글 `slot` 가운데 폴더인 것(처음 나온 순서, 중복 없음).
/// 인용 색인이 트리마다 git 으로 파일을 열거하므로 `.git` 이 없는 슬롯 폴더는 git 을 부르기 전에 엔진 오류다(touches 좌표와 같은 확인).
pub fn content_search_roots(home: &Home, leases: &LeaseRows) -> Result<Vec<PathBuf>, EngineError> {
    let mut roots = vec![home.root.clone()];
    for row in leases.dict_rows() {
        let Some(JValue::Str(slot)) = row.get("slot") else { continue };
        if slot.is_empty() {
            continue;
        }
        let path = crate::paths::slot_path(home, slot);
        if is_dir(&path)? && !roots.contains(&path) {
            require_slot_git(slot, &path)?;
            roots.push(path);
        }
    }
    Ok(roots)
}

/// `_exists_in_roots` — 트리마다 붙여 처음 있는 경로.
fn exists_in_roots(relative: &str, roots: &[PathBuf]) -> Result<Option<PathBuf>, EngineError> {
    for root in roots {
        let candidate = root.join(relative);
        if exists(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// `[str(item).strip() for item in (touches or []) if str(item).strip()]` — 순회가 안 되는 참 값은 `TypeError`.
fn touch_entries(touches: Option<&Value>) -> Result<Vec<String>, EngineError> {
    let items: Vec<String> = match touches {
        None => Vec::new(),
        Some(value) if !value.truthy() => Vec::new(),
        Some(Value::Seq(items)) => items.iter().map(py_str).collect(),
        Some(Value::Str(text)) => text.chars().map(String::from).collect(),
        Some(Value::Map(entries)) => entries.iter().map(|(key, _)| py_str(key)).collect(),
        Some(other) => {
            let name = match other {
                Value::Date { .. } => "datetime.date",
                Value::DateTime(_) => "datetime.datetime",
                other => other.type_name(),
            };
            return Err(EngineError::new("TypeError", format!("'{name}' object is not iterable")));
        }
    };
    Ok(items.iter().map(|item| py_strip(item).to_string()).filter(|item| !item.is_empty()).collect())
}

/// `_touches_existence_issues` — (경고 0~1건, 판정불능 수). 검증한 슬롯 접두는 그 작업 폴더에서만 찾는다.
fn touches_existence_issues(home: &Home, tid: &str, touches: Option<&Value>, roots: &[PathBuf]) -> Result<(Vec<LintIssue>, usize), EngineError> {
    let entries = touch_entries(touches)?;
    let mut missing = Vec::new();
    let mut unverifiable = 0;
    for entry in &entries {
        let normalized = match normalize_repo_path(entry, &home.root) {
            Ok(normalized) => normalized,
            Err(RepoCoordError::Coordinate(_)) => {
                unverifiable += 1;
                continue;
            }
            Err(RepoCoordError::Engine(error)) => return Err(error),
        };
        let found = match &normalized {
            RepoPath::Slot { relative, workspace, .. } => exists_in_roots(relative, std::slice::from_ref(workspace))?,
            RepoPath::Plain(text) => exists_in_roots(text, roots)?,
        };
        if found.is_none() {
            missing.push(entry.clone());
        }
    }
    let issues = if missing.is_empty() { Vec::new() } else { vec![touches_missing_issue(tid, &missing)] };
    Ok((issues, unverifiable))
}

/// Python `Path.as_posix()` 의 글.
fn posix(path: &Path) -> String {
    let shown = crate::paths::display(path);
    if cfg!(windows) { shown.replace('\\', "/") } else { shown }
}

/// `_citation_suffix_index` — 찾는 파일 이름만 모은 이름 → 실재 파일 색인(소유 트리마다 열거 한 번, 절대 경로로 중복을 지운다).
fn citation_suffix_index(sources: &FactSources, names: &[String], roots: &[PathBuf]) -> Result<Vec<(String, Vec<PathBuf>)>, EngineError> {
    let mut index: Vec<(String, Vec<PathBuf>)> = names.iter().map(|name| (name.clone(), Vec::new())).collect();
    let mut seen: Vec<String> = Vec::new();
    for root in roots {
        for rel in list_repo_owned_files(sources.git, root, ".", RepoFileMode::Owned, sources.out)? {
            let parts: Vec<&str> = rel.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
            if parts.iter().any(|part| CITATION_INDEX_PRUNE_DIRS.contains(part)) {
                continue;
            }
            let Some(name) = parts.last() else { continue };
            let Some((_, found)) = index.iter_mut().find(|(wanted, _)| wanted == name) else { continue };
            let path = parts.iter().fold(root.clone(), |path, part| path.join(part));
            let key = crate::paths::display(&path);
            if seen.contains(&key) || !is_file(&path)? {
                continue;
            }
            seen.push(key);
            found.push(path);
        }
    }
    Ok(index)
}

/// `_citation_issues` — (차단 이슈, 판정불능 수).
fn citation_issues(sources: &FactSources, tid: &str, prose: &str, roots: &[PathBuf]) -> Result<(Vec<LintIssue>, usize), EngineError> {
    let mut unverifiable = 0;
    let mut scanned = Vec::new();
    for citation in citations(prose) {
        if !citation.checkable {
            unverifiable += 1;
            continue;
        }
        let found = exists_in_roots(&citation.path, roots)?;
        scanned.push((citation, found));
    }
    let mut names: Vec<String> = Vec::new();
    for (citation, found) in &scanned {
        let name = citation.path.rsplit('/').next().unwrap_or("").to_string();
        if found.is_none() && !names.contains(&name) {
            names.push(name);
        }
    }
    let index = if names.is_empty() { Vec::new() } else { citation_suffix_index(sources, &names, roots)? };
    let mut issues = Vec::new();
    for (citation, found) in scanned {
        let found = match found {
            Some(found) => found,
            None => {
                let tail = format!("/{}", citation.path);
                let name = citation.path.rsplit('/').next().unwrap_or("");
                let matches: Vec<&PathBuf> = index
                    .iter()
                    .filter(|(wanted, _)| wanted == name)
                    .flat_map(|(_, found)| found)
                    .filter(|path| posix(path).ends_with(&tail))
                    .collect();
                match matches[..] {
                    [] => {
                        issues.push(citation_missing_issue(tid, &citation.text));
                        continue;
                    }
                    [only] => only.clone(),
                    _ => {
                        unverifiable += 1;
                        continue;
                    }
                }
            }
        };
        // 읽지 못하면 엔진 오류다(Python 은 판정불능으로 센다, 다른 동작 7).
        let total = py_splitlines(&read_text_lossy(&found).map_err(EngineError::from)?, false).len();
        if citation.line.out_of_range(total) {
            issues.push(citation_range_issue(tid, &citation.text, total));
        }
    }
    Ok((issues, unverifiable))
}

/// `_architect_round_issues` — `design: required|done` 인데 architect 라운드가 없거나 모두 빈 양식이면 차단.
fn architect_round_issues(home: &Home, tid: &str, design: Option<&Value>) -> Result<Vec<LintIssue>, EngineError> {
    let state = design_state(design.unwrap_or(&Value::Null));
    if state != DESIGN_REQUIRED && state != DESIGN_DONE {
        return Ok(Vec::new());
    }
    let rounds = match load_rounds(&tickets_dir(home), tid) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Err(EngineError::new("RoundsError", error.0)),
        Err(RoundsLoadError::Engine(error)) => return Err(error),
    };
    let architect: Vec<_> = rounds.iter().filter(|round| round.role == ARCHITECT_ROLE).collect();
    if architect.is_empty() {
        return Ok(vec![architect_round_missing_issue(tid, state)]);
    }
    if architect.iter().all(|round| round.pending) {
        return Ok(vec![architect_round_pending_issue(tid)]);
    }
    Ok(Vec::new())
}

/// `_content_fact_issues` — architect 라운드, 인용, touches, 판정불능 합계 순.
fn content_fact_issues(sources: &FactSources, tid: &str, body: &str, opts: &LintOptions) -> Result<Vec<LintIssue>, EngineError> {
    let roots = content_search_roots(sources.home, sources.leases)?;
    let prose = strip_fenced(body);
    let mut issues = architect_round_issues(sources.home, tid, opts.design)?;
    let (citation, citation_unverifiable) = citation_issues(sources, tid, &prose, &roots)?;
    issues.extend(citation);
    let (touch, touch_unverifiable) = touches_existence_issues(sources.home, tid, opts.touches, &roots)?;
    issues.extend(touch);
    issues.extend(unverifiable_issue(tid, touch_unverifiable, citation_unverifiable));
    Ok(issues)
}

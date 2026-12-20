//! lint finding 꼴, 권고 종류 표, `board lint` 출력과 종료 코드 (Python `cli/board_lint.py` 의 `cmd_lint`·
//! `_ADVISORY_LINT_KINDS`, `cli/board_dispatch.py` 의 `cmd_refresh` 건수 줄).
//!
//! 차단 여부는 finding 에 싣지 않는다. 권고 종류 표에 없는 종류가 차단이다. 채택자 lint 훅 계약은 없앴다: 남은 훅 파일은
//! 실행하지 않고 파일마다 차단 종류 `lint-hook-removed` 한 건이 된다.

/// lint finding 하나 — Python 튜플 `(라벨, 종류, 글)` 순서.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
    pub label: String,
    pub kind: String,
    pub detail: String,
}

impl LintFinding {
    pub fn new(label: impl Into<String>, kind: impl Into<String>, detail: impl Into<String>) -> LintFinding {
        LintFinding { label: label.into(), kind: kind.into(), detail: detail.into() }
    }
}

/// `_ADVISORY_LINT_KINDS` — `lint --blocking` 의 종료 코드에 넣지 않는 종류(Python 표 그대로).
pub const ADVISORY_LINT_KINDS: [&str; 39] = [
    "status-done-accum",
    "unstable-ref-advice",
    "scope-advice",
    "coverage",
    "stale",
    "orphan",
    "oversized",
    "history",
    "adr-lifecycle",
    "architecture-stale",
    "status-stale",
    "domain-stale",
    "domain-unverifiable",
    "architecture-unverifiable",
    "status-unverifiable",
    "dangling-wikilink-scaffold",
    "adapter-drift",
    "adr-author",
    "areas-repo-unregistered",
    "areas-duplicate-repo",
    "areas-merge-union",
    "delegate-same-model",
    "design-pending",
    "design-estimate",
    "codex-delegate-matcher-miss",
    "open-claimed-contradiction",
    "local-conf",
    "local-conf-unknown-key",
    "local-conf-missing-required",
    "local-conf-unreadable",
    "round-name",
    "round-gap",
    "round-dup",
    "round-pending",
    "round-temporary",
    "round-stray",
    "round-unreadable",
    "cluster-member-missing",
    "cluster-duplicate",
];

/// 남은 채택자 lint 훅 파일의 종류(차단).
pub const LINT_HOOK_REMOVED_KIND: &str = "lint-hook-removed";
const LINT_HOOK_REMOVED_DETAIL: &str = "채택자 lint 훅 계약은 v2.0.0 에서 없어져 이 파일을 실행하지 않는다. 이 파일이 하던 검사는 더 이상 돌지 않는다(파일을 지우거나 검사를 다른 자리로 옮긴다)";

const NO_ISSUES_LINE: &str = "✓ no lint issues";
const BLOCKING_MARK: &str = "✗";

/// 권고 종류인가.
pub fn is_advisory(kind: &str) -> bool {
    ADVISORY_LINT_KINDS.contains(&kind)
}

/// 남은 훅 파일 하나(`rel` 은 홈 기준 표시 경로)의 finding.
pub fn lint_hook_removed_finding(rel: &str) -> LintFinding {
    LintFinding::new(rel, LINT_HOOK_REMOVED_KIND, LINT_HOOK_REMOVED_DETAIL)
}

/// `cmd_lint` 의 표준 출력 줄과 종료 코드.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintReport {
    pub stdout: Vec<String>,
    pub exit: u8,
}

/// `cmd_lint` 의 출력 — finding 0개면 한 줄과 0. 아니면 머리 줄과 finding 마다 한 줄. 차단 아님 모드는 1, `--blocking`
/// 은 차단 종류가 있을 때만 1.
pub fn render_lint_report(findings: &[LintFinding], blocking_mode: bool) -> LintReport {
    if findings.is_empty() {
        return LintReport { stdout: vec![NO_ISSUES_LINE.to_string()], exit: 0 };
    }
    let total = findings.len();
    let block_count = findings.iter().filter(|finding| !is_advisory(&finding.kind)).count();
    let mut stdout = vec![if blocking_mode {
        format!("⚠️  {total} lint issue(s) ({block_count} blocking 차단):")
    } else {
        format!("⚠️  {total} lint issue(s):")
    }];
    for finding in findings {
        let prefix = if !blocking_mode {
            "  ".to_string()
        } else if is_advisory(&finding.kind) {
            "    ".to_string()
        } else {
            format!("  {BLOCKING_MARK} ")
        };
        stdout.push(format!("{prefix}[{}] {}: {}", finding.kind, finding.label, finding.detail));
    }
    let exit = if blocking_mode && block_count == 0 { 0 } else { 1 };
    LintReport { stdout, exit }
}

/// `cmd_refresh` 의 표준 오류 건수 줄 — 0건이면 없다.
pub fn refresh_count_line(count: usize) -> Option<String> {
    (count > 0).then(|| format!("⚠️  {count} lint issue(s) — run `board.py lint` for detail"))
}


#[cfg(test)]
mod tests {
    use super::*;

    /// render-leak 은 권고 종류 밖이라 `lint --blocking` 을 막는다(Python `test_pm_render.py::test_render_leak_not_advisory_is_blocking`).
    #[test]
    fn render_leak_not_advisory_is_blocking() {
        assert!(!is_advisory("render-leak"));
        assert!(ADVISORY_LINT_KINDS.iter().all(|kind| is_advisory(kind)));
    }
}

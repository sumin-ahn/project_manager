//! git freshness 판정과 표시 (Python `domain/git_freshness.py` 일부).

use pm_pycompat::pyfmt::py_int;

/// `parse_git_ahead_behind` — `"<ahead>\t<behind>"`.
pub fn parse_git_ahead_behind(output: &str) -> Option<(i64, i64)> {
    let parts: Vec<&str> = pm_pycompat::pyfmt::py_strip(output).split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    Some((py_int(parts[0])?, py_int(parts[1])?))
}

#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub fetched: bool,
    pub detached: bool,
    pub dirty: Option<bool>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub note: Option<String>,
}

/// `_behind_warning`.
pub fn behind_warning(scope: &Scope) -> String {
    let mut reasons: Vec<String> = Vec::new();
    if !scope.fetched {
        reasons.push("fetch 실패".into());
    }
    match scope.dirty {
        None => reasons.push("status 미확인".into()),
        Some(true) => reasons.push("dirty".into()),
        Some(false) => {}
    }
    match scope.ahead {
        None => reasons.push("ahead 미확인".into()),
        Some(a) if a > 0 => reasons.push(format!("ahead {a} diverged")),
        _ => {}
    }
    let reason = if reasons.is_empty() { String::new() } else { format!(" ({})", reasons.join(", ")) };
    let behind = scope.behind.map(|b| b.to_string()).unwrap_or_else(|| "None".into());
    format!("⚠ behind {behind} — 수동 동기 필요{reason}")
}

/// `_format_freshness`.
pub fn format_freshness(scope: &Scope) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !scope.fetched {
        parts.push("⚠ fetch 실패 (`git fetch origin` · 현행 유지)".into());
    }
    if scope.detached {
        parts.push("detached HEAD".into());
    } else {
        let ahead = scope.ahead.unwrap_or(0);
        match scope.behind {
            None => parts.push(
                (if !scope.fetched { "판정불가 — 옛 복사본일 수 있음" } else { "upstream 없음" }).into(),
            ),
            Some(0) if ahead == 0 => {
                parts.push((if !scope.fetched { "판정불가 — 옛 복사본일 수 있음" } else { "최신" }).into())
            }
            Some(behind) => parts.push(format!("behind {behind} / ahead {ahead}")),
        }
    }
    if let Some(note) = scope.note.as_ref().filter(|n| !n.is_empty()) {
        parts.push(note.clone());
    }
    parts.join(" · ")
}

/// `freshness_decision` — fetch 뒤 상태 글과 자동 ff-pull 여부. 자동 동기는 fetch 성공·확정 clean·ahead 확정 0 일 때만이다.
pub fn freshness_decision(scope: &Scope) -> (&'static str, bool) {
    if scope.detached {
        return ("detached", false);
    }
    let Some(behind) = scope.behind else { return ("upstream 없음", false) };
    if behind == 0 {
        return if scope.ahead.unwrap_or(0) > 0 { ("ahead-only", false) } else { ("최신", false) };
    }
    if scope.fetched && scope.dirty == Some(false) && scope.ahead == Some(0) {
        return ("동기", true);
    }
    ("수동 동기 필요", false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(fetched: bool, detached: bool, dirty: Option<bool>, ahead: Option<i64>, behind: Option<i64>) -> (&'static str, bool) {
        freshness_decision(&Scope { fetched, detached, dirty, ahead, behind, note: None })
    }

    // Python `test_pm_bootstrap_parsers.py` 의 freshness_decision 시험 10개.
    #[test]
    fn freshness_decision_latest_no_pull() {
        assert_eq!(decision(true, false, Some(false), Some(0), Some(0)), ("최신", false));
    }

    #[test]
    fn freshness_decision_behind_clean_ff_pulls() {
        assert_eq!(decision(true, false, Some(false), Some(0), Some(3)), ("동기", true));
    }

    #[test]
    fn freshness_decision_fetch_failed_no_pull() {
        assert_eq!(decision(false, false, Some(false), Some(0), Some(3)), ("수동 동기 필요", false));
    }

    #[test]
    fn freshness_decision_status_unknown_no_pull() {
        assert_eq!(decision(true, false, None, Some(0), Some(3)), ("수동 동기 필요", false));
    }

    #[test]
    fn freshness_decision_ahead_unknown_no_pull() {
        assert_eq!(decision(true, false, Some(false), None, Some(2)), ("수동 동기 필요", false));
    }

    #[test]
    fn freshness_decision_behind_dirty_no_pull() {
        assert_eq!(decision(true, false, Some(true), Some(0), Some(2)), ("수동 동기 필요", false));
    }

    #[test]
    fn freshness_decision_diverged_no_pull() {
        assert_eq!(decision(true, false, Some(false), Some(1), Some(2)), ("수동 동기 필요", false));
    }

    #[test]
    fn freshness_decision_detached_no_pull() {
        assert_eq!(decision(true, true, Some(false), Some(0), Some(5)), ("detached", false));
    }

    #[test]
    fn freshness_decision_no_upstream_no_pull() {
        assert_eq!(decision(true, false, Some(false), None, None), ("upstream 없음", false));
    }

    #[test]
    fn freshness_decision_ahead_only_no_pull() {
        assert_eq!(decision(true, false, Some(false), Some(2), Some(0)), ("ahead-only", false));
    }

    #[test]
    fn freshness_lines() {
        let up = Scope { fetched: true, ahead: Some(0), behind: Some(0), ..Default::default() };
        assert_eq!(format_freshness(&up), "최신");
        let off = Scope { fetched: false, ahead: Some(0), behind: Some(0), ..Default::default() };
        assert_eq!(format_freshness(&off), "⚠ fetch 실패 (`git fetch origin` · 현행 유지) · 판정불가 — 옛 복사본일 수 있음");
        let mut behind = Scope { fetched: true, ahead: Some(0), behind: Some(3), dirty: Some(false), ..Default::default() };
        behind.note = Some(behind_warning(&behind));
        assert_eq!(format_freshness(&behind), "behind 3 / ahead 0 · ⚠ behind 3 — 수동 동기 필요");
        assert_eq!(parse_git_ahead_behind("1\t2\n"), Some((1, 2)));
        assert_eq!(parse_git_ahead_behind("x"), None);
    }
}

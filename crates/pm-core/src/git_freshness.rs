//! git freshness 판정과 표시 (Python `domain/git_freshness.py` 일부).

/// `parse_git_ahead_behind` — `"<ahead>\t<behind>"`.
pub fn parse_git_ahead_behind(output: &str) -> Option<(i64, i64)> {
    let parts: Vec<&str> = pm_pycompat::pyfmt::py_strip(output).split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    Some((py_int(parts[0])?, py_int(parts[1])?))
}

/// 파이썬 `int(str)` — 부호·밑줄 구분 허용.
fn py_int(s: &str) -> Option<i64> {
    let t = s.strip_prefix('+').unwrap_or(s);
    if t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    t.replace('_', "").parse().ok()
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

#[cfg(test)]
mod tests {
    use super::*;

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

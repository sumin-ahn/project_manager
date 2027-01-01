//! 적은 log 항목을 고치고 지우는 계획. 항목은 그 글의 한 조각으로 찾는다.

use crate::adr_fix::SHOWN_PLACES;
use crate::ctx::Ctx;
use crate::log_store::archive_slices;
use crate::paths::log_file;
use crate::record_push::Edits;
use crate::ticket_fix::{stopped, Fix};
use pm_core::bootstrap_history::is_entry_header;
use pm_core::bootstrap_rules::handoff_headers;
use pm_core::exit::PmError;
use pm_core::fix_rules::{brief, replace_once};
use pm_core::log_entries::split_entries;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

/// 글 조각이 있는 자리. 한 파일의 자리들은 글 하나를 함께 본다.
struct Place {
    path: Rc<Path>,
    text: Rc<str>,
    at: usize,
    /// 그 조각이 든 항목.
    entry: Range<usize>,
}

impl Place {
    fn entry(&self) -> &str {
        &self.text[self.entry.clone()]
    }

    /// `2027-01-01 note` 와 제목.
    fn name(&self) -> (String, String) {
        let head = self.entry().lines().next().unwrap_or_default().trim_start_matches("## [");
        let (name, title) = head.split_once('|').unwrap_or((head, ""));
        (name.replacen(']', "", 1).split_whitespace().collect::<Vec<_>>().join(" "), title.trim().to_string())
    }

    fn line(&self) -> usize {
        self.text[..self.at].matches('\n').count() + 1
    }
}

/// 항목마다 그 조각이 있는 자리. 파일 머리의 설명은 보지 않는다. 겹쳐 놓인 자리도 센다.
fn places_in(path: &Path, text: &str, piece: &str) -> Vec<Place> {
    let (preamble, entries) = split_entries(text);
    let (path, shared): (Rc<Path>, Rc<str>) = (path.into(), text.into());
    let mut from = preamble.len();
    let mut found = Vec::new();
    for (_, entry) in entries {
        let range = from..from + entry.len();
        from = range.end;
        let starts = entry.char_indices().map(|(at, _)| range.start + at).filter(|at| !piece.is_empty() && text[*at..].starts_with(piece));
        found.extend(starts.map(|at| Place { path: path.clone(), text: shared.clone(), at, entry: range.clone() }));
    }
    found
}

/// 그 조각이 든 항목 하나. `current.md` 에 없을 때만 보관한 조각에서 찾는다.
fn find(ctx: &Ctx, piece: &str, edits: &mut Edits) -> Result<Place, PmError> {
    let current = log_file(&ctx.home);
    let mut groups = vec![("current.md", vec![current.clone()])];
    groups.push(("보관한 log", archive_slices(&ctx.home)?));
    for (name, files) in groups {
        let mut found = Vec::new();
        for file in files {
            found.extend(edits.read_text(&file)?.map(|text| places_in(&file, &text, piece)).unwrap_or_default());
        }
        let Some(only) = found.pop() else { continue };
        if !found.is_empty() {
            found.push(only);
            let row = |place: &Place| {
                let file = if *place.path == *current { String::new() } else { format!("{} ", place.path.file_name().unwrap_or_default().to_string_lossy()) };
                let (name, title) = place.name();
                format!("\n  {name} | {} ({file}{}행)", brief(&title), place.line())
            };
            let more = if found.len() > SHOWN_PLACES { format!("\n  외 {}곳", found.len() - SHOWN_PLACES) } else { String::new() };
            return Err(stopped(format!("그 글이 {name} 의 {}곳에 있다. 앞뒤의 글을 더 적어 하나만 가리키게 한다.{}{more}", found.len(), found.iter().take(SHOWN_PLACES).map(row).collect::<String>())));
        }
        if only.at + piece.len() > only.entry.end {
            return Err(stopped("그 글이 두 항목에 걸친다. 한 항목의 글만 적는다"));
        }
        return Ok(only);
    }
    Err(stopped("그 글이 log 의 항목에 없다. 적힌 글을 그대로 옮겨 적는다. 마지막 항목 보기: `pm log tail`"))
}

pub fn plan_log_edit(ctx: &Ctx, old: &str, new: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let place = find(ctx, old, edits)?;
    let (name, title) = place.name();
    let changed = replace_once(place.entry(), old, new).expect("한 항목의 한 곳에 있다");
    let (before, after) = (place.entry(), changed.as_str());
    let text = format!("{}{changed}{}", &place.text[..place.entry.start], &place.text[place.entry.end..]);
    let head = |entry: &str| entry.lines().next().unwrap_or_default().to_string();
    let body = |entry: &str| entry.split_once('\n').is_some_and(|(_, body)| !body.trim().is_empty());
    let numbers = |entry: &str| -> Vec<(String, Option<String>)> { handoff_headers(entry).iter().map(|header| (header.num.to_string(), header.tag.map(str::to_string))).collect() };
    let broken = if split_entries(&text).1.len() != split_entries(&place.text).1.len() || (head(before) != head(after) && !is_entry_header(&head(after))) {
        Some("항목의 머리는 `## [날짜] 종류 | 제목` 한 줄이고 하나뿐이다. 새 글이 그 꼴을 깨거나 항목을 둘로 나눈다".to_string())
    } else if numbers(before) != numbers(after) {
        Some("인계 항목의 차수와 task 는 바꾸지 않는다. 다음 인계가 그것으로 이어진다".to_string())
    } else if body(before) && !body(after) {
        Some(format!("항목의 글이 모두 없어진다. 항목을 지우려면: `pm log discard {} --reason '<까닭>'`", pm_core::shell_render::shlex_quote(old)))
    } else {
        None
    };
    if let Some(broken) = broken {
        return Err(stopped(broken));
    }
    if before == after {
        return Ok(Fix::default());
    }
    edits.write_text(&place.path, &text)?;
    let shown = if new.trim().is_empty() { "(지움)".to_string() } else { brief(new) };
    Ok(Fix { changes: vec![(format!("log {name}"), format!("글: {} → {shown} ({}행)", brief(old), place.line()))], also: archived(ctx, &place), subject: format!("{name}: {title}"), ..Fix::default() })
}

pub fn plan_log_discard(ctx: &Ctx, piece: &str, reason: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let place = find(ctx, piece, edits)?;
    let (name, title) = place.name();
    let (left, done) = after_discard(place.entry(), reason);
    let (head, tail) = (&place.text[..place.entry.start], &place.text[place.entry.end..]);
    // 마지막 항목이 없어지면 그 앞의 빈 줄도 뗀다. 더할 때 함께 적은 줄이다.
    let head = if left.is_empty() && tail.is_empty() && head.ends_with("\n\n") { &head[..head.len() - 1] } else { head };
    edits.write_text(&place.path, &format!("{head}{left}{tail}"))?;
    let handoff = !handoff_headers(place.entry()).is_empty();
    Ok(Fix {
        changes: vec![(format!("log {name}"), format!("{done}: {}", brief(&title)))],
        also: archived(ctx, &place),
        notes: if handoff { vec!["인계 항목이다. 다음 세션이 이어받는 글과 다음 인계의 차수가 그 앞의 인계에서 정해진다".to_string()] } else { Vec::new() },
        subject: format!("{name}: {title} ({})", reason.split_whitespace().collect::<Vec<_>>().join(" ")),
        ..Fix::default()
    })
}

/// 물린 항목의 자리에 남길 글과 결과에 적을 낱말. 지우므로 빈 글이고, 까닭은 커밋 제목에 남는다. 표시를 남기기로 하면 이 함수만 바꾼다.
fn after_discard(_entry: &str, _reason: &str) -> (String, &'static str) {
    (String::new(), "지움")
}

fn archived(ctx: &Ctx, place: &Place) -> Vec<String> {
    let name = || place.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if *place.path == *log_file(&ctx.home) { Vec::new() } else { vec![format!("보관한 파일: {}", name())] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 자리마다 행과 항목이 다르고, 글은 한 벌을 함께 본다. 자리마다 글을 베끼면 큰 log 에서 메모리가 자리 수만큼 는다.
    #[test]
    fn places_share_one_text() {
        let text = "# 로그\n둘\n\n## [2026-12-01] note | 둘\n둘 둘\n\n## [2026-12-02] note | 셋\n글\n";
        let found = places_in(Path::new("current.md"), text, "둘");
        assert_eq!(found.iter().map(|place| (place.line(), place.name().1)).collect::<Vec<_>>(), [(4, "둘".to_string()), (5, "둘".to_string()), (5, "둘".to_string())]);
        assert!(found.iter().all(|place| Rc::ptr_eq(&place.text, &found[0].text) && Rc::ptr_eq(&place.path, &found[0].path)));
    }
}

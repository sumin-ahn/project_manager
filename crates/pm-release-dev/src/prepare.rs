//! `prepare <판>` — 판 값 다섯 자리와 변경 기록. 까닭을 모두 모은 뒤에만 쓴다.

use crate::notes::{compose, with_section, wording};
use crate::{Place, Reasons};
use pm_infra::clock::{today_local, SystemClock};
use std::path::{Path, PathBuf};

const CHANGELOG: &str = "CHANGELOG.md";
/// 판 값의 자리: (파일, 판 앞의 글, 판 뒤의 글자). 줄은 앞의 글로 시작한다. manifest 의 줄은 1.x 갱신기를 멈추는 첫 줄이다.
const VERSION_PLACES: [(&str, &str, char); 5] = [
    ("crates/pm-core/src/lib.rs", "pub const ENGINE_REV: &str = \"", '"'),
    (".project_manager/engine.manifest", STOP_LINE, ' '),
    ("templates/claude_code/.project_manager/engine.manifest", STOP_LINE, ' '),
    ("templates/codex/.project_manager/engine.manifest", STOP_LINE, ' '),
    ("templates/opencode/.project_manager/engine.manifest", STOP_LINE, ' '),
];
const STOP_LINE: &str = "# pm-retired-path: ../[중단] 이 상류는 pm ";

/// 판 값을 바꾼 글. 자리가 꼭 하나가 아니면 까닭이다.
fn with_version(text: &str, head: &str, end: char, version: &str) -> Option<String> {
    let mut starts = text.match_indices(head).filter(|(at, _)| *at == 0 || text[..*at].ends_with('\n')).map(|(at, _)| at + head.len());
    let (start, None) = (starts.next()?, starts.next()) else { return None };
    let length = text[start..].find(end)?;
    text[start..start + length].starts_with('v').then(|| format!("{}{version}{}", &text[..start], &text[start + length..]))
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{} 를 읽지 못했다: {error}", path.display()))
}

pub fn prepare(place: &Place, version: &str) -> Result<(), Reasons> {
    let mut reasons = Reasons::new();
    let mut edits: Vec<(PathBuf, String, String)> = Vec::new();
    if let Err(reason) = place.ok(&place.repo, &["gh", "auth", "status"], true) {
        reasons.push(format!("{reason}. 사용자가 `gh auth login` 으로 로그인한다"));
    }
    let changed = read(&place.repo.join(CHANGELOG)).and_then(|old| {
        let today = today_local(&SystemClock).map_err(|error| error.detail)?;
        let new = with_section(&old, version, &today)?;
        reasons.extend(wording(&place.repo, &new, version)?);
        compose(&new, version)?;
        Ok((old, new))
    });
    match changed {
        Ok((old, new)) => edits.push((place.repo.join(CHANGELOG), old, new)),
        Err(reason) => reasons.push(reason),
    }
    for (file, head, end) in VERSION_PLACES {
        let path = place.repo.join(file);
        match read(&path) {
            Ok(old) => match with_version(&old, head, end, version) {
                Some(new) => edits.push((path, old, new)),
                None => reasons.push(format!("{file} 에서 판 값의 자리를 찾지 못했다")),
            },
            Err(reason) => reasons.push(reason),
        }
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    if place.is_2x {
        use_candidate(place).map_err(|reason| vec![reason])?;
    }
    for (path, old, new) in edits {
        if old != new {
            std::fs::write(&path, new).map_err(|error| vec![format!("{} 를 쓰지 못했다: {error}", path.display())])?;
            println!("고침: {}", path.strip_prefix(&place.repo).unwrap_or(&path).display());
        }
    }
    Ok(())
}

/// 후보로 만든 `pm` 을 PM 홈에서 먼저 쓴다.
fn use_candidate(place: &Place) -> Result<(), String> {
    if place.engine()?.contains(&place.head()?) {
        return Ok(());
    }
    let from = place.repo.display().to_string();
    place.ok(&place.home, &["pm", "update", "--from", &from], true).map(drop)
}

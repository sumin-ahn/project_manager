//! `publish <판>`, `publish <판> --check`, `after <판>`.

use crate::notes::compose;
use crate::Place;
use pm_core::manager_launch_rules::is_missing_download;
use pm_core::release_rules::{asset_url, DEFAULT_RELEASE_BASE, VERSION_NAME};
use pm_infra::engine_fetch::{download_bytes, FetchError};
use std::path::PathBuf;
use std::time::Duration;

const CHECK_LIMIT: Duration = Duration::from_secs(60);

/// 천 자리마다 쉼표를 둔 수.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let first = digits.len() % 3;
    let head = digits[..first].to_string();
    let rest = digits.as_bytes()[first..].chunks(3).map(|chunk| String::from_utf8_lossy(chunk).into_owned());
    Some(head).filter(|head| !head.is_empty()).into_iter().chain(rest).collect::<Vec<_>>().join(",")
}

/// 공개할 글을 PM 홈의 임시 폴더에 쓰고 자리와 글자 수를 낸다.
fn write_notes(place: &Place, version: &str) -> Result<PathBuf, String> {
    let changelog = place.repo.join("CHANGELOG.md");
    let text = compose(&std::fs::read_to_string(&changelog).map_err(|error| format!("CHANGELOG.md 를 읽지 못했다: {error}"))?, version)?;
    let name = format!(".project_manager/.local/tmp/release-{version}.md");
    let path = place.home.join(&name);
    let written = std::fs::create_dir_all(path.parent().expect("PM 홈 안의 파일이다")).and_then(|()| std::fs::write(&path, &text));
    written.map_err(|error| format!("{name} 을 쓰지 못했다: {error}"))?;
    println!("공개할 글 {name} ({}자)", grouped(text.chars().count()));
    Ok(path)
}

/// 이 커밋이 그 판으로 공개돼 있는가. 받는 곳에 없는 것만 거짓이고, 다른 실패와 다른 커밋은 까닭이다.
fn is_published(place: &Place, version: &str) -> Result<bool, String> {
    let url = asset_url(DEFAULT_RELEASE_BASE, Some(version), VERSION_NAME);
    let bytes = match download_bytes(&place.env, &place.home, &url, CHECK_LIMIT, None).map_err(|error| error.detail)? {
        Ok(bytes) => bytes,
        Err(FetchError::Failed { code, stderr }) if is_missing_download(code, &stderr) => return Ok(false),
        Err(FetchError::Failed { code, stderr }) => return Err(format!("{url} 을 받지 못했다 (curl 종료 {code}). {stderr}")),
        Err(error) => return Err(format!("{url} 을 받지 못했다. {error:?}")),
    };
    let found = String::from_utf8_lossy(&bytes).trim().to_string();
    let expected = identity(place, version)?;
    if found == expected { Ok(true) } else { Err(format!("공개된 {version} 이 이 커밋의 것이 아니다. 받은 것 `{found}`, 기대 `{expected}`")) }
}

/// 이 커밋으로 만든 `pm` 의 정체 줄.
fn identity(place: &Place, version: &str) -> Result<String, String> {
    Ok(format!("pm {version} ({})", place.head()?))
}

pub fn check(place: &Place, version: &str) -> Result<bool, String> {
    // 1.x 홈은 1.11.0 을 거쳐 넘어온다. 2.0.0 을 낸 뒤 이 확인을 지운다.
    if version == "v2.0.0" && place.ok(&place.repo, &["git", "ls-remote", "origin", "refs/tags/v1.11.0"], false)?.trim().is_empty() {
        return Err("1.11.0 의 태그를 먼저 올린다".into());
    }
    write_notes(place, version)?;
    is_published(place, version)
}

pub fn publish(place: &Place, version: &str) -> Result<(), String> {
    let notes = write_notes(place, version)?.display().to_string();
    place.ok(&place.repo, &["gh", "release", "edit", version, "--notes-file", &notes, "--draft=false"], true)?;
    if is_published(place, version)? { Ok(()) } else { Err(format!("공개한 {version} 을 받는 곳에서 찾지 못했다. 잠시 뒤 다시 부른다")) }
}

pub fn after(place: &Place, version: &str) -> Result<(), String> {
    if !place.is_2x {
        println!("PM 홈이 1.x 라 올리지 않았다. {version} 의 업그레이드 노트대로 올린다");
        return Ok(());
    }
    if place.engine()? != identity(place, version)? {
        place.ok(&place.home, &["pm", "config", "upstream", "set", DEFAULT_RELEASE_BASE], true)?;
        place.ok(&place.home, &["pm", "update", "--to", version], true)?;
    }
    place.ok(&place.home, &["pm", "config", "sync-adapter-config", "--check"], true).map(drop)
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands_are_grouped() {
        for (number, text) in [(0, "0"), (999, "999"), (1_000, "1,000"), (3_214, "3,214"), (123_456, "123,456"), (1_234_567, "1,234,567")] {
            assert_eq!(super::grouped(number), text);
        }
    }
}

//! 홈별 판단 원칙 레지스트리와 세션의 이미 주입한 원칙 기록 (Python `infra/principle_store.py`).
//!
//! 레지스트리는 `wiki/pm_principles.md`(출하층)와 `wiki/pm_principles.local.md`(로컬층)이다. 파일이 없는 것만 빈 층이고 그 밖의
//! 읽기 실패(자리가 폴더, 권한, UTF-8 아님)는 엔진 오류다. 이미 주입한 원칙 기록 `.local/principle-recall/<세션 키>.json` 은 키의 정렬
//! 목록 JSON 한 줄(ASCII 이스케이프, `, ` 구분, 끝 줄바꿈 없음)이다. 기록이 깨졌거나 글 목록이 아니면 빈 집합으로 읽지 않고 엔진
//! 오류다(Python 은 빈 집합으로 읽어 원칙을 다시 주입한다, 설계 다른 동작 12). 쓰기는 원자 교체다(Python 은 제자리 쓰기, D7).

use crate::fs::{read_text, write_atomic, FsError};
use crate::paths::{display, wiki_dir};
use pm_core::ctx_recovery::safe_session_id;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::principle_rules::{merge_layers, parse_registry, Rule, RuleLayer};
use pm_pycompat::pyjson::{dumps_ascii, loads, JValue, JsonLayout};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 출하층 레지스트리 이름(wiki 아래).
pub const SHIPPED_REGISTRY: &str = "pm_principles.md";
/// 로컬층 레지스트리 이름(wiki 아래).
pub const LOCAL_REGISTRY: &str = "pm_principles.local.md";
/// 이미 주입한 원칙 기록 폴더(`.local` 아래).
pub const SEEN_MARKER_DIR: &str = "principle-recall";

/// 파일 글. 없으면 None, 그 밖의 읽기 실패는 엔진 오류. UTF-8 해독 실패에는 어느 층 파일인지 경로를 붙인다(Python 오류 글에는
/// 경로가 없다).
fn read_if_present(path: &Path) -> Result<Option<String>, EngineError> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error @ FsError::Decode(_)) => Err(EngineError::from(error).caused_by(format!("기록 파일: {}", display(path)))),
        Err(error) => Err(error.into()),
    }
}

/// `_load_all(home)` — 출하층 뒤에 로컬층을 합친 규칙(같은 키는 로컬층이 이긴다)과 두 층 파손 수의 합.
pub fn load_registry(home: &Home) -> Result<(Vec<Rule>, usize), EngineError> {
    let wiki = wiki_dir(home);
    let layer = |name: &str, layer: RuleLayer| -> Result<(Vec<Rule>, usize), EngineError> {
        Ok(parse_registry(&read_if_present(&wiki.join(name))?.unwrap_or_default(), layer))
    };
    let (shipped, shipped_broken) = layer(SHIPPED_REGISTRY, RuleLayer::Shipped)?;
    let (local, local_broken) = layer(LOCAL_REGISTRY, RuleLayer::Local)?;
    Ok((merge_layers(shipped, local), shipped_broken + local_broken))
}

/// 세션의 기록 자리.
pub fn seen_marker_path(home: &Home, session: &str) -> PathBuf {
    home.local_dir.join(SEEN_MARKER_DIR).join(format!("{}.json", safe_session_id(session)))
}

fn damaged(path: &Path, detail: &str) -> EngineError {
    EngineError::new("ValueError", format!("원칙 recall 기록 손상 ({}) — {detail}", display(path)))
}

/// `load_seen_marker(home, session)` — 이 세션에 이미 주입한 원칙 키. 기록이 없으면 빈 집합.
pub fn load_seen_marker(home: &Home, session: &str) -> Result<BTreeSet<String>, EngineError> {
    let path = seen_marker_path(home, session);
    let Some(text) = read_if_present(&path)? else { return Ok(BTreeSet::new()) };
    let value = loads(&text).map_err(|error| damaged(&path, &error.message))?;
    let JValue::Arr(items) = value else { return Err(damaged(&path, "글 목록이 아니다")) };
    items
        .into_iter()
        .map(|item| match item {
            JValue::Str(key) => Ok(key),
            _ => Err(damaged(&path, "글 아닌 키가 있다")),
        })
        .collect()
}

/// `record_seen_marker(home, session, keys)` — 새로 주입한 키를 합쳐 원자 교체로 쓴다. 키가 없으면 쓰지 않는다.
pub fn record_seen_marker(home: &Home, session: &str, keys: &[String]) -> Result<(), EngineError> {
    if keys.is_empty() {
        return Ok(());
    }
    let mut seen = load_seen_marker(home, session)?;
    seen.extend(keys.iter().cloned());
    let path = seen_marker_path(home, session);
    let parent = path.parent().expect("기록은 폴더 아래에 있다");
    std::fs::create_dir_all(parent).map_err(|error| EngineError::from(FsError::io(error, parent)))?;
    let text = dumps_ascii(&JValue::Arr(seen.into_iter().map(JValue::Str).collect()), JsonLayout::OneLine);
    Ok(write_atomic(&path, text.as_bytes())?)
}

/// `reset_seen_marker(home, session)` — 압축 경계에서 기록을 지운다. 없으면 그대로, 지우기 실패는 엔진 오류.
pub fn reset_seen_marker(home: &Home, session: &str) -> Result<(), EngineError> {
    Ok(crate::compaction_store::remove_if_present(&seen_marker_path(home, session))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;

    fn home(d: &TempDir) -> Home {
        home_at(d.path(), None, None).unwrap()
    }

    fn write_registry(home: &Home, text: &str, local: Option<&str>) {
        let wiki = wiki_dir(home);
        std::fs::create_dir_all(&wiki).unwrap();
        std::fs::write(wiki.join(SHIPPED_REGISTRY), text).unwrap();
        if let Some(local) = local {
            std::fs::write(wiki.join(LOCAL_REGISTRY), local).unwrap();
        }
    }

    /// UTF-8 아닌 레지스트리 오류는 종류를 그대로 두고 그 파일 경로를 원인으로 단다(로컬층·출하층을 가른다).
    #[test]
    fn non_utf8_registry_error_names_the_file() {
        let d = TempDir::new();
        let h = home(&d);
        write_registry(&h, "#### b\n- 판단.\n", None);
        std::fs::write(wiki_dir(&h).join(LOCAL_REGISTRY), b"\xff").unwrap();
        let error = load_registry(&h).unwrap_err();
        assert_eq!(error.kind, "UnicodeDecodeError");
        assert_eq!(error.causes, [format!("기록 파일: {}", display(&wiki_dir(&h).join(LOCAL_REGISTRY)))]);
        std::fs::write(wiki_dir(&h).join(LOCAL_REGISTRY), "").unwrap();
        std::fs::write(wiki_dir(&h).join(SHIPPED_REGISTRY), b"\xfe\xff").unwrap();
        assert!(load_registry(&h).unwrap_err().causes[0].ends_with(SHIPPED_REGISTRY));
    }

    /// `test_missing_registry_file_yields_zero_rules_not_an_error`.
    #[test]
    fn missing_registry_file_yields_zero_rules_not_an_error() {
        let d = TempDir::new();
        let (rules, broken) = load_registry(&home(&d)).unwrap();
        assert!(rules.is_empty() && broken == 0);
    }

    /// `test_adopter_shape_without_local_file_uses_shipped_only`.
    #[test]
    fn adopter_shape_without_local_file_uses_shipped_only() {
        let d = TempDir::new();
        let h = home(&d);
        write_registry(&h, "#### 공유\n- `[edit: tests/]` 출하 문구.\n", None);
        assert!(!wiki_dir(&h).join(LOCAL_REGISTRY).exists());
        let (rules, broken) = load_registry(&h).unwrap();
        assert_eq!((rules.len(), broken), (1, 0));
    }

    /// 두 층 합치기와 두 층 파손 수의 합.
    #[test]
    fn local_layer_merges_with_shipped_and_broken_counts_add() {
        let d = TempDir::new();
        let h = home(&d);
        write_registry(&h, "#### 공유\n- `[shell: git]` 출하.\n- `[shell: (x]` 파손.\n", Some("#### 로컬\n- `[shell: git]` 로컬.\n- `[nope: y]` 파손.\n"));
        let (rules, broken) = load_registry(&h).unwrap();
        assert_eq!(broken, 2);
        assert_eq!(rules.iter().map(|rule| (rule.text.as_str(), rule.layer)).collect::<Vec<_>>(), [("로컬.", RuleLayer::Local)]);
    }

    /// 레지스트리 자리가 폴더면 빈 규칙이 아니라 엔진 오류(출하층·로컬층 모두).
    #[test]
    fn registry_place_is_folder_is_error() {
        for name in [SHIPPED_REGISTRY, LOCAL_REGISTRY] {
            let d = TempDir::new();
            let h = home(&d);
            std::fs::create_dir_all(wiki_dir(&h).join(name)).unwrap();
            let error = load_registry(&h).unwrap_err();
            assert!(["IsADirectoryError", "PermissionError"].contains(&error.kind.as_str()), "{name}: {error:?}");
        }
    }

    /// UTF-8 아닌 레지스트리는 엔진 오류.
    #[test]
    fn registry_non_utf8_is_error() {
        let d = TempDir::new();
        let h = home(&d);
        std::fs::create_dir_all(wiki_dir(&h)).unwrap();
        std::fs::write(wiki_dir(&h).join(SHIPPED_REGISTRY), b"#### x\n- \xff\n").unwrap();
        assert_eq!(load_registry(&h).unwrap_err().kind, "UnicodeDecodeError");
    }

    /// 기록이 없으면 빈 집합. 쓰면 정렬된 한 줄 JSON(ASCII 이스케이프, 끝 줄바꿈 없음)이고 합친다. 빈 키는 쓰지 않는다.
    #[test]
    fn seen_marker_records_sorted_one_line() {
        let d = TempDir::new();
        let h = home(&d);
        assert!(load_seen_marker(&h, "s-1").unwrap().is_empty());
        record_seen_marker(&h, "s-1", &[]).unwrap();
        assert!(!seen_marker_path(&h, "s-1").exists());
        record_seen_marker(&h, "s-1", &["shell:git\\s+push".into(), "edit:(^|/)tests?/".into()]).unwrap();
        record_seen_marker(&h, "s-1", &["delegate:위임".into(), "edit:(^|/)tests?/".into()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(seen_marker_path(&h, "s-1")).unwrap(),
            concat!(r#"["delegate:"#, "\\u", "c704", "\\u", r#"c784", "edit:(^|/)tests?/", "shell:git\\s+push"]"#)
        );
        assert_eq!(load_seen_marker(&h, "s-1").unwrap().len(), 3);
        assert_eq!(seen_marker_path(&h, "../x").file_name().unwrap(), "x.json");
    }

    /// 깨진 기록(JSON 아님, 객체, 글 아닌 원소, UTF-8 아님)은 빈 집합이 아니라 엔진 오류이고 쓰기도 막는다(다른 동작 12).
    #[test]
    fn broken_seen_marker_is_error() {
        for bytes in [&b"{"[..], b"{}", br#"[1, "x", null]"#, b"\xff[]"] {
            let d = TempDir::new();
            let h = home(&d);
            let path = seen_marker_path(&h, "s-1");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            assert!(load_seen_marker(&h, "s-1").is_err(), "{bytes:?}");
            assert!(record_seen_marker(&h, "s-1", &["shell:git".into()]).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "그대로 둔다");
        }
    }

    /// 기록 자리가 폴더면 엔진 오류.
    #[test]
    fn seen_marker_place_is_folder_is_error() {
        let d = TempDir::new();
        let h = home(&d);
        std::fs::create_dir_all(seen_marker_path(&h, "ses-3")).unwrap();
        assert!(["IsADirectoryError", "PermissionError"].contains(&load_seen_marker(&h, "ses-3").unwrap_err().kind.as_str()));
    }

    /// 지우기 — 있으면 지우고 없으면 그대로, 지우지 못하면 엔진 오류.
    #[test]
    fn reset_seen_marker_removes_and_reports_failure() {
        let d = TempDir::new();
        let h = home(&d);
        reset_seen_marker(&h, "s-1").unwrap();
        record_seen_marker(&h, "s-1", &["shell:git".into()]).unwrap();
        reset_seen_marker(&h, "s-1").unwrap();
        assert!(!seen_marker_path(&h, "s-1").exists());
        std::fs::create_dir_all(seen_marker_path(&h, "s-2")).unwrap();
        assert!(reset_seen_marker(&h, "s-2").is_err());
    }

    /// `test_package_principles_home_isolates_data_and_markers` 바꿔 옮김 — 같은 코드 뿌리의 두 데이터 홈은 레지스트리와 기록을 섞지 않는다.
    #[test]
    fn two_homes_isolate_registry_and_markers() {
        let d = TempDir::new();
        let code = d.path().join("code");
        let homes: Vec<Home> = ["first", "second"].iter().map(|name| home_at(&code, Some(&d.path().join(name)), None).unwrap()).collect();
        for (h, text) in homes.iter().zip(["first", "second"]) {
            write_registry(h, &format!("#### rules\n- `[shell: git]` {text}\n"), None);
        }
        let texts: Vec<String> = homes.iter().map(|h| load_registry(h).unwrap().0[0].text.clone()).collect();
        assert_eq!(texts, ["first", "second"]);
        record_seen_marker(&homes[0], "same-session", &["shell:git".into()]).unwrap();
        assert_eq!(load_seen_marker(&homes[0], "same-session").unwrap().len(), 1);
        assert!(load_seen_marker(&homes[1], "same-session").unwrap().is_empty());
        assert!(!code.join(".project_manager").join(".local").exists());
    }
}

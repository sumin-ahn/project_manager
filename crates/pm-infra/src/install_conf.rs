//! local.conf 키 기록 (Python `infra/install_conf.py` 의 `_write_conf_keys`·`_write_conf_keys_locked`·`sync_local_conf`·
//! `record_opencode_model`). 키 갱신의 글 규칙은 `conf_schema::set_conf_keys` 다.
//!
//! 줄바꿈이 든 값은 쓰기 전에 거절한다(Python 은 파일을 바꾼 뒤 실효값 불일치 예외를 내고 깨진 줄을 남긴다, D11). 그래서 쓰기 뒤
//! 다시 읽어 맞대는 검사는 두지 않는다(C4). local.conf 가 없으면 엔진 오류다(Python 은 경고 뒤 건너뛴다, D12). 옮기지 않는 것:
//! `record_upstream`·`record_upstream_rev`(판 고정이 대신, PM 판단), `backup_existing_local_conf`·`reapply_preserved_conf_keys`
//! (Rust board init 은 다른 키를 지우지 않는다, C4·K1).

use crate::fs::{is_absent, local_conf_write_lock, read_text_keep_newlines, write_atomic, FsError};
use pm_core::conf_schema::{assert_no_legacy, legacy_keys, set_conf_keys, ConfResult};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use std::path::Path;

const PROJECT_NAME_KEY: &str = "project.name";
const OPENCODE_MODEL_KEY: &str = "harness.opencode.pro_model";

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 값에 줄바꿈이 있으면 쓰기 전에 거절한다(한 줄 `키=값` 형식이 깨진다).
fn refuse_line_breaks(updates: &[(&str, Option<&str>)]) -> Result<(), PmError> {
    match updates.iter().find(|(_, value)| value.is_some_and(|value| value.contains(['\r', '\n']))) {
        Some((key, _)) => Err(engine(EngineError::new("ValueError", format!("local.conf 값에 줄바꿈을 쓸 수 없습니다: {key}")))),
        None => Ok(()),
    }
}

/// `_write_conf_keys_locked` — 설정 잠금을 이미 쥔 쪽이 부른다. 바이트 그대로 읽고(없으면 엔진 오류) 고친 글이 원문과 다르면
/// 원자 교체한다. 바뀌었으면 참.
pub fn write_conf_keys_locked(conf: &Path, updates: &[(&str, Option<&str>)]) -> Result<bool, PmError> {
    refuse_line_breaks(updates)?;
    let text = read_text_keep_newlines(conf).map_err(engine)?;
    let new_text = set_conf_keys(&text, updates);
    if new_text == text {
        return Ok(false);
    }
    write_atomic(conf, new_text.as_bytes()).map_err(engine)?;
    Ok(true)
}

/// `_write_conf_keys` — 설정 잠금 안에서 `write_conf_keys_locked`. local.conf 가 없으면 잠금 파일을 만들기 전에 엔진 오류다.
pub fn write_conf_keys(conf: &Path, updates: &[(&str, Option<&str>)]) -> Result<bool, PmError> {
    refuse_line_breaks(updates)?;
    if let Err(error) = std::fs::metadata(conf) {
        if is_absent(&error) {
            return Err(engine(FsError::io(error, conf)));
        }
    }
    local_conf_write_lock(conf, || write_conf_keys_locked(conf, updates))
}

/// `sync_local_conf` — `project.name` 을 설치 이름과 맞춘다.
pub fn sync_local_conf(home: &Home, project_name: &str) -> Result<bool, PmError> {
    write_conf_keys(&home.local_conf, &[(PROJECT_NAME_KEY, Some(project_name))])
}

/// `harness_ctx._conf_values(conf_path, updates)`(R7-05 설계가 R6-05 에 둔 것) — local.conf 값에서 `updates` 의 키를 빼고(차례
/// 유지) 값이 있는 `updates` 를 뒤에 덮은 제안 값. `None` 은 줄 삭제다. 막는 옛 키가 남았거나 들어오면 `LegacyConfKeyError` 엔진
/// 오류, local.conf 가 없으면 빈 값에서 시작한다(`conf_store::load`).
pub fn proposed_conf_values(conf: &Path, updates: &[(String, Option<String>)]) -> Result<Vec<(String, String)>, PmError> {
    let loaded = crate::conf_store::load(conf).map_err(engine)?;
    assert_no_legacy(&loaded).map_err(engine)?;
    let mut values: Vec<(String, String)> = loaded.values.into_iter().filter(|(key, _)| !updates.iter().any(|(name, _)| name == key)).collect();
    if updates.is_empty() {
        return Ok(values);
    }
    for (key, value) in updates {
        let Some(value) = value.as_ref().filter(|value| !value.is_empty()) else { continue };
        match values.iter_mut().find(|(name, _)| name == key) {
            Some(slot) => slot.1 = value.clone(),
            None => values.push((key.clone(), value.clone())),
        }
    }
    let proposed = ConfResult { legacy: legacy_keys(&values), values, path: Some(crate::paths::display(conf)) };
    assert_no_legacy(&proposed).map_err(engine)?;
    Ok(proposed.values)
}

/// `record_opencode_model` — 해소된 opencode 모델을 `harness.opencode.pro_model` 로 적는다.
pub fn record_opencode_model(home: &Home, model: &str) -> Result<bool, PmError> {
    write_conf_keys(&home.local_conf, &[(OPENCODE_MODEL_KEY, Some(model))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    fn home(d: &TempDir, conf: Option<&str>) -> Home {
        let root = d.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        if let Some(text) = conf {
            std::fs::write(root.join(".project_manager/local.conf"), text).unwrap();
        }
        crate::paths::home_at(&root, None, None).unwrap()
    }

    fn engine_message(error: PmError) -> String {
        match error {
            PmError::Engine(error) => format!("{}: {}", error.kind, error.detail),
            PmError::Reject(text) => panic!("엔진 오류여야 한다: {text}"),
        }
    }

    /// 줄바꿈이 든 값은 쓰기 전에 거절하고 파일을 바꾸지 않는다(설계 D11, Python 은 깨진 줄을 남긴다).
    #[test]
    fn line_break_values_are_refused_before_writing() {
        let d = TempDir::new();
        let home = home(&d, Some("project.name=a\n"));
        for value in ["a\nb", "a\rb"] {
            let error = engine_message(write_conf_keys(&home.local_conf, &[("upstream.path", Some(value))]).unwrap_err());
            assert_eq!(error, "ValueError: local.conf 값에 줄바꿈을 쓸 수 없습니다: upstream.path");
        }
        assert_eq!(std::fs::read_to_string(&home.local_conf).unwrap(), "project.name=a\n");
    }

    /// local.conf 가 없으면 엔진 오류이고 잠금 파일도 만들지 않는다(Python `test_record_opencode_model_graceful_when_conf_absent` 는 경고 뒤
    /// 건너뜀, D12).
    #[test]
    fn absent_local_conf_is_an_engine_error() {
        let d = TempDir::new();
        let home = home(&d, None);
        let error = engine_message(record_opencode_model(&home, "prov/m").unwrap_err());
        assert!(error.starts_with("FileNotFoundError: [Errno 2] ") || error.starts_with("FileNotFoundError: [WinError 2] "), "{error}");
        assert!(!home.local_conf.exists());
        assert!(!home.root.join(".project_manager/.local").exists());
        assert!(engine_message(sync_local_conf(&home, "x").unwrap_err()).starts_with("FileNotFoundError"));
    }

    /// 키 기록은 겹친 키를 하나로, 다른 키·주석·모르는 키·CRLF 를 지키고 원자 교체한다(Python
    /// `test_general_conf_writer_normalizes_every_key_atomically_for_all_readers`, `test_serialized_writers_preserve_comments_unknown_keys_and_newlines`,
    /// `test_record_opencode_model_set_or_replace_unit`). 바뀌지 않으면 다시 쓰지 않는다(Python `test_set_conf_keys_empty_updates_and_writer_boundaries`).
    #[test]
    fn key_writer_keeps_other_lines_and_newlines() {
        let d = TempDir::new();
        let home = home(&d, Some("# 주석\r\nproject.name=old\r\ncustom.key=1\r\nproject.name=dup\r\n"));
        assert!(sync_local_conf(&home, "new").unwrap());
        let text = std::fs::read_to_string(&home.local_conf).unwrap();
        assert_eq!(text.matches("project.name=").count(), 1, "{text:?}");
        assert!(text.contains("project.name=new\r\n") && text.contains("# 주석\r\n") && text.contains("custom.key=1\r\n"), "{text:?}");
        assert!(record_opencode_model(&home, "prov/a").unwrap());
        assert!(record_opencode_model(&home, "prov/b").unwrap());
        let text = std::fs::read_to_string(&home.local_conf).unwrap();
        assert!(text.ends_with("harness.opencode.pro_model=prov/b\r\n") && !text.contains("prov/a"), "{text:?}");
        let modified = std::fs::metadata(&home.local_conf).unwrap().modified().unwrap();
        assert!(!record_opencode_model(&home, "prov/b").unwrap());
        assert!(!write_conf_keys(&home.local_conf, &[]).unwrap());
        assert_eq!(std::fs::metadata(&home.local_conf).unwrap().modified().unwrap(), modified);
        assert!(write_conf_keys(&home.local_conf, &[("custom.key", None)]).unwrap());
        assert!(!std::fs::read_to_string(&home.local_conf).unwrap().contains("custom.key"));
        let leftovers: Vec<_> = std::fs::read_dir(home.root.join(".project_manager")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert!(leftovers.iter().all(|name| !name.to_string_lossy().ends_with(".tmp")), "{leftovers:?}");
    }

    /// 다른 기록이 설정 잠금을 쥔 동안 키 기록은 기다리고, 끝난 뒤 두 결정이 모두 남는다(Python
    /// `test_a_concurrent_key_writer_never_loses_the_init_merge`).
    #[test]
    fn a_waiting_key_writer_keeps_both_decisions() {
        let d = TempDir::new();
        let home = home(&d, Some("project.name=a\n"));
        let conf = home.local_conf.clone();
        let (held, release) = (std::sync::mpsc::channel::<()>(), std::sync::mpsc::channel::<()>());
        let holder = {
            let conf = conf.clone();
            let (held_tx, release_rx) = (held.0, release.1);
            std::thread::spawn(move || {
                // init 병합처럼 잠금 안에서 먼저 읽고, 기다리는 기록이 생긴 뒤 그 읽은 글로 통째로 쓴다(기다리지 않으면 그 결정이 사라진다).
                local_conf_write_lock(&conf, || {
                    let text = read_text_keep_newlines(&conf).map_err(engine)?;
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    write_atomic(&conf, format!("{text}init.key=1\n").as_bytes()).map_err(engine)?;
                    Ok(true)
                })
                .unwrap()
            })
        };
        held.1.recv().unwrap();
        let writer = {
            let conf = conf.clone();
            std::thread::spawn(move || write_conf_keys(&conf, &[("later.key", Some("2"))]).unwrap())
        };
        release.0.send(()).unwrap();
        assert!(holder.join().unwrap());
        assert!(writer.join().unwrap());
        let text = std::fs::read_to_string(&conf).unwrap();
        assert!(text.contains("init.key=1\n") && text.contains("later.key=2\n"), "{text:?}");
    }
}

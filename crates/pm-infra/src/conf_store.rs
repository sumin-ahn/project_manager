//! local.conf 읽기와 init 의 local.conf 쓰기 (Python `infra/conf_store.py` 의 `load`·`_write_init_local_conf`).
//!
//! 쓰기는 설정 잠금 안에서 읽고 고치고 원자 교체한다(Python 은 잠금 안에서 제자리에 쓴다). 엔진의 local.conf 읽기는 잠금 없이
//! 하므로 원자 교체여야 잘린 파일이 보이지 않는다. 대가: 기존 파일의 권한은 새 파일 권한이 되고 링크였던 local.conf 는 일반
//! 파일이 된다(설계 D8). `runtime.py` 는 쓰지 않는다(P4).

use crate::fs::{is_absent, local_conf_write_lock, read_text, write_atomic, FsError};
use crate::paths::display;
use pm_core::conf_schema::{assert_no_legacy, default_for, get, legacy_keys, parse, set_conf_keys, ConfResult};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use std::path::Path;

/// init 이 없을 때만 더하는 키(선언 순서). 값은 키 표의 기본값이다.
const INIT_DEFAULT_KEYS: [&str; 3] = ["ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"];
/// 새 local.conf 의 머리 두 줄(Python 판 바이트 그대로).
const NEW_CONF_HEAD: &str = "# per-clone 설정 (git-ignored). board.py init 생성. clone 마다 다름.\n# 여기엔 실값만 둔다 — 키 목록·설명은 `local_conf.py --keys` 참조.\n";

/// `load(path)` — 없으면(`NotFound`·`NotADirectory`) 빈 결과(경로는 적는다), 그 밖의 읽기 실패는 오류다(Python 은 빈 결과, D16).
pub fn load(path: &Path) -> Result<ConfResult, FsError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => String::new(),
        Err(error) => return Err(error),
    };
    let values = parse(&text);
    let legacy = legacy_keys(&values);
    Ok(ConfResult { values, legacy, path: Some(display(path)) })
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// `_write_init_local_conf(home)` — 설정 잠금 안에서 읽기·병합·원자 쓰기. 없으면 머리 두 줄과 ctx 세 줄, 있으면 없는 ctx 키만
/// 더하고(`set_conf_keys`) 끝 줄바꿈을 보충한다. 막는 구표기 키가 있으면 파일을 그대로 두고 `LegacyConfKeyError` 다.
/// 바뀐 것이 없어도 쓴다(Python 과 같다).
pub fn write_init_local_conf(home: &Home) -> Result<(), PmError> {
    let conf = &home.local_conf;
    local_conf_write_lock(conf, || {
        let defaults = INIT_DEFAULT_KEYS.map(|key| (key, default_for(key).expect("ctx 키는 기본값을 선언한다")));
        let text = match read_text(conf) {
            Ok(text) => Some(text),
            Err(FsError::Io { error, .. }) if is_absent(&error) => None,
            Err(error) => return Err(engine(error)),
        };
        let merged = match text {
            None => {
                let lines: String = defaults.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
                format!("{NEW_CONF_HEAD}{lines}")
            }
            Some(text) => {
                let values = parse(&text);
                let existing = ConfResult { legacy: legacy_keys(&values), values, path: Some(display(conf)) };
                assert_no_legacy(&existing).map_err(engine)?;
                let updates: Vec<(&str, Option<&str>)> = defaults
                    .iter()
                    .filter(|(key, _)| get(&existing.values, key).is_none())
                    .map(|(key, value)| (*key, Some(*value)))
                    .collect();
                let mut merged = set_conf_keys(&text, &updates);
                // 끝 줄바꿈 보충 — 뒤이어 붙는 덧붙이기가 마지막 키에 이어지지 않게.
                if !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged
            }
        };
        write_atomic(conf, merged.as_bytes()).map_err(engine)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    fn home_in(dir: &Path) -> Home {
        std::fs::create_dir_all(dir.join(".project_manager")).unwrap();
        crate::paths::home_at(dir, None, None).unwrap()
    }

    const FRESH: &str = "# per-clone 설정 (git-ignored). board.py init 생성. clone 마다 다름.\n# 여기엔 실값만 둔다 — 키 목록·설명은 `local_conf.py --keys` 참조.\nctx.checkpoint_at_pct=70\nctx.precompact_at_pct=80\nctx.compact_at_pct=90\n";

    #[test]
    fn missing_conf_is_an_empty_result_with_its_path() {
        let d = TempDir::new();
        for path in [d.path().join("없는/local.conf"), d.path().join("local.conf")] {
            let result = load(&path).unwrap();
            assert!(result.values.is_empty() && result.legacy.is_empty());
            assert_eq!(result.path, Some(display(&path)));
        }
        let file = d.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(load(&file.join("local.conf")).unwrap().values.is_empty(), "중간이 파일이면 없음이다");
    }

    /// D16: 읽기 실패는 빈 결과가 아니라 오류다(바꿔 옮긴 `unreadable_conf_splits_by_caller_policy`).
    #[test]
    fn unreadable_conf_is_an_error() {
        let d = TempDir::new();
        let path = d.path().join("local.conf");
        std::fs::write(&path, b"\xff\xfe\x00").unwrap();
        let error = load(&path).unwrap_err();
        assert_eq!(error.type_name(), "UnicodeDecodeError");
        let folder = d.path().join("folder.conf");
        std::fs::create_dir(&folder).unwrap();
        let error = load(&folder).unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.type_name(), "IsADirectoryError");
        #[cfg(windows)]
        assert_eq!(error.type_name(), "PermissionError");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let closed = d.path().join("closed.conf");
            std::fs::write(&closed, "k=v\n").unwrap();
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
            let result = load(&closed);
            let probe = std::fs::read(&closed);
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(probe.is_err(), "권한이 읽기를 막지 않는 환경이다(root 등) — 이 단언이 아무것도 보지 못한다");
            assert_eq!(result.unwrap_err().type_name(), "PermissionError");
        }
    }

    /// 새 파일은 머리 두 줄과 ctx 세 줄뿐이다(`runtime.py` 없음, P4). 주석 처리된 예시 키가 없고 모르는 키가 없다
    /// (test_local_conf_notation·test_local_conf_keys 옮김). 잠금 파일은 보드 잠금과 같은 폴더다.
    #[test]
    fn fresh_init_conf_holds_only_real_values() {
        let d = TempDir::new();
        let home = home_in(d.path());
        write_init_local_conf(&home).unwrap();
        let text = std::fs::read_to_string(&home.local_conf).unwrap();
        assert_eq!(text, FRESH);
        assert!(text.lines().all(|line| !(line.starts_with('#') && line.contains('='))));
        let result = load(&home.local_conf).unwrap();
        assert!(result.unknown().is_empty());
        let keys: Vec<&str> = result.values.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, INIT_DEFAULT_KEYS);
        assert!(home.local_dir.join(crate::fs::LOCAL_CONF_LOCK_NAME).is_file());
        assert!(!home.local_conf.with_file_name("local.conf.tmp").exists(), "임시 파일이 남지 않는다");
    }

    /// 원자 교체: 하드 링크가 옛 바이트를 지킨다(제자리 쓰기면 같이 바뀐다). 있는 키·주석·같은 키 두 줄은 그대로 두고 없는 키만
    /// 더한다. CRLF 는 읽기가 LF 로 바꾼다(Python 과 같음).
    #[test]
    fn merge_replaces_atomically_and_keeps_existing_lines() {
        let d = TempDir::new();
        let home = home_in(d.path());
        let original = "# 내 주석\r\nctx.compact_at_pct=95\r\nidentity.user=a\r\nidentity.user=b\r\nruntime.py=python3";
        std::fs::write(&home.local_conf, original).unwrap();
        let hard_link = d.path().join("hard-link.conf");
        std::fs::hard_link(&home.local_conf, &hard_link).unwrap();
        write_init_local_conf(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(&home.local_conf).unwrap(),
            "# 내 주석\nctx.compact_at_pct=95\nidentity.user=a\nidentity.user=b\nruntime.py=python3\nctx.checkpoint_at_pct=70\nctx.precompact_at_pct=80\n"
        );
        assert_eq!(std::fs::read_to_string(&hard_link).unwrap(), original, "원자 교체는 옛 파일을 건드리지 않는다");
        // 키가 다 있고 끝 줄바꿈이 없으면 줄바꿈만 붙는다.
        std::fs::write(&home.local_conf, "ctx.checkpoint_at_pct=1\nctx.precompact_at_pct=2\nctx.compact_at_pct=3").unwrap();
        write_init_local_conf(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(&home.local_conf).unwrap(),
            "ctx.checkpoint_at_pct=1\nctx.precompact_at_pct=2\nctx.compact_at_pct=3\n"
        );
    }

    /// 막는 구표기 키가 있으면 파일을 그대로 두고 멈춘다. UTF-8 이 아니면 디코드 오류로 멈춘다.
    #[test]
    fn legacy_or_undecodable_conf_stops_without_writing() {
        let d = TempDir::new();
        let home = home_in(d.path());
        std::fs::write(&home.local_conf, "user=me\n").unwrap();
        match write_init_local_conf(&home).unwrap_err() {
            PmError::Engine(error) => {
                assert_eq!(error.kind, "LegacyConfKeyError");
                assert!(error.detail.contains(&format!("({})", display(&home.local_conf))), "{}", error.detail);
            }
            other => panic!("엔진 오류가 아니다: {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&home.local_conf).unwrap(), "user=me\n");
        std::fs::write(&home.local_conf, b"k=\xff\n").unwrap();
        match write_init_local_conf(&home).unwrap_err() {
            PmError::Engine(error) => assert_eq!(error.kind, "UnicodeDecodeError"),
            other => panic!("엔진 오류가 아니다: {other:?}"),
        }
        assert_eq!(std::fs::read(&home.local_conf).unwrap(), b"k=\xff\n");
    }

    /// 읽기 전용(0444) local.conf 도 원자 교체로 덮이고 권한은 새 파일 권한(0o666 에서 umask 를 뺀 값)이 된다. Python 판은
    /// 제자리 쓰기라 PermissionError 로 멈춘다(설계 D8, PM 판단 1). 이 시험은 쓰기 권한 검사에 기대지 않아 root 에서도 같은 것을 본다.
    #[cfg(unix)]
    #[test]
    fn read_only_conf_is_replaced_with_the_new_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        const READ_ONLY: u32 = 0o444;
        const MODE_BITS: u32 = 0o777;
        let d = TempDir::new();
        let home = home_in(d.path());
        std::fs::write(&home.local_conf, "identity.user=a\n").unwrap();
        std::fs::set_permissions(&home.local_conf, std::fs::Permissions::from_mode(READ_ONLY)).unwrap();
        // 새 파일 권한의 기준: 같은 폴더에 std 가 0o666 으로 만든 파일(umask 를 뺀 값).
        let probe = d.path().join(".project_manager/probe");
        std::fs::write(&probe, "").unwrap();
        let new_file_mode = std::fs::metadata(&probe).unwrap().permissions().mode() & MODE_BITS;
        write_init_local_conf(&home).unwrap();
        let mode = std::fs::metadata(&home.local_conf).unwrap().permissions().mode() & MODE_BITS;
        assert_eq!(mode, new_file_mode);
        assert_ne!(mode, READ_ONLY, "읽기 전용 권한이 남았다");
        assert_eq!(
            std::fs::read_to_string(&home.local_conf).unwrap(),
            "identity.user=a\nctx.checkpoint_at_pct=70\nctx.precompact_at_pct=80\nctx.compact_at_pct=90\n"
        );
    }

    /// 쓰기 실패(교체 자리가 폴더)면 원본 자리가 그대로이고 임시 파일이 남지 않는다.
    #[test]
    fn write_failure_keeps_the_original_and_leaves_no_temp() {
        let d = TempDir::new();
        let home = home_in(d.path());
        std::fs::write(&home.local_conf, "identity.user=a\n").unwrap();
        // 임시 파일 자리를 폴더로 막는다 — 임시 파일을 만들지 못한다.
        let temp = home.local_conf.with_file_name("local.conf.tmp");
        std::fs::create_dir(&temp).unwrap();
        assert!(write_init_local_conf(&home).is_err());
        assert_eq!(std::fs::read_to_string(&home.local_conf).unwrap(), "identity.user=a\n");
        assert!(temp.is_dir() && std::fs::read_dir(&temp).unwrap().next().is_none());
    }
}

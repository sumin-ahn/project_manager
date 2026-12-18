//! 어댑터 설정 판정·받아들이기의 실제 파일 시험(R6-03 설계 14.3절): CRLF 체크아웃, 링크 설정 받아들이기 거절과 쓴 파일 0(D10), report·managed
//! 자리의 폴더·끊긴 링크·읽기 권한 없음은 엔진 오류(D9), 원자 교체(새 inode), 판정 뒤 바뀜·사라짐(raced), 같은 날 백업 순번.
//! 임시 홈은 시험 폴더 안에만 만든다(사용자 하네스 설정을 읽지 않는다).

use pm_core::adapter_judgment::{content_sha256, ConfigStatus};
use pm_core::exit::EngineError;
use pm_infra::adapter_config::{accept_adapter_config, adapter_config_targets, judge_adapter_configs, AcceptError, AdapterJudgment, AdapterReadError};
use pm_infra::clock::{Clock, UtcInstant};
use pm_core::shipped_record::{ReceiptPatch, ShippedEntry};
use pm_infra::install_files::DestRoot;
use pm_infra::install_receipt::{write_install_receipt, InstallReceipt};
use pm_pycompat::pyjson::JValue;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        #[cfg(unix)]
        restore_modes(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn restore_modes(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else { continue };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(if metadata.is_dir() { 0o755 } else { 0o644 }));
        if metadata.is_dir() {
            restore_modes(&path);
        }
    }
}

struct Noon;

impl Clock for Noon {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: 1_781_092_800, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// codex 채널 설정을 출하본 그대로 깐 홈.
fn codex_home(tag: &str) -> Home {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("adapter-process-{tag}-{}-{n}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    for target in adapter_config_targets(&["codex"]) {
        let path = dest(&root, target.relpath);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, target.template.bytes).unwrap();
    }
    Home(root)
}

fn dest(root: &Path, relpath: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(relpath.split('/'));
    path
}

fn codex_receipt() -> InstallReceipt {
    InstallReceipt { document: JValue::Obj(Vec::new()), harnesses: vec!["codex"], shipped: BTreeMap::new() }
}

fn judgment(root: &Path, relpath: &str) -> AdapterJudgment {
    judge_adapter_configs(root, &codex_receipt(), &["codex"]).unwrap().into_iter().find(|judgment| judgment.target.relpath == relpath).unwrap()
}

/// 홈 아래 파일 목록(링크는 따라가지 않는다).
fn tree(root: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            found.push(path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                walk(base, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

/// `test_crlf_checkout_config_is_converged`, `test_crlf_set_accept_does_not_exclude_unedited_as_adopter_edit`(옮김) — CRLF 로 바뀐 체크아웃은
/// in-sync 이고, 기록이 CRLF 전 내용을 증언하면 무편집이다. 받아들이기는 출하본(LF) 바이트를 쓴다.
#[test]
fn crlf_checkout_is_in_sync_and_unedited() {
    let home = codex_home("crlf");
    for target in adapter_config_targets(&["codex"]) {
        let path = dest(&home.0, target.relpath);
        let lf = std::fs::read(&path).unwrap();
        std::fs::write(&path, String::from_utf8(lf).unwrap().replace('\n', "\r\n")).unwrap();
    }
    let judgments = judge_adapter_configs(&home.0, &codex_receipt(), &["codex"]).unwrap();
    assert!(judgments.iter().all(|judgment| judgment.status == ConfigStatus::InSync), "{judgments:?}");
    let hooks = dest(&home.0, ".codex/hooks.json");
    let old = "{\r\n  \"hooks\": {}\r\n}\r\n";
    std::fs::write(&hooks, old).unwrap();
    let mut receipt = codex_receipt();
    let entry = pm_core::shipped_record::ShippedEntry::AdapterConfig {
        sha256: content_sha256(old.replace("\r\n", "\n").as_bytes()),
        template: "templates/codex/.codex/hooks.json".into(),
        template_sha256: "older".into(),
        version: "v1.9.0".into(),
    };
    receipt.shipped.insert(".codex/hooks.json".into(), entry);
    let judged = judge_adapter_configs(&home.0, &receipt, &["codex"]).unwrap();
    let unedited = judged.iter().find(|judgment| judgment.target.relpath == ".codex/hooks.json").unwrap();
    assert_eq!(unedited.status, ConfigStatus::Unedited);
    let accepted = accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), unedited, &Noon).unwrap();
    assert_eq!(std::fs::read(&hooks).unwrap(), unedited.target.template.bytes);
    assert_eq!(std::fs::read(dest(&home.0, &accepted.backup)).unwrap(), old.as_bytes());
}

/// `test_adapter_config_write_is_atomic_replace_not_truncate_in_place`(옮김, inode 는 unix) — 교체는 새 파일을 이름 바꾸기로 끼운다. 옛 파일을
/// 연 쪽은 옛 내용을 끝까지 본다. 같은 날 둘째 받아들이기의 백업은 `.1` 이다.
#[test]
fn accept_replaces_atomically_and_numbers_backups() {
    let home = codex_home("atomic");
    let hooks = dest(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{\"edited\": 1}\n").unwrap();
    let open_before = std::fs::File::open(&hooks).unwrap();
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&hooks).unwrap());
    let root = DestRoot::pin(&home.0).unwrap();
    let first = accept_adapter_config(&root, &judgment(&home.0, ".codex/hooks.json"), &Noon).unwrap();
    #[cfg(unix)]
    assert_ne!(std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&hooks).unwrap()), inode);
    let mut seen = String::new();
    std::io::Read::read_to_string(&mut &open_before, &mut seen).unwrap();
    assert_eq!(seen, "{\"edited\": 1}\n");
    std::fs::write(&hooks, "{\"edited\": 2}\n").unwrap();
    let second = accept_adapter_config(&root, &judgment(&home.0, ".codex/hooks.json"), &Noon).unwrap();
    assert_eq!((first.backup.as_str(), second.backup.as_str()), (".pm_import_backups/2026-06-10/.codex/hooks.json", ".pm_import_backups/2026-06-10/.codex/hooks.json.1"));
    assert!(!tree(&home.0).iter().any(|name| name.ends_with(".tmp")));
}

/// `test_adapter_config_accept_refuses_when_file_changed_after_judgment`(옮김) — 판정 뒤 바뀐 파일과 사라진 파일은 raced 이고 아무것도 쓰지
/// 않는다(백업 폴더도 없음).
#[test]
fn accept_refuses_changes_after_judgment() {
    let home = codex_home("raced");
    let hooks = dest(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{\"a\": 1}\n").unwrap();
    let judged = judgment(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{\"a\": 2}\n").unwrap();
    let root = DestRoot::pin(&home.0).unwrap();
    assert!(matches!(accept_adapter_config(&root, &judged, &Noon), Err(AcceptError::Raced { backup: None, .. })));
    std::fs::remove_file(&hooks).unwrap();
    assert!(matches!(accept_adapter_config(&root, &judged, &Noon), Err(AcceptError::Raced { backup: None, .. })));
    assert!(!home.0.join(".pm_import_backups").exists());
}

/// 링크 설정 받아들이기는 쓰기 전 거절이고 쓴 파일이 없다(Python 은 무시 파일을 만든 뒤 traceback, D10). 링크 너머 파일도 그대로다.
#[cfg(unix)]
#[test]
fn accept_refuses_a_linked_config_before_any_write() {
    let home = codex_home("link");
    let hooks = dest(&home.0, ".codex/hooks.json");
    let outside = home.0.join("outside.json");
    std::fs::write(&outside, "{\"outside\": true}\n").unwrap();
    std::fs::remove_file(&hooks).unwrap();
    std::os::unix::fs::symlink(&outside, &hooks).unwrap();
    let before = tree(&home.0);
    let judged = judgment(&home.0, ".codex/hooks.json");
    let error = accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judged, &Noon).unwrap_err();
    let AcceptError::Refused(message) = error else { panic!("{error:?}") };
    assert!(message.contains(".codex/hooks.json"), "{message}");
    assert_eq!(tree(&home.0), before);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "{\"outside\": true}\n");
}

/// `test_adapter_config_partial_managed_nonfile_is_unavailable`(2펼침), `test_adapter_config_partial_managed_regular_file_read_failure_is_unavailable`,
/// `test_content_sha256_unreadable_path_is_none`, `test_sync_adapter_config_check_unavailable_is_rc1`(바꿔 옮김: 엔진 오류 종류, `--from` 안내 없음) — managed·report 자리의 폴더·끊긴 링크·읽기 권한 없음은 판정 오류다(Python 은
/// report 를 조용히 뺀다, D9). 없는 파일만 판정에서 빠진다.
#[test]
fn unreadable_configs_are_errors_not_absent() {
    let home = codex_home("unreadable");
    std::fs::remove_file(dest(&home.0, ".codex/hooks.json")).unwrap();
    let judgments = judge_adapter_configs(&home.0, &codex_receipt(), &["codex"]).unwrap();
    assert_eq!(judgments.iter().map(|judgment| judgment.target.relpath).collect::<Vec<_>>(), [".codex/config.toml"]);
    for relpath in [".codex/hooks.json", ".codex/config.toml"] {
        let home = codex_home("folder");
        let path = dest(&home.0, relpath);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let error = judge_adapter_configs(&home.0, &codex_receipt(), &["codex"]).unwrap_err();
        let AdapterReadError::Unreadable { path: shown, .. } = &error else { panic!("{error:?}") };
        assert_eq!(*shown, pm_infra::paths::display(&path));
        assert!(error.to_string().starts_with("어댑터 config 를 읽을 수 없다: "), "{error}");
        assert_eq!(EngineError::from(error).kind, "AdapterConfigChannelUnavailable");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let home = codex_home("broken");
        let path = dest(&home.0, ".codex/config.toml");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(home.0.join("gone"), &path).unwrap();
        assert!(matches!(judge_adapter_configs(&home.0, &codex_receipt(), &["codex"]), Err(AdapterReadError::Unreadable { .. })));
        let home = codex_home("denied");
        let path = dest(&home.0, ".codex/config.toml");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read(&path).is_err();
        let result = judge_adapter_configs(&home.0, &codex_receipt(), &["codex"]);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(denied, "권한이 읽기를 막지 않는 환경이다(root 등)");
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Permission denied"), "{error}");
    }
}

/// 기록 하나를 바꾸는 쓰기(`write_install_receipt`) — 홈의 기록에 `.codex/hooks.json` 항목을 넣는다.
fn record_hooks(root: &Path) -> Result<bool, pm_core::exit::PmError> {
    let entry = ShippedEntry::AdapterConfig { sha256: "s".into(), template: "templates/codex/.codex/hooks.json".into(), template_sha256: "t".into(), version: "v".into() };
    let patch = ReceiptPatch { set: vec![(".codex/hooks.json".to_string(), entry)], ..ReceiptPatch::default() };
    write_install_receipt(&pm_infra::paths::home_at(root, None, None).unwrap(), &patch)
}

/// 기록 쓰기 오류의 종류(엔진 오류면 그 이름).
fn record_kind(error: pm_core::exit::PmError) -> String {
    match error {
        pm_core::exit::PmError::Engine(error) => error.kind.to_string(),
        pm_core::exit::PmError::Reject(text) => format!("거절: {text}"),
    }
}

fn with_receipt(home: &Home) -> Vec<u8> {
    let bytes = b"{\n  \"harnesses\": [\n    \"codex\"\n  ]\n}\n".to_vec();
    std::fs::create_dir_all(home.0.join(".project_manager").join(".local")).unwrap();
    std::fs::write(dest(&home.0, ".project_manager/install.json"), &bytes).unwrap();
    bytes
}

/// F-002 — 교체·기록 쓰기의 임시 자리(`<이름>.tmp`)가 홈 밖·홈 안 파일을 가리키는 링크거나 끊긴 링크면 받아들이기는 백업도 하지 않고
/// 거절하고, 기록 쓰기는 엔진 오류다. 링크 너머 파일, 대상 바이트, 기록 바이트가 그대로이고 대상은 일반 파일로 남는다. 고치기 전 코드는
/// 홈 밖 파일에 출하본을 쓰고 `.codex/hooks.json` 을 그 링크로 바꾼 뒤 성공을 알렸다(실제 `pm` 으로 재현).
#[cfg(unix)]
#[test]
fn accept_and_record_refuse_a_linked_temp_place() {
    let home = codex_home("temp-link");
    let receipt = with_receipt(&home);
    let hooks = dest(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{}\n").unwrap();
    let outside = home.0.with_extension("outside");
    std::fs::write(&outside, "밖\n").unwrap();
    let agents = dest(&home.0, "AGENTS.md");
    std::fs::write(&agents, "# 홈 안 문서\n").unwrap();
    let agents_bytes = std::fs::read(&agents).unwrap();
    let missing = home.0.join("no-such-file");
    for (target, label) in [(&outside, "홈 밖"), (&agents, "홈 안"), (&missing, "끊긴 링크")] {
        for (temp, record) in [(dest(&home.0, ".codex/hooks.json.tmp"), false), (dest(&home.0, ".project_manager/install.json.tmp"), true)] {
            std::os::unix::fs::symlink(target, &temp).unwrap();
            if record {
                assert_eq!(record_kind(record_hooks(&home.0).unwrap_err()), "InstallReceiptError", "{label}");
            } else {
                let error = accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judgment(&home.0, ".codex/hooks.json"), &Noon).unwrap_err();
                assert!(matches!(&error, AcceptError::Refused(message) if message.contains(".codex/hooks.json.tmp")), "{label}: {error:?}");
                assert!(!home.0.join(".pm_import_backups").exists(), "{label}: 거절 앞에 백업을 만들었다");
            }
            assert_eq!(std::fs::read(&outside).unwrap(), "밖\n".as_bytes(), "{label}");
            assert_eq!(std::fs::read(&agents).unwrap(), agents_bytes, "{label}");
            assert!(!missing.exists(), "{label}");
            assert_eq!(std::fs::read(&hooks).unwrap(), b"{}\n", "{label}");
            assert!(std::fs::symlink_metadata(&hooks).unwrap().is_file(), "{label}");
            assert_eq!(std::fs::read(dest(&home.0, ".project_manager/install.json")).unwrap(), receipt, "{label}");
            std::fs::remove_file(&temp).unwrap();
        }
    }
    // 대상의 부모 폴더가 링크면 받아들이기·기록 쓰기 모두 아무것도 쓰지 않는다.
    let outside_dir = home.0.with_extension("outside-dir");
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("install.json"), &receipt).unwrap();
    let pm_dir = home.0.join(".project_manager");
    std::fs::rename(&pm_dir, home.0.join("pm-moved")).unwrap();
    std::os::unix::fs::symlink(&outside_dir, &pm_dir).unwrap();
    assert!(record_hooks(&home.0).is_err());
    assert_eq!(std::fs::read(outside_dir.join("install.json")).unwrap(), receipt);
    assert!(!outside_dir.join("install.json.tmp").exists());
    let judged = judgment(&home.0, ".codex/hooks.json");
    let codex_dir = home.0.join(".codex");
    std::fs::rename(&codex_dir, home.0.join("codex-moved")).unwrap();
    std::os::unix::fs::symlink(home.0.join("codex-moved"), &codex_dir).unwrap();
    assert!(matches!(accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judged, &Noon), Err(AcceptError::Refused(_))));
    assert_eq!(std::fs::read(home.0.join("codex-moved/hooks.json")).unwrap(), b"{}\n");
    let _ = std::fs::remove_dir_all(&outside_dir);
    let _ = std::fs::remove_file(&outside);
}

/// F-002 — 임시 자리가 폴더면 받아들이기는 백업 앞에서 거절, 기록 쓰기는 엔진 오류이고 아무것도 바뀌지 않는다. 지난 실행이 남긴 일반
/// 임시 파일은 잘라 다시 쓰고 교체로 사라진다.
#[test]
fn temp_place_folders_are_refused_and_stale_temp_files_are_reused() {
    let home = codex_home("temp-folder");
    let receipt = with_receipt(&home);
    let hooks = dest(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{}\n").unwrap();
    let temp = dest(&home.0, ".codex/hooks.json.tmp");
    std::fs::create_dir(&temp).unwrap();
    let error = accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judgment(&home.0, ".codex/hooks.json"), &Noon).unwrap_err();
    assert!(matches!(error, AcceptError::Refused(_)), "{error:?}");
    assert!(!home.0.join(".pm_import_backups").exists());
    let record_temp = dest(&home.0, ".project_manager/install.json.tmp");
    std::fs::create_dir(&record_temp).unwrap();
    assert_eq!(record_kind(record_hooks(&home.0).unwrap_err()), "InstallReceiptError");
    assert_eq!(std::fs::read(dest(&home.0, ".project_manager/install.json")).unwrap(), receipt);
    assert_eq!(std::fs::read(&hooks).unwrap(), b"{}\n");
    std::fs::remove_dir(&temp).unwrap();
    std::fs::remove_dir(&record_temp).unwrap();
    std::fs::write(&temp, "지난 실행이 남긴 아주 긴 임시 내용 ".repeat(200)).unwrap();
    std::fs::write(&record_temp, "x".repeat(10_000)).unwrap();
    let judged = judgment(&home.0, ".codex/hooks.json");
    accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judged, &Noon).unwrap();
    assert_eq!(std::fs::read(&hooks).unwrap(), judged.target.template.bytes);
    assert!(record_hooks(&home.0).unwrap());
    assert!(!temp.exists() && !record_temp.exists());
    assert!(std::fs::read_to_string(dest(&home.0, ".project_manager/install.json")).unwrap().contains("\"template_sha256\": \"t\""));
}

/// 폴더 정션(`mklink /J`, 개발자 모드 없이 된다).
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new(pm_infra::windows_system::system_dir().unwrap().join("cmd.exe")).args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// F-002 의 Windows 갈래 — 임시 자리(`.codex/hooks.json.tmp`, `.project_manager/install.json.tmp`)와 대상의 부모 폴더(`.codex`)가 홈 밖 폴더
/// 정션이면 받아들이기는 백업 앞에서 거절, 기록 쓰기는 엔진 오류이고 홈 밖 폴더에 아무것도 생기지 않는다.
#[cfg(windows)]
#[test]
fn windows_junction_temp_places_are_refused() {
    let home = codex_home("temp-junction");
    let receipt = with_receipt(&home);
    let hooks = dest(&home.0, ".codex/hooks.json");
    std::fs::write(&hooks, "{}\n").unwrap();
    let outside = home.0.with_extension("outside-dir");
    std::fs::create_dir_all(&outside).unwrap();
    let temp = dest(&home.0, ".codex/hooks.json.tmp");
    junction(&temp, &outside);
    let error = accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judgment(&home.0, ".codex/hooks.json"), &Noon).unwrap_err();
    assert!(matches!(error, AcceptError::Refused(_)), "{error:?}");
    assert!(!home.0.join(".pm_import_backups").exists());
    let record_temp = dest(&home.0, ".project_manager/install.json.tmp");
    junction(&record_temp, &outside);
    assert_eq!(record_kind(record_hooks(&home.0).unwrap_err()), "InstallReceiptError");
    assert_eq!(std::fs::read(dest(&home.0, ".project_manager/install.json")).unwrap(), receipt);
    assert_eq!(std::fs::read(&hooks).unwrap(), b"{}\n");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    std::fs::remove_dir(&temp).unwrap();
    std::fs::remove_dir(&record_temp).unwrap();
    let judged = judgment(&home.0, ".codex/hooks.json");
    let codex_dir = home.0.join(".codex");
    std::fs::rename(&codex_dir, home.0.join("codex-moved")).unwrap();
    junction(&codex_dir, &home.0.join("codex-moved"));
    assert!(matches!(accept_adapter_config(&DestRoot::pin(&home.0).unwrap(), &judged, &Noon), Err(AcceptError::Refused(_))));
    assert_eq!(std::fs::read(home.0.join("codex-moved").join("hooks.json")).unwrap(), b"{}\n");
    std::fs::remove_dir(&codex_dir).unwrap();
    let _ = std::fs::remove_dir_all(&outside);
}

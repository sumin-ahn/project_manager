//! 설치 기록 읽기와 쓰기 (Python `infra/install_receipt.py` 의 상수, `_install_receipt_fix_hint`, `_load_install_receipt_document`,
//! `_read_install_receipt_raw`, `read_install_receipt`, `record_install_receipt`, `established_harnesses`, `_has_adapter_shape`,
//! `_installed_harnesses_with_authority` 의 기록 갈래, `app/install_plan.earlier_install_relpaths`).
//!
//! 없음은 뿌리·파일이 없을 때뿐이다. 열기 실패(링크·폴더·권한·UTF-8 아님)와 형식 오류(JSON·최상위 객체 아님·`harnesses` 목록
//! 아님·등록 하네스 0·`shipped` 절의 형·경로)는 엔진 오류다(Python 은 경고 뒤 증거 추론으로 내려간다, D6). `schema` 칸은 보지 않는다(사용자 지시
//! 2026-12-11, K3. 판이 어긋난 실행 파일은 R6-07 판 고정이 막는다). 기록 없는 홈의 하네스 추론, 손상 기록 백업, 미등록 이름 보존, 상위 schema
//! 쓰기 거절은 옮기지 않는다(C1·C3·K3, R6-03 설계 3.3절).
//!
//! 쓰기는 `write_install_receipt` 하나다: 홈 `.local/install-receipt.lock`(가장 안쪽 잠금) 안에서 기록을 다시 읽고 고칠 내용을 적용해,
//! 그린 바이트가 지금 파일과 다를 때만 원자 교체한다(같은 문서면 같은 바이트, 같으면 쓰지 않는다).

use crate::fs::{exclusive_file_lock, is_dir, is_file, FsError, DEFAULT_LOCK_MODE};
use crate::install_files::{read_dest_text_keeping_newlines, write_dest_atomic, CopyAction, DestError, DestRoot};
use crate::out::Out;
use crate::shipped::{template_files, ShippedError};
use pm_core::adapter_judgment::content_sha256;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::install_rules::{Weight, ADD_HARNESS_ADAPTER, HARNESS_TEMPLATE_DIRS, INSTANCE_OWNED_ADAPTER_FILES, REGISTERED_HARNESSES};
use pm_core::shipped_record::{
    apply_receipt_patch, entry_kind, new_receipt_document, parse_shipped, render_install_receipt, EntryKind, ReceiptPatch, ShippedEntry,
    RECEIPT_SCHEMA_WRITTEN,
};
use pm_core::update_rules::unregistered_harness_line;
use pm_core::ENGINE_REV;
use pm_pycompat::pyjson::{loads, py_str_value, JValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// 설치 기록 자리(홈 상대).
pub const INSTALL_RECEIPT_RELPATH: &str = ".project_manager/install.json";
/// 이 엔진이 쓰는 기록 schema(읽을 때는 보지 않는다).
pub const INSTALL_RECEIPT_SCHEMA: i64 = RECEIPT_SCHEMA_WRITTEN;
/// 기록 쓰기 잠금 파일 이름(홈 `.project_manager/.local` 아래).
pub const INSTALL_RECEIPT_LOCK_NAME: &str = "install-receipt.lock";
const HARNESSES_KEY: &str = "harnesses";
const RECEIPT_TYPE_NAME: &str = "InstallReceiptError";

/// 설치 기록을 읽지 못함(`Unreadable`) 또는 형식이 깨짐(`Corrupt`). 글은 사유와 고칠 자리를 담는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptError {
    Unreadable(String),
    Corrupt(String),
}

impl ReceiptError {
    pub fn type_name(&self) -> &'static str {
        RECEIPT_TYPE_NAME
    }
}

impl fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReceiptError::Unreadable(message) | ReceiptError::Corrupt(message) => f.write_str(message),
        }
    }
}

impl From<ReceiptError> for EngineError {
    fn from(error: ReceiptError) -> Self {
        EngineError::new(error.type_name(), error.to_string())
    }
}

/// 기록 파일의 표시 경로(`Path(dest_root) / INSTALL_RECEIPT_RELPATH`).
fn receipt_path(root: &Path) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(INSTALL_RECEIPT_RELPATH.split('/'));
    path
}

/// `_install_receipt_fix_hint` — 기록을 사람이 고칠 자리.
pub fn install_receipt_fix_hint(root: &Path) -> String {
    format!("수정 경로: {} 의 `harnesses` 배열을 직접 편집하세요", crate::paths::display(&receipt_path(root)))
}

fn unreadable(root: &Path, detail: impl fmt::Display) -> ReceiptError {
    ReceiptError::Unreadable(format!(
        "설치 기록을 읽을 수 없습니다 ({}: {detail}). {}.",
        crate::paths::display(&receipt_path(root)),
        install_receipt_fix_hint(root)
    ))
}

fn corrupt(root: &Path, detail: impl fmt::Display) -> ReceiptError {
    ReceiptError::Corrupt(format!(
        "설치 기록 형식이 올바르지 않습니다 ({}: {detail}). {}.",
        crate::paths::display(&receipt_path(root)),
        install_receipt_fix_hint(root)
    ))
}

/// 기록 파일의 글(줄 끝 그대로). 뿌리가 폴더가 아니거나(없음 포함) 파일이 없으면 None.
fn read_receipt_text(root: &Path) -> Result<Option<String>, ReceiptError> {
    match crate::fs::is_dir(root) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(error) => return Err(unreadable(root, error)),
    }
    let pinned = DestRoot::pin(root).map_err(|error| unreadable(root, error))?;
    match read_dest_text_keeping_newlines(&pinned, INSTALL_RECEIPT_RELPATH) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.is_absent() => Ok(None),
        Err(error) => Err(unreadable(root, error)),
    }
}

fn parse_receipt_text(root: &Path, text: &str) -> Result<JValue, ReceiptError> {
    let document = loads(text).map_err(|error| corrupt(root, error))?;
    if !matches!(document, JValue::Obj(_)) {
        return Err(corrupt(root, "기록 최상위는 객체여야 합니다"));
    }
    Ok(document)
}

/// `_load_install_receipt_document` — 기록 문서. 뿌리가 폴더가 아니거나(없음 포함) 파일이 없으면 None.
pub fn load_install_receipt_document(root: &Path) -> Result<Option<JValue>, ReceiptError> {
    read_receipt_text(root)?.map(|text| parse_receipt_text(root, &text)).transpose()
}

/// 기록의 `harnesses` 가운데 등록되지 않은 값(적힌 차례). 목록이 아니면 빈 목록이다(꼴은 `receipt_harnesses` 가 거절한다).
fn unregistered_harnesses(document: &JValue) -> Vec<String> {
    let Some(JValue::Arr(recorded)) = document.get(HARNESSES_KEY) else { return Vec::new() };
    let registered = |value: &JValue| value.as_str().is_some_and(|name| REGISTERED_HARNESSES.contains(&name));
    recorded.iter().filter(|value| !registered(value)).map(|value| py_str_value(Some(value))).collect()
}

/// 기록의 하네스 목록으로 홈을 바꾸는 명령(갱신, 자동 맞추기, 다리, 설치, 하네스 더하기)이 첫 쓰기 전에 보는 거절 줄 — 등록되지 않은 이름이 있으면 그 줄, 없으면 None.
pub fn unregistered_harness_refusal(document: &JValue, root: &Path) -> Option<String> {
    let unknown = unregistered_harnesses(document);
    (!unknown.is_empty()).then(|| unregistered_harness_line(&unknown, &crate::paths::display(&receipt_path(root))))
}

/// 기록 문서의 하네스 검사 — 미등록 이름은 표준 오류 한 줄로 알리고 빼며, 등록 이름이 0 이면 `Corrupt`. 등록 차례로 돌려준다.
fn receipt_harnesses(document: &JValue, root: &Path, out: &Out) -> Result<Vec<&'static str>, ReceiptError> {
    let Some(JValue::Arr(recorded)) = document.get(HARNESSES_KEY) else {
        return Err(corrupt(root, "harnesses 는 목록이어야 합니다"));
    };
    let unknown = unregistered_harnesses(document);
    if !unknown.is_empty() {
        out.err_line(&format!(
            "경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: {} ({}).",
            unknown.join(", "),
            crate::paths::display(&receipt_path(root))
        ));
    }
    let known: Vec<&'static str> =
        REGISTERED_HARNESSES.into_iter().filter(|name| recorded.iter().any(|value| value.as_str() == Some(name))).collect();
    if known.is_empty() {
        return Err(ReceiptError::Corrupt(format!(
            "설치 기록에 유효한 하네스가 없습니다 ({}). {}.",
            crate::paths::display(&receipt_path(root)),
            install_receipt_fix_hint(root)
        )));
    }
    Ok(known)
}

/// `read_install_receipt` — 기록된 설치 하네스(등록 차례). 기록이 없으면 None. 미등록 이름은 표준 오류 한 줄로 알리고 뺀다.
pub fn read_install_receipt(root: &Path, out: &Out) -> Result<Option<Vec<&'static str>>, ReceiptError> {
    let Some(document) = load_install_receipt_document(root)? else { return Ok(None) };
    receipt_harnesses(&document, root, out).map(Some)
}

/// `shipped` 절의 형식 오류.
fn shipped_corrupt(root: &Path, reason: &str) -> ReceiptError {
    let path = crate::paths::display(&receipt_path(root));
    ReceiptError::Corrupt(format!(
        "설치 기록 형식이 올바르지 않습니다 ({path}: {reason}). 수정 경로: {path} 의 `shipped` 항목을 고치거나 지우세요(지운 항목은 기록 없음으로 판정한다)."
    ))
}

/// 한 번 읽은 설치 기록 — 문서, 하네스(등록 차례), 출하 파일 기록.
#[derive(Clone, Debug, PartialEq)]
pub struct InstallReceipt {
    pub document: JValue,
    pub harnesses: Vec<&'static str>,
    pub shipped: BTreeMap<String, ShippedEntry>,
}

/// 기록을 한 번 읽는다(하네스 검사와 출하 파일 기록 검사). 기록이 없으면 None. 미등록 경고는 이 한 번만 난다.
pub fn load_install_receipt(root: &Path, out: &Out) -> Result<Option<InstallReceipt>, ReceiptError> {
    load_install_receipt_document(root)?.map(|document| parse_install_receipt(document, root, out)).transpose()
}

/// 하네스 목록을 새로 쓰는 명령(설치, 하네스 더하기)의 기록 읽기 — 등록되지 않은 이름이 있으면 거절한다. 기록이 없으면 None.
pub fn load_install_receipt_to_rewrite(root: &Path, out: &Out) -> Result<Option<InstallReceipt>, PmError> {
    let Some(document) = load_install_receipt_document(root).map_err(engine)? else { return Ok(None) };
    if let Some(line) = unregistered_harness_refusal(&document, root) {
        return Err(PmError::Reject(line));
    }
    parse_install_receipt(document, root, out).map(Some).map_err(engine)
}

/// 읽은 기록 문서의 하네스 검사와 출하 파일 기록 검사.
pub fn parse_install_receipt(document: JValue, root: &Path, out: &Out) -> Result<InstallReceipt, ReceiptError> {
    let harnesses = receipt_harnesses(&document, root, out)?;
    let shipped = parse_shipped(&document).map_err(|reason| shipped_corrupt(root, &reason))?;
    Ok(InstallReceipt { document, harnesses, shipped })
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 기록을 쓴다 — 잠금 안에서 다시 읽은 문서에 고칠 내용을 적용하고, 그린 바이트가 지금 파일과 다를 때만 원자 교체한다(바뀌었으면 참).
/// 기록이 없으면 `patch.harnesses` 가 있을 때만 새 문서에서 시작한다(설치). 읽기·형식 오류는 `InstallReceiptError` 엔진 오류다.
pub fn write_install_receipt(home: &Home, patch: &ReceiptPatch) -> Result<bool, PmError> {
    edit_install_receipt(home, &mut |document| {
        if document.is_none() && patch.harnesses.is_some() {
            *document = Some(new_receipt_document());
        }
        match document {
            Some(document) => apply_receipt_patch(document, patch),
            None => Ok(()),
        }
    })
}

/// 기록 고치기 — 잠금 안에서 다시 읽은 문서(없으면 None, 있으면 `shipped` 절 검사를 마친 문서)를 `edit` 가 고치고, 그린 바이트가 지금
/// 파일과 다를 때만 원자 교체한다(바뀌었으면 참). `edit` 뒤에도 문서가 없으면 엔진 오류, `edit` 의 오류 글은 `shipped` 형식 오류로 감싼다.
pub fn edit_install_receipt(home: &Home, edit: &mut dyn FnMut(&mut Option<JValue>) -> Result<(), String>) -> Result<bool, PmError> {
    let root = home.root.as_path();
    exclusive_file_lock(&home.local_dir.join(INSTALL_RECEIPT_LOCK_NAME), DEFAULT_LOCK_MODE, || {
        let current = read_receipt_text(root).map_err(engine)?;
        let mut document = match &current {
            Some(text) => {
                let document = parse_receipt_text(root, text).map_err(engine)?;
                parse_shipped(&document).map_err(|reason| engine(shipped_corrupt(root, &reason)))?;
                Some(document)
            }
            None => None,
        };
        edit(&mut document).map_err(|reason| engine(shipped_corrupt(root, &reason)))?;
        let Some(document) = document else {
            return Err(engine(EngineError::new(
                RECEIPT_TYPE_NAME,
                format!("설치 기록이 없어 쓸 수 없습니다: {}", crate::paths::display(&receipt_path(root))),
            )));
        };
        let text = render_install_receipt(&document);
        if current.as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        // 임시 자리(`install.json.tmp`)와 중간 폴더는 링크를 따라가지 않는다 — 링크·폴더면 아무것도 쓰지 않고 `InstallReceiptError`
        // 엔진 오류다. OS 오류는 그 오류 그대로(쓰기 실패 뒤 임시 파일은 지운다).
        let unwritable = |error: DestError| match error {
            DestError::Fs(error) => engine(error),
            refusal => engine(EngineError::new(
                RECEIPT_TYPE_NAME,
                format!("설치 기록을 쓸 수 없습니다: {} ({refusal})", crate::paths::display(&receipt_path(root))),
            )),
        };
        let pinned = DestRoot::pin(root).map_err(unwritable)?;
        write_dest_atomic(&pinned, INSTALL_RECEIPT_RELPATH, text.as_bytes()).map_err(unwritable)?;
        Ok(true)
    })
}

/// `_has_adapter_shape(root, harness)` — 어댑터 자리(폴더나 파일)가 모두 있고 뿌리 문서가 파일인가(링크는 따라간다). 없음은 거짓, 그 밖의 OS
/// 오류는 오류다(Python `is_dir` 은 모두 거짓).
pub fn has_adapter_shape(root: &Path, harness: &str) -> Result<bool, FsError> {
    let Some((_, dirs, root_doc)) = ADD_HARNESS_ADAPTER.iter().find(|(name, _, _)| *name == harness) else { return Ok(false) };
    for dir in *dirs {
        let place = root.join(dir);
        if !is_dir(&place)? && !is_file(&place)? {
            return Ok(false);
        }
    }
    is_file(&root.join(root_doc))
}

/// 기록의 하네스(그대로). 기록엔 있는데 어댑터 모양이 없는 하네스는 경고 한 줄로 알린다(Python 은 같은 줄을 두 번 낸다, D13).
pub fn installed_harnesses(root: &Path, receipt: &InstallReceipt, out: &Out) -> Result<Vec<&'static str>, FsError> {
    let mut ghosts = Vec::new();
    for name in &receipt.harnesses {
        if !has_adapter_shape(root, name)? {
            ghosts.push(*name);
        }
    }
    if !ghosts.is_empty() {
        out.err_line(&format!(
            "경고: 설치 기록의 {} 어댑터가 트리에 없습니다 — 기록을 진실로 쓰므로 표기 독자에는 그대로 남습니다. 제거하려면 {}.",
            ghosts.join(", "),
            install_receipt_fix_hint(root)
        ));
    }
    Ok(receipt.harnesses.clone())
}

/// `established_harnesses(root, candidates, preexisting)` — 기록에 올릴 자격이 있는 하네스(이미 있던 것이거나 어댑터 모양이 섰다)와 뺀 것.
pub fn established_harnesses(
    root: &Path,
    candidates: &[&'static str],
    preexisting: &[&str],
) -> Result<(Vec<&'static str>, Vec<&'static str>), FsError> {
    let (mut established, mut dropped) = (Vec::new(), Vec::new());
    for name in candidates {
        if preexisting.contains(name) || has_adapter_shape(root, name)? {
            established.push(*name);
        } else {
            dropped.push(*name);
        }
    }
    Ok((established, dropped))
}

/// `earlier_install_relpaths(installed)` — 이미 설치된 하네스의 판이 full 로 출하하는 경로(이 홈의 이전 설치가 깐 파일).
pub fn earlier_install_relpaths(installed: &[&str]) -> Result<BTreeSet<String>, ShippedError> {
    let mut relpaths = BTreeSet::new();
    for harness in installed {
        for (name, dirs) in HARNESS_TEMPLATE_DIRS {
            if name == *harness {
                for dir in dirs {
                    relpaths.extend(template_files(dir, Weight::Full)?.into_iter().map(|(rel, _)| rel));
                }
            }
        }
    }
    Ok(relpaths)
}

/// 복사한 instance-owned 파일의 출하 파일 기록 항목(출하본 바이트로 계산, 파일 읽기 없음). 설정은 dest 해시 = 출하본 내용 해시,
/// 진입 문서는 출하 파일 키(lite 면 `X.lite.md`)와 내용 해시, 판은 이 엔진의 `ENGINE_REV` 다(R6-05 가 부른다).
pub fn instance_owned_entries(copied: &[CopyAction]) -> Vec<(String, ShippedEntry)> {
    let owned: BTreeSet<&str> = INSTANCE_OWNED_ADAPTER_FILES.iter().flat_map(|(_, files)| files.iter().copied()).collect();
    copied
        .iter()
        .filter(|action| owned.contains(action.rel.as_str()))
        .filter_map(|action| {
            let digest = content_sha256(action.source.bytes);
            let (template, version) = (action.source.key.to_string(), ENGINE_REV.to_string());
            let entry = match entry_kind(&action.rel) {
                EntryKind::AdapterConfig => ShippedEntry::AdapterConfig { sha256: digest.clone(), template, template_sha256: digest, version },
                EntryKind::EntryDocument => ShippedEntry::EntryDocument { template, template_sha256: digest, version },
                EntryKind::EngineOwned => return None,
            };
            Some((action.rel.clone(), entry))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::captured;
    use crate::tempdir::TempDir;

    fn home(d: &TempDir, receipt: Option<&[u8]>) -> PathBuf {
        let root = d.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        if let Some(bytes) = receipt {
            std::fs::write(receipt_path(&root), bytes).unwrap();
        }
        root
    }

    fn read(root: &Path) -> (Result<Option<Vec<&'static str>>, ReceiptError>, String) {
        let (out, err) = captured();
        let result = read_install_receipt(root, &out);
        out.flush();
        (result, err.text())
    }

    /// 뿌리·파일이 없으면 조용히 None(Python 과 같다).
    #[test]
    fn absent_root_or_file_is_none() {
        let d = TempDir::new();
        assert_eq!(read(&d.path().join("absent")).0, Ok(None));
        let root = home(&d, None);
        assert_eq!(read(&root), (Ok(None), String::new()));
    }

    /// 형식 오류는 `Corrupt`, 글은 Python 사유와 고칠 자리다(설계 6.1절 표, Python 은 경고 뒤 None).
    #[test]
    fn corrupt_shapes_are_errors() {
        let cases: [(&[u8], &str); 6] = [
            (b"{", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
            ("\u{feff}{\"harnesses\": [\"claude\"]}".as_bytes(), "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)"),
            (b"[\"claude\"]", "기록 최상위는 객체여야 합니다"),
            (b"{\"harnesses\": \"claude\"}", "harnesses 는 목록이어야 합니다"),
            (b"{\"schema\": 2}", "harnesses 는 목록이어야 합니다"),
            (b"{\"harnesses\": []}", ""),
        ];
        for (bytes, detail) in cases {
            let d = TempDir::new();
            let root = home(&d, Some(bytes));
            let error = read(&root).0.unwrap_err();
            assert!(matches!(error, ReceiptError::Corrupt(_)), "{error}");
            let path = crate::paths::display(&receipt_path(&root));
            let hint = install_receipt_fix_hint(&root);
            let expected = if detail.is_empty() {
                format!("설치 기록에 유효한 하네스가 없습니다 ({path}). {hint}.")
            } else {
                format!("설치 기록 형식이 올바르지 않습니다 ({path}: {detail}). {hint}.")
            };
            assert_eq!(error.to_string(), expected);
            assert_eq!(EngineError::from(error).kind, "InstallReceiptError");
        }
    }

    /// 열기 실패(UTF-8 아님, 폴더, 링크, 권한 000)는 `Unreadable` 이다(Python 은 경고 뒤 None).
    #[test]
    fn unreadable_shapes_are_errors() {
        let d = TempDir::new();
        let root = home(&d, Some(&[0xff, 0xfe]));
        let error = read(&root).0.unwrap_err();
        assert!(matches!(error, ReceiptError::Unreadable(_)));
        assert!(error.to_string().contains(": 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte). 수정 경로: "), "{error}");
        let d = TempDir::new();
        let root = home(&d, None);
        std::fs::create_dir(receipt_path(&root)).unwrap();
        assert!(read(&root).0.unwrap_err().to_string().contains("경로가 일반 파일이 아닙니다"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let d = TempDir::new();
            let root = home(&d, None);
            std::os::unix::fs::symlink(d.path().join("elsewhere.json"), receipt_path(&root)).unwrap();
            std::fs::write(d.path().join("elsewhere.json"), "{\"harnesses\": [\"claude\"]}").unwrap();
            assert!(read(&root).0.unwrap_err().to_string().contains("symlink 교체 의심"));
            let d = TempDir::new();
            let root = home(&d, Some(b"{\"harnesses\": [\"claude\"]}"));
            std::fs::set_permissions(receipt_path(&root), std::fs::Permissions::from_mode(0o000)).unwrap();
            let denied = std::fs::read(receipt_path(&root)).is_err();
            let result = read(&root).0;
            std::fs::set_permissions(receipt_path(&root), std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(denied, "권한이 읽기를 막지 않는 환경이다(root 등)");
            assert!(result.unwrap_err().to_string().contains("Permission denied (os error 13): 'install.json'"));
        }
    }

    /// `schema` 칸은 보지 않는다(상위 schema·없음·글 모두 읽는다, K3). 미등록 이름은 한 줄 알리고 등록 차례로 남긴다.
    #[test]
    fn schema_is_not_checked_and_unknown_names_are_dropped_loudly() {
        for schema in ["\"schema\": 3, ", "", "\"schema\": \"x\", "] {
            let d = TempDir::new();
            let root = home(&d, Some(format!("{{{schema}\"harnesses\": [\"codex\", \"claude\"]}}").as_bytes()));
            assert_eq!(read(&root), (Ok(Some(vec!["claude", "codex"])), String::new()), "{schema}");
        }
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"harnesses\": [\"zzz\", \"claude\", 1, null]}"));
        let (result, err) = read(&root);
        assert_eq!(result, Ok(Some(vec!["claude"])));
        assert_eq!(err, format!("경고: 설치 기록에 미등록 하네스가 있어 판정에서 제외합니다: zzz, 1, None ({}).\n", crate::paths::display(&receipt_path(&root))));
    }

    fn load(root: &Path) -> (Result<Option<InstallReceipt>, ReceiptError>, String) {
        let (out, err) = captured();
        let result = load_install_receipt(root, &out);
        out.flush();
        (result, err.text())
    }

    fn engine_home(root: &Path) -> Home {
        crate::paths::home_at(root, None, None).unwrap()
    }

    fn config_entry(sha: &str) -> ShippedEntry {
        ShippedEntry::AdapterConfig { sha256: sha.into(), template: "templates/codex/.codex/hooks.json".into(), template_sha256: "t".into(), version: "v".into() }
    }

    /// 한 번 읽기 — 미등록 경고 한 번, `shipped` 형식 오류는 `Corrupt`(6.2절 글), schema 값은 보지 않는다.
    #[test]
    fn load_reads_harnesses_and_shipped_once() {
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"schema\": 9, \"harnesses\": [\"zzz\", \"codex\"], \"shipped\": {\"x/y\": {\"sha256\": \"a\"}}}"));
        let (result, err) = load(&root);
        let receipt = result.unwrap().unwrap();
        assert_eq!(receipt.harnesses, vec!["codex"]);
        assert_eq!(receipt.shipped["x/y"], ShippedEntry::EngineOwned { sha256: "a".into() });
        assert_eq!(err.matches("경고: 설치 기록에 미등록 하네스가 있어").count(), 1);
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"harnesses\": [\"codex\"], \"shipped\": {\"../x\": {\"sha256\": \"a\"}}}"));
        let path = crate::paths::display(&receipt_path(&root));
        assert_eq!(
            load(&root).0.unwrap_err().to_string(),
            format!("설치 기록 형식이 올바르지 않습니다 ({path}: shipped 의 경로가 홈 안 상대 경로가 아닙니다: ../x). 수정 경로: {path} 의 `shipped` 항목을 고치거나 지우세요(지운 항목은 기록 없음으로 판정한다).")
        );
        let d = TempDir::new();
        assert_eq!(load(&home(&d, None)).0, Ok(None));
    }

    /// 쓰기 — 다른 칸·손대지 않은 항목은 그대로, 같은 바이트는 쓰지 않음(참·거짓과 inode), 잠금 파일 자리, 기록이 없으면 하네스 없이 쓰지 않음.
    #[test]
    fn write_patches_in_place_and_skips_identical_bytes() {
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"engine\": {\"pin\": \"v2\"}, \"harnesses\": [\"codex\"], \"schema\": 2, \"shipped\": {\"keep\": {\"sha256\": \"k\"}}}"));
        let home_paths = engine_home(&root);
        let patch = ReceiptPatch { set: vec![(".codex/hooks.json".into(), config_entry("d"))], ..ReceiptPatch::default() };
        assert!(write_install_receipt(&home_paths, &patch).unwrap());
        let written = std::fs::read_to_string(receipt_path(&root)).unwrap();
        assert!(written.starts_with("{\n  \"engine\": {\n    \"pin\": \"v2\"\n  },\n  \"harnesses\": [\n    \"codex\"\n  ],\n  \"schema\": 3,\n"), "{written}");
        assert!(written.contains("\"keep\": {\n      \"sha256\": \"k\"\n    }\n") && written.ends_with("}\n") && !written.contains('\r'), "{written}");
        assert!(home_paths.local_dir.join(INSTALL_RECEIPT_LOCK_NAME).is_file());
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(receipt_path(&root)).unwrap());
        assert!(!write_install_receipt(&home_paths, &patch).unwrap());
        assert_eq!(std::fs::read_to_string(receipt_path(&root)).unwrap(), written);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(receipt_path(&root)).unwrap()), inode);
        let remove = ReceiptPatch { remove: vec!["keep".into()], ..ReceiptPatch::default() };
        assert!(write_install_receipt(&home_paths, &remove).unwrap());
        assert!(!std::fs::read_to_string(receipt_path(&root)).unwrap().contains("keep"));

        let d = TempDir::new();
        let root = home(&d, None);
        let error = write_install_receipt(&engine_home(&root), &patch).unwrap_err();
        let PmError::Engine(error) = error else { panic!() };
        assert_eq!(error.kind, "InstallReceiptError");
        assert_eq!(error.detail, format!("설치 기록이 없어 쓸 수 없습니다: {}", crate::paths::display(&receipt_path(&root))));
        assert!(!receipt_path(&root).exists());
        let install = ReceiptPatch { harnesses: Some(vec!["claude"]), ..ReceiptPatch::default() };
        assert!(write_install_receipt(&engine_home(&root), &install).unwrap());
        assert_eq!(std::fs::read_to_string(receipt_path(&root)).unwrap(), "{\n  \"harnesses\": [\n    \"claude\"\n  ],\n  \"schema\": 3,\n  \"shipped\": {}\n}\n");
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"harnesses\": [\"codex\"], \"shipped\": []}"));
        let before = std::fs::read(receipt_path(&root)).unwrap();
        assert!(write_install_receipt(&engine_home(&root), &patch).is_err());
        assert_eq!(std::fs::read(receipt_path(&root)).unwrap(), before);
    }

    /// 쓰기 실패(읽기 전용 `.project_manager`) — 오류로 끝나고 옛 기록 그대로, 임시 파일 없음(Python 은 경고 뒤 계속, D17).
    #[cfg(unix)]
    #[test]
    fn write_failure_keeps_the_old_receipt() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"harnesses\": [\"codex\"]}"));
        let home_paths = engine_home(&root);
        std::fs::create_dir_all(&home_paths.local_dir).unwrap();
        let pm_dir = root.join(".project_manager");
        std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let blocked = std::fs::write(pm_dir.join("probe"), b"").is_err();
        let result = write_install_receipt(&home_paths, &ReceiptPatch { set: vec![("x".into(), ShippedEntry::EngineOwned { sha256: "s".into() })], ..ReceiptPatch::default() });
        let names: Vec<String> = std::fs::read_dir(&pm_dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(blocked, "권한이 쓰기를 막지 않는 환경이다(root 등)");
        let PmError::Engine(error) = result.unwrap_err() else { panic!() };
        assert_eq!(error.kind, "OS 오류");
        assert_eq!(std::fs::read(receipt_path(&root)).unwrap(), b"{\"harnesses\": [\"codex\"]}");
        assert!(!names.iter().any(|name| name.ends_with(".tmp")), "{names:?}");
    }

    /// 유령 경고 한 번(D13), 어댑터 모양, 자격 있는 하네스, 이전 설치 경로, instance-owned 항목의 칸과 lite 키.
    #[test]
    fn ghosts_shapes_and_instance_entries() {
        let d = TempDir::new();
        let root = home(&d, Some(b"{\"harnesses\": [\"claude\", \"codex\"]}"));
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::write(root.join("CLAUDE.md"), "x").unwrap();
        let (out, err) = captured();
        let receipt = load_install_receipt(&root, &out).unwrap().unwrap();
        assert_eq!(installed_harnesses(&root, &receipt, &out).unwrap(), vec!["claude", "codex"]);
        out.flush();
        assert_eq!(
            err.text(),
            format!("경고: 설치 기록의 codex 어댑터가 트리에 없습니다 — 기록을 진실로 쓰므로 표기 독자에는 그대로 남습니다. 제거하려면 {}.\n", install_receipt_fix_hint(&root))
        );
        assert!(has_adapter_shape(&root, "claude").unwrap() && !has_adapter_shape(&root, "opencode").unwrap());
        // agy 의 훅 자리는 파일 하나다.
        let agy = d.path().join("agy");
        std::fs::create_dir_all(agy.join(".agents/skills")).unwrap();
        std::fs::write(agy.join("AGENTS.md"), "x").unwrap();
        assert!(!has_adapter_shape(&agy, "agy").unwrap(), "훅 파일이 없다");
        std::fs::write(agy.join(".agents/hooks.json"), "{}").unwrap();
        assert!(has_adapter_shape(&agy, "agy").unwrap());
        assert_eq!(established_harnesses(&root, &["claude", "codex"], &["codex"]).unwrap(), (vec!["claude", "codex"], vec![]));
        assert_eq!(established_harnesses(&root, &["opencode"], &[]).unwrap(), (vec![], vec!["opencode"]));
        let earlier = earlier_install_relpaths(&["codex"]).unwrap();
        assert!(earlier.contains(".codex/hooks.json") && earlier.contains("AGENTS.md") && !earlier.contains("CLAUDE.md"));
        let lite = crate::shipped::template_files("claude_code", Weight::Lite).unwrap();
        let actions: Vec<CopyAction> = lite
            .iter()
            .filter(|(rel, _)| ["CLAUDE.md", ".claude/settings.json", ".project_manager/wiki/pm_role.md"].contains(&rel.as_str()))
            .map(|(rel, source)| CopyAction { rel: rel.clone(), tree: "claude_code", source: *source, backup_rel: None, existed: false, git_safe_skip: false })
            .collect();
        let entries = instance_owned_entries(&actions);
        assert_eq!(entries.len(), 2, "{entries:?}");
        for (rel, entry) in entries {
            match entry {
                ShippedEntry::AdapterConfig { sha256, template, template_sha256, version } => {
                    assert_eq!((rel.as_str(), template.as_str(), version.as_str()), (".claude/settings.json", "templates/claude_code/.claude/settings.json", ENGINE_REV));
                    assert_eq!(sha256, template_sha256);
                }
                ShippedEntry::EntryDocument { template, version, .. } => {
                    assert_eq!((rel.as_str(), template.as_str(), version.as_str()), ("CLAUDE.md", "templates/claude_code/CLAUDE.lite.md", ENGINE_REV));
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

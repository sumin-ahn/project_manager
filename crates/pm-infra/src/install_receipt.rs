//! 설치 기록 읽기 (Python `infra/install_receipt.py` 의 상수, `_install_receipt_fix_hint`, `_load_install_receipt_document`,
//! `_read_install_receipt_raw`, `read_install_receipt`). 쓰기는 R6-03 이 덧붙인다.
//!
//! 없음은 뿌리·파일이 없을 때뿐이다. 열기 실패(링크·폴더·권한·UTF-8 아님)와 형식 오류(JSON·최상위 객체 아님·`harnesses` 목록
//! 아님·등록 하네스 0)는 엔진 오류다(Python 은 경고 뒤 증거 추론으로 내려간다, D6). `schema` 칸은 보지 않는다(사용자 지시
//! 2026-12-11, K3. 판이 어긋난 실행 파일은 R6-07 판 고정이 막는다).

use crate::install_files::{read_dest_text, DestRoot};
use crate::out::Out;
use pm_core::exit::EngineError;
use pm_core::install_rules::REGISTERED_HARNESSES;
use pm_pycompat::pyjson::{loads, py_str_value, JValue};
use std::fmt;
use std::path::{Path, PathBuf};

/// 설치 기록 자리(홈 상대).
pub const INSTALL_RECEIPT_RELPATH: &str = ".project_manager/install.json";
/// 이 엔진이 쓰는 기록 schema(R6-03 이 새 schema 를 쓰면 바꾼다).
pub const INSTALL_RECEIPT_SCHEMA: i64 = 2;
/// 인스턴스 소유 판 좌표 칸.
pub const INSTALL_RECEIPT_TEMPLATE_COORDINATES_KEY: &str = "instance_owned_templates";
/// 손상 기록을 옮겨 둘 때의 꼬리(R6-03).
pub const INSTALL_RECEIPT_CORRUPT_SUFFIX: &str = ".corrupt";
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

/// `_load_install_receipt_document` — 기록 문서. 뿌리가 폴더가 아니거나(없음 포함) 파일이 없으면 None.
pub fn load_install_receipt_document(root: &Path) -> Result<Option<JValue>, ReceiptError> {
    match crate::fs::is_dir(root) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(error) => return Err(unreadable(root, error)),
    }
    let pinned = DestRoot::pin(root).map_err(|error| unreadable(root, error))?;
    let text = match read_dest_text(&pinned, INSTALL_RECEIPT_RELPATH) {
        Ok(text) => text,
        Err(error) if error.is_absent() => return Ok(None),
        Err(error) => return Err(unreadable(root, error)),
    };
    let document = loads(&text).map_err(|error| corrupt(root, error))?;
    if !matches!(document, JValue::Obj(_)) {
        return Err(corrupt(root, "기록 최상위는 객체여야 합니다"));
    }
    Ok(Some(document))
}

/// `read_install_receipt` — 기록된 설치 하네스(등록 차례). 기록이 없으면 None. 미등록 이름은 표준 오류 한 줄로 알리고 뺀다.
pub fn read_install_receipt(root: &Path, out: &Out) -> Result<Option<Vec<&'static str>>, ReceiptError> {
    let Some(document) = load_install_receipt_document(root)? else { return Ok(None) };
    let Some(JValue::Arr(recorded)) = document.get(HARNESSES_KEY) else {
        return Err(corrupt(root, "harnesses 는 목록이어야 합니다"));
    };
    let registered = |value: &JValue| value.as_str().is_some_and(|name| REGISTERED_HARNESSES.contains(&name));
    let unknown: Vec<String> = recorded.iter().filter(|value| !registered(value)).map(|value| py_str_value(Some(value))).collect();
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
    Ok(Some(known))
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
            assert!(result.unwrap_err().to_string().contains("[Errno 13] Permission denied: 'install.json'"));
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
}

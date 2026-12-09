//! 파일 읽기 (Python `infra/fs.py` 의 `read_text_shared` 대응).
//!
//! Windows 의 공유 모드 열기(`CreateFileW` + FILE_SHARE_*)는 옮기지 않았다 — `std::fs::read` 는 Windows 에서
//! FILE_SHARE_READ|FILE_SHARE_WRITE 로 열고 FILE_SHARE_DELETE 는 주지 않는다(원자 교체와 겹치면 실패할 수 있다).

use std::path::Path;

/// 파이썬 `UnicodeDecodeError` 문구 (`'utf-8' codec can't decode ...`).
pub fn utf8_error_message(bytes: &[u8], err: &std::str::Utf8Error) -> String {
    let pos = err.valid_up_to();
    let first = bytes[pos];
    match err.error_len() {
        None => {
            let end = bytes.len() - 1;
            if end == pos {
                format!("'utf-8' codec can't decode byte 0x{first:02x} in position {pos}: unexpected end of data")
            } else {
                format!("'utf-8' codec can't decode bytes in position {pos}-{end}: unexpected end of data")
            }
        }
        Some(_) => {
            let reason = if (0x80..=0xc1).contains(&first) || first >= 0xf5 {
                "invalid start byte"
            } else {
                "invalid continuation byte"
            };
            format!("'utf-8' codec can't decode byte 0x{first:02x} in position {pos}: {reason}")
        }
    }
}

#[derive(Debug)]
pub enum ReadError {
    /// (오류, 경로) — 표시는 파이썬 `OSError` 문구(`[Errno N] 설명: '경로'`).
    Io(std::io::Error, String),
    Decode(String),
}

impl ReadError {
    pub fn type_name(&self) -> &'static str {
        match self {
            ReadError::Io(e, _) => match e.kind() {
                std::io::ErrorKind::NotFound => "FileNotFoundError",
                std::io::ErrorKind::PermissionDenied => "PermissionError",
                _ => "OSError",
            },
            ReadError::Decode(_) => "UnicodeDecodeError",
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e, path) => {
                let text = e.to_string();
                let text = text.split(" (os error").next().unwrap_or(&text).to_string();
                match e.raw_os_error() {
                    Some(n) => write!(f, "[Errno {n}] {text}: {}", pm_pycompat::pyfmt::py_repr_str(path)),
                    None => f.write_str(&text),
                }
            }
            ReadError::Decode(m) => f.write_str(m),
        }
    }
}

/// 읽기 실패는 Python 이 잡지 않는 예외 — 예외 이름과 문구의 엔진 오류다.
impl From<ReadError> for pm_core::exit::EngineError {
    fn from(error: ReadError) -> Self {
        pm_core::exit::EngineError::new(error.type_name(), error.to_string())
    }
}

/// `read_text_shared(path, encoding="utf-8", newline="")` — 개행 번역 없이.
pub fn read_text_keep_newlines(path: &Path) -> Result<String, ReadError> {
    let bytes = std::fs::read(path).map_err(|e| ReadError::Io(e, path.to_string_lossy().into_owned()))?;
    match std::str::from_utf8(&bytes) {
        Ok(_) => Ok(String::from_utf8(bytes).expect("검증됨")),
        Err(e) => Err(ReadError::Decode(utf8_error_message(&bytes, &e))),
    }
}

/// `read_text_shared(path, encoding="utf-8")` — 범용 개행(`\r\n`·`\r` → `\n`).
pub fn read_text(path: &Path) -> Result<String, ReadError> {
    let text = read_text_keep_newlines(path)?;
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(bytes: &[u8]) -> String {
        let e = std::str::from_utf8(bytes).unwrap_err();
        utf8_error_message(bytes, &e)
    }

    // 기대 문구는 CPython 3.12 `bytes.decode("utf-8")` 실측값이다.
    #[test]
    fn decode_messages_match_python() {
        assert_eq!(msg(b"ab\xff"), "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte");
        assert_eq!(msg(b"a\xe2\x28\xa1"), "'utf-8' codec can't decode byte 0xe2 in position 1: invalid continuation byte");
        assert_eq!(msg(b"a\xe2\x82"), "'utf-8' codec can't decode bytes in position 1-2: unexpected end of data");
        assert_eq!(msg(b"a\xe2"), "'utf-8' codec can't decode byte 0xe2 in position 1: unexpected end of data");
    }
}

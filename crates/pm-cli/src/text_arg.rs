//! 명령의 글 자리 — 값을 그대로 쓰거나, `-` 면 표준 입력에서 읽는다. 셸이 따옴표나 `$` 를 풀어 글이 바뀌는 일을 피한다.

use pm_core::exit::{EngineError, PmError};
use std::io::Read;

const FROM_STDIN: &str = "-";

/// 글 자리의 값. 표준 입력은 UTF-8 이어야 하고 끝의 줄바꿈은 뗀다.
pub(crate) fn read_text_arg(value: &str) -> Result<String, PmError> {
    if value != FROM_STDIN {
        return Ok(value.to_string());
    }
    let mut bytes = Vec::new();
    std::io::stdin().lock().read_to_end(&mut bytes).map_err(|error| EngineError::new("OS 오류", format!("표준 입력을 읽지 못했다: {error}")))?;
    let text = String::from_utf8(bytes).map_err(|_| PmError::Reject("멈춤: 표준 입력의 글이 UTF-8 이 아니다. UTF-8 로 준다".into()))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

/// 고치는 명령의 옛 글과 새 글. 줄 끝은 `\n` 으로 맞춘다.
pub(crate) fn fix_texts(old: &str, new: &str) -> Result<(String, String), PmError> {
    let plain = |text: String| text.replace("\r\n", "\n");
    if old.is_empty() {
        return Err(PmError::Reject("멈춤: 옛 글이 비었다. 바꿀 글을 적힌 그대로 적는다\n바뀐 것 없음".into()));
    }
    Ok((plain(old.to_string()), plain(read_text_arg(new)?)))
}

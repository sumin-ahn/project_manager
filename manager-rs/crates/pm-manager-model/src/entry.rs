//! 영역별 마지막 값 한 칸 (`App.tsx` 의 `Entry`·`merged`).

use crate::api::{BridgeError, StatusDocument};
use crate::error_kind::ErrorKind;

/// 조회가 실패해도 `status` 는 지우지 않고 `error` 만 붙인다. `at` 은 밀리초 시각이다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub status: Option<StatusDocument>,
    pub error: Option<BridgeError>,
    pub at: Option<f64>,
}

/// 마지막 값 한 칸의 갱신. 실패를 화면에 말하는 자리는 사람이 누른 조회(`explicit`)뿐이고,
/// 배경 조회의 실패는 마지막 값을 그대로 둔다.
pub fn merged(previous: Option<&Entry>, response: Result<StatusDocument, BridgeError>, at: f64,
              explicit: bool) -> Entry {
    match response {
        Err(_) if !explicit => previous.cloned().unwrap_or_default(),
        Err(error) => Entry { status: previous.and_then(|last| last.status.clone()), error: Some(error), at: Some(at) },
        Ok(status) => Entry { status: Some(status), error: None, at: Some(at) },
    }
}

/// 고른 프로젝트에서 되풀이해 읽는 목록 하나의 마지막 값.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed<T> {
    pub document: Option<T>,
    pub error: Option<BridgeError>,
}

impl<T> Default for Listed<T> {
    fn default() -> Self {
        Listed { document: None, error: None }
    }
}

/// 실패하면 마지막 목록을 두고 까닭을 붙인다. `not-allowed` 는 그 프로젝트에 쓰기가 도는 중이라 마지막 값 그대로다(끝나면 다시 읽는다).
pub fn merged_list<T: Clone>(previous: &Listed<T>, reply: Result<T, BridgeError>) -> Listed<T> {
    match reply {
        Ok(document) => Listed { document: Some(document), error: None },
        Err(error) if error.kind == ErrorKind::NotAllowed.as_str() => previous.clone(),
        Err(error) => Listed { document: previous.document.clone(), error: Some(error) },
    }
}

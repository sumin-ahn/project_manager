//! 세션 정체성의 출처 (Python `domain/session_identity.py` 의 `IDENTITY_SOURCE_*`). 7단계가 `session_task` 를 더한다.

/// 핸드오프·완료 기록의 무인자 정체성이 어디서 왔는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentitySource {
    /// 현재 폴더가 대여 행의 슬롯 안.
    CwdLease,
    /// 활성 task 가 하나뿐.
    SingleActiveTask,
    Unresolved,
}

impl IdentitySource {
    /// 사람에게 보이는 출처 글(Python 상수 값).
    pub fn as_str(self) -> &'static str {
        match self {
            IdentitySource::CwdLease => "cwd→lease",
            IdentitySource::SingleActiveTask => "단일 활성 task",
            IdentitySource::Unresolved => "정체성 미해소",
        }
    }
}

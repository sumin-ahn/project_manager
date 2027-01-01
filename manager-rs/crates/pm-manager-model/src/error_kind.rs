//! 뒤쪽 오류 종류의 닫힌 목록과 화면이 읽는 엔진 문서 판. 종류 이름은 오류 JSON 의 `kind` 칸 글 그대로다.

/// 뒤쪽 오류 한 건의 종류. `Transport` 는 화면이 만들고 나머지는 뒤쪽이 만든다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// 응답 문서 판이 화면이 읽는 판보다 낮다(먼저 갱신).
    OldGeneration,
    /// 홈의 pm 이 0 이 아닌 종료 코드로 끝났다.
    Engine,
    /// 홈의 pm 이나 폴더 고르기 대화를 띄우지 못했다.
    Spawn,
    /// 시간 상한을 넘겨 끊었다.
    Timeout,
    /// 엔진 출력이 JSON 객체가 아니다.
    NotJson,
    /// 경로·등록부·local.conf 를 쓸 수 없다.
    InvalidPath,
    /// 요청을 부르지 않고 거절했다.
    NotAllowed,
    /// 화면에 없는 깃발을 실은 명령이다.
    ForbiddenFlag,
    /// 엔진이 반영 전에 값을 거부했다.
    InvalidValue,
    /// 서버에 닿지 못했거나 응답이 두 모양 어느 쪽도 아니다(화면이 만든다).
    Transport,
}

impl ErrorKind {
    pub const ALL: [ErrorKind; 10] = [
        ErrorKind::OldGeneration,
        ErrorKind::Engine,
        ErrorKind::Spawn,
        ErrorKind::Timeout,
        ErrorKind::NotJson,
        ErrorKind::InvalidPath,
        ErrorKind::NotAllowed,
        ErrorKind::ForbiddenFlag,
        ErrorKind::InvalidValue,
        ErrorKind::Transport,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorKind::OldGeneration => "old-generation",
            ErrorKind::Engine => "engine",
            ErrorKind::Spawn => "spawn",
            ErrorKind::Timeout => "timeout",
            ErrorKind::NotJson => "not-json",
            ErrorKind::InvalidPath => "invalid-path",
            ErrorKind::NotAllowed => "not-allowed",
            ErrorKind::ForbiddenFlag => "forbidden-flag",
            ErrorKind::InvalidValue => "invalid-value",
            ErrorKind::Transport => "transport",
        }
    }
}

/// 화면 모형이 읽는 현황 문서 판(`config status --json` 의 `schema`). 이보다 낮은 문서는 먼저 갱신이다.
pub const STATUS_SCHEMA: i64 = 2;
/// 화면 모형이 읽는 키 표 판(`local-conf --keys --json` 의 `schema`). 이보다 낮은 표는 먼저 갱신이다.
pub const CONF_KEYS_SCHEMA: i64 = 8;
/// 화면 모형이 읽는 세션 목록 판(`session list --json` 의 `schema`). 이보다 낮은 문서는 먼저 갱신이다.
pub const SESSION_LIST_SCHEMA: i64 = 1;
/// 화면 모형이 읽는 새 판 확인 문서 판(`update --check --json` 의 `schema`). 이보다 낮은 문서는 먼저 갱신이다.
pub const UPDATE_CHECK_SCHEMA: i64 = 1;
/// 화면 모형이 읽는 티켓 목록 판(`board list --json` 의 `schema`). 이보다 낮은 문서는 먼저 갱신이다.
pub const TICKET_LIST_SCHEMA: i64 = 1;
/// 화면 모형이 읽는 티켓 상세 판(`board show --json` 의 `schema`). 이보다 낮은 문서는 먼저 갱신이다.
pub const TICKET_SCHEMA: i64 = 1;

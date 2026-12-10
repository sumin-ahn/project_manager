//! 작업 브랜치 안내의 상수 (Python `domain/bootstrap_rules.py` 일부).

/// `_CARD_TOOL_INVOKE` — 안내 명령의 엔진 도구 호출 앞부분.
pub const CARD_TOOL_INVOKE: &str = "python3 .project_manager/tools";
/// `_FIX_BRANCH_PREFIX` — 브랜치 이름 후보의 접두.
pub const FIX_BRANCH_PREFIX: &str = "task/";
/// `_FIX_BRANCH_SUFFIX_LIMIT` — 접두 후보에 붙이는 번호의 상한.
pub const FIX_BRANCH_SUFFIX_LIMIT: u32 = 20;

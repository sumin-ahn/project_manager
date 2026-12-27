//! 하네스 자식 프로세스의 환경 허용 목록. 여기에 있는 이름만 넘긴다.

/// 자식 환경 허용 목록 — 기본 7키, Windows 13키, 이름 접두, 플랫폼 필수 키, 임시 폴더 키(우선 차례).
pub const ENV_ALLOWLIST_BASE: [&str; 7] = ["PATH", "HOME", "LANG", "TERM", "USER", "LOGNAME", "TMPDIR"];
pub const ENV_ALLOWLIST_WINDOWS: [&str; 13] = [
    "TEMP", "TMP", "SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA",
    "LOCALAPPDATA", "USERNAME",
];
pub const ENV_ALLOWLIST_PREFIXES: [&str; 1] = ["LC_"];
pub const REQUIRED_CHILD_ENV_KEYS_POSIX: [&str; 1] = ["PATH"];
pub const REQUIRED_CHILD_ENV_KEYS_WINDOWS: [&str; 3] = ["PATH", "SystemRoot", "ComSpec"];
pub const TEMP_ENV_KEYS_POSIX: [&str; 1] = ["TMPDIR"];
pub const TEMP_ENV_KEYS_WINDOWS: [&str; 2] = ["TEMP", "TMP"];
/// 하네스별 인증·설정 위치 키(부모에 있을 때만 넘긴다). agy 는 SSH 로 접속한 환경인지에 따라 로그인을 두는 자리가 다르다. 빼면
/// 사용자의 터미널에서 되는 로그인을 찾지 못한다.
pub const HARNESS_AUTH_ENV: [(&str, &[&str]); 4] = [
    ("codex", &["CODEX_HOME", "CODEX_SQLITE_HOME", "OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"]),
    ("claude", &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"]),
    ("opencode", &["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"]),
    (
        "agy",
        &[
            "GEMINI_API_KEY", "AGY_ADC_AUTH", "GOOGLE_GEMINI_BASE_URL", "GOOGLE_CLOUD_QUOTA_PROJECT", "GOOGLE_CLOUD_LOCATION",
            "SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY",
        ],
    ),
];

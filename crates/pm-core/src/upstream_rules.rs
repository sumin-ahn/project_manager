//! upstream 값의 URL·경로 분류와 형태 안전 검증 (Python `domain/upstream_rules.py`). 값 모양만 본다(네트워크·파일 IO 없음).
//!
//! Python `re` 의 `$` 는 끝 줄바꿈 앞에서도 맞으므로 정규식 끝은 `\n?\z` 로 쓴다(`freshness_lint` 와 같은 방식).

use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use regex::Regex;
use std::sync::OnceLock;

/// 허용 scheme(`_UPSTREAM_URL_SCHEMES`).
const URL_SCHEMES: [&str; 3] = ["https://", "ssh://", "file://"];
const FILE_SCHEME: &str = "file://";
const SCHEME_SEPARATOR: &str = "://";
const TRANSPORT_HELPER: &str = "::";
/// scp 꼴(`_SCP_LIKE_RE`).
const SCP_LIKE: &str = r"\A(?:[^/\\:]+@[^/\\:]+:.+|[A-Za-z][A-Za-z0-9_.\-]*:.+)\n?\z";
/// Windows 드라이브 경로(`_WINDOWS_DRIVE_RE`).
const WINDOWS_DRIVE: &str = r"\A[A-Za-z]:[\\/]";

/// upstream 값의 갈래.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamKind {
    Url,
    Path,
}

impl UpstreamKind {
    /// Python 분류 글(`url`·`path`).
    pub fn name(self) -> &'static str {
        match self {
            UpstreamKind::Url => "url",
            UpstreamKind::Path => "path",
        }
    }
}

fn scp_like() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(SCP_LIKE).expect("고정 정규식"))
}

fn windows_drive() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(WINDOWS_DRIVE).expect("고정 정규식"))
}

fn has_allowed_scheme(value: &str) -> bool {
    URL_SCHEMES.iter().any(|scheme| value.starts_with(scheme))
}

/// `classify_upstream(value)` — 허용 scheme → URL, Windows 드라이브 → 경로, scp 꼴 → URL, 그 밖 경로.
pub fn classify_upstream(value: &str) -> UpstreamKind {
    if has_allowed_scheme(value) {
        UpstreamKind::Url
    } else if windows_drive().is_match(value) {
        UpstreamKind::Path
    } else if scp_like().is_match(value) {
        UpstreamKind::Url
    } else {
        UpstreamKind::Path
    }
}

/// `validate_upstream_value(value)` — 형태 안전 검증. `Err` 는 Python 사유 글 그대로다.
pub fn validate_upstream_value(value: &str) -> Result<(), String> {
    if py_strip(value).is_empty() {
        return Err("upstream 값이 비어 있다.".to_string());
    }
    if value.starts_with('-') {
        return Err(format!("upstream 값이 '-' 로 시작한다(옵션 오인·argv 안전): {}", py_repr_str(value)));
    }
    if value.contains(SCHEME_SEPARATOR) && !has_allowed_scheme(value) {
        let scheme = value.split(SCHEME_SEPARATOR).next().unwrap_or_default();
        return Err(format!(
            "upstream URL scheme {} 비허용 — 허용: https/ssh/file (http·git:// 평문·ftp·ext::cmd 등 거부·SSRF/중간자/MITM 방지).",
            py_repr_str(scheme)
        ));
    }
    if classify_upstream(value) == UpstreamKind::Path || value.starts_with(FILE_SCHEME) {
        return Ok(());
    }
    if has_allowed_scheme(value) {
        validate_scheme_authority(value)
    } else {
        validate_scp(value)
    }
}

/// scheme URL 의 authority(`userinfo@host[:port]`) — 자격증명과 `-` 로 시작하는 host·userinfo 를 거절한다.
fn validate_scheme_authority(value: &str) -> Result<(), String> {
    let after_scheme = value.split_once(SCHEME_SEPARATOR).map_or(value, |(_, rest)| rest);
    let authority = after_scheme.split('/').next().unwrap_or_default();
    let (userinfo, host) = authority.split_once('@').unwrap_or(("", authority));
    if userinfo.contains(':') {
        return Err("upstream URL 에 자격증명(user:pass@)이 박혀 있다 — 거부 (누출 위험·credential helper/SSH 키를 쓰라).".to_string());
    }
    if host.starts_with('-') || userinfo.starts_with('-') {
        return Err(format!(
            "upstream URL 의 host/userinfo 가 '-' 로 시작한다 — 거부 (ssh 옵션 주입·-oProxyCommand 류 차단): {}",
            py_repr_str(value)
        ));
    }
    Ok(())
}

/// scp 꼴(`[user@]host:path`) — transport helper(`::`)를 거절하고, authority 는 첫 `:` 앞(lhs)에서만 본다.
fn validate_scp(value: &str) -> Result<(), String> {
    if value.contains(TRANSPORT_HELPER) {
        return Err(format!(
            "upstream 값에 git transport helper(`::`)가 있다 — 거부 (ext::cmd 등 임의명령 실행 회피): {}",
            py_repr_str(value)
        ));
    }
    // lhs 는 첫 `:` 앞이라 `:` 가 없다(Python 의 lhs 자격증명 갈래는 닿지 않아 옮기지 않는다, C4).
    let lhs = value.split(':').next().unwrap_or_default();
    let (userinfo, host) = lhs.split_once('@').unwrap_or(("", lhs));
    if host.starts_with('-') || userinfo.starts_with('-') {
        return Err(format!(
            "upstream URL 의 host/userinfo 가 '-' 로 시작한다 — 거부 (ssh 옵션 주입 차단): {}",
            py_repr_str(value)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 분류(Python `test_classify_upstream_url_vs_path`): 허용 scheme·scp 는 URL, 드라이브·상대·절대는 경로, 끝 줄바꿈은 `$` 처럼.
    #[test]
    fn classify_url_and_path() {
        for value in ["https://h/r.git", "ssh://git@h/r", "file:///tmp/r", "git@github.com:o/r.git", "host:path", "ext::sh", "h:x\n"] {
            assert_eq!(classify_upstream(value), UpstreamKind::Url, "{value:?}");
        }
        for value in ["C:\\repo", "c:/repo", "./a://b", "../up", "/abs/path", "", "h:x\n\n", "relative"] {
            assert_eq!(classify_upstream(value), UpstreamKind::Path, "{value:?}");
        }
    }

    /// 안전 계약(Python `test_validate_upstream_value_safety_contract`): 평문 scheme·자격증명·옵션 꼴·transport helper 를 거절하고
    /// 정상 scp 의 경로 쪽 `@`·`:` 는 받는다.
    #[test]
    fn validation_contract() {
        for value in ["https://h/r.git", "ssh://git@h/r", "file:///x", "git@h:o/r.git", "host:path@v1.git", "user:pass@host:path", "C:\\x", "h:x\n"] {
            assert_eq!(validate_upstream_value(value), Ok(()), "{value:?}");
        }
        let refused = |value: &str| validate_upstream_value(value).unwrap_err();
        assert_eq!(refused("  "), "upstream 값이 비어 있다.");
        assert!(refused("--upload-pack=x").starts_with("upstream 값이 '-' 로 시작한다"));
        assert!(refused("http://h/r").starts_with("upstream URL scheme 'http' 비허용"));
        assert!(refused("git://h/r").starts_with("upstream URL scheme 'git' 비허용"));
        assert!(refused("./a://b").starts_with("upstream URL scheme './a' 비허용"));
        assert!(refused("https://u:p@h/r").starts_with("upstream URL 에 자격증명"));
        assert!(refused("ssh://-oProxyCommand=x/r").contains("ssh 옵션 주입·-oProxyCommand"));
        assert!(refused("ssh://git@-oProxy/r").contains("host/userinfo"));
        assert!(refused("ext::sh -c x").contains("transport helper"));
        assert!(refused("-h:x").starts_with("upstream 값이 '-'"));
        assert!(refused("u@-h:x").contains("ssh 옵션 주입 차단"));
    }
}

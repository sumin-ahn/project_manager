//! 엔진 릴리즈 자산의 이름·주소·`SHA256SUMS` 읽기와 받는 곳 값 확인 (R6-07 설계 1·7.2·8장, K2·K3·K9·K10).
//!
//! 자산 이름에는 판이 없다(K3). 판을 고르면 `<받는 곳>/download/<판>/<자산>`, 최신이면 `<받는 곳>/latest/download/<자산>` 이다.
//! 실행 파일과 `SHA256SUMS` 밖에 정체 한 줄을 담은 `VERSION` 이 있다(`pm update --check` 가 받는다, T-1167).

/// 기본 받는 곳 — 공개 제품 저장소의 릴리즈 주소(K9). 시험은 이 주소로 받지 않는다(받는 곳은 언제나 `file://` 폴더).
pub const DEFAULT_RELEASE_BASE: &str = "https://github.com/sumin-ahn/project_manager/releases";
/// 자산 확인 파일 이름(sha256sum 꼴).
pub const SUMS_NAME: &str = "SHA256SUMS";
/// 그 릴리즈 실행 파일의 정체 한 줄(`pm vX.Y.Z (<커밋 40자>)`)을 담은 자산 — `SHA256SUMS` 에는 들지 않는다(T-1167).
pub const VERSION_NAME: &str = "VERSION";
/// 자산 이름 셋(Linux x86_64 musl, Windows x86_64, macOS arm64, K10).
pub const RELEASE_ASSETS: [&str; 3] = ["pm-x86_64-unknown-linux-musl", "pm-x86_64-pc-windows-msvc.exe", "pm-aarch64-apple-darwin"];
/// 받는 곳에 쓸 수 있는 글자(영문자·숫자 밖). cmd 본문이 따옴표 없이 써도 안전한 글자만 둔다.
const RELEASE_PUNCTUATION: &str = "._~/:@+=,-";
const RELEASE_SCHEMES: [&str; 2] = ["https://", "file://"];
/// sha256 16진수 길이.
const SHA256_HEX_LEN: usize = 64;

/// `std::env::consts::{OS, ARCH}` → 자산 이름. 지원 밖이면 None.
pub fn release_asset(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some(RELEASE_ASSETS[0]),
        ("windows", "x86_64") => Some(RELEASE_ASSETS[1]),
        ("macos", "aarch64") => Some(RELEASE_ASSETS[2]),
        _ => None,
    }
}

/// 자산 주소 — 판이 있으면 그 판, 없으면 최신.
pub fn asset_url(base: &str, version: Option<&str>, name: &str) -> String {
    match version {
        Some(version) => format!("{base}/download/{version}/{name}"),
        None => format!("{base}/latest/download/{name}"),
    }
}

/// 릴리즈 안내 주소 — 판이 있으면 `<받는 곳>/tag/<판>`, 없으면 `<받는 곳>/latest`.
pub fn release_notes_url(base: &str, version: Option<&str>) -> String {
    match version {
        Some(version) => format!("{base}/tag/{version}"),
        None => format!("{base}/latest"),
    }
}

/// 받는 곳 값 확인 — `https://`·`file://` 로 시작하고 글자는 영문자·숫자와 `._~/:@+=,-` 만. Ok 는 끝 `/` 를 뗀 값, Err 는 사유 글.
pub fn validate_release_base(value: &str) -> Result<String, String> {
    let refused = || format!("릴리즈 받는 곳은 https:// 나 file:// 주소이고 영문자·숫자와 {RELEASE_PUNCTUATION} 만 쓴다: '{value}'");
    let Some(scheme) = RELEASE_SCHEMES.iter().find(|scheme| value.starts_with(**scheme)) else {
        return Err(refused());
    };
    if !value.chars().all(|ch| ch.is_ascii_alphanumeric() || RELEASE_PUNCTUATION.contains(ch)) {
        return Err(refused());
    }
    let kept = value.trim_end_matches('/');
    if kept.len() <= scheme.len() {
        return Err(refused());
    }
    Ok(kept.to_string())
}

/// `SHA256SUMS` 읽기 오류.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SumsError {
    /// 꼴이 틀린 줄(몇째 줄, 1부터).
    Malformed(usize),
    /// 그 자산 줄이 없다.
    Absent(String),
    /// 그 자산 줄이 둘 이상이다.
    Repeated(String),
}

/// `SHA256SUMS`(`<64자 소문자 16진수>  <이름>` 또는 `<64자> *<이름>`, CRLF 받음) 에서 `asset` 의 sha256. 모든 줄이 꼴에 맞아야 한다.
pub fn sums_entry(text: &str, asset: &str) -> Result<String, SumsError> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut found: Vec<String> = Vec::new();
    for (index, raw) in body.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let (sum, rest) = line.split_at_checked(SHA256_HEX_LEN).ok_or(SumsError::Malformed(index + 1))?;
        let name = rest.strip_prefix("  ").or_else(|| rest.strip_prefix(" *")).ok_or(SumsError::Malformed(index + 1))?;
        let hex_ok = sum.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !hex_ok || name.is_empty() {
            return Err(SumsError::Malformed(index + 1));
        }
        if name == asset {
            found.push(sum.to_string());
        }
    }
    match found.len() {
        0 => Err(SumsError::Absent(asset.to_string())),
        1 => Ok(found.remove(0)),
        _ => Err(SumsError::Repeated(asset.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SUM_B: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// AT-002: 대상 셋과 지원 밖, 주소 꼴, SHA256SUMS(두 칸·`*`·CRLF·줄 없음·둘·꼴 틀림·대문자), 받는 곳 글자 집합.
    #[test]
    fn assets_urls_sums_and_release_base() {
        assert_eq!(release_asset("linux", "x86_64"), Some("pm-x86_64-unknown-linux-musl"));
        assert_eq!(release_asset("windows", "x86_64"), Some("pm-x86_64-pc-windows-msvc.exe"));
        assert_eq!(release_asset("macos", "aarch64"), Some("pm-aarch64-apple-darwin"));
        for (os, arch) in [("linux", "aarch64"), ("macos", "x86_64"), ("windows", "x86"), ("freebsd", "x86_64")] {
            assert_eq!(release_asset(os, arch), None, "{os} {arch}");
        }
        let base = "https://example.invalid/o/project_manager/releases";
        assert_eq!(asset_url(base, Some("v2.0.0"), SUMS_NAME), format!("{base}/download/v2.0.0/SHA256SUMS"));
        assert_eq!(asset_url(base, None, RELEASE_ASSETS[0]), format!("{base}/latest/download/pm-x86_64-unknown-linux-musl"));
        assert_eq!(asset_url(base, None, VERSION_NAME), format!("{base}/latest/download/VERSION"));
        assert_eq!(release_notes_url(base, Some("v2.0.0")), format!("{base}/tag/v2.0.0"));
        assert_eq!(release_notes_url(base, None), format!("{base}/latest"));
        assert!(DEFAULT_RELEASE_BASE.starts_with("https://") && validate_release_base(DEFAULT_RELEASE_BASE).as_deref() == Ok(DEFAULT_RELEASE_BASE));

        let asset = RELEASE_ASSETS[0];
        let sums = format!("{SUM_A}  {asset}\n{SUM_B} *{}\n", RELEASE_ASSETS[1]);
        assert_eq!(sums_entry(&sums, asset), Ok(SUM_A.to_string()));
        assert_eq!(sums_entry(&sums, RELEASE_ASSETS[1]), Ok(SUM_B.to_string()));
        assert_eq!(sums_entry(&sums.replace('\n', "\r\n"), asset), Ok(SUM_A.to_string()));
        assert_eq!(sums_entry(sums.trim_end(), RELEASE_ASSETS[1]), Ok(SUM_B.to_string()));
        assert_eq!(sums_entry(&sums, RELEASE_ASSETS[2]), Err(SumsError::Absent(RELEASE_ASSETS[2].into())));
        assert_eq!(sums_entry(&format!("{sums}{SUM_B}  {asset}\n"), asset), Err(SumsError::Repeated(asset.into())));
        assert_eq!(sums_entry(&format!("{}  {asset}\n", SUM_A.to_uppercase()), asset), Err(SumsError::Malformed(1)));
        assert_eq!(sums_entry(&format!("{sums}{}  x\n", &SUM_A[..63]), asset), Err(SumsError::Malformed(3)));
        assert_eq!(sums_entry(&format!("{SUM_A} {asset}\n"), asset), Err(SumsError::Malformed(1)));
        assert_eq!(sums_entry(&format!("{sums}\n{SUM_A}  y\n"), asset), Err(SumsError::Malformed(3)));
        assert_eq!(sums_entry("", asset), Err(SumsError::Malformed(1)));
        assert_eq!(sums_entry("\u{fffd}é", asset), Err(SumsError::Malformed(1)));

        assert_eq!(validate_release_base("https://example.invalid/r/"), Ok("https://example.invalid/r".into()));
        assert_eq!(validate_release_base("file:///tmp/rel"), Ok("file:///tmp/rel".into()));
        assert_eq!(validate_release_base("file:///C:/rel"), Ok("file:///C:/rel".into()));
        for bad in ["http://example.invalid/r", "ssh://h/r", "git@h:r", "https://h/a%20b", "https://h/a b", "https://h/a\"b", "https://h/a&b", "https://h/(x)", "https://h/^", "-https://h", "https://", "file://", ""] {
            let error = validate_release_base(bad).unwrap_err();
            assert_eq!(error, format!("릴리즈 받는 곳은 https:// 나 file:// 주소이고 영문자·숫자와 ._~/:@+=,- 만 쓴다: '{bad}'"), "{bad}");
        }
    }
}

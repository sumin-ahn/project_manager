//! 맞춘 판 기록(`.project_manager/engine.pin`)과 실행 파일 정체 줄(`pm --version`)의 꼴 (R6-07 설계 7장, T-1181).
//!
//! 기록은 줄 셋 `version=`·`commit=`·`release=` 이다: 이 프로젝트 파일을 마지막으로 맞춘 pm 의 판·커밋과 받는 곳. 엄격하게 읽는다:
//! 키 셋이 한 번씩, 모르는 키·두 번 나온 키·빈 줄은 거절, 줄 끝 CRLF 와 끝 줄바꿈 없음은 받는다. 넷 줄 옛 기록은 옮기지 않는다(모르는
//! 키 `shipped` 로 거절).

use std::fmt;

/// 홈 뿌리 기준 맞춘 판 기록 자리.
pub const ENGINE_PIN_RELPATH: &str = ".project_manager/engine.pin";

/// 실행 파일 자리의 이름(`pm`, Windows `pm.exe`).
pub fn binary_name(os: crate::platform::Os) -> &'static str {
    match os {
        crate::platform::Os::Windows => "pm.exe",
        crate::platform::Os::Other => "pm",
    }
}

/// 확인 전 실행 파일의 이름(`pm.new`, Windows `pm.new.exe`). 확인을 마친 파일만 `binary_name` 자리로 옮긴다.
pub fn staged_binary_name(os: crate::platform::Os) -> &'static str {
    match os {
        crate::platform::Os::Windows => "pm.new.exe",
        crate::platform::Os::Other => "pm.new",
    }
}

/// 데스크톱 앱 자리의 이름(`pm-desktop`, Windows `pm-desktop.exe`). 이 pm 의 폴더에 둔다.
pub fn desktop_binary_name(os: crate::platform::Os) -> &'static str {
    match os {
        crate::platform::Os::Windows => "pm-desktop.exe",
        crate::platform::Os::Other => "pm-desktop",
    }
}

/// 확인 전 데스크톱 앱의 이름(`pm-desktop.new`, Windows `pm-desktop.new.exe`). 받은 파일은 확인이 끝날 때까지 이 이름으로만 있다.
pub fn staged_desktop_binary_name(os: crate::platform::Os) -> &'static str {
    match os {
        crate::platform::Os::Windows => "pm-desktop.new.exe",
        crate::platform::Os::Other => "pm-desktop.new",
    }
}

/// 정체 줄의 머리 낱말(`pm <판> (<커밋>)`).
const IDENTITY_PROGRAM: &str = "pm";
/// 데스크톱 앱 정체 줄의 머리 낱말(`pm-desktop <판> (<커밋>)`).
pub const DESKTOP_PROGRAM: &str = "pm-desktop";
/// 커밋 값의 길이(SHA-1 16진수).
pub const COMMIT_HEX_LEN: usize = 40;
/// 안내 글에 쓰는 커밋 앞자리 수.
pub const SHORT_COMMIT_LEN: usize = 12;

const KEY_VERSION: &str = "version";
const KEY_COMMIT: &str = "commit";
const KEY_RELEASE: &str = "release";
/// 읽고 쓰는 차례.
const PIN_KEYS: [&str; 3] = [KEY_VERSION, KEY_COMMIT, KEY_RELEASE];

/// 실행 파일 정체 — 판(`vX.Y.Z`)과 빌드 커밋(40자).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineIdentity {
    pub version: String,
    pub commit: String,
}

impl EngineIdentity {
    /// `pm --version` 의 한 줄(`pm v2.0.0 (<40자>)`).
    pub fn version_line(&self) -> String {
        self.line_of(IDENTITY_PROGRAM)
    }

    /// `pm-desktop --version` 의 한 줄(`pm-desktop v2.0.0 (<40자>)`).
    pub fn desktop_line(&self) -> String {
        self.line_of(DESKTOP_PROGRAM)
    }

    fn line_of(&self, program: &str) -> String {
        format!("{program} {} ({})", self.version, self.commit)
    }

    /// 안내 글용 짧은 꼴(`v2.0.0 (<12자>)`).
    pub fn short(&self) -> String {
        format!("{} ({})", self.version, short_commit(&self.commit))
    }
}

/// 커밋 앞 12자(짧으면 그대로).
pub fn short_commit(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT_LEN).unwrap_or(commit)
}

/// 40자 소문자 16진수인가.
pub fn is_commit_hex(value: &str) -> bool {
    value.len() == COMMIT_HEX_LEN && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `vX.Y.Z`(셋 모두 10진수) → 비교 열쇠. 그 밖의 꼴(`2.0.0`, `v2.0`, `v2.0.0-rc1`)은 None.
pub fn version_key(version: &str) -> Option<(u64, u64, u64)> {
    let rest = version.strip_prefix('v')?;
    let mut parts = rest.split('.');
    let mut number = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let key = (number()?, number()?, number()?);
    match parts.next() {
        None => Some(key),
        Some(_) => None,
    }
}

/// `pm --version` 의 표준 출력 → 정체. 끝 줄바꿈 하나(`\n` 또는 `\r\n`)만 허용하고 그 밖은 None.
pub fn parse_identity_line(stdout: &str) -> Option<EngineIdentity> {
    parse_line_of(IDENTITY_PROGRAM, stdout)
}

/// `pm-desktop --version` 의 표준 출력 → 정체(꼴은 `parse_identity_line` 과 같고 머리 낱말만 다르다).
pub fn parse_desktop_line(stdout: &str) -> Option<EngineIdentity> {
    parse_line_of(DESKTOP_PROGRAM, stdout)
}

fn parse_line_of(program: &str, stdout: &str) -> Option<EngineIdentity> {
    let line = stdout.strip_suffix('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).unwrap_or(stdout);
    let rest = line.strip_prefix(program)?.strip_prefix(' ')?;
    let (version, tail) = rest.split_once(' ')?;
    let commit = tail.strip_prefix('(')?.strip_suffix(')')?;
    if version_key(version).is_none() || !is_commit_hex(commit) {
        return None;
    }
    Some(EngineIdentity { version: version.to_string(), commit: commit.to_string() })
}

/// 받는 곳의 최신 정체와 이 실행 파일 정체를 견준 갈래(`pm update --check`, `pm update` 의 낮은 최신 멈춤, T-1167).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseState {
    /// 정체(판과 커밋)가 같다.
    Same,
    /// 다르고 최신 판이 낮지 않다(같은 판 다른 커밋 포함) — `pm update` 가 바꾸는 경우.
    Newer,
    /// 최신 판이 지금 판보다 낮다 — `pm update` 가 멈추는 경우.
    Older,
}

/// `current`(이 실행 파일)와 `latest`(받는 곳의 최신)의 갈래. 판은 수로 견준다(`version_key`).
pub fn release_state(current: &EngineIdentity, latest: &EngineIdentity) -> ReleaseState {
    if latest == current {
        ReleaseState::Same
    } else if version_key(&latest.version) < version_key(&current.version) {
        ReleaseState::Older
    } else {
        ReleaseState::Newer
    }
}

/// 맞춘 판 기록 줄 셋.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnginePin {
    pub version: String,
    pub commit: String,
    /// 받는 곳(빈 글이면 개발 판).
    pub release: String,
}

impl EnginePin {
    pub fn identity(&self) -> EngineIdentity {
        EngineIdentity { version: self.version.clone(), commit: self.commit.clone() }
    }
}

/// 판 고정 꼴 오류. `Display` 는 `[중단] 판 고정 파일 꼴이 틀렸다: <경로> (<사유>)` 의 사유 글이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinError {
    UnknownKey(String),
    Duplicate(&'static str),
    Missing(&'static str),
    BadValue { key: &'static str, value: String },
    /// 빈 줄(몇째 줄, 1부터).
    BlankLine(usize),
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PinError::UnknownKey(key) => write!(f, "모르는 키 '{key}'"),
            PinError::Duplicate(key) => write!(f, "{key} 가 두 번 있다"),
            PinError::Missing(key) => write!(f, "{key} 줄이 없다"),
            PinError::BadValue { key, value } => write!(f, "{key} 값 '{value}' 이 맞지 않는다"),
            PinError::BlankLine(number) => write!(f, "{number}째 줄이 비었다"),
        }
    }
}

/// 받는 곳 값이 꼴에 맞는가(빈 글 = 개발 판 고정, 아니면 `release_rules::validate_release_base` 를 지나고 끝 `/` 가 없는 값).
fn release_value_ok(value: &str) -> bool {
    value.is_empty() || crate::release_rules::validate_release_base(value).is_ok_and(|kept| kept == value)
}

fn value_ok(key: &str, value: &str) -> bool {
    match key {
        KEY_VERSION => version_key(value).is_some(),
        KEY_COMMIT => is_commit_hex(value),
        _ => release_value_ok(value),
    }
}

/// 판 고정 글 → 값. 줄마다 첫 `=` 로 나눈다(`=` 가 없는 줄은 그 줄 전체가 모르는 키).
pub fn parse_pin(text: &str) -> Result<EnginePin, PinError> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut values: [Option<String>; 3] = Default::default();
    for (index, raw) in body.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.is_empty() {
            return Err(PinError::BlankLine(index + 1));
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let Some(slot) = PIN_KEYS.iter().position(|known| *known == key) else {
            return Err(PinError::UnknownKey(key.to_string()));
        };
        if values[slot].is_some() {
            return Err(PinError::Duplicate(PIN_KEYS[slot]));
        }
        values[slot] = Some(value.to_string());
    }
    let mut taken = Vec::with_capacity(PIN_KEYS.len());
    for (key, value) in PIN_KEYS.iter().zip(values) {
        let value = value.ok_or(PinError::Missing(key))?;
        taken.push(value);
    }
    for (key, value) in PIN_KEYS.iter().zip(&taken) {
        if !value_ok(key, value) {
            return Err(PinError::BadValue { key, value: value.clone() });
        }
    }
    let [version, commit, release]: [String; 3] = taken.try_into().expect("키 셋");
    Ok(EnginePin { version, commit, release })
}

/// 값 → 판 고정 글(정한 차례, LF, 끝 줄바꿈 하나).
pub fn render_pin(pin: &EnginePin) -> String {
    let values = [&pin.version, &pin.commit, &pin.release];
    PIN_KEYS.iter().zip(values).map(|(key, value)| format!("{key}={value}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";

    fn pin_text(release: &str) -> String {
        format!("version=v2.0.0\ncommit={COMMIT}\nrelease={release}\n")
    }

    /// AT-002: 읽기·쓰기 왕복(줄 셋), CRLF·끝 줄바꿈 없음 받음, 줄 차례 무관, 모르는 키·두 번·빠짐·빈 줄·판·커밋 꼴 거절, 넷 줄 옛 기록
    /// 거절, 정체 줄 읽기, 판 비교.
    #[test]
    fn pin_format_identity_and_version_order() {
        let text = pin_text("https://example.invalid/o/project_manager/releases");
        let pin = parse_pin(&text).unwrap();
        assert_eq!(pin, EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: "https://example.invalid/o/project_manager/releases".into() });
        assert_eq!(render_pin(&pin), text);
        assert_eq!(pin.identity().version_line(), format!("pm v2.0.0 ({COMMIT})"));
        assert_eq!(pin.identity().short(), "v2.0.0 (0123456789ab)");
        // 개발 판(빈 받는 곳), file 받는 곳.
        assert_eq!(parse_pin(&pin_text("")).unwrap().release, "");
        assert!(parse_pin(&pin_text("file:///tmp/rel")).is_ok());
        // CRLF·끝 줄바꿈 없음.
        assert_eq!(parse_pin(&text.replace('\n', "\r\n")).unwrap(), pin);
        assert_eq!(parse_pin(text.trim_end_matches('\n')).unwrap(), pin);
        // 차례가 달라도 받는다(쓰기는 정한 차례).
        let shuffled = format!("release=\ncommit={COMMIT}\nversion=v1.2.3\n");
        assert_eq!(render_pin(&parse_pin(&shuffled).unwrap()), format!("version=v1.2.3\ncommit={COMMIT}\nrelease=\n"));

        let refused = |text: &str| parse_pin(text).unwrap_err();
        assert_eq!(refused(&format!("{}extra=1\n", pin_text(""))), PinError::UnknownKey("extra".into()));
        // 넷 줄 옛 기록(`shipped=`)은 옮기지 않고 깨짐이다.
        assert_eq!(refused(&format!("{}shipped={COMMIT}\n", pin_text(""))), PinError::UnknownKey("shipped".into()));
        assert_eq!(refused(&format!("{}commit={COMMIT}\n", pin_text(""))), PinError::Duplicate("commit"));
        assert_eq!(refused(&format!("version=v2.0.0\ncommit={COMMIT}\n")), PinError::Missing("release"));
        assert_eq!(refused(&format!("version=v2.0.0\n\ncommit={COMMIT}\nrelease=\n")), PinError::BlankLine(2));
        assert_eq!(refused("nokey\n"), PinError::UnknownKey("nokey".into()));
        for bad in ["2.0.0", "v2.0", "v2.0.0-rc1", "v2..0", "v2.0.0.1", ""] {
            let text = pin_text("").replace("v2.0.0", bad);
            assert_eq!(refused(&text), PinError::BadValue { key: "version", value: bad.into() }, "{bad}");
        }
        for bad in [&COMMIT[..39], &format!("{COMMIT}0"), &COMMIT.to_uppercase()] {
            let text = pin_text("").replace(COMMIT, bad);
            assert_eq!(refused(&text), PinError::BadValue { key: "commit", value: bad.to_string() }, "{bad}");
        }
        for bad in ["http://example.invalid/r", "https://example.invalid/r/", "https://example.invalid/a b", "ssh://h/r"] {
            assert_eq!(refused(&pin_text(bad)), PinError::BadValue { key: "release", value: bad.into() }, "{bad}");
        }
        assert_eq!(PinError::UnknownKey("x".into()).to_string(), "모르는 키 'x'");
        assert_eq!(PinError::Duplicate("commit").to_string(), "commit 가 두 번 있다");
        assert_eq!(PinError::Missing("release").to_string(), "release 줄이 없다");
        assert_eq!(PinError::BadValue { key: "version", value: "2".into() }.to_string(), "version 값 '2' 이 맞지 않는다");

        // 정체 줄: 끝 줄바꿈 하나만.
        let line = format!("pm v2.0.0 ({COMMIT})");
        let identity = EngineIdentity { version: "v2.0.0".into(), commit: COMMIT.into() };
        assert_eq!(parse_identity_line(&line), Some(identity.clone()));
        assert_eq!(parse_identity_line(&format!("{line}\n")), Some(identity.clone()));
        assert_eq!(parse_identity_line(&format!("{line}\r\n")), Some(identity));
        for bad in [format!("{line}\n\n"), format!(" {line}"), format!("pm v2.0 ({COMMIT})"), format!("pm v2.0.0 {COMMIT}"), format!("pmx v2.0.0 ({COMMIT})"), String::new()] {
            assert_eq!(parse_identity_line(&bad), None, "{bad:?}");
        }

        // 판 비교는 수로.
        assert!(version_key("v2.10.0") > version_key("v2.9.9"));
        assert_eq!(version_key("v0.0.0"), Some((0, 0, 0)));
        assert_eq!(version_key("v1.2.3.4"), None);
    }

    /// AT-002: 데스크톱 앱 정체 줄 왕복과 CRLF, pm 줄과 데스크톱 줄은 서로의 해석에 받아지지 않음, 데스크톱 이름 넷.
    #[test]
    fn desktop_identity_line_and_names() {
        let identity = EngineIdentity { version: "v2.0.0".into(), commit: COMMIT.into() };
        let line = identity.desktop_line();
        assert_eq!(line, format!("pm-desktop v2.0.0 ({COMMIT})"));
        assert_eq!(parse_desktop_line(&line), Some(identity.clone()));
        assert_eq!(parse_desktop_line(&format!("{line}\r\n")), Some(identity.clone()));
        assert_eq!(parse_desktop_line(&format!("{line}\n")), Some(identity.clone()));
        assert_eq!(parse_desktop_line(&format!("{line}\n\n")), None);
        assert_eq!(parse_desktop_line(&identity.version_line()), None, "pm 정체 줄은 데스크톱 앱 정체가 아니다");
        assert_eq!(parse_identity_line(&line), None, "데스크톱 앱 정체 줄은 pm 정체가 아니다");
        assert_eq!(parse_desktop_line(&format!("pm-desktop v2.0 ({COMMIT})")), None);
        assert_eq!(parse_desktop_line(&format!("pm-manager v2.0.0 ({COMMIT})")), None);
        use crate::platform::Os;
        assert_eq!(desktop_binary_name(Os::Other), "pm-desktop");
        assert_eq!(desktop_binary_name(Os::Windows), "pm-desktop.exe");
        assert_eq!(staged_desktop_binary_name(Os::Other), "pm-desktop.new");
        assert_eq!(staged_desktop_binary_name(Os::Windows), "pm-desktop.new.exe");
    }

    /// AT-002: 갈래 — 같음, 높은 판, 같은 판 다른 커밋, 낮은 판, 판 차례는 글자가 아니라 수. 기록 상태는 `release_state(기록, 이 pm)` 를
    /// 그대로 쓴다: Same → 같음, Newer → 옛 판(판이 같고 커밋만 달라도), Older → 새 판.
    #[test]
    fn release_state_compares_identity_and_version_numbers() {
        let at = |version: &str, commit: &str| EngineIdentity { version: version.into(), commit: commit.into() };
        let current = at("v2.0.0", COMMIT);
        assert_eq!(release_state(&current, &at("v2.0.0", COMMIT)), ReleaseState::Same);
        assert_eq!(release_state(&current, &at("v2.0.1", OTHER)), ReleaseState::Newer);
        assert_eq!(release_state(&current, &at("v2.0.0", OTHER)), ReleaseState::Newer);
        assert_eq!(release_state(&current, &at("v1.9.9", OTHER)), ReleaseState::Older);
        assert_eq!(release_state(&at("v1.9.0", COMMIT), &at("v1.10.0", OTHER)), ReleaseState::Newer);
        assert_eq!(release_state(&at("v1.10.0", COMMIT), &at("v1.9.0", OTHER)), ReleaseState::Older);
        // 기록(앞)이 이 pm(뒤)과 판이 같고 커밋만 다르면 옛 판이다.
        let recorded = at("v2.0.0", OTHER);
        assert_eq!(release_state(&recorded, &current), ReleaseState::Newer);
    }
}

//! upstream(네트워크 쪽) git 실행기의 격리 환경 (Python `infra/upstream_git.py` 의 `_real_upstream_git_runner`).
//!
//! 사용자 전역·시스템 git 설정(`insteadOf` 바꿔 쓰기, 자격증명 도우미)이 upstream 호출에 끼지 않게 하고, 허용 프로토콜을
//! https·ssh·file 로 묶는다. 사용자 결정 U1 권고안 A 가정에서 캐시 clone 이 없어 Windows `core.longpaths` 는 넣지 않는다. 옮기지
//! 않는 것: `derive_origin_url`(R6-07 이 받는 곳을 판 고정에서 읽는다, PM 판단), URL 캐시·rev 읽기·`release_origin`(U1-A).

use crate::env::Env;
use crate::git::RealGit;
use pm_core::exit::EngineError;
use std::ffi::{OsStr, OsString};
use std::time::Duration;

/// upstream git 호출의 시간 제한(`UPSTREAM_GIT_TIMEOUT_SECONDS`).
pub const UPSTREAM_GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// `GIT_CONFIG_COUNT` 로 덧붙이는 설정(`_UPSTREAM_GIT_CONFIG_KV`).
pub const UPSTREAM_GIT_CONFIG: [(&str, &str); 6] = [
    ("credential.helper", ""),
    ("protocol.allow", "never"),
    ("protocol.https.allow", "always"),
    ("protocol.ssh.allow", "always"),
    ("protocol.file.allow", "always"),
    ("http.followRedirects", "false"),
];
/// 전역·시스템 설정을 끄는 null 장치(Python `os.devnull`).
#[cfg(windows)]
const NULL_DEVICE: &str = "nul";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";
/// 허용 프로토콜 목록을 우회하는 물려받은 변수(지운다).
const BYPASS_VARIABLES: [&str; 2] = ["GIT_ALLOW_PROTOCOL", "GIT_PROTOCOL_FROM_USER"];

fn same_name(name: &OsStr, wanted: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(wanted)
    } else {
        name == wanted
    }
}

/// 격리 환경으로 띄우는 upstream git. 실행기는 `runner()` 가 이 환경으로 만든다.
pub struct UpstreamGit {
    env: Env,
}

impl UpstreamGit {
    /// 물려받은 환경에서 우회 변수를 지우고, 대화형 묻기를 끄고, 전역·시스템 설정을 null 장치로, 설정 여섯 쌍을 덧붙인다(같은
    /// 이름의 물려받은 값은 이것으로 바뀐다).
    pub fn new(inherited: &Env) -> UpstreamGit {
        let mut added: Vec<(String, String)> = vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_CONFIG_GLOBAL".into(), NULL_DEVICE.into()),
            ("GIT_CONFIG_SYSTEM".into(), NULL_DEVICE.into()),
        ];
        for (index, (key, value)) in UPSTREAM_GIT_CONFIG.iter().enumerate() {
            added.push((format!("GIT_CONFIG_KEY_{index}"), key.to_string()));
            added.push((format!("GIT_CONFIG_VALUE_{index}"), value.to_string()));
        }
        added.push(("GIT_CONFIG_COUNT".into(), UPSTREAM_GIT_CONFIG.len().to_string()));
        let replaced = |name: &OsStr| {
            BYPASS_VARIABLES.iter().any(|wanted| same_name(name, wanted)) || added.iter().any(|(wanted, _)| same_name(name, wanted))
        };
        let mut pairs: Vec<(OsString, OsString)> =
            inherited.iter().filter(|(name, _)| !replaced(name)).map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect();
        pairs.extend(added.into_iter().map(|(name, value)| (OsString::from(name), OsString::from(value))));
        UpstreamGit { env: Env::from_pairs(pairs) }
    }

    /// 자식 git 이 받는 환경 표.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// 이 환경의 git 실행기(`git -C <cwd> …`, git 위치는 이 환경의 PATH 로 찾는다).
    pub fn runner(&self) -> Result<RealGit<'_>, EngineError> {
        RealGit::new(&self.env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 물려받은 우회 변수가 남지 않고 허용 목록·자격증명 도우미 끄기가 들어간다(Python
    /// `test_upstream_git_runner_isolates_global_config`). 같은 이름의 물려받은 설정 값은 바뀌고 그 밖의 변수는 남는다.
    #[test]
    fn isolated_environment_for_upstream_git() {
        let inherited = Env::from_pairs([
            ("GIT_ALLOW_PROTOCOL", "ext"),
            ("GIT_PROTOCOL_FROM_USER", "1"),
            ("GIT_CONFIG_KEY_0", "url.evil.insteadOf"),
            ("GIT_CONFIG_COUNT", "9"),
            ("GIT_CONFIG_KEY_7", "kept.key"),
            ("PATH", "/usr/bin"),
        ]);
        let upstream = UpstreamGit::new(&inherited);
        let env = upstream.env();
        assert_eq!(env.get_os("GIT_ALLOW_PROTOCOL"), None);
        assert_eq!(env.get_os("GIT_PROTOCOL_FROM_USER"), None);
        assert_eq!(env.get("GIT_TERMINAL_PROMPT").unwrap(), Some("0"));
        assert_eq!(env.get("GIT_CONFIG_GLOBAL").unwrap(), Some(NULL_DEVICE));
        assert_eq!(env.get("GIT_CONFIG_SYSTEM").unwrap(), Some(NULL_DEVICE));
        assert_eq!(env.get("GIT_CONFIG_COUNT").unwrap(), Some("6"));
        let pairs: Vec<(String, String)> = (0..6)
            .map(|index| {
                let key = env.get(&format!("GIT_CONFIG_KEY_{index}")).unwrap().unwrap().to_string();
                let value = env.get(&format!("GIT_CONFIG_VALUE_{index}")).unwrap().unwrap().to_string();
                (key, value)
            })
            .collect();
        assert!(pairs.contains(&("credential.helper".into(), String::new())));
        assert!(pairs.contains(&("protocol.allow".into(), "never".into())));
        assert_eq!(env.get("GIT_CONFIG_KEY_7").unwrap(), Some("kept.key"));
        assert_eq!(env.get("PATH").unwrap(), Some("/usr/bin"));
        assert_eq!(env.iter().filter(|(name, _)| *name == "GIT_CONFIG_KEY_0").count(), 1);
    }
}

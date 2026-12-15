//! 릴리즈 자산 받기(시스템 `curl` 을 띄운다, U2-A)와 받은 실행 파일의 정체 읽기 (R6-07 설계 8.5절).
//!
//! curl 인자는 진입 스크립트와 같다: `-q`(맨 앞, `~/.curlrc` 를 읽지 않는다), `--proto =https,file --proto-redir =https`(받는 곳 꼴 밖
//! 프로토콜과 https 밖 넘겨주기를 연결 전에 거절). 주소와 출력 경로는 `-` 로 시작하지 않는다(받는 곳은 `https://`·`file://` 로 시작하고
//! 출력은 절대 경로). 바깥 상한 600초, Ctrl+C 깃발이 서면 트리째 끊는다.

use crate::env::Env;
use crate::paths::display;
use crate::process::{child_env_of, child_path, run_captured, CaptureError, ExecSearch, InterruptGuard, SpawnSpec, SystemClock, KILL_GRACE};
use pm_core::engine_pin::{parse_identity_line, EngineIdentity};
use pm_core::exit::EngineError;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// 받기 하나의 바깥 상한.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// 받은 실행 파일 `--version` 의 상한.
pub const IDENTITY_TIMEOUT: Duration = Duration::from_secs(15);
/// 띄울 이름.
const CURL: &str = "curl";
/// `download_bytes` 의 임시 폴더 이름 앞과 받은 파일 이름.
const TEMP_PREFIX: &str = "pm-fetch-";
const TEMP_FILE: &str = "fetched";
/// 셸 관례 — 이 값을 넘는 종료 코드는 신호로 끝난 것으로 본다(Ctrl+C).
const SIGNAL_EXIT_FLOOR: i32 = 128;

/// curl 인자(띄울 이름 포함).
pub fn curl_argv(url: &str, out: &Path) -> Vec<String> {
    [
        CURL, "-q", "--fail", "--location", "--silent", "--show-error", "--proto", "=https,file", "--proto-redir", "=https", "--connect-timeout",
        "30", "--speed-limit", "1024", "--speed-time", "60", "--output",
    ]
    .iter()
    .map(|part| part.to_string())
    .chain([display(out), url.to_string()])
    .collect()
}

/// 받기 실패.
#[derive(Debug, PartialEq, Eq)]
pub enum FetchError {
    /// PATH 에 curl 이 없다.
    NoCurl,
    /// curl 이 0 이 아닌 코드로 끝났다(표준 오류 첫 줄).
    Failed { code: i32, stderr: String },
    /// 상한을 넘겨 끊었다.
    TimedOut,
    /// Ctrl+C(깃발 또는 신호로 끝난 curl).
    Interrupted,
    /// 띄우기·정리 실패(엔진 오류 글).
    Launch(String),
    /// 주소나 출력 경로가 옵션으로 읽힐 수 있다.
    OptionLike(String),
}

/// `url` 을 `out` 에 받는다. curl 은 이 프로세스 환경의 PATH 에서 찾는다.
pub fn download(env: &Env, cwd: &Path, url: &str, out: &Path, interrupt: Option<&InterruptGuard>) -> Result<(), FetchError> {
    let out_text = display(out);
    for value in [url, out_text.as_str()] {
        if value.starts_with('-') {
            return Err(FetchError::OptionLike(value.to_string()));
        }
    }
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT").map_err(|error| FetchError::Launch(error.lines().join(" ")))?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let spec = SpawnSpec { argv: curl_argv(url, out), cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    match run_captured(&spec, &search, DOWNLOAD_TIMEOUT, Arc::new(SystemClock), interrupt) {
        Ok(captured) if captured.returncode == 0 => Ok(()),
        Ok(captured) if captured.returncode > SIGNAL_EXIT_FLOOR || captured.returncode < 0 => Err(FetchError::Interrupted),
        Ok(captured) => {
            let stderr = String::from_utf8_lossy(&captured.stderr).lines().next().unwrap_or_default().to_string();
            Err(FetchError::Failed { code: captured.returncode, stderr })
        }
        Err(CaptureError::Launch(crate::process::LaunchError::NotFound { .. })) => Err(FetchError::NoCurl),
        Err(CaptureError::Interrupted) => Err(FetchError::Interrupted),
        Err(CaptureError::TimedOut) => Err(FetchError::TimedOut),
        Err(CaptureError::Launch(error)) => Err(FetchError::Launch(error.to_string())),
        Err(CaptureError::Cleanup(text) | CaptureError::Io(text)) => Err(FetchError::Launch(text)),
    }
}

/// 받기 전용 임시 폴더(OS 임시 폴더 아래) — 버려질 때 지운다.
struct TempFolder(std::path::PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = crate::fs::force_rmtree(&self.0);
    }
}

/// OS 임시 폴더에 `url` 을 받아 그 바이트를 돌려준다(홈에 아무것도 쓰지 않는다. `pm config upstream set <URL>` 의 확인). 바깥 결과는 임시
/// 폴더 만들기·읽기의 엔진 오류, 안쪽은 받기 실패다.
pub fn download_bytes(env: &Env, cwd: &Path, url: &str, interrupt: Option<&InterruptGuard>) -> Result<Result<Vec<u8>, FetchError>, EngineError> {
    let folder = std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-{}", std::process::id(), crate::random::uuid4_hex()?));
    std::fs::create_dir(&folder).map_err(|error| EngineError::from(crate::fs::FsError::io(error, &folder)))?;
    let folder = TempFolder(folder);
    let target = folder.0.join(TEMP_FILE);
    if let Err(error) = download(env, cwd, url, &target, interrupt) {
        return Ok(Err(error));
    }
    std::fs::read(&target).map(Ok).map_err(|error| EngineError::from(crate::fs::FsError::io(error, &target)))
}

/// 받은 실행 파일의 정체 읽기 실패.
#[derive(Debug, PartialEq, Eq)]
pub enum ProbeError {
    Interrupted,
    /// 읽지 못한 까닭(띄우기 실패, 0 아닌 종료, 정체 줄 꼴 아님, 상한).
    Unreadable(String),
}

/// `exe --version` 의 정체 줄. 띄우는 환경은 이 프로세스 환경이다.
pub fn probe_identity(exe: &Path, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<EngineIdentity, ProbeError> {
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT").map_err(|error| ProbeError::Unreadable(error.lines().join(" ")))?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let spec = SpawnSpec { argv: vec![display(exe), "--version".into()], cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    let captured = match run_captured(&spec, &search, IDENTITY_TIMEOUT, Arc::new(SystemClock), interrupt) {
        Ok(captured) => captured,
        Err(CaptureError::Interrupted) => return Err(ProbeError::Interrupted),
        Err(CaptureError::TimedOut) => return Err(ProbeError::Unreadable(format!("{}초 안에 끝나지 않았다", IDENTITY_TIMEOUT.as_secs()))),
        Err(CaptureError::Launch(error)) => return Err(ProbeError::Unreadable(error.to_string())),
        Err(CaptureError::Cleanup(text) | CaptureError::Io(text)) => return Err(ProbeError::Unreadable(text)),
    };
    let stdout = String::from_utf8_lossy(&captured.stdout);
    if captured.returncode != 0 {
        return Err(ProbeError::Unreadable(format!("종료 코드 {}", captured.returncode)));
    }
    parse_identity_line(&stdout).ok_or_else(|| ProbeError::Unreadable(format!("정체 줄이 아니다: {:?}", stdout.trim_end())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// curl 인자는 `-q` 가 맨 앞이고 프로토콜 제한 둘을 담는다. 주소·출력 경로는 끝 두 칸이고, `-` 로 시작하면 띄우기 전에 거절한다.
    #[test]
    fn curl_arguments_and_option_like_values() {
        let out = Path::new("/h/.project_manager/bin/pm.new");
        let argv = curl_argv("https://example.invalid/r/download/v2.0.0/SHA256SUMS", out);
        assert_eq!(argv[..2], ["curl", "-q"]);
        let joined = argv.join(" ");
        assert!(joined.contains("--proto =https,file --proto-redir =https"), "{joined}");
        assert!(joined.contains("--fail --location --silent --show-error"), "{joined}");
        assert_eq!(argv[argv.len() - 3..], ["--output", "/h/.project_manager/bin/pm.new", "https://example.invalid/r/download/v2.0.0/SHA256SUMS"]);
        let env = Env::from_pairs([("PATH", "")]);
        assert_eq!(download(&env, Path::new("/"), "-K/etc/passwd", out, None), Err(FetchError::OptionLike("-K/etc/passwd".into())));
        assert_eq!(download(&env, Path::new("/"), "https://x", Path::new("-o"), None), Err(FetchError::OptionLike("-o".into())));
        // PATH 가 비면 curl 을 찾지 않는다.
        assert_eq!(download(&env, Path::new("/"), "file:///nowhere", out, None), Err(FetchError::NoCurl));
    }
}

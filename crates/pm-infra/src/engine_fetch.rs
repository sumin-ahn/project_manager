//! 릴리즈 자산 받기(시스템 `curl` 을 띄운다, U2-A)와 받은 실행 파일의 정체 읽기 (R6-07 설계 8.5절).
//!
//! curl 인자: `-q`(맨 앞, `~/.curlrc` 를 읽지 않는다), `--proto =https,file --proto-redir =https`(받는 곳 꼴 밖
//! 프로토콜과 https 밖 넘겨주기를 연결 전에 거절). 주소와 출력 경로는 `-` 로 시작하지 않는다(받는 곳은 `https://`·`file://` 로 시작하고
//! 출력은 절대 경로). 바깥 상한은 실행 파일 받기 600초, `download_bytes`·`download_capped` 는 부르는 쪽이 정한다(`pm update --check`
//! 30초). 크기 상한(`--max-filesize`)은 `download_capped` 에만 건다. Ctrl+C 깃발이 서면 트리째 끊는다.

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

/// curl 인자(띄울 이름 포함). `max_filesize` 가 있으면 `--output` 앞에 `--max-filesize <바이트>` 를 둔다.
pub fn curl_argv(url: &str, out: &Path, max_filesize: Option<u64>) -> Vec<String> {
    [
        CURL, "-q", "--fail", "--location", "--silent", "--show-error", "--proto", "=https,file", "--proto-redir", "=https", "--connect-timeout",
        "30", "--speed-limit", "1024", "--speed-time", "60",
    ]
    .iter()
    .map(|part| part.to_string())
    .chain(max_filesize.into_iter().flat_map(|bytes| ["--max-filesize".to_string(), bytes.to_string()]))
    .chain(["--output".to_string(), display(out), url.to_string()])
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
    fetch_to(env, cwd, url, out, DOWNLOAD_TIMEOUT, None, interrupt)
}

/// `download`·`download_bytes`·`download_capped` 가 같이 쓰는 받기 — 바깥 상한 `timeout`, 크기 상한 `max_filesize`(curl 인자).
fn fetch_to(env: &Env, cwd: &Path, url: &str, out: &Path, timeout: Duration, max_filesize: Option<u64>, interrupt: Option<&InterruptGuard>) -> Result<(), FetchError> {
    let out_text = display(out);
    for value in [url, out_text.as_str()] {
        if value.starts_with('-') {
            return Err(FetchError::OptionLike(value.to_string()));
        }
    }
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT").map_err(|error| FetchError::Launch(error.lines().join(" ")))?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let spec = SpawnSpec { argv: curl_argv(url, out, max_filesize), cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    match run_captured(&spec, &search, timeout, Arc::new(SystemClock), interrupt) {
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

/// OS 임시 폴더에 `url` 을 받아 `read` 로 읽는다(홈에 아무것도 쓰지 않는다). 바깥 결과는 임시 폴더 만들기·읽기의 엔진 오류, 안쪽은 받기
/// 실패다. 임시 폴더는 어느 끝남에서도 지운다.
fn fetch_in_temp<T>(
    env: &Env,
    cwd: &Path,
    url: &str,
    timeout: Duration,
    max_filesize: Option<u64>,
    interrupt: Option<&InterruptGuard>,
    read: impl FnOnce(&Path) -> std::io::Result<T>,
) -> Result<Result<T, FetchError>, EngineError> {
    let folder = std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-{}", std::process::id(), crate::random::uuid4_hex()?));
    std::fs::create_dir(&folder).map_err(|error| EngineError::from(crate::fs::FsError::io(error, &folder)))?;
    let folder = TempFolder(folder);
    let target = folder.0.join(TEMP_FILE);
    if let Err(error) = fetch_to(env, cwd, url, &target, timeout, max_filesize, interrupt) {
        return Ok(Err(error));
    }
    read(&target).map(Ok).map_err(|error| EngineError::from(crate::fs::FsError::io(error, &target)))
}

/// OS 임시 폴더에 `url` 을 받아 그 바이트를 돌려준다(`pm config upstream set <URL>` 의 SHA256SUMS 확인). 받기의 바깥 상한은 `timeout`.
pub fn download_bytes(env: &Env, cwd: &Path, url: &str, timeout: Duration, interrupt: Option<&InterruptGuard>) -> Result<Result<Vec<u8>, FetchError>, EngineError> {
    fetch_in_temp(env, cwd, url, timeout, None, interrupt, |path| std::fs::read(path))
}

/// curl 이 `--max-filesize` 상한을 넘는 받기를 끊었을 때의 종료 코드(`CURLE_FILESIZE_EXCEEDED`). 상한을 준 받기에서만 난다.
const CURL_FILESIZE_EXCEEDED_RC: i32 = 63;

/// 크기 상한을 둔 받기의 실패.
#[derive(Debug, PartialEq, Eq)]
pub enum CappedError {
    Fetch(FetchError),
    /// 받을 파일이 상한보다 크다. curl 이 받는 도중에 끊었거나(종료 63), curl 이 상한을 걸지 않아(크기를 미리 모르는 응답, curl 7.68
    /// 의 `file://`) 받은 파일을 읽기 전에 크기를 봐서 알았다(읽지 않았다). 어느 쪽인지는 가르지 않는다(curl 판에 따라 글이 갈리지 않게).
    TooLarge,
}

/// `download_bytes` 에 크기 상한 `max_bytes` 를 둔 받기(`pm update --check` 의 VERSION). curl 에 `--max-filesize max_bytes` 를 주고,
/// curl 종료 63 이나 받은 파일의 크기가 `max_bytes` 를 넘는 것(읽기 전에 본다)은 `TooLarge` 로 끝낸다.
pub fn download_capped(
    env: &Env,
    cwd: &Path,
    url: &str,
    timeout: Duration,
    max_bytes: u64,
    interrupt: Option<&InterruptGuard>,
) -> Result<Result<Vec<u8>, CappedError>, EngineError> {
    let read = |path: &Path| -> std::io::Result<Result<Vec<u8>, CappedError>> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        if size > max_bytes {
            return Ok(Err(CappedError::TooLarge));
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes)?;
        Ok(Ok(bytes))
    };
    Ok(match fetch_in_temp(env, cwd, url, timeout, Some(max_bytes), interrupt, read)? {
        Ok(read) => read,
        Err(FetchError::Failed { code: CURL_FILESIZE_EXCEEDED_RC, .. }) => Err(CappedError::TooLarge),
        Err(error) => Err(CappedError::Fetch(error)),
    })
}

/// 받은 실행 파일의 정체 읽기 실패.
#[derive(Debug, PartialEq, Eq)]
pub enum ProbeError {
    Interrupted,
    /// 읽지 못한 까닭(띄우기 실패, 0 아닌 종료, 정체 줄 꼴 아님, 상한).
    Unreadable(String),
}

/// `exe --version` 한 번의 결과(종료 코드와 두 출력, 손실 풀기).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionRun {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `exe --version` 을 띄워 끝을 받는다. 띄우는 환경은 이 프로세스 환경이다. 띄우기 실패·상한·Ctrl+C 만 `ProbeError` 이고, 끝난 실행은
/// 종료 코드와 상관없이 `VersionRun` 이다(판정은 부르는 쪽이 한다).
pub fn run_version(exe: &Path, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<VersionRun, ProbeError> {
    let child_env = child_env_of(env);
    let pathext = env.get("PATHEXT").map_err(|error| ProbeError::Unreadable(error.lines().join(" ")))?;
    let search = ExecSearch { path: child_path(&child_env), pathext, base: cwd };
    let spec = SpawnSpec { argv: vec![display(exe), "--version".into()], cwd: None, env: child_env.clone(), stdin: None, grace: KILL_GRACE };
    match run_captured(&spec, &search, IDENTITY_TIMEOUT, Arc::new(SystemClock), interrupt) {
        Ok(captured) => Ok(VersionRun {
            code: captured.returncode,
            stdout: String::from_utf8_lossy(&captured.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        }),
        Err(CaptureError::Interrupted) => Err(ProbeError::Interrupted),
        Err(CaptureError::TimedOut) => Err(ProbeError::Unreadable(format!("{}초 안에 끝나지 않았다", IDENTITY_TIMEOUT.as_secs()))),
        Err(CaptureError::Launch(error)) => Err(ProbeError::Unreadable(error.to_string())),
        Err(CaptureError::Cleanup(text) | CaptureError::Io(text)) => Err(ProbeError::Unreadable(text)),
    }
}

/// `exe --version` 의 pm 정체 줄. 0 아닌 종료와 정체 줄이 아닌 출력은 읽지 못함이다.
pub fn probe_identity(exe: &Path, env: &Env, cwd: &Path, interrupt: Option<&InterruptGuard>) -> Result<EngineIdentity, ProbeError> {
    identity_of(run_version(exe, env, cwd, interrupt)?)
}

/// 판 확인 결과 → pm 정체.
fn identity_of(run: VersionRun) -> Result<EngineIdentity, ProbeError> {
    if run.code != 0 {
        return Err(ProbeError::Unreadable(format!("종료 코드 {}", run.code)));
    }
    parse_identity_line(&run.stdout).ok_or_else(|| ProbeError::Unreadable(format!("정체 줄이 아니다: {:?}", run.stdout.trim_end())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// curl 인자는 `-q` 가 맨 앞이고 프로토콜 제한 둘을 담는다. 주소·출력 경로는 끝 두 칸이고, `-` 로 시작하면 띄우기 전에 거절한다.
    /// 크기 상한이 없으면(실행 파일·SHA256SUMS 받기) `--max-filesize` 가 없고, 있으면 `--output` 바로 앞에 한 번 든다.
    #[test]
    fn curl_arguments_and_option_like_values() {
        let out = Path::new("/h/.local/bin/pm.new");
        let url = "https://example.invalid/r/download/v2.0.0/SHA256SUMS";
        let argv = curl_argv(url, out, None);
        let expected = "curl -q --fail --location --silent --show-error --proto =https,file --proto-redir =https --connect-timeout 30 --speed-limit 1024 \
                        --speed-time 60 --output /h/.local/bin/pm.new https://example.invalid/r/download/v2.0.0/SHA256SUMS";
        assert_eq!(argv.join(" "), expected);
        assert_eq!(argv[argv.len() - 3..], ["--output", "/h/.local/bin/pm.new", url]);
        let capped = curl_argv(url, out, Some(4096));
        assert_eq!(capped.join(" "), expected.replace(" --output ", " --max-filesize 4096 --output "));
        let env = Env::from_pairs([("PATH", "")]);
        assert_eq!(download(&env, Path::new("/"), "-K/etc/passwd", out, None), Err(FetchError::OptionLike("-K/etc/passwd".into())));
        assert_eq!(download(&env, Path::new("/"), "https://x", Path::new("-o"), None), Err(FetchError::OptionLike("-o".into())));
        // PATH 가 비면 curl 을 찾지 않는다.
        assert_eq!(download(&env, Path::new("/"), "file:///nowhere", out, None), Err(FetchError::NoCurl));
    }

    /// 판 확인 결과 → pm 정체: 0 과 pm 정체 줄만 정체이고, 0 아닌 종료와 정체 줄 아님(데스크톱 앱 줄 포함)은 읽지 못함이다.
    #[test]
    fn identity_of_a_version_run() {
        let identity = EngineIdentity { version: "v2.0.0".into(), commit: "a".repeat(40) };
        let run = |code: i32, stdout: &str| VersionRun { code, stdout: stdout.into(), stderr: "e".into() };
        assert_eq!(identity_of(run(0, &format!("{}\n", identity.version_line()))), Ok(identity.clone()));
        assert_eq!(identity_of(run(3, &identity.version_line())), Err(ProbeError::Unreadable("종료 코드 3".into())));
        assert_eq!(identity_of(run(0, "hello\n")), Err(ProbeError::Unreadable("정체 줄이 아니다: \"hello\"".into())));
        assert_eq!(identity_of(run(0, &identity.desktop_line())), Err(ProbeError::Unreadable(format!("정체 줄이 아니다: {:?}", identity.desktop_line()))));
    }

    /// 판 확인 실행은 종료 코드와 표준 오류를 잃지 않는다(정체 판정은 부르는 쪽).
    #[cfg(unix)]
    #[test]
    fn run_version_keeps_the_code_and_both_outputs() {
        let dir = crate::tempdir::TempDir::new();
        let exe = dir.path().join("fake");
        crate::fake_exec::write_executable(&exe, "#!/bin/sh\necho \"out $1\"\necho 'err line' >&2\nexit 127\n");
        let env = Env::from_pairs([("PATH", "/usr/bin:/bin")]);
        let run = run_version(&exe, &env, dir.path(), None).unwrap();
        assert_eq!(run, VersionRun { code: 127, stdout: "out --version\n".into(), stderr: "err line\n".into() });
        assert!(matches!(run_version(&dir.path().join("없음"), &env, dir.path(), None), Err(ProbeError::Unreadable(_))));
    }

    /// AT-003: `download_bytes` 는 부르는 쪽 상한으로 멈춘 curl 을 끊고(`TimedOut`), 받기 임시 폴더를 남기지 않는다.
    #[cfg(unix)]
    #[test]
    fn download_bytes_honours_the_given_timeout_and_leaves_no_folder() {
        use std::time::Instant;
        let dir = crate::tempdir::TempDir::new();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        crate::fake_exec::write_executable(&bin.join(CURL), "#!/bin/sh\nwhile [ \"$1\" != --output ]; do shift; done\nprintf %s \"$2\" > \"$0.out\"\nPATH=/bin:/usr/bin exec sleep 30\n");
        let env = Env::from_pairs([("PATH", bin.display().to_string())]);
        let started = Instant::now();
        let result = download_bytes(&env, dir.path(), "file:///nowhere/VERSION", Duration::from_secs(1), None).unwrap();
        assert_eq!(result, Err(FetchError::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        // 이 받기의 폴더만 본다(같은 프로세스의 다른 시험도 같은 앞말의 폴더를 쓴다).
        let output = std::fs::read_to_string(bin.join("curl.out")).unwrap();
        let folder = std::path::Path::new(&output).parent().unwrap();
        assert!(folder.file_name().unwrap().to_string_lossy().starts_with(TEMP_PREFIX), "{output}");
        assert!(!folder.exists(), "{output}");
    }

    /// 크기 상한: curl 에 `--max-filesize` 를 주고, curl 이 상한을 걸지 않고 큰 파일을 놓아도(가짜 curl 이 출력 자리에 sparse 파일을 만들고
    /// 0 으로 끝남) 읽기 전에 크기를 봐서 `TooLarge` 로 끝낸다. 4096 바이트는 읽고 4097 바이트는 읽지 않는다. curl 이 상한으로 끊은 것
    /// (종료 63)도 같은 `TooLarge` 이고, 그 밖의 0 아닌 종료는 `Fetch(Failed)` 다(임시 폴더가 남지 않음은 같은 프로세스의 다른 받기
    /// 시험과 겹치지 않게 `update_check::check_failures_end_with_one` 이 자식 TMPDIR 로 본다).
    #[cfg(unix)]
    #[test]
    fn download_capped_refuses_a_file_over_the_limit_before_reading() {
        use std::time::Instant;
        const LIMIT: u64 = 4096;
        let dir = crate::tempdir::TempDir::new();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.path().join("curl.log");
        let size_file = dir.path().join("size");
        let body = format!(
            "#!/bin/sh\nPATH=/bin:/usr/bin\nprintf '%s\\n' \"$*\" >> '{}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = --output ] && out=$2; shift; done\nexec truncate -s \"$(cat '{}')\" \"$out\"\n",
            log.display(),
            size_file.display()
        );
        crate::fake_exec::write_executable(&bin.join(CURL), &body);
        let env = Env::from_pairs([("PATH", bin.display().to_string())]);
        let fetch = |size: u64| {
            std::fs::write(&size_file, size.to_string()).unwrap();
            download_capped(&env, dir.path(), "file:///nowhere/VERSION", Duration::from_secs(30), LIMIT, None).unwrap().map(|bytes| bytes.len() as u64)
        };
        assert_eq!(fetch(LIMIT), Ok(LIMIT));
        assert_eq!(fetch(LIMIT + 1), Err(CappedError::TooLarge));
        // 1 GiB sparse — 읽지 않으므로 곧바로 끝난다.
        let huge = 1u64 << 30;
        let started = Instant::now();
        assert_eq!(fetch(huge), Err(CappedError::TooLarge));
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 3, "{calls}");
        assert!(calls.lines().all(|call| call.contains(" --max-filesize 4096 --output ")), "{calls}");
        // 상한으로 끊는 curl(종료 63)과 다른 실패(종료 22)를 내는 가짜 curl.
        let exiting = dir.path().join("exiting-bin");
        std::fs::create_dir_all(&exiting).unwrap();
        let code_file = dir.path().join("code");
        let body = format!("#!/bin/sh\necho 'curl: (x) failed' >&2\nexit \"$(/bin/cat '{}')\"\n", code_file.display());
        crate::fake_exec::write_executable(&exiting.join(CURL), &body);
        let exiting_env = Env::from_pairs([("PATH", exiting.display().to_string())]);
        let ended = |code: i32| {
            std::fs::write(&code_file, code.to_string()).unwrap();
            download_capped(&exiting_env, dir.path(), "file:///nowhere/VERSION", Duration::from_secs(30), LIMIT, None).unwrap()
        };
        assert_eq!(ended(CURL_FILESIZE_EXCEEDED_RC), Err(CappedError::TooLarge));
        assert_eq!(ended(22), Err(CappedError::Fetch(FetchError::Failed { code: 22, stderr: "curl: (x) failed".into() })));
    }
}

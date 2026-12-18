//! 관리자 개발 도구 `pm-manager-dev` (옛 `tools/uidev/ui.py`, T-1159 설계 10.1절).
//!
//! 사용 (저장소 뿌리에서):
//!     cargo run --manifest-path manager-rs/Cargo.toml --locked -p pm-manager-dev -- build
//!         화면 산출물을 manager-rs/target/ui-dist/ 에 만든다
//!     … -- browser-test
//!         wasm 시험을 화면 없는 Firefox 에서 돌린다
//!     … -- dist --out <폴더> [--prebuilt-ui]
//!         이 호스트 대상의 관리자 릴리즈 자산과 `<자산>.sha256` 한 줄을 만든다(`--prebuilt-ui` 면 화면 빌드를 건너뛴다)
//!     … -- window-smoke [--out <폴더>]
//!         관리자 실행 파일(`--out` 이면 그 폴더의 자산, 없으면 dist 빌드)의 창 확인을 가상 화면(xvfb-run)에서 돌린다(Linux)
//!
//! 빌드 도구(wasm-bindgen, wasm-opt, Tailwind 독립 실행 파일)는 처음 실행 때 표(`tools::tool_table`)의 판을 받아 sha256 을 확인한 뒤
//! `manager-rs/target/uidev-tools/<도구>-<판>/` 에 둔다. 표에 없는 플랫폼이거나 체크섬이 다르면 그 자리에서 실패한다(다른 판이나 PATH 의
//! 같은 이름 도구로 넘어가지 않는다). 종료 코드는 0 성공, 1 실패(`[uidev] <사유>` 한 줄, 표준 오류), 2 인자 오류다.

mod dist;
mod smoke;
mod tools;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const USAGE: &str = "사용법: pm-manager-dev <build | browser-test | dist --out <폴더> [--prebuilt-ui] | window-smoke [--out <폴더>]>";
const FAILED_RC: i32 = 1;
const USAGE_RC: i32 = 2;
/// 하위 프로세스에 물려주지 않는 환경 변수. PC 마다 달라 결과를 바꾸는 것만 다룬다: 출력 해석(인코딩), cargo 의 빌드 폴더·대상·플래그·
/// 컴파일러·프로필, wasm-bindgen 의 출력 설정, Tailwind 가 읽는 CSS 대상 브라우저(browserslist). RUSTUP_*·CARGO_HOME·PATH·HOME 처럼
/// 도구가 돌기 위해 필요한 것은 그대로 둔다.
const DROPPED_NAMES: [&str; 6] = ["PYTHONIOENCODING", "PYTHONLEGACYWINDOWSSTDIO", "RUSTFLAGS", "RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"];
const DROPPED_PREFIXES: [&str; 5] = ["CARGO_TARGET_", "CARGO_BUILD_", "CARGO_PROFILE_", "WASM_BINDGEN_", "BROWSERSLIST"];
/// cargo 인코딩 플래그의 구분 글자.
const ENCODED_FLAG_SEPARATOR: char = '\u{1f}';
/// 빌드 PC 경로를 바꿔 넣는 자리(엔진 릴리즈 빌드와 같은 두 값).
const CARGO_HOME_SHOWN: &str = "/cargo";
const CHECKOUT_SHOWN: &str = "/pm";

/// 실패 사유(표준 오류에 `[uidev] <사유>` 로 나간다).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failure(pub(crate) String);

impl Failure {
    pub(crate) fn new(text: impl Into<String>) -> Failure {
        Failure(text.into())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Subcommand {
    Build,
    BrowserTest,
    Dist { out: PathBuf, prebuilt_ui: bool },
    WindowSmoke { out: Option<PathBuf> },
}

fn parse(args: &[OsString]) -> Result<Subcommand, String> {
    let (first, rest) = args.split_first().ok_or_else(|| "하위 명령이 없다".to_string())?;
    let mut out: Option<PathBuf> = None;
    let mut prebuilt_ui = false;
    let mut rest = rest.iter();
    while let Some(argument) = rest.next() {
        match argument.to_str() {
            Some("--out") if out.is_none() => out = Some(PathBuf::from(rest.next().ok_or("--out 의 값이 없다")?)),
            Some("--prebuilt-ui") if !prebuilt_ui => prebuilt_ui = true,
            _ => return Err(format!("모르는 인자: {argument:?}")),
        }
    }
    let command = match first.to_str() {
        Some("build") => Subcommand::Build,
        Some("browser-test") => Subcommand::BrowserTest,
        Some("dist") => return Ok(Subcommand::Dist { out: out.ok_or("dist 에는 --out <폴더> 가 있어야 한다")?, prebuilt_ui }),
        Some("window-smoke") if !prebuilt_ui => return Ok(Subcommand::WindowSmoke { out }),
        _ => return Err(format!("모르는 하위 명령이나 인자: {first:?}")),
    };
    if out.is_some() || prebuilt_ui {
        return Err(format!("{first:?} 은 인자를 받지 않는다"));
    }
    Ok(command)
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = match parse(&args) {
        Ok(command) => command,
        Err(reason) => {
            eprintln!("error: {reason}\n{USAGE}");
            std::process::exit(USAGE_RC);
        }
    };
    let result = match command {
        Subcommand::Build => tools::build().map(|()| 0),
        Subcommand::BrowserTest => tools::browser_test().map(|()| 0),
        Subcommand::Dist { out, prebuilt_ui } => dist::dist(&absolute(out), prebuilt_ui).map(|()| 0),
        Subcommand::WindowSmoke { out } => smoke::window_smoke(out.map(absolute).as_deref()),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(Failure(reason)) => {
            eprintln!("[uidev] {reason}");
            std::process::exit(FAILED_RC);
        }
    }
}

/// 현재 폴더 기준 절대 경로.
fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir().map(|cwd| cwd.join(&path)).unwrap_or(path)
}

/// 저장소 뿌리(이 crate 폴더의 세 단계 위).
pub(crate) fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.ancestors().nth(3).map(Path::to_path_buf).unwrap_or_else(|| manifest.to_path_buf())
}

pub(crate) fn workspace() -> PathBuf {
    repo_root().join("manager-rs")
}

pub(crate) fn target_dir() -> PathBuf {
    workspace().join("target")
}

/// 화면 산출물 폴더.
pub(crate) fn ui_dist() -> PathBuf {
    target_dir().join("ui-dist")
}

pub(crate) fn log(message: &str) {
    println!("[uidev] {message}");
}

/// 저장소 뿌리 기준 `/` 경로 글.
pub(crate) fn relative_to_repository(path: &Path) -> String {
    let relative = path.strip_prefix(repo_root()).unwrap_or(path);
    relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// 이름이 `DROPPED_NAMES` 에 있거나 `DROPPED_PREFIXES` 로 시작하는 변수를 뺀 환경.
pub(crate) fn without_dropped(environment: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    environment
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !DROPPED_NAMES.contains(&name.as_ref()) && !DROPPED_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
        })
        .collect()
}

/// 경로 바꿔 넣기 두 플래그(cargo 인코딩 꼴) — cargo 저장소 폴더와 checkout 뿌리.
pub(crate) fn remap_flags(cargo_home: &Path, checkout: &Path) -> String {
    format!(
        "--remap-path-prefix={}={CARGO_HOME_SHOWN}{ENCODED_FLAG_SEPARATOR}--remap-path-prefix={}={CHECKOUT_SHOWN}",
        cargo_home.display(),
        checkout.display()
    )
}

/// `CARGO_HOME`, 없으면 `<HOME>/.cargo`(Windows 는 `USERPROFILE`).
pub(crate) fn cargo_home(environment: &[(OsString, OsString)]) -> Result<PathBuf, Failure> {
    let get = |name: &str| environment.iter().find(|(key, _)| key == name).map(|(_, value)| PathBuf::from(value)).filter(|value| !value.as_os_str().is_empty());
    if let Some(home) = get("CARGO_HOME") {
        return Ok(home);
    }
    let user_home = if cfg!(windows) { get("USERPROFILE") } else { get("HOME") };
    user_home.map(|home| home.join(".cargo")).ok_or_else(|| Failure::new("CARGO_HOME 도 홈 폴더도 없어 경로 바꿔 넣기 값을 정하지 못했다"))
}

/// 하위 프로세스 환경 — 지울 변수를 빼고 빌드 폴더와 경로 바꿔 넣기를 정한다.
pub(crate) fn child_environment() -> Result<Vec<(OsString, OsString)>, Failure> {
    let parent: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let home = cargo_home(&parent)?;
    let mut environment = without_dropped(parent);
    environment.push(("CARGO_TARGET_DIR".into(), target_dir().into_os_string()));
    environment.push(("CARGO_ENCODED_RUSTFLAGS".into(), remap_flags(&home, &repo_root()).into()));
    Ok(environment)
}

/// cargo 실행 파일(이 도구를 띄운 cargo, 없으면 PATH 의 cargo).
pub(crate) fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// 명령 하나를 돌린다(표준 입력 없음, 출력은 그대로). 실패하면 사유.
pub(crate) fn run(program: &Path, args: &[OsString], cwd: &Path, environment: &[(OsString, OsString)]) -> Result<(), Failure> {
    let started = Instant::now();
    let status = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|error| Failure(format!("{} 을 띄우지 못했다: {error}", program.display())))?;
    let shown = format!("{} {}", file_name(program), args.first().map(|arg| arg.to_string_lossy().into_owned()).unwrap_or_default());
    if !status.success() {
        return Err(Failure(format!("{shown}: 실패({status})")));
    }
    log(&format!("{shown}: {:.1}초", started.elapsed().as_secs_f64()));
    Ok(())
}

pub(crate) fn file_name(program: &Path) -> String {
    program.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 인자 목록(글 → OS 문자열).
pub(crate) fn os_args<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Vec<OsString> {
    args.iter().map(|arg| arg.as_ref().to_os_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(names: &[&str]) -> Vec<(OsString, OsString)> {
        names.iter().map(|name| (OsString::from(*name), OsString::from("v"))).collect()
    }

    fn names(environment: &[(OsString, OsString)]) -> Vec<String> {
        environment.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect()
    }

    /// 하위 명령 넷과 인자: 모르는 것·빠진 값·남는 인자는 오류(종료 코드 2).
    #[test]
    fn subcommands_and_their_arguments() {
        let parsed = |args: &[&str]| parse(&args.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(parsed(&["build"]), Ok(Subcommand::Build));
        assert_eq!(parsed(&["browser-test"]), Ok(Subcommand::BrowserTest));
        assert_eq!(parsed(&["dist", "--out", "o"]), Ok(Subcommand::Dist { out: "o".into(), prebuilt_ui: false }));
        assert_eq!(parsed(&["dist", "--prebuilt-ui", "--out", "o"]), Ok(Subcommand::Dist { out: "o".into(), prebuilt_ui: true }));
        assert_eq!(parsed(&["window-smoke"]), Ok(Subcommand::WindowSmoke { out: None }));
        assert_eq!(parsed(&["window-smoke", "--out", "o"]), Ok(Subcommand::WindowSmoke { out: Some("o".into()) }));
        for bad in [&[][..], &["smoke"], &["dist"], &["dist", "--out"], &["build", "--out", "o"], &["window-smoke", "--prebuilt-ui"], &["dist", "--out", "a", "--out", "b"], &["build", "x"]] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }

    /// 지울 변수(이름·머리)는 빼고 도구가 돌 변수(PATH·HOME·RUSTUP_*·CARGO_HOME)는 남긴다. 빌드 폴더와 경로 바꿔 넣기는 도구가 정한다.
    #[test]
    fn dropped_variables_and_the_build_variables() {
        let kept = without_dropped(pairs(&[
            "PATH", "HOME", "RUSTUP_TOOLCHAIN", "CARGO_HOME", "RUSTFLAGS", "RUSTC_WRAPPER", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET",
            "CARGO_PROFILE_RELEASE_LTO", "WASM_BINDGEN_TEST_TIMEOUT", "BROWSERSLIST_ENV", "PYTHONIOENCODING", "GECKODRIVER",
        ]));
        assert_eq!(names(&kept), ["PATH", "HOME", "RUSTUP_TOOLCHAIN", "CARGO_HOME", "GECKODRIVER"]);
        let environment = child_environment().unwrap();
        let get = |name: &str| environment.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        assert_eq!(get("CARGO_TARGET_DIR"), Some(target_dir().into_os_string()));
        let flags = get("CARGO_ENCODED_RUSTFLAGS").unwrap().into_string().unwrap();
        assert_eq!(flags.split('\u{1f}').count(), 2, "{flags}");
        assert!(environment.iter().filter(|(key, _)| key == "CARGO_ENCODED_RUSTFLAGS").count() == 1);
    }

    /// 경로 바꿔 넣기 두 플래그: cargo 저장소 폴더 → `/cargo`, checkout 뿌리 → `/pm`(엔진 릴리즈 빌드와 같은 값). `CARGO_HOME` 이 없으면
    /// 홈 아래 `.cargo`, 둘 다 없으면 실패.
    #[test]
    fn the_remap_flags_hide_the_build_pc_paths() {
        assert_eq!(remap_flags(Path::new("/h/.cargo"), Path::new("/w/pm")), "--remap-path-prefix=/h/.cargo=/cargo\u{1f}--remap-path-prefix=/w/pm=/pm");
        let home_name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        assert_eq!(cargo_home(&[(OsString::from("CARGO_HOME"), OsString::from("/c"))]), Ok(PathBuf::from("/c")));
        assert_eq!(cargo_home(&[(OsString::from(home_name), OsString::from("/h"))]), Ok(PathBuf::from("/h").join(".cargo")));
        assert!(cargo_home(&[(OsString::from("CARGO_HOME"), OsString::new())]).is_err());
        assert!(cargo_home(&[]).is_err());
    }

    /// 저장소 뿌리는 이 crate 폴더의 세 단계 위이고 화면 산출물 글은 뿌리 기준 `/` 경로다.
    #[test]
    fn the_paths_hang_from_the_repository_root() {
        assert!(repo_root().join("manager-rs").join("Cargo.toml").is_file());
        assert_eq!(relative_to_repository(&ui_dist()), "manager-rs/target/ui-dist");
    }
}

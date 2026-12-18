//! 화면 빌드 도구 준비와 화면 빌드(`build`), 브라우저 시험(`browser-test`) (옛 `ui.py` 의 `fetch_tool`·`tools`·`build`·`browser_test`).
//!
//! 도구는 표(`tool_table`, Linux x86_64 만)의 판을 받아(엔진 받기 함수 `engine_fetch::download`, curl) sha256 이 표와 같을 때만 쓴다.
//! 묶음은 표에 적은 항목만 시스템 `tar` 로 꺼내고(sha256 을 확인한 뒤), 꺼낸 것이 받는 폴더 안의 일반 파일이고 크기 상한 안인지 본다.
//! 받는 폴더(`.<도구>-<판>.part`)는 확인이 끝난 뒤에만 도구 폴더 이름으로 바뀐다. 실패하면 받는 폴더를 지운다.

use crate::{child_environment, file_name, log, os_args, relative_to_repository, repo_root, run, target_dir, ui_dist, workspace, Failure};
use pm_core::sha256::sha256_hex;
use pm_infra::env::Env;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const UI_PACKAGE: &str = "pm-manager-ui";
const WASM_TARGET: &str = "wasm32-unknown-unknown";
const WASM_NAME: &str = "pm_manager_ui";
/// 묶음이 아닌 내려받기(실행 파일 하나)의 꺼낼 항목 자리.
const WHOLE_FILE: &str = "";
/// 꺼낸 도구 파일 하나의 크기 상한(가장 큰 도구가 약 43MB).
const MAX_TOOL_BYTES: u64 = 256 * 1024 * 1024;
#[cfg(unix)]
const EXECUTABLE_MODE: u32 = 0o755;
/// 브라우저 시험에서 더 지우는 변수: 창(화면), 실행기의 대화형 모드. driver 는 `GECKODRIVER` 밖의 `*DRIVER`·`*DRIVER_REMOTE`·`*DRIVER_ARGS` 를
/// 지운다(`GECKODRIVER`, 없으면 PATH 의 geckodriver 다).
const DISPLAY_VARIABLES: [&str; 3] = ["DISPLAY", "WAYLAND_DISPLAY", "NO_HEADLESS"];
const DRIVER_SUFFIXES: [&str; 3] = ["DRIVER", "DRIVER_REMOTE", "DRIVER_ARGS"];
const KEPT_DRIVER: &str = "GECKODRIVER";
const TEST_RUNNER_VARIABLE: &str = "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER";
/// 시험 실행기(wasm-bindgen-test-runner)가 브라우저 시험 전부에 거는 시간 상한(초). 실행기 기본값은 20초이고 이 변수로만 바뀐다.
const TEST_TIMEOUT_VARIABLE: &str = "WASM_BINDGEN_TEST_TIMEOUT";
const TEST_TIMEOUT_SECONDS: u32 = 120;
const TEST_RESULT_HEAD: &str = "test result: ok. ";
const TEST_RESULT_PASSED: &str = " passed";

/// 표의 도구 하나 — 이름, 판, 주소, sha256, (묶음 안 경로, 둘 이름)들.
pub(crate) struct Tool {
    pub(crate) name: &'static str,
    pub(crate) version: &'static str,
    pub(crate) url: &'static str,
    pub(crate) sha256: &'static str,
    pub(crate) members: &'static [(&'static str, &'static str)],
}

const LINUX_X86_64_TOOLS: [Tool; 3] = [
    Tool {
        name: "wasm-bindgen",
        version: "0.2.130",
        url: "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/wasm-bindgen-0.2.130-x86_64-unknown-linux-musl.tar.gz",
        sha256: "9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f",
        members: &[
            ("wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen", "wasm-bindgen"),
            ("wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen-test-runner", "wasm-bindgen-test-runner"),
        ],
    },
    Tool {
        name: "binaryen",
        version: "version_133",
        url: "https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-x86_64-linux.tar.gz",
        sha256: "2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489",
        members: &[("binaryen-version_133/bin/wasm-opt", "wasm-opt")],
    },
    Tool {
        name: "tailwindcss",
        version: "v3.4.19",
        url: "https://github.com/tailwindlabs/tailwindcss/releases/download/v3.4.19/tailwindcss-linux-x64",
        sha256: "4af3198c015616ea7d6617974ec3d70d987ecc00c1ca8463b0a30fd65cc7c06e",
        members: &[(WHOLE_FILE, "tailwindcss")],
    },
];

/// (`std::env::consts::OS`, `ARCH`) 의 도구 표. 표에 없는 플랫폼이면 None.
pub(crate) fn tool_table(os: &str, arch: &str) -> Option<&'static [Tool]> {
    match (os, arch) {
        ("linux", "x86_64") => Some(&LINUX_X86_64_TOOLS),
        _ => None,
    }
}

fn tools_dir() -> PathBuf {
    target_dir().join("uidev-tools")
}

fn remove_tree(path: &Path) -> Result<(), Failure> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Failure(format!("{} 을 지우지 못했다: {error}", path.display()))),
    }
}

/// 꺼낸 파일 확인 — 받는 폴더 안의 일반 파일(링크 아님)이고 크기 상한 안이다.
pub(crate) fn check_extracted(path: &Path, staging: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| format!("꺼낸 파일이 없다: {} ({error})", path.display()))?;
    if !metadata.file_type().is_file() {
        return Err(format!("꺼낸 항목이 일반 파일이 아니다: {}", path.display()));
    }
    if metadata.len() > MAX_TOOL_BYTES {
        return Err(format!("꺼낸 파일이 너무 크다: {} ({} 바이트)", path.display(), metadata.len()));
    }
    let real = path.canonicalize().map_err(|error| format!("{} ({error})", path.display()))?;
    let base = staging.canonicalize().map_err(|error| format!("{} ({error})", staging.display()))?;
    if !real.starts_with(&base) {
        return Err(format!("꺼낸 파일이 받는 폴더 밖이다: {}", path.display()));
    }
    Ok(())
}

/// 묶음에서 표의 항목만 꺼내 `<받는 폴더>/<둘 이름>` 으로 옮긴다.
fn extract_members(archive: &Path, staging: &Path, tool: &Tool) -> Result<(), Failure> {
    let unpack = staging.join("unpack");
    std::fs::create_dir(&unpack).map_err(|error| Failure(format!("{} ({error})", unpack.display())))?;
    let mut args = os_args(&["-xzf"]);
    args.push(archive.as_os_str().to_os_string());
    args.extend(os_args(&["-C"]));
    args.push(unpack.as_os_str().to_os_string());
    args.extend(os_args(&["--no-same-owner", "--no-same-permissions"]));
    args.extend(tool.members.iter().map(|(member, _)| OsString::from(*member)));
    let status = Command::new("tar").args(&args).stdin(Stdio::null()).status().map_err(|error| Failure(format!("tar 를 띄우지 못했다: {error}")))?;
    if !status.success() {
        return Err(Failure(format!("{} {} 묶음을 풀지 못했다(tar {status})", tool.name, tool.version)));
    }
    for (member, out) in tool.members {
        let source = member.split('/').fold(unpack.clone(), |path, part| path.join(part));
        check_extracted(&source, &unpack).map_err(|reason| Failure(format!("{} {} 묶음의 {member}: {reason}", tool.name, tool.version)))?;
        std::fs::rename(&source, staging.join(out)).map_err(|error| Failure(format!("{} ({error})", source.display())))?;
    }
    remove_tree(&unpack)
}

/// 도구 폴더에 꺼낼 파일이 모두 있으면 그대로 쓰고, 없으면 받아 확인한 뒤 꺼낸다.
fn fetch_tool(tool: &Tool, environment: &Env) -> Result<PathBuf, Failure> {
    let folder = tools_dir().join(format!("{}-{}", tool.name, tool.version));
    if tool.members.iter().all(|(_, out)| folder.join(out).is_file()) {
        return Ok(folder);
    }
    let started = Instant::now();
    let staging = tools_dir().join(format!(".{}-{}.part", tool.name, tool.version));
    remove_tree(&staging)?;
    std::fs::create_dir_all(&staging).map_err(|error| Failure(format!("{} ({error})", staging.display())))?;
    let prepared = prepare_staging(tool, environment, &staging);
    if prepared.is_err() {
        remove_tree(&staging)?;
    }
    prepared?;
    remove_tree(&folder)?;
    std::fs::rename(&staging, &folder).map_err(|error| Failure(format!("{} ({error})", folder.display())))?;
    log(&format!("{} {} 받음 ({:.1}초)", tool.name, tool.version, started.elapsed().as_secs_f64()));
    Ok(folder)
}

fn prepare_staging(tool: &Tool, environment: &Env, staging: &Path) -> Result<(), Failure> {
    let download = staging.join("download");
    pm_infra::engine_fetch::download(environment, staging, tool.url, &download, None)
        .map_err(|error| Failure(format!("{} {} 를 받지 못했다: {error:?} ({})", tool.name, tool.version, tool.url)))?;
    let bytes = std::fs::read(&download).map_err(|error| Failure(format!("{} ({error})", download.display())))?;
    let digest = sha256_hex(&bytes);
    drop(bytes);
    if digest != tool.sha256 {
        return Err(Failure(format!("{} {} 체크섬이 다르다: 기대 {}, 받은 {digest} ({})", tool.name, tool.version, tool.sha256, tool.url)));
    }
    if tool.members.len() == 1 && tool.members[0].0 == WHOLE_FILE {
        std::fs::rename(&download, staging.join(tool.members[0].1)).map_err(|error| Failure(format!("{} ({error})", download.display())))?;
    } else {
        extract_members(&download, staging, tool)?;
        std::fs::remove_file(&download).map_err(|error| Failure(format!("{} ({error})", download.display())))?;
    }
    for (_, out) in tool.members {
        set_executable(&staging.join(out))?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(EXECUTABLE_MODE)).map_err(|error| Failure(format!("{} ({error})", path.display())))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), Failure> {
    Ok(())
}

/// 표의 도구를 모두 준비하고 실행 파일 이름 → 경로를 돌려준다.
fn tools() -> Result<BTreeMap<&'static str, PathBuf>, Failure> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let table = tool_table(os, arch).ok_or_else(|| Failure(format!("이 플랫폼의 빌드 도구 표가 없다: {os} {arch}")))?;
    let environment = Env::capture();
    let mut paths = BTreeMap::new();
    for tool in table {
        let folder = fetch_tool(tool, &environment)?;
        for (_, out) in tool.members {
            paths.insert(*out, folder.join(out));
        }
    }
    Ok(paths)
}

fn tool_path<'a>(paths: &'a BTreeMap<&'static str, PathBuf>, name: &str) -> &'a Path {
    paths.get(name).map(PathBuf::as_path).expect("표의 도구 이름")
}

fn copy(from: &Path, to: &Path) -> Result<(), Failure> {
    std::fs::copy(from, to).map(|_| ()).map_err(|error| Failure(format!("{} → {} ({error})", from.display(), to.display())))
}

/// 화면 산출물을 화면 산출물 폴더에 새로 만든다(그 폴더는 매번 지우고 다시 만든다).
pub(crate) fn build() -> Result<(), Failure> {
    let paths = tools()?;
    let environment = child_environment()?;
    let cargo = PathBuf::from(crate::cargo());
    run(&cargo, &os_args(&["build", "--release", "--locked", "--target", WASM_TARGET, "-p", UI_PACKAGE]), &workspace(), &environment)?;
    let dist = ui_dist();
    remove_tree(&dist)?;
    std::fs::create_dir_all(&dist).map_err(|error| Failure(format!("{} ({error})", dist.display())))?;
    let wasm = target_dir().join(WASM_TARGET).join("release").join(format!("{WASM_NAME}.wasm"));
    let mut bindgen = os_args(&["--target", "web", "--no-typescript", "--out-dir"]);
    bindgen.extend([dist.clone().into_os_string(), wasm.into_os_string()]);
    run(tool_path(&paths, "wasm-bindgen"), &bindgen, &workspace(), &environment)?;
    let bindgen_wasm = dist.join(format!("{WASM_NAME}_bg.wasm"));
    let mut optimize = os_args(&["-Oz", "--enable-bulk-memory", "--enable-nontrapping-float-to-int", "-o"]);
    optimize.extend([bindgen_wasm.clone().into_os_string(), bindgen_wasm.into_os_string()]);
    run(tool_path(&paths, "wasm-opt"), &optimize, &workspace(), &environment)?;
    let ui_crate = workspace().join("crates").join(UI_PACKAGE);
    copy(&ui_crate.join("index.html"), &dist.join("index.html"))?;
    copy(&workspace().join("crates").join("pm-manager").join("assets").join("icon.svg"), &dist.join("icon.svg"))?;
    let mut tailwind = os_args(&["-c"]);
    tailwind.extend([
        ui_crate.join("tailwind.config.js").into_os_string(),
        "-i".into(),
        ui_crate.join("global.css").into_os_string(),
        "-o".into(),
        dist.join("style.css").into_os_string(),
        "--minify".into(),
    ]);
    run(tool_path(&paths, "tailwindcss"), &tailwind, &repo_root(), &environment)?;
    let (count, bytes) = folder_size(&dist)?;
    println!("화면 산출물: {} (파일 {count}개, {bytes} 바이트)", relative_to_repository(&dist));
    Ok(())
}

/// 폴더 아래 파일 수와 바이트 합.
fn folder_size(folder: &Path) -> Result<(usize, u64), Failure> {
    let mut count = 0;
    let mut bytes = 0;
    let entries = std::fs::read_dir(folder).map_err(|error| Failure(format!("{} ({error})", folder.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| Failure(format!("{} ({error})", folder.display())))?;
        let metadata = entry.metadata().map_err(|error| Failure(format!("{} ({error})", entry.path().display())))?;
        if metadata.is_dir() {
            let (inner_count, inner_bytes) = folder_size(&entry.path())?;
            count += inner_count;
            bytes += inner_bytes;
        } else if metadata.is_file() {
            count += 1;
            bytes += metadata.len();
        }
    }
    Ok((count, bytes))
}

/// 브라우저 시험 환경 — 화면 변수와 `GECKODRIVER` 밖의 driver 변수를 빼고 실행기와 시간 상한을 정한다.
pub(crate) fn browser_environment(environment: Vec<(OsString, OsString)>, runner: &Path) -> Vec<(OsString, OsString)> {
    let mut kept: Vec<(OsString, OsString)> = environment
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !DISPLAY_VARIABLES.contains(&name.as_ref()) && (name == KEPT_DRIVER || !DRIVER_SUFFIXES.iter().any(|suffix| name.ends_with(suffix)))
        })
        .collect();
    kept.push((TEST_RUNNER_VARIABLE.into(), runner.as_os_str().to_os_string()));
    kept.push((TEST_TIMEOUT_VARIABLE.into(), TEST_TIMEOUT_SECONDS.to_string().into()));
    kept
}

/// 시험 실행기 요약 줄(`test result: ok. <n> passed`)의 통과 수 합.
pub(crate) fn passed_count(output: &str) -> usize {
    output
        .lines()
        .filter_map(|line| {
            let rest = &line[line.find(TEST_RESULT_HEAD)? + TEST_RESULT_HEAD.len()..];
            rest[..rest.find(TEST_RESULT_PASSED)?].parse::<usize>().ok()
        })
        .sum()
}

/// wasm 시험(`tests/browser.rs`)을 화면 없는 Firefox 에서 돌린다. 출력을 그대로 내고, 실패하거나 통과한 시험이 0개면 실패다.
pub(crate) fn browser_test() -> Result<(), Failure> {
    let paths = tools()?;
    let environment = browser_environment(child_environment()?, tool_path(&paths, "wasm-bindgen-test-runner"));
    let started = Instant::now();
    let cargo = PathBuf::from(crate::cargo());
    let args = os_args(&["test", "--locked", "--target", WASM_TARGET, "-p", UI_PACKAGE, "--test", "browser"]);
    let output = Command::new(&cargo)
        .args(&args)
        .current_dir(workspace())
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| Failure(format!("{} 을 띄우지 못했다: {error}", cargo.display())))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    print!("{stdout}");
    eprint!("{stderr}");
    if !output.status.success() {
        return Err(Failure(format!("{} test: 실패({})", file_name(&cargo), output.status)));
    }
    let passed = passed_count(&stdout) + passed_count(&stderr);
    if passed == 0 {
        return Err(Failure::new("브라우저 시험이 하나도 돌지 않았다(통과 0개)"));
    }
    log(&format!("{} test: 통과 {passed}개, {:.1}초", file_name(&cargo), started.elapsed().as_secs_f64()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 도구 표는 Linux x86_64 하나이고(ui.py 와 같은 판·sha256), 그 밖 플랫폼은 표가 없다.
    #[test]
    fn the_tool_table_is_linux_x86_64_only() {
        let table = tool_table("linux", "x86_64").unwrap();
        let names: Vec<&str> = table.iter().map(|tool| tool.name).collect();
        assert_eq!(names, ["wasm-bindgen", "binaryen", "tailwindcss"]);
        assert!(table.iter().all(|tool| tool.sha256.len() == 64 && tool.url.starts_with("https://") && tool.url.contains(tool.version)));
        let outs: Vec<&str> = table.iter().flat_map(|tool| tool.members.iter().map(|(_, out)| *out)).collect();
        assert_eq!(outs, ["wasm-bindgen", "wasm-bindgen-test-runner", "wasm-opt", "tailwindcss"]);
        for (os, arch) in [("linux", "aarch64"), ("windows", "x86_64"), ("macos", "aarch64")] {
            assert!(tool_table(os, arch).is_none(), "{os} {arch}");
        }
    }

    /// 브라우저 시험 환경: 화면 변수와 driver 변수는 빼고 `GECKODRIVER` 는 남기며 실행기·시간 상한을 넘긴다.
    #[test]
    fn the_browser_environment_keeps_only_geckodriver() {
        let given: Vec<(OsString, OsString)> =
            ["PATH", "DISPLAY", "WAYLAND_DISPLAY", "NO_HEADLESS", "GECKODRIVER", "CHROMEDRIVER", "SAFARIDRIVER", "GECKODRIVER_REMOTE", "WEBDRIVER_ARGS", "HOME"]
                .iter()
                .map(|name| (OsString::from(*name), OsString::from("v")))
                .collect();
        let environment = browser_environment(given, Path::new("/t/runner"));
        let names: Vec<String> = environment.iter().map(|(name, _)| name.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["PATH", "GECKODRIVER", "HOME", TEST_RUNNER_VARIABLE, TEST_TIMEOUT_VARIABLE]);
        assert_eq!(environment[3].1, OsString::from("/t/runner"));
        assert_eq!(environment[4].1, OsString::from("120"));
    }

    /// 통과 수는 요약 줄들의 합이고, 요약 줄이 없거나 0 이면 0 이다(부르는 쪽이 실패로 본다).
    #[test]
    fn the_passed_count_comes_from_the_summary_lines() {
        assert_eq!(passed_count("test result: ok. 87 passed; 0 failed\n"), 87);
        assert_eq!(passed_count("x\ntest result: ok. 2 passed; 0 failed\ntest result: ok. 3 passed\n"), 5);
        assert_eq!(passed_count("test result: ok. 0 passed; 0 failed\n"), 0);
        assert_eq!(passed_count("test result: FAILED. 1 passed; 1 failed\n"), 0);
        assert_eq!(passed_count(""), 0);
    }

    /// 꺼낸 항목: 받는 폴더 안의 일반 파일만 받고, 링크·폴더·밖을 가리키는 링크·없는 파일은 거절한다.
    #[cfg(unix)]
    #[test]
    fn extracted_items_must_be_plain_files_inside_the_staging_folder() {
        let base = std::env::temp_dir().join(format!("pm-manager-dev-extract-{}", std::process::id()));
        let _left = std::fs::remove_dir_all(&base);
        let staging = base.join("staging");
        std::fs::create_dir_all(staging.join("folder")).unwrap();
        std::fs::write(staging.join("tool"), b"x").unwrap();
        std::fs::write(base.join("outside"), b"y").unwrap();
        std::os::unix::fs::symlink(base.join("outside"), staging.join("link")).unwrap();
        assert_eq!(check_extracted(&staging.join("tool"), &staging), Ok(()));
        assert!(check_extracted(&staging.join("link"), &staging).unwrap_err().contains("일반 파일이 아니다"));
        assert!(check_extracted(&staging.join("folder"), &staging).unwrap_err().contains("일반 파일이 아니다"));
        assert!(check_extracted(&staging.join("없음"), &staging).unwrap_err().contains("꺼낸 파일이 없다"));
        assert!(check_extracted(&base.join("outside"), &staging).unwrap_err().contains("받는 폴더 밖"));
        let _cleanup = std::fs::remove_dir_all(&base);
    }

    /// 묶음에서 표의 항목만 꺼낸다 — `..` 이 든 항목·링크 항목이 묶음에 있어도 받는 폴더 밖에 쓰지 않고, 표의 항목이 링크면 거절한다.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_listed_members_are_extracted() {
        let base = std::env::temp_dir().join(format!("pm-manager-dev-members-{}", std::process::id()));
        let _left = std::fs::remove_dir_all(&base);
        let source = base.join("source");
        std::fs::create_dir_all(source.join("top").join("bin")).unwrap();
        std::fs::write(source.join("top").join("bin").join("tool"), b"tool").unwrap();
        std::fs::write(source.join("evil"), b"evil").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", source.join("top").join("bin").join("linked")).unwrap();
        let archive = base.join("a.tar.gz");
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .args(["top/bin/tool", "top/bin/linked", "--transform=s,^evil,../escaped,", "evil"])
            .status()
            .unwrap();
        assert!(packed.success());
        let staging = base.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let good = Tool { name: "t", version: "1", url: "https://x", sha256: "", members: &[("top/bin/tool", "tool")] };
        extract_members(&archive, &staging, &good).unwrap();
        assert_eq!(std::fs::read(staging.join("tool")).unwrap(), b"tool");
        assert!(!staging.join("unpack").exists());
        assert!(!base.join("escaped").exists(), "표 밖 항목을 꺼냈다");
        let staging = base.join("staging-link");
        std::fs::create_dir_all(&staging).unwrap();
        let linked = Tool { name: "t", version: "1", url: "https://x", sha256: "", members: &[("top/bin/linked", "tool")] };
        assert!(extract_members(&archive, &staging, &linked).unwrap_err().0.contains("일반 파일이 아니다"));
        let _cleanup = std::fs::remove_dir_all(&base);
    }
}

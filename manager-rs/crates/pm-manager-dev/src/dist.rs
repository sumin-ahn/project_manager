//! 릴리즈 자산 빌드 `dist --out <폴더> [--prebuilt-ui]` (Python `manager/build.py` 의 `main`, T-1159 설계 10.1·10.3절).
//!
//! 이 호스트 대상의 관리자 실행 파일을 `--profile dist`(release + 기호 지우기)와 `--target <대상>` 으로 빌드한다. 경로 바꿔 넣기 두
//! 플래그는 `--target` 을 줘서 빌드 스크립트·절차 매크로에 닿지 않는다. 산출을 `<폴더>/<자산 이름>`(pm-core `manager_asset_name`, `pm
//! desktop` 이 받는 이름과 같은 함수)으로 복사하고 `<폴더>/<자산 이름>.sha256` 에 `<hex>  <자산 이름>` 한 줄을 쓴다. Windows 의 정적 CRT 는
//! 엔진 릴리즈 빌드와 같게 두지 않는다.

use crate::{child_environment, os_args, run, target_dir, tools, ui_dist, workspace, Failure};
use pm_core::engine_pin::desktop_binary_name;
use pm_core::manager_launch_rules::{manager_asset_name, manager_target, ManagerTarget};
use pm_core::platform::Os;
use pm_core::sha256::sha256_hex;
use std::path::{Path, PathBuf};

const MANAGER_PACKAGE: &str = "pm-manager";
const DIST_PROFILE: &str = "dist";
const SUM_SUFFIX: &str = ".sha256";

/// 대상의 Rust 대상 이름.
pub(crate) fn rust_triple(target: ManagerTarget) -> &'static str {
    match target {
        ManagerTarget::LinuxX86_64 => "x86_64-unknown-linux-gnu",
        ManagerTarget::WindowsX86_64 => "x86_64-pc-windows-msvc",
    }
}

/// 빌드한 실행 파일 이름(대상 OS 의 `pm-desktop`).
fn executable_name(target: ManagerTarget) -> &'static str {
    desktop_binary_name(if target.is_windows() { Os::Windows } else { Os::Other })
}

/// 이 호스트의 관리자 대상. 자산이 없는 호스트면 실패.
pub(crate) fn host_target() -> Result<ManagerTarget, Failure> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    manager_target(os, arch).ok_or_else(|| Failure(format!("이 호스트({os} {arch})용 관리자 자산은 내지 않는다")))
}

/// `<sha256>  <자산 이름>` 한 줄(sha256sum 꼴).
pub(crate) fn sum_line(hex: &str, name: &str) -> String {
    format!("{hex}  {name}\n")
}

/// 관리자 실행 파일을 dist 로 빌드하고 그 자리를 돌려준다(화면 산출물은 이미 있어야 한다).
pub(crate) fn build_manager(target: ManagerTarget) -> Result<PathBuf, Failure> {
    if !ui_dist().join("index.html").is_file() {
        return Err(Failure::new("화면 산출물이 없다: manager-rs/target/ui-dist (먼저 pm-manager-dev build)"));
    }
    let triple = rust_triple(target);
    let environment = child_environment()?;
    let args = os_args(&["build", "--locked", "--profile", DIST_PROFILE, "-p", MANAGER_PACKAGE, "--target", triple]);
    run(&PathBuf::from(crate::cargo()), &args, &workspace(), &environment)?;
    Ok(target_dir().join(triple).join(DIST_PROFILE).join(executable_name(target)))
}

/// 릴리즈 자산과 그 sha256 한 줄 파일을 `out` 에 만든다.
pub(crate) fn dist(out: &Path, prebuilt_ui: bool) -> Result<(), Failure> {
    let target = host_target()?;
    if !prebuilt_ui {
        tools::build()?;
    }
    let built = build_manager(target)?;
    let name = manager_asset_name(target);
    std::fs::create_dir_all(out).map_err(|error| Failure(format!("{} ({error})", out.display())))?;
    let asset = out.join(&name);
    std::fs::copy(&built, &asset).map_err(|error| Failure(format!("{} → {} ({error})", built.display(), asset.display())))?;
    let bytes = std::fs::read(&asset).map_err(|error| Failure(format!("{} ({error})", asset.display())))?;
    let hex = sha256_hex(&bytes);
    let sum_file = out.join(format!("{name}{SUM_SUFFIX}"));
    std::fs::write(&sum_file, sum_line(&hex, &name)).map_err(|error| Failure(format!("{} ({error})", sum_file.display())))?;
    println!("관리자 자산: {} ({} 바이트, sha256 {hex})", asset.display(), bytes.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 자산 이름은 `pm desktop` 이 받는 pm-core 함수 그대로이고, 대상 이름·실행 파일 이름·sha256 줄 꼴이 대상과 맞는다.
    #[test]
    fn the_asset_name_and_the_sum_line_follow_the_engine_rule() {
        assert_eq!(rust_triple(ManagerTarget::LinuxX86_64), "x86_64-unknown-linux-gnu");
        assert_eq!(rust_triple(ManagerTarget::WindowsX86_64), "x86_64-pc-windows-msvc");
        assert_eq!(executable_name(ManagerTarget::WindowsX86_64), "pm-desktop.exe");
        assert_eq!(executable_name(ManagerTarget::LinuxX86_64), "pm-desktop");
        assert_eq!(manager_asset_name(ManagerTarget::LinuxX86_64), "pm-desktop-linux-x86_64");
        let hex = sha256_hex(b"x");
        assert_eq!(sum_line(&hex, "pm-desktop-linux-x86_64"), format!("{hex}  pm-desktop-linux-x86_64\n"));
        assert!(pm_core::release_rules::sums_entry(&sum_line(&hex, "a"), "a").is_ok(), "SHA256SUMS 꼴");
    }

    /// 이 시험이 도는 호스트는 대상 셋 안이다(Linux·Windows x86_64).
    #[test]
    fn the_host_is_a_release_target() {
        assert!(host_target().is_ok());
    }
}

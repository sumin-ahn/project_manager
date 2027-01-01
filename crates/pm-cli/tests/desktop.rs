//! `pm desktop`(T-1182 설계 TS1·TS2절, AT-009) — 이 pm 옆 데스크톱 앱을 이 pm 과 같은 빌드로 맞춰 띄운다.
//!
//! 띄우는 `pm` 은 시험 뿌리의 시험 설치본(시험이 띄우는 pm 실행 파일의 hard link, 격리 사용자 홈 아래 설치 폴더)이고 데스크톱 앱 자리는 그
//! 옆이다. 자료 자리는 격리 사용자 홈 아래(`XDG_DATA_HOME`·`LOCALAPPDATA`)이고 작업 폴더는 홈이 아닌 시험 폴더다. 데스크톱 앱은 시험
//! 전용 실행 파일 `pm-fake-manager` 이다(모드·`--version` 줄은 꼬리). 받는 곳은 언제나 기본 받는 곳이다: Unix 는 curl 감싸개가 그 주소를
//! 시험 폴더의 `file://` 거울로 바꾸고(네트워크 0) 받기 호출을 기록한다. Windows 는 curl 을 찾지 못하는 PATH 만 쓴다(받기 사례 없음).
//! 띄운 가짜는 시험이 끝날 때(실패 길 포함) 멈춤 파일과 pid 로 끝낸다. 시험 프로세스 안에서 직접 띄우는 사례는 `pm desktop` 과 같은
//! 환경과 차례(판 확인 뒤 띄우기)로 부른다.

use crate::common;
use crate::engine_support;

use common::{Run, Tmp};
use engine_support::Mirror;
use pm_core::engine_pin::{desktop_binary_name, staged_desktop_binary_name};
#[cfg(unix)]
use pm_core::engine_pin::EngineIdentity;
#[cfg(unix)]
use pm_core::manager_launch_rules::WAIT_FOR_RELEASE;
use pm_core::manager_launch_rules::{manager_asset_name, manager_target, DesktopCopy, ManagerTarget, SEE_LOG};
use pm_core::platform::Os;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
#[cfg(unix)]
use pm_core::sha256::sha256_hex;
use pm_core::ENGINE_REV;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

const MODE_MARK: &str = "\n#pm-fake-manager-mode=";
const VERSION_MARK: &str = "\n#pm-fake-manager-version=";
const STARTED: &str = "fake-manager.started";
const STOP: &str = "fake-manager.stop";
const ADDRESS: &str = "http://127.0.0.1:9/fake";

fn target() -> ManagerTarget {
    manager_target(std::env::consts::OS, std::env::consts::ARCH).expect("시험은 데스크톱 앱 자산이 있는 대상에서 돈다")
}

fn asset_name() -> String {
    manager_asset_name(target())
}

/// 판 `v0.0.1` 의 데스크톱 앱 정체 줄(이 pm 과 다른 빌드).
#[cfg(unix)]
fn old_line() -> String {
    EngineIdentity { version: "v0.0.1".into(), commit: pm_cli::engine_identity().commit }.desktop_line()
}

/// 모드 꼬리(와 있으면 `--version` 줄 꼬리)를 붙인 가짜 데스크톱 앱 바이트.
fn fake(mode: &str, version: Option<&str>) -> Vec<u8> {
    let mut bytes = std::fs::read(env!("CARGO_BIN_EXE_pm-fake-manager")).unwrap();
    bytes.extend(format!("{MODE_MARK}{mode}\n").as_bytes());
    if let Some(line) = version {
        bytes.extend(format!("{VERSION_MARK}{line}\n").as_bytes());
    }
    bytes
}

/// 시험 뿌리 하나 — 시험 설치본(이 pm), 그 옆 데스크톱 앱 자리, 격리 자료 자리, 받기 거울, 작업 폴더.
pub(crate) struct Lab {
    tmp: Tmp,
    #[cfg_attr(not(unix), allow(dead_code))]
    mirror: Mirror,
    pm: PathBuf,
    desktop: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    staged: PathBuf,
    data_root: PathBuf,
    work: PathBuf,
    path: OsString,
    #[cfg_attr(not(unix), allow(dead_code))]
    curl_log: PathBuf,
}

impl Lab {
    /// 받기는 기본 받는 곳을 거울로 바꾼다(Unix). Windows 는 PATH 가 시험 설치 폴더 하나다(curl 없음).
    pub(crate) fn new(tag: &str) -> Lab {
        Lab::with_redirect(tag, true)
    }

    /// `redirect` 가 거짓이면 감싸개가 기본 받는 곳을 바꾸지 않아 받기가 7 로 끝난다(Unix).
    fn with_redirect(tag: &str, redirect: bool) -> Lab {
        let tmp = Tmp::new(tag);
        let pm = common::isolated_install(&tmp.0);
        let dir = pm.parent().unwrap().to_path_buf();
        let mirror = Mirror::new(tmp.0.join("rel"));
        let lab_dir = tmp.0.join("lab");
        std::fs::create_dir_all(&lab_dir).unwrap();
        let work = tmp.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let curl_log = lab_dir.join("curl.log");
        #[cfg(unix)]
        let path = {
            let bin = lab_dir.join("wrap-bin");
            if redirect {
                engine_support::curl_redirect_wrapper(&bin, &curl_log, DEFAULT_RELEASE_BASE, &mirror.url());
            } else {
                engine_support::curl_wrapper(&bin, &curl_log, false);
            }
            engine_support::path_with(&bin)
        };
        #[cfg(not(unix))]
        let path = {
            let _ = redirect;
            std::env::join_paths([common::isolated_install_dir(&tmp.0)]).unwrap()
        };
        let variable = if cfg!(windows) { "LOCALAPPDATA" } else { "XDG_DATA_HOME" };
        let data_home = common::isolated_user_env(&tmp.0).into_iter().find(|(name, _)| *name == variable).unwrap().1;
        let data_root = PathBuf::from(data_home).join("project_manager");
        Lab {
            desktop: dir.join(desktop_binary_name(Os::CURRENT)),
            staged: dir.join(staged_desktop_binary_name(Os::CURRENT)),
            tmp,
            mirror,
            pm,
            data_root,
            work,
            path,
            curl_log,
        }
    }

    #[cfg(unix)]
    fn publish(&self, assets: &[(&str, &[u8])]) {
        self.mirror.publish(Some(ENGINE_REV), assets);
    }

    #[cfg(unix)]
    fn publish_fake(&self, bytes: &[u8]) {
        self.publish(&[(asset_name().as_str(), bytes)]);
    }

    /// 데스크톱 앱 자리에 바이트를 둔다(실행 권한은 명령이 둔다). 그 자리의 쓰기는 자식 프로세스가 한다(`fake_exec` 머리 주석의
    /// ETXTBSY 경합): 이 프로세스는 실행하지 않는 옆 파일에만 쓰고 `cp` 가 실행 권한 없이 옮긴다.
    fn place(&self, bytes: &[u8]) {
        let source = self.tmp.0.join("desktop-bytes");
        std::fs::write(&source, bytes).unwrap();
        common::fake_exec::copy_executable(&source, &self.desktop);
    }

    /// 시험 설치본 `pm desktop <extra…>` — 작업 폴더는 홈이 아닌 시험 폴더.
    pub(crate) fn command_with(&self, extra: &[&str]) -> std::process::Command {
        let mut command = common::hermetic(&self.pm.display().to_string(), &self.tmp);
        command.arg("desktop").args(extra).current_dir(&self.work).env("PATH", &self.path);
        command
    }

    pub(crate) fn command(&self) -> std::process::Command {
        self.command_with(&[])
    }

    pub(crate) fn root(&self) -> &Path {
        &self.tmp.0
    }

    fn run_with(&self, extra: &[&str]) -> Run {
        let output = self.command_with(extra).output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    fn run(&self) -> Run {
        self.run_with(&[])
    }

    fn data(&self) -> PathBuf {
        self.data_root.join("desktop")
    }

    fn log(&self) -> PathBuf {
        self.data().join("desktop.log")
    }

    fn launched(&self) -> String {
        format!("관리자 창을 띄웠다: {ENGINE_REV} ({ADDRESS}, 기록 {})\n", self.log().display())
    }

    #[cfg(unix)]
    fn hint(&self) -> String {
        pm_core::manager_launch_rules::build_hint_line(&self.desktop.display().to_string())
    }

    /// 자료 자리 아래 항목(상대 경로, `/` 로 잇고 폴더는 끝에 `/`).
    fn data_tree(&self) -> Vec<String> {
        // Windows 는 설치 폴더(`…\\project_manager\\bin`)가 자료 자리 안이다. 그 폴더는 `pm_dir_names` 가 따로 본다.
        let install = self.pm.parent().unwrap().strip_prefix(&self.data_root).ok().map(|rel| format!("{}/", rel.to_string_lossy().replace('\\', "/")));
        tree(&self.data_root).into_iter().filter(|rel| install.as_ref().is_none_or(|dir| !rel.starts_with(dir.as_str()))).collect()
    }

    /// 이 pm 폴더의 이름들.
    fn pm_dir_names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.pm.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// 가짜가 적은 pid 들.
    fn started(&self) -> Vec<u32> {
        std::fs::read_to_string(self.data().join(STARTED)).unwrap_or_default().split_whitespace().filter_map(|pid| pid.parse().ok()).collect()
    }

    /// 받기 호출 가운데 `needle` 이 든 줄 수(Unix 만 기록한다).
    #[cfg(unix)]
    fn fetches(&self, needle: &str) -> usize {
        std::fs::read_to_string(&self.curl_log).unwrap_or_default().lines().filter(|line| line.contains(needle)).count()
    }

    #[cfg(unix)]
    fn all_fetches(&self) -> Vec<String> {
        std::fs::read_to_string(&self.curl_log).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

impl Drop for Lab {
    /// 띄운 가짜를 끝낸다: 멈춤 파일을 두고, Unix 는 남은 pid 를 끊는다.
    fn drop(&mut self) {
        let data = self.data();
        if data.is_dir() {
            let _ = std::fs::write(data.join(STOP), "");
        }
        #[cfg(unix)]
        for pid in self.started() {
            let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).output();
        }
        #[cfg(windows)]
        if !self.started().is_empty() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// 폴더 아래 항목(상대 경로, `/` 로 잇고 폴더는 끝에 `/`). 없으면 빈 목록.
fn tree(root: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                found.push(format!("{rel}/"));
                walk(base, &path, found);
            } else {
                found.push(rel);
            }
        }
    }
    let mut found = Vec::new();
    if root.exists() {
        walk(root, root, &mut found);
    }
    found.sort();
    found
}

/// 끝났는가(Linux: `/proc` 에 없거나 좀비). 5초까지 기다린다.
#[cfg(target_os = "linux")]
fn gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => return true,
            Ok(text) if text[text.rfind(')').unwrap() + 2..].starts_with('Z') => return true,
            Ok(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|text| !text[text.rfind(')').unwrap() + 2..].starts_with('Z'))
}

#[cfg(unix)]
fn lines(text: &[String]) -> String {
    text.iter().map(|line| format!("{line}\n")).collect()
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// 인자는 clap 해석 오류 2 이고 이 pm 폴더·자료 자리에 아무것도 쓰지 않는다.
#[test]
fn the_desktop_command_takes_no_arguments() {
    let lab = Lab::new("desk-args");
    let before = lab.pm_dir_names();
    for extra in [&["v1"][..], &["--force"], &["--registry", "x"]] {
        let run = lab.run_with(extra);
        assert_eq!(run.code, 2, "{extra:?} {}", run.err);
    }
    assert_eq!(lab.pm_dir_names(), before);
    assert!(lab.data_tree().is_empty());
}

/// 없으면 기본 받는 곳의 이 판 자산을 받아(sha256·정체 확인) 이 pm 옆에 두고 띄운다. 주소 줄 뒤 곧바로 0 이고 관리자는 산다.
#[cfg(unix)]
#[test]
fn an_absent_desktop_is_fetched_beside_this_pm_and_launched() {
    let lab = Lab::new("desk-fetch");
    let bytes = fake("ready", None);
    lab.publish_fake(&bytes);
    // agy 창에서 부른 것처럼 한다. 앱은 그 창보다 오래 살므로 창의 것을 물려받지 않는다.
    let output = lab.command().env("ANTIGRAVITY_CSRF_TOKEN", "k").env("ANTIGRAVITY_ROOT_CONVERSATION_ID", "c").output().unwrap();
    assert_eq!((output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()), (Some(0), lab.launched().as_str()), "{output:?}");
    assert_eq!(sha256_hex(&std::fs::read(&lab.desktop).unwrap()), sha256_hex(&bytes));
    assert_eq!(mode_of(&lab.desktop), 0o755);
    assert!(!lab.staged.exists());
    assert_eq!(lab.data_tree(), ["desktop/", "desktop/desktop.log", "desktop/fake-manager.started", "install.lock"]);
    let base = format!("{DEFAULT_RELEASE_BASE}/download/{ENGINE_REV}/");
    let fetched = lab.all_fetches();
    assert_eq!(fetched.len(), 2, "{fetched:?}");
    assert!(fetched[0].ends_with(&format!(" {base}SHA256SUMS")), "{fetched:?}");
    assert!(fetched[1].ends_with(&format!(" {base}{}", asset_name())), "{fetched:?}");
    assert!(std::fs::read_to_string(lab.log()).unwrap().starts_with(&format!("관리자 주소: {ADDRESS}\n")));
    #[cfg(target_os = "linux")]
    assert!(lab.started().iter().all(|pid| alive(*pid)), "주소 뒤에도 관리자는 산다");
    #[cfg(target_os = "linux")]
    for pid in lab.started() {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        assert!(!environ.is_empty() && !String::from_utf8_lossy(&environ).contains("ANTIGRAVITY_"), "앱의 환경에 창의 것이 있다");
    }
}

/// 판이 다른 데스크톱 앱(DoD 1)은 받은 것으로 바꾼 뒤 띄운다 — 띄운 것은 받은 파일 하나다.
#[cfg(unix)]
#[test]
fn a_desktop_of_another_build_is_replaced_then_launched() {
    let lab = Lab::new("desk-other");
    lab.place(&fake("ready", Some(&old_line())));
    let bytes = fake("ready-exit", None);
    lab.publish_fake(&bytes);
    let run = lab.run();
    assert_eq!((run.code, run.out.as_str()), (0, lab.launched().as_str()), "{run:?}");
    assert_eq!(std::fs::read(&lab.desktop).unwrap(), bytes);
    assert_eq!(lab.started().len(), 1);
    assert!(!lab.staged.exists());
}

/// 같은 빌드면 받지 않고 띄운다(Windows 는 curl 이 없는 PATH). 홈이 아닌 폴더에서 돌고 그 폴더에 아무것도 쓰지 않는다.
#[test]
fn the_same_build_is_launched_without_fetching() {
    let lab = Lab::new("desk-same");
    let bytes = fake("ready-exit", None);
    lab.place(&bytes);
    let run = lab.run();
    assert_eq!((run.code, run.out.as_str()), (0, lab.launched().as_str()), "{run:?}");
    assert_eq!(std::fs::read(&lab.desktop).unwrap(), bytes);
    assert!(tree(&lab.work).is_empty(), "작업 폴더에 썼다");
    #[cfg(unix)]
    assert!(lab.all_fetches().is_empty(), "같은 빌드인데 받았다");
}

/// sha256 이 다르면 M10 과 1 이고 있던 다른 빌드 파일은 바이트 그대로, 확인 전 이름은 남지 않는다.
#[cfg(unix)]
#[test]
fn a_download_that_differs_from_the_record_keeps_the_old_file() {
    let lab = Lab::new("desk-digest");
    let old = fake("ready-exit", Some(&old_line()));
    lab.place(&old);
    let bytes = fake("ready-exit", None);
    let wrong = "0".repeat(64);
    lab.mirror.publish_with_sums(Some(ENGINE_REV), &[(asset_name().as_str(), &bytes)], &format!("{wrong}  {}\n", asset_name()));
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.out,
        format!(
            "[중단] 받은 파일이 릴리즈 기록과 다르다: {} ({}바이트, sha256:{} / sha256:{wrong})\n  같은 명령을 다시 실행하라.\n",
            asset_name(),
            bytes.len(),
            sha256_hex(&bytes)
        )
    );
    assert_eq!(std::fs::read(&lab.desktop).unwrap(), old);
    assert!(!lab.staged.exists());
    assert!(lab.started().is_empty());
}

/// 릴리즈 없음(M6 과 G1)·자산 줄 없음(M7)·자산 404(M9): 1 이고 자료 자리에는 설치 잠금뿐, 이 pm 폴더는 그대로다.
#[cfg(unix)]
#[test]
fn a_missing_release_or_asset_leaves_the_pm_folder_alone() {
    let lab = Lab::new("desk-norel");
    let before = lab.pm_dir_names();
    let sums_url = format!("{DEFAULT_RELEASE_BASE}/download/{ENGINE_REV}/SHA256SUMS");
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(run.out, format!("[중단] {DEFAULT_RELEASE_BASE} 에 {ENGINE_REV} 릴리즈가 없다 ({sums_url}).\n{}\n", lab.hint()));
    assert_eq!(lab.data_tree(), ["install.lock"]);
    assert_eq!(lab.pm_dir_names(), before);

    lab.publish(&[("pm-desktop-other-x86_64", b"x"), ("pm-x86_64-unknown-linux-musl", b"y")]);
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.out,
        format!("[중단] {ENGINE_REV} 릴리즈에 이 OS 의 관리자 자산 {} 이 없다 (있는 것: pm-desktop-other-x86_64, pm-x86_64-unknown-linux-musl).\n{WAIT_FOR_RELEASE}\n", asset_name())
    );

    let name = asset_name();
    lab.mirror.publish_with_sums(Some(ENGINE_REV), &[], &format!("{}  {name}\n", sha256_hex(b"z")));
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(run.out, format!("[중단] 내려받지 못했다: {DEFAULT_RELEASE_BASE}/download/{ENGINE_REV}/{name} (404)\n{WAIT_FOR_RELEASE}\n"));
    assert_eq!(lab.data_tree(), ["install.lock"]);
    assert_eq!(lab.pm_dir_names(), before, "확인 전 이름을 남기지 않는다");
}

/// 받은 파일이 이 pm 과 다른 빌드면 K11 과 G1, 1 이고 데스크톱 앱 자리·확인 전 이름 모두 없다.
#[cfg(unix)]
#[test]
fn a_downloaded_desktop_of_another_build_is_not_placed() {
    let lab = Lab::new("desk-dl-other");
    lab.publish_fake(&fake("ready-exit", Some(&old_line())));
    let run = lab.run();
    let got = EngineIdentity { version: "v0.0.1".into(), commit: pm_cli::engine_identity().commit };
    let expected = format!("{}\n{}\n", pm_core::manager_launch_rules::other_build_line(&got, &pm_cli::engine_identity()), lab.hint());
    assert_eq!((run.code, run.out.as_str()), (1, expected.as_str()), "{run:?}");
    assert!(!lab.desktop.exists() && !lab.staged.exists());
}

/// 데스크톱 앱 정체 줄을 내지 않는 파일은 K4 와 1 이고 바이트 그대로, 받지 않는다.
#[test]
fn a_file_that_is_not_the_desktop_is_left_alone() {
    let lab = Lab::new("desk-notapp");
    let bytes = fake("ready-exit", Some("hello"));
    lab.place(&bytes);
    let run = lab.run();
    let expected = format!(
        "[중단] {} 이 데스크톱 앱 정체 줄을 내지 않는다 (정체 줄이 아니다: hello). 그 파일을 옮긴 뒤 다시 실행한다.\n",
        lab.desktop.display()
    );
    assert_eq!((run.code, run.out.as_str()), (1, expected.as_str()), "{run:?}");
    assert_eq!(std::fs::read(&lab.desktop).unwrap(), bytes);
    assert!(lab.started().is_empty());
    #[cfg(unix)]
    assert!(lab.all_fetches().is_empty());
}

/// 받기 실패(Unix: 기본 받는 곳 주소가 7, Windows: curl 없음)는 M8 세 줄(셋째는 손으로 둘 데스크톱 앱 자리)과 1, 자료 자리에는 설치
/// 잠금뿐이고 이 pm 폴더는 그대로다.
#[test]
fn a_failed_download_names_the_place_for_a_manual_copy() {
    let lab = Lab::with_redirect("desk-net", false);
    let before = lab.pm_dir_names();
    let run = lab.run();
    let url = format!("{DEFAULT_RELEASE_BASE}/download/{ENGINE_REV}/SHA256SUMS");
    let reason = if cfg!(unix) { "curl 종료 코드 7: " } else { "curl 을 찾지 못했다" };
    let expected = [
        format!("[중단] 내려받지 못했다: {url} ({reason})"),
        "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.".to_string(),
        format!("  네트워크 없이 쓰려면 다른 PC 에서 {} 을 받아 {} 로 두고 같은 명령을 다시 실행하라.", asset_name(), lab.desktop.display()),
    ];
    let shown: Vec<&str> = run.out.lines().collect();
    assert_eq!((run.code, shown), (1, expected.iter().map(String::as_str).collect::<Vec<_>>()), "{run:?}");
    assert_eq!(lab.data_tree(), ["install.lock"]);
    assert_eq!(lab.pm_dir_names(), before);
}

/// 주소 전 rc 3 은 기록 줄 그대로와 3, rc 0 은 M13 과 1, 그 밖의 rc 는 기록 줄과 1(같은 빌드 가짜).
#[test]
fn early_ends_before_the_address_pass_their_lines() {
    let lab = Lab::new("desk-rc3");
    lab.place(&fake("rc 3 [중단] 창을 열 웹뷰가 없다 (가짜).|  sudo apt install -y 가짜-꾸러미", None));
    let run = lab.run();
    assert_eq!((run.code, run.out.as_str()), (3, "[중단] 창을 열 웹뷰가 없다 (가짜).\n  sudo apt install -y 가짜-꾸러미\n  설치한 뒤 다시 부른다.\n"), "{run:?}");
    let lab = Lab::new("desk-early");
    lab.place(&fake("early0", None));
    let run = lab.run();
    assert_eq!((run.code, run.out.clone()), (1, format!("[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {}).\n{SEE_LOG}\n", lab.log().display())), "{run:?}");
    let lab = Lab::new("desk-rc5");
    lab.place(&fake("rc 5", None));
    let run = lab.run();
    assert_eq!((run.code, run.out.clone()), (1, format!("[중단] 관리자가 rc 5 로 끝났다 (기록 {}).\n{SEE_LOG}\n", lab.log().display())), "{run:?}");
}

/// 라이브러리 부족(Linux): 있던 파일은 M15 와 3·바이트 그대로·띄우기 0, 받은 파일은 M15 와 3·자리에 두지 않는다.
#[cfg(target_os = "linux")]
#[test]
fn a_missing_library_prints_the_install_line_and_returns_3() {
    let check = |run: &Run| {
        assert_eq!(run.code, 3, "{run:?}");
        let shown: Vec<&str> = run.out.lines().collect();
        assert!(shown[0].starts_with("[중단] 관리자 앱에 필요한 라이브러리 libwebkit2gtk-4.1.so.0 이 이 PC 에 없다. "), "{run:?}");
        assert!(shown.len() >= 2 && shown[1..].iter().all(|line| line.starts_with("  sudo ") && line.contains(" -y ")), "{run:?}");
    };
    let lab = Lab::new("desk-loader");
    let bytes = fake("loader", None);
    lab.place(&bytes);
    check(&lab.run());
    assert_eq!(std::fs::read(&lab.desktop).unwrap(), bytes);
    assert!(lab.started().is_empty());
    assert!(lab.all_fetches().is_empty());

    let lab = Lab::new("desk-dl-loader");
    lab.publish_fake(&fake("loader", None));
    check(&lab.run());
    assert!(!lab.desktop.exists() && !lab.staged.exists());
}

/// 함께 부른 두 실행은 설치 잠금으로 한 실행씩 돌아 자산을 한 번만 받고 둘 다 띄운다.
#[cfg(unix)]
#[test]
fn runs_started_together_fetch_once_and_each_launch() {
    let lab = Lab::new("desk-together");
    lab.publish_fake(&fake("ready", None));
    let children: Vec<std::process::Child> = (0..2)
        .map(|_| lab.command().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap())
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stdout));
    }
    assert_eq!(lab.started().len(), 2, "둘 다 띄운다");
    assert_eq!(lab.fetches(&format!("/{}", asset_name())), 1, "자산은 한 번만 받는다");
}

/// 주소가 상한 안에 나오지 않으면(`launch_and_wait` 를 짧은 상한으로) M17 과 1 이고 가짜가 남지 않는다.
#[test]
fn no_address_in_time_ends_the_manager() {
    let lab = Lab::new("desk-silent");
    lab.place(&fake("silent", None));
    let places = pm_core::engine_place_rules::PcPlaces {
        install_dir: lab.pm.parent().unwrap().to_path_buf(),
        install: lab.pm.clone(),
        staged: lab.pm.with_extension("new"),
        lock: lab.data_root.join("install.lock"),
        data_root: lab.data_root.clone(),
    };
    let place = pm_infra::manager_launch::place_beside(lab.pm.parent().unwrap(), places, target());
    let env = pm_infra::env::Env::from_pairs(crate::fixture_isolation::child_env(&lab.command(), false));
    let copy = pm_infra::manager_launch::desktop_copy(&place, &pm_cli::engine_identity(), &env, &lab.work, None);
    assert!(matches!(copy, Ok(Some(DesktopCopy::Same))), "{copy:?}");
    let wait = Duration::from_millis(500);
    let result = pm_infra::manager_launch::launch_and_wait(&place, &env, &lab.work, wait, None);
    let pids = lab.started();
    match result {
        Err(pm_infra::manager_launch::ManagerStop::Lines { lines, exit: pm_core::exit::Exit::Rejected }) => {
            assert_eq!(lines, [format!("[중단] 0초 안에 관리자 주소가 나오지 않았다 (기록: {}).", place.log.display()), "  띄운 관리자는 끝냈다.".to_string(), SEE_LOG.to_string()]);
        }
        other => panic!("{other:?}"),
    }
    #[cfg(target_os = "linux")]
    for pid in pids {
        assert!(gone(pid), "끊은 뒤 남은 가짜 {pid}");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = pids;
}

/// 설치 잠금을 기다리는 동안의 Ctrl+C: 다른 프로세스가 `<자료 자리>/install.lock` 을 쥔 동안 SIGINT 를 받으면 M18 첫 줄과 130 이고,
/// 받기·띄우기는 없다.
#[cfg(unix)]
#[test]
fn ctrl_c_while_waiting_for_the_install_lock_ends_with_130() {
    let lab = Lab::new("desk-lock-wait");
    lab.publish_fake(&fake("ready-exit", None));
    std::fs::create_dir_all(&lab.data_root).unwrap();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lab.data_root.join("install.lock")).unwrap();
    lock.lock().unwrap();
    let mut child = lab.command().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let sent = std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let signalled = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if signalled.elapsed() > Duration::from_secs(3) {
            child.kill().unwrap();
            child.wait().unwrap();
            lock.unlock().unwrap();
            panic!("설치 잠금을 기다리는 동안 SIGINT 뒤 끝나지 않았다");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = child.wait_with_output().unwrap();
    lock.unlock().unwrap();
    assert_eq!(
        (status.code(), String::from_utf8_lossy(&output.stdout).into_owned()),
        (Some(130), lines(&pm_core::manager_launch_rules::interrupted_lines(false))),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(lab.started().is_empty(), "잠금을 기다리다 끊긴 실행이 관리자를 띄웠다");
    assert!(lab.all_fetches().is_empty(), "잠금 전에 받았다");
    assert!(!lab.desktop.exists());
}

/// Ctrl+C 가 관리자의 조기 끝과 같은 기다림 간격에 오면 줄은 그대로 내고 종료 코드는 깃발 규칙대로 130 이다. 가짜가 줄을 쓰고 부모
/// `pm` 에 SIGINT 를 보낸 뒤 곧바로 rc 3 으로 끝난다. `pm` 이 그 두 일 사이에 깨어 깃발을 먼저 보면 M18 두 줄이고 그때도 130 이다.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_together_with_an_early_end_keeps_the_lines_and_ends_with_130() {
    let lab = Lab::new("desk-ctrlc-end");
    lab.place(&fake("ctrlc-rc 3 [중단] 가짜 관리자 줄.", None));
    let run = lab.run();
    let interrupted = lines(&pm_core::manager_launch_rules::interrupted_lines(true));
    assert_eq!(run.code, 130, "{run:?}");
    assert!(run.out == "[중단] 가짜 관리자 줄.\n  설치한 뒤 다시 부른다.\n" || run.out == interrupted, "{run:?}");
}

/// Ctrl+C: 주소를 기다리는 `pm` 에 SIGINT 가 오면 M18 두 줄과 130 이고 띄운 관리자는 남지 않는다.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_ends_with_130_and_leaves_no_manager() {
    let lab = Lab::new("desk-ctrlc");
    lab.place(&fake("silent", None));
    let child = lab.command().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while lab.started().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let pids = lab.started();
    assert_eq!(pids.len(), 1, "가짜가 뜨지 않았다");
    let signalled = std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(signalled.success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), lines(&pm_core::manager_launch_rules::interrupted_lines(true)));
    assert!(gone(pids[0]), "Ctrl+C 뒤 남은 가짜");
}

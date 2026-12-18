//! `pm config manager`(T-1159 설계 5·9장, AT-005) — Python `test_pm_config_manager.py`·`test_manager_deps.py` 의 명령 사례(옮김·바꿔 옮김).
//!
//! 받는 곳은 언제나 시험 폴더의 `file://` 릴리즈 거울이다(네트워크 0). Unix 는 curl 감싸개를 PATH 맨 앞에 두어 받기 호출을 기록하고,
//! `file://` 밖 주소는 띄우지 않고 7(연결 실패)로 끝낸다. 관리자는 시험 전용 실행 파일 `pm-fake-manager` 이고(모드는 자산 꼬리),
//! 사용자 자료 폴더 변수(`HOME`·`XDG_DATA_HOME`·`LOCALAPPDATA`)는 시험 폴더 안이다. 띄운 가짜는 시험이 끝날 때(실패 길 포함) 멈춤
//! 파일과 pid 로 끝낸다. Windows 에서는 같은 사례가 실제 WMI 띄우기를 거친다.

use crate::common;
use crate::engine_support;

use common::update_home::{UpdateHome, CONF};
use common::Run;
use engine_support::Mirror;
use pm_core::engine_pin::{render_pin, EnginePin};
use pm_core::manager_launch_rules::{manager_asset_name, manager_target, ManagerTarget};
use pm_core::sha256::sha256_hex;
use pm_core::ENGINE_REV;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TAIL_MARK: &str = "\n#pm-fake-manager-mode=";
const STARTED: &str = "fake-manager.started";
const STOP: &str = "fake-manager.stop";
const ADDRESS: &str = "http://127.0.0.1:9/fake";
const PIN: &str = ".project_manager/engine.pin";

fn target() -> ManagerTarget {
    manager_target(std::env::consts::OS, std::env::consts::ARCH).expect("시험은 관리자 자산이 있는 대상에서 돈다")
}

fn asset_name() -> String {
    manager_asset_name(target())
}

/// 모드 꼬리를 붙인 가짜 관리자 바이트.
fn fake(mode: &str) -> Vec<u8> {
    let mut bytes = std::fs::read(env!("CARGO_BIN_EXE_pm-fake-manager")).unwrap();
    bytes.extend(format!("{TAIL_MARK}{mode}\n").as_bytes());
    bytes
}

/// 시험 홈 하나와 그 릴리즈 거울, 시험 폴더 안 자료 자리.
struct Lab {
    home: UpdateHome,
    mirror: Mirror,
    data_root: PathBuf,
    path: OsString,
    #[cfg_attr(not(unix), allow(dead_code))]
    curl_log: PathBuf,
}

impl Lab {
    /// 판 고정의 받는 곳이 거울 주소인 홈.
    fn new(tag: &str) -> Lab {
        let home = UpdateHome::new(tag, CONF);
        let mirror = Mirror::new(home.tmp.0.join("rel"));
        let lab_dir = home.tmp.0.join("lab");
        std::fs::create_dir_all(&lab_dir).unwrap();
        let curl_log = lab_dir.join("curl.log");
        #[cfg(unix)]
        let path = {
            let bin = lab_dir.join("wrap-bin");
            engine_support::curl_wrapper(&bin, &curl_log, false);
            engine_support::path_with(&bin)
        };
        #[cfg(not(unix))]
        let path = std::env::join_paths(common::harness_free_path()).unwrap();
        let variable = if cfg!(windows) { "LOCALAPPDATA" } else { "XDG_DATA_HOME" };
        let data_home = common::isolated_user_env(&home.tmp.0).into_iter().find(|(name, _)| *name == variable).unwrap().1;
        let data_root = PathBuf::from(data_home).join("project_manager").join("manager");
        let lab = Lab { home, mirror, data_root, path, curl_log };
        lab.set_release(&lab.mirror.url());
        lab
    }

    /// 판 고정의 받는 곳(`release=`)을 바꾼다.
    fn set_release(&self, release: &str) {
        let identity = pm_cli::engine_identity();
        let pin = EnginePin { version: identity.version, commit: identity.commit.clone(), release: release.to_string(), shipped: identity.commit };
        std::fs::write(self.home.path(PIN), render_pin(&pin)).unwrap();
    }

    fn publish(&self, assets: &[(&str, &[u8])]) {
        self.mirror.publish(Some(ENGINE_REV), assets);
    }

    fn publish_fake(&self, mode: &str) {
        let bytes = fake(mode);
        self.publish(&[(asset_name().as_str(), &bytes)]);
    }

    fn command(&self) -> std::process::Command {
        let mut command = self.home.command(&["config", "manager"]);
        command.env("PATH", &self.path);
        command
    }

    fn run(&self) -> Run {
        let output = self.command().output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    fn version_dir(&self) -> PathBuf {
        self.data_root.join(ENGINE_REV)
    }

    fn log(&self) -> PathBuf {
        self.version_dir().join("manager.log")
    }

    /// 자료 자리 아래 항목(상대 경로, `/` 로 잇고 폴더는 끝에 `/`).
    fn tree(&self) -> Vec<String> {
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
        if self.data_root.exists() {
            walk(&self.data_root, &self.data_root, &mut found);
        }
        found.sort();
        found
    }

    /// 가짜가 적은 pid 들.
    fn started(&self) -> Vec<u32> {
        std::fs::read_to_string(self.version_dir().join(STARTED)).unwrap_or_default().split_whitespace().filter_map(|pid| pid.parse().ok()).collect()
    }

    /// 받기 호출 가운데 `needle` 이 든 줄 수(Unix 만 기록한다).
    #[cfg(unix)]
    fn fetches(&self, needle: &str) -> usize {
        std::fs::read_to_string(&self.curl_log).unwrap_or_default().lines().filter(|line| line.contains(needle)).count()
    }
}

impl Drop for Lab {
    /// 띄운 가짜를 끝낸다: 멈춤 파일을 두고, Unix 는 남은 pid 를 끊는다.
    fn drop(&mut self) {
        let version_dir = self.version_dir();
        if version_dir.is_dir() {
            let _ = std::fs::write(version_dir.join(STOP), "");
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
    !gone_now(pid)
}

#[cfg(target_os = "linux")]
fn gone_now(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |text| text[text.rfind(')').unwrap() + 2..].starts_with('Z'))
}

#[cfg(unix)]
fn lines(text: &[String]) -> String {
    text.iter().map(|line| format!("{line}\n")).collect()
}

/// Python `test_manager_subcommand_takes_no_arguments`: 인자는 clap 해석 오류 2, 자료 자리에 아무것도 쓰지 않는다.
#[test]
fn the_manager_subcommand_takes_no_arguments() {
    let lab = Lab::new("cm-args");
    for extra in [&["v1"][..], &["--force"], &["--registry", "x"]] {
        let mut args = vec!["config", "manager"];
        args.extend(extra);
        let run = lab.home.pm(&args);
        assert_eq!(run.code, 2, "{extra:?} {}", run.err);
    }
    assert!(lab.tree().is_empty());
}

/// Python `test_manager_fetches_checks_unpacks_and_launches`(바꿔 옮김: 풀기 없음, `SHA256SUMS`)·
/// `test_manager_returns_right_after_the_address_line_and_the_window_keeps_running`: 받고 확인해 놓고 띄우며, 주소 줄 뒤 곧바로 0 이고
/// 관리자는 산다. 성공 뒤 자료 자리 트리(잠금, 자산, `pm` 사본, 기록)와 `pm` 사본 바이트(U2 A).
#[test]
fn the_manager_is_fetched_checked_and_launched() {
    let lab = Lab::new("cm-ready");
    lab.publish_fake("ready");
    let started = Instant::now();
    let run = lab.run();
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.out, format!("관리자 창을 띄웠다: {ENGINE_REV} ({ADDRESS}, 기록 {})\n", lab.log().display()));
    assert!(started.elapsed() < Duration::from_secs(60), "주소 줄 뒤 기다리지 않는다");
    let name = asset_name();
    let pm_copy = target().pm_copy_name();
    let mut want = vec![
        format!("{ENGINE_REV}.lock"),
        format!("{ENGINE_REV}/"),
        format!("{ENGINE_REV}/{name}"),
        format!("{ENGINE_REV}/{STARTED}"),
        format!("{ENGINE_REV}/manager.log"),
        format!("{ENGINE_REV}/{pm_copy}"),
    ];
    want.sort();
    assert_eq!(lab.tree(), want);
    assert_eq!(sha256_hex(&std::fs::read(lab.version_dir().join(&name)).unwrap()), sha256_hex(&fake("ready")));
    assert_eq!(std::fs::read(lab.version_dir().join(pm_copy)).unwrap(), std::fs::read(env!("CARGO_BIN_EXE_pm")).unwrap());
    assert!(std::fs::read_to_string(lab.log()).unwrap().starts_with(&format!("관리자 주소: {ADDRESS}\n")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(lab.version_dir().join(&name)).unwrap().permissions().mode() & 0o777, 0o755);
    }
    #[cfg(target_os = "linux")]
    assert!(lab.started().iter().all(|pid| alive(*pid)), "주소 뒤에도 관리자는 산다");
}

/// Python `test_manager_uses_the_version_already_in_place_without_network`: 판 폴더에 자산이 있으면 받지 않는다(거울을 지워도 뜬다).
#[test]
fn the_version_in_place_is_used_without_network() {
    let lab = Lab::new("cm-rerun");
    lab.publish_fake("ready-exit");
    assert_eq!(lab.run().code, 0);
    std::fs::remove_dir_all(&lab.mirror.root).unwrap();
    lab.set_release("");
    let run = lab.run();
    assert_eq!(run.code, 0, "{run:?}");
    #[cfg(unix)]
    assert_eq!(lab.fetches("file://"), 2, "처음 실행의 SHA256SUMS·자산 둘뿐이다");
}

/// Python `test_manager_keeps_nothing_in_place_when_the_download_differs_from_the_record`(바꿔 옮김: `SHA256SUMS` sha256): M10 과 1,
/// 남는 것은 잠금뿐(받는 중 파일 지움, 판 폴더 없음). 다음 실행이 다시 받는다.
#[test]
fn a_download_that_differs_from_the_record_leaves_only_the_lock() {
    let lab = Lab::new("cm-digest");
    let bytes = fake("ready-exit");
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
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);
    lab.publish_fake("ready-exit");
    assert_eq!(lab.run().code, 0);
}

/// Python `test_manager_stops_when_the_version_has_no_release`(바꿔 옮김: `SHA256SUMS` 주소)·`test_manager_stops_when_the_release_has_no_asset_for_this_os`
/// (바꿔 옮김: 있는 것은 `SHA256SUMS` 이름들)와 자산 404: 잠금만 남는다.
#[test]
fn a_missing_release_or_asset_leaves_only_the_lock() {
    let lab = Lab::new("cm-norel");
    let sums_url = format!("{}/download/{ENGINE_REV}/SHA256SUMS", lab.mirror.url());
    let run = lab.run();
    assert_eq!((run.code, run.out.as_str()), (1, format!("[중단] {} 에 {ENGINE_REV} 릴리즈가 없다 ({sums_url}).\n", lab.mirror.url()).as_str()), "{run:?}");
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);

    lab.publish(&[("pm-manager-other-x86_64", b"x"), ("pm-x86_64-unknown-linux-musl", b"y")]);
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.out,
        format!("[중단] {ENGINE_REV} 릴리즈에 이 OS 의 관리자 자산 {} 이 없다 (있는 것: pm-manager-other-x86_64, pm-x86_64-unknown-linux-musl).\n", asset_name())
    );
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);

    let name = asset_name();
    let sums = format!("{}  {name}\n", sha256_hex(b"z"));
    lab.mirror.publish_with_sums(Some(ENGINE_REV), &[], &sums);
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(run.out, format!("[중단] 내려받지 못했다: {}/download/{ENGINE_REV}/{name} (404)\n", lab.mirror.url()));
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")], "받는 중 파일을 남기지 않는다");
}

/// Python `test_manager_command_prints_the_chain_stop_and_returns_1`(바꿔 옮김: 받는 곳은 판 고정 `release=` 뿐이다): 개발 판 고정이면
/// 받지 않고 1.
#[test]
fn a_development_pin_has_nowhere_to_fetch_from() {
    let lab = Lab::new("cm-nobase");
    lab.set_release("");
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.out,
        format!(
            "[중단] 판 고정에 받을 곳이 없다(개발 판 고정) — pm-config upstream set <릴리즈 주소> 로 정하거나 다른 PC 에서 {} 을 받아 {} 에 둔다\n",
            asset_name(),
            lab.version_dir().display()
        )
    );
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);
}

/// Python `test_manager_stops_when_the_network_refuses`(바꿔 옮김: curl 연결 실패): M8 세 줄(셋째는 네트워크 없이 둘 자리)과 1.
#[cfg(unix)]
#[test]
fn a_refused_network_names_the_place_for_a_manual_copy() {
    let lab = Lab::new("cm-net");
    lab.set_release("https://example.invalid/o/project_manager/releases");
    let run = lab.run();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.out,
        lines(&[
            format!("[중단] 내려받지 못했다: https://example.invalid/o/project_manager/releases/download/{ENGINE_REV}/SHA256SUMS (curl 종료 코드 7: )"),
            "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.".to_string(),
            format!("  네트워크 없이 쓰려면 다른 PC 에서 {} 을 받아 {} 에 두고 같은 명령을 다시 실행하라.", asset_name(), lab.version_dir().display()),
        ])
    );
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);
}

/// Python `test_manager_passes_the_managers_rc_3_and_its_output_through`·`test_windows_launch_passes_the_end_before_the_address_through`:
/// 주소 전 rc 3 은 기록 줄 그대로와 3.
#[test]
fn the_managers_rc_3_and_its_lines_pass_through() {
    let lab = Lab::new("cm-rc3");
    lab.publish_fake("rc 3 [중단] 창을 열 웹뷰가 없다 (가짜).|  sudo apt install -y 가짜-꾸러미");
    let run = lab.run();
    assert_eq!((run.code, run.out.as_str()), (3, "[중단] 창을 열 웹뷰가 없다 (가짜).\n  sudo apt install -y 가짜-꾸러미\n"), "{run:?}");
}

/// Python `test_manager_reports_rc_1_when_the_manager_ends_with_rc_0_before_the_address`·`test_windows_launch_keeps_the_rc_of_a_manager_that_ends_at_once`
/// (바꿔 옮김: 그 밖의 rc 는 기록 줄과 1).
#[test]
fn an_early_end_before_the_address_is_rc_1() {
    let lab = Lab::new("cm-early");
    lab.publish_fake("early0");
    let run = lab.run();
    assert_eq!(
        (run.code, run.out.clone()),
        (1, format!("[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {}).\n", lab.log().display())),
        "{run:?}"
    );
    let lab = Lab::new("cm-rc5");
    lab.publish_fake("rc 5");
    let run = lab.run();
    assert_eq!((run.code, run.out.clone()), (1, format!("[중단] 관리자가 rc 5 로 끝났다 (기록 {}).\n", lab.log().display())), "{run:?}");
}

/// Python `test_a_missing_gtk_webkit_prints_the_install_line_of_this_family_and_stops`(바꿔 옮김: 로더 줄과 rc 127 → 런타임 꾸러미 한
/// 줄과 3).
#[cfg(target_os = "linux")]
#[test]
fn a_missing_library_prints_the_install_line_and_returns_3() {
    let lab = Lab::new("cm-loader");
    lab.publish_fake("loader");
    let run = lab.run();
    assert_eq!(run.code, 3, "{run:?}");
    let shown: Vec<&str> = run.out.lines().collect();
    assert!(shown[0].starts_with("[중단] 관리자 앱에 필요한 라이브러리 libwebkit2gtk-4.1.so.0 이 이 PC 에 없다. "), "{run:?}");
    assert!(shown.len() >= 2 && shown[1..].iter().all(|line| line.starts_with("  sudo ") && line.contains(" -y ")), "{run:?}");
}

/// Python `test_manager_runs_started_together_fetch_once_and_each_launch`·`test_windows_launch_runs_again_while_the_first_manager_is_up`:
/// 함께 부른 두 실행은 판 잠금으로 한 실행씩 돌아 자산을 한 번만 받고 둘 다 띄운다.
#[test]
fn runs_started_together_fetch_once_and_each_launch() {
    let lab = Lab::new("cm-together");
    lab.publish_fake("ready");
    let children: Vec<std::process::Child> = (0..2)
        .map(|_| lab.command().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap())
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stdout));
    }
    assert_eq!(lab.started().len(), 2, "둘 다 띄운다");
    #[cfg(unix)]
    assert_eq!(lab.fetches(&format!("/{}", asset_name())), 1, "자산은 한 번만 받는다");
}

/// Python `test_manager_stops_when_no_address_comes_in_time`·`test_windows_launch_stops_when_no_address_comes_in_time`(바꿔 옮김: 띄운
/// 관리자를 끊는다, D11): 상한을 짧게 준 `launch_and_wait` 는 M17 과 1 이고 가짜가 남지 않는다.
#[test]
fn no_address_in_time_ends_the_manager() {
    let tmp = common::Tmp::new("cm-silent");
    let place = pm_infra::manager_launch::place_under(tmp.0.join("data"), ENGINE_REV, target());
    std::fs::create_dir_all(&place.version_dir).unwrap();
    common::fake_exec::write_executable(&place.asset, fake("silent"));
    let wait = Duration::from_millis(500);
    let result = pm_infra::manager_launch::launch_and_wait(&place, &common::engine_env(&tmp), &tmp.0, wait, None);
    let pids: Vec<u32> = std::fs::read_to_string(place.version_dir.join(STARTED)).unwrap_or_default().split_whitespace().filter_map(|pid| pid.parse().ok()).collect();
    match result {
        Err(pm_infra::manager_launch::ManagerStop::Lines { lines, exit: pm_core::exit::Exit::Rejected }) => {
            assert_eq!(lines, [format!("[중단] 0초 안에 관리자 주소가 나오지 않았다 (기록: {}).", place.log.display()), "  띄운 관리자는 끝냈다.".to_string()]);
        }
        other => {
            let _ = std::fs::write(place.version_dir.join(STOP), "");
            panic!("{other:?}");
        }
    }
    #[cfg(target_os = "linux")]
    for pid in pids {
        assert!(gone(pid), "끊은 뒤 남은 가짜 {pid}");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = pids;
}

/// 판 잠금을 기다리는 동안의 Ctrl+C(`update_lock_wait.rs` 꼴): 다른 프로세스가 `<자료 자리>/<판>.lock` 을 쥔 동안 SIGINT 를 받으면
/// 잠금을 기다리지 않고 M18 첫 줄과 130 이고, 받기·띄우기는 없다.
#[cfg(unix)]
#[test]
fn ctrl_c_while_waiting_for_the_version_lock_ends_with_130() {
    let lab = Lab::new("cm-lock-wait");
    lab.publish_fake("ready-exit");
    std::fs::create_dir_all(&lab.data_root).unwrap();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lab.data_root.join(format!("{ENGINE_REV}.lock"))).unwrap();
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
            panic!("판 잠금을 기다리는 동안 SIGINT 뒤 끝나지 않았다");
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
    assert_eq!(lab.fetches(&format!("/{}", asset_name())), 0, "잠금 전에 받았다");
    assert_eq!(lab.tree(), [format!("{ENGINE_REV}.lock")]);
}

/// Ctrl+C 가 관리자의 조기 끝과 같은 기다림 간격에 오면(끝 판정이 깃발보다 먼저라 멈춤은 관리자 줄) 줄은 그대로 내고 종료 코드는
/// 깃발 규칙대로 130 이다(`run_manager` 의 깃발 → 130). 가짜가 줄을 쓰고 부모 `pm` 에 SIGINT 를 보낸 뒤 곧바로 rc 3 으로 끝난다.
/// `pm` 이 그 두 일 사이에 깨어 깃발을 먼저 보면(수 마이크로초 창) M18 두 줄이고 그때도 130 이다.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_together_with_an_early_end_keeps_the_lines_and_ends_with_130() {
    let lab = Lab::new("cm-ctrlc-end");
    lab.publish_fake("ctrlc-rc 3 [중단] 가짜 관리자 줄.");
    let run = lab.run();
    let interrupted = lines(&pm_core::manager_launch_rules::interrupted_lines(true));
    assert_eq!(run.code, 130, "{run:?}");
    assert!(run.out == "[중단] 가짜 관리자 줄.\n" || run.out == interrupted, "{run:?}");
}

/// Ctrl+C(D11): 주소를 기다리는 `pm` 에 SIGINT 가 오면 M18 두 줄과 130 이고 띄운 관리자는 남지 않는다.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_ends_with_130_and_leaves_no_manager() {
    let lab = Lab::new("cm-ctrlc");
    lab.publish_fake("silent");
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

//! 진입 스크립트 본문을 실제로 돌린다(R6-07 설계 9장, AT-007). 본문은 실행 파일 안 틀(`pm_infra::entry_script`)에서 그린 바이트 그대로다.
//!
//! Unix 는 `sh`(이 PC 는 dash)·`dash`·`bash` 로 설계 2장 실측 4 의 17사례를 돈다: 첫 실행 받기(인자 빈칸·한글), 둘째 실행 받기 없음, 종료
//! 코드 전달, 판 다름이면 다시 받기, 거절 여덟(없는 판, sha256 다름, 받은 정체 다름, 판 고정 없음, http 받는 곳, SHA256SUMS 줄 없음·둘,
//! 빈 받는 곳)과 남는 파일 0, 모르는 키·CRLF 판 고정 받음, `pm-update.sh` 의 바로 넘김과 받기, `exec` 로 같은 pid, 받는 중 Ctrl+C 130.
//! 판 고정 줄과 홈 경로의 따옴표·`$(…)`·`%`·`!`·`&` 가 명령으로 실행되지 않음도 돌려 본다. Windows 는 `cmd.exe /d /c` 로 받기·맞음·
//! sha256 다름·판 고정 없음·빈칸 경로와 인자·종료 코드를 본다(실행은 VM 에서). 받는 곳은 언제나 시험 폴더의 `file://` 거울이다
//! (http 사례는 curl `--proto` 가 연결 전에 거절한다).

use crate::common;
use crate::engine_support;

use common::Tmp;
#[cfg(windows)]
use engine_support::file_url;
use engine_support::{asset, fake_pm, identity, Mirror};
use pm_core::engine_pin::EngineIdentity;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

/// 진입 스크립트 넷과 판 고정을 둔 홈.
fn make_home(root: &Path, pinned: &EngineIdentity, release: &str) {
    std::fs::create_dir_all(root.join(".project_manager")).unwrap();
    std::fs::write(root.join(".project_manager").join("engine.pin"), format!("version={}\ncommit={}\nrelease={release}\nshipped={}\n", pinned.version, pinned.commit, pinned.commit)).unwrap();
    for (name, bytes, executable) in pm_infra::entry_script::shipped_entries() {
        let path = root.join(name);
        std::fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _ = executable;
    }
}

fn bin_names(home: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(home.join(".project_manager").join("bin"))
        .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

#[derive(Debug)]
struct Outcome {
    code: Option<i32>,
    err: String,
    /// 가짜 pm 이 받은 인자(실행마다 한 줄).
    calls: Vec<Vec<String>>,
}

#[test]
fn entry_scripts_run_end_to_end() {
    let tmp = Tmp::new("entry-run");
    #[cfg(unix)]
    {
        let shells: Vec<PathBuf> = ["sh", "dash", "bash"].iter().filter_map(|name| engine_support::which(name)).collect();
        assert!(!shells.is_empty());
        for (index, shell) in shells.iter().enumerate() {
            unix_cases(&tmp, &tmp.0.join(format!("s{index}")), shell);
        }
    }
    #[cfg(windows)]
    windows_cases(&tmp);
}

#[cfg(unix)]
fn unix_cases(tmp: &Tmp, dir: &Path, shell: &Path) {
    use std::time::{Duration, Instant};
    let pinned = identity("v2.0.0", '0');
    let other = identity("v1.9.9", '8');
    let asset = asset();
    let curl_log = dir.join("curl.log");
    let wrap = dir.join("wrap");
    engine_support::curl_wrapper(&wrap, &curl_log, false);
    let path = engine_support::path_with(&wrap);
    let fake_log = dir.join("fake.log");
    let rel = Mirror::new(dir.join("rel"));
    let pinned_bytes = fake_pm(&pinned);
    rel.publish(Some("v2.0.0"), &[(asset, &pinned_bytes)]);

    let run_with = |home: &Path, script: &str, args: &[&str], path: &std::ffi::OsStr, extra: &[(&str, &str)]| -> Outcome {
        let _ = std::fs::remove_file(&fake_log);
        let mut cmd = common::hermetic(shell.to_str().unwrap(), tmp);
        cmd.arg(home.join(script)).args(args).env("PATH", path).env("PM_FAKE_LOG", &fake_log).current_dir(dir);
        for (key, value) in extra {
            cmd.env(key, value);
        }
        let output = cmd.output().unwrap();
        let log = std::fs::read_to_string(&fake_log).unwrap_or_default();
        let calls = log.lines().map(|line| line.split(" args=").nth(1).unwrap_or_default().split('\u{1f}').map(str::to_string).collect()).collect();
        Outcome { code: output.status.code(), err: String::from_utf8_lossy(&output.stderr).into_owned(), calls }
    };
    let run = |home: &Path, script: &str, args: &[&str]| run_with(home, script, args, &path, &[]);
    let curl_calls = || std::fs::read_to_string(&curl_log).map(|text| text.lines().count()).unwrap_or(0);
    let reset_curl = || std::fs::write(&curl_log, "").unwrap();
    let refused = |outcome: &Outcome, prefix: &str| {
        assert_eq!(outcome.code, Some(1), "{shell:?} {outcome:?}");
        // curl 이 자기 오류 줄을 먼저 낼 수 있다 — 스크립트의 거절 줄은 그 뒤 한 줄이다.
        assert!(outcome.err.lines().any(|line| line.starts_with(prefix)), "{shell:?} {prefix}\n{outcome:?}");
        assert!(outcome.calls.is_empty(), "{outcome:?}");
    };

    // 1·2·3: 첫 실행은 받아서 넘기고(인자 빈칸·한글 그대로), 둘째는 받지 않으며, pm 의 종료 코드를 그대로 낸다.
    let home = dir.join("home a");
    make_home(&home, &pinned, &rel.url());
    reset_curl();
    let first = run(&home, "pm-config.sh", &["status", "two words", "한글"]);
    assert_eq!(first.code, Some(0), "{shell:?} {first:?}");
    let home_text = home.display().to_string();
    assert_eq!(first.calls, [vec!["--home", &home_text, "config", "status", "two words", "한글"]]);
    assert_eq!(curl_calls(), 2);
    assert_eq!(bin_names(&home), ["pm"]);
    assert_eq!(std::fs::read(home.join(".project_manager/bin/pm")).unwrap(), pinned_bytes);
    reset_curl();
    assert_eq!(run(&home, "pm-config.sh", &["status"]).code, Some(0));
    assert_eq!(curl_calls(), 0);
    assert_eq!(run_with(&home, "pm-config.sh", &["x"], &path, &[("PM_FAKE_RC", "3")]).code, Some(3));
    // 16: exec — 스크립트 프로세스가 곧 pm 프로세스다.
    let _ = std::fs::remove_file(&fake_log);
    let child = common::hermetic(shell.to_str().unwrap(), tmp)
        .arg(home.join("pm-config.sh"))
        .arg("status")
        .env("PATH", &path)
        .env("PM_FAKE_LOG", &fake_log)
        .spawn()
        .unwrap();
    let script_pid = child.id();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let logged: u32 = std::fs::read_to_string(&fake_log).unwrap().trim_start_matches("pid=").split(' ').next().unwrap().parse().unwrap();
    assert_eq!(logged, script_pid);

    // 4: 판이 다른 실행 파일이면 고정 판을 다시 받는다.
    std::fs::write(home.join(".project_manager/bin/pm"), fake_pm(&other)).unwrap();
    reset_curl();
    assert_eq!(run(&home, "pm-config.sh", &["status"]).code, Some(0));
    assert_eq!(curl_calls(), 2);
    assert_eq!(std::fs::read(home.join(".project_manager/bin/pm")).unwrap(), pinned_bytes);

    // 5~8, 10~13: 거절은 1 이고 bin 에 남는 파일이 없다.
    let fresh = |name: &str, pin: &EngineIdentity, release: &str| -> PathBuf {
        let home = dir.join(name);
        make_home(&home, pin, release);
        home
    };
    let h5 = fresh("h5", &identity("v9.9.9", '0'), &rel.url());
    refused(&run(&h5, "pm-config.sh", &["status"]), &format!("[중단] 받지 못했다: {}/download/v9.9.9/SHA256SUMS (curl 종료 코드 37)", rel.url()));
    assert_eq!(bin_names(&h5), Vec::<String>::new());
    let rel6 = Mirror::new(dir.join("rel6"));
    let mut junk = pinned_bytes.clone();
    rel6.publish(Some("v2.0.0"), &[(asset, &pinned_bytes)]);
    junk.extend(b"junk\n");
    std::fs::write(rel6.root.join("download/v2.0.0").join(asset), &junk).unwrap();
    let h6 = fresh("h6", &pinned, &rel6.url());
    refused(&run(&h6, "pm-config.sh", &["status"]), &format!("[중단] 받은 {asset} 의 sha256("));
    assert_eq!(bin_names(&h6), Vec::<String>::new());
    let rel7 = Mirror::new(dir.join("rel7"));
    rel7.publish(Some("v2.0.0"), &[(asset, &fake_pm(&other))]);
    let h7 = fresh("h7", &pinned, &rel7.url());
    refused(&run(&h7, "pm-config.sh", &["status"]), &format!("[중단] 받은 실행 파일이 고정 판과 다르다(받은 것: {}, 고정: {})", other.version_line(), pinned.version_line()));
    assert_eq!(bin_names(&h7), Vec::<String>::new());
    let h8 = fresh("h8", &pinned, &rel.url());
    std::fs::remove_file(h8.join(".project_manager/engine.pin")).unwrap();
    refused(&run(&h8, "pm-config.sh", &["status"]), &format!("[중단] 판 고정 파일이 없다: {}/.project_manager/engine.pin", h8.display()));
    // 10: http 받는 곳 — 받기 전에 판 고정 꼴 틀림으로 거절한다(T-1162, curl 0회).
    let bad_release = |home: &Path, release: &str| format!("[중단] 판 고정 파일 꼴이 틀렸다: {}/.project_manager/engine.pin (release 값 '{release}' 이 맞지 않는다", home.display());
    let h10 = fresh("h10", &pinned, "http://127.0.0.1:9/rel");
    reset_curl();
    refused(&run(&h10, "pm-config.sh", &["status"]), &bad_release(&h10, "http://127.0.0.1:9/rel"));
    assert_eq!(curl_calls(), 0);
    assert_eq!(bin_names(&h10), Vec::<String>::new());
    // T-1162(F-003): `-` 로 시작하는 받는 곳(`-K<파일>` — 고치기 전에는 curl 이 그 파일을 설정으로 읽어 표식 파일을 썼다), 끝 `/`,
    // `$(…)` 든 값은 curl 을 띄우지 않고 1 이다. 표식 파일이 생기지 않고 bin 에 남는 파일이 없다.
    let k_marker = dir.join("k-marker");
    let k_conf = dir.join("k-conf");
    let k_file = ["download", "v2.0.0", "SHA256SUMS"].iter().fold(k_conf.clone(), |path, part| path.join(part));
    std::fs::create_dir_all(k_file.parent().unwrap()).unwrap();
    // curl 은 명령줄의 `--output` 을 첫 주소에 붙이므로 설정의 둘째 주소가 설정의 `output`(표식 파일)으로 받는다.
    std::fs::write(&k_file, format!("url = \"file://{0}\"\nurl = \"file://{0}\"\noutput = \"{1}\"\n", k_file.display(), k_marker.display())).unwrap();
    let dollar_marker = dir.join("dollar-marker");
    for (index, release) in [format!("-K{}", k_conf.display()), format!("{}/", rel.url()), format!("{}$(touch {})", rel.url(), dollar_marker.display())].iter().enumerate() {
        let home = fresh(&format!("hr{index}"), &pinned, release);
        reset_curl();
        refused(&run(&home, "pm-config.sh", &["status"]), &bad_release(&home, release));
        assert_eq!(curl_calls(), 0, "{release}");
        assert_eq!(bin_names(&home), Vec::<String>::new(), "{release}");
    }
    assert!(!k_marker.exists() && !dollar_marker.exists(), "받는 곳 값이 curl 옵션이나 명령이 됐다");
    let rel11 = Mirror::new(dir.join("rel11"));
    rel11.publish_with_sums(Some("v2.0.0"), &[(asset, &pinned_bytes)], "");
    let h11 = fresh("h11", &pinned, &rel11.url());
    refused(&run(&h11, "pm-config.sh", &["status"]), &format!("[중단] SHA256SUMS 에 {asset} 줄이 하나가 아니다"));
    let rel12 = Mirror::new(dir.join("rel12"));
    let line = format!("{}  {asset}\n", pm_core::sha256::sha256_hex(&pinned_bytes));
    rel12.publish_with_sums(Some("v2.0.0"), &[(asset, &pinned_bytes)], &format!("{line}{line}"));
    let h12 = fresh("h12", &pinned, &rel12.url());
    refused(&run(&h12, "pm-config.sh", &["status"]), &format!("[중단] SHA256SUMS 에 {asset} 줄이 하나가 아니다"));
    assert_eq!(bin_names(&h12), Vec::<String>::new());
    let h13 = fresh("h13", &pinned, "");
    refused(&run(&h13, "pm-config.sh", &["status"]), "[중단] 판 고정에 받을 곳(release)이 없다(개발 판 고정)");

    // 9: 모르는 키와 CRLF 판 고정은 받는다.
    let h9 = fresh("h9", &pinned, &rel.url());
    let pin = std::fs::read_to_string(h9.join(".project_manager/engine.pin")).unwrap();
    std::fs::write(h9.join(".project_manager/engine.pin"), format!("{pin}future=1\n").replace('\n', "\r\n")).unwrap();
    assert_eq!(run(&h9, "pm-config.sh", &["status"]).code, Some(0));

    // 14·15: pm-update.sh 는 실행 파일이 있으면 판 고정도 보지 않고 바로 넘기고, 없으면 먼저 받는다.
    let h14 = fresh("h14", &pinned, &rel.url());
    std::fs::create_dir_all(h14.join(".project_manager/bin")).unwrap();
    let stale = h14.join(".project_manager/bin/pm");
    common::fake_exec::write_executable(&stale, fake_pm(&other));
    std::fs::remove_file(h14.join(".project_manager/engine.pin")).unwrap();
    reset_curl();
    let direct = run(&h14, "pm-update.sh", &["--to", "v2.0.0"]);
    assert_eq!(direct.calls, [vec!["--home".to_string(), h14.display().to_string(), "update".into(), "--to".into(), "v2.0.0".into()]], "{direct:?}");
    assert_eq!(curl_calls(), 0);
    let h15 = fresh("h15", &pinned, &rel.url());
    reset_curl();
    let fetched = run(&h15, "pm-update.sh", &["--finish"]);
    assert_eq!(fetched.code, Some(0), "{fetched:?}");
    assert_eq!(curl_calls(), 2);

    // 판 고정 줄·홈 경로의 따옴표·`$(…)`·`%`·`!`·`&` 는 명령으로 실행되지 않는다.
    let marker = dir.join("injected");
    let nasty = dir.join(format!("q'\"$(touch {0})`touch {0}` %x% !y! & z", marker.display()));
    make_home(&nasty, &pinned, &rel.url());
    let quoted = run(&nasty, "pm-config.sh", &["$(touch x)", "a&b"]);
    assert_eq!(quoted.code, Some(0), "{quoted:?}");
    assert_eq!(quoted.calls[0][1], nasty.display().to_string());
    assert_eq!(quoted.calls[0][2..], ["config", "$(touch x)", "a&b"]);
    let evil = fresh("evil", &pinned, &rel.url());
    let payload = format!("$(touch {0})`touch {0}`;touch {0}", marker.display());
    std::fs::write(evil.join(".project_manager/engine.pin"), format!("version=v2.0.0{payload}\ncommit={}{payload}\nrelease={}{payload}\n", pinned.commit, rel.url())).unwrap();
    let outcome = run(&evil, "pm-config.sh", &["status"]);
    assert_eq!(outcome.code, Some(1), "{outcome:?}");
    assert!(!marker.exists(), "판 고정 값이나 홈 경로가 명령으로 실행됐다");
    assert!(!dir.join("x").exists());

    // 17: 받는 중 Ctrl+C(프로세스 그룹) — 130, 받다 만 파일 0.
    let slow = dir.join("slow");
    engine_support::curl_wrapper(&slow, &dir.join("slow.log"), true);
    let h17 = fresh("h17", &pinned, &rel.url());
    let mut cmd = common::hermetic(shell.to_str().unwrap(), tmp);
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.arg(h17.join("pm-config.sh")).arg("status").env("PATH", engine_support::path_with(&slow)).spawn().unwrap();
    let started = Instant::now();
    while !dir.join("slow.log").exists() {
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(Command::new("kill").args(["-INT", "--", &format!("-{}", child.id())]).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(130), "{shell:?}");
    assert_eq!(bin_names(&h17), Vec::<String>::new());
}

/// Windows: `cmd.exe /d /c <홈>\pm-config.cmd` — 받기(`curl.exe`·`certutil`), 맞음, sha256 다름, 판 고정 없음, 빈칸 경로와 인자, 종료 코드.
#[cfg(windows)]
fn windows_cases(tmp: &Tmp) {
    let dir = tmp.0.join("win");
    let pinned = identity("v2.0.0", '0');
    let asset = asset();
    let fake_log = dir.join("fake.log");
    let rel = Mirror::new(dir.join("rel"));
    let pinned_bytes = fake_pm(&pinned);
    rel.publish(Some("v2.0.0"), &[(asset, &pinned_bytes)]);
    let run = |home: &Path, args: &[&str], rc: &str| -> Outcome {
        let _ = std::fs::remove_file(&fake_log);
        // `.cmd` 를 직접 띄운다(Rust 표준이 cmd 따옴표를 맞게 넣는다). `cmd.exe /d /c "<빈칸 든 경로>" "<빈칸 든 인자>"` 꼴은 cmd 가 바깥
        // 따옴표를 벗겨 경로가 빈칸에서 잘린다.
        let output = common::hermetic(&home.join("pm-config.cmd").display().to_string(), tmp)
            .args(args)
            .env("PM_FAKE_LOG", &fake_log)
            .env("PM_FAKE_RC", rc)
            .current_dir(&dir)
            .output()
            .unwrap();
        let log = std::fs::read_to_string(&fake_log).unwrap_or_default();
        let calls = log.lines().map(|line| line.split(" args=").nth(1).unwrap_or_default().split('\u{1f}').map(str::to_string).collect()).collect();
        Outcome { code: output.status.code(), err: String::from_utf8_lossy(&output.stderr).into_owned(), calls }
    };
    let home = dir.join("home a");
    make_home(&home, &pinned, &file_url(&rel.root));
    let first = run(&home, &["status", "two words"], "0");
    assert_eq!(first.code, Some(0), "{first:?}");
    assert_eq!(first.calls[0][2..], ["config", "status", "two words"]);
    assert_eq!(bin_names(&home), ["pm.exe"]);
    assert_eq!(run(&home, &["x"], "3").code, Some(3));
    let rel6 = Mirror::new(dir.join("rel6"));
    rel6.publish_with_sums(Some("v2.0.0"), &[(asset, &pinned_bytes)], &format!("{}  {asset}\n", pm_core::sha256::sha256_hex(b"other")));
    let h6 = dir.join("h6");
    make_home(&h6, &pinned, &file_url(&rel6.root));
    let bad = run(&h6, &["status"], "0");
    assert_eq!(bad.code, Some(1), "{bad:?}");
    assert!(bad.err.starts_with("[stop] sha256 of "), "{bad:?}");
    assert_eq!(bin_names(&h6), Vec::<String>::new());
    let h8 = dir.join("h8");
    make_home(&h8, &pinned, &file_url(&rel.root));
    std::fs::remove_file(h8.join(".project_manager").join("engine.pin")).unwrap();
    let missing = run(&h8, &["status"], "0");
    assert_eq!(missing.code, Some(1), "{missing:?}");
    assert!(missing.err.starts_with("[stop] pin file not found: "), "{missing:?}");
    // T-1162(F-003, PM 확인 T2-3): `-` 로 시작하는 받는 곳, http, `&` 든 받는 곳, `"`·`&` 든 version·commit 은 받기 전에 1 이고 값이
    // 명령이 되지 않는다(표식 파일 없음), bin 은 비어 있다.
    let marker = dir.join("cmd-marker");
    let pin_line = |key: &str, value: &str| -> String {
        let fields = [("version", pinned.version.clone()), ("commit", pinned.commit.clone()), ("release", file_url(&rel.root))];
        fields.iter().map(|(name, kept)| format!("{name}={}\n", if *name == key { value } else { kept.as_str() })).collect()
    };
    let release_refused = "[stop] pin file has a bad release value ";
    let value_refused = "[stop] pin file has a bad version/commit value: ";
    let cases = [
        ("release", format!("-K{}", dir.display()), release_refused),
        ("release", "http://127.0.0.1:9/rel".to_string(), release_refused),
        ("release", format!("{}&type nul > \"{}\"", file_url(&rel.root), marker.display()), release_refused),
        ("release", format!("{}\"&type nul > \"{}\"&rem \"", file_url(&rel.root), marker.display()), release_refused),
        ("version", format!("v2.0.0\"&type nul > \"{}\"&rem \"", marker.display()), value_refused),
        ("version", format!("v2.0.0&type nul > \"{}\"", marker.display()), value_refused),
        ("commit", format!("{}\"&type nul > \"{}\"&rem \"", pinned.commit, marker.display()), value_refused),
    ];
    for (index, (key, value, refused)) in cases.iter().enumerate() {
        let home = dir.join(format!("hv{index}"));
        make_home(&home, &pinned, &file_url(&rel.root));
        std::fs::write(home.join(".project_manager").join("engine.pin"), pin_line(key, value.as_str())).unwrap();
        let outcome = run(&home, &["status"], "0");
        assert_eq!(outcome.code, Some(1), "{key}={value}: {outcome:?}");
        assert!(outcome.err.starts_with(*refused), "{key}={value}: {outcome:?}");
        assert!(outcome.calls.is_empty(), "{outcome:?}");
        assert_eq!(bin_names(&home), Vec::<String>::new(), "{key}={value}");
        assert!(!marker.exists(), "{key}={value}: 판 고정 값이 명령이 됐다");
    }
}

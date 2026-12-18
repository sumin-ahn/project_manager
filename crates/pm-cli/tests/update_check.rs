//! `pm update --check [--json]` — 받는 곳의 최신 판 확인(T-1167 설계 "엔진 규격", AT-005).
//!
//! 받는 곳은 언제나 시험 폴더의 `file://` 릴리즈 거울이다(네트워크 0). Unix 는 PATH 맨 앞의 curl·git 감싸개가 부른 인자를 기록하므로
//! curl 이 한 번(또는 0번)이고 git 이 한 번도 뜨지 않음을 본다. 모든 사례에서 홈 트리·`git status` 가 앞뒤 같고, 자식에게 준 임시
//! 폴더(`TMPDIR`·`TMP`·`TEMP`)가 비어 있어야 한다. 홈은 시험 폴더 안의 임시 홈이고 언제나 `--home` 을 준다.

use crate::common;
use crate::engine_support;

use common::update_home::{UpdateHome, CONF};
use common::Run;
use engine_support::{identity, running, Mirror};
use pm_core::engine_pin::{render_pin, EngineIdentity, EnginePin};
use pm_core::release_rules::VERSION_NAME;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

const PIN: &str = ".project_manager/engine.pin";

struct Lab {
    home: UpdateHome,
    dir: PathBuf,
    mirror: Mirror,
    temp: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    curl_log: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    git_log: PathBuf,
    path: OsString,
}

impl Lab {
    fn new() -> Lab {
        let home = UpdateHome::new("update-check", CONF);
        let dir = home.tmp.0.join("lab");
        std::fs::create_dir_all(&dir).unwrap();
        let mirror = Mirror::new(dir.join("rel"));
        let temp = dir.join("temp");
        std::fs::create_dir_all(&temp).unwrap();
        let curl_log = dir.join("curl.log");
        let git_log = dir.join("git.log");
        #[cfg(unix)]
        let path = {
            engine_support::curl_wrapper(&dir.join("curl-bin"), &curl_log, false);
            git_wrapper(&dir.join("git-bin"), &git_log);
            let firsts = [dir.join("curl-bin"), dir.join("git-bin")];
            std::env::join_paths(firsts.into_iter().chain(common::harness_free_path())).unwrap()
        };
        #[cfg(not(unix))]
        let path = std::env::join_paths(common::harness_free_path()).unwrap();
        Lab { home, dir, mirror, temp, curl_log, git_log, path }
    }

    fn command(&self, args: &[&str], path: &OsStr) -> std::process::Command {
        let mut cmd = self.home.command(args);
        cmd.env("PATH", path).env("TMPDIR", &self.temp).env("TMP", &self.temp).env("TEMP", &self.temp);
        cmd
    }

    fn run_on(&self, args: &[&str], path: &OsStr) -> Run {
        let output = self.command(args, path).output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    /// 확인 한 번 — 홈 트리·`git status` 가 앞뒤 같고 임시 폴더가 빈다.
    fn check_on(&self, args: &[&str], path: &OsStr) -> Run {
        let before = (self.home.snapshot(), self.status());
        let run = self.run_on(args, path);
        assert_eq!((self.home.snapshot(), self.status()), before, "{args:?}: 확인이 홈을 바꿨다 {run:?}");
        assert_eq!(self.temp_entries(), Vec::<String>::new(), "{args:?}: 임시 폴더에 남았다");
        run
    }

    fn check(&self, args: &[&str]) -> Run {
        self.check_on(args, &self.path.clone())
    }

    fn status(&self) -> String {
        common::git(&self.home.tmp, &self.home.home, &["status", "--porcelain"])
    }

    fn temp_entries(&self) -> Vec<String> {
        std::fs::read_dir(&self.temp).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
    }

    fn pin(&self, identity: &EngineIdentity, release: &str) {
        let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: release.into(), shipped: identity.commit.clone() };
        std::fs::write(self.home.path(PIN), render_pin(&pin)).unwrap();
    }

    fn version_file(&self) -> PathBuf {
        self.mirror.root.join("latest").join("download").join(VERSION_NAME)
    }

    fn publish_version(&self, bytes: &[u8]) {
        let path = self.version_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// `size` 바이트의 0 으로 찬 VERSION(큰 값은 sparse 파일).
    fn publish_version_of_size(&self, size: u64) {
        self.publish_version(b"");
        std::fs::OpenOptions::new().write(true).open(self.version_file()).unwrap().set_len(size).unwrap();
    }

    fn version_url(&self) -> String {
        format!("{}/latest/download/{VERSION_NAME}", self.mirror.url())
    }

    /// 기록을 비운다(Unix 감싸개).
    #[cfg(unix)]
    fn clear_logs(&self) {
        let _ = std::fs::remove_file(&self.curl_log);
        let _ = std::fs::remove_file(&self.git_log);
    }

    /// curl 이 `expected_curls` 번(주소는 언제나 VERSION 주소, 크기 상한 `--max-filesize 4096` 이 `--output` 앞에), git 은 0번 떴다.
    #[cfg(unix)]
    fn calls(&self, expected_curls: usize) {
        let curls = std::fs::read_to_string(&self.curl_log).unwrap_or_default();
        assert_eq!(curls.lines().count(), expected_curls, "{curls}");
        for call in curls.lines() {
            assert!(call.starts_with("-q --fail --location --silent --show-error --proto =https,file --proto-redir =https "), "{call}");
            assert_eq!(call.matches("--max-filesize").count(), 1, "{call}");
            assert!(call.contains(" --max-filesize 4096 --output "), "{call}");
            assert_eq!(call.rsplit(' ').next().unwrap(), self.version_url(), "{call}");
        }
        assert!(!curls.contains(pm_core::release_rules::DEFAULT_RELEASE_BASE));
        assert_eq!(std::fs::read_to_string(&self.git_log).unwrap_or_default(), "", "git 이 떴다");
        self.clear_logs();
    }

    #[cfg(not(unix))]
    fn calls(&self, _expected_curls: usize) {}
}

/// git 감싸개(Unix): 인자를 `log` 에 한 줄로 적고 실제 git 으로 넘긴다.
#[cfg(unix)]
fn git_wrapper(dir: &std::path::Path, log: &std::path::Path) {
    let real = engine_support::which("git").expect("시험 PC 에 git 이 있다");
    std::fs::create_dir_all(dir).unwrap();
    let body = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), real.display());
    common::fake_exec::write_executable(&dir.join("git"), body);
}

/// 상한보다 훨씬 큰 VERSION(1 GiB, sparse).
const BIG_VERSION: u64 = 1 << 30;

/// 상한을 걸지 않는 가짜 curl(Unix): `--output` 자리에 `size_file` 이 적은 크기의 sparse 파일을 만들고 0 으로 끝난다.
#[cfg(unix)]
fn unbounded_curl(dir: &std::path::Path, size_file: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let body = format!(
        "#!/bin/sh\nPATH=/bin:/usr/bin\nwhile [ $# -gt 0 ]; do [ \"$1\" = --output ] && out=$2; shift; done\nexec truncate -s \"$(cat '{}')\" \"$out\"\n",
        size_file.display()
    );
    common::fake_exec::write_executable(&dir.join("curl"), body);
}

fn ok_line(run: &Run, expected: &str) {
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (0, expected, ""), "{run:?}");
}

fn refused(run: &Run, head: &str) {
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.starts_with(head), "{head}\n{run:?}");
    assert_eq!(run.err.lines().count(), 1, "{run:?}");
}

fn json(state: &str, release: &str, current: &EngineIdentity, latest: Option<&EngineIdentity>) -> String {
    let identity = |id: &EngineIdentity| format!("{{\"version\": \"{}\", \"commit\": \"{}\"}}", id.version, id.commit);
    let latest = latest.map_or("null".to_string(), identity);
    format!("{{\"schema\": 1, \"state\": \"{state}\", \"release\": \"{release}\", \"current\": {}, \"latest\": {latest}}}\n", identity(current))
}

/// 갈래 넷의 사람 줄과 JSON 바이트, `config update` 의 같은 바이트, 끝 줄바꿈 없음·CRLF, local.conf 무시.
#[test]
fn check_reports_the_four_states() {
    let lab = Lab::new();
    let me = running();
    let url = lab.mirror.url();
    lab.pin(&me, &url);

    // same
    lab.publish_version(format!("{}\n", me.version_line()).as_bytes());
    ok_line(&lab.check(&["update", "--check"]), &format!("최신 판이다: {}\n", me.short()));
    lab.calls(1);
    let same_json = json("same", &url, &me, Some(&me));
    ok_line(&lab.check(&["update", "--check", "--json"]), &same_json);
    lab.calls(1);
    ok_line(&lab.check(&["config", "update", "--check", "--json"]), &same_json);
    lab.calls(1);
    // 끝 줄바꿈 없음과 CRLF 도 정체 줄이다.
    for bytes in [me.version_line(), format!("{}\r\n", me.version_line())] {
        lab.publish_version(bytes.as_bytes());
        ok_line(&lab.check(&["update", "--check", "--json"]), &same_json);
        lab.calls(1);
    }

    // newer — 높은 판.
    let newer = identity("v99.0.0", '1');
    lab.publish_version(format!("{}\n", newer.version_line()).as_bytes());
    ok_line(&lab.check(&["update", "--check"]), &format!("새 판 있음: {} → v99.0.0 (111111111111) — pm-update 로 받는다\n", me.short()));
    lab.calls(1);
    ok_line(&lab.check(&["update", "--check", "--json"]), &json("newer", &url, &me, Some(&newer)));
    lab.calls(1);

    // newer — 같은 판 다른 커밋.
    let rebuilt = EngineIdentity { version: me.version.clone(), commit: if me.commit.starts_with('3') { "4" } else { "3" }.repeat(40) };
    lab.publish_version(format!("{}\n", rebuilt.version_line()).as_bytes());
    ok_line(&lab.check(&["update", "--check", "--json"]), &json("newer", &url, &me, Some(&rebuilt)));
    lab.calls(1);

    // older
    let older = identity("v0.0.1", '2');
    lab.publish_version(format!("{}\n", older.version_line()).as_bytes());
    ok_line(&lab.check(&["update", "--check"]), &format!("최신 릴리즈(v0.0.1 (222222222222))가 지금 판({})보다 낮다 — 내리려면 pm-update --to v0.0.1\n", me.short()));
    lab.calls(1);
    ok_line(&lab.check(&["config", "update", "--check", "--json"]), &json("older", &url, &me, Some(&older)));
    lab.calls(1);

    // local.conf upstream.path 는 보지 않는다(같은 VERSION 주소, git 0).
    let conf = lab.home.path(".project_manager/local.conf");
    let original = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{original}upstream.path=../no-such-checkout\n")).unwrap();
    lab.home.commit();
    ok_line(&lab.check(&["update", "--check", "--json"]), &json("older", &url, &me, Some(&older)));
    lab.calls(1);
    std::fs::write(&conf, &original).unwrap();
    lab.home.commit();

    // no-release — 받지 않는다.
    lab.pin(&me, "");
    ok_line(
        &lab.check(&["update", "--check"]),
        &format!("받는 곳 없음(개발 판 고정): 지금 판 {} — 받는 곳은 pm-config upstream set <릴리즈 주소> 로 정한다\n", me.short()),
    );
    lab.calls(0);
    ok_line(&lab.check(&["update", "--check", "--json"]), &json("no-release", "", &me, None));
    lab.calls(0);
}

/// 확인 못 함과 판 고정 오류 — 종료 1, 표준 출력 빔, `[중단]` 한 줄.
#[test]
fn check_failures_end_with_one() {
    let lab = Lab::new();
    let me = running();
    let url = lab.mirror.url();
    let version_url = lab.version_url();
    lab.pin(&me, &url);
    let head = format!("[중단] 받는 곳의 최신 판을 확인하지 못했다: {version_url} (");

    // VERSION 없음.
    refused(&lab.check(&["update", "--check", "--json"]), &format!("{head}curl 종료 코드 37: "));
    lab.calls(1);
    // 꼴 틀림.
    let line = me.version_line();
    for bytes in [String::new(), "<html>Not Found</html>".into(), format!("{line}\n{line}\n"), format!(" {line}\n"), format!("\u{feff}{line}\n")] {
        lab.publish_version(bytes.as_bytes());
        let run = lab.check(&["update", "--check", "--json"]);
        refused(&run, &format!("{head}받은 {}바이트가 'pm vX.Y.Z (<커밋 40자>)' 한 줄이 아니다)", bytes.len()));
        lab.calls(1);
    }
    lab.publish_version(&[0xff, 0xfe, b'\n']);
    refused(&lab.check(&["update", "--check"]), &format!("{head}받은 3바이트가 'pm vX.Y.Z (<커밋 40자>)' 한 줄이 아니다)"));
    lab.calls(1);

    // 크기 상한 4096 바이트(F-001). 상한과 같은 크기는 받아서 꼴을 보고, 넘으면 한 글로 끝난다: curl 8.x 는 `--max-filesize` 로 끊고
    // (종료 63), curl 7.68 은 `file://` 에 상한을 걸지 않아 엔진이 읽기 전에 크기를 본다. 글은 curl 판과 상관없이 같다.
    let too_large = format!("{head}받을 파일이 상한 4096바이트를 넘는다)");
    lab.publish_version_of_size(4096);
    refused(&lab.check(&["update", "--check", "--json"]), &format!("{head}받은 4096바이트가 'pm vX.Y.Z (<커밋 40자>)' 한 줄이 아니다)"));
    lab.calls(1);
    for size in [4097, BIG_VERSION] {
        lab.publish_version_of_size(size);
        let run = lab.check(&["update", "--check", "--json"]);
        refused(&run, &too_large);
        assert_eq!(run.err, format!("{too_large}\n"), "{run:?}");
        lab.calls(1);
    }

    // curl 이 상한을 걸지 않는 경우(크기를 미리 모르는 응답, 옛 curl): 가짜 curl 이 출력 자리에 큰 파일을 놓고 0 으로 끝나도 읽기 전에
    // 크기를 봐서 끝낸다(1 GiB 를 읽지 않으므로 곧바로 끝난다).
    #[cfg(unix)]
    {
        let fake = lab.dir.join("unbounded-curl");
        let size_file = lab.dir.join("unbounded-size");
        unbounded_curl(&fake, &size_file);
        let fake_path = engine_support::path_with(&fake);
        let sized = |size: u64| {
            std::fs::write(&size_file, size.to_string()).unwrap();
            lab.check_on(&["update", "--check", "--json"], &fake_path)
        };
        refused(&sized(4096), &format!("{head}받은 4096바이트가 'pm vX.Y.Z (<커밋 40자>)' 한 줄이 아니다)"));
        refused(&sized(4097), &too_large);
        let started = std::time::Instant::now();
        refused(&sized(BIG_VERSION), &too_large);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    // curl 없음(빈 폴더만 PATH).
    lab.publish_version(format!("{line}\n").as_bytes());
    let empty = lab.dir.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    refused(&lab.check_on(&["update", "--check"], empty.as_os_str()), &format!("{head}curl 을 찾지 못했다)"));

    // 판 고정 없음, 받는 곳 꼴 틀림, 판 다름 — 받지 않는다.
    let pin_shown = lab.home.path(PIN).display().to_string();
    std::fs::write(lab.home.path(PIN), format!("version={}\ncommit={}\nrelease=http://example.invalid/r\nshipped=\n", me.version, me.commit)).unwrap();
    refused(&lab.check(&["update", "--check", "--json"]), &format!("[중단] 판 고정 파일 꼴이 틀렸다: {pin_shown} (release 값 'http://example.invalid/r' 이 맞지 않는다)"));
    lab.calls(0);
    lab.pin(&identity("v0.0.1", 'a'), &url);
    refused(&lab.check(&["update", "--check"]), &format!("[중단] 이 홈의 고정 판(v0.0.1 (aaaaaaaaaaaa))과 이 실행 파일({})이 다르다 — ", me.short()));
    lab.calls(0);
    std::fs::remove_file(lab.home.path(PIN)).unwrap();
    lab.home.commit();
    refused(&lab.check(&["config", "update", "--check"]), &format!("[중단] 판 고정 파일이 없다: {pin_shown} — "));
    lab.calls(0);

    // 인자 잘못은 2(받지 않는다).
    for args in [&["update", "--json"][..], &["update", "--check", "--dry-run"], &["update", "--dry-run", "--json"]] {
        let run = lab.check(args);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{args:?} {run:?}");
    }
    lab.calls(0);
}

/// 받는 중 Ctrl+C — 130, 표준 출력 빔, 임시 폴더 빔, 홈 그대로.
#[cfg(unix)]
#[test]
fn check_interrupted_while_fetching() {
    use std::time::{Duration, Instant};
    let lab = Lab::new();
    let me = running();
    lab.pin(&me, &lab.mirror.url());
    lab.home.commit();
    lab.publish_version(format!("{}\n", me.version_line()).as_bytes());
    let slow = lab.dir.join("slow-curl");
    let slow_log = lab.dir.join("slow-curl.log");
    engine_support::curl_wrapper(&slow, &slow_log, true);
    let before = (lab.home.snapshot(), lab.status());
    let mut cmd = lab.command(&["update", "--check", "--json"], &engine_support::path_with(&slow));
    let child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let started = Instant::now();
    while !slow_log.exists() {
        assert!(started.elapsed() < Duration::from_secs(30), "curl 이 뜨지 않았다");
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(130), &b""[..]), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!((lab.home.snapshot(), lab.status()), before);
    assert_eq!(lab.temp_entries(), Vec::<String>::new());
}

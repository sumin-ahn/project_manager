//! `pm config upstream show | set <값>`(R6-07 설계 11.1절, AT-009) — Python `test_pm_config_facade.py` 의 upstream 사례(옮김·바꿔 옮김).
//!
//! 받는 곳은 언제나 시험 폴더의 `file://` 릴리즈 거울이다(네트워크 0). Unix 는 curl·git 감싸개를 PATH 맨 앞에 두어 받기와 git 호출을
//! 기록하고, 거절 갈래가 쓰기 전에(curl·git 0회) 멈추는지 본다. 홈은 시험 폴더 안의 임시 홈이고 언제나 `--home` 을 준다.

mod common;
mod engine_support;

use common::update_home::{UpdateHome, CONF};
use common::Run;
use engine_support::{running, Mirror};
use pm_core::release_rules::RELEASE_ASSETS;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const PIN: &str = ".project_manager/engine.pin";
const LOCAL_CONF: &str = ".project_manager/local.conf";
const REFUSED: &str = "[중단] upstream 값 거부 (기록 안 함) — ";
const UNREGISTERED: &str = "upstream: (미등록) — `pm-config upstream set <url|path>` 로 설정하라.\n";
const NO_RELEASE: &str = "release: (없음 — 개발 판 고정. 다른 PC 는 이 판을 받지 못한다)\n";

struct Lab {
    home: UpdateHome,
    dir: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    curl_log: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    git_log: PathBuf,
    path: OsString,
}

impl Lab {
    fn new() -> Lab {
        let home = UpdateHome::new("cfg-upstream", CONF);
        let dir = home.tmp.0.join("lab");
        std::fs::create_dir_all(&dir).unwrap();
        let (curl_log, git_log) = (dir.join("curl.log"), dir.join("git.log"));
        #[cfg(unix)]
        let path = {
            let bin = dir.join("wrap-bin");
            engine_support::curl_wrapper(&bin, &curl_log, false);
            git_wrapper(&bin, &git_log);
            engine_support::path_with(&bin)
        };
        #[cfg(not(unix))]
        let path = std::env::join_paths(common::harness_free_path()).unwrap();
        Lab { home, dir, curl_log, git_log, path }
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Run {
        let mut command: Vec<&str> = vec!["config", "upstream"];
        command.extend(args);
        let output = self.home.command(&command).env("PATH", &self.path).current_dir(cwd).output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_in(&self.home.home, args)
    }

    /// 받기·`rev-parse --is-inside-work-tree` 호출 수(Unix 만 기록한다).
    fn calls(&self) -> (usize, usize) {
        let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
        (read(&self.curl_log).lines().count(), read(&self.git_log).lines().filter(|line| line.contains("rev-parse --is-inside-work-tree")).count())
    }

    /// 막는 조건 — 1, 표준 출력 없음, 표준 오류가 `head` 로 시작, 홈 트리 바이트 그대로, 받기·git 확인 수 그대로.
    fn refused(&self, args: &[&str], head: &str) {
        let (before, calls) = (self.home.snapshot(), self.calls());
        let run = self.run(args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?} {}", run.err);
        assert!(run.err.starts_with(head), "{args:?}\n{head}\n{}", run.err);
        assert_eq!(self.home.snapshot(), before, "{args:?}: 거절에서 홈을 바꿨다");
        if head.contains("SHA256SUMS") {
            assert_eq!(self.calls().1, calls.1, "{args:?}");
        } else if cfg!(unix) && !head.contains("git checkout") {
            assert_eq!(self.calls(), calls, "{args:?}: 쓰기 전 거절이 받기·git 을 불렀다");
        }
    }

    fn conf(&self) -> String {
        self.home.read(LOCAL_CONF)
    }
}

/// git 감싸개(Unix): 인자를 `log` 에 한 줄로 적고 실제 git 으로 넘긴다.
#[cfg(unix)]
fn git_wrapper(dir: &Path, log: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let real = engine_support::which("git").expect("시험 PC 에 git 이 있다");
    std::fs::create_dir_all(dir).unwrap();
    let body = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), real.display());
    let path = dir.join("git");
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn git_checkout(tmp: &common::Tmp, dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    common::git(tmp, dir, &["init", "-q", "-b", "main"]);
}

#[test]
fn upstream_show_and_set() {
    let lab = Lab::new();
    let pin_before = lab.home.read(PIN);
    let version = running().version;

    // ── 하위 동작 없음(upstream_no_action_surfaces_help): 그룹 도움말과 0.
    let help = lab.run(&[]);
    assert_eq!(help.code, 0, "{help:?}");
    assert!(help.out.starts_with("Usage: pm config upstream [COMMAND]") && help.out.contains("show") && help.out.contains("set"), "{}", help.out);

    // ── 보기(upstream_show_unregistered): 미등록과 받는 곳 줄(개발 판 고정).
    assert_eq!(lab.run(&["show"]).out, format!("{UNREGISTERED}{NO_RELEASE}"));

    // ── checkout 경로 정하기(upstream_set_path_valid_records·upstream_show_surfaces_value): git 확인 한 번, 다른 줄 보존.
    let checkout = lab.dir.join("up");
    git_checkout(&lab.home.tmp, &checkout);
    let shown = checkout.display().to_string();
    let calls = lab.calls();
    let set = lab.run(&["set", &shown]);
    assert_eq!((set.code, set.out.clone()), (0, format!("✓ upstream 설정: {shown}  (path) — pm_update 가 --from 생략 시 이 값을 쓴다.\n")), "{set:?}");
    assert_eq!(set.err, "", "보호 훅 sidecar 경고가 없다(D6)");
    if cfg!(unix) {
        assert_eq!(lab.calls(), (calls.0, calls.1 + 1));
    }
    assert_eq!(lab.conf(), format!("{CONF}upstream.path={shown}\n"));
    assert_eq!(lab.home.read(PIN), pin_before, "경로 값은 판 고정을 바꾸지 않는다");
    assert_eq!(lab.run(&["show"]).out, format!("upstream: {shown}  (path)\n{NO_RELEASE}"));

    // ── 같은 키 여러 줄은 한 줄로, 다른 줄은 보존(upstream_set_normalizes_duplicates_and_effective_value_is_requested, 경로 값으로).
    std::fs::write(lab.home.path(LOCAL_CONF), format!("upstream.path=/old/a\n{CONF}upstream.path=/old/b\n# 주석\n")).unwrap();
    assert_eq!(lab.run(&["set", &shown]).code, 0);
    let conf = lab.conf();
    assert_eq!(conf.matches("upstream.path=").count(), 1, "{conf}");
    assert!(conf.contains(&format!("upstream.path={shown}\n")) && conf.contains(CONF) && conf.contains("# 주석\n"), "{conf}");

    // ── 상대 경로는 홈 뿌리 기준으로 확인한다(D5, Python 은 현재 폴더 기준 PD1). 홈 밖 다른 폴더에서 불러도 같다.
    let elsewhere = lab.dir.join("elsewhere/sub");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let relative = lab.run_in(&elsewhere, &["set", "../lab/up"]);
    assert_eq!(relative.code, 0, "{relative:?}");
    assert!(lab.conf().contains("upstream.path=../lab/up\n"));

    // ── 거절(upstream_set_path_nonexistent_rejected·upstream_set_unsafe_value_rejected_before_network): 쓰기 전, 받기·git 없이.
    let missing = lab.dir.join("nope");
    lab.refused(&["set", &missing.display().to_string()], &format!("{REFUSED}경로 upstream 이 디렉토리가 아니거나 존재하지 않음: {}", missing.display()));
    let plain = lab.dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    lab.refused(&["set", &plain.display().to_string()], &format!("{REFUSED}경로 upstream 이 git checkout 이 아님: {} (`git rev-parse --is-inside-work-tree` 실패).", plain.display()));
    lab.refused(&["set", "--", "-x"], &format!("{REFUSED}upstream 값이 '-' 로 시작한다(옵션 오인·argv 안전): '-x'"));
    lab.refused(&["set", "http://example.invalid/x.git"], &format!("{REFUSED}upstream URL scheme 'http' 비허용"));
    lab.refused(&["set", "https://u:p@example.invalid/x"], &format!("{REFUSED}upstream URL 에 자격증명(user:pass@)이 박혀 있다"));
    lab.refused(&["set", "ssh://example.invalid/x"], &format!("{REFUSED}릴리즈 받는 곳은 https:// 나 file:// 주소이고 영문자·숫자와 ._~/:@+=,- 만 쓴다: 'ssh://example.invalid/x'"));
    lab.refused(&["set", "git@example.invalid:x.git"], &format!("{REFUSED}릴리즈 받는 곳은 https:// 나 file:// 주소이고"));
    lab.refused(&["set", "https://example.invalid/a%20b"], &format!("{REFUSED}릴리즈 받는 곳은 https:// 나 file:// 주소이고"));
    // 줄 나눔·제어 문자는 다른 키를 만들지 않게 쓰기 전에 거절한다(폴더가 있어도).
    let tricky = lab.dir.join("up\nrelease.channel=x");
    std::fs::create_dir_all(&tricky).ok();
    for value in [tricky.display().to_string(), format!("{shown}\u{0b}x=1"), format!("{shown}\u{2028}x=1"), format!("{shown}\tx")] {
        lab.refused(&["set", &value], &format!("{REFUSED}upstream 값에 줄 나눔·제어 문자가 있다: "));
    }
    assert!(!lab.conf().contains("release.channel") && !lab.conf().contains("x=1"));

    // ── 릴리즈 주소(upstream_set_url_valid_records_and_preserves_keys, D4): 고정 판의 SHA256SUMS 를 받아 자산 셋을 본 뒤 판 고정
    //    `release=` 만 바꾼다(local.conf 그대로). 끝 `/` 는 뗀다.
    let mirror = Mirror::new(lab.dir.join("rel"));
    let assets: Vec<(&str, &[u8])> = RELEASE_ASSETS.iter().map(|name| (*name, name.as_bytes())).collect();
    mirror.publish(Some(&version), &assets);
    let url = mirror.url();
    let conf_before = lab.conf();
    let calls = lab.calls();
    let set = lab.run(&["set", &format!("{url}/")]);
    assert_eq!(set.code, 0, "{set:?}");
    assert_eq!(set.out, format!("✓ 릴리즈 받는 곳 설정: {url} — 진입 스크립트와 pm update 가 이 주소에서 받는다. .project_manager/engine.pin 을 커밋한다.\n"));
    assert_eq!(lab.home.read(PIN), pin_before.replace("release=\n", &format!("release={url}\n")));
    assert_eq!(lab.conf(), conf_before);
    if cfg!(unix) {
        assert_eq!(lab.calls(), (calls.0 + 1, calls.1), "SHA256SUMS 한 번, git 0");
        let logged = std::fs::read_to_string(&lab.curl_log).unwrap();
        assert!(logged.lines().last().unwrap().ends_with(&format!("{url}/download/{version}/SHA256SUMS")), "{logged}");
    }
    assert_eq!(lab.run(&["show"]).out, format!("upstream: ../lab/up  (path)\nrelease: {url}\n"));

    // ── 받지 못한 주소·자산 줄 없음(upstream_set_url_unreachable_rejected): 판 고정 그대로.
    let absent = Mirror::new(lab.dir.join("absent")).url();
    lab.refused(&["set", &absent], &format!("{REFUSED}{absent} 에서 고정 판 {version} 의 SHA256SUMS 를 받지 못했다(curl 종료 코드 37)"));
    let partial = Mirror::new(lab.dir.join("partial"));
    partial.publish(Some(&version), &assets[..2]);
    lab.refused(&["set", &partial.url()], &format!("{REFUSED}{} 에서 고정 판 {version} 의 SHA256SUMS {} 줄이 없다", partial.url(), RELEASE_ASSETS[2]));
    let twice = Mirror::new(lab.dir.join("twice"));
    twice.publish_with_sums(Some(&version), &[], &format!("{0}  {1}\n{0}  {1}\n{0}  {2}\n{0}  {3}\n", "0".repeat(64), RELEASE_ASSETS[0], RELEASE_ASSETS[1], RELEASE_ASSETS[2]));
    lab.refused(&["set", &twice.url()], &format!("{REFUSED}{} 에서 고정 판 {version} 의 SHA256SUMS {} 줄이 둘 이상이다", twice.url(), RELEASE_ASSETS[0]));

    // ── local.conf 를 엄격하게 읽는다(PD2): 막는 구표기 키는 엔진 오류.
    std::fs::write(lab.home.path(LOCAL_CONF), "user=old\n").unwrap();
    let strict = lab.run(&["show"]);
    assert_eq!(strict.code, 1, "{strict:?}");
    assert!(strict.err.starts_with("[엔진 오류] "), "{}", strict.err);

    // ── local.conf 없음(upstream_set_missing_conf_skips_network): 보기는 그 줄과 0, 정하기는 받기·git 없이 1.
    std::fs::remove_file(lab.home.path(LOCAL_CONF)).unwrap();
    let conf_shown = lab.home.path(LOCAL_CONF).display().to_string();
    assert_eq!(lab.run(&["show"]).out, format!("upstream: (local.conf 없음 — {conf_shown})\nrelease: {url}\n"));
    lab.refused(&["set", &url], &format!("[중단] local.conf 없음 ({conf_shown}) — 먼저 `pm-config init` 으로 셋업하라."));
    lab.refused(&["set", &shown], &format!("[중단] local.conf 없음 ({conf_shown}) — 먼저 `pm-config init` 으로 셋업하라."));
}

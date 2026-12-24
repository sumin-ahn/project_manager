//! 이 PC 의 `pm`(설치본) 받기·확인·교체, 맞춘 판 기록 확인, `--version`, 프로젝트 밖 `pm update`, `pm import` 의 기록(R6-07 설계 7·8·
//! 10·19장, T-1181 S7절, AT-013).
//!
//! 받는 곳은 언제나 시험 폴더의 `file://` 릴리즈 거울이다(네트워크 0). Unix 는 받는 곳을 기록하는 curl 감싸개를 PATH 에 두어 `file://`
//! 밖 주소를 띄우지 않음과 curl 인자 꼴을 함께 본다. 홈은 시험 폴더 안의 임시 홈이고 언제나 `--home` 을 준다. 교체 대상은 시험 설치본
//! (격리 사용자 홈 아래 설치 폴더의 `pm`, 처음에는 시험이 띄우는 `pm` 의 hard link)이고 받은 실행 파일은 가짜 `pm`(예제 `fake_pm.rs`)이라
//! 완료 단계 자식은 인자를 기록하고 `PM_FAKE_RC` 로 끝난다. 설치본을 바꾼 사례 뒤에는 설치본을 처음 상태로 되돌린다.

use crate::common;
use crate::engine_support;
use crate::import_support;

use common::update_home::{UpdateHome, CONF};
use common::{hermetic, Run, Tmp};
use engine_support::{asset, fake_pm, fake_pm_base, identity, running, Mirror};
use pm_core::engine_pin::{render_pin, short_commit, EngineIdentity, EnginePin};
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_core::sha256::sha256_hex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const PIN: &str = ".project_manager/engine.pin";

struct Lab {
    home: UpdateHome,
    dir: PathBuf,
    mirror: Mirror,
    fake_log: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    curl_log: PathBuf,
    path: OsString,
}

impl Lab {
    fn new() -> Lab {
        let home = UpdateHome::new("engine-dist", CONF);
        let dir = home.tmp.0.join("lab");
        std::fs::create_dir_all(&dir).unwrap();
        let mirror = Mirror::new(dir.join("rel"));
        let curl_log = dir.join("curl.log");
        #[cfg(unix)]
        let path = {
            engine_support::curl_wrapper(&dir.join("curl-bin"), &curl_log, false);
            engine_support::path_with(&dir.join("curl-bin"))
        };
        #[cfg(not(unix))]
        let path = common::isolated_path(&home.tmp.0);
        Lab { fake_log: dir.join("fake.log"), home, dir, mirror, curl_log, path }
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> Run {
        let mut cmd = self.home.command(args);
        cmd.env("PATH", &self.path).env("PM_FAKE_LOG", &self.fake_log);
        for (key, value) in env {
            cmd.env(key, value);
        }
        let output = cmd.output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, &[])
    }

    fn pin(&self, identity: &EngineIdentity, release: &str) {
        let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: release.into() };
        std::fs::write(self.home.path(PIN), render_pin(&pin)).unwrap();
    }

    fn pin_text(&self) -> String {
        self.home.read(PIN)
    }

    /// 시험 설치본.
    fn install(&self) -> PathBuf {
        common::isolated_install(&self.home.tmp.0)
    }

    /// 설치본을 처음 상태(시험이 띄우는 `pm` 의 hard link)로 되돌린다.
    fn reset_install(&self) {
        std::fs::remove_file(self.install()).unwrap();
        common::link_isolated_install(&self.home.tmp.0);
    }

    fn exe_name() -> &'static str {
        if cfg!(windows) { "pm.exe" } else { "pm" }
    }

    /// 확인 전 파일·받다 만 파일이 설치 폴더에 남지 않았고, 홈에 실행 파일 폴더가 없다.
    fn no_leftovers(&self) {
        assert!(!self.home.path(".project_manager/bin").exists(), "홈에 실행 파일 폴더가 생겼다");
        for entry in std::fs::read_dir(self.install().parent().unwrap()).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with("pm.new") && !name.starts_with(".pm-fetch-"), "남은 파일: {name}");
        }
    }

    /// 홈 파일 바이트(폴더 표지 제외).
    fn files(&self) -> Vec<(String, Vec<u8>)> {
        self.home.snapshot().into_iter().filter(|(_, bytes)| bytes != b"<dir>").collect()
    }

    fn fake_runs(&self) -> Vec<String> {
        std::fs::read_to_string(&self.fake_log).unwrap_or_default().lines().map(|line| line.split(" args=").nth(1).unwrap_or_default().replace('\u{1f}', " ")).collect()
    }
}

fn refused(run: &Run, prefix: &str) {
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with(prefix), "{prefix}\n{run:?}");
}

/// 같은 판 설치본 줄.
fn kept_line(lab: &Lab) -> String {
    format!("  설치본: {} (그대로, 같은 판)\n", lab.install().display())
}

#[test]
fn engine_distribution_end_to_end() {
    let lab = Lab::new();
    let me = running();
    let url = lab.mirror.url();
    let asset = asset();
    let install_shown = lab.install().display().to_string();

    // ── `--version` 은 홈 없이 어디서나, 정체 줄 하나와 0. 하위 명령의 `--version` 은 해석 오류 2.
    for flag in ["--version", "-V"] {
        let output = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp).arg(flag).current_dir(&lab.dir).output().unwrap();
        assert_eq!((output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned()), (Some(0), format!("{}\n", me.version_line())));
    }
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp).args(["config", "--version"]).current_dir(&lab.dir).output().unwrap();
    assert_eq!(output.status.code(), Some(2));

    // ── 기록 확인: 같으면 돌고, 없음·꼴 틀림·새 판은 1 이고 홈 파일을 건드리지 않는다. 완료도 새 판이면 멈춘다.
    assert_eq!(lab.run(&["config", "status"]).code, 0);
    let pin_shown = lab.home.path(PIN).display().to_string();
    std::fs::remove_file(lab.home.path(PIN)).unwrap();
    let before = lab.files();
    refused(&lab.run(&["config", "init"]), &format!("[중단] 맞춘 판 기록이 없다: {pin_shown}. "));
    assert_eq!(lab.files(), before);
    std::fs::write(lab.home.path(PIN), format!("version=v1\ncommit={}\nrelease=\n", me.commit)).unwrap();
    let before = lab.files();
    refused(&lab.run(&["config", "init"]), &format!("[중단] 맞춘 판 기록의 꼴이 틀렸다: {pin_shown} (version 값 'v1' 이 맞지 않는다)"));
    assert_eq!(lab.files(), before);
    let major: u64 = me.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
    let ahead = identity(&format!("v{}.0.0", major + 1), 'a');
    lab.pin(&ahead, "");
    let before = lab.files();
    let ahead_line = format!("[중단] 이 프로젝트는 pm {} 으로 맞춰져 있다. 이 PC 의 pm 은 {} 이다. pm update 로 올린다", ahead.version, me.version);
    for args in [&["config", "init"][..], &["update", "--finish"], &["update", "--finish", "--dry-run"]] {
        refused(&lab.run(args), &ahead_line);
    }
    assert_eq!(lab.files(), before);

    // ── 받는 곳 꼴: 빈 받는 곳(개발 판)은 받지 않고, http 받는 곳은 기록 꼴 오류다.
    lab.pin(&me, "");
    refused(&lab.run(&["update"]), "[중단] 받을 곳이 없다(개발 판) — ");
    std::fs::write(lab.home.path(PIN), format!("version={}\ncommit={}\nrelease=http://example.invalid/r\n", me.version, me.commit)).unwrap();
    refused(&lab.run(&["update"]), &format!("[중단] 맞춘 판 기록의 꼴이 틀렸다: {pin_shown} (release 값 'http://example.invalid/r' 이 맞지 않는다)"));

    // ── 최신을 받아 바꾼다: 설치본 교체 → 설치본의 `update --finish` 종료 코드 전달. 기록은 교체가 쓰지 않는다(맞추기는 자식 몫).
    let newer = identity("v9.0.0", '1');
    let newer_bytes = fake_pm(&newer);
    lab.mirror.publish_latest(&newer, &[(asset, &newer_bytes)]);
    lab.pin(&me, &url);
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    let latest_url = format!("{url}/latest/download/{asset}");
    assert!(run.out.starts_with(&kept_line(&lab)), "{run:?}");
    assert!(run.out.contains(&format!("실행 파일 받기: {latest_url}\n")), "{run:?}");
    assert!(run.out.contains(&format!("✓ 실행 파일 확인: {asset} sha256 {} · v9.0.0 (111111111111)\n", &sha256_hex(&newer_bytes)[..12])), "{run:?}");
    assert!(
        run.out.ends_with(&format!("✓ 이 PC 의 pm 을 바꿨다: {} → v9.0.0 (111111111111) ({install_shown})\n다른 프로젝트는 그 프로젝트에서 pm 을 처음 실행할 때 맞춘다\n", me.short())),
        "{run:?}"
    );
    assert_eq!(std::fs::read(lab.install()).unwrap(), newer_bytes);
    assert_eq!(lab.pin_text(), render_pin(&EnginePin { version: me.version.clone(), commit: me.commit.clone(), release: url.clone() }));
    let home_text = lab.home.home.display().to_string();
    assert_eq!(lab.fake_runs(), [format!("--home {home_text} update --finish")]);
    lab.no_leftovers();
    // 최신이 이 PC 의 pm(설치본)과 같으면 받지 않고 완료 자식만 띄운다. 자식 종료 코드 1 은 그대로 1.
    let run = lab.run_with(&["update"], &[("PM_FAKE_RC", "1".as_ref())]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.out.contains("이 PC 의 pm: v9.0.0 (111111111111) (그대로)\n") && !run.out.contains("실행 파일 받기"), "{run:?}");
    assert_eq!(lab.fake_runs().len(), 2);
    lab.reset_install();

    // ── `--to` 는 낮은 판으로도 받는다. 최신이 지금 판보다 낮으면 멈춘다.
    let lower = identity("v0.5.0", '2');
    lab.mirror.publish(Some("v0.5.0"), &[(asset, &fake_pm(&lower))]);
    assert_eq!(lab.run(&["update", "--to", "v0.5.0"]).code, 0);
    assert_eq!(std::fs::read(lab.install()).unwrap(), fake_pm(&lower));
    lab.reset_install();
    let lowest = identity("v0.0.1", '3');
    lab.mirror.publish_latest(&lowest, &[(asset, &fake_pm(&lowest))]);
    let kept = std::fs::read(lab.install()).unwrap();
    let before = lab.files();
    refused(&lab.run(&["update"]), &format!("[중단] 최신 릴리즈(v0.0.1)가 지금 판({})보다 낮다 — 내리려면 --to v0.0.1", me.version));
    assert_eq!(lab.files(), before);

    // ── 받은 판이 요청한 판과 다름, 정체 줄 없음, SHA256SUMS 꼴·줄 수, 없는 판(curl 실패): 모두 1, 기록·설치본 그대로, 남는 파일 0.
    lab.mirror.publish(Some("v7.0.0"), &[(asset, &fake_pm(&identity("v7.0.1", '4')))]);
    refused(&lab.run(&["update", "--to", "v7.0.0"]), "[중단] 받은 판(v7.0.1 (444444444444))이 요청한 판(v7.0.0)과 다르다");
    lab.mirror.publish(Some("v6.0.0"), &[(asset, fake_pm_base())]);
    let staged = lab.install().with_file_name(if cfg!(windows) { "pm.new.exe" } else { "pm.new" }).display().to_string();
    refused(&lab.run(&["update", "--to", "v6.0.0"]), &format!("[중단] 받은 실행 파일의 판을 읽지 못했다: {staged} (종료 코드 1)"));
    lab.mirror.publish_with_sums(Some("v6.1.0"), &[(asset, &newer_bytes)], "garbage\n");
    refused(&lab.run(&["update", "--to", "v6.1.0"]), &format!("[중단] SHA256SUMS 꼴이 틀렸다(1째 줄): {url}/download/v6.1.0/SHA256SUMS"));
    let twice = format!("{0}  {asset}\n{0} *{asset}\n", sha256_hex(&newer_bytes));
    lab.mirror.publish_with_sums(Some("v6.2.0"), &[(asset, &newer_bytes)], &twice);
    refused(&lab.run(&["update", "--to", "v6.2.0"]), &format!("[중단] SHA256SUMS 에 {asset} 줄이 하나가 아니다: {url}/download/v6.2.0/SHA256SUMS"));
    let other = format!("{}  {asset}\n", sha256_hex(b"other bytes"));
    lab.mirror.publish_with_sums(Some("v6.3.0"), &[(asset, &newer_bytes)], &other);
    refused(&lab.run(&["update", "--to", "v6.3.0"]), &format!("[중단] 받은 {asset} 의 sha256({})이 SHA256SUMS({})와 다르다", sha256_hex(&newer_bytes), sha256_hex(b"other bytes")));
    refused(&lab.run(&["update", "--to", "v5.5.5"]), &format!("[중단] 받지 못했다: {url}/download/v5.5.5/SHA256SUMS (curl 종료 코드 37: "));
    assert_eq!(lab.files(), before, "실패한 받기는 기록·출하 파일을 바꾸지 않는다");
    assert_eq!(std::fs::read(lab.install()).unwrap(), kept, "실패한 받기는 설치본을 바꾸지 않는다");
    lab.no_leftovers();

    // ── 받은 파일을 띄우는 일(정체 줄)은 sha256 이 맞은 뒤에만: 띄우면 표지를 남기는 자산이 sha256 이 다르면 표지가 없다(맞으면 있다).
    #[cfg(unix)]
    {
        let marker = lab.dir.join("ran.marker");
        let script = format!("#!/bin/sh\ntouch '{}'\necho 'pm v8.0.0 ({})'\n", marker.display(), "5".repeat(40));
        lab.mirror.publish_with_sums(Some("v8.0.0"), &[(asset, script.as_bytes())], &other);
        refused(&lab.run(&["update", "--to", "v8.0.0"]), &format!("[중단] 받은 {asset} 의 sha256("));
        assert!(!marker.exists(), "sha256 이 다른 파일을 띄웠다");
        lab.mirror.publish(Some("v8.0.0"), &[(asset, script.as_bytes())]);
        let _ = lab.run(&["update", "--to", "v8.0.0"]);
        assert!(marker.exists(), "맞는 파일은 정체 확인에서 띄운다(대조군)");
        lab.reset_install();
    }

    // ── curl 인자와 받는 곳: 모든 호출이 `-q` 맨 앞, 프로토콜 제한 둘, 마지막 칸이 거울의 `file://` 주소.
    #[cfg(unix)]
    {
        let calls = std::fs::read_to_string(&lab.curl_log).unwrap();
        assert!(calls.lines().count() >= 10, "{calls}");
        for call in calls.lines() {
            assert!(call.starts_with("-q --fail --location --silent --show-error --proto =https,file --proto-redir =https "), "{call}");
            assert!(call.rsplit(' ').next().unwrap().starts_with(&format!("{url}/")), "{call}");
        }
        assert!(!calls.contains(DEFAULT_RELEASE_BASE));
    }

    // ── curl 이 없으면(PATH 에 설치 폴더와 git 만) 받기 전에 멈춘다(최신은 `VERSION` 을, `--to` 는 `SHA256SUMS` 를 받기 전).
    #[cfg(unix)]
    {
        let only_git = lab.dir.join("only-git");
        std::fs::create_dir_all(&only_git).unwrap();
        std::os::unix::fs::symlink(engine_support::which("git").unwrap(), only_git.join("git")).unwrap();
        let path = std::env::join_paths([lab.install().parent().unwrap().to_path_buf(), only_git]).unwrap();
        let output = lab.home.command(&["update"]).env("PATH", &path).output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{err}");
        assert!(err.starts_with(&format!("[중단] 받는 곳의 최신 판을 확인하지 못했다: {url}/latest/download/VERSION (curl 을 찾지 못했다)")), "{err}");
        let output = lab.home.command(&["update", "--to", "v9.0.0"]).env("PATH", &path).output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{err}");
        let tagged = format!("{url}/download/v9.0.0/{asset}");
        assert!(err.starts_with(&format!("[중단] curl 을 찾지 못했다 — curl 을 설치하거나 {tagged} 를 받아 {install_shown} 에 둔다")), "{err}");
    }

    // ── `--from <checkout>`: 같은 HEAD 면 바꾸고 기록은 그대로다. `.git` 없음은 1. 빌드가 없거나 HEAD 와 다르면
    // 미리보기가 빌드한다고 알린다(받기와 빌드는 `checkout_is_received_and_built`).
    let checkout = lab.dir.join("up");
    std::fs::create_dir_all(&checkout).unwrap();
    common::git(&lab.home.tmp, &checkout, &["init", "-q"]);
    common::git(&lab.home.tmp, &checkout, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    common::git(&lab.home.tmp, &checkout, &["commit", "-q", "--allow-empty", "-m", "up"]);
    let head = common::git(&lab.home.tmp, &checkout, &["rev-parse", "HEAD"]).trim().to_string();
    let built_dir = checkout.join("target").join("release");
    std::fs::create_dir_all(&built_dir).unwrap();
    let built = built_dir.join(Lab::exe_name());
    let checkout_text = checkout.display().to_string();
    let will_build = format!("[dry-run] {}[dry-run] 바꾸기 전에 빌드한다: {checkout_text} ({})\n", kept_line(&lab).trim_start(), short_commit(&head));
    let run = lab.run(&["update", "--from", &checkout_text, "--dry-run"]);
    assert_eq!((run.code, run.out.as_str()), (0, will_build.as_str()), "{run:?}");
    let checkout_identity = EngineIdentity { version: "v3.0.0".into(), commit: head.clone() };
    write_executable(&built, &fake_pm(&checkout_identity));
    let pin_before = lab.pin_text();
    let run = lab.run(&["update", "--from", &checkout_text]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.starts_with(&format!("{}실행 파일 원본: {} · v3.0.0 ({})\n", kept_line(&lab), built.display(), short_commit(&head))), "{run:?}");
    assert_eq!(std::fs::read(lab.install()).unwrap(), fake_pm(&checkout_identity));
    assert_eq!(lab.pin_text(), pin_before);
    lab.reset_install();
    write_executable(&built, &fake_pm(&identity("v3.0.0", 'e')));
    let run = lab.run(&["update", "--from", &checkout_text, "--dry-run"]);
    assert_eq!((run.code, run.out.as_str()), (0, will_build.as_str()), "{run:?}");
    let not_git = lab.dir.join("not-git");
    std::fs::create_dir_all(not_git.join("target").join("release")).unwrap();
    refused(&lab.run(&["update", "--from", &not_git.display().to_string()]), &format!("[중단] {} 는 git checkout 이 아니다(.git 없음)", not_git.display()));

    // ── 기본 원본: local.conf upstream.path 가 경로면 그 checkout(홈 뿌리 기준), URL 이면 받지 않고 멈춘다.
    write_executable(&built, &fake_pm(&checkout_identity));
    let conf = lab.home.path(".project_manager/local.conf");
    let original_conf = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{original_conf}upstream.path=../lab/up\n")).unwrap();
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("실행 파일 원본: "), "{run:?}");
    lab.reset_install();
    std::fs::write(&conf, format!("{original_conf}upstream.path=https://example.invalid/x.git\n")).unwrap();
    refused(&lab.run(&["update"]), "[중단] local.conf upstream.path 가 URL 이다('https://example.invalid/x.git') — v2 는 git 주소에서 받지 않는다.");
    std::fs::write(&conf, &original_conf).unwrap();

    // ── `--dry-run` 은 홈과 설치본에 아무것도 쓰지 않는다(받는 파일은 OS 임시 폴더).
    lab.mirror.publish_latest(&newer, &[(asset, &newer_bytes)]);
    let before = lab.home.snapshot();
    let install_before = std::fs::read(lab.install()).unwrap();
    let run = lab.run(&["update", "--dry-run"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.ends_with(&format!(
        "[dry-run] 이 PC 의 pm: {} → v9.0.0 (111111111111) (바꾸지 않음)\n[dry-run] 프로젝트 파일 미리보기는 바꾼 뒤 pm update --dry-run --finish 로 본다.\n",
        me.short()
    )), "{run:?}");
    assert_eq!(lab.home.snapshot(), before);
    assert_eq!(std::fs::read(lab.install()).unwrap(), install_before);

    // ── 받은 정체가 이 PC 의 pm 과 같으면 바꾸지 않고 설치본의 완료 단계(맞추기)를 띄운다.
    lab.mirror.publish_latest(&me, &[(asset, &fake_pm(&me))]);
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains(&format!("이 PC 의 pm: {} (그대로)\n", me.short())), "{run:?}");
    assert_eq!(std::fs::read(lab.install()).unwrap(), install_before);
    lab.no_leftovers();

    outside_project(&lab, &checkout_text, &checkout_identity);
    interrupts(&lab, &url);
    import_lays_record(&lab);
}

/// 개발 checkout 은 원격을 받고, HEAD 를 빌드한 파일이 없으면 `cargo` 로 빌드한 뒤 설치본을 바꾼다. `cargo` 는 인자를 적고 그 커밋의 가짜 `pm` 을
/// 만드는 시험 스크립트다. 미리보기는 받지도 빌드하지도 않고, 빌드 실패, 다른 커밋의 결과, 갈라진 브랜치, 닿지 못하는 원격, Ctrl+C 는 설치본을
/// 그대로 둔다. 같은 커밋이면 빌드하지 않는다.
#[cfg(unix)]
#[test]
fn checkout_is_received_and_built() {
    let lab = Lab::new();
    let tmp = &lab.home.tmp;
    let git = |dir: &Path, args: &[&str]| common::git(tmp, dir, args);
    let (origin, seed, checkout) = (lab.dir.join("origin.git"), lab.dir.join("seed"), lab.dir.join("dev"));
    git(&lab.dir, &["init", "-q", "--bare", "--initial-branch=main", origin.to_str().unwrap()]);
    git(&lab.dir, &["clone", "-q", origin.to_str().unwrap(), seed.to_str().unwrap()]);
    let advance = |name: &str| {
        git(&seed, &["commit", "-q", "--allow-empty", "-m", name]);
        git(&seed, &["push", "-q", "origin", "HEAD:main"]);
        git(&seed, &["rev-parse", "HEAD"]).trim().to_string()
    };
    let first = advance("first");
    git(&lab.dir, &["clone", "-q", origin.to_str().unwrap(), checkout.to_str().unwrap()]);
    let second = advance("second");
    let head = || git(&checkout, &["rev-parse", "HEAD"]).trim().to_string();

    let (bin, log, base) = (lab.dir.join("cargo-bin"), lab.dir.join("cargo.log"), lab.dir.join("fake-pm-base"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(&base, fake_pm_base()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$PM_FAKE_CARGO\" in\n  fail) exit 101 ;;\n  wait) sleep 30 ;;\n  stale) commit={stale} ;;\n  *) commit=$(git rev-parse HEAD) ;;\nesac\n\
         mkdir -p \"$7/release\"\n{{ cat '{base}'; printf '\\n#pm-fake-identity=v3.0.0 %s\\n' \"$commit\"; }} > \"$7/release/new\"\nchmod 755 \"$7/release/new\"\nmv \"$7/release/new\" \"$7/release/pm\"\n",
        log = log.display(),
        base = base.display(),
        stale = "e".repeat(40)
    );
    write_executable(&bin.join("cargo"), script.as_bytes());
    let path = engine_support::path_with(&bin);
    let from = checkout.display().to_string();
    let run = |extra: &[&str], how: &str| {
        lab.run_with(&[&["update", "--from", &from][..], extra].concat(), &[("PATH", &path), ("PM_FAKE_CARGO", how.as_ref()), ("CARGO_TARGET_DIR", "/nonexistent/elsewhere".as_ref())])
    };
    let builds = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
    let before = std::fs::read(lab.install()).unwrap();
    let kept = |run: &Run, text: &str| {
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.contains(text), "{run:?}");
        assert_eq!(std::fs::read(lab.install()).unwrap(), before);
        lab.no_leftovers();
    };

    let preview = run(&["--dry-run"], "");
    assert_eq!(preview.code, 0, "{preview:?}");
    assert!(preview.out.ends_with(&format!("[dry-run] 바꾸기 전에 빌드한다: {from} ({})\n", short_commit(&first))), "{preview:?}");
    assert_eq!((head(), builds()), (first, 0));

    kept(&run(&[], "fail"), &format!("[중단] {from} 를 빌드하지 못했다(종료 코드 101)"));
    kept(&run(&[], "stale"), &format!("[중단] 빌드한 실행 파일이 checkout HEAD({})와 다르다: ", short_commit(&second)));
    assert_eq!((head(), builds()), (second.clone(), 2));

    let built = run(&[], "");
    assert_eq!(built.code, 0, "{built:?}");
    let args = std::fs::read_to_string(&log).unwrap().lines().last().unwrap().to_string();
    assert_eq!(args, format!("build --release --locked -p pm-cli --target-dir {from}/target"));
    let second_pm = fake_pm(&EngineIdentity { version: "v3.0.0".into(), commit: second.clone() });
    assert_eq!(std::fs::read(lab.install()).unwrap(), second_pm);
    // 이미 그 커밋을 빌드했으면 다시 빌드하지 않는다. 돌고 있는 pm 을 설치본으로 되돌리지 않도록 설치본의 정체와 같은지는 보지 않는다.
    lab.reset_install();
    let again = run(&[], "fail");
    assert_eq!((again.code, builds()), (0, 3), "{again:?}");
    lab.reset_install();

    // Ctrl+C 는 빌드에도 닿는다(터미널은 묶음 전체에 신호를 준다).
    let third = advance("third");
    let mut command = lab.home.command(&["update", "--from", &from]);
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.env("PATH", &path).env("PM_FAKE_LOG", &lab.fake_log).env("PM_FAKE_CARGO", "wait").spawn().unwrap();
    let started = std::time::Instant::now();
    while builds() < 4 {
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "빌드가 시작되지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(std::process::Command::new("kill").args(["-INT", "--", &format!("-{}", child.id())]).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!((std::fs::read(lab.install()).unwrap(), head()), (before.clone(), third));

    // 갈라진 브랜치, 닿지 못하는 원격. 올릴 곳이 없는 브랜치는 받지 않고 있는 커밋을 빌드한다.
    git(&checkout, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let mine = head();
    advance("fourth");
    kept(&run(&[], ""), &format!("[중단] {from} 를 원격의 최신으로 옮기지 못했다: "));
    std::fs::rename(&origin, lab.dir.join("away.git")).unwrap();
    kept(&run(&[], ""), &format!("[중단] {from} 의 원격에 닿지 못했다: "));
    assert_eq!((head(), builds()), (mine.clone(), 4));
    git(&checkout, &["switch", "-q", "-c", "local"]);
    let local = run(&[], "");
    assert_eq!((local.code, builds()), (0, 5), "{local:?}");
    assert_eq!(std::fs::read(lab.install()).unwrap(), fake_pm(&EngineIdentity { version: "v3.0.0".into(), commit: mine }));
}

/// 프로젝트 밖(위로 찾아도 홈이 없는 폴더)의 `pm update --from` 은 설치본만 바꾸고 완료 단계를 띄우지 않는다. `--finish` 는 홈이 있어야
/// 한다. 폴더는 OS 임시 폴더 아래다(작업공간 `target` 위는 홈일 수 있다).
fn outside_project(lab: &Lab, checkout: &str, checkout_identity: &EngineIdentity) {
    let outside = Tmp::new_in(&std::env::temp_dir(), "dist-outside");
    let fake_runs = lab.fake_runs().len();
    let pm = |args: &[&str]| {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp);
        let output = cmd.env("PATH", &lab.path).env("PM_FAKE_LOG", &lab.fake_log).args(args).current_dir(&outside.0).output().unwrap();
        Run { code: output.status.code().unwrap(), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    };
    let run = pm(&["update", "--from", checkout]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.ends_with("다른 프로젝트는 그 프로젝트에서 pm 을 처음 실행할 때 맞춘다\n"), "{run:?}");
    assert_eq!(std::fs::read(lab.install()).unwrap(), fake_pm(checkout_identity));
    assert_eq!(lab.fake_runs().len(), fake_runs, "프로젝트 밖은 완료 단계를 띄우지 않는다");
    lab.reset_install();
    refused(&pm(&["update", "--finish"]), "[중단] PM 홈을 찾지 못했다: ");
}

/// F-001 — 설치본을 바꾼 갱신에서 완료 자식(새 설치본의 `update --finish`)의 표준 출력 줄은 부모의 받기·확인·교체 줄 뒤에 온다. 표준
/// 출력이 파이프일 때(표준 오류는 따로)와 파일일 때(표준 출력·오류를 한 파일로, `> out 2>&1` 꼴) 둘 다 본다. 부모는 표준 출력이
/// 단말이 아니면 줄을 모아 두므로, 띄우기 전에 비우지 않으면 자식의 줄이 먼저 나온다.
#[test]
fn finish_child_output_follows_parent_lines() {
    const MARK: &str = "완료 자식 표식";
    let lab = Lab::new();
    let me = running();
    let url = lab.mirror.url();
    let asset = asset();
    let newer = identity("v9.0.0", '1');
    let newer_bytes = fake_pm(&newer);
    lab.mirror.publish_latest(&newer, &[(asset, &newer_bytes)]);
    let expected = [
        kept_line(&lab).trim_end().to_string(),
        format!("실행 파일 받기: {url}/latest/download/{asset}"),
        format!("✓ 실행 파일 확인: {asset} sha256 {} · {}", &sha256_hex(&newer_bytes)[..12], newer.short()),
        format!("✓ 이 PC 의 pm 을 바꿨다: {} → {} ({})", me.short(), newer.short(), lab.install().display()),
        "다른 프로젝트는 그 프로젝트에서 pm 을 처음 실행할 때 맞춘다".to_string(),
        MARK.to_string(),
    ];
    let command = || {
        let mut cmd = lab.home.command(&["update"]);
        cmd.env("PATH", &lab.path).env("PM_FAKE_LOG", &lab.fake_log).env("PM_FAKE_SAY", MARK);
        cmd
    };
    lab.pin(&me, &url);

    // 표준 출력이 파이프.
    let output = command().output().unwrap();
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(output.status.code(), Some(0), "{out}\n{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(out.lines().collect::<Vec<_>>(), expected, "{out}");

    // 표준 출력·오류가 한 파일.
    lab.reset_install();
    let file_path = lab.dir.join("order.out");
    let file = std::fs::File::create(&file_path).unwrap();
    let status = command().stdout(file.try_clone().unwrap()).stderr(file).status().unwrap();
    let text = std::fs::read_to_string(&file_path).unwrap();
    assert_eq!(status.code(), Some(0), "{text}");
    assert_eq!(text.lines().collect::<Vec<_>>(), expected, "{text}");
    assert_eq!(lab.fake_runs().len(), 2, "완료 자식은 갱신마다 한 번");
}

fn write_executable(path: &Path, bytes: &[u8]) {
    common::fake_exec::write_executable(path, bytes);
}

/// 받는 중 Ctrl+C(가짜 curl 이 기다린다)와 설치 잠금을 기다리는 중 Ctrl+C: 130, 기록·설치본 그대로, 받다 만 파일 0.
#[cfg(unix)]
fn interrupts(lab: &Lab, url: &str) {
    use std::time::{Duration, Instant};
    let me = running();
    lab.pin(&me, url);
    let newer = identity("v9.0.0", '1');
    lab.mirror.publish_latest(&newer, &[(asset(), &fake_pm(&newer))]);
    let slow = lab.dir.join("slow-curl");
    let slow_log = lab.dir.join("slow-curl.log");
    engine_support::curl_wrapper(&slow, &slow_log, true);
    let pin_before = lab.pin_text();
    let install_before = std::fs::read(lab.install()).unwrap();
    let interrupt = |pid: u32| {
        let status = std::process::Command::new("kill").args(["-INT", &pid.to_string()]).status().unwrap();
        assert!(status.success());
    };
    let wait_for = |done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(30), "기다리던 일이 일어나지 않았다");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut cmd = lab.home.command(&["update"]);
    let mut child = cmd.env("PATH", engine_support::path_with(&slow)).spawn().unwrap();
    wait_for(&|| slow_log.exists());
    interrupt(child.id());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!(lab.pin_text(), pin_before);
    assert_eq!(std::fs::read(lab.install()).unwrap(), install_before);
    lab.no_leftovers();

    let lock = lab.home.tmp.0.join(common::ISOLATED_USER_HOME).join(".local").join("share").join("project_manager").join("install.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || {
        let mut cmd = lab.home.command(&["update"]);
        let mut child = cmd.env("PATH", &lab.path).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(child.try_wait().unwrap().is_none(), "잠금을 기다려야 한다");
        interrupt(child.id());
        assert_eq!(child.wait().unwrap().code(), Some(130));
        Ok(())
    })
    .unwrap();
    assert_eq!(lab.pin_text(), pin_before);
    assert_eq!(std::fs::read(lab.install()).unwrap(), install_before);
    lab.no_leftovers();
}

#[cfg(not(unix))]
fn interrupts(_lab: &Lab, _url: &str) {}

/// `pm import --new` 은 기록(이 pm 의 정체·기본 받는 곳) 줄 셋을 두고 홈에 실행 파일 폴더·진입 스크립트를 두지 않는다. 다시 설치는
/// 기록의 받는 곳을 남긴다.
fn import_lays_record(lab: &Lab) {
    let me = running();
    let target = lab.dir.join("imported");
    // `--harness claude` 설치는 claude 실행 파일을 PATH 에서 찾고 하네스 설정 반영(R7-05)으로 한도를 조회한다 — 가짜 claude 를 앞에 둔다.
    let fake_bin = lab.dir.join("fake-harness");
    std::fs::create_dir_all(&fake_bin).unwrap();
    import_support::write_fake_harness(&fake_bin, "claude", &lab.dir.join("harness-calls"), import_support::FAKE_HARNESS_CODE);
    let import_path = engine_support::path_with(&fake_bin);
    let import = |args: &[&str]| {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp);
        cmd.env("PATH", &import_path);
        let output = cmd.args(args).current_dir(&lab.dir).output().unwrap();
        Run { code: output.status.code().unwrap(), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    };
    let target_text = target.display().to_string();
    let run = import(&["import", "--new", &target_text, "--harness", "claude", "--fill", "manual"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains(&kept_line(lab)), "{run:?}");
    assert!(!target.join(".project_manager").join("bin").exists());
    for name in ["pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd"] {
        assert!(!target.join(name).exists(), "{name}");
    }
    let pin_path = target.join(".project_manager").join("engine.pin");
    assert_eq!(std::fs::read_to_string(&pin_path).unwrap(), format!("version={}\ncommit={}\nrelease={DEFAULT_RELEASE_BASE}\n", me.version, me.commit));
    // 다시 설치(--into)는 받는 곳을 남긴다.
    let mirror = "file:///mirror/rel";
    let kept = std::fs::read_to_string(&pin_path).unwrap().replace(DEFAULT_RELEASE_BASE, mirror);
    std::fs::write(&pin_path, &kept).unwrap();
    common::git(&lab.home.tmp, &target, &["add", "-A"]);
    common::git(&lab.home.tmp, &target, &["commit", "-q", "-m", "installed"]);
    let run = import(&["import", "--into", &target_text, "--harness", "claude", "--fill", "manual"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read_to_string(&pin_path).unwrap(), kept);
}

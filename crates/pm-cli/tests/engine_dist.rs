//! 실행 파일 받기·확인·교체, 판 고정 확인, `--version`, `pm import` 의 실행 파일·판 고정·진입 스크립트(R6-07 설계 7·8·10·19장, AT-006).
//!
//! 받는 곳은 언제나 시험 폴더의 `file://` 릴리즈 거울이다(네트워크 0). Unix 는 받는 곳을 기록하는 curl 감싸개를 PATH 맨 앞에 두어
//! `file://` 밖 주소를 띄우지 않음과 curl 인자 꼴을 함께 본다. 홈은 시험 폴더 안의 임시 홈이고 언제나 `--home` 을 준다. 교체 대상은 임시
//! 홈의 `bin/pm` 이고 받은 실행 파일은 가짜 `pm`(예제 `fake_pm.rs`)이라 완료 단계 자식은 인자를 기록하고 `PM_FAKE_RC` 로 끝난다.

mod common;
mod engine_support;
mod import_support;

use common::update_home::{UpdateHome, CONF};
use common::{hermetic, Run};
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
        let path = std::env::join_paths(common::harness_free_path()).unwrap();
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

    fn pin(&self, identity: &EngineIdentity, release: &str, shipped: &str) {
        let pin = EnginePin { version: identity.version.clone(), commit: identity.commit.clone(), release: release.into(), shipped: shipped.into() };
        std::fs::write(self.home.path(PIN), render_pin(&pin)).unwrap();
    }

    fn pin_text(&self) -> String {
        self.home.read(PIN)
    }

    fn bin(&self, name: &str) -> PathBuf {
        self.home.path(".project_manager/bin").join(name)
    }

    fn exe_name() -> &'static str {
        if cfg!(windows) { "pm.exe" } else { "pm" }
    }

    /// 확인 전 파일·받다 만 파일이 `bin/` 에 남지 않았다.
    fn no_leftovers(&self) {
        let Ok(entries) = std::fs::read_dir(self.home.path(".project_manager/bin")) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with("pm.new") && !name.starts_with(".pm-fetch-"), "남은 파일: {name}");
        }
    }

    /// 파일 바이트(폴더 표지와 갱신 잠금 제외). Windows 는 지난 교체가 옆으로 옮겨 둔 옛 실행 파일(`pm.old-*.exe`)을 다음 실행이 치우므로
    /// 전후 비교에서 뺀다.
    fn files(&self) -> Vec<(String, Vec<u8>)> {
        let aside = |rel: &str| cfg!(windows) && rel.rsplit('/').next().is_some_and(|name| name.starts_with("pm.old-"));
        self.home.snapshot().into_iter().filter(|(rel, bytes)| bytes != b"<dir>" && !aside(rel)).collect()
    }

    fn fake_runs(&self) -> Vec<String> {
        std::fs::read_to_string(&self.fake_log).unwrap_or_default().lines().map(|line| line.split(" args=").nth(1).unwrap_or_default().replace('\u{1f}', " ")).collect()
    }
}

fn refused(run: &Run, prefix: &str) {
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with(prefix), "{prefix}\n{run:?}");
}

#[test]
fn engine_distribution_end_to_end() {
    let lab = Lab::new();
    let me = running();
    let url = lab.mirror.url();
    let asset = asset();
    let exe = Lab::exe_name();

    // ── `--version` 은 홈 없이 어디서나, 정체 줄 하나와 0. 하위 명령의 `--version` 은 해석 오류 2.
    for flag in ["--version", "-V"] {
        let output = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp).arg(flag).current_dir(&lab.dir).output().unwrap();
        assert_eq!((output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned()), (Some(0), format!("{}\n", me.version_line())));
    }
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp).args(["config", "--version"]).current_dir(&lab.dir).output().unwrap();
    assert_eq!(output.status.code(), Some(2));

    // ── 판 고정 확인: 같으면 돌고, 없음·꼴 틀림·판 다름은 1 이고 홈 파일을 건드리지 않는다. 완료·`--changes` 도 판이 다르면 멈춘다.
    assert_eq!(lab.run(&["config", "status"]).code, 0);
    let pin_shown = lab.home.path(PIN).display().to_string();
    std::fs::remove_file(lab.home.path(PIN)).unwrap();
    let before = lab.files();
    refused(&lab.run(&["config", "init"]), &format!("[중단] 판 고정 파일이 없다: {pin_shown} — "));
    assert_eq!(lab.files(), before);
    std::fs::write(lab.home.path(PIN), format!("version=v1\ncommit={}\nrelease=\nshipped=\n", me.commit)).unwrap();
    let before = lab.files();
    refused(&lab.run(&["config", "init"]), &format!("[중단] 판 고정 파일 꼴이 틀렸다: {pin_shown} (version 값 'v1' 이 맞지 않는다)"));
    assert_eq!(lab.files(), before);
    let old = identity("v0.0.1", 'a');
    lab.pin(&old, "", "");
    let before = lab.files();
    let mismatch = format!("[중단] 이 홈의 고정 판(v0.0.1 (aaaaaaaaaaaa))과 이 실행 파일({})이 다르다 — ", me.short());
    for args in [&["config", "init"][..], &["update", "--finish"], &["update", "--changes"], &["update", "--finish", "--dry-run"]] {
        refused(&lab.run(args), &mismatch);
    }
    assert_eq!(lab.files(), before);

    // ── 받는 곳 꼴: 빈 받는 곳(개발 판 고정)은 받지 않고, http 받는 곳은 판 고정 꼴 오류다.
    lab.pin(&me, "", &me.commit);
    refused(&lab.run(&["update"]), "[중단] 판 고정에 받을 곳이 없다(개발 판 고정) — ");
    std::fs::write(lab.home.path(PIN), format!("version={}\ncommit={}\nrelease=http://example.invalid/r\nshipped=\n", me.version, me.commit)).unwrap();
    refused(&lab.run(&["update"]), &format!("[중단] 판 고정 파일 꼴이 틀렸다: {pin_shown} (release 값 'http://example.invalid/r' 이 맞지 않는다)"));

    // ── 최신을 받아 바꾼다: 판 고정(판·커밋은 받은 정체, 받는 곳·shipped 그대로) → 교체 → 새 실행 파일의 `update --finish` 종료 코드 전달.
    let newer = identity("v9.0.0", '1');
    let newer_bytes = fake_pm(&newer);
    lab.mirror.publish(None, &[(asset, &newer_bytes)]);
    lab.pin(&me, &url, &me.commit);
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    let latest_url = format!("{url}/latest/download/{asset}");
    assert!(run.out.contains(&format!("실행 파일 받기: {latest_url}\n")), "{run:?}");
    assert!(run.out.contains(&format!("✓ 실행 파일 확인: {asset} sha256 {} · v9.0.0 (111111111111)\n", &sha256_hex(&newer_bytes)[..12])), "{run:?}");
    assert!(run.out.ends_with(&format!("✓ 실행 파일 교체: {} → v9.0.0 (111111111111)\n", me.short())), "{run:?}");
    assert_eq!(std::fs::read(lab.bin(exe)).unwrap(), newer_bytes);
    assert_eq!(lab.pin_text(), render_pin(&EnginePin { version: "v9.0.0".into(), commit: newer.commit.clone(), release: url.clone(), shipped: me.commit.clone() }));
    let home_text = lab.home.home.display().to_string();
    assert_eq!(lab.fake_runs(), [format!("--home {home_text} update --finish")]);
    lab.no_leftovers();
    // 자식 종료 코드 1 은 그대로 1.
    let run = lab.run_with(&["update"], &[("PM_FAKE_RC", "1".as_ref())]);
    assert_eq!(run.code, 1, "{run:?}");

    // ── `--to` 는 낮은 판으로도 받는다. 최신이 지금 판보다 낮으면 멈춘다.
    lab.pin(&me, &url, &me.commit);
    let lower = identity("v0.5.0", '2');
    lab.mirror.publish(Some("v0.5.0"), &[(asset, &fake_pm(&lower))]);
    assert_eq!(lab.run(&["update", "--to", "v0.5.0"]).code, 0);
    assert!(lab.pin_text().starts_with("version=v0.5.0\n"));
    lab.pin(&me, &url, &me.commit);
    lab.mirror.publish(None, &[(asset, &fake_pm(&identity("v0.0.1", '3')))]);
    let kept = std::fs::read(lab.bin(exe)).unwrap();
    let before = lab.files();
    refused(&lab.run(&["update"]), &format!("[중단] 최신 릴리즈(v0.0.1)가 지금 판({})보다 낮다 — 내리려면 --to v0.0.1", me.version));
    assert_eq!(lab.files(), before);

    // ── 받은 판이 요청한 판과 다름, 정체 줄 없음, SHA256SUMS 꼴·줄 수, 없는 판(curl 실패): 모두 1, 판 고정·실행 파일 그대로, 남는 파일 0.
    lab.mirror.publish(Some("v7.0.0"), &[(asset, &fake_pm(&identity("v7.0.1", '4')))]);
    refused(&lab.run(&["update", "--to", "v7.0.0"]), "[중단] 받은 판(v7.0.1 (444444444444))이 요청한 판(v7.0.0)과 다르다");
    lab.mirror.publish(Some("v6.0.0"), &[(asset, fake_pm_base())]);
    let staged = lab.bin(if cfg!(windows) { "pm.new.exe" } else { "pm.new" }).display().to_string();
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
    assert_eq!(lab.files(), before, "실패한 받기는 판 고정·실행 파일·출하 파일을 바꾸지 않는다");
    assert_eq!(std::fs::read(lab.bin(exe)).unwrap(), kept);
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
        assert_eq!(lab.run(&["update", "--to", "v8.0.0"]).code, 0);
        assert!(marker.exists(), "맞는 파일은 정체 확인에서 띄운다(대조군)");
        lab.pin(&me, &url, &me.commit);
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

    // ── curl 이 없으면(PATH 에 git 만) 받기 전에 멈춘다.
    #[cfg(unix)]
    {
        let only_git = lab.dir.join("only-git");
        std::fs::create_dir_all(&only_git).unwrap();
        std::os::unix::fs::symlink(engine_support::which("git").unwrap(), only_git.join("git")).unwrap();
        let mut cmd = lab.home.command(&["update"]);
        let output = cmd.env("PATH", &only_git).output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{err}");
        assert!(err.starts_with(&format!("[중단] curl 을 찾지 못했다 — curl 을 설치하거나 {latest_url} 를 받아 {} 에 둔다", lab.bin(exe).display())), "{err}");
    }

    // ── `--from <checkout>`: 같은 HEAD 면 바꾸고 받는 곳을 비운다. `.git` 없음·빌드 없음·HEAD 다름은 1.
    let checkout = lab.dir.join("up");
    std::fs::create_dir_all(&checkout).unwrap();
    common::git(&lab.home.tmp, &checkout, &["init", "-q", "-b", "main"]);
    common::git(&lab.home.tmp, &checkout, &["commit", "-q", "--allow-empty", "-m", "up"]);
    let head = common::git(&lab.home.tmp, &checkout, &["rev-parse", "HEAD"]).trim().to_string();
    let built_dir = checkout.join("target").join("release");
    std::fs::create_dir_all(&built_dir).unwrap();
    let built = built_dir.join(exe);
    let refused_missing = lab.run(&["update", "--from", &checkout.display().to_string()]);
    refused(&refused_missing, &format!("[중단] 빌드한 실행 파일이 없다: {} — cargo build --release --locked -p pm-cli 를 먼저 돌린다", built.display()));
    write_executable(&built, &fake_pm(&EngineIdentity { version: "v3.0.0".into(), commit: head.clone() }));
    let run = lab.run(&["update", "--from", &checkout.display().to_string()]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.starts_with(&format!("실행 파일 원본: {} · v3.0.0 ({})\n", built.display(), short_commit(&head))), "{run:?}");
    assert_eq!(lab.pin_text(), format!("version=v3.0.0\ncommit={head}\nrelease=\nshipped={}\n", me.commit));
    write_executable(&built, &fake_pm(&identity("v3.0.0", 'e')));
    refused(&lab.run(&["update", "--from", &checkout.display().to_string()]), &format!("[중단] checkout HEAD({})와 빌드한 실행 파일(eeeeeeeeeeee)이 다르다 — 다시 빌드한다", short_commit(&head)));
    let not_git = lab.dir.join("not-git");
    std::fs::create_dir_all(not_git.join("target").join("release")).unwrap();
    refused(&lab.run(&["update", "--from", &not_git.display().to_string()]), &format!("[중단] {} 는 git checkout 이 아니다(.git 없음)", not_git.display()));

    // ── 기본 원본: local.conf upstream.path 가 경로면 그 checkout(홈 뿌리 기준), URL 이면 받지 않고 멈춘다.
    write_executable(&built, &fake_pm(&EngineIdentity { version: "v3.0.0".into(), commit: head.clone() }));
    lab.pin(&me, &url, &me.commit);
    let conf = lab.home.path(".project_manager/local.conf");
    let original_conf = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{original_conf}upstream.path=../lab/up\n")).unwrap();
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.starts_with("실행 파일 원본: "), "{run:?}");
    lab.pin(&me, &url, &me.commit);
    std::fs::write(&conf, format!("{original_conf}upstream.path=https://example.invalid/x.git\n")).unwrap();
    refused(&lab.run(&["update"]), "[중단] local.conf upstream.path 가 URL 이다('https://example.invalid/x.git') — v2 는 git 주소에서 받지 않는다.");
    std::fs::write(&conf, &original_conf).unwrap();

    // ── `--dry-run` 은 홈에 아무것도 쓰지 않는다(받는 파일은 OS 임시 폴더).
    lab.mirror.publish(None, &[(asset, &newer_bytes)]);
    let before = lab.home.snapshot();
    let run = lab.run(&["update", "--dry-run"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.ends_with(&format!(
        "[dry-run] 실행 파일: {} → v9.0.0 (111111111111) (바꾸지 않음)\n[dry-run] 출하 파일 미리보기는 바꾼 뒤 pm-update --dry-run --finish 로 본다.\n",
        me.short()
    )), "{run:?}");
    assert_eq!(lab.home.snapshot(), before);

    // ── 받은 정체가 지금과 같으면 바꾸지 않고 같은 프로세스에서 완료한다.
    lab.mirror.publish(None, &[(asset, &fake_pm(&me))]);
    let replaced_bin = std::fs::read(lab.bin(exe)).unwrap();
    let run = lab.run(&["update"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains(&format!("실행 파일: {} (그대로)\n", me.short())), "{run:?}");
    assert_eq!(std::fs::read(lab.bin(exe)).unwrap(), replaced_bin);
    lab.no_leftovers();

    // ── 완료의 첫 실행(shipped ≠ commit)은 진입 스크립트를 맞추고 shipped 를 쓴다. 다시 돌리면 그대로. 진입 스크립트 자리가 링크면
    // 출하 파일을 쓰기 전에 멈춘다.
    lab.home.commit();
    lab.pin(&me, &url, "");
    let run = lab.run(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("✓ 진입 스크립트 4개를 이 판 본문으로 바꿨다: pm-config.cmd, pm-config.sh, pm-update.cmd, pm-update.sh\n"), "{run:?}");
    assert_eq!(lab.pin_text(), format!("version={}\ncommit={}\nrelease={url}\nshipped={}\n", me.version, me.commit, me.commit));
    for (name, bytes, _) in pm_infra::entry_script::shipped_entries() {
        assert_eq!(std::fs::read(lab.home.path(name)).unwrap(), bytes, "{name}");
    }
    let again = lab.run(&["update", "--finish"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(!again.out.contains("진입 스크립트"), "{again:?}");
    #[cfg(unix)]
    {
        let outside = lab.dir.join("outside.sh");
        std::fs::write(&outside, "keep").unwrap();
        std::fs::remove_file(lab.home.path("pm-config.sh")).unwrap();
        std::os::unix::fs::symlink(&outside, lab.home.path("pm-config.sh")).unwrap();
        lab.pin(&me, &url, "");
        let before = lab.home.snapshot();
        refused(&lab.run(&["update", "--finish"]), "[중단] 진입 스크립트 자리가 일반 파일이 아닙니다(링크·폴더 등): pm-config.sh");
        assert_eq!(lab.home.snapshot(), before);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    interrupts(&lab, &url);
    import_lays_engine(&lab);
}

/// F-001 — 실행 파일을 바꾼 갱신에서 완료 자식(새 `bin/pm update --finish`)의 표준 출력 줄은 부모의 받기·확인·교체 줄 뒤에 온다.
/// 표준 출력이 파이프일 때(표준 오류는 따로)와 파일일 때(표준 출력·오류를 한 파일로, `> out 2>&1` 꼴) 둘 다 본다. 부모는 표준 출력이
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
    lab.mirror.publish(None, &[(asset, &newer_bytes)]);
    let expected = [
        format!("실행 파일 받기: {url}/latest/download/{asset}"),
        format!("✓ 실행 파일 확인: {asset} sha256 {} · {}", &sha256_hex(&newer_bytes)[..12], newer.short()),
        format!("✓ 실행 파일 교체: {} → {}", me.short(), newer.short()),
        MARK.to_string(),
    ];
    let command = || {
        let mut cmd = lab.home.command(&["update"]);
        cmd.env("PATH", &lab.path).env("PM_FAKE_LOG", &lab.fake_log).env("PM_FAKE_SAY", MARK);
        cmd
    };

    // 표준 출력이 파이프.
    lab.pin(&me, &url, &me.commit);
    let output = command().output().unwrap();
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(output.status.code(), Some(0), "{out}\n{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(out.lines().collect::<Vec<_>>(), expected, "{out}");

    // 표준 출력·오류가 한 파일.
    lab.pin(&me, &url, &me.commit);
    let file_path = lab.dir.join("order.out");
    let file = std::fs::File::create(&file_path).unwrap();
    let status = command().stdout(file.try_clone().unwrap()).stderr(file).status().unwrap();
    let text = std::fs::read_to_string(&file_path).unwrap();
    assert_eq!(status.code(), Some(0), "{text}");
    assert_eq!(text.lines().collect::<Vec<_>>(), expected, "{text}");
    assert_eq!(lab.fake_runs().len(), 2, "완료 자식은 갱신마다 한 번");
}

fn write_executable(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// 받는 중 Ctrl+C(가짜 curl 이 기다린다)와 갱신 잠금을 기다리는 중 Ctrl+C: 130, 판 고정 그대로, 받다 만 파일 0.
#[cfg(unix)]
fn interrupts(lab: &Lab, url: &str) {
    use std::time::{Duration, Instant};
    let me = running();
    lab.pin(&me, url, &me.commit);
    lab.mirror.publish(None, &[(asset(), &fake_pm(&identity("v9.0.0", '1')))]);
    let slow = lab.dir.join("slow-curl");
    let slow_log = lab.dir.join("slow-curl.log");
    engine_support::curl_wrapper(&slow, &slow_log, true);
    let pin_before = lab.pin_text();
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
    lab.no_leftovers();

    let lock = lab.home.path(".project_manager/.local/update.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || {
        let mut cmd = lab.home.command(&["update"]);
        let mut child = cmd.env("PATH", &lab.path).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(child.try_wait().unwrap().is_none(), "잠금을 기다려야 한다");
        assert_eq!(lab.pin_text(), pin_before);
        interrupt(child.id());
        assert_eq!(child.wait().unwrap().code(), Some(130));
        Ok(())
    })
    .unwrap();
    assert_eq!(lab.pin_text(), pin_before);
    lab.no_leftovers();
}

#[cfg(not(unix))]
fn interrupts(_lab: &Lab, _url: &str) {}

/// `pm import --new` 은 지금 실행 파일을 `bin/pm` 에, 판 고정(지금 정체·기본 받는 곳·shipped = 커밋)과 진입 스크립트 넷(이 실행 파일 안
/// 본문, `.sh` 만 실행 권한)을 둔다. 다시 설치는 판 고정의 받는 곳을 남긴다. `bin` 자리가 링크면 쓰기 전에 멈춘다.
fn import_lays_engine(lab: &Lab) {
    let me = running();
    let target = lab.dir.join("imported");
    // `--harness claude` 설치는 claude 실행 파일을 PATH 에서 찾고 하네스 설정 반영(R7-05)으로 한도를 조회한다 — 가짜 claude 를 앞에 둔다.
    let fake_bin = lab.dir.join("fake-harness");
    std::fs::create_dir_all(&fake_bin).unwrap();
    import_support::write_fake_harness(&fake_bin, "claude", &lab.dir.join("harness-calls"), import_support::FAKE_HARNESS_CODE);
    let import_path = std::env::join_paths(std::iter::once(fake_bin).chain(std::env::split_paths(&lab.path))).unwrap();
    let import = |args: &[&str]| {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.home.tmp);
        let user_home = lab.home.tmp.0.join("user-home");
        cmd.env("HOME", &user_home).env("USERPROFILE", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config")).env("PATH", &import_path);
        let output = cmd.args(args).current_dir(&lab.dir).output().unwrap();
        Run { code: output.status.code().unwrap(), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() }
    };
    let target_text = target.display().to_string();
    let run = import(&["import", "--new", &target_text, "--harness", "claude", "--fill", "manual"]);
    assert_eq!(run.code, 0, "{run:?}");
    let placed = target.join(".project_manager").join("bin").join(Lab::exe_name());
    assert_eq!(std::fs::read(&placed).unwrap(), std::fs::read(env!("CARGO_BIN_EXE_pm")).unwrap());
    let pin_path = target.join(".project_manager").join("engine.pin");
    assert_eq!(std::fs::read_to_string(&pin_path).unwrap(), format!("version={}\ncommit={1}\nrelease={DEFAULT_RELEASE_BASE}\nshipped={1}\n", me.version, me.commit));
    for (name, bytes, executable) in pm_infra::entry_script::shipped_entries() {
        let path = target.join(name);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
        assert!(!String::from_utf8_lossy(&bytes).contains("python"), "{name}");
        assert!(run.out.contains(&format!("  [copy] {}\n", path.display())), "{name}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0, executable, "{name}");
            assert_ne!(std::fs::metadata(&placed).unwrap().permissions().mode() & 0o111, 0);
        }
        let _ = executable;
    }
    // 다시 설치(--into)는 받는 곳을 남긴다.
    let mirror = "file:///mirror/rel";
    let kept = std::fs::read_to_string(&pin_path).unwrap().replace(DEFAULT_RELEASE_BASE, mirror);
    std::fs::write(&pin_path, &kept).unwrap();
    common::git(&lab.home.tmp, &target, &["add", "-A"]);
    common::git(&lab.home.tmp, &target, &["commit", "-q", "-m", "installed"]);
    let run = import(&["import", "--into", &target_text, "--harness", "claude", "--fill", "manual"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read_to_string(&pin_path).unwrap(), kept);
    #[cfg(unix)]
    {
        let bin = target.join(".project_manager").join("bin");
        let elsewhere = lab.dir.join("bin-elsewhere");
        std::fs::rename(&bin, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &bin).unwrap();
        let before = std::fs::read(elsewhere.join("pm")).unwrap();
        let pin_before = std::fs::read(&pin_path).unwrap();
        let run = import(&["import", "--into", &target_text, "--harness", "claude", "--fill", "manual"]);
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.contains("실행 파일·판 고정 자리가 안전하지 않습니다(링크·폴더·일반 파일 아님): .project_manager/bin"), "{run:?}");
        assert_eq!(std::fs::read(elsewhere.join("pm")).unwrap(), before);
        assert_eq!(std::fs::read(&pin_path).unwrap(), pin_before);
    }
}

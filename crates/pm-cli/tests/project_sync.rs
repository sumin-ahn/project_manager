//! 맞춤 갈래 명령의 자동 맞추기(T-1181 S3절, AT-012) — 맞춘 판 기록이 이 pm 보다 옛 판인 홈에서 `board list` 는 프로젝트 파일을 맞춘 뒤
//! 돈다. 맞추기 줄은 표준 오류에만 가고 표준 출력은 맞춘 홈의 출력과 같다. 홈 갱신 잠금을 쥔 동안 띄운 두 명령은 한쪽만 맞춘다. 기록이 새 판이면 멈추고
//! 아무것도 바꾸지 않는다. 맞추기가 실패하면 본 명령을 돌지 않고 기록을 바꾸지 않는다. 홈은 `pm import` 로 만든 시험 폴더 안의 홈이다.

use crate::import_support;

use crate::common::{bare_remote, git};
use import_support::{Lab, RECEIPT};
use pm_core::shipped_record::render_install_receipt;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

const SYNCED_HEAD: &str = "[맞춤] 이 프로젝트 파일을 pm ";

fn pin_path(home: &Path) -> PathBuf {
    home.join(".project_manager").join("engine.pin")
}

/// 기록의 판을 바꾼다(커밋은 이 pm 그대로).
fn set_version(home: &Path, version: &str) {
    let me = pm_cli::engine_identity();
    let text = std::fs::read_to_string(pin_path(home)).unwrap();
    std::fs::write(pin_path(home), text.replace(&format!("version={}", me.version), &format!("version={version}"))).unwrap();
}

/// 홈 트리 바이트(`.git` 제외).
fn files(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// 잠금을 기다리는 명령을 기다리는 한도(넘으면 시험 실패). 쓰는 `wait_on_lock` 이 Linux 전용이다.
#[cfg(target_os = "linux")]
const LOCK_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// `child` 가 `lock` 을 열고 기다리는 것을 본다(Linux: 그 프로세스의 열린 파일에 잠금 파일이 든다). 잠금 밖 판정은 잠금 파일을 열기 전이다.
#[cfg(target_os = "linux")]
fn wait_on_lock(child: &mut std::process::Child, lock: &Path) {
    let lock = lock.canonicalize().unwrap();
    let fds = PathBuf::from(format!("/proc/{}/fd", child.id()));
    // 막 실행되는 자식에는 이 시험이 쥔 잠금 파일의 손잡이가 잠깐 남아 있다. 명령 줄이 `pm` 의 것이 된 뒤의 손잡이만 본다.
    let command = PathBuf::from(format!("/proc/{}/cmdline", child.id()));
    let runs = || std::fs::read(&command).is_ok_and(|text| text.split(|byte| *byte == 0).next().is_some_and(|program| program.ends_with(b"/pm")));
    let started = std::time::Instant::now();
    loop {
        assert!(child.try_wait().unwrap().is_none(), "잠금을 쥔 동안 명령이 끝났다");
        let holds = runs() && std::fs::read_dir(&fds).map(|entries| entries.flatten().any(|entry| std::fs::read_link(entry.path()).is_ok_and(|target| target == lock))).unwrap_or(false);
        if holds {
            return;
        }
        assert!(started.elapsed() < LOCK_WAIT_LIMIT, "명령이 잠금 파일을 열지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Linux 밖에서는 열린 파일을 볼 길이 없어 넉넉히 기다린 뒤 아직 도는지만 본다.
#[cfg(not(target_os = "linux"))]
fn wait_on_lock(child: &mut std::process::Child, _lock: &Path) {
    const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);
    std::thread::sleep(SETTLE);
    assert!(child.try_wait().unwrap().is_none(), "잠금을 쥔 동안 명령이 끝났다");
}

#[test]
fn sync_branch_commands_sync_behind_homes_first() {
    let lab = Lab::new("project-sync");
    let home = lab.installed("home", "claude", &[]);
    let me = pm_cli::engine_identity();
    let synced_pin = std::fs::read_to_string(pin_path(&home)).unwrap();
    let baseline = lab.pm(&home, &["board", "list"]);
    assert_eq!((baseline.code, baseline.err.as_str()), (0, ""), "{baseline:?}");

    // ── 옛 판: 맞춘 뒤 돈다. 표준 출력은 맞춘 홈과 같고, 맞추기 줄은 표준 오류에만. 기록은 이 pm 으로.
    set_version(&home, "v0.0.1");
    let run = lab.pm(&home, &["board", "list"]);
    assert_eq!((run.code, run.out.as_str()), (0, baseline.out.as_str()), "{run:?}");
    assert!(!run.out.contains("[맞춤]"));
    let summary = run.err.lines().find(|line| line.starts_with(SYNCED_HEAD)).unwrap_or_else(|| panic!("맞춤 줄 없음: {run:?}"));
    assert!(summary.starts_with(&format!("{SYNCED_HEAD}v0.0.1 → {} 으로 맞췄다 (바뀐 파일 ", me.version)), "{summary}");
    assert!(summary.ends_with("개)"), "{summary}");
    assert_eq!(std::fs::read_to_string(pin_path(&home)).unwrap(), synced_pin);
    // 다음 명령은 맞추지 않는다.
    let again = lab.pm(&home, &["board", "list"]);
    assert_eq!((again.code, again.out.as_str(), again.err.as_str()), (0, baseline.out.as_str(), ""), "{again:?}");

    // ── 동시에 띄운 두 명령은 한쪽만 맞춘다. 시험이 홈 갱신 잠금을 쥔 채 둘을 띄워, 둘 다 잠금 밖 판정에서 옛 판을 보고 잠금을 기다리게
    // 한 뒤 놓는다(잠금 안 다시 읽기가 없으면 둘 다 맞춘다).
    set_version(&home, "v0.0.1");
    let lock = home.join(".project_manager").join(".local").join("update.lock");
    let mut children: Vec<std::process::Child> = Vec::new();
    pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || {
        for _ in 0..2 {
            let mut child = lab
                .pm_command(&home, &home, &["board", "list"], &lab.fake_path(), &[])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            wait_on_lock(&mut child, &lock);
            children.push(child);
        }
        Ok(())
    })
    .unwrap();
    let outputs: Vec<std::process::Output> = children.into_iter().map(|child| child.wait_with_output().unwrap()).collect();
    for output in &outputs {
        assert_eq!((output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned()), (Some(0), baseline.out.clone()));
    }
    let syncing = outputs.iter().filter(|output| String::from_utf8_lossy(&output.stderr).contains(SYNCED_HEAD)).count();
    assert_eq!(syncing, 1, "두 명령이 둘 다 맞췄거나 아무도 맞추지 않았다");
    assert_eq!(std::fs::read_to_string(pin_path(&home)).unwrap(), synced_pin);

    // ── 새 판: 1 이고 아무것도 바꾸지 않는다.
    let major: u64 = me.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
    set_version(&home, &format!("v{}.0.0", major + 1));
    let before = files(&home);
    let ahead = lab.pm(&home, &["board", "list"]);
    assert_eq!((ahead.code, ahead.out.as_str()), (1, ""), "{ahead:?}");
    assert_eq!(ahead.err, format!("[중단] 이 프로젝트는 pm v{}.0.0 으로 맞춰져 있다. 이 PC 의 pm 은 {} 이다. pm update 로 올린다\n", major + 1, me.version));
    assert_eq!(files(&home), before);

    // ── 맞추기 실패(설치 기록에 등록되지 않은 이름, 설치 기록 없음): 본 명령을 돌지 않고(표준 출력 0바이트) 기록을 바꾸지 않는다.
    std::fs::write(pin_path(&home), &synced_pin).unwrap();
    set_version(&home, "v0.0.1");
    let receipt = home.join(".project_manager").join("install.json");
    let recorded = std::fs::read_to_string(&receipt).unwrap();
    std::fs::write(&receipt, recorded.replace("\"claude\"", "\"claude\", \"codx\"")).unwrap();
    let before = files(&home);
    let misspelled = lab.pm(&home, &["board", "list"]);
    assert_eq!((misspelled.code, misspelled.out.as_str()), (1, ""), "{misspelled:?}");
    assert!(misspelled.err.starts_with("[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: codx. "), "{misspelled:?}");
    assert_eq!(files(&home), before);
    std::fs::remove_file(&receipt).unwrap();
    let pin_before = std::fs::read(pin_path(&home)).unwrap();
    let failed = lab.pm(&home, &["board", "list"]);
    assert_eq!((failed.code, failed.out.as_str()), (1, ""), "{failed:?}");
    assert!(
        failed.err.ends_with(&format!("[중단] 프로젝트 파일을 pm {} 으로 맞추지 못했다: 출하 파일 맞추기가 멈췄다. 고친 뒤 다시 실행한다\n", me.version)),
        "{failed:?}"
    );
    assert_eq!(std::fs::read(pin_path(&home)).unwrap(), pin_before);
}

/// `--new` 로 만든 홈에 올릴 원격을 붙인다.
fn give_remote(lab: &Lab, home: &Path) -> PathBuf {
    let remote = lab.at("home-remote.git");
    bare_remote(&lab.tmp, &remote);
    git(&lab.tmp, home, &["branch", "-M", "main"]);
    git(&lab.tmp, home, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&lab.tmp, home, &["push", "-q", "-u", "origin", "main"]);
    remote
}

/// 옛 판이 맞춘 홈을 원격까지 만든다.
fn share_old_version(lab: &Lab, home: &Path) {
    set_version(home, "v0.0.1");
    std::fs::write(home.join(ROLE), "옛 판의 글\n").unwrap();
    git(&lab.tmp, home, &["add", ".project_manager/engine.pin", ROLE]);
    git(&lab.tmp, home, &["commit", "-q", "-m", "old"]);
    git(&lab.tmp, home, &["push", "-q", "origin", "main"]);
}

const ROLE: &str = ".project_manager/wiki/pm_role.md";

/// 맞춘 파일은 커밋되어 원격에 오르고, 사용자가 고친 진입 문서와 git 이 무시하는 파일은 들지 않는다. 다른 clone 은 받기만 한다. 원격에
/// 닿지 못하면 자동 맞추기는 알리고 본 명령을 돌며, `pm update` 는 1 이고 원격이 돌아온 뒤의 `pm update` 가 마저 올린다.
#[test]
fn synced_files_reach_the_remote() {
    let lab = Lab::new("project-sync-push");
    let home = lab.installed("home", "claude", &[]);
    let version = pm_cli::engine_identity().version;
    let remote = give_remote(&lab, &home);
    let on_remote = |rel: &str| git(&lab.tmp, &remote, &["show", &format!("main:{rel}")]);
    let shipped = std::fs::read_to_string(home.join(ROLE)).unwrap();
    let mine = std::fs::read_to_string(home.join("CLAUDE.md")).unwrap() + "내가 고친 줄\n";

    share_old_version(&lab, &home);
    let other = lab.at("other");
    git(&lab.tmp, lab.root(), &["clone", "-q", remote.to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(home.join("CLAUDE.md"), &mine).unwrap();
    let run = lab.pm(&home, &["board", "list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.lines().any(|line| line.starts_with(SYNCED_HEAD) && line.ends_with("개)")), "{run:?}");
    assert!(!run.err.contains("올리지 못했다"), "{run:?}");
    assert_eq!(on_remote(ROLE), shipped);
    assert!(on_remote(".project_manager/engine.pin").contains(&format!("version={version}")));
    assert_eq!(git(&lab.tmp, &remote, &["log", "-1", "--format=%s", "main"]), format!("pm update {version}\n"));
    assert_eq!(git(&lab.tmp, &remote, &["show", "--name-only", "--format=", "main"]), ".project_manager/engine.pin\n.project_manager/wiki/pm_role.md\n");
    assert_eq!(std::fs::read_to_string(home.join("CLAUDE.md")).unwrap(), mine);

    // 다른 clone 은 앞에서 올린 것을 받아 쓴다. 커밋을 더 만들지 않는다.
    let landed = git(&lab.tmp, &remote, &["rev-parse", "main"]);
    let received = lab.pm(&other, &["board", "list"]);
    assert_eq!(received.code, 0, "{received:?}");
    assert!(!received.err.contains(SYNCED_HEAD), "{received:?}");
    assert_eq!((git(&lab.tmp, &other, &["rev-parse", "HEAD"]), git(&lab.tmp, &remote, &["rev-parse", "main"])), (landed.clone(), landed));

    // 원격에 닿지 못한다.
    share_old_version(&lab, &home);
    let away = lab.at("away.git");
    std::fs::rename(&remote, &away).unwrap();
    let head = git(&lab.tmp, &home, &["rev-parse", "HEAD"]);
    let run = lab.pm(&home, &["board", "list"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("[맞춤] 맞춘 파일을 올리지 못했다. 파일은 그대로 있고 pm update 가 올린다: "), "{run:?}");
    let run = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[중단] 맞춘 파일을 올리지 못했다. "), "{run:?}");
    assert_eq!(git(&lab.tmp, &home, &["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read_to_string(home.join(ROLE)).unwrap(), shipped);
    std::fs::rename(&away, &remote).unwrap();
    let run = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(on_remote(ROLE), shipped);
    assert_eq!(std::fs::read_to_string(home.join("CLAUDE.md")).unwrap(), mine);
}

/// 받아들인 하네스 설정과 `config apply` 가 바꾼 설정은 원격에 오르고, git 이 무시하는 파일과 사용자의 다른 변경은 들지 않는다. 닿지 못하면
/// 1 이고 같은 명령이 마저 올린다.
#[test]
fn accepted_adapter_settings_reach_the_remote() {
    const SETTINGS: &str = ".claude/settings.json";
    let lab = Lab::new("project-sync-accept");
    let home = lab.installed("home", "claude", &[]);
    let remote = give_remote(&lab, &home);
    let shipped = std::fs::read_to_string(home.join(SETTINGS)).unwrap();
    std::fs::write(home.join(SETTINGS), "{}\n").unwrap();
    git(&lab.tmp, &home, &["commit", "-qam", "mine"]);
    git(&lab.tmp, &home, &["push", "-q"]);
    let entry = std::fs::read_to_string(home.join("CLAUDE.md")).unwrap() + "내가 고친 줄\n";
    std::fs::write(home.join("CLAUDE.md"), entry).unwrap();
    let status = || git(&lab.tmp, &home, &["status", "--porcelain"]);
    let on_remote = || git(&lab.tmp, &remote, &["show", &format!("main:{SETTINGS}")]);
    let accept = ["config", "sync-adapter-config", "--accept", SETTINGS];
    let away = lab.at("away.git");
    std::fs::rename(&remote, &away).unwrap();
    let run = lab.pm(&home, &accept);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("오류: 바뀐 파일을 올리지 못했다. 파일은 그대로 있고 같은 명령이나 pm update 가 올린다: "), "{run:?}");
    std::fs::rename(&away, &remote).unwrap();
    let run = lab.pm(&home, &accept);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("✓ 바뀐 파일을 기록했다\n"), "{run:?}");
    assert_eq!((on_remote(), status().as_str()), (shipped, " M CLAUDE.md\n"));

    let limit = ["config", "apply", "--json", "--set", "ctx.checkpoint_at_pct=41"];
    let run = lab.pm(&home, &limit);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert_eq!(run.out.lines().count(), 1, "{run:?}");
    assert_eq!(status(), " M CLAUDE.md\n");
}

/// 앞 판이 깐 옛 스킬과 앞 판의 진입 문서가 있는 홈으로 만든다. 스킬은 사용자가 고쳤다.
fn as_an_older_home(home: &Path) {
    fn at<'v>(value: &'v mut JValue, key: &str) -> &'v mut JValue {
        let JValue::Obj(entries) = value else { panic!("{key} 를 담은 값이 객체가 아니다") };
        &mut entries.iter_mut().find(|(name, _)| name == key).unwrap_or_else(|| panic!("{key} 가 없다")).1
    }
    let mut receipt = loads(&import_support::read(home, RECEIPT)).unwrap();
    let shipped = at(&mut receipt, "shipped");
    let skill = at(shipped, ".claude/skills/pm/SKILL.md").clone();
    *at(at(shipped, "CLAUDE.md"), "template_sha256") = JValue::Str("0".repeat(64));
    let JValue::Obj(entries) = shipped else { unreachable!() };
    entries.push((OLD_SKILL.to_string(), skill));
    import_support::write(home, RECEIPT, &render_install_receipt(&receipt));
    import_support::write(home, OLD_SKILL, "내가 고친 옛 스킬\n");
    set_version(home, "v0.0.1");
}

const OLD_SKILL: &str = ".claude/skills/pm-ticket/SKILL.md";

/// 한 PC 의 두 프로젝트. 하나는 `pm update` 로, 다른 하나는 다른 명령이 맞춘다. 둘 다 남긴 옛 스킬과 바뀐 진입 문서의 이름을 보이고, 사용자의
/// 파일과 다른 명령의 표준 출력은 그대로다.
#[test]
fn kept_files_are_named_whichever_command_syncs() {
    const OWNED: &str = ".project_manager/wiki/pm_role.local.md";
    let lab = Lab::new("project-sync-kept");
    let (first, second) = (lab.installed("first", "claude", &[]), lab.installed("second", "claude", &[]));
    let kept = format!("    - {OLD_SKILL}\n");
    const ENTRY: &str = "인스턴스 소유 템플릿 변경 — CLAUDE.md · ";
    let owned = "## 보호 영역\n\nsrc/core/**\n";

    as_an_older_home(&first);
    let run = lab.pm(&first, &["update", "--finish"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains(&kept) && run.out.contains(ENTRY), "{run:?}");

    for args in [&["board", "list"][..], &["config", "apply", "--json"]] {
        let baseline = lab.pm(&second, args);
        assert_eq!((baseline.code, baseline.err.as_str()), (0, ""), "{baseline:?}");
        as_an_older_home(&second);
        import_support::write(&second, OWNED, owned);
        let run = lab.pm(&second, args);
        assert_eq!((run.code, run.out.as_str()), (0, baseline.out.as_str()), "{run:?}");
        let (kept_at, entry_at, synced_at) = (run.err.find(&kept), run.err.find(ENTRY), run.err.find(SYNCED_HEAD));
        assert!(kept_at.is_some() && kept_at < entry_at && entry_at < synced_at, "{args:?}: {}", run.err);
        assert_eq!(import_support::read(&second, OLD_SKILL), "내가 고친 옛 스킬\n");
        assert_eq!(import_support::read(&second, OWNED), owned);
        // 한 번만 알린다.
        let again = lab.pm(&second, args);
        assert_eq!((again.code, again.out.as_str(), again.err.as_str()), (0, baseline.out.as_str(), ""), "{again:?}");
    }
}

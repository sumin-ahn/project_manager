//! 맞춤 갈래 명령의 자동 맞추기(T-1181 S3절, AT-012) — 맞춘 판 기록이 이 pm 보다 옛 판인 홈에서 `board list` 는 프로젝트 파일을 맞춘 뒤
//! 돈다. 맞추기 줄은 표준 오류에만 가고 표준 출력은 맞춘 홈의 출력과 같다. 홈 갱신 잠금을 쥔 동안 띄운 두 명령은 한쪽만 맞춘다. 기록이 새 판이면 멈추고
//! 아무것도 바꾸지 않는다. 맞추기가 실패하면 본 명령을 돌지 않고 기록을 바꾸지 않는다. 홈은 `pm import` 로 만든 시험 폴더 안의 홈이다.

use crate::import_support;

use import_support::Lab;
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
    let started = std::time::Instant::now();
    loop {
        assert!(child.try_wait().unwrap().is_none(), "잠금을 쥔 동안 명령이 끝났다");
        let holds = std::fs::read_dir(&fds).map(|entries| entries.flatten().any(|entry| std::fs::read_link(entry.path()).is_ok_and(|target| target == lock))).unwrap_or(false);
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
    assert!(summary.ends_with("). 커밋은 직접 한다: git status"), "{summary}");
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

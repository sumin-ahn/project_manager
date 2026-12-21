//! `pm import` 의 PC 설치(T-1181 S5절, AT-011) — 이 PC 의 `pm`(설치본)을 격리 사용자 홈 아래 설치 폴더에 놓고, 대상이 있으면 그 뒤 홈을
//! 만든다. 홈에는 실행 파일 폴더·진입 스크립트를 두지 않고 맞춘 판 기록 줄 셋만 쓴다. 가림(PATH 앞 폴더의 다른 `pm`)·설치 자리의 pm 이
//! 아닌 파일은 쓰기 전에 멈춘다. 실제 `~/.local/bin`·`%LOCALAPPDATA%`·사용자 PATH 는 건드리지 않는다(PATH 는 시험 폴더만).

use crate::common;
use crate::import_support;

use common::Run;
use import_support::Lab;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use std::path::{Path, PathBuf};

/// 폴더 아래 파일 경로와 바이트(없으면 빈 목록).
fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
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

/// 격리 자료 자리(설치 잠금이 든다).
fn data_root(lab: &Lab) -> PathBuf {
    let home = lab.root().join(common::ISOLATED_USER_HOME);
    if cfg!(windows) {
        home.join("AppData").join("Local").join("project_manager")
    } else {
        home.join(".local").join("share").join("project_manager")
    }
}

fn import_on(lab: &Lab, args: &[&str], path: &std::ffi::OsStr) -> Run {
    let mut argv = vec!["import"];
    argv.extend_from_slice(args);
    lab.pm_with(lab.root(), lab.root(), &argv, path, &[])
}

#[test]
fn import_places_the_pc_pm_and_lays_only_the_record() {
    let lab = Lab::new("pc-install");
    let install = common::isolated_install(lab.root());
    let shown = install.display().to_string();
    std::fs::remove_file(&install).unwrap();

    // ── `--dry-run` 은 아무것도 쓰지 않는다.
    let before = (tree(&install.parent().unwrap().to_path_buf()), tree(&data_root(&lab)));
    let dry = lab.import(&["--dry-run"]);
    assert_eq!(dry.code, 0, "{dry:?}");
    assert!(dry.out.starts_with(&format!("[dry-run] 설치본을 놓는다: {shown} (pm ")), "{dry:?}");
    assert_eq!((tree(&install.parent().unwrap().to_path_buf()), tree(&data_root(&lab))), before);

    // ── 첫 실행은 놓는다(이 실행 파일과 같은 바이트, 실행 권한). 두 번째는 그대로.
    let first = lab.import(&[]);
    assert_eq!((first.code, first.err.as_str()), (0, ""), "{first:?}");
    assert!(first.out.starts_with(&format!("✓ 설치본: {shown} (pm ")), "{first:?}");
    assert_eq!(std::fs::read(&install).unwrap(), std::fs::read(env!("CARGO_BIN_EXE_pm")).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&install).unwrap().permissions().mode() & 0o777, 0o755);
    }
    let second = lab.import(&[]);
    assert_eq!((second.code, second.out.clone()), (0, common::kept_install_line(lab.root())), "{second:?}");

    // ── 설치 폴더가 PATH 에 없으면(Linux) 알림 한 줄과 0.
    #[cfg(unix)]
    {
        let path = std::env::join_paths([lab.fake_bin.clone()]).unwrap();
        let run = import_on(&lab, &[], &path);
        assert_eq!(run.code, 0, "{run:?}");
        assert_eq!(
            run.err,
            format!("[알림] {} 이 PATH 에 없다. 다시 로그인하거나 이 셸에서 export PATH=\"$HOME/.local/bin:$PATH\" 를 실행한 뒤 하네스를 띄운다\n", install.parent().unwrap().display())
        );
    }

    // ── 가림: PATH 의 설치 폴더 앞 폴더에 실행 가능한 `pm` 이 있으면 1, 설치 폴더·자료 자리·대상에 아무것도 쓰지 않는다.
    let shadow_dir = lab.at("shadow-bin");
    let shadow = shadow_dir.join(if cfg!(windows) { "pm.exe" } else { "pm" });
    std::fs::create_dir_all(&shadow_dir).unwrap();
    common::fake_exec::write_executable(&shadow, b"#!/bin/sh\nexit 0\n");
    std::fs::remove_file(&install).unwrap();
    let shadowed_path = std::env::join_paths([shadow_dir.clone(), install.parent().unwrap().to_path_buf(), lab.fake_bin.clone()]).unwrap();
    let target = lab.at("shadowed-home");
    let before = (tree(&install.parent().unwrap().to_path_buf()), tree(&data_root(&lab)));
    let run = import_on(&lab, &["--new", &target.display().to_string(), "--harness", "claude"], &shadowed_path);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(
        run.err,
        format!(
            "[중단] PATH 에서 다른 pm 이 먼저 찾힌다: {}. 그 프로그램을 지우거나 PATH 에서 {} 을 앞에 둔 뒤 다시 실행한다\n",
            shadow.display(),
            install.parent().unwrap().display()
        )
    );
    assert_eq!((tree(&install.parent().unwrap().to_path_buf()), tree(&data_root(&lab))), before);
    assert!(!target.exists(), "가림이면 대상 폴더를 만들지 않는다");

    // ── 설치 자리에 pm 이 아닌 파일: 1 과 바이트 그대로.
    std::fs::write(&install, b"not a program\n").unwrap();
    let run = lab.import(&[]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(run.err, format!("[중단] 설치 자리에 pm 이 아닌 파일이 있다: {shown}. 그 파일을 옮긴 뒤 다시 실행한다\n"));
    assert_eq!(std::fs::read(&install).unwrap(), b"not a program\n");
    std::fs::remove_file(&install).unwrap();

    // ── `--new`: 설치 뒤 홈을 만든다. 홈에 실행 파일 폴더·진입 스크립트가 없고 기록은 줄 셋이다.
    let home = lab.at("home");
    let run = lab.import(&["--new", &home.display().to_string(), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{run:?}");
    // 설치본은 계획 출력 뒤, 대상의 첫 쓰기 앞에 놓는다.
    let placed = run.out.find(&format!("✓ 설치본: {shown} (pm ")).unwrap_or_else(|| panic!("{run:?}"));
    assert!(run.out.find(" 파일 복사 · ").is_some_and(|copied| placed < copied), "{run:?}");
    assert!(install.is_file());
    assert!(!home.join(".project_manager").join("bin").exists());
    for name in ["pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd"] {
        assert!(!home.join(name).exists(), "{name}");
    }
    let me = pm_cli::engine_identity();
    let pin = home.join(".project_manager").join("engine.pin");
    assert_eq!(std::fs::read_to_string(&pin).unwrap(), format!("version={}\ncommit={}\nrelease={DEFAULT_RELEASE_BASE}\n", me.version, me.commit));

    // ── `--into` 대상의 기록이 이 pm 보다 새 판이면 1 이고 대상을 바꾸지 않는다(기록을 낮추지 않는다).
    lab.commit(&home);
    let major: u64 = me.version.trim_start_matches('v').split('.').next().unwrap().parse().unwrap();
    let ahead = format!("version=v{}.0.0\ncommit={}\nrelease={DEFAULT_RELEASE_BASE}\n", major + 1, me.commit);
    std::fs::write(&pin, &ahead).unwrap();
    let before = tree(&home);
    let run = lab.import(&["--into", &home.display().to_string(), "--harness", "claude"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with(&format!("[중단] 이 프로젝트는 pm v{}.0.0 으로 맞춰져 있다. 이 PC 의 pm 은 {} 이다. pm update 로 올린다", major + 1, me.version)), "{run:?}");
    assert_eq!(tree(&home), before);
}

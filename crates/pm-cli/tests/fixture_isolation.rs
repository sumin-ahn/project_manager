//! 실행 파일 `pm` 을 띄우는 시험 틀의 자식 환경 격리(R7-05, T-1181 AT-016) — 사용자 홈과 하네스 설정 폴더 변수가 시험 임시 폴더
//! 아래이고, PATH 의 첫 폴더가 시험 임시 폴더 아래(시험 설치 폴더)이고, PATH 에서 찾히는 `claude`·`codex`·`opencode` 가 시험 임시 폴더
//! 안의 가짜뿐임을 틀마다 본다. 첫 폴더가 밖이면 `pm` 의 PC 설치·갱신이 실제 `~/.local/bin`·`%LOCALAPPDATA%` 의 `pm` 을 판정하거나
//! 가림으로 볼 수 있다. 하네스 설정 반영(설정 파일 편집과 한도 조회)이
//! 명령에 붙으므로 틀이 사용자 PATH 의 실제 하네스를 띄우거나 사용자 홈의 하네스 설정을 읽고 쓰면 안 된다.
//!
//! 시험 폴더 안의 `pm` 띄우기는 모두 이 표의 틀을 거친다. 표 밖에서 `pm` 을 띄우는 새 틀은 `every_pm_launch_goes_through_a_listed_fixture`
//! 가 잡는다(그 틀을 표에 더하고 격리를 붙인다).

use crate::common;
use crate::delegate_support;
use crate::slot_home;

use common::update_home::UpdateHome;
use common::{holds_harness, Tmp};
use delegate_support::DelegateHome;
use slot_home::{Layout, SlotHome};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 시험 임시 폴더 아래에 있어야 하는 변수(사용자 홈과 하네스 설정 폴더).
const USER_DIR_VARIABLES: [&str; 9] =
    ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "APPDATA", "LOCALAPPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG_DIR"];

/// `pm` 을 띄우는 길로 허용하는 줄 꼴(파일, 줄에 든 글). 그 밖의 `CARGO_BIN_EXE_pm` 은 표 밖 틀이다.
const LISTED_LAUNCHES: [(&str, &str); 17] = [
    ("", "hermetic(env!(\"CARGO_BIN_EXE_pm\")"),
    ("common/mod.rs", "let mut cmd = Command::new(env!(\"CARGO_BIN_EXE_pm\"));"),
    ("session_support/mod.rs", "self.command(env!(\"CARGO_BIN_EXE_pm\"), "),
    ("next_work.rs", "lab.command(env!(\"CARGO_BIN_EXE_pm\"), None)"),
    // 거절 글의 예를 그대로 셸에 줄 때의 PATH 폴더. 셸은 `command` 가 띄운다.
    ("session_support/mod.rs", "Path::new(env!(\"CARGO_BIN_EXE_pm\")).parent()"),
    ("delegate_support/mod.rs", "let mut command = Command::new(env!(\"CARGO_BIN_EXE_pm\"));"),
    // 홈 `bin/pm` 사본 — git 훅이 띄우고, 그 git 은 `hermetic` 으로 뜬다(`hook_git_e2e.rs`).
    ("hook_git_e2e.rs", "copy_executable(Path::new(env!(\"CARGO_BIN_EXE_pm\"))"),
    // 시험 설치본 — git 훅·완료 단계가 띄우고, 그 부모는 표의 틀로 뜬다(T-1181, `common/mod.rs`).
    ("common/mod.rs", "std::fs::hard_link(env!(\"CARGO_BIN_EXE_pm\"), &install)"),
    // PATH 폴더의 `pm` 사본 — 출하 설정의 훅 명령 글이 띄운다(R7-09, `shipped_hook_commands.rs`).
    ("shipped_hook_commands.rs", "place_pm(&real_bin, Path::new(env!(\"CARGO_BIN_EXE_pm\")));"),
    // node 시험에 경로로 넘긴다 — 가짜 pm 이 PATH 폴더의 `pm` 으로 두고 실제 pm 에 넘긴다(R7-09, `opencode_plugin.rs`).
    ("opencode_plugin.rs", "let real = Path::new(env!(\"CARGO_BIN_EXE_pm\"));"),
    // 가짜 데스크톱 앱 바이트를 자산으로 올리거나 이 pm 옆에 둔다 — `pm` 이 아니다. 띄우는 `pm` 은 시험 설치본이다(T-1182, `desktop.rs`).
    ("desktop.rs", "std::fs::read(env!(\"CARGO_BIN_EXE_pm-fake-manager\"))"),
    // PC 설치가 놓은 설치본과 바이트를 맞댄다 — 띄우지 않는다(T-1181, `pc_install.rs`).
    ("pc_install.rs", "std::fs::read(env!(\"CARGO_BIN_EXE_pm\"))"),
    // 다리의 PC 설치가 놓은 설치본과 바이트를 맞댄다 — 띄우지 않는다(N4, `bridge.rs`).
    ("bridge.rs", "std::fs::read(env!(\"CARGO_BIN_EXE_pm\"))"),
    // 1.11 이 받은 pm 자리(`.local/pm-v2-*`)의 hard link — 그 자리를 `hermetic` 으로 띄운다(N4, `bridge.rs`).
    ("bridge.rs", "std::fs::hard_link(env!(\"CARGO_BIN_EXE_pm\"), &received)"),
    // 실제 세션 묶음의 시험 설치본 — 평소 시험은 `hermetic` 으로 띄운다. 무시 표시 장면만 실제 하네스가 보이는 PATH 로 띄우고, 그때도 홈은
    // 장면 폴더 안이다(T-1180, `live.rs`).
    ("live_support/launch.rs", "copy_executable(Path::new(env!(\"CARGO_BIN_EXE_pm\")), &install)"),
    // 거울에 올리거나 바이트를 맞댄다 — 이 줄이 띄우지 않는다(T-1180, `live.rs`).
    ("live_support/scenes.rs", "std::fs::read(env!(\"CARGO_BIN_EXE_pm-fake-manager\"))"),
    ("live_support/scenes.rs", "std::fs::read(env!(\"CARGO_BIN_EXE_pm\"))"),
];

/// 자식이 받는 환경 — 물려받는 틀은 이 프로세스 환경 위에 명령이 덮은 값, 비우는 틀은 명령이 준 값만.
pub(crate) fn child_env(cmd: &Command, cleared: bool) -> Vec<(OsString, OsString)> {
    let mut pairs: Vec<(OsString, OsString)> = if cleared { Vec::new() } else { std::env::vars_os().collect() };
    for (name, value) in cmd.get_envs() {
        pairs.retain(|(existing, _)| !same_name(existing, name));
        if let Some(value) = value {
            pairs.push((name.to_os_string(), value.to_os_string()));
        }
    }
    pairs
}

fn same_name(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    if cfg!(windows) {
        left.to_string_lossy().eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

/// 틀 하나의 자식 환경이 격리됐는지 — 틀 이름을 붙인 위반 목록.
fn violations(fixture: &str, root: &Path, pairs: &[(OsString, OsString)]) -> Vec<String> {
    let get = |name: &str| pairs.iter().rev().find(|(key, _)| same_name(key, name.as_ref())).map(|(_, value)| value.clone());
    let mut found = Vec::new();
    for name in USER_DIR_VARIABLES {
        match get(name) {
            Some(value) if Path::new(&value).starts_with(root) => {}
            other => found.push(format!("{fixture}: {name}={other:?} 가 {} 아래가 아님", root.display())),
        }
    }
    let path = get("PATH").unwrap_or_default();
    match std::env::split_paths(&path).next() {
        Some(first) if first.starts_with(root) => {}
        first => found.push(format!("{fixture}: PATH 첫 폴더 {first:?} 가 {} 아래가 아님", root.display())),
    }
    for dir in std::env::split_paths(&path) {
        if holds_harness(&dir) && !dir.starts_with(root) {
            found.push(format!("{fixture}: PATH 의 {} 에 실제 하네스가 있음", dir.display()));
        }
    }
    found
}

/// 표 — 틀 이름, 시험 임시 뿌리, 자식 환경. 붙들고 있어야 지워지지 않는 틀 값은 `_keep` 에 둔다.
struct Row {
    fixture: &'static str,
    root: PathBuf,
    env: Vec<(OsString, OsString)>,
    _keep: Box<dyn std::any::Any>,
}

fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let tmp = Tmp::new("iso-hermetic");
    let cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &tmp);
    rows.push(Row { fixture: "common::hermetic (Home·pm_in·pm_bare·git_run·logadr·finish_close·config_adapter·import Lab 바탕)", root: tmp.0.clone(), env: child_env(&cmd, false), _keep: Box::new(tmp) });
    let tmp = Tmp::new("iso-pm-command");
    let cmd = common::pm_command(&tmp.0);
    rows.push(Row { fixture: "common::pm_command (board_cli·board_tags·board_show_review·default_view·cli_base·board_claim_process)", root: tmp.0.clone(), env: child_env(&cmd, false), _keep: Box::new(tmp) });
    let tmp = Tmp::new("iso-engine-env");
    let env: Vec<(OsString, OsString)> = common::engine_env(&tmp).iter().map(|(name, value)| (name.to_os_string(), value.to_os_string())).collect();
    rows.push(Row { fixture: "common::engine_env (같은 프로세스 main_with)", root: tmp.0.clone(), env, _keep: Box::new(tmp) });
    let slot = SlotHome::new("iso-slot", Layout::A);
    let cmd = slot.command(&["config", "status"]);
    rows.push(Row { fixture: "slot_home::SlotHome::command", root: slot.tmp.0.clone(), env: child_env(&cmd, false), _keep: Box::new(slot) });
    let update = UpdateHome::new("iso-update", common::update_home::CONF);
    let cmd = update.command(&["update", "--dry-run"]);
    rows.push(Row { fixture: "common::update_home::UpdateHome::command", root: update.tmp.0.clone(), env: child_env(&cmd, false), _keep: Box::new(update) });
    let desktop = crate::desktop::Lab::new("iso-desktop");
    let cmd = desktop.command();
    rows.push(Row { fixture: "desktop::Lab::command (시험 설치본의 pm desktop)", root: desktop.root().to_path_buf(), env: child_env(&cmd, false), _keep: Box::new(desktop) });
    let delegate = DelegateHome::new("iso-delegate");
    let cmd = delegate.command(&["--help"], &[]);
    rows.push(Row { fixture: "delegate_support::DelegateHome::command·pm_cleared", root: delegate.flow.tmp.clone(), env: child_env(&cmd, true), _keep: Box::new(delegate) });
    let session = crate::session_support::SessionLab::new("iso-session");
    let cmd = session.pm_command(None, &["--help"]);
    rows.push(Row { fixture: "session_support::SessionLab::command", root: session.slots.tmp.0.clone(), env: child_env(&cmd, false), _keep: Box::new(session) });
    rows
}

/// 틀마다 사용자 홈·하네스 설정 폴더 변수가 시험 임시 폴더 아래이고 PATH 에서 실제 하네스가 찾히지 않는다.
#[test]
fn every_fixture_isolates_user_dirs_and_real_harnesses() {
    let rows = rows();
    let found: Vec<String> = rows.iter().flat_map(|row| violations(row.fixture, &row.root, &row.env)).collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// 판정이 비어 있지 않다 — 이 프로세스 환경 그대로(격리 없음)는 홈 변수에서 위반이 난다.
#[test]
fn unisolated_environment_is_caught() {
    let tmp = Tmp::new("iso-plain");
    let plain = Command::new(env!("CARGO_BIN_EXE_pm"));
    let mut env = child_env(&plain, false);
    env.retain(|(name, _)| !same_name(name, "HOME".as_ref()));
    let found = violations("plain", &tmp.0, &env);
    assert!(found.iter().any(|line| line.starts_with("plain: HOME=None")), "{found:?}");
    let fake_dir = std::env::temp_dir().join(format!("iso-outside-{}", std::process::id()));
    std::fs::create_dir_all(&fake_dir).unwrap();
    std::fs::write(fake_dir.join("codex"), "").unwrap();
    let outside = vec![(OsString::from("PATH"), std::env::join_paths([fake_dir.clone()]).unwrap())];
    let found = violations("outside", &tmp.0, &outside);
    std::fs::remove_dir_all(&fake_dir).unwrap();
    assert!(found.iter().any(|line| line.contains("실제 하네스가 있음")), "{found:?}");
    assert!(found.iter().any(|line| line.starts_with("outside: PATH 첫 폴더 ")), "{found:?}");
    // 첫 폴더만 시험 뿌리 안이면 그 판정은 없다(대조군).
    let inside = vec![(OsString::from("PATH"), common::isolated_path(&tmp.0))];
    assert!(!violations("inside", &tmp.0, &inside).iter().any(|line| line.contains("PATH 첫 폴더")));
}

/// 시험 폴더의 `pm` 띄우기가 모두 표의 틀을 거친다(새 틀은 표에 더해야 이 시험이 통과한다).
#[test]
fn every_pm_launch_goes_through_a_listed_fixture() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let this = tests.join("fixture_isolation.rs");
    let mut stack = vec![tests.clone()];
    let mut outside = Vec::new();
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") || path == this {
                continue;
            }
            let rel = path.strip_prefix(&tests).unwrap().to_string_lossy().replace('\\', "/");
            for (number, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                if !line.contains("CARGO_BIN_EXE_pm") {
                    continue;
                }
                seen += 1;
                if !LISTED_LAUNCHES.iter().any(|(file, text)| (file.is_empty() || *file == rel) && line.contains(text)) {
                    outside.push(format!("{rel}:{}: {}", number + 1, line.trim()));
                }
            }
        }
    }
    assert!(seen > 0, "시험 폴더에서 `pm` 띄우기를 찾지 못함");
    assert!(outside.is_empty(), "표 밖에서 `pm` 을 띄움:\n{}", outside.join("\n"));
}

/// Windows 시험 자식의 git 폴더는 설치 안 어느 git 폴더에서 출발해도 설치 뿌리의 `cmd` 다.
#[test]
fn windows_git_folder_is_the_install_cmd_folder() {
    let tmp = Tmp::new("git-cmd-folder");
    let install = tmp.0.join("Program Files").join("Git");
    for file in ["cmd/git.exe", "bin/git.exe", "bin/sh.exe", "ucrt64/bin/git.exe", "usr/bin/sh.exe", "mingw64/bin/git-credential-manager.exe"] {
        let path = file.split('/').fold(install.clone(), |path, part| path.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
    }
    let expected = install.join("cmd");
    for folder in [vec!["cmd"], vec!["bin"], vec!["ucrt64", "bin"], vec!["mingw64", "bin"], vec!["usr", "bin"]] {
        let start = folder.iter().fold(install.clone(), |path, part| path.join(part));
        assert_eq!(common::git_cmd_folder(&start), expected, "출발 폴더 {}", start.display());
    }
}

/// 설치 밖 git 폴더(위에 `cmd\git.exe` 파일이 없음)는 처음 찾은 폴더로 돌아가지 않고 시험 틀 실패다.
/// 위에 빈 `cmd` 폴더가 있거나 `cmd\git.exe` 가 폴더여도 파일이 아니므로 마찬가지다.
#[test]
#[should_panic(expected = "Git for Windows 설치가 아니다")]
fn git_folder_outside_an_install_is_a_fixture_failure() {
    let tmp = Tmp::new("git-outside-install");
    let shims = tmp.0.join("shims");
    std::fs::create_dir_all(&shims).unwrap();
    std::fs::write(shims.join("git.exe"), b"").unwrap();
    std::fs::create_dir_all(tmp.0.join("cmd")).unwrap();
    common::git_cmd_folder(&shims);
}

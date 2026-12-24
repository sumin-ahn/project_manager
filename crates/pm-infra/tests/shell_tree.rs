//! 끊을 수 있는 셸 명령. 자손까지 끊는다(AT-014).

use crate::session_rig::{write, SessionRig};
use pm_infra::shell_run::run_logged_until;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(30);
/// 자손이 살아 있음을 볼 시간. 자손은 이보다 훨씬 자주 줄을 더한다.
const QUIET: Duration = Duration::from_millis(600);

/// `beat` 에 줄을 계속 더하는 자손을 띄우는 명령. `waits` 면 부모도 끝나지 않는다.
fn spawning(folder: &Path, beat: &Path, waits: bool) -> String {
    if cfg!(windows) {
        let child = folder.join("child.cmd");
        write(&child, &format!("@echo off\r\n:again\r\necho x>>\"{}\"\r\nping -n 2 127.0.0.1 >nul\r\ngoto again\r\n", beat.display()));
        let hold = if waits { " & ping -n 60 127.0.0.1 >nul" } else { "" };
        return format!("start \"\" /b cmd /c \"{}\" <nul >nul 2>nul{hold}", child.display());
    }
    let child = folder.join("child.sh");
    write(&child, &format!("while :; do echo x >> '{}'; sleep 0.05; done\n", beat.display()));
    // 부모가 먼저 끝나는 쪽은 자손이 첫 줄을 적은 뒤에 끝난다.
    let hold = if waits { "sleep 60".to_string() } else { format!("while [ ! -s '{}' ]; do sleep 0.05; done", beat.display()) };
    format!("sh '{}' & {hold}", child.display())
}

fn lines(beat: &Path) -> usize {
    std::fs::read_to_string(beat).unwrap_or_default().lines().count()
}

/// 자손이 멎었는지 본다.
fn stopped(beat: &Path) -> bool {
    let before = lines(beat);
    std::thread::sleep(if cfg!(windows) { QUIET * 4 } else { QUIET });
    lines(beat) == before
}

fn run(rig: &SessionRig, command: &str, stop: &dyn Fn() -> bool) -> Option<i64> {
    let log: PathBuf = rig.root.join("tree.log");
    rig.with_ctx(|ctx| run_logged_until(ctx, &rig.slot(), command, &[("PM_TREE_WORD", "말")], &log, stop).unwrap())
}

#[test]
fn stopping_ends_the_descendants() {
    let rig = SessionRig::new("tree-stop");
    let beat = rig.root.join("beat.txt");
    let started = Instant::now();
    let ended = run(&rig, &spawning(&rig.root, &beat, true), &|| {
        assert!(started.elapsed() < LIMIT, "자손이 줄을 적지 않는다");
        lines(&beat) > 0
    });
    assert_eq!(ended, None);
    assert!(stopped(&beat), "끊은 뒤에도 자손이 돈다");
}

/// 부모가 먼저 끝나도 자손을 남기지 않는다.
#[cfg(unix)]
#[test]
fn a_finished_parent_leaves_no_descendant() {
    let rig = SessionRig::new("tree-done");
    let beat = rig.root.join("beat.txt");
    assert_eq!(run(&rig, &spawning(&rig.root, &beat, false), &|| false), Some(0));
    assert!(lines(&beat) > 0 && stopped(&beat), "부모가 끝난 뒤에도 자손이 돈다");
}

#[test]
fn an_unstopped_command_keeps_its_code_output_and_environment() {
    let rig = SessionRig::new("tree-plain");
    let command = if cfg!(windows) { "echo %PM_TREE_WORD%& exit /b 7" } else { "echo $PM_TREE_WORD; exit 7" };
    assert_eq!(run(&rig, command, &|| false), Some(7));
    let shown = std::fs::read(rig.root.join("tree.log")).unwrap();
    let shown = String::from_utf8_lossy(&shown);
    assert!(shown.starts_with("$ ") && (cfg!(windows) || shown.contains("\n말\n")), "{shown}");
}

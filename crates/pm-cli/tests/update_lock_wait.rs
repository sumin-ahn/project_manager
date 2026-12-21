//! 갱신 잠금을 기다리는 동안의 Ctrl+C(R6-06 수정 F-001, Unix 만): 다른 프로세스가 `.project_manager/.local/update.lock` 을 쥔 동안
//! `pm --home <홈> update` 에 SIGINT 를 보내면 잠금이 풀리기를 기다리지 않고 130 으로 끝나고, 잠금 앞의 설치본 판정 줄 밖에는 아무것도
//! 내지 않으며 홈은 그대로다.
//! Windows 는 콘솔 Ctrl+C 를 처리기가 깃발로 바꾸고 같은 되풀이(`try_lock`, 100ms)에서 멈춘다(시험은 신호를 보낼 수 있는 Unix 갈래).
#![cfg(unix)]

use crate::common;

use common::update_home::{write, UpdateHome, CONF, ROLE};
use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

const SIGNAL_DELAY: Duration = Duration::from_millis(300);
const EXIT_DEADLINE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);
const INTERRUPTED_EXIT: i32 = 130;

#[test]
fn update_lock_wait_stops_on_ctrl_c() {
    let home = UpdateHome::new("update-lock-wait", CONF);
    let first = home.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}", first.err);
    home.commit();
    // 잠금이 풀리면 할 일이 있게 둔다(그대로 진행했다면 계획 줄을 냈을 것).
    write(&home.path(ROLE), b"edit\n");
    let before = home.snapshot();
    let lock = std::fs::OpenOptions::new().read(true).write(true).open(home.path(".project_manager/.local/update.lock")).unwrap();
    lock.lock().unwrap();

    let mut child = home.command(&["update", "--finish"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(SIGNAL_DELAY);
    let sent = std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let signalled = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if signalled.elapsed() > EXIT_DEADLINE {
            child.kill().unwrap();
            child.wait().unwrap();
            lock.unlock().unwrap();
            panic!("잠금을 기다리는 동안 SIGINT 뒤 {EXIT_DEADLINE:?} 안에 끝나지 않았다");
        }
        std::thread::sleep(POLL);
    };
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    lock.unlock().unwrap();
    assert_eq!((status.code(), out.as_str()), (Some(INTERRUPTED_EXIT), home.install_lines(&["update", "--finish"]).as_str()), "{err}");
    assert_eq!(home.snapshot(), before, "잠금을 기다리다 끊긴 실행이 홈을 바꿨다");
}

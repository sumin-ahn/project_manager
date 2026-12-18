//! 갱신 탭의 엔진 호출(`update_preview`, `update_apply`)을 시험 서버와 가짜 pm 으로 본다. 엔진의 받기·교체·완료는 엔진 시험이 본다.

mod common;

use common::*;
use serde_json::json;
use std::time::Duration;

const DRY_RUN: &str = "실행 파일 받기: https://e.invalid/latest/download/pm-linux-x86_64\n[dry-run] 실행 파일: v2.0.0 → v2.0.1 (바꾸지 않음)\n";

/// 미리 보기는 `update --dry-run` 한 번이고 종료 코드와 두 흐름을 다듬지 않고 넘긴다.
#[test]
fn update_preview_hands_over_the_engine_output_unchanged() {
    let server = TestServer::start("preview");
    let home = server.home("demo");
    home.script(json!({"update --dry-run": {"stdout": DRY_RUN, "stderr": "⚠️ 경고\n"}}));
    let response = server.post("update_preview", json!([home.path()]));
    assert_eq!(response.to_string(), json!({"rc": 0, "stdout": DRY_RUN, "stderr": "⚠️ 경고\n"}).to_string());
    assert_eq!(home.calls(), vec![json!({"home": home.path(), "argv": ["update", "--dry-run"], "cwd": home.path()})]);
}

/// 적용은 `update` 한 번이다 — 두 번째 실행·단계 기록·실패 단계 칸이 없다(K2).
#[test]
fn update_apply_runs_the_home_pm_update_once() {
    let server = TestServer::start("apply-once");
    let home = server.home("demo");
    home.script(json!({"update": {"stdout": "✓ 실행 파일 바꿈\n최신 — 변경 없음.\n"}}));
    let response = server.post("update_apply", json!([home.path()]));
    assert_eq!(response, json!({"rc": 0, "stdout": "✓ 실행 파일 바꿈\n최신 — 변경 없음.\n", "stderr": ""}));
    assert_eq!(home.argvs(), vec![vec!["update"]]);
}

/// 엔진의 실패(1)와 끊김(130)은 오류 값으로 바꾸지 않고 세 값 그대로다.
#[test]
fn a_failed_update_comes_back_word_for_word() {
    let server = TestServer::start("apply-failed");
    let home = server.home("demo");
    for rc in [1, 130] {
        let stderr = format!("[중단] 받지 못했다 ({rc})\n");
        home.script(json!({"update": {"rc": rc, "stdout": "실행 파일 받기: x\n", "stderr": stderr}}));
        let response = server.post("update_apply", json!([home.path()]));
        assert_eq!(response, json!({"rc": rc, "stdout": "실행 파일 받기: x\n", "stderr": stderr}), "{rc}");
    }
    assert_eq!(home.calls().len(), 2);
}

/// 상한을 넘기면 끊고 그때까지 받은 출력(표준 출력 뒤 표준 오류)을 오류 값에 싣는다. 다시 돌리지 않는다.
#[test]
fn a_timed_out_update_keeps_the_output_received_before_the_cut() {
    let limits = pm_manager_backend::Limits { update: Duration::from_secs(1), ..pm_manager_backend::Limits::DEFAULT };
    let server = TestServer::start_with("apply-timeout", limits, None);
    let home = server.home("demo");
    home.script(json!({"update": {"stdout": "실행 파일 받기: x\n", "stderr": "느림\n", "hold_ms": 20_000}}));
    let started = std::time::Instant::now();
    let response = server.post("update_apply", json!([home.path()]));
    assert!(started.elapsed() < Duration::from_secs(15), "끊지 않고 기다렸다");
    let pm = text(&home_pm(&home.home));
    assert_eq!(response, json!({"error": {"kind": "timeout",
        "message": format!("1초 안에 응답이 없다: {pm} --home {} update", home.path()),
        "stderr": "실행 파일 받기: x\n느림\n", "rc": null}}));
    assert_eq!(home.calls().len(), 1);
}

/// 홈이 아닌 폴더는 띄우기 전에 거절한다.
#[test]
fn a_path_that_is_not_a_pm_home_is_an_error_dict() {
    let server = TestServer::start("update-nohome");
    let plain = server.root.0.join("plain");
    std::fs::create_dir_all(&plain).expect("폴더");
    for name in ["update_preview", "update_apply"] {
        assert_eq!(error_of(&server.post(name, json!([text(&plain)]))).0, "invalid-path", "{name}");
    }
}

/// 상한으로 묶음을 끊은 뒤에도 묶음을 벗어난 자손이 두 흐름을 쥐고 있으면 정리 실패(spawn)다 — 평범한 시간 초과로 보이지 않고,
/// 끊기 전에 받은 출력은 그 실패에 실린다.
#[cfg(unix)]
#[test]
fn a_cut_whose_pipes_stay_open_is_a_cleanup_failure() {
    use std::os::unix::fs::PermissionsExt;

    /// 시험이 남긴 자손을 실패 길에서도 끝낸다.
    struct Leftover(std::path::PathBuf);
    impl Drop for Leftover {
        fn drop(&mut self) {
            if let Ok(pid) = std::fs::read_to_string(&self.0) {
                let _ = std::process::Command::new("kill").args(["-KILL", pid.trim()]).status();
            }
        }
    }

    let limits = pm_manager_backend::Limits { update: Duration::from_secs(1), ..pm_manager_backend::Limits::DEFAULT };
    let server = TestServer::start_with("apply-leftover", limits, None);
    let home = server.home("demo");
    let pid_file = server.root.0.join("leftover.pid");
    let leftover = Leftover(pid_file.clone());
    let pm = home_pm(&home.home);
    std::fs::remove_file(&pm).expect("가짜 pm 지우기");
    std::fs::write(
        &pm,
        format!(
            "#!/bin/sh\nPATH=/usr/bin:/bin\necho out-before\necho err-before >&2\n\
             setsid sh -c 'echo $$ > \"$0\"; exec sleep 30' '{}' &\nexec sleep 120\n",
            text(&pid_file)
        ),
    )
    .expect("셸 대본");
    std::fs::set_permissions(&pm, std::fs::Permissions::from_mode(0o755)).expect("권한");
    let started = std::time::Instant::now();
    let response = server.post("update_apply", json!([home.path()]));
    assert!(started.elapsed() < Duration::from_secs(15), "끊지 않고 기다렸다");
    assert_eq!(response, json!({"error": {"kind": "spawn",
        "message": format!("{} 를 실행하지 못했다 (끊은 뒤 파이프가 5초 안에 닫히지 않았다)", text(&pm)),
        "stderr": "out-before\nerr-before\n", "rc": null}}));
    drop(leftover);
}

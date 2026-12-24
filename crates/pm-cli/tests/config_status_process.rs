//! 실제 실행 파일 `pm --home <홈> config status|whoami` 시험(R3-06 설계 6.3절·8장): 홈 git 최상위 확인(D4), `--with-remote` 사용 오류,
//! 기계 JSON 한 줄, 새 홈의 빈 슬롯 목록, 압축 한도 현황 절(R7-05: 기록 없는 하네스의 사유와 하네스를 띄우지 않음). 절과 값은
//! `config_status::tests` 가 본다.

use crate::common;
use crate::slot_home;

use slot_home::{Layout, SlotHome};

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";

fn home_git(home: &SlotHome) {
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "-m", "home"]);
}

/// `test_status_json_git_section_is_null_outside_git`(바꿔 옮김 D4) — git 이 아닌 홈의 `status --json` 은 rc 1, 표준 출력 없음,
/// `[중단] PM 홈이 git 저장소가 아닙니다`. 텍스트 `status` 는 홈 git 을 보지 않는다(rc 0).
#[test]
fn json_refuses_a_home_outside_git() {
    let home = SlotHome::new("status-nogit", Layout::A);
    std::fs::remove_dir_all(home.home.join(".git")).unwrap();
    let run = home.pm(&["config", "status", "--json"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("[중단] PM 홈이 git 저장소가 아닙니다: "), "{}", run.err);
    assert_eq!(home.pm(&["config", "status"]).code, 0);
}

/// `test_scope_flags_without_json_are_usage_error`(2펼침, 바꿔 옮김) — `--with-remote`·`--with-board`(R4-10 이 등록) 는 `--json` 없이
/// rc 2 와 사용 안내.
#[test]
fn scope_flags_without_json_are_usage_errors() {
    let home = SlotHome::new("status-usage", Layout::N);
    let run = home.pm(&["config", "status", "--with-remote"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert_eq!(run.err, "[중단] --with-remote 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json --with-remote` 로 다시 실행하라.\n");
    let run = home.pm(&["config", "status", "--with-board"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert_eq!(run.err, "[중단] --with-board 은 `--json` 과 함께만 쓴다 — 텍스트 출력에는 그 절이 없다. `pm config status --json --with-board` 로 다시 실행하라.\n");
}

/// `test_a_fresh_home_lists_no_work_folder`(바꿔 옮김: 새 git 홈에 `pm board init` 뒤) — 슬롯 목록이 비고 홈 자신을 행으로 지어내지 않는다.
/// 기계 JSON 은 UTF-8 한 줄이다(한글 task 이름이 escape 없이 실린다).
#[test]
fn fresh_home_json_has_no_slots() {
    let home = SlotHome::new("status-fresh", Layout::N);
    home_git(&home);
    home.ok(&["board", "init"]);
    home.ok(&["config", "task", "new", "작업"]);
    let run = home.ok(&["config", "status", "--json"]);
    assert!(run.out.ends_with('\n') && run.out.matches('\n').count() == 1, "{}", run.out);
    assert!(run.out.contains("\"slots\": [], ") && run.out.contains("\"name\": \"작업\""), "{}", run.out);
    let run = home.ok(&["config", "whoami"]);
    assert!(run.out.contains("(대여 없음 — 아직 worktree 슬롯이 생성되지 않음)"), "{}", run.out);
}

/// `test_t0943_status_ctx_budget_shape_and_readonly`(넘김 받음, R7-05 U4 연결의 실행 파일 쪽) — `conf` 의 맨 앞 키 `ctx_budget` 이 하네스마다
/// 기록 없는 사유를 가른다: PATH 에 실행 파일이 있으면 기록 없음 글, 설정 파일은 있는데 PATH 에 없으면 PATH 사유, 설정 파일이 없으면 하네스
/// 더하기 안내. PATH 의 가짜 claude 는 불리면 표지를 남긴다 — 현황은 하네스를 띄우지 않는다.
#[test]
fn ctx_budget_reasons_without_launching_a_harness() {
    let home = SlotHome::new("status-ctx", Layout::N);
    std::fs::create_dir_all(home.home.join(".claude")).unwrap();
    std::fs::write(home.home.join(".claude").join("settings.json"), "{}\n").unwrap();
    std::fs::create_dir_all(home.home.join(".codex")).unwrap();
    std::fs::write(home.home.join(".codex").join("config.toml"), "model = \"m\"\n").unwrap();
    home_git(&home);
    let bin = home.tmp.0.join("fake-bin");
    let marker = home.tmp.0.join("launched");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    common::fake_exec::write_executable(&bin.join("claude"), &format!("#!/bin/sh\n: > '{}'\nexit 0\n", marker.display()));
    #[cfg(windows)]
    std::fs::write(bin.join("claude.cmd"), format!("@type nul > \"{}\"\r\n", marker.display())).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(common::harness_free_path())).unwrap();
    let run = home.pm_env(&["config", "status", "--json"], &[("PATH", path.to_str().unwrap())]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
    assert!(!marker.exists(), "현황이 하네스를 띄움");
    let document = pm_pycompat::pyjson::loads(run.out.trim_end()).unwrap();
    let conf = document.get("conf").unwrap();
    let pm_pycompat::pyjson::JValue::Obj(pairs) = conf else { panic!("{conf:?}") };
    assert_eq!(pairs[0].0, "ctx_budget");
    let budget = &pairs[0].1;
    let reason = |harness: &str| {
        let entry = budget.get(harness).unwrap();
        assert_eq!(entry.get("status").and_then(|value| value.as_str()), Some("error"), "{harness}");
        entry.get("reason").and_then(|value| value.as_str()).unwrap().to_string()
    };
    assert!(reason("claude").starts_with("압축 한도 기록이 없습니다 ("), "{}", reason("claude"));
    assert_eq!(reason("codex"), "이 PC 의 PATH 에 codex 실행 파일이 없어 사용 한도를 반영하지 않았습니다. 실행 파일을 설치한 뒤 `pm config apply` 를 다시 실행하십시오.");
    assert_eq!(
        reason("opencode"),
        "opencode 설정 파일(.opencode/opencode.jsonc)이 이 홈에 없어 사용 한도를 반영하지 않습니다. 이 하네스를 쓰려면 `pm config add-harness opencode` 를 실행하십시오."
    );
}

//! 실제 실행 파일 `pm --home <홈> config apply [--set 키=값]... [--json]` 시험(R6-05 설계 4.3절, BE-2 가 넘긴 키 줄 나눔·`upstream.*` 거절).
//! 홈은 `pm import --new` 로 깐 임시 홈이고 PATH 는 가짜 하네스와 git 만이다(`import_support`). 시험마다 옮긴 Python 시험 이름을 적는다.

use crate::common;
use crate::import_support;

use import_support::*;
use pm_core::install_rules::SESSION_REOPEN_NOTICE;
use std::path::Path;

const ARCHITECT: &str = ".claude/agents/architect.md";

fn card_lines(home: &Path, relpath: &str) -> Vec<String> {
    read(home, relpath).lines().map(str::to_string).collect()
}

/// 쓰기 전 거절 — 종료 코드 `code`, 표준 출력 없음, 표준 오류에 `needle`, 홈 트리(잠금 파일 제외) 그대로.
fn refused(lab: &Lab, home: &Path, args: &[&str], code: i32, needle: &str) -> String {
    let skip = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
    let before = skip(snapshot(home));
    let run = lab.pm(home, args);
    assert_eq!((run.code, run.out.as_str()), (code, ""), "{args:?}: {}", run.err);
    assert!(run.err.contains(needle), "{args:?}: {}", run.err);
    assert!(!run.err.contains("Traceback") && !run.err.contains("panicked"));
    assert_eq!(skip(snapshot(home)), before, "{args:?}: 거절인데 홈을 바꿨다");
    run.err
}

/// 설치 직후 반영은 바꾸는 것이 없고 다시 열기 알림도 없다. `--set` 으로 위임 모델·추론 값을 바꾸면 카드를 다시 그리고 알림 한 번, `--json` 은
/// 한 줄, 반영 단계에 걸리지 않는 키는 local.conf 만, 모르는 키도 쓴다, 같은 키는 뒤 값, 빈 값은 줄을 지운다, 키·값 앞뒤 공백은 뗀다.
/// Python `test_apply_right_after_install_redraws_nothing`, `test_apply_without_card_change_says_nothing_about_sessions`,
/// `test_apply_conf_rerenders_render_outputs_with_proposed_conf`, `test_apply_draws_agent_cards_without_upstream`.
#[test]
fn apply_redraws_cards_and_reports() {
    let lab = Lab::new("apply-draw");
    let home = lab.installed("home", "claude", &[]);
    let before = snapshot(&home);
    let run = lab.pm(&home, &["config", "apply", "--json"]);
    assert_eq!((run.code, run.out.as_str()), (0, "{\"changed\": false, \"applied\": []}\n"), "{}", run.err);
    let run = lab.pm(&home, &["config", "apply"]);
    assert_eq!(run.out, "파생 파일: 바뀐 줄 없음 (이미 local.conf 값과 같다).\n");
    assert!(!run.out.contains(SESSION_REOPEN_NOTICE) && !run.err.contains(SESSION_REOPEN_NOTICE));
    let skip = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
    assert_eq!(skip(snapshot(&home)), skip(before));

    let run = lab.pm(&home, &["config", "apply", "--set", "delegate.architect.model=sonnet", "--set", "delegate.architect.reasoning=high", "--set", "delegate.architect.harness=claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.out,
        format!("✓ local.conf 기록: delegate.architect.model, delegate.architect.reasoning, delegate.architect.harness\n✓ 반영: {ARCHITECT} 다시 그림\n{SESSION_REOPEN_NOTICE}\n")
    );
    let lines = card_lines(&home, ARCHITECT);
    assert!(lines.contains(&"model: \"sonnet\"".to_string()) && lines.contains(&"effort: \"high\"".to_string()), "{lines:?}");
    assert_eq!(conf_value(&home, "delegate.architect.reasoning").as_deref(), Some("high"));
    let json = lab.pm(&home, &["config", "apply", "--json", "--set", "delegate.architect.model=opus"]);
    assert_eq!(json.out, format!("{{\"changed\": true, \"applied\": [\"{ARCHITECT} 다시 그림\", \"{SESSION_REOPEN_NOTICE}\"]}}\n"));
    assert!(card_lines(&home, ARCHITECT).contains(&"model: \"opus\"".to_string()));

    let run = lab.pm(&home, &["config", "apply", "--set", "project.name=다른이름"]);
    assert_eq!(run.out, "✓ local.conf 기록: project.name\n파생 파일: 바뀐 줄 없음 (이미 local.conf 값과 같다).\n");
    let run = lab.pm(&home, &["config", "apply", "--set", "unknown.key=1", "--set", "a.b=1", "--set", "a.b=2", "--set", " k =v "]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!((conf_value(&home, "unknown.key"), conf_value(&home, "a.b"), conf_value(&home, "k")), (Some("1".into()), Some("2".into()), Some("v".into())));
    assert!(run.out.starts_with("✓ local.conf 기록: unknown.key, a.b, k\n"), "{}", run.out);
    let run = lab.pm(&home, &["config", "apply", "--set", "delegate.architect.model="]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(conf_value(&home, "delegate.architect.model"), None);
    assert!(card_lines(&home, ARCHITECT).iter().any(|line| line.starts_with("# model: ")), "모델 줄을 지운 뒤 TODO 줄로 다시 그린다");
}

/// 쓰기 전 거절은 3 이고 local.conf·파생 파일이 그대로다: 허용 밖 추론 값(카드 그리기 계획에서), 막는 옛 키(`--set`·local.conf),
/// `upstream.*` 키(BE-2), 이미 local.conf 에 든 그리기 누출, opencode 추론 값을 확인할 수 없음(가짜 opencode 97).
/// Python `test_apply_conf_refusal_leaves_tree_unchanged`, `test_apply_checks_before_writing_and_reports_json`(사용 한도 대신 추론 값),
/// `test_apply_conf_translates_render_failure_found_while_planning`.
#[test]
fn refusals_before_writing_exit_three() {
    let lab = Lab::new("apply-refuse");
    let home = lab.installed("home", "claude", &[]);
    let err = refused(&lab, &home, &["config", "apply", "--set", "delegate.architect.reasoning=ultra"], 3, "[중단] 설정을 반영하지 않았습니다 (local.conf·파생 파일 그대로) — 아래를 고친 뒤 다시 실행하십시오.\n  - ");
    assert!(err.contains("delegate.architect.reasoning=ultra"), "{err}");
    let err = refused(&lab, &home, &["config", "apply", "--set", "py=python3"], 3, "[중단] ");
    assert!(err.contains("`py` → `runtime.py`"), "{err}");
    let err = refused(&lab, &home, &["config", "apply", "--set", "upstream.path=/x", "--set", "upstream.rev=abc"], 3, "  - upstream.path 는 apply 로 바꾸지 않습니다");
    assert!(err.contains("  - upstream.rev 는 apply 로 바꾸지 않습니다"));
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}delegate.architect.reasoning=bogus\n"));
    lab.commit(&home);
    let err = refused(&lab, &home, &["config", "apply"], 3, "`delegate.architect.reasoning=bogus`");
    assert!(err.starts_with("[중단] 설정을 반영하지 않았습니다"));
    write(&home, CONF, &format!("{conf}py=python3\n"));
    refused(&lab, &home, &["config", "apply"], 3, "[중단] ");
    write(&home, CONF, &format!("{conf}delegate.architect.harness=opencode\ndelegate.architect.model=ollama/m-one\n"));
    let err = refused(&lab, &home, &["config", "apply", "--set", "delegate.architect.reasoning=high"], 3, "delegate.architect.reasoning=high 를 확인할 수 없습니다 — ");
    assert!(err.contains("opencode 를 이 프로세스의 PATH 에서 실행할 수 있게 하거나 그 값을 비운 뒤 다시 실행하십시오."), "{err}");
}

/// `--set` 의 꼴·줄 나눔·제어 문자는 clap 오류 2 이고 local.conf 가 그대로다(설계 8.1 의 5, BE-2 의 키 줄 나눔).
#[test]
fn malformed_assignments_exit_two() {
    let lab = Lab::new("apply-args");
    let home = lab.installed("home", "claude", &[]);
    for value in ["bogus", "=1", " =v", "project.name=a\nb", "project.name=a\u{2028}b", "a\nb=1", "project.name=a\u{1b}b"] {
        let assignment = format!("--set={value}");
        let err = refused(&lab, &home, &["config", "apply", &assignment], 2, "`키=값`");
        assert!(!err.contains('\u{1b}'), "제어 문자를 그대로 썼다: {err:?}");
    }
}

/// local.conf 가 없으면 `--set` 은 1(만들지 않음), `--set` 없으면 기본값으로 그린다. 쓰기 단계 실패는 1 과 바꾼 파일을 적은 글(unix).
/// Python `test_apply_rc1_for_missing_conf_and_write_stage_failure`.
#[test]
fn missing_conf_and_write_stage_failure() {
    let lab = Lab::new("apply-missing");
    let home = lab.installed("home", "claude", &[]);
    std::fs::remove_file(rel(&home, CONF)).unwrap();
    let err = refused(&lab, &home, &["config", "apply", "--set", "x=1"], 1, &format!("[중단] local.conf 없음 ({}) — 먼저 `pm-config init` 으로 셋업하라.", rel(&home, CONF).display()));
    assert_eq!(err.lines().count(), 1);
    assert!(!rel(&home, CONF).exists());
    let run = lab.pm(&home, &["config", "apply"]);
    assert_eq!(run.code, 0, "{}", run.err);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let again = lab.installed("again", "claude", &[]);
        let agents = rel(&again, ".claude/agents");
        std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o555)).unwrap();
        let run = lab.pm(&again, &["config", "apply", "--set", "delegate.architect.model=opus"]);
        std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o755)).unwrap();
        if run.code != 0 {
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
            assert!(run.err.starts_with("[중단] .project_manager/local.conf 를 바꾼 뒤 멈췄습니다 — 아래를 고친 뒤 다시 실행하십시오.\n  - .claude/agents/architect.md 를 쓰지 못했습니다 ("), "{}", run.err);
            assert_eq!(conf_value(&again, "delegate.architect.model").as_deref(), Some("opus"));
            let rerun = lab.pm(&again, &["config", "apply"]);
            assert_eq!(rerun.code, 0, "{}", rerun.err);
            assert!(card_lines(&again, ARCHITECT).contains(&"model: \"opus\"".to_string()));
        }
    }
}

/// opencode 추론 값 저장 한 번에 모델 목록 조회는 한 번이다(확인과 카드 그리기가 기억을 나눔). 가짜 opencode 가 부름을 센다(unix).
/// Python `test_apply_conf_lists_models_once_per_save`(바꿔 옮김).
#[cfg(unix)]
#[test]
fn opencode_save_lists_models_once() {
    let lab = Lab::new("apply-models");
    let bin = lab.at("oc-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = lab.at("oc-calls");
    let listing = r#"{"data":[{"providerID":"ollama","id":"m-one","variants":[{"id":"low"},{"id":"high"}],"limit":{"context":200000,"output":32000}}]}"#;
    std::fs::write(lab.at("listing.json"), listing).unwrap();
    common::fake_exec::write_executable(&bin.join("opencode"), &format!("#!/bin/sh\necho \"$*\" >> '{}'\ncat '{}'\n", calls.display(), lab.at("listing.json").display()));
    let path = std::env::join_paths([bin.clone(), lab.git_bin.clone()]).unwrap();
    let home = lab.at("home");
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &home.display().to_string(), "--harness", "opencode", "--opencode-model", "ollama/m-one"], &path, &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    let installed = std::fs::read_to_string(&calls).unwrap_or_default().lines().count();
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}delegate.developer.harness=opencode\ndelegate.developer.model=ollama/m-one\n"));
    let run = lab.pm_with(&home, &home, &["config", "apply", "--set", "delegate.developer.reasoning=high"], &path, &[]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("✓ 반영: .opencode/agents/developer.md 다시 그림"), "{}", run.out);
    assert!(card_lines(&home, ".opencode/agents/developer.md").contains(&"variant: \"high\"".to_string()));
    let saved = std::fs::read_to_string(&calls).unwrap().lines().count();
    assert_eq!(saved - installed, 1, "저장 한 번에 모델 목록을 여러 번 조회했다");
}

/// 다른 폴더 이름의 clone 에서 `config init`·`update`·`config apply` 뒤 `git status` 가 비어 있다(카드는 추적 밖).
/// R6-06 넘김 `test_other_folder_clone_keeps_git_status_clean_through_init_update_apply`.
#[test]
fn other_folder_clone_stays_clean_through_init_update_apply() {
    let lab = Lab::new("apply-clone");
    let home = lab.at("pc1/home");
    std::fs::create_dir_all(home.parent().unwrap()).unwrap();
    let run = lab.import(&["--new", &home.display().to_string(), "--harness", "all", "--name", "Home"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let sets = [
        "delegate.architect.harness=claude", "delegate.architect.model=opus", "delegate.architect.reasoning=xhigh",
        "delegate.developer.harness=codex", "delegate.developer.model=gpt-example-codex", "delegate.developer.reasoning=medium",
    ];
    let mut args = vec!["config", "apply"];
    for set in &sets {
        args.extend(["--set", set]);
    }
    let applied = lab.pm(&home, &args);
    assert_eq!(applied.code, 0, "{}\n{}", applied.out, applied.err);
    assert!(card_lines(&home, ARCHITECT).contains(&"model: \"opus\"".to_string()));
    lab.commit(&home);
    assert_eq!(lab.status(&home), "");
    // 카드는 추적 밖이다(어댑터 카드 폴더마다 무시 파일만 추적).
    let tracked = common::git(&lab.tmp, &home, &["ls-files", ".claude/agents", ".codex/agents", ".opencode/agents"]);
    assert_eq!(tracked.split_whitespace().collect::<Vec<_>>(), [".claude/agents/.gitignore", ".codex/agents/.gitignore", ".opencode/agents/.gitignore"]);
    let clone = lab.at("pc2/other");
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git(&lab.tmp, clone.parent().unwrap(), &["clone", "-q", &home.display().to_string(), &clone.display().to_string()]);
    assert!(!rel(&clone, ARCHITECT).exists());
    let init = lab.pm(&clone, &["config", "init"]);
    assert_eq!(init.code, 0, "{}\n{}", init.out, init.err);
    // 세 하네스 카드 16개를 이 clone 의 local.conf 로 그리고 다시 열기 알림은 한 번(Python `test_fresh_clone_init_says_to_reopen_sessions_once`).
    assert!(init.out.contains("에이전트 카드 16개를 이 PC 의 local.conf 값으로 그렸습니다"), "{}", init.out);
    assert_eq!(init.out.matches(SESSION_REOPEN_NOTICE).count(), 1, "{}", init.out);
    // init 은 project.name 줄을 쓰지 않는다(Python `test_fresh_clone_init_then_update_finishes`).
    assert!(!read(&clone, CONF).lines().any(|line| line.starts_with("project.name")), "{}", read(&clone, CONF));
    assert_eq!(lab.status(&clone), "", "init 뒤");
    // init 은 행을 더하지 않고 같은 저장소를 가리키는 행을 알리며, push 첫 줄 검사가 "행이 둘 이상" 으로 멈추지 않는다.
    assert!(init.out.lines().any(|line| line == "repo 'other' 행이 areas.md 에 없다. 이 홈과 같은 저장소(git 주소)를 가리키는 행: home. 행을 더하지 않았다."), "{}", init.out);
    let rows: Vec<String> = read(&clone, ".project_manager/areas.md").lines().filter(|line| line.starts_with("| ") && !line.starts_with("| repo ")).map(|line| line.split('|').nth(1).unwrap().trim().to_string()).collect();
    assert_eq!(rows, ["home"]);
    let check = lab.pm(&clone, &["board", "regression", "check", "--cwd", "."]);
    assert!(!check.out.contains("행이 둘 이상") && !check.err.contains("행이 둘 이상"), "{}\n{}", check.out, check.err);
    // clone 에는 홈 실행 파일이 없다(git 이 무시한다). 실제 길에서는 진입 스크립트가 갱신 전에 받아 둔다. 그 자리를 표시 파일로 채운다(R7-09 훅 세트 검사).
    let binary = clone.join(pm_core::hook_set_rules::hook_binary_rel(pm_core::platform::Os::CURRENT));
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"binary").unwrap();
    let update = lab.pm(&clone, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    assert!(!update.err.contains("Traceback") && !update.err.contains("panicked"));
    assert_eq!(lab.status(&clone), "", "update 뒤");
    // 옛 init 이 쓴 빈 `project.name=` 줄이 있어도 갱신은 끝난다.
    let conf = read(&clone, CONF);
    write(&clone, CONF, &format!("{conf}project.name=\n"));
    let again = lab.pm(&clone, &["update", "--finish"]);
    assert_eq!(again.code, 0, "{}\n{}", again.out, again.err);
    write(&clone, CONF, &conf);
    let applied = lab.pm(&clone, &["config", "apply"]);
    assert_eq!(applied.code, 0, "{}\n{}", applied.out, applied.err);
    assert_eq!(lab.status(&clone), "", "apply 뒤");
}

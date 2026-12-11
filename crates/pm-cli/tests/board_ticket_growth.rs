//! 티켓 성장 명령 — Python `test_board_ticket_growth.py` 가운데 이 티켓이 받은 몫(이름 그대로). `section-add` 는 4단계 몫이라
//! 매개변수의 그 절반은 대응표에 넘김으로 적었고, 라운드 파일은 시험이 직접 쓴다.
//!
//! board git 홈(원격 있음). 티켓은 Python `_ticket_text` 와 같이 알 수 없는 중첩 칸 `custom` 을 갖는다.

mod common;

use common::{load, Home};
use pm_pycompat::pyyaml::Value;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

fn board_env() -> Home {
    Home::board_git("growth", Some("alice"), true)
}

fn ticket_text(tid: &str, status: &str, tier: Option<&str>) -> String {
    let tier = tier.map(|t| format!("tier: {t}\n")).unwrap_or_default();
    format!("---\nid: {tid}\ntitle: growth\nstatus: {status}\nclaimed_by: null\ndepends_on: []\n{tier}custom:\n  nested:\n  - keep\n---\n# {tid} — growth\n\n## 목표\n성장.\n")
}

fn write_ticket(home: &Home, tid: &str, status: &str, tier: Option<&str>) -> PathBuf {
    let target = if status == "draft" { ".drafts" } else { status };
    let path = home.tickets().join(target).join(format!("{tid}-growth.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, ticket_text(tid, if status == "draft" { "open" } else { status }, tier)).unwrap();
    path
}

fn seed_ticket(home: &Home, tid: &str, status: &str, tier: Option<&str>) -> PathBuf {
    let path = write_ticket(home, tid, status, tier);
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", &format!("seed {tid}")]);
    home.git(&home.board_root, &["push", "-q"]);
    path
}

fn head(home: &Home) -> String {
    home.git(&home.board_root, &["rev-parse", "HEAD"])
}

fn commit_count(home: &Home) -> u32 {
    home.git(&home.board_root, &["rev-list", "--count", "HEAD"]).trim().parse().unwrap()
}

fn custom_kept(fm: &Value) -> bool {
    fm.get("custom").and_then(|c| c.get("nested")) == Some(&common::seq(&["keep"]))
}

fn remote_text(home: &Home, relpath: &str) -> String {
    home.git(&home.remote(), &["show", &format!("main:{relpath}")])
}

fn rounds_dir(home: &Home, tid: &str) -> PathBuf {
    home.tickets().join("rounds").join(tid)
}

fn write_round(home: &Home, tid: &str, name: &str, text: &str) {
    let path = rounds_dir(home, tid).join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

// ── tier ────────────────────────────────────────────────────────────────

#[test]
fn tier_cli_records_updates_and_preserves_unrelated_frontmatter() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1002", "claimed", Some("legacy-value"));
    let before = commit_count(&home);
    assert_eq!(home.pm(&["tier", "T-1002", "normal"]).code, 0);
    let (fm, _) = load(&path);
    assert_eq!(fm.get("tier").and_then(Value::as_str), Some("normal"));
    assert!(custom_kept(&fm));
    assert_eq!(home.pm(&["tier", "T-1002", "hard"]).code, 0);
    let (fm, _) = load(&path);
    assert_eq!(fm.get("tier").and_then(Value::as_str), Some("hard"));
    assert!(custom_kept(&fm));
    assert_eq!(commit_count(&home), before + 2);
    assert!(remote_text(&home, "tickets/claimed/T-1002-growth.md").contains("\ntier: hard\n"));
}

/// tier 절반(section-add 절반은 4단계로 넘김).
#[test]
fn growth_commands_allow_each_active_state() {
    for status in ["open", "claimed"] {
        let home = board_env();
        let path = seed_ticket(&home, "T-1003", status, None);
        assert_eq!(home.pm(&["tier", "T-1003", "pm-direct"]).code, 0, "{status}");
        assert_eq!(load(&path).0.get("tier").and_then(Value::as_str), Some("pm-direct"));
    }
}

#[test]
fn growth_commands_reject_non_active_states_without_writes() {
    for status in ["blocked", "done"] {
        let home = board_env();
        let path = seed_ticket(&home, "T-1004", status, None);
        let before = std::fs::read_to_string(&path).unwrap();
        let before_head = head(&home);
        let run = home.pm(&["tier", "T-1004", "normal"]);
        assert_eq!(run.code, 1, "{status}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert_eq!(head(&home), before_head);
        assert!(run.err.contains("open/claimed 티켓") && !run.err.contains("draft×architect"), "{}", run.err);
    }
}

#[test]
fn draft_tier_remains_rejected() {
    let home = board_env();
    let path = write_ticket(&home, "T-1013", "draft", None);
    let before = std::fs::read(&path).unwrap();
    let run = home.pm(&["tier", "T-1013", "hard"]);
    assert_eq!(run.code, 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(run.err.contains("open/claimed 티켓만 허용"), "{}", run.err);
}

#[test]
fn tier_unknown_value_is_rc1_before_lookup_or_write() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1005", "open", None);
    let before = std::fs::read(&path).unwrap();
    let before_head = head(&home);
    let run = home.pm(&["tier", "T-1005", "extreme"]);
    assert_eq!(run.code, 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(head(&home), before_head);
    assert!(run.err.contains("허용값"), "{}", run.err);
}

#[test]
fn growth_commands_missing_ticket_are_rc2() {
    let home = board_env();
    let run = home.pm(&["tier", "T-9999", "normal"]);
    assert_eq!(run.code, 2);
    assert!(run.err.contains("ticket not found"), "{}", run.err);
}

#[test]
fn growth_commands_commit_failure_preserves_local_mutation() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1006", "open", None);
    let hook = home.board_root.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before_head = head(&home);
    let run = home.pm(&["tier", "T-1006", "hard"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(head(&home), before_head);
    assert_eq!(load(&path).0.get("tier").and_then(Value::as_str), Some("hard"));
    assert!(run.err.contains("board local commit 실패") && run.out.contains("local-only/uncommitted"), "{}\n{}", run.out, run.err);
}

// ── design ──────────────────────────────────────────────────────────────

#[test]
fn design_cli_records_updates_and_preserves_unrelated_frontmatter() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1019", "claimed", None);
    let before = commit_count(&home);
    assert_eq!(home.pm(&["design", "T-1019", "required"]).code, 0);
    let (fm, _) = load(&path);
    assert_eq!(fm.get("design").and_then(Value::as_str), Some("required"));
    assert!(custom_kept(&fm));
    assert_eq!(home.pm(&["design", "T-1019", "done"]).code, 0);
    let (fm, _) = load(&path);
    assert_eq!(fm.get("design").and_then(Value::as_str), Some("done"));
    assert!(custom_kept(&fm));
    assert_eq!(commit_count(&home), before + 2);
    assert!(remote_text(&home, "tickets/claimed/T-1019-growth.md").contains("\ndesign: done\n"));
}

#[test]
fn design_allows_every_active_state_including_draft() {
    for status in ["open", "claimed", "draft"] {
        let home = board_env();
        let path = if status == "draft" { write_ticket(&home, "T-1020", status, None) } else { seed_ticket(&home, "T-1020", status, None) };
        let before = commit_count(&home);
        assert_eq!(home.pm(&["design", "T-1020", "done"]).code, 0, "{status}");
        assert_eq!(load(&path).0.get("design").and_then(Value::as_str), Some("done"));
        assert_eq!(commit_count(&home), if status == "draft" { before } else { before + 1 }, "{status}");
    }
}

#[test]
fn design_rejects_non_active_states_without_writes() {
    for status in ["blocked", "done"] {
        let home = board_env();
        let path = seed_ticket(&home, "T-1021", status, None);
        let before = std::fs::read_to_string(&path).unwrap();
        let before_head = head(&home);
        let run = home.pm(&["design", "T-1021", "done"]);
        assert_eq!(run.code, 1, "{status}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert_eq!(head(&home), before_head);
        assert!(run.err.contains("open/claimed/draft 티켓"), "{}", run.err);
    }
}

/// Python 은 동기 함수 호출 0 을 본다. Rust 는 결과로 본다 — board git HEAD 와 원격이 그대로다.
#[test]
fn design_draft_never_syncs() {
    let home = board_env();
    let path = write_ticket(&home, "T-1022", "draft", None);
    let before_head = head(&home);
    let remote_before = home.git(&home.remote(), &["rev-parse", "main"]);
    assert_eq!(home.pm(&["design", "T-1022", "done"]).code, 0);
    assert_eq!(load(&path).0.get("design").and_then(Value::as_str), Some("done"));
    assert_eq!((head(&home), home.git(&home.remote(), &["rev-parse", "main"])), (before_head, remote_before));
}

#[test]
fn design_missing_ticket_is_rc2() {
    let home = board_env();
    let run = home.pm(&["design", "T-9999", "done"]);
    assert_eq!(run.code, 2);
    assert!(run.err.contains("ticket not found"), "{}", run.err);
}

#[test]
fn design_rejects_the_abolished_exemption_value() {
    for value in ["waived", "waived: 리뷰 상한 초과"] {
        let home = board_env();
        let path = seed_ticket(&home, "T-1023", "open", None);
        let before = std::fs::read(&path).unwrap();
        let run = home.pm(&["design", "T-1023", value]);
        assert_eq!(run.code, 1, "{value}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn design_unrecognized_value_is_rc1_before_lookup_or_write() {
    let home = board_env();
    let before_head = head(&home);
    let run = home.pm(&["design", "T-9999", "requried"]);
    assert_eq!(run.code, 1);
    assert_eq!(head(&home), before_head);
    assert!(run.err.contains("인식 불가"), "{}", run.err);
}

// ── 해석기 ──────────────────────────────────────────────────────────────

/// Python 은 해석기가 고르는 함수를 본다. Rust 는 해석된 하위 명령 이름과 쓰는 명령 분류를 본다(section-add 는 4단계 몫이라 뺌).
#[test]
fn parser_dispatch_keeps_existing_commands_and_classifies_growth_mutations() {
    let parse = |argv: &[&str]| {
        let full: Vec<std::ffi::OsString> = ["pm", "board"].iter().chain(argv).map(Into::into).collect();
        match pm_cli::cli::parse(full).unwrap().command {
            pm_cli::cli::PmCommand::Board(command) => command.name().to_string(),
            _ => panic!("board 명령이 아니다"),
        }
    };
    for (argv, name) in [(&["claim", "T-1"][..], "claim"), (&["promote", "T-1"], "promote"), (&["complete", "T-1"], "complete"), (&["tier", "T-1", "hard"], "tier"), (&["design", "T-1", "done"], "design")] {
        assert_eq!(parse(argv), name);
    }
    for name in ["tier", "design", "promote", "new"] {
        assert!(pm_core::board_command_rules::MUTATION_SUBCOMMANDS.contains(&name));
    }
}

// ── 조회의 라운드(앞 티켓 함수) ──────────────────────────────────────────

#[test]
fn show_assembles_the_spec_and_the_rounds_in_ordinal_order() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1015", "claimed", None);
    write_round(&home, "T-1015", "01-developer.md", "## 구현 보충 (developer · 2026-01-02)\n\n실제 구현 산출.\n");
    // 빈 양식은 4단계(section-add) 몫이라 Rust 에 렌더가 있는 architect 양식으로 돌려받지 않은 라운드를 만든다(Python 은 code-reviewer).
    write_round(&home, "T-1015", "02-architect.md", &format!("## 설계 (architect · 2026-01-02)\n\n{}", pm_core::round_form::render_plain_role_form("architect").unwrap()));
    let run = home.pm(&["show", "T-1015"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains(&std::fs::read_to_string(&path).unwrap()), "{}", run.out);
    assert!(run.out.find("--- 01-developer ---").unwrap() < run.out.find("--- 02-architect").unwrap());
    assert!(run.out.contains("실제 구현 산출."));
    assert!(run.out.contains("--- 02-architect (산출 없음) ---") && run.out.contains("돌려받지 않은 라운드 1건: 02-architect.md"), "{}", run.out);
}

#[test]
fn show_without_rounds_prints_only_the_spec() {
    let home = board_env();
    seed_ticket(&home, "T-1016", "open", None);
    let run = home.pm(&["show", "T-1016"]);
    assert_eq!(run.code, 0);
    let tail = run.out.split("-- T-1016 (open/) --").nth(1).unwrap();
    assert!(!tail.contains("-- 라운드") && !tail.contains("돌려받지 않은") && !tail.contains("--- 0"), "{tail}");
}

#[test]
fn show_survives_a_malformed_round_file() {
    let home = board_env();
    seed_ticket(&home, "T-1017", "open", None);
    write_round(&home, "T-1017", "notes.md", "라운드가 아닌 파일\n");
    let run = home.pm(&["show", "T-1017"]);
    assert_eq!(run.code, 0);
    assert!(run.out.contains("-- T-1017 (open/) --") && run.err.contains("라운드 조회 실패"), "{}\n{}", run.out, run.err);
}

// ── 같은 잠금(R2-09 명령) ───────────────────────────────────────────────

struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 제자리 쓰기(tier)와 상태 이동은 같은 board 잠금을 쓴다 — 시험이 잠금을 쥔 동안 tier 는 쓰지 못하고, 놓은 뒤 쓴다.
#[test]
fn inplace_write_and_lifecycle_transition_share_one_ticket_lock() {
    let home = board_env();
    let path = seed_ticket(&home, "T-1030", "open", None);
    let mut child = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
        cmd.arg("--home").arg(&home.root).args(["board", "tier", "T-1030", "hard"]).current_dir(&home.root).stdout(Stdio::null()).stderr(Stdio::null());
        child = Some(Spawned(cmd.spawn().unwrap()));
        std::thread::sleep(LOCK_HOLD);
        assert!(child.as_mut().unwrap().0.try_wait().unwrap().is_none());
        assert_eq!(load(&path).0.get("tier"), None);
        Ok(())
    })
    .unwrap();
    let spawned = child.as_mut().unwrap();
    let started = Instant::now();
    let code = loop {
        if let Some(status) = spawned.0.try_wait().unwrap() {
            break status.code().unwrap();
        }
        assert!(started.elapsed() < CHILD_LIMIT);
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(code, 0);
    assert_eq!(load(&path).0.get("tier").and_then(Value::as_str), Some("hard"));
}

/// 같은 역할 병렬 두 라운드 — 01 을 돌려받은 뒤에도 손대지 않은 02 는 돌려받지 않음으로 남는다(Python 은 code-reviewer, 빈 양식이 있는 architect 로 본다).
#[test]
fn show_keeps_marking_a_parallel_round_uncollected() {
    let home = board_env();
    seed_ticket(&home, "T-1018", "claimed", None);
    let form = format!("## 설계 (architect · 2026-01-02)\n\n{}", pm_core::round_form::render_plain_role_form("architect").unwrap());
    write_round(&home, "T-1018", "01-architect.md", "## 설계 (architect · 2026-01-02)\n\n실측 대조 결과.\n");
    write_round(&home, "T-1018", "02-architect.md", &form);
    let second_before = std::fs::read(rounds_dir(&home, "T-1018").join("02-architect.md")).unwrap();
    let run = home.pm(&["show", "T-1018"]);
    assert_eq!(run.code, 0);
    assert_eq!(std::fs::read(rounds_dir(&home, "T-1018").join("02-architect.md")).unwrap(), second_before);
    let first = run.out.split("--- 02-architect").next().unwrap().split("--- 01-architect").nth(1).unwrap();
    assert!(!first.contains("(산출 없음)"), "{}", run.out);
    assert!(run.out.contains("--- 02-architect (산출 없음) ---") && run.out.contains("돌려받지 않은 라운드 1건: 02-architect.md"), "{}", run.out);
}

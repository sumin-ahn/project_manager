//! 하네스 설정 반영과 압축 한도 기록의 명령 시험(R7-05 설계 4.4·7.1·9.3절, 계약 AT-010).
//!
//! - 현황(`pm config status --json` 의 `conf.ctx_budget`): 설정 파일 값이 JSON 으로 낼 수 없는 값(TOML 날짜·inf)이면 그 글로 싣는다(D8·D9).
//!   `SlotHome`(사용자 홈·하네스 설정 폴더·PATH 격리)으로 띄운다.
//! - import·add-harness·apply·수용·갱신: `import_support::Lab` 의 프로토콜 가짜 하네스(claude 창 조회, codex 앱 서버, opencode 모델 목록)와
//!   격리한 사용자 홈(Codex 모델 캐시)으로 띄운다. 막는 조건(값 검사, 조회 실패, 깨진 JSONC·TOML, 줄 편집이 깨는 값, 설정 자리의 폴더·링크,
//!   Ctrl+C)은 홈 트리(`.git` 제외)가 실행 전과 같은지 본다 — 계획과 거절이 그 명령의 첫 쓰기 앞에 있다는 단언이다. 쓰기 단계 실패는 1 이다.

use crate::import_support;
use crate::slot_home;

use import_support::*;
use pm_core::adapter_judgment::content_sha256;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use slot_home::{Layout, SlotHome};
use std::path::Path;

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";
/// codex 만 기록한 압축 한도 기록(측정 홈의 꼴, 시각 고정).
const CTX_RECORD: &str = r#"{
  "applied_at": "2026-12-10T20:00:00+00:00",
  "harnesses": {
    "codex": {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000,
      "models": [{"C": 200000, "basis": {"context_window": 1000000, "max_context_window": null, "model_context_window": null, "percent": 100}, "id": "fixture-model", "provider": "openai"}],
      "precompact": 160000, "settings": {"model_auto_compact_token_limit": 180000}}
  },
  "inputs": {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
    "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000", "harness.opencode.ctx_window_tokens": "200000"},
  "schema": 5
}"#;
const RECORD: &str = ".project_manager/.local/ctx-budget.json";
const CLAUDE_LOCAL: &str = ".claude/settings.local.json";
const OPENCODE_LOCAL: &str = ".opencode/opencode.json";
const CODEX_CONFIG: &str = ".codex/config.toml";
const RECEIPT_TEMP: &str = ".project_manager/install.json.tmp";
const RECEIPT_LOCK: &str = ".project_manager/.local/install-receipt.lock";
const APPLIED: &str = "  ✓ 하네스 설정 반영: ";
/// 가짜 claude 의 반영 줄(압축 지점 180,000 + 예약 33,000).
const CLAUDE_LINE: &str = "  ✓ 하네스 설정 반영: .claude/settings.local.json autoCompactWindow (없음) → 213000";
/// 가짜 opencode 목록의 반영 줄 둘(C 167,232, 압축 지점 150,508).
const OPENCODE_LINES: [&str; 2] = [
    "  ✓ 하네스 설정 반영: .opencode/opencode.json provider.ollama.models.\"glm-5.3:cloud\".limit.input (없음) → 167232",
    "  ✓ 하네스 설정 반영: .opencode/opencode.json compaction.reserved (없음) → 16724",
];
const NOTHING_CHANGED: &str = "파생 파일: 바뀐 줄 없음 (이미 local.conf 값과 같다).";

fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// codex 설정 파일과 기록을 둔 git 홈.
fn codex_home(tag: &str) -> SlotHome {
    let home = SlotHome::new(tag, Layout::N);
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    std::fs::write(home.home.join(".project_manager").join("local.conf"), "harness.codex.ctx_window_tokens=200000\n").unwrap();
    std::fs::write(home.home.join(".project_manager").join(".local").join("ctx-budget.json"), CTX_RECORD).unwrap();
    std::fs::create_dir_all(home.home.join(".codex")).unwrap();
    home.git(&home.home, &["init", "-q"]);
    home.git(&home.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.home, &["add", "-A"]);
    home.git(&home.home, &["commit", "-q", "--allow-empty", "-m", "home"]);
    home
}

fn codex_mismatch(home: &SlotHome) -> String {
    let run = home.ok(&["config", "status", "--json"]);
    let document = loads(run.out.trim_end()).unwrap();
    let codex = document.get("conf").and_then(|conf| conf.get("ctx_budget")).and_then(|budget| budget.get("codex")).unwrap();
    assert_eq!(codex.get("status"), Some(&JValue::Str("ok".into())), "{}", run.out);
    dumps(codex.get("settings_mismatch").unwrap(), JsonLayout::OneLine)
}

/// D8·D9(명령 수준) — TOML 날짜와 inf 는 그 글(`1979-05-27`, `Infinity`)로 `settings_mismatch.file` 에 실리고 현황은 0 으로 끝난다
/// (Python 은 `TypeError` traceback, `Infinity` 토큰). 같은 값이면 빈 목록이다.
#[test]
fn status_reports_unjsonable_settings_values_as_text() {
    let home = codex_home("ctx-cmd-status");
    let config = home.home.join(".codex").join("config.toml");
    std::fs::write(&config, "model_auto_compact_token_limit = 180000\n").unwrap();
    assert_eq!(codex_mismatch(&home), "[]");
    std::fs::write(&config, "model_auto_compact_token_limit = 1979-05-27\n").unwrap();
    assert_eq!(codex_mismatch(&home), r#"[{"path": "model_auto_compact_token_limit", "file": "1979-05-27", "record": 180000}]"#);
    std::fs::write(&config, "model_auto_compact_token_limit = inf\n").unwrap();
    assert_eq!(codex_mismatch(&home), r#"[{"path": "model_auto_compact_token_limit", "file": "Infinity", "record": 180000}]"#);
}

// ── 공통 도우미(Lab) ──────────────────────────────────────────────────────────

fn applied_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|line| line.starts_with(APPLIED) || line.starts_with("[dry-run] 하네스 설정 반영 예정: ") || line.starts_with("✓ 반영: ")).collect()
}

fn record_harnesses(home: &Path) -> Vec<String> {
    let record = loads(&read(home, RECORD)).unwrap();
    match record.get("harnesses") {
        Some(JValue::Obj(pairs)) => pairs.iter().map(|(name, _)| name.clone()).collect(),
        other => panic!("{other:?}"),
    }
}

/// 갱신 잠금 파일(R6-06 이 갱신 첫머리에 만들고 남겨 두는 자리, 두 판 대조 규칙 '갱신 잠금·임시 자리')을 뺀 홈 트리(`.git` 제외).
fn tree(home: &Path) -> Vec<(String, Vec<u8>)> {
    snapshot(home).into_iter().filter(|(path, _)| path != ".project_manager/.local/update.lock").collect()
}

/// 홈에서 `pm` 을 돌려 종료 코드 `code` 와 표준 오류 `needle` 을 보고, 홈 트리가 그대로인지 본다. 표준 오류를 돌려준다.
fn refused_unchanged(lab: &Lab, home: &Path, args: &[&str], code: i32, needle: &str) -> String {
    let before = tree(home);
    let run = lab.pm(home, args);
    assert_eq!(run.code, code, "{args:?}\n{}\n{}", run.out, run.err);
    assert!(run.err.contains(needle), "{args:?}: {}", run.err);
    assert!(!run.err.contains("panicked") && !run.err.contains("Traceback"), "{}", run.err);
    assert_eq!(tree(home), before, "{args:?}: 막는 조건에서 홈을 바꿨다");
    run.err
}

// ── import ──────────────────────────────────────────────────────────────────

/// A1·A2 — `--harness all` 설치는 PC 전용 파일 둘과 기록을 쓰고 반영 줄 셋을 낸다(추적 파일들 먼저, 하네스 차례, 지움 먼저). Codex 는 출하값과
/// 같아 줄이 없다. 같은 값의 apply 는 바뀐 줄이 없고 기록(`applied_at`)도 다시 쓰지 않는다. 추적 설정 파일은 출하본 그대로라 git 이
/// 깨끗하다. 값을 바꾼 apply 는 줄을 내고 `--json` 은 `applied` 목록이다.
#[test]
fn import_all_writes_pc_files_then_apply_keeps_the_record() {
    let lab = Lab::new("ctx-import-all");
    let home = lab.at("all");
    let run = lab.import(&["--new", &shown(&home), "--harness", "all"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(applied_lines(&run.out), [CLAUDE_LINE, OPENCODE_LINES[0], OPENCODE_LINES[1]]);
    lab.commit(&home);
    assert_eq!(read(&home, CLAUDE_LOCAL), "{\n  \"autoCompactWindow\": 213000\n}\n");
    let opencode = loads(&read(&home, OPENCODE_LOCAL)).unwrap();
    let limit = opencode.get("provider").and_then(|p| p.get("ollama")).and_then(|p| p.get("models")).and_then(|m| m.get("glm-5.3:cloud"));
    assert_eq!(limit.and_then(|m| m.get("limit")).and_then(|l| l.get("input")), Some(&JValue::Int(167_232)));
    assert_eq!(record_harnesses(&home), ["claude", "codex", "opencode"]);
    assert_eq!(lab.status(&home), "", "추적 설정 파일이 바뀌었거나 PC 전용 파일이 git 에 보인다");
    let record = read(&home, RECORD);

    let again = lab.pm(&home, &["config", "apply"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert_eq!(applied_lines(&again.out), Vec::<&str>::new());
    assert!(again.out.contains(NOTHING_CHANGED), "{}", again.out);
    assert_eq!(read(&home, RECORD), record, "같은 입력의 다시 돌림이 기록을 다시 썼다");

    let changed = lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]);
    assert_eq!(changed.code, 0, "{}", changed.err);
    assert_eq!(
        applied_lines(&changed.out),
        [
            "✓ 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000",
            "✓ 반영: .claude/settings.local.json autoCompactWindow 213000 → 203000",
            "✓ 반영: .opencode/opencode.json compaction.reserved 16724 → 25085",
        ]
    );
    let json = lab.pm(&home, &["config", "apply", "--json", "--set", "ctx.compact_at_pct=86"]);
    assert_eq!(json.code, 0, "{}", json.err);
    let applied = loads(json.out.trim_end()).unwrap();
    assert_eq!(applied.get("changed"), Some(&JValue::Bool(true)));
    assert_eq!(
        dumps(applied.get("applied").unwrap(), JsonLayout::OneLine),
        r#"[".codex/config.toml model_auto_compact_token_limit 170000 → 172000", ".claude/settings.local.json autoCompactWindow 203000 → 205000", ".opencode/opencode.json compaction.reserved 25085 → 23413"]"#
    );
}

/// 설치의 줄 차례(claude 하나): 조회는 `--autocompact auto` 와 확인 조회(창) 두 번이다.
#[test]
fn import_claude_queries_twice_and_prints_one_line() {
    let lab = Lab::new("ctx-import-claude");
    let target = lab.at("home");
    let run = lab.import(&["--new", &shown(&target), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(applied_lines(&run.out), [CLAUDE_LINE]);
    let calls = lab.harness_calls();
    let windows: Vec<&str> = calls.iter().filter_map(|call| call.rsplit_once("--autocompact ").map(|(_, value)| value)).collect();
    assert_eq!(windows, ["auto", "213000"], "{calls:?}");
}

/// `test_t0955_opencode_install_with_unlisted_shipped_model`(받아 옮김) — 출하 모델이 목록에 없으면 설치는 0 이고, 표준 오류가 그 모델과
/// 반영하지 않음을 알리며, PC 전용 파일·기록에 opencode 가 없고 추적 설정 파일은 출하본 그대로다.
#[test]
fn t0955_opencode_install_with_unlisted_shipped_model() {
    let lab = Lab::new("ctx-oc-unlisted");
    std::fs::write(
        lab.fake_bin.join("opencode.listing"),
        r#"{"data":[{"providerID":"opencode","id":"big-pickle","variants":[],"limit":{"context":200000,"output":32000}}]}"#,
    )
    .unwrap();
    let target = lab.at("home");
    let run = lab.import(&["--new", &shown(&target), "--harness", "opencode"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("opencode 사용 한도 대상에서 뺀 모델(opencode 모델 목록에 없음): ollama/glm-5.3:cloud"), "{}", run.err);
    assert!(run.err.contains("opencode 사용 한도를 반영하지 않았습니다 (쓸 수 있는 모델 없음)."), "{}", run.err);
    assert!(!rel(&target, OPENCODE_LOCAL).exists());
    assert_eq!(record_harnesses(&target), Vec::<String>::new());
    assert_eq!(applied_lines(&run.out), Vec::<&str>::new());
}

/// 설치의 계획 거부(조회 실패)는 계획 출력과 첫 쓰기 앞이다 — `오류:` 와 1, `--new` 대상은 빈 폴더만 남고(같은 명령으로 다시 돌릴 수 있다)
/// `--into` 홈은 그대로다(깨진 추적 설정 파일). PATH 에 하네스가 없으면 알림 한 줄로 건너뛴다.
#[test]
fn import_plan_refusals_come_before_the_first_write() {
    let lab = Lab::new("ctx-import-refuse");
    lab.ctx_mode("claude", "refuse");
    let target = lab.at("new");
    let run = lab.import(&["--new", &shown(&target), "--harness", "claude"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.starts_with("오류: 사용 한도·압축 비율을 하네스 설정 파일에 반영하지 않았습니다 — 아래를 고친 뒤 다시 실행하십시오.\n  - Claude Code 모델 한도를 확인하지 못했습니다 (claude 가 context 요청을 거부함)."), "{}", run.err);
    assert!(!run.out.contains("[pm import]"), "계획을 냈다: {}", run.out);
    assert_eq!(snapshot(&target), Vec::<(String, Vec<u8>)>::new(), "--new 대상에 빈 폴더 밖의 것이 생겼다");
    lab.ctx_mode("claude", "");

    let home = lab.installed("into", "claude", &[]);
    write(&home, ".claude/settings.json", "{\"mine\": true,,}\n");
    let before = snapshot(&home);
    let run = lab.import(&["--into", &shown(&home), "--harness", "claude"]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("  - .claude/settings.json 를 풀지 못했습니다 (Expecting property name enclosed in double quotes: line 1 column 16 (char 15))."), "{}", run.err);
    assert_eq!(snapshot(&home), before);

    let plain = lab.at("plain");
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&plain), "--harness", "claude"], &lab.git_path(), &[]);
    assert_eq!(run.code, 1, "--harness 로 고른 하네스가 PATH 에 없으면 설치 앞 검사가 막는다(R6-05): {}", run.err);
}

// ── add-harness ─────────────────────────────────────────────────────────────

/// `test_add_harness.py::add_harness_changes_nothing_when_the_model_limit_lookup_fails`(바꿔 옮김: 가짜 codex 가 응답 전에 끝남) — 계획 출력 앞에서
/// 1, 홈 트리(설치 기록·local.conf 포함) 그대로.
#[test]
fn add_harness_changes_nothing_when_the_model_limit_lookup_fails() {
    let lab = Lab::new("ctx-ah-lookup");
    let home = lab.installed("host", "claude", &[]);
    lab.ctx_mode("codex", "exit");
    let err = refused_unchanged(&lab, &home, &["config", "add-harness", "codex"], 1, "  - Codex 모델 한도를 확인하지 못했습니다 (codex 가 응답 전에 종료됨).");
    assert!(err.starts_with("오류: 사용 한도·압축 비율을"), "{err}");
    let run = lab.pm(&home, &["config", "add-harness", "codex", "--dry-run"]);
    assert_eq!(run.code, 0, "dry-run 은 조회하지 않는다: {}", run.err);
}

/// Python `test_add_harness.py::test_add_harness_applies_ctx_values` — 더한 하네스의 설정 파일에도 local.conf 압축 비율이 들어가고(템플릿
/// 값 180000 이 아니라 85% 값 170000, 창 키는 쓰지 않는다) 반영 줄을 낸다. 이미 있던 claude 설정(PC 전용 파일)도 같은 값으로 맞춘다.
#[test]
fn add_harness_applies_ctx_values() {
    let lab = Lab::new("ctx-ah-apply");
    let home = lab.installed("host", "claude", &[]);
    let conf: String = read(&home, CONF).lines().filter(|line| !line.starts_with("ctx.compact_at_pct=")).map(|line| format!("{line}\n")).collect();
    write(&home, CONF, &format!("{conf}ctx.compact_at_pct=85\n"));
    let run = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let config = read(&home, CODEX_CONFIG);
    assert!(config.contains("model_auto_compact_token_limit = 170000\n"), "{config}");
    assert!(!config.lines().any(|line| line.starts_with("model_context_window")), "{config}");
    assert!(run.out.contains("  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000\n"), "{}", run.out);
    assert!(run.out.contains("  ✓ 하네스 설정 반영: .claude/settings.local.json autoCompactWindow 213000 → 203000\n"), "{}", run.out);
    assert_eq!(read(&home, CLAUDE_LOCAL), "{\n  \"autoCompactWindow\": 203000\n}\n");
}

/// `test_pm_import.py::add_harness_codex_refresh_preserves_different_instance_config`(옮김, 둘) — 이 홈의 codex 설정·훅 파일은 그대로 두고
/// (`[keep]`), 추적 설정 파일이면 하네스 설정 반영이 관리 키 줄 하나만 덧붙인다.
#[test]
fn add_harness_codex_refresh_preserves_different_instance_config() {
    let lab = Lab::new("ctx-ah-keep");
    for relpath in [CODEX_CONFIG, ".codex/hooks.json"] {
        let home = lab.installed(&format!("host-{}", relpath.replace(['/', '.'], "-")), "claude", &[]);
        assert_eq!(lab.pm(&home, &["config", "add-harness", "codex"]).code, 0);
        let local = "# adopter-owned local policy\n";
        write(&home, relpath, local);
        write(&home, ".codex/agents/developer.toml", "LOCAL AGENT CUSTOMIZATION\n");
        let run = lab.pm(&home, &["config", "add-harness", "codex"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.out.lines().any(|line| line == format!("  [keep] {relpath}")), "{}", run.out);
        assert!(!read(&home, ".codex/agents/developer.toml").contains("LOCAL AGENT CUSTOMIZATION"));
        if relpath == CODEX_CONFIG {
            assert_eq!(read(&home, relpath), format!("{local}model_auto_compact_token_limit = 180000\n"));
            assert!(run.out.contains("  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit (없음) → 180000\n"), "{}", run.out);
        } else {
            assert_eq!(read(&home, relpath), local);
        }
    }
}

/// `test_pm_import.py::add_harness_codex_instance_config_bypasses_broken_backup_root`(바꿔 옮김, 둘) — 그대로 두는 설정 파일은 백업 계획에
/// 없다. 백업 자리가 파일이면 공유 문서 다시 그리기의 백업 자리 확인이 쓰기 전에 1 로 막는다(R6-05 PM 판단 6, Python 은 다시 그리기를
/// 건너뛰고 0). 하네스 설정 반영의 조회도 그 뒤라 하지 않는다. 홈과 그 파일 바이트가 그대로다.
#[test]
fn add_harness_codex_instance_config_bypasses_broken_backup_root() {
    let lab = Lab::new("ctx-ah-backup");
    for relpath in [CODEX_CONFIG, ".codex/hooks.json"] {
        let home = lab.installed(&format!("host-{}", relpath.replace(['/', '.'], "-")), "claude", &[]);
        let local = "# adopter-owned local policy\n";
        write(&home, relpath, local);
        // 백업해야 바꿀 수 있는 공유 문서.
        let raw = ".project_manager/wiki/raw/README.md";
        write(&home, raw, &format!("{}\n채택자가 쓴 줄\n", read(&home, raw)));
        write(&home, ".pm_import_backups", "not a directory");
        let calls = lab.harness_calls().len();
        refused_unchanged(&lab, &home, &["config", "add-harness", "codex"], 1, "오류: dst 조상 경로에 디렉토리가 아닌 파일이 있습니다: ");
        assert_eq!(read(&home, relpath), local);
        assert_eq!(lab.harness_calls().len(), calls, "막는 조건 뒤에 조회했다");
    }
}

// ── apply ───────────────────────────────────────────────────────────────────

/// `test_t0943_claude_refuses_without_writing`(받아 옮김, 둘) — 확인 조회의 압축 기준이 P 가 아니거나(창 573,000 → 기준 543,000 ≠ 540,000)
/// 창이 100,000 미만이면(W 70,000 → P 63,000 → 창 96,000) 3, 어떤 파일도 바뀌지 않는다. 조회는 앞 갈래가 두 번, 뒤 갈래가 한 번(`auto`).
#[test]
fn t0943_claude_refuses_without_writing() {
    let lab = Lab::new("ctx-claude-refuse");
    let home = lab.installed("home", "claude", &[]);
    lab.ctx_mode("claude", "shift");
    let skip = lab.harness_calls().len();
    let err = refused_unchanged(&lab, &home, &["config", "apply", "--set", "harness.claude.ctx_window_tokens=600000"], 3, "540000");
    assert!(err.contains("543000"), "{err}");
    let windows: Vec<String> = lab.harness_calls()[skip..].iter().filter_map(|call| call.rsplit_once("--autocompact ").map(|(_, value)| value.to_string())).collect();
    assert_eq!(windows, ["auto", "573000"]);
    lab.ctx_mode("claude", "");
    let skip = lab.harness_calls().len();
    let err = refused_unchanged(&lab, &home, &["config", "apply", "--set", "harness.claude.ctx_window_tokens=70000"], 3, "96000");
    assert!(err.contains("100000~1000000"), "{err}");
    assert!(err.starts_with("[중단] 설정을 반영하지 않았습니다 (local.conf·파생 파일 그대로) — 아래를 고친 뒤 다시 실행하십시오.\n  - "), "{err}");
    let windows: Vec<String> = lab.harness_calls()[skip..].iter().filter_map(|call| call.rsplit_once("--autocompact ").map(|(_, value)| value.to_string())).collect();
    assert_eq!(windows, ["auto"]);
}

/// `test_t0943_codex_refuses_without_writing`(받아 옮김, 둘) — 캐시에 모델 행이 없거나 P 가 실효 창의 90% 를 넘으면 3, 어떤 파일도 바뀌지
/// 않는다. 캐시가 없으면 로그인 안내다.
#[test]
fn t0943_codex_refuses_without_writing() {
    let lab = Lab::new("ctx-codex-refuse");
    let home = lab.installed("home", "codex", &[]);
    let cache = lab.at("user-home/.codex/models_cache.json");
    std::fs::write(&cache, CODEX_CACHE.replace("gpt-fixture", "gpt-other")).unwrap();
    refused_unchanged(&lab, &home, &["config", "apply", "--set", "ctx.compact_at_pct=94"], 3, "gpt-fixture 행이 없거나");
    std::fs::write(&cache, CODEX_CACHE).unwrap();
    refused_unchanged(&lab, &home, &["config", "apply", "--set", "harness.codex.ctx_window_tokens=600000", "--set", "ctx.compact_at_pct=95"], 3, "245480");
    std::fs::remove_file(&cache).unwrap();
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "Codex 가 모델 목록을 받지 못했습니다(");
}

/// `test_t0943_record_write_failure_returns_rc1`(받아 옮김, Unix 폴더 권한) — 기록만 다시 써야 할 때 기록을 쓰지 못하면 바꾼 파일이 없어도 1
/// 이고 local.conf·설정 파일·기록은 그대로다. 값 검사의 거부는 그대로 3 이다.
#[cfg(unix)]
#[test]
fn t0943_record_write_failure_returns_rc1() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("ctx-record-fail");
    let home = lab.installed("home", "claude", &[]);
    std::fs::remove_file(rel(&home, RECORD)).unwrap();
    let local_dir = rel(&home, ".project_manager/.local");
    std::fs::set_permissions(&local_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let err = refused_unchanged(&lab, &home, &["config", "apply"], 1, "  - 압축 한도 기록(.project_manager/.local/ctx-budget.json)을 쓰지 못했습니다.");
    assert!(err.contains("[중단] 쓰기 단계에서 멈췄습니다 (바꾼 파일 없음) — "), "{err}");
    std::fs::set_permissions(&local_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = refused_unchanged(&lab, &home, &["config", "apply", "--set", "ctx.precompact_at_pct=95"], 3, "ctx.precompact_at_pct=95");
    assert!(err.contains("[중단] 설정을 반영하지 않았습니다"), "{err}");
}

/// 설계 7.1 의 설정 파일 갈래 — 깨진 JSONC·TOML, 줄 편집이 문서를 깨는 값(D6), 바뀔 설정 자리가 폴더(D13)는 3 이고 홈 그대로다. 형이 다른
/// 값(글)은 관리 키 값 자리만 바꾼다. 작은따옴표 키는 그 줄의 값을 바꾼다(D7).
#[test]
fn apply_refuses_broken_or_unwritable_settings_before_writing() {
    let lab = Lab::new("ctx-apply-files");
    let home = lab.installed("home", "all", &[]);
    lab.commit(&home);
    let opencode = read(&home, ".opencode/opencode.jsonc");
    write(&home, ".opencode/opencode.jsonc", "{\n  \"provider\": {\n");
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "  - .opencode/opencode.jsonc 를 풀지 못했습니다 (");
    write(&home, ".opencode/opencode.jsonc", &opencode);
    let codex = read(&home, CODEX_CONFIG);
    write(&home, CODEX_CONFIG, &codex.replace("model_auto_compact_token_limit = 180000", "model_auto_compact_token_limit = [1, 2]"));
    // 배열 값의 줄 편집은 문서를 깨고 다시 풀기가 거부한다(D6: 오류 글은 R6-03 TOML 읽기의 글).
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "  - .codex/config.toml 를 풀지 못했습니다 (Expected newline or end of document after a statement (at line 19, column 41)).");
    write(&home, CODEX_CONFIG, "model_auto_compact_token_limit = 180000\n[x\n");
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "  - .codex/config.toml 를 풀지 못했습니다 (");
    write(&home, CODEX_CONFIG, &codex.replace("model_auto_compact_token_limit = 180000", "model_auto_compact_token_limit = \"x\""));
    let run = lab.pm(&home, &["config", "apply"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(applied_lines(&run.out), ["✓ 반영: .codex/config.toml model_auto_compact_token_limit \"x\" → 180000"]);
    assert_eq!(read(&home, CODEX_CONFIG), codex);
    write(&home, CODEX_CONFIG, &codex.replace("model_auto_compact_token_limit = 180000", "'model_auto_compact_token_limit' = 1"));
    let run = lab.pm(&home, &["config", "apply"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(read(&home, CODEX_CONFIG), codex.replace("model_auto_compact_token_limit = 180000", "'model_auto_compact_token_limit' = 180000"));
    std::fs::remove_file(rel(&home, CLAUDE_LOCAL)).unwrap();
    std::fs::create_dir_all(rel(&home, CLAUDE_LOCAL)).unwrap();
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "  - .claude/settings.local.json 자리가 폴더라 쓸 수 없습니다 — ");
}

/// D13(링크) — 바뀔 PC 전용 설정 자리가 링크면 3 이고 링크와 그 대상이 그대로다.
#[cfg(unix)]
#[test]
fn apply_refuses_a_linked_settings_place() {
    let lab = Lab::new("ctx-apply-link");
    let home = lab.installed("home", "claude", &[]);
    let outside = lab.at("outside.json");
    std::fs::write(&outside, "{}\n").unwrap();
    std::fs::remove_file(rel(&home, CLAUDE_LOCAL)).unwrap();
    std::os::unix::fs::symlink(&outside, rel(&home, CLAUDE_LOCAL)).unwrap();
    refused_unchanged(&lab, &home, &["config", "apply"], 3, "  - .claude/settings.local.json 자리가 링크라 쓸 수 없습니다 — ");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "{}\n");
}

/// F-001 — 압축 한도 기록 자리가 폴더이거나 `.project_manager/.local` 이 홈 밖 폴더 링크면 계획에서 3 이고 홈 트리와 홈 밖 폴더가 그대로다.
/// 기록을 읽지 못하면(Unix 권한 000) 설정 파일을 쓴 뒤의 쓰기 단계 실패라 1 이고 첫 줄이 쓴 파일을 적는다. 권한을 되돌린 다시 실행은 0 이고,
/// 한 번 더 돌리면 바뀐 파일이 없다.
#[test]
fn record_place_failures_stop_before_writing_or_list_written_files() {
    let lab = Lab::new("ctx-record-place");
    let home = lab.installed("home", "all", &[]);
    let args = ["config", "apply", "--set", "ctx.compact_at_pct=85"];
    let record = read(&home, RECORD);
    std::fs::remove_file(rel(&home, RECORD)).unwrap();
    std::fs::create_dir_all(rel(&home, RECORD)).unwrap();
    let err = refused_unchanged(&lab, &home, &args, 3, "  - .project_manager/.local/ctx-budget.json 자리가 폴더라 쓸 수 없습니다 — ");
    assert!(err.starts_with("[중단] 설정을 반영하지 않았습니다 (local.conf·파생 파일 그대로)"), "{err}");
    std::fs::remove_dir(rel(&home, RECORD)).unwrap();
    write(&home, RECORD, &record);
    #[cfg(unix)]
    {
        let local = rel(&home, ".project_manager/.local");
        let outside = lab.at("outside-local");
        std::fs::rename(&local, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &local).unwrap();
        let outside_before = snapshot(&outside);
        refused_unchanged(&lab, &home, &args, 3, "  - .project_manager/.local/ctx-budget.json: ");
        assert_eq!(snapshot(&outside), outside_before, "홈 밖 폴더를 바꿨다");
        std::fs::remove_file(&local).unwrap();
        std::fs::rename(&outside, &local).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = rel(&home, RECORD);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let run = lab.pm(&home, &args);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
        let first = run.err.lines().next().unwrap_or_default();
        assert!(first.contains("를 바꾼 뒤 멈췄습니다") && first.contains(CODEX_CONFIG) && first.contains(CONF), "{}", run.err);
        assert!(run.err.contains("  - 압축 한도 기록(.project_manager/.local/ctx-budget.json)을 읽지 못했습니다 ("), "{}", run.err);
        assert!(!run.err.contains("[엔진 오류]") && !run.err.contains("panicked"), "{}", run.err);
        assert_eq!(read(&home, RECORD), record, "읽지 못한 기록을 바꿨다");
        let again = lab.pm(&home, &["config", "apply"]);
        assert_eq!(again.code, 0, "{}\n{}", again.out, again.err);
        assert_ne!(read(&home, RECORD), record, "다시 실행이 기록을 맞추지 않았다");
    }
    let before = tree(&home);
    let again = lab.pm(&home, &["config", "apply"]);
    assert_eq!(again.code, 0, "{}\n{}", again.out, again.err);
    assert!(again.out.contains(NOTHING_CHANGED), "{}", again.out);
    assert_eq!(tree(&home), before, "정상 다시 실행이 파일을 바꿨다");
}

/// 같은 종류(F-001 전수) — 반영 쓰기가 쓰는 원자 교체 임시 자리(`<자리>.tmp`: 설정 파일·설치 기록·압축 한도 기록)와 설치 기록·그 잠금
/// 자리가 폴더면 계획에서 3 이고 홈 트리가 그대로다. 갱신(dry-run 포함)·add-harness·수용은 같은 계획 거부를 1 로 낸다.
#[test]
fn write_temp_and_middle_places_are_refused_in_the_plan() {
    let lab = Lab::new("ctx-temp-place");
    let home = lab.installed("home", "codex", &[]);
    let args = ["config", "apply", "--set", "ctx.compact_at_pct=85"];
    for temp in [".codex/config.toml.tmp", RECEIPT_TEMP, ".project_manager/.local/ctx-budget.json.tmp"] {
        std::fs::create_dir_all(rel(&home, temp)).unwrap();
        let place = temp.trim_end_matches(".tmp");
        refused_unchanged(&lab, &home, &args, 3, &format!("  - {place}: "));
        std::fs::remove_dir(rel(&home, temp)).unwrap();
    }
    for place in [RECEIPT, RECEIPT_LOCK] {
        let kept = std::fs::read(rel(&home, place)).ok();
        let _ = std::fs::remove_file(rel(&home, place));
        std::fs::create_dir_all(rel(&home, place)).unwrap();
        refused_unchanged(&lab, &home, &args, 3, &format!("  - {place} 자리가 폴더라 쓸 수 없습니다 — "));
        std::fs::remove_dir(rel(&home, place)).unwrap();
        if let Some(bytes) = kept {
            std::fs::write(rel(&home, place), bytes).unwrap();
        }
    }
    std::fs::create_dir_all(rel(&home, ".project_manager/.local/ctx-budget.json.tmp")).unwrap();
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}ctx.compact_at_pct=85\n"));
    refused_unchanged(&lab, &home, &["update", "--finish", "--dry-run"], 1, "  - .project_manager/.local/ctx-budget.json: ");
    refused_unchanged(&lab, &home, &["update", "--finish"], 1, "  - .project_manager/.local/ctx-budget.json: ");
    refused_unchanged(&lab, &home, &["config", "add-harness", "claude"], 1, "  - .project_manager/.local/ctx-budget.json: ");
    let codex = read(&home, CODEX_CONFIG);
    write(&home, CODEX_CONFIG, &format!("{codex}# 사용자 줄\n"));
    refused_unchanged(&lab, &home, &["config", "sync-adapter-config", "--accept", CODEX_CONFIG], 1, "  - .project_manager/.local/ctx-budget.json: ");
    write(&home, CODEX_CONFIG, &codex);
    std::fs::remove_dir(rel(&home, ".project_manager/.local/ctx-budget.json.tmp")).unwrap();
    let run = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
}

/// 같은 종류(F-001 전수) — 반영 쓰기 단계에서 설치 기록을 읽지 못하면(Unix 권한 000) 엔진 오류가 아니라 쓰기 단계 실패라 1 이고 첫 줄이
/// 앞 단계가 쓴 local.conf 를 적는다. 설정 파일은 쓰지 않았다. 권한을 되돌린 다시 실행은 0 이다.
#[cfg(unix)]
#[test]
fn receipt_read_failure_in_the_write_stage_lists_written_files() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("ctx-receipt-read");
    let home = lab.installed("home", "codex", &[]);
    let codex = read(&home, CODEX_CONFIG);
    let path = rel(&home, RECEIPT);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let run = lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let first = run.err.lines().next().unwrap_or_default();
    assert_eq!(first, "[중단] .project_manager/local.conf 를 바꾼 뒤 멈췄습니다 — 아래를 고친 뒤 다시 실행하십시오.", "{}", run.err);
    assert!(run.err.contains("  - 설치 기록을 읽을 수 없습니다 ("), "{}", run.err);
    assert!(!run.err.contains("[엔진 오류]"), "{}", run.err);
    assert_eq!(read(&home, CODEX_CONFIG), codex, "설치 기록을 읽기 전에 설정 파일을 썼다");
    let again = lab.pm(&home, &["config", "apply"]);
    assert_eq!(again.code, 0, "{}\n{}", again.out, again.err);
    assert!(read(&home, CODEX_CONFIG).contains("model_auto_compact_token_limit = 170000\n"));
}

/// 역방향(F-001) — 계획의 자리 검사는 정상 홈을 막지 않는다: 기록 파일이 없는 홈, `.project_manager/.local` 폴더가 없는 홈에서 apply 는 0
/// 이고 기록을 쓴다. 기록이 있는 홈과 새 홈(`import --new`)은 `import_all_writes_pc_files_then_apply_keeps_the_record` 가 본다.
#[test]
fn record_place_check_keeps_normal_homes_working() {
    let lab = Lab::new("ctx-record-normal");
    let home = lab.installed("home", "codex", &[]);
    std::fs::remove_file(rel(&home, RECORD)).unwrap();
    let run = lab.pm(&home, &["config", "apply"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(record_harnesses(&home), ["codex"]);
    let local = rel(&home, ".project_manager/.local");
    std::fs::remove_dir_all(&local).unwrap();
    let run = lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(record_harnesses(&home), ["codex"]);
}

/// PATH 에 그 하네스가 없으면 값 검사만 하고 조회·쓰기에서 빼며 알림 한 줄(0). 값 검사 위반은 모아 한 번에(3).
#[test]
fn apply_skips_a_harness_off_path_and_collects_violations() {
    let lab = Lab::new("ctx-apply-path");
    let home = lab.installed("home", "all", &[]);
    let record = read(&home, RECORD);
    let run = lab.pm_with(&home, &home, &["config", "apply"], &lab.path_with(&["claude"]), &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.err,
        "사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): opencode, codex. 실행 파일을 설치한 뒤 `pm config apply` 를 다시 실행하십시오.\n"
    );
    assert_eq!(record_harnesses(&home), ["claude"], "기록은 반영한 하네스만");
    assert_ne!(read(&home, RECORD), record);
    let err = refused_unchanged(&lab, &home, &["config", "apply", "--set", "ctx.checkpoint_at_pct=95", "--set", "harness.codex.ctx_window_tokens=x"], 3, "ctx.checkpoint_at_pct=95");
    assert!(err.contains("harness.codex.ctx_window_tokens=x"), "위반을 모두 모은다: {err}");
}

// ── 수용 ────────────────────────────────────────────────────────────────────

/// A18 — 추적 설정 파일 수용은 출하본으로 돌린 뒤 관리 키를 다시 쓰고 기록 해시를 그 내용으로 바꾼다(다음 `--check` 가 일치). 조회가
/// 거부되면 수용 앞에서 `[중단]` 과 1, 홈 그대로. 추적 설정 파일이 아닌 파일은 조회하지 않는다.
#[test]
fn accept_rewrites_the_managed_key_after_the_template() {
    let lab = Lab::new("ctx-accept");
    let home = lab.installed("home", "codex", &[]);
    assert_eq!(lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]).code, 0);
    lab.commit(&home);
    let config = read(&home, CODEX_CONFIG);
    assert!(config.contains("model_auto_compact_token_limit = 170000\n"), "{config}");
    write(&home, CODEX_CONFIG, &format!("{config}# 사용자 줄\n"));
    lab.ctx_mode("claude", "refuse");
    lab.ctx_mode("codex", "exit");
    refused_unchanged(&lab, &home, &["config", "sync-adapter-config", "--accept", CODEX_CONFIG], 1, "[중단] 사용 한도·압축 비율을 하네스 설정 파일에 반영하지 않았습니다");
    lab.ctx_mode("codex", "");
    let run = lab.pm(&home, &["config", "sync-adapter-config", "--accept", CODEX_CONFIG]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    let accepted = lines.iter().position(|line| line.starts_with("✓ 어댑터 config 수용: .codex/config.toml")).expect("수용 줄");
    let applied = lines.iter().position(|line| *line == "  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000").expect("반영 줄");
    assert!(accepted < applied, "{}", run.out);
    assert_eq!(read(&home, CODEX_CONFIG), config);
    let check = lab.pm(&home, &["config", "sync-adapter-config", "--check"]);
    assert_eq!(check.code, 0, "반영 뒤 기록 해시가 맞지 않는다: {}\n{}", check.out, check.err);
}

/// 일괄 수용(`--accept-all`)은 항목마다 계획한다 — 조회가 거부된 추적 설정 파일은 실패로 세고(rc 1) 손대지 않으며 다른 항목은 수용한다.
/// 조회가 되면 수용 줄 뒤에 반영 줄을 내고 기록 해시는 반영한 내용을 증언한다. 대상은 기록과 같고 출하본과 다른 파일(무편집)이라 기록
/// 해시를 지금 내용으로 맞춰 만든다.
#[test]
fn accept_all_plans_each_item_and_keeps_a_refused_one() {
    let lab = Lab::new("ctx-accept-all");
    let home = lab.installed("home", "codex", &[]);
    assert_eq!(lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]).code, 0);
    let receipt = ".project_manager/install.json";
    let mut record = read(&home, receipt);
    let mut edited = Vec::new();
    for (relpath, extra) in [(CODEX_CONFIG, "# 사용자 줄\n"), (".codex/hooks.json", "\n")] {
        let before = read(&home, relpath);
        let after = format!("{before}{extra}");
        let (old, new) = (format!("\"sha256\": \"{}\"", content_sha256(before.as_bytes())), format!("\"sha256\": \"{}\"", content_sha256(after.as_bytes())));
        assert_eq!(record.matches(&old).count(), 1, "{relpath}: {record}");
        record = record.replace(&old, &new);
        write(&home, relpath, &after);
        edited.push(after);
    }
    write(&home, receipt, &record);
    lab.commit(&home);
    lab.ctx_mode("codex", "exit");
    let refused = lab.pm(&home, &["config", "sync-adapter-config", "--accept-all"]);
    assert_eq!(refused.code, 1, "{}\n{}", refused.out, refused.err);
    assert!(refused.err.contains("[중단] 사용 한도·압축 비율을 하네스 설정 파일에 반영하지 않았습니다"), "{}", refused.err);
    assert_eq!(read(&home, CODEX_CONFIG), edited[0], "거부된 항목을 썼다");
    assert_ne!(read(&home, ".codex/hooks.json"), edited[1], "다른 항목을 수용하지 않았다");
    assert!(refused.out.lines().any(|line| line.starts_with("✓ 어댑터 config 수용: .codex/hooks.json")), "{}", refused.out);
    assert!(applied_lines(&refused.out).is_empty(), "{}", refused.out);
    lab.ctx_mode("codex", "");
    let run = lab.pm(&home, &["config", "sync-adapter-config", "--accept-all"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    let accepted = lines.iter().position(|line| line.starts_with("✓ 어댑터 config 수용: .codex/config.toml")).expect("수용 줄");
    let applied = lines.iter().position(|line| *line == "  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000").expect("반영 줄");
    assert!(accepted < applied, "{}", run.out);
    assert!(read(&home, CODEX_CONFIG).contains("model_auto_compact_token_limit = 170000\n"));
    let check = lab.pm(&home, &["config", "sync-adapter-config", "--check"]);
    assert_eq!(check.code, 0, "반영 뒤 기록 해시가 맞지 않는다: {}\n{}", check.out, check.err);
}

/// Python `test_adapter_hook_set_generation.py::test_accept_all_counts_a_settings_file_the_reflection_brought_back_to_upstream` — 세트 수용에서
/// 앞 파일(claude 추적 설정)을 받은 뒤의 반영이 뒤 파일(codex 설정)의 관리 키를 출하 값으로 되돌려 그 파일이 상류와 같아져도 두 파일 모두
/// 수용으로 센다(`raced` 로 세지 않는다).
#[test]
fn accept_all_counts_a_settings_file_the_reflection_brought_back_to_upstream() {
    let lab = Lab::new("ctx-accept-back");
    let home = lab.installed("home", "claude,codex", &[]);
    assert_eq!(lab.pm(&home, &["config", "apply", "--set", "ctx.compact_at_pct=85"]).code, 0);
    assert!(read(&home, CODEX_CONFIG).contains("model_auto_compact_token_limit = 170000\n"));
    // claude 추적 설정을 옛 상류 판으로 두고 기록 해시를 지금 내용에 맞춘다(무편집).
    let settings = ".claude/settings.json";
    let before = read(&home, settings);
    let after = before.replacen('{', "{\n  \"oldUpstream\": true,", 1);
    let mut record = read(&home, RECEIPT);
    let (old, new) = (format!("\"sha256\": \"{}\"", content_sha256(before.as_bytes())), format!("\"sha256\": \"{}\"", content_sha256(after.as_bytes())));
    assert_eq!(record.matches(&old).count(), 1, "{record}");
    record = record.replace(&old, &new);
    write(&home, settings, &after);
    write(&home, RECEIPT, &record);
    // 압축 비율을 출하 값으로 되돌린다(반영이 codex 관리 키를 출하 값으로 다시 쓴다).
    let conf: String = read(&home, CONF).lines().filter(|line| !line.starts_with("ctx.compact_at_pct=")).map(|line| format!("{line}\n")).collect();
    write(&home, CONF, &format!("{conf}ctx.compact_at_pct=90\n"));
    lab.commit(&home);
    let run = lab.pm(&home, &["config", "sync-adapter-config", "--accept-all"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("# 세트 수용 결과: 2/2 수용\n"), "{}", run.out);
    assert!(!run.err.contains("raced"), "{}", run.err);
    assert!(read(&home, CODEX_CONFIG).contains("model_auto_compact_token_limit = 180000\n"), "{}", read(&home, CODEX_CONFIG));
    assert!(!read(&home, settings).contains("oldUpstream"));
    let check = lab.pm(&home, &["config", "sync-adapter-config", "--check"]);
    assert_eq!(check.code, 0, "수용·반영 뒤 상류와 다르다: {}\n{}", check.out, check.err);
}

/// Python `test_engine_ignore_files.py::test_tracked_pc_settings_file_stays_tracked` — 사용자가 커밋해 둔 PC 전용 설정 파일
/// (`.claude/settings.local.json`)은 엔진이 추적에서 빼지 않는다. 적용이 그 파일에 이 PC 값을 쓰고, 추적 파일이므로 커밋한다.
#[test]
fn tracked_pc_settings_file_stays_tracked() {
    let lab = Lab::new("ctx-tracked-local");
    let home = lab.installed("home", "claude", &[]);
    write(&home, ".gitignore", "node_modules/\n");
    crate::common::git(&lab.tmp, &home, &["add", "-f", CLAUDE_LOCAL]);
    lab.commit(&home);
    assert_eq!(lab.status(&home), "");
    let applied = lab.pm(&home, &["config", "apply", "--set", "harness.claude.ctx_window_tokens=150000"]);
    assert_eq!(applied.code, 0, "{}\n{}", applied.out, applied.err);
    assert!(applied_lines(&applied.out).iter().any(|line| line.starts_with("✓ 반영: .claude/settings.local.json autoCompactWindow 213000 → ")), "{}", applied.out);
    assert_eq!(crate::common::git(&lab.tmp, &home, &["ls-files", CLAUDE_LOCAL]), format!("{CLAUDE_LOCAL}\n"));
    assert_eq!(lab.status(&home), "");
    assert_eq!(applied.err, "✓ 바뀐 파일을 기록했다 (홈이 등록된 저장소 home 이라 커밋까지)\n");
    assert!(crate::common::git(&lab.tmp, &home, &["show", "--name-only", "--format=%s", "HEAD"]).starts_with(&format!("config apply\n\n{CLAUDE_LOCAL}\n")));
}

// ── 갱신 ────────────────────────────────────────────────────────────────────

/// A20 — 갱신 dry-run 은 `[dry-run] 하네스 설정 반영 예정:` 줄만 내고 아무것도 쓰지 않으며, 쓰는 갱신은 반영 줄을 내고 기록 해시를 바뀐
/// 내용으로 남긴다(뒤의 출하 파일 기록 쓰기가 되돌리지 않는다: 다음 `--check` 일치, 두 번째 갱신은 할 일 없음). 조회 거부는 `[중단]` 과 1.
#[test]
fn update_previews_then_writes_and_keeps_the_record_hash() {
    let lab = Lab::new("ctx-update");
    let home = lab.installed("home", "codex", &[]);
    lab.commit(&home);
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}ctx.compact_at_pct=85\n"));
    let before = tree(&home);
    let dry = lab.pm(&home, &["update", "--finish", "--dry-run"]);
    assert_eq!(dry.code, 0, "{}", dry.err);
    assert_eq!(applied_lines(&dry.out), ["[dry-run] 하네스 설정 반영 예정: .codex/config.toml model_auto_compact_token_limit 180000 → 170000"]);
    assert_eq!(tree(&home), before, "dry-run 이 썼다");
    lab.ctx_mode("codex", "exit");
    refused_unchanged(&lab, &home, &["update", "--finish"], 1, "[중단] 사용 한도·압축 비율을 하네스 설정 파일에 반영하지 않았습니다");
    lab.ctx_mode("codex", "");
    let run = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(applied_lines(&run.out), ["  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000"]);
    let check = lab.pm(&home, &["config", "sync-adapter-config", "--check"]);
    assert_eq!(check.code, 0, "갱신 뒤 기록 해시가 반영 전 값으로 되돌아갔다: {}\n{}", check.out, check.err);
    let again = lab.pm(&home, &["update", "--finish"]);
    assert_eq!((again.code, applied_lines(&again.out)), (0, Vec::<&str>::new()), "{}", again.err);
}

// ── Ctrl+C ──────────────────────────────────────────────────────────────────

/// 조회 중 Ctrl+C — 가짜 claude 가 답하지 않는 동안 SIGINT 를 보내면 130 이고 홈 트리는 그대로다(설치의 `--new` 대상은 빈 폴더만), 남은 가짜
/// 하네스가 없다(표지 파일이 사라지지 않아도 자식은 끝났다: `pm` 이 돌아왔다). 명령 넷(import·add-harness·apply·갱신 완료 `update --finish`,
/// R6-07 뒤 반영 계획은 완료 단계에서 돈다).
#[cfg(unix)]
#[test]
fn interrupt_during_the_query_exits_130_without_writing() {
    let lab = Lab::new("ctx-sigint");
    let home = lab.installed("home", "claude", &[]);
    lab.commit(&home);
    lab.ctx_mode("claude", "hang");
    let marker = lab.fake_bin.join("claude.hung");
    let target = lab.at("new");
    let cases: [(&Path, Vec<String>); 4] = [
        (lab.root(), vec!["import".into(), "--new".into(), shown(&target), "--harness".into(), "claude".into()]),
        (&home, vec!["config".into(), "add-harness".into(), "claude".into()]),
        (&home, vec!["config".into(), "apply".into()]),
        (&home, vec!["update".into(), "--finish".into()]),
    ];
    for (watched, args) in cases {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let _ = std::fs::remove_file(&marker);
        let before = tree(watched);
        let mut cmd = lab.pm_command(lab.root(), if args[0] == "import" { lab.root() } else { &home }, &args, &lab.fake_path(), &[]);
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let child = cmd.spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !marker.exists() {
            assert!(std::time::Instant::now() < deadline, "{args:?}: 조회가 뜨지 않았다");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let killed = std::process::Command::new("/bin/kill").args(["-INT", &child.id().to_string()]).status().unwrap();
        assert!(killed.success());
        let output = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(130), "{args:?}: {err}");
        if args[0] == "import" {
            assert_eq!(snapshot(&target), Vec::<(String, Vec<u8>)>::new(), "{args:?}");
        } else {
            assert_eq!(tree(watched), before, "{args:?}: Ctrl+C 뒤 홈이 바뀌었다");
        }
    }
}

/// 가짜 claude 와 codex 는 답한 뒤에도 표준 입력이 닫힐 때까지 산다. 먼저 끝나면 엔진의 다음 요청이 닫힌 관에 닿아 조회가 가끔 실패한다.
#[test]
fn fake_harnesses_live_until_their_input_closes() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let lab = Lab::new("ctx-fakes");
    for (name, args, answers) in [("claude", ["--autocompact", "auto"], 2), ("codex", ["app-server", "--stdio"], 3)] {
        let program = lab.root().join("fake-bin").join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_string() });
        let mut child = Command::new(program).args(args).env("PATH", lab.fake_path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        for _ in 0..answers {
            lines.next().unwrap().unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(child.try_wait().unwrap(), None, "{name}: 입력이 열려 있는데 끝났다");
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}

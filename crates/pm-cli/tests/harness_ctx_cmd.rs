//! 하네스 설정 반영과 압축 한도 기록의 명령 시험(R7-05 설계 9.3절). 단계 A 는 현황(`pm config status --json` 의 `conf.ctx_budget`) 사례만
//! 둔다 — 설정 파일 값이 JSON 으로 낼 수 없는 값(TOML 날짜·inf)이면 그 글로 싣고 명령은 0 으로 끝난다(D8·D9). apply·import·add-harness·
//! 수용·갱신 사례는 단계 B 가 이 파일에 더한다. 실행 파일은 `SlotHome`(사용자 홈·하네스 설정 폴더·PATH 격리) 으로 띄운다.

mod common;
mod slot_home;

use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use slot_home::{Layout, SlotHome};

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

/// codex 설정 파일과 기록을 둔 git 홈.
fn codex_home(tag: &str) -> SlotHome {
    let home = SlotHome::new(tag, Layout::N);
    std::fs::write(home.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
    std::fs::write(home.home.join(".project_manager").join("local.conf"), "harness.codex.ctx_window_tokens=200000\n").unwrap();
    std::fs::write(home.home.join(".project_manager").join(".local").join("ctx-budget.json"), CTX_RECORD).unwrap();
    std::fs::create_dir_all(home.home.join(".codex")).unwrap();
    home.git(&home.home, &["init", "-q", "-b", "main"]);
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

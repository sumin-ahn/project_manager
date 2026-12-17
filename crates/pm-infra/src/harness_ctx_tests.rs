//! `harness_ctx` 단위 시험 — 가짜 조회(`harness_ctx_query::fake::FakeQueries`)로 계획·쓰기·기록·현황을 본다(Python `test_harness_ctx_limits.py`
//! 의 해당 함수, R7-05 설계 9.2절). 홈은 시험 폴더 안의 임시 폴더이고 환경은 손으로 만든 표다(PATH 는 가짜 실행 파일 폴더, HOME·
//! XDG_CONFIG_HOME·CODEX_HOME 은 시험 폴더 안) — 사용자의 실제 설정 폴더를 읽지 않는다.

use super::*;
use crate::harness_ctx_query::fake::FakeQueries;
use crate::harness_ctx_query::QueryError;
use crate::out::{Encoding, Out, Sink};
use crate::tempdir::TempDir;
use pm_core::home::Home;
use std::cell::RefCell;
use std::rc::Rc;

const CLAUDE_TEMPLATE: &str = "templates/claude_code/.claude/settings.json";
const CODEX_TEMPLATE: &str = "templates/codex/.codex/config.toml";
const OPENCODE_TEMPLATE: &str = "templates/opencode/.opencode/opencode.jsonc";
const SHIPPED_MODEL: &str = "ollama/glm-5.3:cloud";
const CODEX_CACHE: &str = r#"{"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000, "effective_context_window_percent": 95}]}"#;

#[derive(Clone, Default)]
struct Capture(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

/// 시험 홈 — 출하 템플릿을 깐 하네스 설정, 빈 local.conf, 가짜 실행 파일 폴더, 시험 폴더 안의 사용자 홈·설정 폴더.
struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    bin: PathBuf,
    env: Env,
    stdout: Capture,
    stderr: Capture,
    out: Out,
}

fn template(key: &str) -> String {
    String::from_utf8(crate::shipped::file(key).unwrap().bytes.to_vec()).unwrap()
}

fn tracked_template(harness: CtxHarness) -> String {
    template(match harness {
        CtxHarness::Claude => CLAUDE_TEMPLATE,
        CtxHarness::Codex => CODEX_TEMPLATE,
        CtxHarness::Opencode => OPENCODE_TEMPLATE,
    })
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn put_executable(bin: &Path, name: &str) {
    if cfg!(windows) {
        write(&bin.join(format!("{name}.cmd")), "@exit /b 0\r\n");
    } else {
        crate::fake_exec::write_executable(&bin.join(name), "#!/bin/sh\nexit 0\n");
    }
}

fn fixture(harnesses: &[CtxHarness], conf: &str) -> Fixture {
    let tmp = TempDir::new();
    let root = tmp.path().join("project");
    write(&root.join(".project_manager/local.conf"), conf);
    std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
    for harness in harnesses {
        write(&place(&root, rule(*harness).tracked), &tracked_template(*harness));
    }
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for harness in harnesses {
        put_executable(&bin, harness.as_str());
    }
    let user = tmp.path().join("user");
    let codex_home = tmp.path().join("codex-home");
    write(&codex_home.join("models_cache.json"), CODEX_CACHE);
    let mut pairs: Vec<(&str, std::ffi::OsString)> = vec![
        ("PATH", bin.clone().into_os_string()),
        ("HOME", user.clone().into_os_string()),
        ("USERPROFILE", user.clone().into_os_string()),
        ("XDG_CONFIG_HOME", tmp.path().join("xdg").into_os_string()),
        ("CODEX_HOME", codex_home.into_os_string()),
    ];
    if cfg!(windows) {
        pairs.push(("PATHEXT", ".CMD".into()));
    }
    let (stdout, stderr) = (Capture::default(), Capture::default());
    let sink = |capture: &Capture| Sink { writer: Box::new(capture.clone()), terminal: false, encoding: Encoding::Utf8 };
    let out = Out::new(sink(&stdout), sink(&stderr));
    Fixture { _tmp: tmp, root, bin, env: Env::from_pairs(pairs), stdout, stderr, out }
}

fn shipped_listing() -> FakeQueries {
    FakeQueries { listing: Ok(vec![(SHIPPED_MODEL.into(), loads(r#"{"context": 200000, "output": 32768}"#).unwrap())]), ..FakeQueries::default() }
}

impl Fixture {
    fn home(&self) -> Home {
        crate::paths::home_at(&self.root, None, None).unwrap()
    }

    fn values(&self) -> Vec<(String, String)> {
        crate::conf_store::load(&self.root.join(".project_manager/local.conf")).unwrap().values
    }

    fn plan(&self, queries: &FakeQueries) -> Result<HarnessCtxPlan, CtxFailure> {
        self.plan_with(queries, &[])
    }

    fn plan_with(&self, queries: &FakeQueries, laid_down: &[(String, Vec<u8>)]) -> Result<HarnessCtxPlan, CtxFailure> {
        let context = PlanContext { env: &self.env, cwd: &self.root, queries };
        plan(&self.root, &self.values(), laid_down, &context)
    }

    /// 계획 → 쓰기(잠금 안) — 바뀐 줄.
    fn apply(&self, queries: &FakeQueries) -> Vec<String> {
        let planned = self.plan(queries).unwrap();
        let root = DestRoot::pin(&self.root).unwrap();
        apply(&self.home(), &root, &self.out, &planned, &crate::clock::SystemClock).unwrap().1
    }

    fn read(&self, relpath: &str) -> String {
        std::fs::read_to_string(place(&self.root, relpath)).unwrap()
    }

    fn tree(&self) -> Vec<(String, Vec<u8>)> {
        let mut files = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(folder) = stack.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push((path.strip_prefix(&self.root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&path).unwrap()));
                }
            }
        }
        files.sort();
        files
    }

    fn status(&self) -> JValue {
        ctx_budget_status(&self.root, &self.values(), &self.env, &self.root).unwrap()
    }
}

fn violations(failure: CtxFailure) -> Vec<String> {
    match failure {
        CtxFailure::Refused(error) | CtxFailure::WriteStage(error) => error.violations,
        other => panic!("거부가 아니다: {other:?}"),
    }
}

fn status_of<'v>(status: &'v JValue, harness: &str) -> &'v JValue {
    status.get(harness).unwrap()
}

/// `test_apply_moves_pc_usage_limits_out_of_tracked_settings`(옮김) — PC 값은 PC 전용 파일에 쓰고 추적 파일에서 지운다. 지움 줄이 먼저,
/// 추적 파일들 다음 PC 전용 파일들 차례다. 다시 돌리면 바뀐 줄이 없다.
#[test]
fn apply_moves_pc_usage_limits_out_of_tracked_settings() {
    let f = fixture(&CtxHarness::ALL, "ctx.compact_at_pct=85\n");
    let claude = tracked_template(CtxHarness::Claude).replacen("{\n", "{\n  \"autoCompactWindow\": 180000,\n", 1);
    write(&place(&f.root, ".claude/settings.json"), &claude);
    let opencode = tracked_template(CtxHarness::Opencode)
        .replacen("\"output\": 32768\n", "\"output\": 32768,\n            \"input\": 200000\n", 1)
        .replacen("\"provider\": {", "\"compaction\": {\"reserved\": 20000},\n  \"provider\": {", 1);
    write(&place(&f.root, ".opencode/opencode.jsonc"), &opencode);
    write(&place(&f.root, ".claude/settings.local.json"), "{\n  \"autoCompactWindow\": 150000\n}\n");
    let lines = f.apply(&shipped_listing());
    assert_eq!(
        lines,
        [
            ".claude/settings.json autoCompactWindow 180000 → (지움)",
            ".codex/config.toml model_auto_compact_token_limit 180000 → 170000",
            ".opencode/opencode.jsonc provider.ollama.models.\"glm-5.3:cloud\".limit.input 200000 → (지움)",
            ".opencode/opencode.jsonc compaction.reserved 20000 → (지움)",
            ".claude/settings.local.json autoCompactWindow 150000 → 203000",
            ".opencode/opencode.json provider.ollama.models.\"glm-5.3:cloud\".limit.input (없음) → 167232",
            ".opencode/opencode.json compaction.reserved (없음) → 25085",
        ]
    );
    assert_eq!(f.read(".claude/settings.json"), tracked_template(CtxHarness::Claude), "지운 줄 밖은 출하본 그대로");
    assert_eq!(f.read(".claude/settings.local.json"), "{\n  \"autoCompactWindow\": 203000\n}\n");
    assert!(f.apply(&shipped_listing()).is_empty());
}

/// `test_apply_claude_settings_keeps_other_bytes`(옮김) — PC 전용 파일의 사용자 키·4칸 들여쓰기는 그대로이고 관리 키 한 줄만 넣는다.
#[test]
fn apply_claude_settings_keeps_other_bytes() {
    let f = fixture(&[CtxHarness::Claude], "");
    let four_space = "{\n    \"permissions\": {\n        \"allow\": [\n            \"Bash(make *)\"\n        ]\n    }\n}\n";
    write(&place(&f.root, ".claude/settings.local.json"), four_space);
    let lines = f.apply(&FakeQueries::default());
    assert_eq!(lines, [".claude/settings.local.json autoCompactWindow (없음) → 213000"], "출하본은 idleCompaction false 를 이미 갖는다");
    let after = f.read(".claude/settings.local.json");
    assert_eq!(after.replacen(",\n    \"autoCompactWindow\": 213000", "", 1), four_space);
    assert!(f.apply(&FakeQueries::default()).is_empty(), "두 번째 반영이 또 바꿨다");
}

/// `test_apply_codex_config_top_level_keys`(옮김) — 최상위 키 값 자리만 바꾸고 주석·표는 그대로.
#[test]
fn apply_codex_config_top_level_keys() {
    let f = fixture(&[CtxHarness::Codex], "");
    let previous = tracked_template(CtxHarness::Codex).replacen("model_auto_compact_token_limit = 180000\n", "model_auto_compact_token_limit = 900000\n", 1)
        + "\n[tui]\n# 알림 표시\nnotifications = true\n";
    write(&place(&f.root, ".codex/config.toml"), &previous);
    assert_eq!(f.apply(&FakeQueries::default()), [".codex/config.toml model_auto_compact_token_limit 900000 → 180000"]);
    assert_eq!(f.read(".codex/config.toml"), previous.replacen("= 900000\n", "= 180000\n", 1));
    assert!(f.apply(&FakeQueries::default()).is_empty());
}

/// `test_apply_opencode_writes_input_for_every_config_model`(옮김) — 추적·PC 전용·전역 설정의 모델 모두에 `limit.input` = E, 하네스 C 는 최솟값.
#[test]
fn apply_opencode_writes_input_for_every_config_model() {
    let f = fixture(&[CtxHarness::Opencode], "");
    write(&f._tmp.path().join("xdg/opencode/opencode.json"), "{\"provider\": {\"global\": {\"models\": {\"g1\": {}}}}}");
    let queries = FakeQueries {
        listing: Ok(vec![
            (SHIPPED_MODEL.into(), loads(r#"{"context": 200000, "output": 32768}"#).unwrap()),
            ("global/g1".into(), loads(r#"{"context": 128000, "output": 16000, "input": 100000}"#).unwrap()),
        ]),
        ..FakeQueries::default()
    };
    let lines = f.apply(&queries);
    assert_eq!(
        lines,
        [
            ".opencode/opencode.json provider.ollama.models.\"glm-5.3:cloud\".limit.input (없음) → 100000",
            ".opencode/opencode.json provider.global.models.g1.limit.input (없음) → 100000",
            ".opencode/opencode.json compaction.reserved (없음) → 10000",
        ]
    );
    // 조회 설정에는 PC 전용 파일 위에 추적 파일을 합친 문서에서 `limit.input` 을 뺀 것이 실린다.
    assert!(!queries.contents.borrow()[0].contains("\"input\""), "{}", queries.contents.borrow()[0]);
}

/// `test_shipped_defaults_and_resolved_native_fixed_point`(옮김) — 출하본 그대로의 홈은 기본값으로 반영하면 Codex 줄이 없고(출하값과 같다),
/// 두 번째 반영은 바뀐 줄·파일이 없고 기록의 `applied_at` 이 그대로다.
#[test]
fn shipped_defaults_and_resolved_native_fixed_point() {
    let f = fixture(&CtxHarness::ALL, "");
    let lines = f.apply(&shipped_listing());
    assert!(lines.iter().all(|line| !line.starts_with(".codex/")), "{lines:?}");
    let record = f.read(CTX_BUDGET_RELPATH);
    let before = f.tree();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(f.apply(&shipped_listing()).is_empty());
    assert_eq!(f.tree(), before);
    assert_eq!(f.read(CTX_BUDGET_RELPATH), record);
}

/// `test_opencode_global_read_errors_stop_apply`(옮김) — 전역 설정을 풀지 못하면 계획 거부. 전역 폴더 자리가 파일이면 없는 것이다(D12).
#[test]
fn opencode_global_read_errors_stop_apply() {
    let f = fixture(&[CtxHarness::Opencode], "");
    let global = f._tmp.path().join("xdg/opencode/opencode.jsonc");
    write(&global, "{ broken");
    let found = violations(f.plan(&shipped_listing()).unwrap_err());
    assert_eq!(found, [format!("{} 를 풀지 못했습니다 (Expecting property name enclosed in double quotes: line 1 column 3 (char 2)).", crate::paths::display(&global))]);
    std::fs::remove_dir_all(f._tmp.path().join("xdg/opencode")).unwrap();
    write(&f._tmp.path().join("xdg/opencode"), "a file");
    assert!(f.plan(&shipped_listing()).is_ok());
}

/// `test_object_slots_are_checked_only_in_opencode_documents`(옮김) — opencode 문서의 객체 자리가 객체가 아니면 거부, Claude 문서는 보지 않는다.
#[test]
fn object_slots_are_checked_only_in_opencode_documents() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Opencode], "");
    write(&place(&f.root, ".claude/settings.json"), "{\"provider\": 3, \"compaction\": []}\n");
    write(&place(&f.root, ".opencode/opencode.json"), "{\"provider\": {\"p\": {\"models\": {\"m\": {\"limit\": 1}}}}}\n");
    let found = violations(f.plan(&shipped_listing()).unwrap_err());
    assert_eq!(found, [".opencode/opencode.json 의 `provider.p.models.m.limit` 가 객체가 아닙니다."]);
}

/// `test_t0943_record_three_tools_fields_and_values`(옮김) — 기록은 키 정렬·들여쓰기 2·끝 줄바꿈, 하네스 셋의 칸과 값.
#[test]
fn t0943_record_three_tools_fields_and_values() {
    let f = fixture(&CtxHarness::ALL, "ctx.compact_at_pct=85\n");
    f.apply(&shipped_listing());
    let text = f.read(CTX_BUDGET_RELPATH);
    let record = loads(&text).unwrap();
    assert_eq!(text, format!("{}\n", dumps(&pm_core::harness_ctx_rules::sorted_keys(&record), JsonLayout::Indent2)));
    let claude = record.get("harnesses").unwrap().get("claude").unwrap();
    assert_eq!(dumps(claude.get("settings").unwrap(), JsonLayout::OneLine), r#"{"autoCompactWindow": 203000, "idleCompaction": false}"#);
    let codex = record.get("harnesses").unwrap().get("codex").unwrap();
    assert_eq!((codex.get("C").unwrap().as_int(), codex.get("P").unwrap().as_int()), (Some(570_000), Some(170_000)));
    assert_eq!(record.get("schema").unwrap().as_int(), Some(5));
    assert_eq!(record.get("inputs").unwrap().get("ctx.compact_at_pct").unwrap().as_str(), Some("85"));
    assert!(record.get("applied_at").unwrap().as_str().unwrap().ends_with("+00:00"));
}

/// `test_t0943_reader_value_survives_time_cache_environment_and_path`(옮김) — 쓴 기록을 R7-04 읽기가 같은 값으로 읽고(Codex 캐시·환경이
/// 사라져도), 기록 항목 계산과 같다. `t0943_reader_session_model_mismatch_warns_and_keeps_budget` 도 함께 본다(세션 모델이 다르면 값은
/// 그대로 경고만).
#[test]
fn t0943_reader_value_survives_time_cache_environment_and_path() {
    let f = fixture(&CtxHarness::ALL, "");
    f.apply(&shipped_listing());
    std::fs::remove_file(f._tmp.path().join("codex-home/models_cache.json")).unwrap();
    let read = |model: Option<&str>| crate::ctx_budget::read_ctx_budget(&f.root, &f.values(), CtxHarness::Codex, model).unwrap().unwrap();
    let budget = read(None);
    assert_eq!((budget.e, budget.p, budget.warning.clone()), (200_000, 180_000, None));
    assert_eq!(read(Some("gpt-fixture")).warning, None);
    let other = read(Some("other"));
    assert_eq!((other.e, other.p), (200_000, 180_000));
    assert!(other.warning.unwrap().starts_with("codex 모델이 바뀌었습니다 (기록 gpt-fixture · 현재 other)"));
}

/// `t0943_reader_session_model_mismatch_warns_and_keeps_budget`(옮김) — opencode 는 `provider/id` 도 같은 모델이다.
#[test]
fn t0943_reader_session_model_mismatch_warns_and_keeps_budget() {
    let f = fixture(&[CtxHarness::Opencode], "");
    f.apply(&shipped_listing());
    let read = |model: &str| crate::ctx_budget::read_ctx_budget(&f.root, &f.values(), CtxHarness::Opencode, Some(model)).unwrap().unwrap();
    assert_eq!(read(SHIPPED_MODEL).warning, None);
    assert_eq!(read("glm-5.3:cloud").warning, None);
    assert!(read("x/y").warning.is_some());
}

/// `test_t0943_reader_errors_name_the_apply_command`(옮김, 8 갈래를 대표 셋으로) — 기록이 없거나 깨지거나 값이 달라지면 다시 반영하라는 글.
#[test]
fn t0943_reader_errors_name_the_apply_command() {
    let f = fixture(&[CtxHarness::Codex], "");
    let read = |values: &[(String, String)]| crate::ctx_budget::read_ctx_budget(&f.root, values, CtxHarness::Codex, None).unwrap().unwrap_err().0;
    assert!(read(&[]).ends_with(&format!("— {CTX_RERUN}.")));
    f.apply(&FakeQueries::default());
    assert!(read(&[("ctx.compact_at_pct".into(), "80".into())]).starts_with("local.conf 값이 적용 기록과 다릅니다"));
    write(&place(&f.root, CTX_BUDGET_RELPATH), "{");
    assert!(read(&[]).starts_with("압축 한도 기록 손상"));
}

/// `test_t0943_reader_accepts_every_basis_form`(옮김, 둘) — 하네스 셋의 출처 꼴(opencode 는 input 있음·없음)을 R7-04 읽기가 받는다.
#[test]
fn t0943_reader_accepts_every_basis_form() {
    for limit in [r#"{"context": 200000, "output": 32768}"#, r#"{"context": 200000, "output": 32768, "input": 150000}"#] {
        let f = fixture(&CtxHarness::ALL, "");
        let queries = FakeQueries { listing: Ok(vec![(SHIPPED_MODEL.into(), loads(limit).unwrap())]), ..FakeQueries::default() };
        f.apply(&queries);
        for harness in CtxHarness::ALL {
            assert!(crate::ctx_budget::read_ctx_budget(&f.root, &f.values(), harness, None).unwrap().is_ok(), "{limit} {harness:?}");
        }
    }
}

/// `test_t0943_opencode_target_minimum_and_output_cap`(옮김) — 출력은 256000 으로 자르고 하네스 C 는 행의 최솟값.
#[test]
fn t0943_opencode_target_minimum_and_output_cap() {
    let f = fixture(&[CtxHarness::Opencode], "harness.opencode.ctx_window_tokens=900000\n");
    let queries = FakeQueries { listing: Ok(vec![(SHIPPED_MODEL.into(), loads(r#"{"context": 1000000, "output": 300000}"#).unwrap())]), ..FakeQueries::default() };
    let planned = f.plan(&queries).unwrap();
    let (_, entry) = &planned.entries[0];
    assert_eq!((entry.c, entry.e), (744_000, 744_000));
    assert_eq!(entry.models[0].basis, Basis::Opencode { context: 1_000_000, output: 256_000, input: None });
}

/// `test_t0955_unlisted_model_is_excluded_and_named`(옮김) — 목록에 없는 모델은 알림에 이름을 남기고 뺀다.
#[test]
fn t0955_unlisted_model_is_excluded_and_named() {
    let f = fixture(&[CtxHarness::Opencode], "");
    write(&place(&f.root, ".opencode/opencode.json"), "{\"provider\": {\"x\": {\"models\": {\"gone\": {}}}}}\n");
    let planned = f.plan(&shipped_listing()).unwrap();
    assert_eq!(planned.notices, ["opencode 사용 한도 대상에서 뺀 모델(opencode 모델 목록에 없음): x/gone"]);
    assert_eq!(planned.entries[0].1.models.len(), 1);
}

/// `test_t0955_no_usable_opencode_model_is_not_applied`(옮김, 둘) — 쓸 수 있는 모델이 없으면 알림 뒤 그 하네스를 건너뛴다(목록에 없음,
/// provider 블록 없음).
#[test]
fn t0955_no_usable_opencode_model_is_not_applied() {
    for text in [None, Some("{\n}\n")] {
        let f = fixture(&[CtxHarness::Opencode], "");
        if let Some(text) = text {
            write(&place(&f.root, ".opencode/opencode.jsonc"), text);
        }
        let planned = f.plan(&FakeQueries::default()).unwrap();
        assert!(planned.entries.is_empty() && planned.lines.is_empty());
        assert_eq!(planned.notices.last().unwrap(), &format!("opencode 사용 한도를 반영하지 않았습니다 (쓸 수 있는 모델 없음). 공급자 연결 설정을 넣은 뒤 {CTX_RERUN}."));
    }
}

/// `test_t0955_model_list_failure_still_refuses`(옮김, 둘) — 목록 조회 실패, limit 형식 오류는 계획 거부다.
#[test]
fn t0955_model_list_failure_still_refuses() {
    let f = fixture(&[CtxHarness::Opencode], "");
    let failing = FakeQueries { listing: Err("opencode api GET /api/model --standalone 실패 rc=1: boom".into()), ..FakeQueries::default() };
    assert_eq!(violations(f.plan(&failing).unwrap_err()), ["opencode 모델 한도를 확인하지 못했습니다 (opencode api GET /api/model --standalone 실패 rc=1: boom)."]);
    let malformed = FakeQueries { listing: Ok(vec![(SHIPPED_MODEL.into(), loads(r#"{"context": "x", "output": 1}"#).unwrap())]), ..FakeQueries::default() };
    assert!(violations(f.plan(&malformed).unwrap_err())[0].contains("limit 이 양의 정수가 아닙니다"));
}

fn mismatch(status: &JValue, harness: &str) -> String {
    dumps(status_of(status, harness).get("settings_mismatch").unwrap(), JsonLayout::OneLine)
}

/// `test_t0949_settings_mismatch_each_tool`(옮김, 셋) — 손으로 바꾼 관리 키는 하네스마다 `settings_mismatch` 에 그 경로·설정 값·기록 값.
#[test]
fn t0949_settings_mismatch_each_tool() {
    let f = fixture(&CtxHarness::ALL, "");
    f.apply(&shipped_listing());
    assert_eq!(mismatch(&f.status(), "codex"), "[]");
    write(&place(&f.root, ".codex/config.toml"), &f.read(".codex/config.toml").replace("= 180000", "= 123456"));
    write(&place(&f.root, ".claude/settings.local.json"), "{\"autoCompactWindow\": 1}");
    let local = f.read(".opencode/opencode.json").replace("\"reserved\": 16724", "\"reserved\": 1");
    write(&place(&f.root, ".opencode/opencode.json"), &local);
    let status = f.status();
    assert_eq!(mismatch(&status, "codex"), r#"[{"path": "model_auto_compact_token_limit", "file": 123456, "record": 180000}]"#);
    assert_eq!(mismatch(&status, "claude"), r#"[{"path": "autoCompactWindow", "file": 1, "record": 213000}]"#);
    assert_eq!(mismatch(&status, "opencode"), r#"[{"path": "compaction.reserved", "file": 1, "record": 16724}]"#);
}

/// 현황 출처 한 줄의 opencode 괄호 안은 기록 `basis.source` 글이다(Python `_ctx_basis_text`, 두 판 대조 '어댑터 설정' 현황에서 찾은 차이).
#[test]
fn status_basis_text_uses_the_recorded_source() {
    let f = fixture(&[CtxHarness::Opencode], "");
    f.apply(&shipped_listing());
    let basis = |status: &JValue| status_of(status, "opencode").get("basis_text").unwrap().as_str().unwrap().to_string();
    assert!(basis(&f.status()).ends_with(" (opencode 모델 목록)"), "{}", basis(&f.status()));
    let record = f.read(CTX_BUDGET_RELPATH).replace("\"source\": \"opencode 모델 목록\"", "\"source\": \"fixture\"");
    write(&place(&f.root, CTX_BUDGET_RELPATH), &record);
    assert!(basis(&f.status()).ends_with(" (fixture)"), "{}", basis(&f.status()));
}

/// `test_t0949_absent_bool_and_unreadable`(옮김) — 없는 키는 `file` null, bool 은 bool 과만 같고, 풀지 못하는 설정 파일은 그 하네스만 error.
#[test]
fn t0949_absent_bool_and_unreadable() {
    let f = fixture(&[CtxHarness::Claude], "");
    f.apply(&FakeQueries::default());
    write(&place(&f.root, ".claude/settings.json"), "{\"idleCompaction\": 0}");
    std::fs::remove_file(place(&f.root, ".claude/settings.local.json")).unwrap();
    let status = f.status();
    assert_eq!(
        mismatch(&status, "claude"),
        r#"[{"path": "autoCompactWindow", "file": null, "record": 213000}, {"path": "idleCompaction", "file": 0, "record": false}]"#
    );
    write(&place(&f.root, ".claude/settings.local.json"), "{ x");
    let broken = f.status();
    assert_eq!(status_of(&broken, "claude").get("status").unwrap().as_str(), Some("error"));
    assert!(status_of(&broken, "claude").get("reason").unwrap().as_str().unwrap().starts_with(".claude/settings.local.json 를 풀지 못했습니다"));
}

/// `test_t0952_apply_manages_idle_compaction_false`(옮김) — 추적 파일의 `idleCompaction` 을 false 로 관리한다(true 면 고친다).
#[test]
fn t0952_apply_manages_idle_compaction_false() {
    let f = fixture(&[CtxHarness::Claude], "");
    write(&place(&f.root, ".claude/settings.json"), "{\n  \"idleCompaction\": true\n}\n");
    assert_eq!(f.apply(&FakeQueries::default())[0], ".claude/settings.json idleCompaction true → false");
    assert_eq!(f.read(".claude/settings.json"), "{\n  \"idleCompaction\": false\n}\n");
}

/// `test_t0949_file_state_matrix`(옮김, 9 갈래 가운데 바이트 갈래) — 실수로 같은 값은 같음, 글·다른 키·부모 객체 아님은 다름, NaN·날짜는
/// 글로 싣는다(D8·D9).
#[test]
fn t0949_file_state_matrix() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    f.apply(&FakeQueries::default());
    let cases = [
        ("{\"autoCompactWindow\": 213000.0}", "[]"),
        ("{\"autoCompactWindow\": \"213000\"}", r#"[{"path": "autoCompactWindow", "file": "213000", "record": 213000}]"#),
        ("{\"autoCompactWindowX\": 213000}", r#"[{"path": "autoCompactWindow", "file": null, "record": 213000}]"#),
        ("{\"autoCompactWindow\": NaN}", r#"[{"path": "autoCompactWindow", "file": "NaN", "record": 213000}]"#),
        ("{\"autoCompactWindow\": -Infinity}", r#"[{"path": "autoCompactWindow", "file": "-Infinity", "record": 213000}]"#),
    ];
    for (text, want) in cases {
        write(&place(&f.root, ".claude/settings.local.json"), text);
        assert_eq!(mismatch(&f.status(), "claude"), want, "{text}");
    }
    write(&place(&f.root, ".codex/config.toml"), "model_auto_compact_token_limit = 1979-05-27\n");
    assert_eq!(mismatch(&f.status(), "codex"), r#"[{"path": "model_auto_compact_token_limit", "file": "1979-05-27", "record": 180000}]"#);
    write(&place(&f.root, ".codex/config.toml"), "model_auto_compact_token_limit = inf\n");
    assert_eq!(mismatch(&f.status(), "codex"), r#"[{"path": "model_auto_compact_token_limit", "file": "Infinity", "record": 180000}]"#);
}

/// `test_status_reason_for_unrecorded_harness`(옮김, 셋) — 기록 없는 하네스의 사유: 설정 파일 없음, PATH 에 실행 파일 없음, 그 밖 기록 사유.
/// 현황은 조회하지 않는다.
#[test]
fn status_reason_for_unrecorded_harness() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    std::fs::remove_file(f.bin.join(if cfg!(windows) { "codex.cmd" } else { "codex" })).unwrap();
    let status = f.status();
    let reason = |harness: &str| status_of(&status, harness).get("reason").unwrap().as_str().unwrap().to_string();
    assert!(reason("claude").starts_with("압축 한도 기록이 없습니다"));
    assert_eq!(reason("codex"), format!("이 PC 의 PATH 에 codex 실행 파일이 없어 사용 한도를 반영하지 않았습니다. 실행 파일을 설치한 뒤 {CTX_RERUN}."));
    assert_eq!(reason("opencode"), "opencode 설정 파일(.opencode/opencode.jsonc)이 이 홈에 없어 사용 한도를 반영하지 않습니다. 이 하네스를 쓰려면 `pm config add-harness opencode` 를 실행하십시오.");
}

/// `test_apply_writes_the_planned_values_into_the_settings_text_of_that_moment`(옮김) — 계획 뒤 바뀐 관리 키 밖 내용은 두고 관리 키만 쓴다.
#[test]
fn apply_writes_the_planned_values_into_the_settings_text_of_that_moment() {
    let f = fixture(&[CtxHarness::Codex], "");
    write(&place(&f.root, ".codex/config.toml"), "model_auto_compact_token_limit = 1\n");
    let planned = f.plan(&FakeQueries::default()).unwrap();
    write(&place(&f.root, ".codex/config.toml"), "# 계획 뒤에 더한 줄\nmodel_auto_compact_token_limit = 2\n");
    let root = DestRoot::pin(&f.root).unwrap();
    let (written, lines) = apply(&f.home(), &root, &f.out, &planned, &crate::clock::SystemClock).unwrap();
    assert_eq!(lines, [".codex/config.toml model_auto_compact_token_limit 2 → 180000"]);
    assert_eq!(written, [".codex/config.toml", CTX_BUDGET_RELPATH]);
    assert_eq!(f.read(".codex/config.toml"), "# 계획 뒤에 더한 줄\nmodel_auto_compact_token_limit = 180000\n");
}

/// `test_apply_skips_a_planned_harness_whose_settings_file_is_gone`(옮김) — 쓰기 때 추적 파일이 없어진 하네스는 쓰지도 기록하지도 않는다.
#[test]
fn apply_skips_a_planned_harness_whose_settings_file_is_gone() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    let planned = f.plan(&FakeQueries::default()).unwrap();
    std::fs::remove_file(place(&f.root, ".claude/settings.json")).unwrap();
    let root = DestRoot::pin(&f.root).unwrap();
    apply(&f.home(), &root, &f.out, &planned, &crate::clock::SystemClock).unwrap();
    assert!(!place(&f.root, ".claude/settings.local.json").exists());
    let record = loads(&f.read(CTX_BUDGET_RELPATH)).unwrap();
    assert!(record.get("harnesses").unwrap().get("claude").is_none() && record.get("harnesses").unwrap().get("codex").is_some());
}

/// `test_t1084_skipped_harness_is_applied_once_its_cli_is_on_path`(옮김) — PATH 에 없던 하네스는 알림 뒤 빼고, 실행 파일이 생기면 반영한다.
/// 빠진 하네스는 조회하지 않는다.
#[test]
fn t1084_skipped_harness_is_applied_once_its_cli_is_on_path() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    std::fs::remove_file(f.bin.join(if cfg!(windows) { "claude.cmd" } else { "claude" })).unwrap();
    let queries = FakeQueries::default();
    let planned = f.plan(&queries).unwrap();
    assert_eq!(planned.notices, [format!("사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): claude. 실행 파일을 설치한 뒤 {CTX_RERUN}.")]);
    assert!(queries.calls.borrow().iter().all(|call| !call.starts_with("claude")));
    put_executable(&f.bin, "claude");
    assert!(f.apply(&queries).iter().any(|line| line.starts_with(".claude/settings.local.json")));
}

/// `opencode_global_dir_resolution_and_isolation`(바꿔 옮김: 풀이만) — `OPENCODE_CONFIG_DIR` → `XDG_CONFIG_HOME/opencode` →
/// `<사용자 홈>/.config/opencode`. 빈 값은 없는 것이다.
#[test]
fn opencode_global_dir_resolution_and_isolation() {
    let d = TempDir::new();
    let home = d.path().join("user");
    let env = |pairs: &[(&str, &str)]| {
        let mut all: Vec<(&str, std::ffi::OsString)> = vec![("HOME", home.clone().into_os_string()), ("USERPROFILE", home.clone().into_os_string())];
        all.extend(pairs.iter().map(|(key, value)| (*key, std::ffi::OsString::from(value))));
        Env::from_pairs(all)
    };
    assert_eq!(opencode_global_config_dir(&env(&[("OPENCODE_CONFIG_DIR", "/o"), ("XDG_CONFIG_HOME", "/x")])).unwrap(), PathBuf::from("/o"));
    assert_eq!(opencode_global_config_dir(&env(&[("OPENCODE_CONFIG_DIR", ""), ("XDG_CONFIG_HOME", "/x")])).unwrap(), Path::new("/x").join("opencode"));
    assert_eq!(opencode_global_config_dir(&env(&[("XDG_CONFIG_HOME", "")])).unwrap(), home.join(".config").join("opencode"));
    assert_eq!(opencode_global_config_dir(&env(&[("XDG_CONFIG_HOME", "rel")])).unwrap(), Path::new("rel").join("opencode"));
}

/// `report_skips_managed_keys_and_record_follows_apply`(바꿔 옮김: 설치 기록 해시) — 반영 직전 파일을 기록이 증언하면 그 항목 `sha256` 만 새
/// 내용 해시로 바꾸고, 편집됨(증언하지 않음)은 건드리지 않는다.
#[test]
fn report_skips_managed_keys_and_record_follows_apply() {
    let f = fixture(&[CtxHarness::Codex, CtxHarness::Claude], "");
    let codex_old = f.read(".codex/config.toml").replace("= 180000", "= 9");
    write(&place(&f.root, ".codex/config.toml"), &codex_old);
    let entry = |sha256: String| ShippedEntry::AdapterConfig { sha256, template: "t".into(), template_sha256: "s".into(), version: "v".into() };
    let set = vec![
        (".codex/config.toml".to_string(), entry(content_sha256(codex_old.as_bytes()))),
        (".claude/settings.json".to_string(), entry("edited".into())),
    ];
    write_install_receipt(&f.home(), &ReceiptPatch { harnesses: Some(vec!["claude", "codex"]), set, remove: Vec::new() }).unwrap();
    f.apply(&FakeQueries::default());
    let receipt = load_install_receipt(&f.root, &f.out).unwrap().unwrap();
    assert_eq!(receipt.shipped[".codex/config.toml"], entry(content_sha256(f.read(".codex/config.toml").as_bytes())));
    assert_eq!(receipt.shipped[".claude/settings.json"], entry("edited".into()));
}

/// `partial_write_failure_keeps_record_for_written_files`(바꿔 옮김, Unix: 폴더 권한으로 쓰기 실패) — 한 파일을 쓰지 못해도 쓴 파일의 기록
/// 해시는 갱신하고, 실패 글 첫 줄이 쓴 파일을 적으며 경고 한 줄을 낸다.
#[cfg(unix)]
#[test]
fn partial_write_failure_keeps_record_for_written_files() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    let codex_old = f.read(".codex/config.toml").replace("= 180000", "= 9");
    write(&place(&f.root, ".codex/config.toml"), &codex_old);
    let entry = |sha256: String| ShippedEntry::AdapterConfig { sha256, template: "t".into(), template_sha256: "s".into(), version: "v".into() };
    write_install_receipt(&f.home(), &ReceiptPatch { harnesses: Some(vec!["codex"]), set: vec![(".codex/config.toml".into(), entry(content_sha256(codex_old.as_bytes())))], remove: Vec::new() }).unwrap();
    let planned = f.plan(&FakeQueries::default()).unwrap();
    let claude_dir = f.root.join(".claude");
    std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let root = DestRoot::pin(&f.root).unwrap();
    let failure = apply(&f.home(), &root, &f.out, &planned, &crate::clock::SystemClock).unwrap_err();
    std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let CtxFailure::WriteStage(error) = failure else { panic!("쓰기 단계 실패가 아니다") };
    assert_eq!(error.written, [".codex/config.toml"]);
    assert_eq!(error.violations, [".claude/settings.local.json 를 쓰지 못했습니다 — 그 파일의 기존 내용은 그대로입니다."]);
    assert!(error.to_string().starts_with("사용 한도·압축 비율을 .codex/config.toml 에 반영한 뒤 멈췄습니다"));
    f.out.flush();
    assert!(f.stderr.text().contains("경고: 어댑터 config 교체 실패 (.claude/settings.local.json: "), "{}", f.stderr.text());
    let receipt = load_install_receipt(&f.root, &f.out).unwrap().unwrap();
    assert_eq!(receipt.shipped[".codex/config.toml"], entry(content_sha256(f.read(".codex/config.toml").as_bytes())));
    assert!(!place(&f.root, CTX_BUDGET_RELPATH).exists(), "기록은 쓰지 않는다");
}

/// `t0955_update_apply_with_unlisted_shipped_model`(바꿔 옮김: 갱신 계획·쓰기 함수) — 출하 모델이 목록에 없어도 갱신 쓰기는 알림만 내고
/// 끝난다. dry-run 미리보기는 알림과 계획 줄을 낸다.
#[test]
fn t0955_update_apply_with_unlisted_shipped_model() {
    let f = fixture(&[CtxHarness::Opencode, CtxHarness::Codex], "ctx.compact_at_pct=85\n");
    let planned = f.plan(&FakeQueries::default()).unwrap();
    print_preview(&f.out, &planned);
    f.out.flush();
    assert_eq!(f.stdout.text(), "[dry-run] 하네스 설정 반영 예정: .codex/config.toml model_auto_compact_token_limit 180000 → 170000\n");
    assert!(f.stderr.text().contains("opencode 사용 한도 대상에서 뺀 모델(opencode 모델 목록에 없음): ollama/glm-5.3:cloud"));
    let root = DestRoot::pin(&f.root).unwrap();
    write_and_print(&f.home(), &root, &f.out, &planned, &crate::clock::SystemClock).unwrap();
    f.out.flush();
    assert!(f.stdout.text().ends_with("  ✓ 하네스 설정 반영: .codex/config.toml model_auto_compact_token_limit 180000 → 170000\n"));
}

/// `t1084_update_skips_a_harness_whose_cli_is_not_on_path`(바꿔 옮김) — 쓰기도 PATH 에 없는 하네스는 건드리지 않고 알림을 낸다.
#[test]
fn t1084_update_skips_a_harness_whose_cli_is_not_on_path() {
    let f = fixture(&[CtxHarness::Claude, CtxHarness::Codex], "");
    std::fs::remove_file(f.bin.join(if cfg!(windows) { "codex.cmd" } else { "codex" })).unwrap();
    let before = f.read(".codex/config.toml");
    let planned = f.plan(&FakeQueries::default()).unwrap();
    let root = DestRoot::pin(&f.root).unwrap();
    write_and_print(&f.home(), &root, &f.out, &planned, &crate::clock::SystemClock).unwrap();
    f.out.flush();
    assert!(f.stderr.text().starts_with("사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): codex."));
    assert_eq!(f.read(".codex/config.toml"), before);
}

/// 계획 거부는 어느 파일도 쓰지 않는다 — 값 검사, 깨진 JSONC·TOML, 형이 다른 값(배열을 줄 편집), 조회 실패, 설정 파일 자리가 폴더·링크,
/// Ctrl+C. 전후 트리가 같다(설계 7장).
#[test]
fn refusals_happen_before_any_write() {
    let f = fixture(&CtxHarness::ALL, "");
    let before = f.tree();
    let cases: Vec<(Box<dyn Fn(&Fixture)>, FakeQueries, &str)> = vec![
        (Box::new(|f: &Fixture| write(&f.root.join(".project_manager/local.conf"), "ctx.checkpoint_at_pct=95\n")), shipped_listing(), "`ctx.checkpoint_at_pct=95` 는 `ctx.precompact_at_pct="),
        (Box::new(|_: &Fixture| {}), FakeQueries { fail: Some(("claude", QueryError::Failed("x".into()))), ..shipped_listing() }, "Claude Code 모델 한도를 확인하지 못했습니다 (x)."),
        (Box::new(|f: &Fixture| write(&place(&f.root, ".codex/config.toml"), "a = [\n")), shipped_listing(), ".codex/config.toml 를 풀지 못했습니다 (Invalid value (at end of document))."),
        (Box::new(|f: &Fixture| write(&place(&f.root, ".codex/config.toml"), "model_auto_compact_token_limit = [1, 2]\n")), shipped_listing(), ".codex/config.toml 를 풀지 못했습니다 (Expected newline or end of document after a statement (at line 1, column 41))."),
        (Box::new(|f: &Fixture| write(&place(&f.root, ".opencode/opencode.jsonc"), "{\"provider\": [}")), shipped_listing(), ".opencode/opencode.jsonc 를 풀지 못했습니다 ("),
        (Box::new(|f: &Fixture| write(&place(&f.root, ".claude/settings.json"), "{\"idleCompaction\": {}, \"a\": 1}\n")), shipped_listing(), ""),
    ];
    for (prepare, queries, want) in cases {
        let saved = f.tree();
        prepare(&f);
        let mid = f.tree();
        match f.plan(&queries) {
            Err(CtxFailure::Refused(error)) => assert!(error.violations[0].starts_with(want), "{:?} vs {want}", error.violations),
            Ok(_) if want.is_empty() => {}
            other => panic!("{want}: {other:?}"),
        }
        assert_eq!(f.tree(), mid, "{want}");
        for (relpath, bytes) in &saved {
            std::fs::write(f.root.join(relpath), bytes).unwrap();
        }
    }
    assert_eq!(f.tree(), before);
    // 바뀔 PC 전용 파일 자리가 폴더면 계획에서 거부한다(Python 은 빈 문서로 읽고 쓰기 단계에서 실패).
    std::fs::create_dir_all(place(&f.root, ".claude/settings.local.json")).unwrap();
    let folder = f.tree();
    assert_eq!(violations(f.plan(&shipped_listing()).unwrap_err()), [".claude/settings.local.json 자리가 폴더라 쓸 수 없습니다 — 그 자리를 일반 파일로 고친 뒤 다시 실행하십시오."]);
    assert_eq!(f.tree(), folder);
    std::fs::remove_dir(place(&f.root, ".claude/settings.local.json")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f._tmp.path().join("elsewhere.json"), place(&f.root, ".claude/settings.local.json")).unwrap();
        std::fs::write(f._tmp.path().join("elsewhere.json"), "{}").unwrap();
        assert_eq!(violations(f.plan(&shipped_listing()).unwrap_err()), [".claude/settings.local.json 자리가 링크라 쓸 수 없습니다 — 그 자리를 일반 파일로 고친 뒤 다시 실행하십시오."]);
        assert_eq!(std::fs::read_to_string(f._tmp.path().join("elsewhere.json")).unwrap(), "{}");
    }
    let interrupted = FakeQueries { fail: Some(("codex", QueryError::Interrupted)), ..shipped_listing() };
    assert!(matches!(f.plan(&interrupted), Err(CtxFailure::Interrupted)));
}

/// 계획 중의 laid_down — 아직 대상에 없는 추적 파일은 깔 바이트로 읽고 그 하네스를 반영 대상으로 본다(설치·add-harness·수용).
#[test]
fn laid_down_bytes_stand_in_for_missing_tracked_files() {
    let f = fixture(&[CtxHarness::Codex], "");
    std::fs::remove_file(place(&f.root, ".codex/config.toml")).unwrap();
    let laid = vec![(".codex/config.toml".to_string(), b"model_auto_compact_token_limit = 5\n".to_vec())];
    let planned = f.plan_with(&FakeQueries::default(), &laid).unwrap();
    assert_eq!(planned.lines, [".codex/config.toml model_auto_compact_token_limit 5 → 180000"]);
    let broken = vec![(".codex/config.toml".to_string(), b"\xff".to_vec())];
    assert_eq!(violations(f.plan_with(&FakeQueries::default(), &broken).unwrap_err()), [".codex/config.toml 가 UTF-8 이 아닙니다 ('utf-8' codec can't decode byte 0xff in position 0: invalid start byte)."]);
}

/// D14 — 사용자 글에 싣는 반영 줄·알림·위반 글은 설정 파일·응답에서 온 줄 나눔·제어 문자를 그대로 내지 않는다(Python 은 그대로 낸다).
/// 위반 글의 첫 줄·`  - ` 꼴은 Python `HarnessCtxError` 와 같다.
#[test]
fn printable_escapes_line_breaks_and_controls() {
    assert_eq!(printable("a\nb\r\tc\u{1}d\u{85}e 한글"), "a\\nb\\r\\tc\\x01d\\x85e 한글");
    assert_eq!(printable("그대로"), "그대로");
    let error = HarnessCtxError { violations: vec!["opencode 사용 한도 대상에서 뺀 모델: a/b\nc".into()], written: vec![".codex/config.toml".into()] };
    assert_eq!(
        failure_text(&error),
        "사용 한도·압축 비율을 .codex/config.toml 에 반영한 뒤 멈췄습니다 — 아래를 고친 뒤 다시 실행하십시오.\n  - opencode 사용 한도 대상에서 뺀 모델: a/b\\nc"
    );
    assert_eq!(printable_violations(&error), ["opencode 사용 한도 대상에서 뺀 모델: a/b\\nc"]);
}

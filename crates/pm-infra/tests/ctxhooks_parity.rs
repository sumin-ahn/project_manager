//! 파이썬 대조: `tools/twoway/gen_ctxhooks_cases.py` 가 Python 판 ctx 판정·원칙 recall·1회 안내·압축 경계 기록을 시나리오로 돌려 적은
//! 결과·표식 트리 바이트와 Rust 결과가 단계마다 같은가 (T-1146 설계 12장).
//!
//! 시나리오마다 새 시험 홈(`local.conf` 없음)에 자료의 압축 한도 기록과 레지스트리(`canonical` 이면 저장소의 출하 레지스트리)를 두고
//! 단계를 차례로 부른다. 단계마다 반환값 JSON 과 `.local` 아래 `ctx-stop`·`principle-recall` 파일 바이트를 맞댄다. 경계 ID 없는 pre 의
//! 새 ID 는 생성기와 같은 고정 꼴이고, 기록 자리가 든 글은 그 경로(JSON 글 안의 이스케이프된 꼴)를 `{record}` 로 바꿔 맞댄다.

use pm_core::ctx_recovery::CtxHarness;
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::principle_rules::{RecallOn, RecallResult};
use pm_infra::compaction_store::{
    claim_compaction_checkpoint, clear_implicit_boundary, compaction_marker_path, resolve_compaction_boundary, CompactionClaim,
    CompactionPhase,
};
use pm_infra::ctx_budget::ctx_budget_path;
use pm_infra::ctx_hooks::{claim_notice, context_status, judge_context, recall_principles, reset_principles};
use pm_infra::paths::{display, home_at, wiki_dir};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/ctxhooks_cases.hex");
/// 자료의 시나리오(생성기 `SCENARIOS` 차례).
const SCENARIOS: [&str; 11] =
    ["levels-claude", "levels-codex", "levels-opencode", "status", "no-record", "boundary", "subagent", "recall", "recall-broken", "notice", "implicit"];
const CANONICAL: &str = "canonical";
const RECORD_MARK: &str = "{record}";
const TREE_DIRS: [&str; 2] = ["ctx-stop", "principle-recall"];

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn rows() -> Vec<(String, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            (parts[0].to_string(), loads(&unhex(parts[1])).unwrap(), loads(&unhex(parts[2])).unwrap())
        })
        .collect()
}

/// 시나리오 하나의 시험 홈 뿌리(지운 뒤 새로).
fn fresh_root(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ctxhooks-{}-{n}-{name}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join(".project_manager").join(".local")).unwrap();
    dir
}

fn canonical_registry() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join(".project_manager").join("wiki").join("pm_principles.md");
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아니다: {other:?}"),
    }
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap()
}

fn opt_text(value: &JValue) -> Option<&str> {
    value.as_str()
}

fn tokens(value: &JValue) -> u64 {
    u64::try_from(value.as_int().unwrap()).unwrap()
}

fn harness(value: &JValue) -> CtxHarness {
    text(value).parse().unwrap()
}

fn recall_value(result: Option<RecallResult>) -> JValue {
    let Some(result) = result else { return JValue::Null };
    let mut pairs = vec![
        ("count".to_string(), JValue::Int(result.count as i128)),
        ("keys".to_string(), JValue::Arr(result.keys.into_iter().map(JValue::Str).collect())),
        ("text".to_string(), JValue::Str(result.text)),
    ];
    if let Some(broken) = result.broken {
        pairs.push(("broken".to_string(), JValue::Int(broken as i128)));
    }
    JValue::Obj(pairs)
}

/// `cmd_checkpoint` 압축 갈래의 경계 정하기·표식 차지·대기 기록 지우기(생성기 `boundary_step` 과 같은 차례).
fn boundary_step(home: &Home, args: &[JValue], new_id: &dyn Fn() -> Result<String, EngineError>) -> JValue {
    let (task, session, boundary) = (text(&args[0]), opt_text(&args[1]), opt_text(&args[2]));
    let phase = opt_text(&args[3]).map(|phase| if phase == "pre" { CompactionPhase::Pre } else { CompactionPhase::Post });
    let mut warnings = Vec::new();
    let Some((id, resolved, pending)) = resolve_compaction_boundary(home, task, session, boundary, phase, new_id, &mut warnings).unwrap() else {
        return JValue::Null;
    };
    let claim = claim_compaction_checkpoint(&compaction_marker_path(home, task, session, &id), &resolved, &mut warnings);
    if let (Some(pending), "post") = (&pending, resolved.as_str()) {
        clear_implicit_boundary(pending, &id, &mut warnings);
    }
    assert!(warnings.is_empty(), "{warnings:?}");
    let claim = match claim {
        CompactionClaim::Claimed => "claimed",
        CompactionClaim::Duplicate => "duplicate",
        CompactionClaim::Failed(_) => "failed",
    };
    JValue::Obj(vec![
        ("boundary".into(), JValue::Str(id)),
        ("phase".into(), JValue::Str(resolved)),
        ("claim".into(), JValue::Str(claim.into())),
    ])
}

fn call(home: &Home, step: &JValue, new_id: &dyn Fn() -> Result<String, EngineError>) -> JValue {
    let parts = items(step);
    let args = &parts[1..];
    match text(&parts[0]) {
        "status" => context_status(home, harness(&args[0]), tokens(&args[1]), opt_text(&args[2])).unwrap().to_json(),
        "judge" => judge_context(home, harness(&args[0]), text(&args[1]), tokens(&args[2]), opt_text(&args[3]), args[4] == JValue::Bool(true), opt_text(&args[5]))
            .unwrap()
            .to_json(),
        "recall" => {
            let on: RecallOn = text(&args[1]).parse().unwrap();
            recall_value(recall_principles(home, text(&args[0]), on, text(&args[2]), args[3] == JValue::Bool(true)).unwrap())
        }
        "reset" => {
            reset_principles(home, text(&args[0])).unwrap();
            JValue::Null
        }
        "notice" => JValue::Obj(vec![("status".into(), JValue::Str(claim_notice(home, text(&args[0]), text(&args[1])).status().into()))]),
        "boundary" => boundary_step(home, args, new_id),
        other => panic!("모르는 호출: {other}"),
    }
}

fn tree(home: &Home) -> JValue {
    let mut found = BTreeMap::new();
    for name in TREE_DIRS {
        let Ok(entries) = std::fs::read_dir(home.local_dir.join(name)) else { continue };
        for entry in entries.map(Result::unwrap).filter(|entry| entry.path().is_file()) {
            let bytes = std::fs::read(entry.path()).unwrap();
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            found.insert(format!("{name}/{}", entry.file_name().to_string_lossy()), JValue::Str(hex));
        }
    }
    JValue::Obj(found.into_iter().collect())
}

/// 시나리오를 돌려 단계마다 (결과, 트리)를 낸다.
fn run_scenario(name: &str, input: &JValue) -> Vec<JValue> {
    let root = fresh_root(name);
    let home = home_at(&root, None, None).unwrap();
    if let Some(record) = input.get("record").and_then(JValue::as_str) {
        std::fs::write(ctx_budget_path(&root), record).unwrap();
    }
    if let Some(registry) = input.get("registry").and_then(JValue::as_str) {
        let wiki = wiki_dir(&home);
        std::fs::create_dir_all(&wiki).unwrap();
        let body = if registry == CANONICAL { canonical_registry() } else { registry.to_string() };
        std::fs::write(wiki.join("pm_principles.md"), body).unwrap();
    }
    let counter = Cell::new(0u32);
    let new_id = || {
        counter.set(counter.get() + 1);
        Ok(format!("implicit-20261210T200000.{:06}Z-{:032x}", counter.get(), counter.get()))
    };
    // 기록 자리는 JSON 글 안에서 찾는다 — Windows 경로의 `\` 는 JSON 에서 `\\` 로 적힌다.
    let record_quoted = pm_pycompat::pyjson::dumps_str(&display(&ctx_budget_path(&root)));
    let record_shown = &record_quoted[1..record_quoted.len() - 1];
    let results = items(input.get("steps").unwrap())
        .iter()
        .map(|step| {
            let result = call(&home, step, &new_id);
            let text = dumps(&result, JsonLayout::Compact);
            let result = if text.contains(record_shown) { loads(&text.replace(record_shown, RECORD_MARK)).unwrap() } else { result };
            JValue::Obj(vec![("result".into(), result), ("tree".into(), tree(&home))])
        })
        .collect();
    std::fs::remove_dir_all(&root).unwrap();
    results
}

#[test]
fn scenarios_match_python_step_by_step() {
    let all = rows();
    let mut mismatches = Vec::new();
    let mut steps = 0;
    for (name, input, expected) in &all {
        let got = run_scenario(name, input);
        let expected = items(expected);
        assert_eq!(got.len(), expected.len(), "{name}: 단계 수");
        for (index, (got, want)) in got.iter().zip(expected).enumerate() {
            steps += 1;
            if got != want {
                let shown = |value: &JValue| dumps(value, JsonLayout::Compact).chars().take(600).collect::<String>();
                mismatches.push(format!("{name} 단계 {index} {}\n  Python {}\n  Rust   {}", shown(&items(input.get("steps").unwrap())[index]), shown(want), shown(got)));
            }
        }
    }
    assert!(steps > 0 && all.len() == FIXTURE.lines().count(), "자료의 모든 시나리오를 대조한다: {}", all.len());
    assert!(mismatches.is_empty(), "{}단계 다름(대조 {steps}단계):\n{}", mismatches.len(), mismatches.join("\n"));
}

#[test]
fn every_scenario_present_and_no_unknown() {
    let names: Vec<String> = rows().into_iter().map(|(name, _, _)| name).collect();
    assert_eq!(names, SCENARIOS, "시나리오 목록");
    for (name, input, _) in rows() {
        assert!(!items(input.get("steps").unwrap()).is_empty(), "단계 없는 시나리오: {name}");
    }
}

//! 갱신 탭·어댑터 절·전체 보기의 판정 시험 (`UpdateTab.test.tsx`, `AdapterSection.test.tsx` 의 판정 몫과 실제 응답 꼴).

use pm_manager_model::{
    accept_outcome, baseline_diff_text, busy_session_count, cell_text, check_head, distance_text, edited_lines, feature_value_text,
    header_latest, latest_diff_text, matrix_files, mode_label, output_lines, project_name, row_check_badge, short_rev, status_label,
    verdict_label, AdapterFile, AdapterMatrixDocument, AdapterMode, AdapterResponse, BadgeTone, BridgeError, Call, CheckBadge,
    CheckEntry, CheckHead, CheckOutcome, CommandResult, DiffLines, EngineVersion, FeatureValue, FeatureVerdict, Reply,
    StatusDocument, UpdateCheckDocument,
};
use serde_json::{json, Value};

fn fixture() -> StatusDocument {
    serde_json::from_str(include_str!("fixtures/status.sample.json")).expect("시험 자료")
}

fn conf() -> Value {
    json!({"ctx_budget": {"claude": {"status": "error", "reason": "기록 없음"}}, "missing_required": [], "legacy": [],
           "unknown": [], "nonstandard": [], "missing_for_latest": []})
}

/// 실측(시험 홈, 받는 원본이 바뀐 뒤) 채널 행 — 무편집, 기능 하나 다름.
fn unedited_row() -> Value {
    json!({"path": ".codex/config.toml", "harness": "codex", "mode": "report", "status": "unedited",
           "template_rev": "5e54fdf38ed3659003ef12cb528a3178f2e684f9", "diff_lines": {"added": 0, "removed": 0},
           "diff_vs_baseline": "", "diff_vs_latest": "--- .codex/config.toml\n+++ .codex/config.toml@latest\n",
           "features": [{"name": "sandbox_mode", "project": "workspace-write", "latest": "workspace-write", "verdict": "same"},
                        {"name": "approval_policy", "project": "on-request", "latest": "never", "verdict": "differs"},
                        {"name": "features.hooks", "project": true, "latest": true, "verdict": "same"}],
           "distance": 1})
}

/// 실측 — 선언된 대상인데 파일이 없는 행(판정 칸이 모두 null·빈 값).
fn missing_row() -> Value {
    json!({"path": ".codex/config.toml", "harness": "codex", "mode": "report", "status": null, "template_rev": null,
           "diff_lines": {"added": null, "removed": null}, "diff_vs_baseline": null, "diff_vs_latest": "", "features": [],
           "distance": 0})
}

fn instance_row() -> Value {
    json!({"path": "AGENTS.md", "ownership": "instance", "status": "unchecked"})
}

fn response(files: Vec<Value>) -> Value {
    json!({"source": "pm v2.0.0", "files": files, "conf": conf()})
}

fn read_response(value: Value) -> AdapterResponse {
    serde_json::from_value(value).expect("어댑터 절 응답")
}

/// UT1 — 열린 기록을 쥔 행 가운데 세션이 살아 있는 행만 센다(쉬는 행과 세션이 끝난 행은 빠진다).
#[test]
fn busy_sessions_count_only_live_leased_rows() {
    let slots = fixture().slots;
    assert_eq!(busy_session_count(&slots), 2);
    let ended: Vec<_> = slots.iter().filter(|row| row.state == "leased" && !row.alive).cloned().collect();
    let idle: Vec<_> = slots.iter().filter(|row| row.state == "idle").cloned().collect();
    assert!(!ended.is_empty() && !idle.is_empty());
    assert_eq!((busy_session_count(&ended), busy_session_count(&idle), busy_session_count(&[])), (0, 0, 0));
    let mut idle_alive = idle[0].clone();
    idle_alive.alive = true;
    assert_eq!(busy_session_count(&[idle_alive]), 0);
}

/// UT5·UT6 — 엔진 출력은 줄 하나 빼지 않고, 어댑터 drift 줄과 경고 줄만 강조한다.
#[test]
fn output_lines_keep_every_line_and_mark_drift_and_warning_only() {
    let stdout = ["[pm_update] 위임 기본값이 허용으로 바뀝니다 — 위임을 원치 않으면 local.conf 에 …",
                  "  [update] .project_manager/tools/engine_rev.py",
                  "→ 어댑터 config drift(보고 전용) .claude/settings.json — 채택자 133줄 ↔ template 133줄",
                  "⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm-config sync-adapter-config --accept",
                  "→ 보호 훅 대상 아님(bare `.repos/<repo>.git` 부재): A",
                  "\u{26a0} 이체 선택자 없는 경고 머리", "  → 어댑터 config drift 들여쓴 줄"].join("\n");
    let result = CommandResult { rc: 0, stdout: format!("{stdout}\n"), stderr: "끝 오류".to_string() };
    let lines = output_lines(&result);
    assert_eq!(lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n"), format!("{stdout}\n끝 오류"));
    let marked: Vec<&str> = lines.iter().filter(|line| line.marked).map(|line| line.text.as_str()).collect();
    assert_eq!(marked, ["→ 어댑터 config drift(보고 전용) .claude/settings.json — 채택자 133줄 ↔ template 133줄",
                        "⚠️  인스턴스 소유 템플릿 변경 — 해결 방법: pm-config sync-adapter-config --accept"]);
    let only_stderr = output_lines(&CommandResult { rc: 1, stdout: String::new(), stderr: "오류: 없음".to_string() });
    assert_eq!(only_stderr.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["오류: 없음"]);
    assert_eq!(output_lines(&CommandResult { rc: 0, stdout: String::new(), stderr: String::new() }).len(), 1);
}

/// AS2·AS3·AS4·AS5 — 상태·방식·판정의 이름.
#[test]
fn status_mode_and_verdict_names_follow_the_engine_words() {
    let names: Vec<String> = [None, Some("in-sync"), Some("unedited"), Some("edited"), Some("unrecorded"), Some("unchecked"),
                              Some("새 상태")].into_iter().map(status_label).collect();
    assert_eq!(names, ["파일 없음", "최신", "무편집", "채택자 편집", "기록 없음", "검사 없음", "새 상태"]);
    assert_eq!((mode_label(AdapterMode::Managed), mode_label(AdapterMode::Report)), ("managed", "인스턴스"));
    assert_eq!([FeatureVerdict::Same, FeatureVerdict::Missing, FeatureVerdict::Differs, FeatureVerdict::Retired].map(verdict_label),
               ["같음", "없음", "다름", "폐지됨"]);
}

/// AS3·AS4 — 한 줄의 칸 글. 편집 줄 수는 둘 다 숫자일 때만 붙고 null 을 글로 세우지 않는다.
#[test]
fn row_texts_skip_nulls() {
    assert_eq!(edited_lines(&DiffLines { added: Some(1), removed: Some(15) }), " · 편집 +1/-15");
    assert_eq!(edited_lines(&DiffLines { added: Some(0), removed: Some(0) }), " · 편집 +0/-0");
    assert_eq!(edited_lines(&DiffLines { added: None, removed: None }), "");
    assert_eq!(edited_lines(&DiffLines { added: Some(1), removed: None }), "");
    assert_eq!((short_rev(Some("6b8d8f74d5f8613d")), short_rev(None)), ("6b8d8f74".to_string(), String::new()));
    assert_eq!(distance_text(3), "최신과 3개 다름");
}

/// AS5 — 기능 표 값 칸은 그쪽에 없으면 "없음", 그 밖은 값 그대로다(소수점 아래가 0 인 소수는 정수 꼴).
#[test]
fn feature_values_read_like_the_screen() {
    let values: Vec<Option<FeatureValue>> = serde_json::from_value(json!([null, "workspace-write", true, 51, 5.0, 0.5])).expect("값");
    let texts: Vec<String> = values.iter().map(|value| feature_value_text(value.as_ref())).collect();
    assert_eq!(texts, ["없음", "workspace-write", "true", "51", "5", "0.5"]);
}

/// AS6 — 차이 칸. 빈 글은 차이 없음이고, 설치 기준을 찾지 못한 null 은 차이 없음과 가른다(React 화면과 다른 점).
#[test]
fn diff_texts_tell_no_difference_from_unknown_baseline() {
    assert_eq!(baseline_diff_text(Some("")), "차이 없음");
    assert_eq!(baseline_diff_text(Some("--- a\n+++ b\n-옛 줄")), "--- a\n+++ b\n-옛 줄");
    assert_eq!(baseline_diff_text(None), "설치 기준을 찾지 못해 비교하지 못했습니다");
    assert_eq!((latest_diff_text(""), latest_diff_text("+새 줄")), ("차이 없음".to_string(), "+새 줄".to_string()));
}

/// AS7·AS8·AS9 — [수용] 산출 칸: rc 0 은 표준 출력, 거부는 표준 오류, 뒤쪽 오류는 표준 오류(없으면 메시지). 빈 글은 칸이 없다.
#[test]
fn accept_outcome_picks_the_stream_and_hides_empty_text() {
    let done = CommandResult { rc: 0, stdout: "✓ 어댑터 config 수용".to_string(), stderr: "무시".to_string() };
    let refused = CommandResult { rc: 1, stdout: "무시".to_string(), stderr: "[중단] 어댑터 config 수용 거부".to_string() };
    let error = |stderr: &str| BridgeError { kind: "invalid-path".to_string(), message: "PM 홈이 아니다".to_string(),
                                             stderr: stderr.to_string(), rc: None };
    assert_eq!(accept_outcome(&Ok(done)).as_deref(), Some("✓ 어댑터 config 수용"));
    assert_eq!(accept_outcome(&Ok(refused)).as_deref(), Some("[중단] 어댑터 config 수용 거부"));
    assert_eq!(accept_outcome(&Err(error(""))).as_deref(), Some("PM 홈이 아니다"));
    assert_eq!(accept_outcome(&Err(error("원문"))).as_deref(), Some("원문"));
    assert_eq!(accept_outcome(&Ok(CommandResult { rc: 0, stdout: String::new(), stderr: "x".to_string() })), None);
}

/// AS10 — 전체 보기 칸은 거리이고, 채널 없는 파일은 "검사 없음", 그 프로젝트에 없는 파일은 "없음"이다.
#[test]
fn matrix_cells_are_distance_unchecked_or_missing() {
    let document = read_response(response(vec![unedited_row(), instance_row()]));
    assert_eq!(cell_text(&document, ".codex/config.toml"), "1");
    assert_eq!(cell_text(&document, "AGENTS.md"), "검사 없음");
    assert_eq!(cell_text(&document, ".claude/settings.json"), "없음");
    assert_eq!([project_name("/projects/demo"), project_name("C:\\work\\demo\\"), project_name("/")], ["demo", "demo", "/"]);
}

/// 전체 보기의 행은 판정을 읽은 프로젝트들의 파일 합집합(글 순서)이고 오류 프로젝트는 행을 더하지 않는다. 열 순서는 응답 순서다.
#[test]
fn matrix_rows_are_the_sorted_union_and_columns_keep_registry_order() {
    let matrix: AdapterMatrixDocument = serde_json::from_value(json!({
        "/projects/zeta": response(vec![unedited_row(), instance_row()]),
        "/projects/alpha": {"error": {"kind": "invalid-path", "message": "PM 홈이 아니다", "stderr": "", "rc": null}},
        "/projects/demo": response(vec![json!({"path": ".claude/settings.json", "harness": "claude", "mode": "report",
            "status": "in-sync", "template_rev": "5e54fdf3", "diff_lines": {"added": 0, "removed": 0}, "diff_vs_baseline": "",
            "diff_vs_latest": "", "features": [], "distance": 0})])})).expect("전체 보기");
    let columns: Vec<&str> = matrix.entries().iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(columns, ["/projects/zeta", "/projects/alpha", "/projects/demo"]);
    assert!(matches!(&matrix.entries()[1].1, Reply::Err { error } if error.kind == "invalid-path"));
    assert_eq!(matrix_files(&matrix), [".claude/settings.json", ".codex/config.toml", "AGENTS.md"]);
}

/// AS2 — 두 모양은 `mode` 키로 가른다. 인스턴스 소유 문서는 `mode` 키 자체가 없다.
#[test]
fn file_shape_is_told_by_the_mode_key() {
    let document = read_response(response(vec![unedited_row(), instance_row(), missing_row()]));
    assert!(matches!(&document.files[0], AdapterFile::Channel(file) if file.distance == 1 && file.mode == AdapterMode::Report));
    assert!(matches!(&document.files[1], AdapterFile::Instance(file) if file.status == "unchecked" && file.ownership == "instance"));
    assert!(matches!(&document.files[2], AdapterFile::Channel(file) if file.status.is_none() && file.template_rev.is_none()
                     && file.diff_vs_baseline.is_none() && file.diff_lines.added.is_none()));
    let mut half = unedited_row();
    half.as_object_mut().expect("행").remove("distance");
    let error = serde_json::from_value::<AdapterResponse>(response(vec![half])).expect_err("mode 가 있으면 채널 행이다");
    assert!(error.to_string().contains("missing field `distance`"), "{error}");
}

/// 실제 응답 꼴 — 시험 홈에서 받은 응답(경로만 바꿈)을 읽는다. 갱신 적용의 `steps`·`failed_step` 은 읽지 않고, 오류 응답에
/// 붙은 `steps` 도 오류로 읽는다.
#[test]
fn update_documents_read_measured_shapes() {
    let edited = json!({"path": ".claude/settings.json", "harness": "claude", "mode": "report", "status": "edited",
        "template_rev": "5e54fdf38ed3659003ef12cb528a3178f2e684f9", "diff_lines": {"added": 2, "removed": 1},
        "diff_vs_baseline": "--- .claude/settings.json@5e54fdf3\n+++ .claude/settings.json\n", "diff_vs_latest": "",
        "features": [{"name": "permissions.allow", "project": 44, "latest": 43, "verdict": "differs"}], "distance": 1});
    let unrecorded = json!({"path": ".codex/hooks.json", "harness": "codex", "mode": "managed", "status": "unrecorded",
        "template_rev": null, "diff_lines": {"added": null, "removed": null}, "diff_vs_baseline": null, "diff_vs_latest": "",
        "features": [{"name": "hooks.PostCompact", "project": null, "latest": ".*:.codex/pm_orch_codex.py", "verdict": "missing"},
                     {"name": "hooks.PostCompactX", "project": ".*:.codex/pm_orch_codex.py", "latest": null, "verdict": "retired"}],
        "distance": 2});
    let document = read_response(response(vec![edited, unrecorded, missing_row(), instance_row()]));
    assert_eq!(document.files.len(), 4);
    assert_eq!(document.conf.missing_for_latest, Some(Vec::new()));

    let applied: Reply<CommandResult> = serde_json::from_value(json!({"rc": 0, "stdout": "✓ 1 파일 동기화\n", "stderr": "",
        "steps": [{"name": "RUN1", "rc": 0, "stdout": "✓ 1 파일 동기화\n", "stderr": ""}, {"name": "RUN2", "rc": 0, "stdout": "", "stderr": ""}]}))
        .expect("적용 성공");
    assert!(matches!(applied, Reply::Ok(CommandResult { rc: 0, .. })));
    let failed: Reply<CommandResult> = serde_json::from_value(json!({"rc": 1, "stdout": "", "stderr": "오류: upstream 경로가 …",
        "steps": [{"name": "RUN1", "rc": 1, "stdout": "", "stderr": "오류: upstream 경로가 …"}], "failed_step": "RUN1"}))
        .expect("적용 실패");
    assert!(matches!(failed, Reply::Ok(CommandResult { rc: 1, .. })));
    let timed_out: Reply<CommandResult> = serde_json::from_value(json!({"error": {"kind": "timeout", "message": "900초 안에 응답이 없다",
        "stderr": "", "rc": null}, "steps": [{"name": "RUN1", "rc": null, "stdout": "", "stderr": ""}], "failed_step": "RUN1"}))
        .expect("적용 중 시간 초과");
    assert!(matches!(timed_out, Reply::Err { error } if error.kind == "timeout"));
    let registry: Reply<AdapterMatrixDocument> = serde_json::from_value(json!({"error": {"kind": "invalid-path",
        "message": "등록부가 JSON 이 아니다", "stderr": "", "rc": null}})).expect("등록부 오류");
    assert!(matches!(registry, Reply::Err { .. }));
    let empty: Reply<AdapterMatrixDocument> = serde_json::from_value(json!({})).expect("등록 프로젝트 없음");
    assert!(matches!(empty, Reply::Ok(matrix) if matrix.entries().is_empty()));
}

/// 뒤쪽이 늘 싣는 키는 빠지면 읽기가 실패한다. 판정·방식이 표에 없는 값이거나 기능 값이 스칼라가 아니면 실패한다.
#[test]
fn update_documents_fail_when_an_always_sent_key_is_missing() {
    let base = response(vec![unedited_row(), instance_row()]);
    let mut cases: Vec<(&str, &str)> = ["source", "files", "conf"].iter().map(|key| ("", *key)).collect();
    for key in ["path", "harness", "status", "template_rev", "diff_lines", "diff_vs_baseline", "diff_vs_latest", "features", "distance"] {
        cases.push(("/files/0", key));
    }
    cases.extend([("/files/0/diff_lines", "added"), ("/files/0/diff_lines", "removed")]);
    for key in ["name", "project", "latest", "verdict"] {
        cases.push(("/files/0/features/1", key));
    }
    cases.extend([("/files/1", "path"), ("/files/1", "ownership"), ("/files/1", "status")]);
    for (pointer, key) in cases {
        let mut value = base.clone();
        value.pointer_mut(pointer).and_then(|row| row.as_object_mut()).expect(pointer).remove(key)
            .unwrap_or_else(|| panic!("시험 문서에 {pointer}/{key} 키가 있다"));
        let error = serde_json::from_value::<AdapterResponse>(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{pointer}/{key}: {error}");
    }
    for (pointer, bad) in [("/files/0/features/1/verdict", json!("renamed")), ("/files/0/mode", json!("none")),
                           ("/files/0/features/1/project", json!(["a"]))] {
        let mut value = base.clone();
        *value.pointer_mut(pointer).expect(pointer) = bad;
        serde_json::from_value::<AdapterResponse>(value).expect_err(pointer);
    }
    // 두 모양은 `mode` 키로 가른다 — 채널 행에서 `mode` 가 빠지면 인스턴스 모양의 표지(`ownership`)가 없어 실패한다.
    let mut no_mode = base.clone();
    no_mode.pointer_mut("/files/0").and_then(|row| row.as_object_mut()).expect("행").remove("mode");
    let error = serde_json::from_value::<AdapterResponse>(no_mode).expect_err("mode 없는 채널 행");
    assert!(error.to_string().contains("missing field `ownership`"), "{error}");
}

/// 호출 이름과 인자 순서 — 화면이 부르는 갱신 쪽 여섯 호출.
#[test]
fn update_calls_keep_names_and_argument_order() {
    let path = "/projects/demo".to_string();
    let calls = [Call::UpdatePreview { path: path.clone() }, Call::UpdateApply { path: path.clone() },
                 Call::UpdateCheck { path: path.clone() }, Call::Adapters { path: path.clone() },
                 Call::AdapterAccept { path: path.clone(), relpath: ".codex/config.toml".to_string() }, Call::AdapterMatrix];
    let named: Vec<(&str, Value)> = calls.iter().map(|call| (call.name(), call.args())).collect();
    assert_eq!(named, [("update_preview", json!([path])), ("update_apply", json!([path])), ("update_check", json!([path])),
                       ("adapters", json!([path])), ("adapter_accept", json!([path, ".codex/config.toml"])),
                       ("adapter_matrix", json!([]))]);
}

const RELEASE: &str = "file:///tmp/mirror/rel";
const CURRENT_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const LATEST_COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// 엔진 `update --check --json` 한 줄(엔진 시험 `update_check::` 의 꼴과 같은 키 차례).
fn check_json(state: &str) -> Value {
    let no_release = state == "no-release";
    json!({"schema": 1, "state": state, "release": if no_release { "" } else { RELEASE },
           "current": {"version": "v2.0.0", "commit": CURRENT_COMMIT},
           "latest": if no_release { Value::Null } else { json!({"version": "v2.1.0", "commit": LATEST_COMMIT}) }})
}

fn latest() -> EngineVersion {
    EngineVersion { version: "v2.1.0".to_string(), commit: LATEST_COMMIT.to_string() }
}

fn checked(state: &str) -> CheckEntry {
    CheckEntry { reply: Ok(serde_json::from_value(check_json(state)).expect("확인 문서")), at: 1.0 }
}

fn unchecked() -> CheckEntry {
    let error = BridgeError { kind: "engine".to_string(), message: "pm 이 종료 코드 1 로 끝났다: [중단] x".to_string(),
                              stderr: "[중단] x (curl 종료 코드 37: 없음)\n".to_string(), rc: Some(1) };
    CheckEntry { reply: Err(error), at: 1.0 }
}

/// 엔진 문서 네 갈래를 읽는다. 다섯 키가 늘 있어야 하고(`latest` 는 null 이어도 키가 있다), 모르는 `state` 와 `state`·`latest` 가
/// 어긋난 문서는 읽기 실패다.
#[test]
fn update_check_documents_read_four_states_and_refuse_broken_ones() {
    let read = |value: Value| serde_json::from_value::<UpdateCheckDocument>(value);
    let document = read(check_json("newer")).expect("newer");
    assert_eq!((document.schema, document.release.as_str(), document.current.version.as_str(), document.current.commit.as_str()),
               (1, RELEASE, "v2.0.0", CURRENT_COMMIT));
    assert_eq!(document.outcome, CheckOutcome::Newer(latest()));
    assert_eq!(read(check_json("same")).expect("same").outcome, CheckOutcome::Same(latest()));
    assert_eq!(read(check_json("older")).expect("older").outcome, CheckOutcome::Older(latest()));
    let none = read(check_json("no-release")).expect("no-release");
    assert_eq!((none.outcome, none.release.as_str()), (CheckOutcome::NoRelease, ""));
    for key in ["schema", "state", "release", "current", "latest"] {
        let mut value = check_json("newer");
        value.as_object_mut().expect("객체").remove(key);
        let error = read(value).expect_err(key);
        assert!(error.to_string().contains(&format!("missing field `{key}`")), "{key}: {error}");
    }
    for state in ["unknown", "Newer", "no_release", ""] {
        let mut value = check_json("newer");
        value["state"] = json!(state);
        read(value).expect_err(state);
    }
    let mut no_latest = check_json("newer");
    no_latest["latest"] = Value::Null;
    read(no_latest).expect_err("newer 인데 latest 가 null");
    let mut stray = check_json("no-release");
    stray["latest"] = json!({"version": "v2.1.0", "commit": LATEST_COMMIT});
    read(stray).expect_err("no-release 인데 latest 가 있다");
}

/// 목록 행 배지 — 새 판은 amber 의 갱신 있음(마우스 글은 최신 판과 커밋 12자), 받는 곳 없음과 확인 못 함은 slate. 같음·낮은 최신·확인
/// 전은 배지가 없다. 확인 못 함은 그 행에 현황 오류 배지가 있으면 내지 않는다.
#[test]
fn row_badge_follows_the_engine_state() {
    let badge = |text: &'static str, tone: BadgeTone, title: Option<&str>| Some(CheckBadge { text, tone, title: title.map(str::to_string) });
    assert_eq!(row_check_badge(Some(&checked("newer")), false), badge("갱신 있음 ↑", BadgeTone::Amber, Some("v2.1.0 (89abcdef0123)")));
    assert_eq!(row_check_badge(Some(&checked("newer")), true), badge("갱신 있음 ↑", BadgeTone::Amber, Some("v2.1.0 (89abcdef0123)")));
    assert_eq!(row_check_badge(Some(&checked("no-release")), false), badge("받는 곳 없음", BadgeTone::Slate, None));
    assert_eq!(row_check_badge(Some(&unchecked()), false), badge("갱신 모름", BadgeTone::Slate, Some("[중단] x (curl 종료 코드 37: 없음)\n")));
    assert_eq!(row_check_badge(Some(&unchecked()), true), None);
    for entry in [Some(checked("same")), Some(checked("older")), None] {
        assert_eq!(row_check_badge(entry.as_ref(), false), None, "{entry:?}");
    }
}

/// 갱신 탭 머리 여섯 꼴과 머리글의 최신 판.
#[test]
fn tab_head_and_header_follow_the_engine_state() {
    let head = |latest: &str, badge: Option<(&'static str, BadgeTone)>, failure: Option<&str>| CheckHead {
        latest: latest.to_string(),
        badge: badge.map(|(text, tone)| CheckBadge { text, tone, title: None }),
        failure: failure.map(str::to_string),
    };
    assert_eq!(check_head(None), head("확인 전", None, None));
    assert_eq!(check_head(Some(&checked("newer"))), head("v2.1.0", Some(("갱신 있음 ↑", BadgeTone::Amber)), None));
    assert_eq!(check_head(Some(&checked("same"))), head("v2.1.0", Some(("최신", BadgeTone::Slate)), None));
    assert_eq!(check_head(Some(&checked("older"))), head("v2.1.0", Some(("최신보다 높음", BadgeTone::Slate)), None));
    assert_eq!(check_head(Some(&checked("no-release"))), head("받는 곳 없음(개발 판 고정)", None, None));
    assert_eq!(check_head(Some(&unchecked())),
               head("모름", None, Some("최신 판을 확인하지 못했다 — pm 이 종료 코드 1 로 끝났다: [중단] x")));
    for state in ["newer", "same", "older"] {
        assert_eq!(header_latest(Some(&checked(state))).as_deref(), Some("최신 v2.1.0"), "{state}");
    }
    assert_eq!((header_latest(Some(&checked("no-release"))), header_latest(Some(&unchecked())), header_latest(None)), (None, None, None));
}

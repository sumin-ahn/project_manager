//! 앱 나머지의 판정과 새 호출의 자료형 — 입력 글 공백 빼기, 폴더명, prefix 확인 여부, 등록·해제 뒤 대상, 새 프로젝트 적용의
//! 응답 모양(관리자 뒤쪽에서 받은 실측 응답을 줄인 글), 폴더 고르기·기본값 응답, 호출 다섯의 이름과 인자 순서.

use pm_manager_model::*;
use serde_json::json;

fn project(path: &str) -> Project {
    Project { path: path.to_string(), name: folder_name(path) }
}

/// JS `trim` 과 같은 글자 집합 — 19글자를 Rust `str::trim` 과 맞대 잰 표(설계 5.2절). U+FEFF 는 지우고 U+0085 는 남긴다.
#[test]
fn trim_input_matches_the_javascript_trim_set() {
    let removed = ['\u{9}', '\u{a}', '\u{b}', '\u{c}', '\u{d}', '\u{20}', '\u{a0}', '\u{1680}', '\u{2000}', '\u{200a}', '\u{2028}',
                   '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}'];
    let kept = ['\u{85}', '\u{180e}', '\u{200b}'];
    for character in removed {
        assert_eq!(trim_input(&format!("{character}dm{character}")), "dm", "U+{:04X} 를 지워야 한다", character as u32);
    }
    for character in kept {
        let text = format!("{character}dm{character}");
        assert_eq!(trim_input(&text), text, "U+{:04X} 를 남겨야 한다", character as u32);
    }
    assert_eq!(trim_input("\u{feff} dm \u{feff}"), "dm");
    assert_eq!(trim_input("  a b  "), "a b");
    assert_eq!(trim_input(" \u{3000}\u{feff} "), "");
}

/// 폴더명은 `/`·`\` 둘 다로 나눈 마지막 빈 아닌 조각이다(끝 구분자 무시, 없으면 빈 글) — NewProjectDialog:71.
#[test]
fn folder_name_splits_both_separators() {
    assert_eq!(folder_name("/projects/new-thing"), "new-thing");
    assert_eq!(folder_name("C:\\work\\pay"), "pay");
    assert_eq!(folder_name("/home/me/pay/"), "pay");
    assert_eq!(folder_name("homes/C"), "C");
    assert_eq!(folder_name("/"), "");
    assert_eq!(folder_name(""), "");
}

/// 확인 대화는 공백을 뺀 prefix 가 있을 때만 연다 — 공백·U+FEFF 뿐이면 묻지 않는다(NewProjectDialog:131).
#[test]
fn asks_prefix_uses_the_javascript_trim_set() {
    assert!(asks_prefix("pay"));
    assert!(asks_prefix(" pay "));
    assert!(!asks_prefix(""));
    assert!(!asks_prefix("   "));
    assert!(!asks_prefix("\u{feff}\u{3000}"));
    assert!(asks_prefix("\u{85}"));
}

/// 등록 뒤 새로 읽을 행은 등록부가 돌려준 표기다 — 고른 표기(`link-to-fresh/`)가 아니라 풀린 경로(App:133).
#[test]
fn new_rows_are_registry_paths_not_in_the_old_list() {
    let before = [project("/projects/demo")];
    let after = [project("/projects/demo"), project("/projects/fresh")];
    assert_eq!(new_rows(&before, &after), ["/projects/fresh"]);
    // 이미 등록된 폴더를 다시 고르면 새 행이 없다(App:153).
    assert!(new_rows(&after, &after).is_empty());
    assert_eq!(new_rows(&[], &after), ["/projects/demo", "/projects/fresh"]);
}

/// 해제한 것이 고른 것이면 남은 첫 행(없으면 None), 다른 것이면 그대로, 고른 것이 없으면 None 그대로.
#[test]
fn selected_after_remove_moves_only_when_the_selection_is_removed() {
    let remaining = [project("/projects/other"), project("/projects/third")];
    assert_eq!(selected_after_remove(Some("/projects/demo"), "/projects/demo", &remaining).as_deref(), Some("/projects/other"));
    assert_eq!(selected_after_remove(Some("/projects/demo"), "/projects/demo", &[]), None);
    assert_eq!(selected_after_remove(Some("/projects/other"), "/projects/demo", &remaining).as_deref(), Some("/projects/other"));
    assert_eq!(selected_after_remove(None, "/projects/demo", &remaining), None);
}

/// 실측 응답 다섯 모양 — 부르기 전 거부(단계 키 없음), 띄우기 실패(오류와 단계), 성공(단계 셋과 경로), 같은 폴더 다시
/// 적용(ok 거짓, 경로 null, 단계 하나) (NewProjectDialog:177).
#[test]
fn apply_reply_reads_the_measured_shapes() {
    let refused: ApplyReply = serde_json::from_value(json!({"error": {"kind": "invalid-path",
        "message": "upstream 이 비어 있다 — 이 값이 그 프로젝트의 갱신 경로다.", "stderr": "", "rc": 2}})).expect("거부");
    let refused = refused.into_result().expect_err("거부는 실패 쪽");
    assert_eq!((refused.error.kind.as_str(), refused.error.rc, refused.steps.len()), ("invalid-path", Some(2), 0));

    let spawn_failed: ApplyReply = serde_json::from_value(json!({"error": {"kind": "timeout", "message": "응답 없음",
        "stderr": "", "rc": null}, "steps": [{"name": "import", "rc": 0, "stdout": "✓", "stderr": ""}]})).expect("띄우기 실패");
    let spawn_failed = spawn_failed.into_result().expect_err("띄우기 실패는 실패 쪽");
    assert_eq!((spawn_failed.error.rc, spawn_failed.steps.len(), spawn_failed.steps[0].name.as_str()), (None, 1, "import"));

    let done: ApplyReply = serde_json::from_value(json!({"steps": [
        {"name": "import", "rc": 0, "stdout": "[pm_import] --new /w/homes/C", "stderr": "  ⚠ 이 홈은 아직 작업 폴더가 없다"},
        {"name": "init", "rc": 0, "stdout": "✓ local.conf", "stderr": ""},
        {"name": "register", "rc": 0, "stdout": "등록부에 추가: /w/homes/C", "stderr": ""}], "ok": true, "path": "/w/homes/C"}))
        .expect("성공");
    let done = done.into_result().expect("성공은 결과 쪽");
    assert_eq!(done.steps.iter().map(|step| step.name.as_str()).collect::<Vec<_>>(), ["import", "init", "register"]);
    assert_eq!((done.ok, done.path.as_deref()), (true, Some("/w/homes/C")));

    let again: ApplyReply = serde_json::from_value(json!({"steps": [{"name": "import", "rc": 1, "stdout": "",
        "stderr": "오류: --new 대상이 비어있지 않습니다: /w/homes/C."}], "ok": false, "path": null})).expect("다시 적용");
    let again = again.into_result().expect("다시 적용은 결과 쪽");
    assert_eq!((again.ok, again.path, again.steps.len(), again.steps[0].rc), (false, None, 1, 1));
}

/// 늘 오는 칸이 빠진 적용 응답은 읽기가 실패한다 — 경로 키(값은 null 일 수 있음), ok, 단계 칸, 오류의 rc 키.
#[test]
fn apply_reply_refuses_documents_missing_an_always_sent_key() {
    for document in [json!({"steps": [], "ok": true}), json!({"steps": [], "path": null}), json!({"ok": true, "path": null}),
                     json!({"steps": [{"name": "import", "rc": 0, "stdout": ""}], "ok": true, "path": null}),
                     json!({"error": {"kind": "invalid-path", "message": "m", "stderr": ""}})] {
        assert!(serde_json::from_value::<ApplyReply>(document.clone()).is_err(), "{document}");
    }
}

/// 창의 폴더 고르기 — 취소는 null, 고르면 글. 경로 키가 빠지면 읽기가 실패한다.
#[test]
fn picked_folder_reads_null_and_refuses_a_missing_key() {
    let cancelled: PickedFolder = serde_json::from_value(json!({"path": null})).expect("취소");
    assert_eq!(cancelled.path, None);
    let picked: PickedFolder = serde_json::from_value(json!({"path": "/projects/pay"})).expect("고름");
    assert_eq!(picked.path.as_deref(), Some("/projects/pay"));
    assert!(serde_json::from_value::<PickedFolder>(json!({})).is_err());
    // 브라우저 손님에게는 뒤쪽이 거절한다(실측 `not-allowed`, rc 2).
    let refused: Reply<PickedFolder> = serde_json::from_value(json!({"error": {"kind": "not-allowed",
        "message": "폴더 고르기 대화상자는 창에서만 열린다 — 브라우저에서는 경로를 직접 입력하라.", "stderr": "", "rc": 2}}))
        .expect("거절");
    assert_eq!(refused.into_result().expect_err("거절").kind, "not-allowed");
}

/// 대화의 기본값 — 하네스 목록과 각인 upstream(없으면 빈 글, 실측). 두 키 모두 늘 온다.
#[test]
fn apply_defaults_reads_both_keys_and_refuses_a_missing_one() {
    let defaults: ApplyDefaults = serde_json::from_value(json!({"harnesses": ["claude", "opencode", "codex"], "upstream": ""}))
        .expect("기본값");
    assert_eq!((defaults.harnesses.len(), defaults.upstream.as_str()), (3, ""));
    assert!(serde_json::from_value::<ApplyDefaults>(json!({"harnesses": []})).is_err());
    assert!(serde_json::from_value::<ApplyDefaults>(json!({"upstream": ""})).is_err());
}

/// 등록·해제 응답은 목록 하나이고, 없는 경로 등록은 rc 없는 오류다(실측).
#[test]
fn add_and_remove_replies_read_the_list_or_the_error() {
    let removed: Reply<ProjectsResponse> = serde_json::from_value(json!({"projects": [{"path": "/w/homes/A", "name": "A"}]}))
        .expect("해제");
    assert_eq!(removed.into_result().expect("목록").projects, [Project { path: "/w/homes/A".to_string(), name: "A".to_string() }]);
    let missing: Reply<ProjectsResponse> = serde_json::from_value(json!({"error": {"kind": "invalid-path",
        "message": "PM 홈이 아니다 (.project_manager/ 없음): /w/nothing-here", "stderr": "", "rc": null}})).expect("없는 경로");
    let missing = missing.into_result().expect_err("없는 경로는 오류");
    assert_eq!((missing.kind.as_str(), missing.rc), ("invalid-path", None));
}

/// 호출 다섯의 이름 — Python 뒤쪽 이름 그대로.
#[test]
fn new_calls_use_the_backend_names() {
    let path = "/p".to_string();
    let names: Vec<&str> = [Call::AddProject { path: path.clone() }, Call::RemoveProject { path }, Call::PickFolder,
                            Call::ApplyDefaults, Call::ApplyNew(NewProject::default())].iter().map(Call::name).collect();
    assert_eq!(names, ["add_project", "remove_project", "pick_folder", "apply_defaults", "apply_new"]);
}

/// 등록·해제는 `[path]`, 폴더 고르기와 기본값은 `[]` 다.
#[test]
fn registry_and_folder_calls_send_their_arguments_in_order() {
    assert_eq!(Call::AddProject { path: "homes/B/".to_string() }.args(), json!(["homes/B/"]));
    assert_eq!(Call::RemoveProject { path: "/w/homes/B".to_string() }.args(), json!(["/w/homes/B"]));
    assert_eq!(Call::PickFolder.args(), json!([]));
    assert_eq!(Call::ApplyDefaults.args(), json!([]));
}

/// 적용 인자 여덟의 순서는 뒤쪽 `apply_new(dest, harness, name, prefix, area, owner, upstream, prefix_ack)` 그대로다.
#[test]
fn apply_new_sends_eight_arguments_in_the_backend_order() {
    let project = NewProject { dest: "/projects/new-thing".to_string(), harness: "claude".to_string(), name: "new-thing".to_string(),
                               prefix: "pay".to_string(), area: "결제".to_string(), owner: "me".to_string(),
                               upstream: "git@x/pm.git".to_string(), prefix_ack: "pay".to_string() };
    assert_eq!(Call::ApplyNew(project).args(),
               json!(["/projects/new-thing", "claude", "new-thing", "pay", "결제", "me", "git@x/pm.git", "pay"]));
}

/// 화면이 부르는 이름은 스물이고 서로 다르다(`upstream_show` 는 부르지 않는다).
#[test]
fn the_screen_calls_twenty_distinct_names() {
    let path = || "/p".to_string();
    let calls = [Call::ListProjects, Call::Status { path: path(), with_board: false, with_adapters: false, with_remote: false },
                 Call::LatestTags, Call::Run { path: path(), argv: Vec::new() }, Call::ConfKeys { path: path() },
                 Call::ConfValues { path: path() }, Call::ConfSave { path: path(), updates: Edits::default() },
                 Call::ConfReset { path: path(), key: path() }, Call::DelegateModels { path: path(), harness: path() },
                 Call::UpstreamSet { path: path(), value: path() }, Call::UpdatePreview { path: path() },
                 Call::UpdateApply { path: path() }, Call::Adapters { path: path() },
                 Call::AdapterAccept { path: path(), relpath: path() }, Call::AdapterMatrix, Call::AddProject { path: path() },
                 Call::RemoveProject { path: path() }, Call::PickFolder, Call::ApplyDefaults, Call::ApplyNew(NewProject::default())];
    let names: std::collections::BTreeSet<&str> = calls.iter().map(Call::name).collect();
    assert_eq!(names.len(), 20);
    assert!(!names.contains("upstream_show"));
}

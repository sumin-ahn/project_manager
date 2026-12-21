//! `pm principles judge-recall` 명령 시험(T-1146 설계 5장, P1·PM 확인 3).
//!
//! 시험 홈에 저장소의 출하 레지스트리를 두고 언제나 `--home <임시 홈>` 으로 프로세스 안에서 돌린다. 결과는 기계 출력 한 줄 JSON 이고,
//! 일치한 키는 그 세션의 seen 기록(`.local/principle-recall/<세션 키>.json`)에 합친다.

use crate::logadr_support;

use logadr_support::*;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;

const REGISTRY: &str = ".project_manager/wiki/pm_principles.md";
const SEEN_DIR: &str = ".project_manager/.local/principle-recall";
const EMPTY: &str = "{\"count\": 0, \"keys\": [], \"text\": \"\"}\n";

fn principles_home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join(".project_manager").join("wiki").join("pm_principles.md");
    h.write(REGISTRY, &std::fs::read_to_string(shipped).unwrap());
    h
}

fn judge(h: &LHome, on: &str, text: &str, session: &str) -> JValue {
    let run = h.ok(&["principles", "judge-recall", "--on", on, "--text", text, "--session", session]);
    assert!(run.err.is_empty() && run.out.matches('\n').count() == 1, "{run:?}");
    loads(run.out.trim_end()).unwrap()
}

fn keys(value: &JValue) -> Vec<String> {
    match value.get("keys") {
        Some(JValue::Arr(items)) => items.iter().map(|item| item.as_str().unwrap().to_string()).collect(),
        other => panic!("{other:?}"),
    }
}

/// 세션의 seen 기록에 든 키.
fn seen_keys(h: &LHome, session: &str) -> Vec<String> {
    match loads(&h.read(&format!("{SEEN_DIR}/{session}.json"))).unwrap() {
        JValue::Arr(items) => items.iter().map(|item| item.as_str().unwrap().to_string()).collect(),
        other => panic!("{other:?}"),
    }
}

fn count(value: &JValue) -> i128 {
    value.get("count").and_then(JValue::as_int).unwrap()
}

/// 일치가 없으면 빈 결과 JSON 한 줄(빈 출력이 아니다)이고 seen 기록을 쓰지 않는다. `--text`·`--session` 기본값도 같다.
#[test]
fn judge_recall_without_match_prints_empty_result() {
    let h = principles_home("pr-empty");
    let before = h.tree();
    let run = h.ok(&["principles", "judge-recall", "--on", "prompt", "--text", "안녕", "--session", "s"]);
    assert_eq!(run.out, EMPTY);
    assert_eq!(h.ok(&["principles", "judge-recall", "--on", "shell"]).out, EMPTY);
    assert_eq!(h.tree(), before);
}

/// shell 일치는 키와 글을 내고 seen 기록에 합친다. 같은 세션 두 번째는 빈 결과, 다른 세션은 다시 낸다.
#[test]
fn judge_recall_shell_match_records_seen_and_dedups() {
    let h = principles_home("pr-shell");
    let first = judge(&h, "shell", "git push --force-with-lease", "ses-1");
    assert!(count(&first) >= 1, "{first:?}");
    assert!(first.get("text").and_then(JValue::as_str).unwrap().starts_with("[principle-recall]"), "{first:?}");
    let seen = h.read(&format!("{SEEN_DIR}/ses-1.json"));
    assert!(!seen.ends_with('\n') && seen.starts_with('['));
    let recorded = seen_keys(&h, "ses-1");
    assert_eq!(recorded, keys(&first));
    assert_eq!(judge(&h, "shell", "git push --force-with-lease", "ses-1").get("count").and_then(JValue::as_int), Some(0));
    assert_eq!(keys(&judge(&h, "shell", "git push --force-with-lease", "ses-2")), keys(&first));
}

/// 출하 레지스트리의 shell 태그는 `pm` 실행 파일 꼴(`pm board new X`)을 잡고, 옛 Python 도구 꼴은 잡지 않는다(6장).
#[test]
fn judge_recall_shell_tags_follow_the_pm_program() {
    let h = principles_home("pr-pm-tag");
    let program = judge(&h, "shell", "pm board new X", "ses-t1");
    assert!(count(&program) >= 1, "{program:?}");
    let python_tool = judge(&h, "shell", "python3 .project_manager/tools/board.py new X", "ses-t2");
    assert_eq!(count(&python_tool), 0, "{python_tool:?}");
}

/// edit·delegate 일치도 키를 기록에 합친다(앞 키를 지우지 않는다).
#[test]
fn judge_recall_edit_and_delegate_merge_into_seen() {
    let h = principles_home("pr-merge");
    let edit = judge(&h, "edit", "tests/test_x.py", "ses-m");
    let delegate = judge(&h, "delegate", "architect", "ses-m");
    assert!(count(&edit) >= 1 && count(&delegate) >= 1, "{edit:?} {delegate:?}");
    let seen = seen_keys(&h, "ses-m");
    assert!(keys(&edit).iter().chain(&keys(&delegate)).all(|key| seen.contains(key)), "{seen:?}");
}

/// 모르는 `--on`(read 포함)·빠진 `--on` 은 2, 쓰기 없음.
#[test]
fn judge_recall_unknown_on_is_usage_error() {
    let h = principles_home("pr-on");
    let before = h.tree();
    for args in [&["principles", "judge-recall", "--on", "read", "--text", "x"][..], &["principles", "judge-recall"], &["principles", "judge-recall", "--on", "READ"]] {
        assert_usage_error(&h.run(args));
    }
    assert_eq!(h.tree(), before);
}

/// `count` 하위 명령과 `--root` 는 없다(P1·PM 확인 3) — 2.
#[test]
fn judge_recall_has_no_count_or_root() {
    let h = principles_home("pr-count");
    let root = h.root.to_string_lossy().into_owned();
    for args in [&["principles", "count"][..], &["principles"], &["principles", "judge-recall", "--root", &root, "--on", "shell"]] {
        assert_usage_error(&h.run(args));
    }
}

/// 깨진 seen 기록은 빈 집합이 아니라 엔진 오류 1(다른 동작 12), 표준 출력 없음.
#[test]
fn judge_recall_broken_seen_record_is_engine_error() {
    let h = principles_home("pr-broken");
    h.write(&format!("{SEEN_DIR}/ses-b.json"), "{not json");
    let run = h.run(&["principles", "judge-recall", "--on", "shell", "--text", "git push --force", "--session", "ses-b"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("원칙 recall 기록 손상"), "{run:?}");
    assert_eq!(h.read(&format!("{SEEN_DIR}/ses-b.json")), "{not json");
}

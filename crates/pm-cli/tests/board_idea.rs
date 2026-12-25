//! idea 명령 — `idea list`·`new`·`promote`·`kill` (Python `test_board_tags_typesafe.py` 의 `cmd_idea_list_*` 둘과 명령 사례).

use crate::common;

use common::{dump, load, map, s, seq, Home};
use pm_pycompat::pyyaml::Value;

/// 오늘(UTC, 시험 환경의 `TZ=UTC`) — 실행 파일은 실제 시계를 쓴다.
fn today() -> String {
    common::today_utc()
}

fn ideas(home: &Home) -> std::path::PathBuf {
    home.pm_dir().join("wiki").join("ideas")
}

fn seed_idea(home: &Home, iid: &str, status: &str, title: Value, tags: Value) -> std::path::PathBuf {
    let path = ideas(home).join(status).join(format!("{iid}-x.md"));
    let fm = map(vec![("id", s(iid)), ("title", title), ("status", s(status)), ("tags", tags)]);
    dump(&path, &fm, "\n본문\n");
    path
}

fn pm(home: &Home, args: &[&str]) -> common::Run {
    home.pm(args)
}

/// `test_cmd_idea_list_numeric_tags_no_crash` — 수 태그는 글로 바꿔 잇는다.
#[test]
fn cmd_idea_list_numeric_tags_no_crash() {
    let home = Home::inline("idea-num", None);
    seed_idea(&home, "0001", "open", s("제목"), Value::Seq(vec![Value::Int(2026), s("cleanup")]));
    let run = pm(&home, &["idea", "list"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("2026,cleanup"), "{}", run.out);
}

/// `test_cmd_idea_list_tag_filter_matches_numeric` — `--tag 2026` 이 수 태그와 맞는다.
#[test]
fn cmd_idea_list_tag_filter_matches_numeric() {
    let home = Home::inline("idea-tag", None);
    seed_idea(&home, "0002", "open", s("수"), Value::Seq(vec![Value::Int(2026)]));
    seed_idea(&home, "0003", "open", s("글"), seq(&["x"]));
    let run = pm(&home, &["idea", "list", "--tag", "2026"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("0002") && !run.out.contains("0003"), "{}", run.out);
}

/// 목록 줄 꼴 — 첫 줄 대상 저장소, 상태 폴더 순, 제목 60글자 자르기, idea 가 없으면 `(no ideas)`.
#[test]
fn idea_list_lines_and_empty() {
    let home = Home::inline("idea-lines", None);
    let empty = pm(&home, &["idea", "list"]);
    assert_eq!(empty.code, 0);
    assert_eq!(empty.out.lines().nth(1), Some("(no ideas)"), "{}", empty.out);
    seed_idea(&home, "0002", "killed", s("죽은"), seq(&[]));
    seed_idea(&home, "0001", "open", s(&"가".repeat(61)), seq(&["a", "b"]));
    let run = pm(&home, &["idea", "list"]);
    let lines: Vec<&str> = run.out.lines().skip(1).collect();
    assert_eq!(lines, [format!("  [open    ] 0001   {}  a,b", "가".repeat(60)), format!("  [killed  ] 0002   죽은{}  ", " ".repeat(58))]);
    let open = pm(&home, &["idea", "list", "--status", "open"]);
    assert_eq!(open.out.lines().count(), 2, "{}", open.out);
}

/// 다른 동작 15 — 글이 아닌 제목은 파일·칸·형 이름을 말하는 엔진 오류 1(앞 줄은 이미 나갔다), 없음·빈 값은 빈 제목.
/// Python 은 값 꼴마다 다른 traceback(int `'int' object is not subscriptable`, dict `KeyError: slice(None, 60, None)`)으로 1.
#[test]
fn idea_list_non_text_title_is_engine_error() {
    let cases = [(Value::Int(123), "int"), (seq(&["a"]), "list"), (map(vec![("a", s("b"))]), "dict"), (Value::Bool(true), "bool")];
    for (value, type_name) in cases {
        let home = Home::inline("idea-title", None);
        seed_idea(&home, "0001", "open", Value::Null, seq(&[]));
        seed_idea(&home, "0002", "open", value, seq(&[]));
        let run = pm(&home, &["idea", "list"]);
        assert_eq!(run.code, 1);
        assert!(run.out.contains("  [open    ] 0001"), "{}", run.out);
        let path = rel(&home, &ideas(&home).join("open").join("0002-x.md"));
        assert_eq!(run.err, format!("[엔진 오류] 형식 오류: idea 머리말 title 이 글이 아닙니다 — {path} ({type_name})\n"));
    }
}

/// `idea new` — 다음 번호, 머리말 순서, 글, 오늘 날짜. 글이 없으면 만들지 않는다.
#[test]
fn idea_new_writes_numbered_file() {
    let home = Home::inline("idea-new", None);
    seed_idea(&home, "0007", "killed", s("앞"), seq(&[]));
    for args in [&["idea", "new", "새 생각"][..], &["idea", "new", "새 생각", " \n"]] {
        let refused = pm(&home, args);
        assert_eq!((refused.code, refused.err.as_str()), (1, "멈춤: 글이 없다. 적을 것: 무엇을 하려는가, 왜 끌리는가, 정하지 못한 것\n"), "{args:?}");
    }
    assert!(!ideas(&home).join("open").exists(), "거절은 파일을 만들지 않는다");
    let run = pm(&home, &["idea", "new", "새 생각", "쿠폰을 나눠 준다.\r\n기준은 모른다.", "--tag", "x,y"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let path = ideas(&home).join("open").join("0008-새-생각.md");
    assert_eq!(run.out, format!("created idea 0008 ({}) (원격이 없어 커밋까지)\n", rel(&home, &path)));
    let (fm, body) = load(&path);
    let keys: Vec<String> = match &fm {
        Value::Map(entries) => entries.iter().map(|(k, _)| k.as_str().unwrap().to_string()).collect(),
        _ => panic!(),
    };
    assert_eq!(keys, ["id", "title", "created", "updated", "type", "status", "tags"]);
    assert_eq!(fm.get("created"), Some(&s(&today())));
    assert_eq!(fm.get("tags"), Some(&seq(&["x", "y"])));
    assert_eq!(body, "\n# Idea-0008 — 새 생각\n\n쿠폰을 나눠 준다.\n기준은 모른다.\n");
}

fn rel(home: &Home, path: &std::path::Path) -> String {
    pm_infra::paths::display(path.strip_prefix(&home.root).unwrap())
}

/// `idea promote`·`kill` — open 에서만 옮기고 머리말 `status`·`updated` 를 맞춘다. 없으면 2, open 이 아니면 1.
#[test]
fn idea_transitions_only_from_open() {
    let home = Home::inline("idea-move", None);
    seed_idea(&home, "0001", "open", s("하나"), seq(&[]));
    let run = pm(&home, &["idea", "promote", "0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let moved = ideas(&home).join("promoted").join("0001-x.md");
    assert_eq!(run.out, format!("promoted idea 0001 ({}) (원격이 없어 커밋까지)\n", rel(&home, &moved)));
    let (fm, _) = load(&moved);
    assert_eq!((fm.get("status"), fm.get("updated")), (Some(&s("promoted")), Some(&s(&today()))));
    let again = pm(&home, &["idea", "kill", "0001"]);
    assert_eq!((again.code, again.err.as_str()), (1, "cannot kill idea 0001: currently in promoted/\n"));
    let missing = pm(&home, &["idea", "kill", "9999"]);
    assert_eq!((missing.code, missing.err.as_str()), (2, "idea not found: 9999\n"));
}

/// 숫자 태그가 아닌 글 태그로도 거르고(open 아닌 상태 폴더 포함), 맞는 것이 없으면 `(no ideas)`.
#[test]
fn idea_list_filters_combine_status_and_tag() {
    let home = Home::inline("idea-filter", None);
    seed_idea(&home, "0001", "open", s("a"), seq(&["x"]));
    seed_idea(&home, "0002", "killed", s("b"), seq(&["x"]));
    let run = pm(&home, &["idea", "list", "--status", "killed", "--tag", "x"]);
    assert_eq!(run.out.lines().skip(1).collect::<Vec<_>>(), ["  [killed  ] 0002   b".to_string() + &" ".repeat(59) + "  x"]);
    let none = pm(&home, &["idea", "list", "--tag", "없음"]);
    assert_eq!(none.out.lines().nth(1), Some("(no ideas)"));
}

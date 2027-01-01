//! 적은 log 항목을 고치고 지우는 `pm log edit`, `pm log discard`(T-1212).

use crate::board_edit::commands;
use crate::common::preview_then;
use crate::logadr_support::{LHome, LOG_HEADER};
use crate::session_support::shell_words;

const LOG: &str = ".project_manager/wiki/log/current.md";
const SLICE: &str = ".project_manager/wiki/log/archive/0001-2026-10-01_to_2026-10-02.md";
const ENTRIES: [&str; 4] = [
    "## [2026-12-01] note | (task:main) — 시험 결과\n\n세 번 실패\n\n| 때 | 수 |\n|---|---|\n| 아침 | 둘 |\n\n",
    "## [2026-12-02] handoff | PM 3차 (task:main) → 다음 PM 세션\n\n- 이어서 한다\n\n",
    "## [2026-12-03] note | 다시 확인\n\n세 번 실패\n```\npm x\n```\n\n",
    "## [2026-12-04] fix | 끝\n\n고쳤다\n",
];

fn home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.set_log(&format!("{LOG_HEADER}{}", ENTRIES.concat()));
    h.write(SLICE, "# Log archive 0001\n\n> 수정 금지.\n\n## [2026-10-01] note | 옛 일\n\n보관한 글\n\n## [2026-10-02] note | 옛 일 둘\n\n다른 글\n");
    h.commit("log");
    h.with_remote();
    h
}

fn done(h: &LHome, args: &[&str]) -> String {
    let run = preview_then(|args| h.run(args), args);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{args:?} {run:?}");
    assert_eq!((h.on_remote(LOG), h.on_remote(SLICE)), (h.log(), h.read(SLICE)));
    run.out
}

fn refused(h: &LHome, args: &[&str]) -> String {
    let before = h.documents();
    let run = preview_then(|args| h.run(args), args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?} {run:?}");
    assert_eq!(h.documents(), before, "{args:?}");
    run.err
}

/// 표의 칸, 코드 블록, 여러 줄, 머리의 제목, 줄 끝이 \r\n 인 파일에서 그 글만 바뀐다. `current.md` 에 없으면 보관한 파일에서 찾는다.
#[test]
fn one_text_is_changed_and_nothing_else() {
    let h = home("log-edit");
    let mut want = h.log();
    for (old, new, line) in [
        ("| 아침 | 둘 |", "| 아침 | 셋 |", "log 2026-12-01 note 글: | 아침 | 둘 | → | 아침 | 셋 | (11행)"),
        ("세 번 실패\n```\npm x\n", "두 번 실패\n```\npm y\n", "log 2026-12-03 note 글: 세 번 실패 ``` pm x → 두 번 실패 ``` pm y (19행)"),
        ("다시 확인", "다시 본 것", "log 2026-12-03 note 글: 다시 확인 → 다시 본 것 (17행)"),
        ("- 이어서 한다", "- 이어서 하지 않는다", "log 2026-12-02 handoff 글: - 이어서 한다 → - 이어서 하지 않는다 (15행)"),
    ] {
        let out = done(&h, &["log", "edit", old, new]);
        assert!(out.starts_with(&format!("바꾼 것\n  {line}\n되돌리기: `pm undo ")), "{out}");
        want = want.replacen(old, new, 1);
        assert_eq!(h.log(), want);
    }
    assert!(done(&h, &["log", "edit", "보관한 글", "고친 글"]).contains("보관한 파일: 0001-2026-10-01_to_2026-10-02.md"));
    assert!(h.read(SLICE).contains("고친 글"));
    assert_eq!(done(&h, &["log", "edit", "고쳤다", "고쳤다"]), "바꿀 것이 없다\n");

    h.set_log(&want.replace('\n', "\r\n"));
    h.commit("crlf");
    done(&h, &["log", "edit", "끝\n\n고쳤다", "끝\n\n다 고쳤다"]);
    assert_eq!(h.log(), want.replace("고쳤다", "다 고쳤다").replace('\n', "\r\n"));
}

/// 여럿이거나 없거나, 항목의 꼴과 인계의 차수가 깨지면 그대로 둔다.
#[test]
fn a_text_that_breaks_the_log_is_refused() {
    let h = home("log-refuse");
    for args in [&["log", "edit", "세 번 실패", "두 번 실패"][..], &["log", "discard", "세 번 실패", "--reason", "x"]] {
        let said = refused(&h, args);
        assert!(said.contains("그 글이 current.md 의 2곳에 있다.") && said.contains("\n  2026-12-01 note | (task:main) — 시험 결과 (7행)\n  2026-12-03 note | 다시 확인 (19행)\n"), "{said}");
    }
    assert!(refused(&h, &["log", "edit", "시간순 기록", "x"]).contains("항목에 없다"), "파일 머리의 설명은 항목이 아니다");
    assert!(refused(&h, &["log", "edit", "고쳤다", "고쳤다\n## [2027-01-01] note | 새 항목"]).contains("둘로 나눈다"));
    assert!(refused(&h, &["log", "edit", "] fix | 끝", "] 끝"]).contains("머리는"));
    assert!(refused(&h, &["log", "edit", "PM 3차", "PM 4차"]).contains("차수와 task 는 바꾸지 않는다"));
    for args in [&["log", "edit", "```\n\n## [2026-12-04] fix", "x"][..], &["log", "discard", "```\n\n## [2026-12-04] fix", "--reason", "x"]] {
        assert!(refused(&h, args).contains("두 항목에 걸친다"));
    }
    let said = refused(&h, &["log", "edit", "고쳤다", ""]);
    assert_eq!(commands(&said), ["pm log discard '고쳤다' --reason '<까닭>'"]);
    assert_eq!((h.run(&["log", "edit", "고쳤다"]).code, h.run(&["log", "discard", "고쳤다"]).code), (2, 2));
}

/// 그 글이 든 항목 하나만 없어진다. 앞뒤의 항목과 파일 머리는 그대로다.
#[test]
fn one_entry_is_discarded() {
    let h = home("log-discard");
    let out = done(&h, &["log", "discard", "| 아침 | 둘 |", "--reason", "다른 일의 기록"]);
    assert!(out.starts_with("바꾼 것\n  log 2026-12-01 note 지움: (task:main) — 시험 결과\n되돌리기: "), "{out}");
    assert_eq!(h.log(), format!("{LOG_HEADER}{}", ENTRIES[1..].concat()));
    done(&h, &["log", "discard", "고쳤다", "--reason", "두 번 적음"]);
    assert_eq!(h.log(), format!("{LOG_HEADER}{}{}", ENTRIES[1], ENTRIES[2].strip_suffix('\n').unwrap()));
    assert!(done(&h, &["log", "discard", "이어서 한다", "--reason", "x"]).contains("알릴 것\n  인계 항목이다."));
    // 보인 명령은 `-` 로 시작하는 까닭도 그대로 된다.
    let shown = commands(&h.ok(&["log", "discard", "보관한 글", "--reason=-잘못", "--dry-run"]).out).pop().unwrap();
    h.ok(&shell_words(&shown)[1..].iter().map(String::as_str).collect::<Vec<_>>());
    assert!(h.read(SLICE).ends_with("> 수정 금지.\n\n## [2026-10-02] note | 옛 일 둘\n\n다른 글\n"));
    let recent = h.ok(&["undo"]).out;
    assert!(recent.contains("  log discard 2026-12-04 fix: 끝 (두 번 적음)\n"), "{recent}");
}

/// 그 사이 다른 세션이 더한 항목은 고치고 지우고 되돌려도 남는다. 원격이 거절하면 그대로다.
#[test]
fn entries_appended_meanwhile_stay() {
    let h = home("log-race");
    let theirs = "\n## [2026-12-05] note | 남의 것\n\n남의 글\n";
    h.other_clone_writes(LOG, &format!("{}{theirs}", h.log()));
    let edited = h.ok(&["log", "edit", "고쳤다", "다 고쳤다"]).out;
    let want = format!("{LOG_HEADER}{}{theirs}", ENTRIES.concat());
    assert_eq!(h.log(), want.replace("고쳤다", "다 고쳤다"));
    h.ok(&["log", "add", "note", "또 하나", "내 글"]);
    let undo = commands(&edited).pop().unwrap();
    h.ok(&undo.split(' ').skip(1).collect::<Vec<_>>());
    assert!(h.log().starts_with(&want) && h.log().ends_with("] note | 또 하나\n\n내 글\n"), "{}", h.log());
    let bare = h.tmp.0.join("remote.git");
    let before = h.documents();
    std::fs::rename(&bare, h.tmp.0.join("away.git")).unwrap();
    assert_eq!((h.run(&["log", "discard", "고쳤다", "--reason", "x"]).code, h.documents()), (1, before));
}

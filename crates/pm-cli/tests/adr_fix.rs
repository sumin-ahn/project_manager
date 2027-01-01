//! 올린 결정 기록을 고치고 물리는 `pm adr edit`, `pm adr discard`(T-1212).

use crate::board_edit::commands;
use crate::common::{preview_then, Run};
use crate::logadr_support::{LHome, LOG_HEADER};
use crate::session_support::{self, shell_words, SessionLab, PM_SESSION};

const DEC: &str = ".project_manager/wiki/decisions";
const LOG: &str = ".project_manager/wiki/log/current.md";
/// 표 둘만 있는 출하 꼴의 색인. 0003 이 0001 의 한 부분을 바꿨다.
pub const INDEX: &str = "# Decisions\n\n## Accepted (live)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| [0002](0002-second.md) | 둘째 | 2026-12-01 | a |\n| [0003](0003-third.md) | 셋째 | 2026-12-01 | a |\n\n## Amended (유효)\n\n| # | Title | amended_by | 무엇이 바뀌었나 |\n|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | [[ADR-0003]] | 요약 3 |\n\n## 절차\n";

pub fn record(number: u64, title: &str, more: &str, decision: &str) -> String {
    format!("---\ntitle: {title}\ncreated: 2026-12-01\nupdated: 2026-12-01\nauthor: u/main\ntype: decision\n{more}related: []\ntags: [a]\n---\n\n# ADR-{number:04} — {title}\n\n> 요약 {number}\n\n## Context\n| 때 | 값 |\n|---|---|\n| 옛 | 한 시간 |\n\n## Decision\n{decision}\n\n## Consequences\n```\n한 시간마다\n```\n\n## References\n없음\n")
}

fn dec(name: &str) -> String {
    format!("{DEC}/{name}")
}

/// 기록 셋과 원격이 있는 홈. 0003 이 0001 을 바꿨다.
pub fn home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.write(&dec("README.md"), INDEX);
    h.write(&dec("0001-first.md"), &record(1, "첫 결정", "status: amended\namended_by: [ADR-0003]\nscope: mission\n", "새벽에 지운다."));
    h.write(&dec("0002-second.md"), &record(2, "둘째", "status: accepted\nscope: internal-process\n", "한 번에 지운다."));
    h.write(&dec("0003-third.md"), &record(3, "셋째", "status: accepted\nscope: internal-process\namends: [ADR-0001]\n", "쿠폰은 매일 지운다.\n두 번 지우지 않는다.").replace("related: []", "related: [ADR-0001]"));
    h.write(".project_manager/wiki/domain/guide.md", "---\ntitle: 안내\ntype: guide\n---\n[[ADR-0003]] 을 본다\n");
    h.commit("docs");
    h.with_remote();
    h
}

/// 미리보기와 견주며 돌리고, 되면 원격과 같다.
fn done(h: &LHome, args: &[&str]) -> String {
    let run = preview_then(|args| h.run(args), args);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{args:?} {run:?}");
    for name in ["README.md", "0001-first.md", "0002-second.md", "0003-third.md"] {
        assert_eq!(h.on_remote(&dec(name)), h.read(&dec(name)), "{args:?} {name}");
    }
    assert_eq!(h.on_remote(LOG), h.log());
    run.out
}

fn refused(h: &LHome, args: &[&str]) -> String {
    let before = h.documents();
    let run = preview_then(|args| h.run(args), args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?} {run:?}");
    assert!(run.err.ends_with("바뀐 것 없음\n"), "{run:?}");
    assert_eq!(h.documents(), before, "{args:?}");
    run.err
}

fn typed(h: &LHome, command: &str) -> Run {
    let words = shell_words(command);
    h.run(&words[1..].iter().map(String::as_str).collect::<Vec<_>>())
}

/// 기록 사이의 관계에 lint 가 말하는 것이 없다.
fn relations_agree(h: &LHome) {
    let out = h.run(&["board", "lint"]).out;
    assert!(!out.contains("adr-lifecycle") && !out.contains("amended_by") && !out.contains("superseded_by"), "{out}");
}

/// 글은 한 곳에 있을 때만 바뀐다. 결정의 절이 바뀌면 새 기록을 내는 명령이 나온다.
#[test]
fn a_text_is_corrected_in_place() {
    let h = home("adr-text");
    let before = h.read(&dec("0003-third.md"));
    let out = done(&h, &["adr", "edit", "3", "| 옛 | 한 시간 |", "| 옛 | 두 시간 |"]);
    assert!(out.starts_with("바꾼 것\n  ADR-0003 글: | 옛 | 한 시간 | → | 옛 | 두 시간 | (21행)\n되돌리기: `pm undo "), "{out}");
    assert_eq!(h.read(&dec("0003-third.md")), before.replace("| 한 시간 |", "| 두 시간 |").replace("updated: 2026-12-01", "updated: 2026-12-11"));

    let out = done(&h, &["adr", "edit", "ADR-0003", "매일 지운다.\n두 번", "매주 지운다.\n세 번"]);
    assert!(out.contains("알릴 것\n  결정의 글이 바뀌었다.") && out.contains("`pm adr new --amends 0003 --title "), "{out}");
    assert!(h.read(&dec("0003-third.md")).contains("쿠폰은 매주 지운다.\n세 번 지우지"));
    assert_eq!(done(&h, &["adr", "edit", "3", "매주", "매주"]), "바꿀 것이 없다\n");

    // 줄 끝이 \r\n 인 기록도 여러 줄의 글로 찾고, 줄 끝이 그대로다.
    h.write(&dec("0002-second.md"), &h.read(&dec("0002-second.md")).replace('\n', "\r\n"));
    h.commit("crlf");
    done(&h, &["adr", "edit", "2", "```\n한 시간마다\n```", "```\n하루마다\n```"]);
    let text = h.read(&dec("0002-second.md"));
    assert!(text.contains("```\r\n하루마다\r\n```") && text.matches('\n').count() == text.matches("\r\n").count(), "{text:?}");
    // 제안인 기록은 아직 정한 것이 아니라 알리지 않는다.
    done(&h, &["adr", "edit", "2", "--status", "proposed"]);
    assert!(!done(&h, &["adr", "edit", "2", "한 번에", "두 번에"]).contains("알릴 것"));
}

/// 없거나 여럿이거나 제목줄에 걸치거나 절이 비면 아무것도 바꾸지 않고 까닭을 보인다.
#[test]
fn a_text_that_cannot_be_placed_is_refused() {
    let h = home("adr-place");
    let said = refused(&h, &["adr", "edit", "3", "한 시간", "x"]);
    assert!(said.contains("그 글이 ADR-0003 의 2곳에 있다.") && said.contains("\n  21행: | 옛 | 한 시간 |\n  29행: 한 시간마다\n"), "{said}");
    assert!(refused(&h, &["adr", "edit", "3", "없는 글", "x"]).contains("본문에 없다"));
    assert!(refused(&h, &["adr", "edit", "3", "author: u/main", "x"]).contains("머리말에 있다"));
    assert!(refused(&h, &["adr", "edit", "3", "— 셋째", "— 넷째"]).contains("`pm adr edit ADR-0003 --title '<제목>'`"));
    assert!(refused(&h, &["adr", "edit", "3", "없음\n", ""]).contains("References 절이 비게 된다"));
    assert!(refused(&h, &["adr", "edit", "3", "> 요약 3", "> a | b"]).contains("요약이 바뀌었다"));
    assert!(refused(&h, &["adr", "edit", "9", "--title", "x"]).contains("ADR-0009 가 없다"));
    assert!(refused(&h, &["adr", "edit", "1", "--title", "가|나"]).contains("제목에 `|` 를 쓰지 않는다"));
    assert!(refused(&h, &["adr", "edit", "1", "--status", "accepted"]).contains("관계를 뺀다: `pm adr edit 0003 --amends -0001`"));
    assert!(refused(&h, &["adr", "edit", "3", "--refines", "3"]).contains("자기 자신"));
    assert!(refused(&h, &["adr", "edit", "3", "--supersedes", "+42"]).contains("ADR-0042 가 없다"));
}

/// 제목, 태그, 요약은 색인까지, 관계는 대상의 상태까지 함께 바뀐다.
#[test]
fn fields_and_relations_keep_the_index_right() {
    let h = home("adr-fields");
    done(&h, &["adr", "edit", "3", "--title", "쿠폰: 지우기", "--tags", "+b"]);
    let index = h.read(&dec("README.md"));
    assert!(index.contains("| [0003](0003-third.md) | 쿠폰: 지우기 | 2026-12-01 | a, b |"), "{index}");
    let text = h.read(&dec("0003-third.md"));
    assert!(text.contains("title: '쿠폰: 지우기'\n") && text.contains("\n# ADR-0003 — 쿠폰: 지우기\n") && text.contains("tags: [a, b]\n"), "{text}");
    done(&h, &["adr", "edit", "3", "> 요약 3", "> 매일 지운다"]);
    assert!(h.read(&dec("README.md")).contains("| [[ADR-0003]] | 매일 지운다 |"));

    let out = done(&h, &["adr", "edit", "3", "--amends", "+2", "--related", "+T-0007"]);
    assert!(out.contains("  ADR-0003 한 부분을 바꾼 결정: +ADR-0002\n") && out.contains("  ADR-0002 상태: accepted → amended\n"), "{out}");
    assert!(h.read(&dec("0003-third.md")).contains("amends: [ADR-0001, ADR-0002]\nrelated: [ADR-0001, ADR-0002, T-0007]\n"));
    relations_agree(&h);
    // 한 부분을 바꾼 것이 아니라 통째로 바꾼 것이었다. 색인에 없던 표가 생긴다.
    let out = done(&h, &["adr", "edit", "3", "--amends", "-1", "--supersedes", "1"]);
    assert!(out.contains("  ADR-0001 상태: amended → superseded\n") && out.matches("ADR-0001 상태").count() == 1, "{out}");
    let index = h.read(&dec("README.md"));
    assert!(index.contains("\n## Superseded (") && index.contains("| [0001](0001-first.md) | 첫 결정 | [[ADR-0003]] | 매일 지운다 |") && index.matches("(0001-first.md)").count() == 1, "{index}");
    relations_agree(&h);
    done(&h, &["adr", "edit", "3", "--amends", "none", "--supersedes", "none"]);
    let index = h.read(&dec("README.md"));
    assert!(index.contains("|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | 2026-12-01 | a |\n| [0002](0002-second.md) | 둘째 | 2026-12-01 | a |\n| [0003]"), "{index}");
    assert!(h.read(&dec("0003-third.md")).contains("scope: internal-process\nrelated: [T-0007]\n"));
    assert!(h.read(&dec("0001-first.md")).contains("status: accepted\nscope: mission\n"));
    relations_agree(&h);
}

/// 물린 기록은 파일과 번호가 남고, 색인에서 빠지고, 바꾸던 앞 결정이 돌아온다. 다음 기록은 그다음 번호다.
#[test]
fn a_discarded_record_gives_back_what_it_changed() {
    let h = home("adr-discard");
    let said = refused(&h, &["adr", "discard", "1", "--reason", "잘못"]);
    let fix = commands(&said).pop().unwrap();
    assert_eq!(fix, "pm adr edit 0003 --amends -0001");
    let out = done(&h, &["adr", "discard", "3", "--reason", "같은 결정을 두 번 냈다"]);
    for line in ["ADR-0003 물림: 같은 결정을 두 번 냈다", "ADR-0001 상태: amended → accepted", "색인에서 뺀다. 파일과 번호는 남는다", "log 에 한 항목을 더한다", "적은 곳: 그 밖의 문서 1 (그대로 둔다)"] {
        assert!(out.contains(&format!("  {line}\n")), "{line}\n{out}");
    }
    let text = h.read(&dec("0003-third.md"));
    assert!(text.contains("status: deprecated\nscope: internal-process\nrelated: [ADR-0001]\n") && text.contains("\n# ADR-0003 — 셋째\n\n> 물림 (2026-12-11): 같은 결정을 두 번 냈다\n\n> 요약 3\n"), "{text}");
    let index = h.read(&dec("README.md"));
    assert!(!index.contains("0003") && index.contains("|---|---|---|---|\n| [0001](0001-first.md) | 첫 결정 | 2026-12-01 | a |\n| [0002]"), "{index}");
    assert_eq!(h.log(), format!("{LOG_HEADER}\n## [2026-12-11] decide | [[ADR-0003]] 물림 — 셋째\n\n같은 결정을 두 번 냈다\n"));
    relations_agree(&h);
    h.ok(&["adr", "new", "--title", "넷째", "--summary", "s", "--slug", "fourth", "--author", "u"]);
    assert!(h.exists(&dec("0004-fourth.md")));

    for args in [&["adr", "discard", "3", "--reason", "x"][..], &["adr", "edit", "3", "--status", "accepted"]] {
        let said = refused(&h, args);
        assert!(said.contains("물린 기록이다. 되살리기: `pm undo "), "{said}");
    }
    let back = commands(&refused(&h, &["adr", "discard", "3", "--reason", "x"])).pop().unwrap();
    assert_eq!(typed(&h, &back).code, 0);
    assert!(h.read(&dec("0001-first.md")).contains("status: amended\namended_by: [ADR-0003]\n"));
    relations_agree(&h);
    // 막던 관계를 빼면 물릴 수 있다. 보인 명령은 `-` 로 시작하는 까닭도 그대로 된다.
    assert_eq!(typed(&h, &fix).code, 0);
    for args in [["adr", "edit", "1", "--title=-가"], ["adr", "discard", "1", "--reason=-잘못"]] {
        let shown = commands(&h.ok(&[&args[..], &["--dry-run"]].concat()).out).pop().unwrap();
        let run = typed(&h, &shown);
        assert_eq!(run.code, 0, "{shown} {run:?}");
    }
    assert!(h.read(&dec("0001-first.md")).contains("): -잘못\n"));
}

/// 세션이 미션 범위의 상태, 관계를 바꾸거나 물리면 사용자의 확인을 받는다. 글의 바로잡음은 묻지 않는다.
#[test]
fn a_session_asks_before_changing_a_mission_record() {
    let lab = SessionLab::new("adr-fix-session");
    session_support::write(&lab.home.join(dec("README.md")), INDEX);
    for (name, number, more) in [("0001-first.md", 1, "status: accepted\nscope: mission\n"), ("0002-second.md", 2, "status: accepted\nscope: internal-process\n"), ("0003-third.md", 3, "status: accepted\nscope: internal-process\n")] {
        session_support::write(&lab.home.join(dec(name)), &record(number, "결정", more, "정한다."));
    }
    lab.open_pm();
    let text = || lab.read(&dec("0001-first.md"));
    let before = text();
    for command in ["pm adr discard 1 --reason '잘못'", "pm adr edit 1 --status proposed", "pm adr edit 1 --amends 2"] {
        let said = lab.shell(PM_SESSION, command).exits(1);
        assert!(said.contains("사용자에게 물을 것: 미션 범위의 결정 ADR-0001 \"결정\"") && said.contains("`--user-ack ADR-0001`"), "{said}");
        assert_eq!(text(), before);
    }
    lab.shell(PM_SESSION, "pm adr discard 1 --reason '잘못' --dry-run").ok();
    lab.shell(PM_SESSION, "pm adr edit 1 '정한다.' '정했다.'").ok();
    lab.shell(PM_SESSION, "pm adr discard 1 --reason '잘못' --user-ack ADR-0001").ok();
    assert!(text().contains("status: deprecated\n"));
}

/// 내부 범위의 기록으로 미션 범위의 결정을 대체하거나 바꿔도 사용자의 확인을 받는다. 미션 범위의 기록이 그대로면 묻지 않는다.
#[test]
fn a_session_asks_before_an_internal_record_changes_a_mission_one() {
    let lab = SessionLab::new("adr-fix-through");
    session_support::write(&lab.home.join(dec("README.md")), INDEX);
    for (name, number, more) in [
        ("0001-first.md", 1, "status: amended\namended_by: [ADR-0003]\nscope: mission\n"),
        ("0002-second.md", 2, "status: accepted\nscope: internal-process\n"),
        ("0003-third.md", 3, "status: accepted\nscope: internal-process\namends: [ADR-0001]\n"),
    ] {
        session_support::write(&lab.home.join(dec(name)), &record(number, "결정", more, "정한다."));
    }
    lab.open_pm();
    let text = || lab.read(&dec("0001-first.md"));
    let before = text();
    let new = "pm adr new --title '새 결정' --summary '바꾼다' --slug";
    for (command, ack) in [
        (format!("{new} by-amend --amends ADR-0001"), "by-amend"),
        (format!("{new} by-supersede --supersedes ADR-0001"), "by-supersede"),
        ("pm adr edit 2 --supersedes 1".to_string(), "ADR-0002"),
        ("pm adr edit 3 --amends none".to_string(), "ADR-0003"),
        ("pm adr discard 3 --reason '잘못'".to_string(), "ADR-0003"),
    ] {
        let said = lab.shell(PM_SESSION, &command).exits(1);
        assert!(said.contains("사용자에게 물을 것: 미션 범위의 결정 ADR-0001 \"결정\"") && said.contains(&format!("`--user-ack {ack}`")), "{command}: {said}");
        assert_eq!(text(), before, "{command}");
        lab.shell(PM_SESSION, &format!("{command} --dry-run")).ok();
    }
    // 관계가 미션 범위의 기록에 아무것도 적지 않으면 묻지 않는다.
    lab.shell(PM_SESSION, &format!("{new} by-refine --refines ADR-0001")).ok();
    lab.shell(PM_SESSION, "pm adr edit 2 --amends 3").ok();
    assert_eq!(text(), before);
    lab.shell(PM_SESSION, "pm adr edit 2 --supersedes 1 --user-ack ADR-0002").ok();
    assert!(text().contains("status: superseded\n"), "{}", text());
    lab.pm(None, &["adr", "edit", "3", "--amends", "none"]).ok();
}

/// 파일을 손으로 고쳐도 확인을 비켜 가지 못한다. 그대로 내는 것도, 다른 칸을 고치는 명령에 딸려 보내는 것도 멈춘다.
#[test]
fn a_hand_edit_does_not_carry_a_mission_change() {
    use crate::board_edit::lab;
    let lab = lab("adr-by-hand");
    session_support::write(&lab.home.join(dec("README.md")), INDEX);
    let first = record(1, "결정", "status: accepted\nscope: mission\n", "정한다.");
    session_support::write(&lab.home.join(dec("0001-first.md")), &first);
    session_support::write(&lab.home.join(dec("0002-second.md")), &record(2, "둘째", "status: accepted\nscope: internal-process\n", "정한다."));
    for args in [&["add", "-A"][..], &["commit", "-qm", "기록"], &["push", "-q"]] {
        lab.slots.git(&lab.home, args);
    }
    let committed = || lab.slots.git(&lab.home, &["show", &format!("HEAD:{}", dec("0001-first.md"))]);
    let original = committed();
    for (from, to) in [("status: accepted", "status: proposed"), ("scope: mission", "scope: internal-process")] {
        lab.edit(PM_SESSION, &lab.home.join(dec("0001-first.md")), &first.replace(from, to)).ok();
        let said = lab.shell(PM_SESSION, "pm session submit '고침'").exits(1);
        assert!(said.contains("0001-first.md: 미션 범위의 결정의 상태, 관계, 범위는 명령으로 바꾼다"), "{to}: {said}");
        let said = lab.shell(PM_SESSION, "pm adr edit 1 --title '새 제목'").exits(1);
        assert!(said.contains("`--user-ack ADR-0001`"), "{to}: {said}");
        assert_eq!(committed(), original, "{to}");
    }
    lab.edit(PM_SESSION, &lab.home.join(dec("0001-first.md")), &first.replace("정한다.", "정했다.")).ok();
    lab.shell(PM_SESSION, "pm session submit '글만 고침'").ok();
    assert!(committed().contains("정했다."));
}

/// 세션은 미션 범위 기록의 상태, 관계, 물림을 되돌리지 못하고, 사용자가 칠 줄을 본다. 글과 제목은 되돌린다. 터미널에서는 모두 된다.
#[test]
fn a_session_does_not_undo_a_mission_decision() {
    use crate::board_edit::{lab, refused, typed};
    let lab = lab("adr-undo-session");
    session_support::write(&lab.home.join(dec("README.md")), INDEX);
    session_support::write(&lab.home.join(dec("0001-first.md")), &record(1, "첫 결정", "status: amended\namended_by: [ADR-0003]\nscope: mission\n", "새벽에 지운다."));
    session_support::write(&lab.home.join(dec("0002-second.md")), &record(2, "둘째", "status: accepted\nscope: internal-process\n", "한 번에 지운다."));
    session_support::write(&lab.home.join(dec("0003-third.md")), &record(3, "셋째", "status: accepted\nscope: internal-process\namends: [ADR-0001]\n", "매일 지운다."));
    for args in [&["add", "-A"][..], &["commit", "-qm", "기록"], &["push", "-q"]] {
        lab.slots.git(&lab.home, args);
    }
    let text = || lab.read(&dec("0001-first.md"));
    let original = text();
    for (command, mission) in [
        (&["adr", "edit", "3", "--amends", "none"][..], true),
        (&["adr", "edit", "1", "--refines", "2"], true),
        (&["adr", "edit", "2", "--status", "proposed"], false),
        (&["adr", "edit", "1", "새벽에", "아침에", "--title", "새 제목"], false),
    ] {
        let fixed = commands(&lab.pm(None, command).ok()).pop().unwrap();
        let words = shell_words(&fixed);
        let undo = [words[1].as_str(), words[2].as_str()];
        if mission {
            let said = refused(&lab, &undo);
            assert!(said.contains("0001-first.md 미션 범위의 결정이라 상태와 관계는 세션이 되돌리지 않는다. 사용자가 터미널에서 부른다: ") && commands(&said) == [fixed.as_str()], "{said}");
            assert_eq!(typed(&lab, &fixed).code, 0);
        } else {
            lab.pm(Some(PM_SESSION), &undo).ok();
        }
        assert_eq!(text(), original, "{command:?}");
    }
    lab.pm(None, &["adr", "edit", "3", "--amends", "none"]).ok();
    let gone = commands(&lab.pm(None, &["adr", "discard", "1", "--reason", "잘못"]).ok()).pop().unwrap();
    assert_eq!(commands(&refused(&lab, &[shell_words(&gone)[1].as_str(), shell_words(&gone)[2].as_str()])), [gone.as_str()]);
    assert!(text().contains("status: deprecated\n"));
    assert_eq!(typed(&lab, &gone).code, 0);
}

/// 원격이 거절하거나 닿지 못하면 부르기 전과 같다. 올린 바로 뒤 죽으면 다음 쓰는 명령이 맞춘다.
#[cfg(unix)]
#[test]
fn a_refused_push_changes_nothing_and_a_cut_one_is_finished() {
    use crate::common::{fake_exec::write_executable, hermetic};
    let h = home("adr-cut");
    let hooks = h.tmp.0.join("remote.git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let before = h.documents();
    write_executable(&hooks.join("pre-receive"), "#!/bin/sh\nexit 1\n");
    let discard = ["adr", "discard", "3", "--reason", "두 번 냄"];
    assert_eq!((h.run(&discard).code, h.documents()), (1, before.clone()));
    std::fs::remove_file(hooks.join("pre-receive")).unwrap();

    let pid = h.tmp.0.join("pid");
    write_executable(&hooks.join("post-receive"), &format!("#!/bin/sh\nif [ -e '{0}' ]; then kill -9 $(cat '{0}'); rm '{0}'; fi\n", pid.display()));
    let mut real = hermetic(env!("CARGO_BIN_EXE_pm"), &h.tmp);
    real.arg("--home").arg(&h.root).args(discard);
    let mut cut = hermetic("sh", &h.tmp);
    cut.current_dir(&h.root).arg("-c").arg("echo $$ > \"$0\"; exec \"$@\"").arg(&pid).arg(real.get_program()).args(real.get_args());
    assert_eq!(cut.output().unwrap().status.code(), None);
    assert_eq!(h.documents(), before);
    h.ok(&["log", "add", "note", "제목", "글"]);
    assert!(h.read(&dec("0003-third.md")).contains("status: deprecated\n") && !h.read(&dec("README.md")).contains("0003"));
    assert!(h.log().contains("[[ADR-0003]] 물림") && h.log().contains("] note | 제목"));
    relations_agree(&h);
}

/// 다른 PC 가 같은 색인을 먼저 고쳤으면 받은 뒤의 글에서 다시 고친다.
#[test]
fn a_change_made_elsewhere_is_kept() {
    let h = home("adr-ahead");
    h.other_clone_writes(&dec("README.md"), &INDEX.replace("| 둘째 |", "| 다른 PC 의 둘째 |"));
    h.ok(&["adr", "discard", "3", "--reason", "두 번 냄"]);
    let index = h.read(&dec("README.md"));
    assert!(index.contains("| 다른 PC 의 둘째 |") && !index.contains("0003"), "{index}");
    assert_eq!(h.on_remote(&dec("README.md")), index);
}

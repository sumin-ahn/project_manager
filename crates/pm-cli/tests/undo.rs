//! 고치는 명령이 한 것을 되돌리는 `pm undo`(T-1210).

use crate::board_edit::{commands, done, lab, place, put, refused, state, ticket, typed, OTHER};
use crate::common::Home;
use crate::prefix_set::texts;
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, TASK};

/// 두 저장소의 커밋된 글 전부와 작업 폴더의 고친 것.
fn trees(lab: &SessionLab) -> Vec<String> {
    let one = |folder: std::path::PathBuf| [lab.slots.git(&folder, &["rev-parse", "HEAD^{tree}"]), lab.slots.git(&folder, &["diff", "HEAD"])];
    // PM 홈의 트리에는 board 의 커밋 번호가 들어 있다.
    let home = lab.slots.git(&lab.home, &["ls-tree", "-r", "HEAD"]).lines().filter(|line| !line.starts_with("160000")).collect::<Vec<_>>().join("\n");
    one(lab.board()).into_iter().chain([home]).collect()
}

/// 결과의 끝 줄에 적힌 되돌리는 명령의 커밋.
pub fn undo_of(out: &str) -> String {
    commands(out).last().unwrap().strip_prefix("pm undo ").unwrap_or_else(|| panic!("{out}")).to_string()
}

/// S3. 고친 명령마다 되돌리면 두 저장소의 글이 바이트까지 처음과 같고, 되돌린 것을 되돌리면 고친 것이 된다.
#[test]
fn every_fix_goes_back_to_the_same_bytes() {
    let lab = lab("undo-bytes");
    lab.pm(Some(PM_SESSION), &["board", "cluster", "new", "pay", "--tickets", "T-0006,T-0007", "--task", TASK]).ok();
    done(&lab, &["board", "discard", "T-0005", "--reason", "필요 없음"]);
    for args in [
        &["board", "edit", "T-0003", "--title", "정산 내려받기", "--tag", "+ui,-api", "--depends", "T-0004", "--touches", "none", "--tier", "hard"][..],
        &["board", "edit", "T-0003", "T-0004", "--move-to", OTHER],
        &["board", "edit", "T-0006", "T-0007", "--cluster", CLUSTER],
        &["board", "edit", "T-0006", "--move-to", OTHER],
        &["board", "discard", "T-0004", "T-0006", "--into", "T-0003", "--reason", "잘못 만듦"],
        &["board", "reopen", "T-0005", "--reason", "필요함"],
    ] {
        let before = trees(&lab);
        let fixed = done(&lab, args);
        let after = trees(&lab);
        assert_ne!(before, after);
        let back = done(&lab, &["undo", &undo_of(&fixed)]);
        assert_eq!(trees(&lab), before, "{args:?}\n{back}");
        done(&lab, &["undo", &undo_of(&back)]);
        assert_eq!(trees(&lab), after, "{args:?}");
        done(&lab, &["undo", &undo_of(&fixed)]);
        assert_eq!(done(&lab, &["undo", &undo_of(&fixed)]), "이미 되돌아가 있다\n");
        assert_eq!(trees(&lab), before, "{args:?}");
    }
}

/// 제목이 숫자로 끝나 이름만으로는 번호가 갈리는 티켓도 고침과 번호 바꾸기를 되돌린다.
#[test]
fn a_name_that_reads_two_ways_goes_back() {
    let lab = lab("undo-names");
    for (name, title) in [("T-0008-phase-2", "phase 2"), ("T-pay-0009-phase-2", "phase 2"), ("T-0010-결제-2", "결제 2"), ("T-0011-2027", "2027")] {
        put(&lab, "open", name, title, "depends_on: []\ntier: normal\n");
    }
    lab.commit_board("이름");
    let ids = ["T-0008", "T-pay-0009", "T-0010", "T-0011"];
    for args in [&[&["board", "edit"], &ids[..], &["--tier", "hard"]].concat()[..], &["board", "edit", "T-0003", "--title", "Phase 2"], &["board", "edit", "T-0008", "--title", "3"], &["board", "edit", "T-0011", "--title", "넷"]] {
        let before = trees(&lab);
        let fixed = done(&lab, args);
        done(&lab, &["undo", &undo_of(&fixed)]);
        assert_eq!(trees(&lab), before, "{args:?}");
    }
    let before = texts(&lab);
    for prefix in ["ops", "2027"] {
        let out = done(&lab, &[&["board", "prefix", "set", prefix], &ids[..], &["--user-ack", prefix]].concat());
        assert!(out.contains(&format!("T-0008 → T-{prefix}-0001")), "{out}");
        let back = done(&lab, &["undo", &undo_of(&out)]);
        assert_eq!(texts(&lab), before, "{back}");
        done(&lab, &["undo", &undo_of(&back)]);
        done(&lab, &["undo", &undo_of(&out)]);
        assert_eq!(texts(&lab), before);
    }
}

/// 티켓 없이 등록부의 칸만 비운 것은 되돌리지 않고, 그대로 쳐서 되는 명령을 보인다.
#[test]
fn a_cleared_default_prefix_shows_how_to_set_it() {
    let lab = lab("undo-cells");
    let areas = lab.board().join("areas.md");
    write(&areas, "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| shop | pay | | | | | | | | | |\n");
    lab.commit_board("areas");
    let out = lab.pm(None, &["board", "prefix", "rename", "pay", "none"]).run.unwrap();
    assert_eq!(out.code, 0, "{out:?}");
    assert!(!std::fs::read_to_string(&areas).unwrap().contains("pay"));
    let sha = lab.slots.git(&lab.board(), &["rev-parse", "HEAD"]);
    let said = refused(&lab, &["undo", sha.trim()]);
    assert!(!said.contains("거꾸로"), "{said}");
    let commands = commands(&said);
    assert_eq!(commands, ["pm config task prefix <task> pay --user-ack pay", "pm board init --repo <저장소> --prefix pay --user-ack pay"], "{said}");
    for command in &commands {
        let run = typed(&lab, &command.replace("<task>", TASK).replace("<저장소>", "shop"));
        assert_eq!(run.code, 0, "{run:?}");
    }
    assert!(std::fs::read_to_string(&areas).unwrap().contains("| shop | pay |"));
    assert_eq!(lab.records().tasks.iter().find(|task| task.name == TASK).unwrap().prefix.as_deref(), Some("pay"));
}

/// 고친 뒤에 잡고, 다른 칸과 본문을 고치고, 새 글을 쓰는 중이어도 그 고침만 되돌린다.
#[test]
fn later_changes_stay() {
    let lab = lab("undo-later");
    let fixed = undo_of(&done(&lab, &["board", "edit", "T-0003", "--title", "정산 내려받기", "--tag", "+ui"]));
    done(&lab, &["board", "edit", "T-0003", "--tier", "hard", "--cluster", CLUSTER]);
    lab.pm(Some(PM_SESSION), &["board", "claim", "T-0003", "--task", TASK]).ok();
    let path = lab.board().join("tickets/claimed/T-0003-정산-내려받기.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.clone() + "\n## 메모\n올린 글\n").unwrap();
    lab.commit_board("본문");
    std::fs::write(&path, text + "\n## 메모\n올린 글\n쓰는 중인 글\n").unwrap();
    let guide = lab.home.join(".project_manager/wiki/domain/guide.md");
    write(&guide, &(std::fs::read_to_string(&guide).unwrap() + "쓰는 중인 안내\n"));

    let out = done(&lab, &["undo", &fixed]);
    for line in ["T-0003 제목: 정산 내려받기 → 정산 내려받끼", "T-0003 태그: -ui", "파일 이름: T-0003-정산-내려받기.md → T-0003-정산-내려받끼.md"] {
        assert!(out.contains(&format!("  {line}\n")), "{line}\n{out}");
    }
    assert!(out.contains("알릴 것\n  쓰던 글도 함께 올라간다"), "{out}");
    assert_eq!(place(&lab, "T-0003"), "claimed/T-0003-정산-내려받끼.md");
    let text = ticket(&lab, "T-0003");
    for kept in ["tier: hard\n", "claimed_by: t@t/main\n", "\n# T-0003 — 정산 내려받끼\n", "tags: [api]\n", "올린 글\n쓰는 중인 글\n"] {
        assert!(text.contains(kept), "{kept}\n{text}");
    }
    let guide = lab.read(".project_manager/wiki/domain/guide.md");
    assert!(guide.contains("T-0003-정산-내려받끼.md") && guide.ends_with("쓰는 중인 안내\n"), "{guide}");
}

/// 고칠 때 쓰던 본문은 따로 커밋되어 되돌려도 남는다.
#[test]
fn a_body_being_written_survives_the_undo() {
    let lab = lab("undo-draft");
    let path = lab.board().join("tickets/open/T-0004-x.md");
    let text = std::fs::read_to_string(&path).unwrap() + "쓰던 본문\n";
    std::fs::write(&path, &text).unwrap();
    let out = done(&lab, &["board", "edit", "T-0004", "--tier", "hard"]);
    assert!(out.contains("쓰던 글도 함께 올라간다(따로 커밋해서 되돌려도 남는다): .project_manager/board/tickets/open/T-0004-x.md"), "{out}");
    assert_eq!(lab.slots.git(&lab.board(), &["log", "-2", "--format=%s"]), "edit T-0004 (난이도)\n쓰던 글\n");
    done(&lab, &["undo", &undo_of(&out)]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

/// 같은 곳이 또 바뀌었으면 아무것도 바꾸지 않고 앞의 값과 지금 값을 보인다. PM 홈의 것도 board 를 올리기 전에 본다.
#[test]
fn a_place_changed_again_stops_the_undo() {
    let lab = lab("undo-again");
    let fixed = undo_of(&done(&lab, &["board", "edit", "T-0003", "--title", "정산 내려받기", "--tag", "+ui"]));
    let second = undo_of(&done(&lab, &["board", "edit", "T-0003", "--title", "정산 내려받기 v2"]));
    let said = refused(&lab, &["undo", &fixed]);
    assert!(said.starts_with(&format!("멈춤: {fixed} edit T-0003 (제목, 태그) 뒤에 같은 자리가 또 바뀌었다.\n")), "{said}");
    assert!(said.contains("  T-0003 제목: 앞의 값 \"정산 내려받끼\", 지금 \"정산 내려받기 v2\"\n") && said.contains("고치려면: `pm board edit T-0003 --title '<제목>'`"), "{said}");
    done(&lab, &["undo", &second]);

    let guide = ".project_manager/wiki/domain/guide.md";
    let text = lab.read(guide);
    write(&lab.home.join(guide), &text.replace("[정산]", "[정산 안내]"));
    for args in [&["commit", "-qam", "안내 고침"][..], &["push", "-q"]] {
        lab.slots.git(&lab.home, args);
    }
    let said = refused(&lab, &["undo", &fixed]);
    assert!(said.contains(guide), "{said}");
}

/// 그 뒤에 달라진 기다림과 묶음을 깨는 되돌리기는 까닭을 보이고 멈춘다.
#[test]
fn an_undo_keeps_what_edit_would_refuse() {
    let lab = lab("undo-rules");
    let freed = undo_of(&done(&lab, &["board", "edit", "T-0005", "--depends", "none"]));
    done(&lab, &["board", "edit", "T-0004", "--depends", "T-0005"]);
    assert!(refused(&lab, &["undo", &freed]).contains("  T-0005 먼저 끝낼 티켓이 돌고 돈다: T-0005 → T-0004 → T-0005\n"));
    done(&lab, &["board", "discard", "T-0004", "--reason", "필요 없음"]);
    assert!(refused(&lab, &["undo", &freed]).contains("  T-0005 T-0004 는 버린 티켓이라 먼저 끝낼 수 없다\n"));
    let opened = undo_of(&done(&lab, &["board", "reopen", "T-0004", "--reason", "필요함"]));
    done(&lab, &["board", "edit", "T-0006", "--depends", "T-0004"]);
    let said = refused(&lab, &["undo", &opened]);
    assert!(said.contains("  T-0004 T-0006 가 이 티켓을 기다린다. 그것까지 고치며 버린다: `pm board discard T-0004 --reason '<까닭>'`\n"), "{said}");

    done(&lab, &["board", "edit", "T-0007", "--cluster", CLUSTER]);
    let left = undo_of(&done(&lab, &["board", "edit", "T-0007", "--cluster", "none"]));
    let record = lab.board().join(format!("tickets/clusters/{CLUSTER}.md"));
    write(&record, &std::fs::read_to_string(&record).unwrap().replace("status: open", "status: done"));
    lab.commit_board("닫힘");
    assert!(refused(&lab, &["undo", &left]).contains(&format!("  T-0007 묶음 {CLUSTER} 은 끝났거나 끝내는 중이라 티켓을 더할 수 없다\n")));
}

/// 버린 티켓을 되살리는 되돌리기도 새로 여는 것과 같다. 그 사이 버린 선행을 기다리게 하거나 끝난 묶음에 넣지 않고, 까닭에 적힌 명령을 치면 열린다.
#[test]
fn a_ticket_comes_back_only_into_a_live_place() {
    let lab = lab("undo-revive");
    let first = undo_of(&done(&lab, &["board", "discard", "T-0005", "--reason", "필요 없음"]));
    let second = undo_of(&done(&lab, &["board", "discard", "T-0004", "--reason", "필요 없음"]));
    let said = refused(&lab, &["undo", &first]);
    assert!(said.contains("  T-0005 T-0004 는 버린 티켓이라 먼저 끝낼 수 없다. 그것을 빼고 열려면: `pm board reopen T-0005 --reason '<까닭>'`\n"), "{said}");
    // 버린 차례의 거꾸로면 둘 다 돌아온다.
    let (second, first) = (undo_of(&done(&lab, &["undo", &second])), undo_of(&done(&lab, &["undo", &first])));
    assert!(ticket(&lab, "T-0005").contains("depends_on:\n- T-0004\n") && place(&lab, "T-0005").starts_with("open/"));
    done(&lab, &["undo", &first]);
    done(&lab, &["undo", &second]);
    let reopened = undo_of(&done(&lab, &["board", "reopen", "T-0005", "--reason", "필요함"]));
    // 다시 버리는 티켓은 아무것도 기다리지 않으니 버린 선행이 돌아와도 된다.
    done(&lab, &["undo", &reopened]);
    assert!(ticket(&lab, "T-0005").contains("- T-0004\n") && place(&lab, "T-0005").starts_with("discarded/"));

    done(&lab, &["board", "edit", "T-0006", "T-0007", "--cluster", CLUSTER]);
    let gone = undo_of(&done(&lab, &["board", "discard", "T-0006", "--reason", "필요 없음"]));
    let record = lab.board().join(format!("tickets/clusters/{CLUSTER}.md"));
    write(&record, &std::fs::read_to_string(&record).unwrap().replace("status: open", "status: done"));
    lab.commit_board("닫힘");
    let said = refused(&lab, &["undo", &gone]);
    assert!(said.contains(&format!("  T-0006 묶음 {CLUSTER} 은 끝났거나 끝내는 중이라 티켓을 더할 수 없다. 묶음에서 빼고 열려면: ")), "{said}");
    for command in commands(&said) {
        let run = typed(&lab, &command);
        assert_eq!(run.code, 0, "{command} {run:?}");
    }
    assert!(ticket(&lab, "T-0006").contains("cluster: C-T-0006\n") && place(&lab, "T-0006").starts_with("open/"));
}

/// 함께 버린 둘은 함께 돌아오고, 그것을 다시 되돌리면 함께 버려진다. 남이 잡은 티켓과 이 갈래에 없는 커밋은 건드리지 않는다.
#[test]
fn an_undo_never_touches_what_others_hold() {
    let lab = lab("undo-held");
    let back = undo_of(&done(&lab, &["board", "discard", "T-0004", "T-0005", "--reason", "필요 없음"]));
    let again = undo_of(&done(&lab, &["undo", &back]));
    assert!(ticket(&lab, "T-0005").contains("- T-0004\n"));
    done(&lab, &["undo", &again]);
    assert!(["T-0004", "T-0005"].iter().all(|id| place(&lab, id).starts_with("discarded/")));

    let fixed = undo_of(&done(&lab, &["board", "edit", "T-0003", "--tag", "+ui"]));
    let path = lab.board().join("tickets").join(place(&lab, "T-0003"));
    let text = std::fs::read_to_string(&path).unwrap();
    let held = lab.board().join("tickets/claimed").join(path.file_name().unwrap());
    std::fs::remove_file(&path).unwrap();
    // 다른 사용자의 것과, 이 사용자의 것이지만 이 PC 에 없는 task 의 것.
    for holder in ["kim@k/main", "t@t/elsewhere"] {
        write(&held, &text.replace("status: open", "status: claimed").replace("claimed_by: null", &format!("claimed_by: {holder}")));
        lab.commit_board("남이 잡음");
        for args in [&["undo", fixed.as_str()][..], &["board", "edit", "T-0003", "--tier", "hard"], &["board", "discard", "T-0003", "--reason", "x"]] {
            let said = refused(&lab, args);
            assert!(said.contains(&format!("{holder} 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 고친다")), "{said}");
        }
    }

    let board = lab.board();
    lab.slots.git(&board, &["checkout", "-q", "-b", "side"]);
    lab.slots.git(&board, &["commit", "-q", "--allow-empty", "-m", "edit T-0006 (태그)"]);
    let side = lab.slots.git(&board, &["rev-parse", "--short=7", "HEAD"]).trim().to_string();
    lab.slots.git(&board, &["checkout", "-q", "main"]);
    assert!(refused(&lab, &["undo", &side]).contains(&format!("커밋 {side} 이 이 기록에 없거나")));
}

/// 되돌리지 않는 것마다 대신 할 것을 보인다.
#[test]
fn other_commits_name_what_to_do_instead() {
    let lab = lab("undo-others");
    assert_eq!(lab.pm(None, &["undo"]).ok(), "되돌릴 수 있는 고침이 없다\n");
    let head = |lab: &SessionLab| lab.slots.git(&lab.board(), &["rev-parse", "--short=7", "HEAD"]).trim().to_string();
    lab.pm(Some(PM_SESSION), &["board", "edit", "T-0003", "--cluster", CLUSTER]).ok();
    lab.pm(Some(PM_SESSION), &["board", "claim", "T-0003", "--task", TASK]).ok();
    let said = refused(&lab, &["undo", &head(&lab)]);
    assert!(said.contains("claim T-0003") && said.contains("pm board unclaim"), "{said}");
    let fixed = undo_of(&done(&lab, &["board", "edit", "T-0004", "--tier", "hard"]));
    for given in ["0123456", "xyz"] {
        assert!(refused(&lab, &["undo", given]).contains("`pm undo`"), "{given}");
    }
    // 번호가 바뀌었으면 지금 번호를 보인다.
    assert_eq!(lab.rename(&["board", "reid", "T-0004=T-0104"]).code, 0);
    assert!(refused(&lab, &["undo", &fixed]).contains("  T-0004 번호가 T-0104 로 바뀌었다. 지금 번호로 고친다: `pm board edit T-0104 …`\n"));
    let path = lab.board().join("tickets/open/T-0007-x.md");
    write(&path, &std::fs::read_to_string(&path).unwrap().replace("created_by: t@t/main", "created_by: t@t/coupon"));
    lab.commit_board("다른 task 의 티켓");
    lab.pm(None, &["config", "task", "rename", OTHER, "shop"]).ok();
    let said = refused(&lab, &["undo", &head(&lab)]);
    assert!(said.contains("이름을 바꾼 것은 같은 명령에 지금 것과 앞의 것을 거꾸로 적어 다시 바꾼다"), "{said}");
    // 목록에 나온 것을 그대로 되돌린다. 읽기만 한다.
    let before = state(&lab);
    let shown = lab.pm(None, &["undo"]).ok();
    assert_eq!(state(&lab), before);
    let rows: Vec<&str> = shown.lines().filter(|line| line.starts_with("  ")).collect();
    assert!(rows.len() == 3 && rows[0].ends_with("이름 바꾸기 T-0004 → T-0104") && rows[1].ends_with("edit T-0004 (난이도)") && rows[2].ends_with("edit T-0003 (묶음)"), "{shown}");
    assert_eq!(typed(&lab, &format!("pm undo {} --dry-run", rows[1].split_whitespace().next().unwrap())).code, 1);
}

/// board 를 떼지 않은 홈. 티켓과 문서가 커밋 하나다.
#[test]
fn a_home_without_a_separate_board_undoes_one_commit() {
    let home = Home::inline("undo-inline", Some("alice"));
    let path = home.tickets().join("open/T-0001-x.md");
    write(&path, "---\nid: T-0001\ntitle: 옛 제목\nstatus: open\ncreated_by: alice/main\nclaimed_by: null\ndepends_on: []\ntags: [api]\n---\n# T-0001 — 옛 제목\n");
    home.write(".project_manager/wiki/log/current.md", "# 로그\n[앞](../tickets/open/T-0001-x.md)\n");
    let remote = home.with_home_remote();
    let tree = || home.git(&home.root, &["rev-parse", "HEAD^{tree}"]);
    let before = tree();
    let run = home.pm(&["edit", "T-0001", "--title", "새 제목"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(std::fs::read_to_string(home.root.join(".project_manager/wiki/log/current.md")).unwrap().contains("T-0001-새-제목.md"));
    let mut undo = crate::common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    let undo = undo.arg("--home").arg(&home.root).args(["undo", &undo_of(&run.out)]).output().unwrap();
    assert_eq!((undo.status.code(), tree()), (Some(0), before.clone()), "{undo:?}");
    assert_eq!(home.git(&remote, &["rev-parse", "main^{tree}"]), before);
}

/// 결정 기록과 log 를 고치고 물린 것을 되돌리면 그 파일들이 처음과 같다. 그 뒤에 더한 기록과 항목은 남는다.
#[test]
fn records_go_back_and_later_ones_stay() {
    let h = crate::adr_fix::home("undo-records");
    let documents = || h.documents();
    h.ok(&["log", "add", "note", "앞 항목", "첫 글"]);
    h.ok(&["log", "add", "note", "가운데", "둘째 글"]);
    let undo = |out: &str| h.ok(&["undo", &undo_of(out)]).out;
    for args in [
        &["adr", "discard", "3", "--reason", "두 번 냄"][..],
        &["adr", "edit", "3", "매일", "매주", "--title", "새 제목", "--tags", "none", "--amends", "2", "--status", "proposed"],
        &["adr", "edit", "3", "--supersedes", "1", "--amends", "none"],
        &["log", "edit", "첫 글", "고친 글"],
        &["log", "discard", "첫 글", "--reason", "잘못"],
        &["log", "discard", "둘째 글", "--reason", "잘못"],
    ] {
        let before = documents();
        let out = h.ok(args).out;
        assert_ne!(documents(), before);
        undo(&out);
        assert_eq!(documents(), before, "{args:?}");
    }

    // 같은 줄이 두 항목에 있다. 고친 항목의 줄만 돌아가고, 그 줄이 또 바뀌었으면 다른 항목의 줄을 대신 바꾸지 않는다.
    h.ok(&["log", "add", "note", "하나", "- 검증: 통과"]);
    h.ok(&["log", "add", "note", "둘", "- 검증: 실패"]);
    let before = h.log();
    let first = h.ok(&["log", "edit", "- 검증: 실패", "- 검증: 통과"]).out;
    undo(&first);
    assert_eq!(h.log(), before);
    let first = h.ok(&["log", "edit", "- 검증: 실패", "- 검증: 통과"]).out;
    h.ok(&["log", "edit", "둘\n\n- 검증: 통과", "둘\n\n- 검증: 보류"]);
    let before = documents();
    let run = h.run(&["undo", &undo_of(&first)]);
    assert!(run.code == 1 && run.err.contains("줄이 바뀌었거나 없다: - 검증: 통과"), "{run:?}");
    assert_eq!(documents(), before);

    let discarded = h.ok(&["adr", "discard", "3", "--reason", "두 번 냄"]).out;
    let corrected = h.ok(&["adr", "edit", "2", "한 번에", "두 번에"]).out;
    let gone = h.ok(&["log", "discard", "첫 글", "--reason", "잘못"]).out;
    h.ok(&["adr", "new", "--title", "넷째", "--summary", "s", "--slug", "fourth", "--author", "u", "--amends", "2"]);
    for out in [&gone, &corrected, &discarded] {
        undo(out);
    }
    let read = |name: &str| h.read(&format!(".project_manager/wiki/decisions/{name}"));
    let (index, log) = (read("README.md"), h.log());
    for kept in ["| [0003](0003-third.md) | 셋째 |", "| [0004](0004-fourth.md) | 넷째 |", "| [[ADR-0003]] | 요약 3 |", "| [[ADR-0004]] | s |"] {
        assert!(index.contains(kept), "{kept}\n{index}");
    }
    assert!(log.contains("첫 글") && log.contains("둘째 글") && log.contains("[[ADR-0004]] — 넷째") && !log.contains("물림"), "{log}");
    assert!(read("0001-first.md").contains("status: amended\namended_by: [ADR-0003]\n"));
    assert!(read("0002-second.md").contains("status: amended\namended_by: [ADR-0004]\n") && read("0002-second.md").contains("한 번에"));

    // 되돌아올 앞 결정을 그 사이 다른 기록이 바꿨으면 아무것도 바꾸지 않는다.
    let discarded = h.ok(&["adr", "discard", "3", "--reason", "두 번 냄"]).out;
    h.ok(&["adr", "edit", "4", "--amends", "+1"]);
    let before = documents();
    let run = h.run(&["undo", &undo_of(&discarded)]);
    assert!(run.code == 1 && run.err.ends_with("바뀐 것 없음\n"), "{run:?}");
    assert_eq!(documents(), before);
}

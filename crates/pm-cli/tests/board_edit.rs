//! 만든 티켓을 고치는 `pm board edit`(T-1210).

use crate::common::{saved::Stage, Run};
use crate::session_support::{shell_words, write, SessionLab, CLUSTER, PM_SESSION, TASK};
use std::path::{Path, PathBuf};

/// 옮겨 갈 task.
pub const OTHER: &str = "coupon";
const OTHER_PM: &str = "bbbbbbbb-0000-4000-8000-000000000001";

/// 그 상태의 티켓 파일. 본문의 첫 제목줄도 제목이다.
pub fn put(lab: &SessionLab, status: &str, name: &str, title: &str, more: &str) -> PathBuf {
    // 이름이 갈리면 짧은 것이 번호다.
    let id = pm_core::ticket_rules::ticket_ids_in_name(&format!("{name}.md")).pop().unwrap();
    let path = lab.board().join(format!("tickets/{status}/{name}.md"));
    write(&path, &format!("---\nid: {id}\ntitle: {title}\nstatus: {status}\ncreated: '2026-12-01'\ncreated_by: t@t/{TASK}\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\n{more}estimate: small\ndesign: n/a\n---\n\n# {id} — {title}\n\n## 목표\n칸을 더한다.\n"));
    path
}

const PLAIN: &str = "depends_on: []\ntouches: [a]\ntags: [api]\ntier: normal\n";

/// 두 저장소에 원격이 있고 PM 이 열려 있으며, 이 task 의 열린 티켓이 T-0003 부터 다섯, 다른 task 가 하나 있는 홈. T-0003 의 파일 이름은 라운드와 PM 홈의
/// 문서에도 적혀 있고, T-0005 는 T-0004 를 기다린다.
pub fn lab(tag: &str) -> SessionLab {
    static STAGE: Stage<()> = Stage::new();
    SessionLab::staged(&STAGE, "claude", tag, || {
        let lab = SessionLab::opened("claude", tag);
        lab.pm(None, &["config", "task", "new", OTHER]).ok();
        lab.shell(OTHER_PM, &format!("pm bootstrap --task {OTHER}")).ok();
        put(&lab, "open", "T-0003-정산-내려받끼", "정산 내려받끼", PLAIN);
        put(&lab, "open", "T-0004-x", "넷째", PLAIN);
        put(&lab, "open", "T-0005-x", "다섯째", "depends_on:\n- T-0004\ntouches: [a]\ntags: [api]\ntier: normal\n");
        put(&lab, "open", "T-0006-x", "여섯째", PLAIN);
        put(&lab, "open", "T-0007-x", "일곱째", PLAIN);
        write(&lab.board().join("tickets/rounds/T-0004/01-developer.md"), "앞 일은 `tickets/open/T-0003-정산-내려받끼.md` 에 있다\n");
        lab.doc("guide", "title: 안내\ntype: guide\n", "[정산](../../board/tickets/open/T-0003-정산-내려받끼.md) 과 T-0003 을 본다\n");
        lab.commit_board("열린 티켓");
        lab.add_remote();
        (lab, ())
    })
    .0
}

/// 두 저장소와 그 원격의 끝, 고친 파일, 이 PC 의 기록.
pub fn state(lab: &SessionLab) -> Vec<String> {
    let git = |folder: &Path, args: &[&str]| lab.slots.git(folder, args);
    let mut found = vec![lab.slots.leases(), git(&lab.board_remote(), &["rev-parse", "main"]), git(&lab.home_remote(), &["rev-parse", "main"])];
    for folder in [lab.board(), lab.home.clone()] {
        found.extend([git(&folder, &["rev-parse", "HEAD"]), git(&folder, &["status", "--porcelain"])]);
    }
    found
}

/// 그 번호의 티켓 파일(상태 폴더와 이름).
pub fn place(lab: &SessionLab, id: &str) -> String {
    let tickets = lab.board().join("tickets");
    let mut found = Vec::new();
    for status in crate::common::STATUS_DIRS {
        let Ok(entries) = std::fs::read_dir(tickets.join(status)) else { continue };
        found.extend(entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).filter(|name| name.starts_with(&format!("{id}-"))).map(|name| format!("{status}/{name}")));
    }
    assert_eq!(found.len(), 1, "{id}: {found:?}");
    found.remove(0)
}

pub fn ticket(lab: &SessionLab, id: &str) -> String {
    std::fs::read_to_string(lab.board().join("tickets").join(place(lab, id))).unwrap()
}

/// 미리보기와 견주며 돌리고, 되면 그 출력이다. 되면 두 저장소가 원격과 같다.
pub fn done(lab: &SessionLab, args: &[&str]) -> String {
    let run = lab.rename(args);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{args:?} {run:?}");
    assert_eq!(lab.slots.git(&lab.board(), &["rev-parse", "HEAD"]), lab.slots.git(&lab.board_remote(), &["rev-parse", "main"]));
    assert_eq!(lab.slots.git(&lab.home, &["rev-parse", "HEAD"]), lab.slots.git(&lab.home_remote(), &["rev-parse", "main"]));
    run.out
}

/// 거절하고 아무것도 바꾸지 않는다. 표준 오류의 글이다.
pub fn refused(lab: &SessionLab, args: &[&str]) -> String {
    let before = state(lab);
    let run = lab.rename(args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?} {run:?}");
    assert_eq!(state(lab), before, "{args:?}");
    run.err
}

/// 글에 나온 명령을 터미널에서 그대로 친다.
pub fn typed(lab: &SessionLab, command: &str) -> Run {
    let words = shell_words(command);
    assert_eq!(words[0], "pm", "{command}");
    lab.pm(None, &words[1..].iter().map(String::as_str).collect::<Vec<_>>()).run.unwrap()
}

/// 글에 백틱으로 나온 명령들.
pub fn commands(shown: &str) -> Vec<String> {
    shown.split('`').skip(1).step_by(2).filter(|text| text.starts_with("pm ")).map(str::to_string).collect()
}

fn members(lab: &SessionLab, cluster: &str) -> Vec<String> {
    let text = std::fs::read_to_string(lab.board().join(format!("tickets/clusters/{cluster}.md"))).unwrap_or_default();
    text.lines().filter_map(|line| line.trim().strip_prefix("- ")).map(str::to_string).collect()
}

#[test]
fn each_field_is_changed_by_one_command() {
    let lab = lab("edit-fields");
    for (args, said, written) in [
        (&["--depends", "T-0004, T-0006"][..], "먼저 끝낼 티켓: +T-0004, +T-0006", "depends_on:\n- T-0004\n- T-0006\n"),
        (&["--depends", "-T-0004,+T-0007"], "먼저 끝낼 티켓: -T-0004, +T-0007", "depends_on:\n- T-0006\n- T-0007\n"),
        (&["--depends", "none"], "먼저 끝낼 티켓: -T-0006, -T-0007", "depends_on: []\n"),
        (&["--touches", "+b/c.rs"], "고칠 파일: +b/c.rs", "touches:\n- a\n- b/c.rs\n"),
        (&["--touches", "none"], "고칠 파일: -a, -b/c.rs", "touches:\n- none\n"),
        (&["--tag", "ui"], "태그: -api, +ui", "tags:\n- ui\n"),
        (&["--tier", "hard", "--estimate", "large", "--design", "required"], "난이도: normal → hard", "tier: hard\n"),
        (&["--move-to", OTHER], "task: main → coupon", "created_by: t@t/coupon\n"),
    ] {
        let out = done(&lab, &[&["board", "edit", "T-0003"], args].concat());
        assert!(out.starts_with("바꾼 것\n") && out.contains(&format!("  T-0003 {said}\n")), "{args:?}\n{out}");
        assert!(out.trim_end().lines().last().unwrap().starts_with("되돌리기: `pm undo "), "{out}");
        let text = ticket(&lab, "T-0003");
        assert!(text.contains(written), "{args:?}\n{text}");
    }
    let log = lab.slots.git(&lab.board(), &["log", "-2", "--format=%s"]);
    assert_eq!(log, "edit T-0003 (task)\nedit T-0003 (난이도, 크기, 설계)\n");
    // 같은 값이면 커밋하지 않는다.
    let before = state(&lab);
    assert_eq!(done(&lab, &["board", "edit", "T-0003", "--tier", "hard"]), "바꿀 것이 없다\n");
    assert_eq!(state(&lab), before);
}

/// S1. 여러 장을 한 번에 옮긴다. 못 옮기는 것이 있으면 하나도 옮기지 않고, 까닭에 적힌 명령을 차례로 치면 된다.
#[test]
fn tickets_move_together_or_not_at_all() {
    let lab = lab("edit-move");
    let five = ["T-0003", "T-0004", "T-0005", "T-0006", "T-0007"];
    let out = done(&lab, &[&["board", "edit"], &five[..], &["--move-to", OTHER]].concat());
    assert_eq!(out.matches("task: main → coupon").count(), 5, "{out}");
    assert_eq!(lab.slots.git(&lab.board(), &["log", "-1", "--format=%s"]), "edit T-0003, T-0004, T-0005 외 2장 (task)\n");

    lab.assigned("developer", "T-0001");
    let said = refused(&lab, &["board", "edit", "T-0001", "T-0002", "T-0003", "T-0099", "--move-to", TASK]);
    for line in [
        "바꿀 것\n  T-0003 task: coupon → main\n",
        "알릴 것\n  이미 그 값이라 바꾸지 않는다: T-0001, T-0002\n",
        "  T-0099: 그런 티켓이 없다. 번호 보기: `pm board list`\n",
        "할 수 있는 것만: `pm board edit T-0003 --move-to main`\n바뀐 것 없음\n",
    ] {
        assert!(said.contains(line), "{line}\n{said}");
    }
    assert!(!said.contains("  T-0001") && !said.contains("  T-0002"), "{said}");
    let said = refused(&lab, &["board", "edit", "T-0001", "--move-to", OTHER]);
    assert!(said.contains("  T-0001: 잡은 티켓이고 developer 가 일하는 중이다. 먼저 거두고 놓는다: `pm session end developer --force`, `pm board unclaim T-0001 --task main`\n"), "{said}");
    let fixes = commands(&said);
    assert_eq!(fixes.len(), 2, "{said}");
    let from_terminal = lab.pm(None, &["board", "edit", "T-0001", "--move-to", OTHER]).run.unwrap();
    for command in commands(&from_terminal.err) {
        let run = typed(&lab, &command);
        assert_eq!(run.code, 0, "{command} {run:?}");
    }
    let out = done(&lab, &["board", "edit", "T-0001", "--move-to", OTHER]);
    assert!(out.contains(&format!("  묶음 {CLUSTER} 에서 뺌: T-0001 (남은 멤버 T-0002)\n")), "{out}");
    assert_eq!((members(&lab, CLUSTER), members(&lab, "C-T-0001")), (vec!["T-0002".to_string()], vec!["T-0001".to_string()]));
    assert!(ticket(&lab, "T-0001").contains("cluster: C-T-0001\n"));
    // 없는 task 는 있는 것을 보인다.
    assert!(refused(&lab, &["board", "edit", "T-0003", "--move-to", "nowhere"]).contains("task nowhere 이 없다. 있는 task: "));
}

/// 이미 그 값인 티켓은 번호로 알린다. 다른 task 가 잡은 티켓은 만든 task 로 옮겨도 그대로가 아니다.
#[test]
fn an_unchanged_ticket_is_named() {
    let lab = lab("edit-same");
    done(&lab, &["board", "edit", "T-0003", "--move-to", OTHER]);
    let out = done(&lab, &["board", "edit", "T-0003", "T-0004", "T-0005", "--move-to", OTHER]);
    assert!(out.contains("  T-0004 task: main → coupon\n  T-0005 task: main → coupon\n알릴 것\n  이미 그 값이라 바꾸지 않는다: T-0003\n"), "{out}");
    let path = lab.board().join("tickets/claimed/T-0002-x.md");
    write(&path, &std::fs::read_to_string(&path).unwrap().replace("claimed_by: t@t/main", "claimed_by: t@t/coupon"));
    lab.commit_board("다른 task 가 잡음");
    let before = state(&lab);
    let run = lab.pm(None, &["board", "edit", "T-0002", "--move-to", TASK]).run.unwrap();
    assert!(run.code == 1 && run.err.contains("  T-0002: 잡은 티켓이다. 먼저 놓는다: `pm board unclaim T-0002 --task coupon`\n"), "{run:?}");
    assert_eq!(state(&lab), before);
}

/// `-` 로 시작하는 값도 보인 명령을 그대로 치면 된다. 앱은 JSON 의 명령을 나눠 부른다.
#[test]
fn the_shown_command_runs_as_it_is() {
    let lab = lab("edit-dash");
    for args in [
        &["board", "edit", "T-0003", "--title=- 정산"][..],
        &["board", "edit", "T-0003", "--depends=-T-0004", "--tag=-api"],
        &["board", "discard", "T-0003", "--reason=-잘못"],
        &["board", "reopen", "T-0003", "--reason=--force"],
        &["board", "discard", "T-0003", "--into=T-0004", "--reason=--dry-run"],
    ] {
        let shown = lab.pm(None, &[args, &["--dry-run"]].concat()).ok();
        let json = lab.pm(None, &[args, &["--dry-run", "--json"]].concat()).ok();
        let command = pm_pycompat::pyjson::loads(json.trim_end()).unwrap().get("command").unwrap().as_str().unwrap().to_string();
        assert_eq!(commands(&shown).last(), Some(&command));
        let run = typed(&lab, &command);
        assert!(run.code == 0 && run.out.contains("되돌리기: "), "{command} {run:?}");
    }
    assert!(ticket(&lab, "T-0003").contains("--dry-run (T-0004 에 합침)"));
}

/// 묶음의 모두가 함께 가면 묶음도 그대로다. git 이 무시하는 문서는 고치지 않고 알린다.
#[test]
fn a_whole_cluster_moves_together() {
    let lab = lab("edit-whole");
    lab.pm(Some(PM_SESSION), &["board", "cluster", "new", "pay", "--tickets", "T-0006,T-0007", "--task", TASK]).ok();
    let out = done(&lab, &["board", "edit", "T-0006", "T-0007", "--move-to", OTHER]);
    assert!(!out.contains("묶음") && members(&lab, "C-pay") == ["T-0006", "T-0007"] && ticket(&lab, "T-0006").contains("cluster: C-pay\n"), "{out}");

    let ignored = ".project_manager/wiki/domain/mine.md";
    let text = "T-0003-정산-내려받끼.md\n";
    write(&lab.home.join(ignored), text);
    let exclude = lab.home.join(".git/info/exclude");
    write(&exclude, &(std::fs::read_to_string(&exclude).unwrap_or_default() + "mine.md\n"));
    let out = done(&lab, &["board", "edit", "T-0003", "--title", "정산 내려받기"]);
    assert!(out.contains(&format!("git 이 무시하는 문서라 옛 파일 이름을 그대로 둔다: {ignored}\n")) && lab.read(ignored) == text, "{out}");
}

/// S2. 제목, 첫 제목줄, 파일 이름과 그 이름을 적은 글이 함께 바뀐다.
#[test]
fn a_new_title_moves_the_file_and_the_links_to_it() {
    let lab = lab("edit-title");
    let links = |lab: &SessionLab| lab.pm(None, &["board", "lint"]).run.unwrap().out.matches("wikilink").count();
    let broken = links(&lab);
    let out = done(&lab, &["board", "edit", "T-0003", "--title", "정산 내려받기"]);
    for line in ["T-0003 제목: 정산 내려받끼 → 정산 내려받기", "파일 이름: T-0003-정산-내려받끼.md → T-0003-정산-내려받기.md", "그 파일 이름을 적은 곳: 티켓과 라운드 1곳 (파일 1개)", "그 파일 이름을 적은 곳: PM 홈 문서 1곳 (파일 1개)"] {
        assert!(out.contains(&format!("  {line}\n")), "{line}\n{out}");
    }
    assert_eq!(place(&lab, "T-0003"), "open/T-0003-정산-내려받기.md");
    assert!(ticket(&lab, "T-0003").contains("\n# T-0003 — 정산 내려받기\n"));
    assert!(lab.remote_text(".project_manager/wiki/domain/guide.md").ends_with("[정산](../../board/tickets/open/T-0003-정산-내려받기.md) 과 T-0003 을 본다\n"));
    assert!(std::fs::read_to_string(lab.board().join("tickets/rounds/T-0004/01-developer.md")).unwrap().contains("T-0003-정산-내려받기.md"));
    assert_eq!(links(&lab), broken);
    // 대소문자만 다른 이름도 파일이 하나다.
    done(&lab, &["board", "edit", "T-0004", "--title", "Coupon"]);
    done(&lab, &["board", "edit", "T-0004", "--title", "coupon"]);
    assert!(place(&lab, "T-0004").eq_ignore_ascii_case("open/T-0004-coupon.md"));
}

#[test]
fn dependencies_must_be_live_tickets_without_a_loop() {
    let lab = lab("edit-depends");
    done(&lab, &["board", "discard", "T-0007", "--reason", "필요 없음"]);
    for (id, depends, said) in [
        ("T-0003", "T-0099", "T-0099 티켓이 없다"),
        ("T-0003", "+T-0007", "T-0007 는 버린 티켓이라 먼저 끝낼 수 없다"),
        ("T-0003", "T-0003", "T-0003 는 자기 자신이라 먼저 끝낼 수 없다"),
        ("T-0004", "T-0005", "먼저 끝낼 티켓이 돌고 돈다: T-0004 → T-0005 → T-0004"),
    ] {
        let run = refused(&lab, &["board", "edit", id, "--depends", depends]);
        assert!(run.contains(said), "{said}\n{run}");
    }
    // 만들 때도 같은 확인이다.
    write(&lab.board().join("tickets/_template.md"), &crate::session_support::shipped(".project_manager/wiki/tickets/_template.md"));
    lab.commit_board("양식");
    let before = state(&lab);
    let run = lab.pm(Some(PM_SESSION), &["board", "new", "새 일", "--task", TASK, "--touches", "a", "--depends", "T-0099, T-0007"]).run.unwrap();
    assert!(run.code == 1 && run.err.contains("T-0099 티켓이 없다\nT-0007 는 버린 티켓이라"), "{run:?}");
    assert_eq!(state(&lab), before);
    let run = lab.pm(Some(PM_SESSION), &["board", "new", "새 일", "--task", TASK, "--touches", "a", "--depends", "T-0003, T-0004"]).ok();
    assert!(run.contains("T-0008"), "{run}");
    let text = ticket(&lab, "T-0008");
    assert!(text.contains("depends_on:\n- T-0003\n- T-0004\n") && !text.contains("blocks"), "{text}");
}

/// S7. 만든 묶음에 더하고 뺀다. 전체를 보는 리뷰가 있으면 더하지 않는다.
#[test]
fn clusters_take_and_give_members() {
    let lab = lab("edit-cluster");
    let out = done(&lab, &["board", "edit", "T-0003", "--cluster", CLUSTER]);
    assert!(out.contains(&format!("  T-0003 묶음: 없음 → {CLUSTER}\n")), "{out}");
    assert_eq!(members(&lab, CLUSTER), ["T-0001", "T-0002", "T-0003"]);
    lab.pm(Some(PM_SESSION), &["board", "cluster", "new", "pay", "--tickets", "T-0004,T-0006", "--task", TASK]).ok();
    let out = done(&lab, &["board", "edit", "T-0003", "T-0004", "--cluster", "pay"]);
    assert!(out.contains(&format!("묶음 {CLUSTER} 에서 뺌: T-0003 (남은 멤버 T-0001, T-0002)")), "{out}");
    assert_eq!(members(&lab, "C-pay"), ["T-0004", "T-0006", "T-0003"]);
    // 멤버가 없어지면 기록을 지우고 브랜치는 둔다.
    let out = done(&lab, &["board", "edit", "T-0003", "T-0004", "T-0006", "--cluster", "none"]);
    assert!(out.contains("묶음 C-pay 에서 뺌: T-0003, T-0004, T-0006 (남은 멤버가 없어 묶음을 지운다"), "{out}");
    assert!(!lab.board().join("tickets/clusters/C-pay.md").exists());
    for id in ["T-0003", "T-0004", "T-0006"] {
        assert!(ticket(&lab, id).contains(&format!("cluster: C-{id}\n")) && members(&lab, &format!("C-{id}")) == [id], "{id}");
    }
    // 묶음이 없는 티켓은 뺄 것이 없다. 기록을 만들거나 올리지 않는다.
    for id in ["T-0003", "T-0005"] {
        let (before, text) = (state(&lab), ticket(&lab, id));
        assert_eq!(done(&lab, &["board", "edit", id, "--cluster", "none"]), "바꿀 것이 없다\n");
        assert_eq!((state(&lab), ticket(&lab, id)), (before, text), "{id}");
    }
    assert!(!lab.board().join("tickets/clusters/C-T-0005.md").exists());
    assert!(refused(&lab, &["board", "edit", "T-0003", "--cluster", "nowhere"]).contains(&format!("묶음 C-nowhere 이 없다. 열린 묶음: {CLUSTER}")));
}

#[test]
fn a_cluster_under_review_takes_no_ticket() {
    let (lab, _) = SessionLab::submitted("edit-review");
    put(&lab, "open", "T-0003-x", "셋째", PLAIN);
    lab.commit_board("열린 티켓");
    lab.add_remote();
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok();
    let said = refused(&lab, &["board", "edit", "T-0003", "--cluster", CLUSTER]);
    assert!(said.contains(&format!("code-reviewer 가 묶음 {CLUSTER} 전체를 보는 중이라 티켓을 더할 수 없다. 먼저 거둔다: `pm session end code-reviewer --force`")), "{said}");
    let said = refused(&lab, &["board", "discard", "T-0001", "--reason", "필요 없음"]);
    assert!(said.contains("가 일하는 중이다. 먼저 거둔다: `pm session end "), "{said}");
}

/// 잡은 티켓의 칸은 고치고 일하는 세션을 알린다. 다른 task 의 세션과 다른 사람의 것은 고치지 않는다.
#[test]
fn a_held_ticket_keeps_its_owner() {
    let lab = lab("edit-held");
    lab.assigned("developer", "T-0001");
    let out = done(&lab, &["board", "edit", "T-0001", "--tag", "+ui"]);
    assert!(out.contains("알릴 것\n  developer 가 T-0001 를 일하는 중이다. 바뀐 것을 알린다: `pm session send developer '<글>'`\n"), "{out}");
    let path = lab.board().join("tickets/claimed/T-0002-x.md");
    let text = std::fs::read_to_string(&path).unwrap();
    for (holder, said) in [("kim@k/main", "kim@k/main 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 고친다"), ("t@t/coupon", "task coupon 이 잡았다. 그 PM 에게 말한다: `pm session send pm@coupon '<글>'`")] {
        write(&path, &text.replace("claimed_by: t@t/main", &format!("claimed_by: {holder}")));
        lab.commit_board("잡은 이");
        for args in [["board", "edit", "T-0002", "--tier", "hard"], ["board", "discard", "T-0002", "--reason", "x"]] {
            let run = refused(&lab, &args);
            assert!(run.contains(&format!("  T-0002: {said}\n")), "{run}");
        }
    }
    // 사용자가 터미널에서 부르면 이 PC 의 어느 task 것이든 된다.
    assert_eq!(lab.pm(None, &["board", "edit", "T-0002", "--tier", "hard"]).run.unwrap().code, 0);
}

/// 전체 시험을 기다리는 리뷰의 묶음도 일하는 중이다.
#[test]
fn a_waiting_review_holds_its_cluster() {
    let lab = lab("edit-waiting");
    lab.assigned("developer", "T-0001");
    lab.pm(None, &["session", "end", "developer", "--force", "--task", TASK]).ok();
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        let waiting = pm_core::worktree_records::Waiting { cluster: CLUSTER.into(), name: "code-reviewer".into(), text: "본다".into(), harness: None, model: None, new: false, since: "2026-12-01T00:00:00+00:00".into() };
        records.leases[0].waiting = vec![waiting];
        Ok(())
    })
    .unwrap();
    for args in [["board", "discard", "T-0002", "--reason", "x"], ["board", "edit", "T-0003", "--cluster", CLUSTER]] {
        let said = refused(&lab, &args);
        assert!(said.contains("code-reviewer 가 ") && said.contains("`pm session end code-reviewer --force`"), "{said}");
    }
}

/// 앱이 읽는 JSON. 표준 출력에는 그 한 줄뿐이다.
#[test]
fn json_carries_the_same_lines() {
    let lab = lab("edit-json");
    let read = |run: &Run| pm_pycompat::pyjson::loads(run.out.trim_end()).unwrap_or_else(|error| panic!("{error:?} {run:?}"));
    let pm = |args: &[&str]| lab.pm(Some(PM_SESSION), &[&["board", "edit"], args].concat()).run.unwrap();
    let strings = |value: &pm_pycompat::pyjson::JValue| pm_pycompat::pyjson::dumps(value, pm_pycompat::pyjson::JsonLayout::OneLine);
    let shown = pm(&["T-0003", "T-0099", "--tag", "+ui", "--dry-run", "--json"]);
    assert_eq!((shown.code, shown.out.lines().count()), (0, 1), "{shown:?}");
    let value = read(&shown);
    assert_eq!(value.get("command").unwrap().as_str(), Some("pm board edit T-0003 --tag +ui"));
    assert!(strings(value.get("blocked").unwrap()).starts_with("[[\"T-0099\", "), "{shown:?}");
    let refused = pm(&["T-0003", "T-0099", "--tag", "+ui", "--json"]);
    assert_eq!((refused.code, strings(read(&refused).get("undo").unwrap())), (1, "null".to_string()), "{refused:?}");
    let changed = pm(&["T-0003", "--tag", "+ui", "--json"]);
    let value = read(&changed);
    assert_eq!((changed.code, strings(value.get("changes").unwrap())), (0, "[[\"T-0003\", \"태그: +ui\"]]".to_string()), "{changed:?}");
    assert!(strings(value.get("undo").unwrap()).starts_with("[\"undo\", \""), "{changed:?}");
    assert_eq!(strings(read(&pm(&["T-0003", "--tag", "+ui", "--json"])).get("undo").unwrap()), "null");
}

/// 원격이 거절하면 부르기 전과 같다. 올린 바로 뒤 죽으면 다음 쓰는 명령이 두 저장소를 맞춘다.
#[cfg(unix)]
#[test]
fn a_refused_push_changes_nothing_and_a_cut_one_is_finished() {
    use crate::common::fake_exec::write_executable;
    let lab = lab("edit-cut");
    let edit = ["board", "edit", "T-0003", "--title", "정산 내려받기"];
    let before = state(&lab);
    let hook = lab.board_remote().join("hooks/pre-receive");
    write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let run = lab.pm(Some(PM_SESSION), &edit).run.unwrap();
    assert_eq!((run.code, state(&lab)), (1, before), "{run:?}");
    std::fs::remove_file(&hook).unwrap();

    let pid = lab.slots.tmp.0.join("pid");
    write_executable(&lab.board_remote().join("hooks/post-receive"), &format!("#!/bin/sh\nif [ -e '{0}' ]; then kill -9 $(cat '{0}'); rm '{0}'; fi\n", pid.display()));
    let real = lab.pm_command(Some(PM_SESSION), &edit);
    let mut command = std::process::Command::new("sh");
    for (name, value) in real.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.current_dir(&lab.home).arg("-c").arg("echo $$ > \"$0\"; exec \"$@\"").arg(&pid).arg(real.get_program()).args(real.get_args());
    assert_eq!(lab.run_with(command, "").code, -1);
    assert_eq!(place(&lab, "T-0003"), "open/T-0003-정산-내려받끼.md");
    lab.pm(Some(PM_SESSION), &["log", "add", "note", "제목", "글"]).ok();
    done(&lab, &["board", "edit", "T-0004", "--tag", "ui"]);
    assert_eq!(place(&lab, "T-0003"), "open/T-0003-정산-내려받기.md");
    assert!(lab.remote_text(".project_manager/wiki/domain/guide.md").contains("T-0003-정산-내려받기.md"));
}

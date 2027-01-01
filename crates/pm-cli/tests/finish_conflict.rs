//! 종결의 재배치 충돌 — 낸 세션이 풀고, 같은 종결이 잇고, 되돌린다.

use crate::common::saved::Stage;
use crate::session_support::{write, Follower, SessionLab, BRANCH, CLUSTER, PM_SESSION, SLOT};

const CONFLICT: &str = "재배치 충돌. 통합 브랜치의 새 변경과 겹친다.";

/// 두 세션이 `a/x.txt` 와 `b/y.txt` 를 하나씩 고쳐 냈고 리뷰가 끝나 종결만 남은 홈. `test` 는 `a/` 의 시험이다.
pub fn ready(tag: &str, test: &str) -> SessionLab {
    static STAGE: Stage<()> = Stage::new();
    if test.is_empty() {
        return SessionLab::staged(&STAGE, "claude", tag, || (reviewed(tag, test), ())).0;
    }
    reviewed(tag, test)
}

fn reviewed(tag: &str, test: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    lab.module("order", &["a/**"], &[], test);
    lab.open_integration();
    lab.open_pm();
    for (name, ticket, file) in [("developer-order", "T-0001", "a/x.txt"), ("developer", "T-0002", "b/y.txt")] {
        let session = lab.assigned(name, ticket);
        lab.edit(&session, &lab.slot().join(file), &format!("{name} 의 글\n")).ok();
        lab.fill_round(&session, &format!("{ticket}/01-developer.md"), "한 일");
        lab.shell(&session, "pm session submit").ok();
    }
    let reviewer = lab.assigned_review(CLUSTER);
    for ticket in ["T-0001", "T-0002"] {
        lab.write_review(&reviewer, &format!("{ticket}/02-code-reviewer.md"), &[], &[]);
    }
    lab.submit_review(&reviewer);
    lab.shell(PM_SESSION, "pm session inbox").ok();
    for ticket in ["T-0001", "T-0002"] {
        let path = lab.board().join(format!("tickets/claimed/{ticket}-x.md"));
        write(&path, &std::fs::read_to_string(&path).unwrap().replace("- [ ] 구현", "- [x] 구현"));
    }
    lab
}

/// 다른 사람이 main 에서 그 파일들을 고쳐 올렸다.
pub fn someone_changes(lab: &SessionLab, files: &[&str]) {
    for file in files {
        write(&lab.shop_remote().join(file), "다른 사람의 글\n");
    }
    lab.slots.git(&lab.shop_remote(), &["commit", "-q", "-am", "다른 사람의 커밋"]);
}

pub fn close(lab: &SessionLab) -> crate::session_support::ToolRun {
    lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main --why '쿠폰 칸이 필요하다'"))
}

fn tip(lab: &SessionLab) -> String {
    lab.slots.git(&lab.slot(), &["rev-parse", BRANCH]).trim().to_string()
}

/// 이미 등록한 세션에 다시 맡긴 일을 읽는다.
fn received(lab: &SessionLab, name: &str) -> String {
    let session = lab.row(name).session;
    lab.shell(&session, "pm session inbox").ok();
    session
}

/// 출력에 나온 명령만으로 충돌을 맡기고, 풀고, 종결한다. 두 커밋이 차례로 충돌해 두 세션이 하나씩 푼다.
#[test]
fn the_authors_solve_their_commits_and_the_same_close_ends() {
    let lab = ready("conflict", "");
    someone_changes(&lab, &["a/x.txt", "b/y.txt"]);
    let pm = Follower::new(&lab);
    let shown = close(&lab).exits(1);
    assert!(shown.contains(&format!("{CONFLICT}\n  a/x.txt   (T-0001, developer-order)\n")), "{shown}");
    let next = lab.shell(PM_SESSION, "pm session").ok();
    assert!(next.contains(&format!("멈춘 일\n  {SLOT}. {CONFLICT} a/x.txt")), "{next}");
    let again = close(&lab).exits(1);
    assert!(again.contains("a/x.txt   (T-0001, developer-order)") && !again.contains("종결할 수 없다"), "다른 까닭 없이 충돌만 낸다: {again}");
    let refused = lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
    assert!(refused.contains(CONFLICT), "{refused}");

    pm.follow(PM_SESSION, &shown, "pm session assign developer-order T-0001");
    let order = received(&lab, "developer-order");
    // 풀지 않았거나 표시가 남은 파일은 받지 않는다.
    lab.fill_round(&order, "T-0001/03-developer.md", "충돌을 풂");
    let submit = "pm session submit T-0001";
    let left = lab.shell(&order, submit).exits(1);
    assert!(left.contains("재배치 충돌을 풀지 않았다.\n  a/x.txt") && left.contains(" --add a/x.txt"), "{left}");
    let path = lab.slot().join("a/x.txt");
    let marked = std::fs::read_to_string(&path).unwrap();
    lab.edit(&order, &path, &marked).ok();
    let left = lab.shell(&order, submit).exits(1);
    assert!(left.contains("충돌 표시가 남았다: a/x.txt 1행. 고친 뒤 같은 명령을 부른다"), "{left}");
    lab.edit(&order, &path, "두 글을 합침\n").ok();
    let next = lab.shell(&order, submit).exits(1);
    assert!(next.contains("재배치를 이어 갔다. 다음 커밋도 충돌한다.\n  b/y.txt   (T-0002, developer)"), "{next}");

    // 앞 세션은 자기 것을 풀었으므로 넘긴다. 같은 종결이 다음 세션을 알려 준다.
    lab.shell(PM_SESSION, "pm session end developer-order --force").ok();
    let shown = close(&lab).exits(1);
    pm.follow(PM_SESSION, &shown, "pm session assign developer T-0002");
    let other = received(&lab, "developer");
    lab.fill_round(&other, "T-0002/03-developer.md", "충돌을 풂");
    lab.edit(&other, &lab.slot().join("b/y.txt"), "둘째도 합침\n").ok();
    let out = lab.shell(&other, "pm session submit T-0002").ok();
    assert!(out.contains("재배치를 이어 끝냈다\n"), "{out}");
    let round = std::fs::read_to_string(lab.round("T-0002/03-developer.md")).unwrap();
    assert!(round.contains("\"rebased\": [\"a/x.txt\", \"b/y.txt\"]"), "{round}");
    assert!(!lab.slots.leases().contains("solving"), "{}", lab.slots.leases());

    // 앞에서 거둔 라운드에 글이 남아 있다. 고칠 것이 없으면 그대로 낸다.
    pm.follow(PM_SESSION, &close(&lab).exits(1), "pm session assign developer-order T-0001");
    let order = lab.launched();
    lab.join(&order);
    lab.shell(&order, "pm session submit T-0001").ok();
    let out = close(&lab).exits(0);
    assert!(out.contains("리뷰 뒤에 푼 충돌: T-0002 (rounds/T-0002/03-developer.md) a/x.txt, b/y.txt."), "{out}");
    assert_eq!(lab.slots.git(&lab.shop_remote(), &["show", "main:a/x.txt"]), "두 글을 합침\n");
    assert_eq!(lab.slots.git(&lab.shop_remote(), &["show", "main:b/y.txt"]), "둘째도 합침\n");
}

/// 되돌리면 브랜치의 끝과 파일이 시작하기 전과 같다. 되돌릴 것이 없어도 0 이다.
#[test]
fn calling_off_restores_the_slot() {
    let lab = ready("calloff", "");
    someone_changes(&lab, &["a/x.txt"]);
    let before = tip(&lab);
    let shown = close(&lab).exits(1);
    write(&lab.slot().join("new.txt"), "새 파일\n");
    let pm = Follower::new(&lab);
    let out = pm.follow(PM_SESSION, &shown, "pm worktree rebase work/shop_1 --abort");
    assert_eq!(out, "work/shop_1 을 시작하기 전으로 되돌렸다\n추적하지 않는 파일은 남아 있다: new.txt\n");
    assert_eq!((tip(&lab), std::fs::read_to_string(lab.slot().join("a/x.txt")).unwrap()), (before, "developer-order 의 글\n".into()));
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "?? new.txt\n");
    let out = lab.shell(PM_SESSION, "pm worktree rebase work/shop_1 --abort").ok();
    assert_eq!(out, "work/shop_1 에 되돌릴 것이 없다\n");
}

/// 강제로 끊긴 재배치는 잇지 않고 되돌리는 줄을 낸다. 되돌린 뒤 다시 충돌하면 처음부터 풀 수 있다.
#[test]
fn a_broken_rebase_is_only_called_off() {
    let lab = ready("broken", "");
    someone_changes(&lab, &["a/x.txt"]);
    let shown = close(&lab).exits(1);
    let pm = Follower::new(&lab);
    pm.follow(PM_SESSION, &shown, "pm session assign developer-order T-0001");
    let order = received(&lab, "developer-order");
    lab.fill_round(&order, "T-0001/03-developer.md", "충돌을 풂");
    lab.edit(&order, &lab.slot().join("a/x.txt"), "합침\n").ok();
    let stopped = lab.slots.git(&lab.slot(), &["rev-parse", "--git-path", "rebase-merge/stopped-sha"]);
    std::fs::remove_file(lab.slot().join(stopped.trim())).unwrap();
    let text = lab.shell(&order, "pm session submit T-0001").exits(1);
    assert!(text.contains("work/shop_1 의 재배치가 강제로 끊겨 이을 수 없다.") && text.contains("`pm session send pm '"), "{text}");
    let shown = close(&lab).exits(1);
    assert!(shown.contains("강제로 끊겨") && !shown.contains("assign"), "{shown}");
    pm.follow(PM_SESSION, &shown, "pm worktree rebase work/shop_1 --abort");
    assert!(lab.shell(PM_SESSION, "pm session end developer-order --force").ok().contains("developer-order"));
    // 거둔 라운드에 글이 있어 그 라운드를 먼저 낸다.
    pm.follow(PM_SESSION, &close(&lab).exits(1), "pm session assign developer-order T-0001");
    let order = lab.launched();
    lab.join(&order);
    lab.shell(&order, "pm session submit T-0001").ok();
    assert!(close(&lab).exits(1).contains("a/x.txt   (T-0001, developer-order)"));
}

/// 푼 뒤 시험이 실패하면 재배치는 끝난 채이고, 고쳐서 내면 푼 파일까지 시험하고 끝난다.
#[test]
fn failed_tests_after_solving_are_run_again() {
    let lab = ready("solvedred", "git grep --no-index -q -e developer-order -e good -- a/x.txt");
    someone_changes(&lab, &["a/x.txt"]);
    let shown = close(&lab).exits(1);
    let pm = Follower::new(&lab);
    pm.follow(PM_SESSION, &shown, "pm session assign developer-order T-0001");
    let order = received(&lab, "developer-order");
    lab.fill_round(&order, "T-0001/03-developer.md", "충돌을 풂");
    let path = lab.slot().join("a/x.txt");
    lab.edit(&order, &path, "bad\n").ok();
    let red = lab.shell(&order, "pm session submit T-0001").exits(1);
    assert!(red.contains("재배치를 이어 끝냈다") && red.contains("시험이 실패해 커밋하지 않았다."), "{red}");
    let red = lab.shell(&order, "pm session submit T-0001").exits(1);
    assert!(red.contains("시험이 실패해"), "바뀐 파일이 없어도 다시 시험한다: {red}");
    lab.edit(&order, &path, "good\n").ok();
    lab.shell(&order, "pm session submit T-0001").ok();
    close(&lab).exits(0);
    assert_eq!(lab.slots.git(&lab.shop_remote(), &["show", "main:a/x.txt"]), "good\n");
}

/// 푼 파일을 남이 또 고치고 있으면 그것을 두고 자기 파일만 낸다. 푼 파일까지 견주면 몇 번을 불러도 멈춘다. 맡은 세션과 PM 이 같다.
#[test]
fn a_solved_file_changed_again_by_someone_else_does_not_stop_the_commit() {
    let (lab, developer) = SessionLab::submitted("solvedleft");
    solved_then_left(&lab, &developer, "pm session submit T-0001", "");

    let lab = SessionLab::new("solvedleft-pm");
    lab.cluster(&["T-0001"]);
    lab.ticket("T-0001", "pm-direct", "n/a");
    lab.commit_board("PM 이 고치는 티켓");
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.shell(PM_SESSION, "pm session submit T-0001 '쿠폰 칸'").ok();
    solved_then_left(&lab, PM_SESSION, "pm session submit T-0001 '충돌을 풂'", "work/shop_1/");
}

/// `session` 이 낸 `a/x.txt` 의 충돌을 풀고, 시험이 실패한 뒤, 남이 또 고친 그 파일을 두고 `c/new.txt` 만 낸다. `at` 은 `--leave` 의 경로 앞에 붙는다.
fn solved_then_left(lab: &SessionLab, session: &str, submit: &str, at: &str) {
    lab.open_integration();
    someone_changes(lab, &["a/x.txt"]);
    lab.slots.git(&lab.slot(), &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
    lab.pm(None, &["config", "verify", "shop", "command: git grep --no-index -q -e good -- c"]).ok();
    let shown = lab.shell(PM_SESSION, "pm worktree rebase work/shop_1 --onto origin/main").exits(1);
    assert!(shown.contains("재배치 충돌") && shown.contains("a/x.txt"), "{shown}");
    if session != PM_SESSION {
        lab.shell(PM_SESSION, "pm session assign developer T-0001 '충돌을 푼다'").ok();
        lab.shell(session, "pm session inbox").ok();
        lab.fill_round(session, "T-0001/02-developer.md", "충돌을 풂");
    }
    lab.edit(session, &lab.slot().join("a/x.txt"), "두 글을 합침\n").ok();
    let red = lab.shell(session, submit).exits(1);
    assert!(red.contains("재배치를 이어 끝냈다") && red.contains("시험이 실패해 커밋하지 않았다."), "{red}");

    write(&lab.slot().join("a/x.txt"), "남의 글\n");
    lab.edit(session, &lab.slot().join("c/new.txt"), "good\n").ok();
    let out = lab.shell(session, &format!("{submit} --leave {at}a/x.txt")).exits(0);
    assert!(out.contains("시험: 전체 통과"), "{out}");
    assert_eq!(lab.files_of("HEAD"), ["c/new.txt"]);
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), " M a/x.txt\n");
}

/// 맡은 세션은 티켓의 임시 폴더에 쓸 수 있고 다른 티켓의 것에는 쓰지 못한다. 종결이 지운다.
#[test]
fn an_assigned_session_writes_in_the_ticket_folder() {
    let lab = SessionLab::opened("claude", "tmpfolder");
    let out = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").ok();
    let line = "  임시 폴더 .project_manager/.local/tmp/T-0001 (묶음을 닫을 때 지운다)\n";
    assert!(out.contains(line), "{out}");
    let session = lab.launched();
    assert!(lab.join(&session).contains(line));
    let folder = |ticket: &str| lab.home.join(".project_manager/.local/tmp").join(ticket);
    assert!(folder("T-0001").is_dir());
    assert_eq!(lab.edit(&session, &folder("T-0001").join("sub/note.txt"), "글\n").denied, None);
    assert!(lab.edit(&session, &folder("T-0002").join("note.txt"), "글\n").denied.is_some());
}

/// 다른 사람이 main 에 파일 하나를 써 올렸다.
fn someone_writes(lab: &SessionLab, file: &str, text: &str) {
    write(&lab.shop_remote().join(file), text);
    lab.slots.git(&lab.shop_remote(), &["add", "-A"]);
    lab.slots.git(&lab.shop_remote(), &["commit", "-q", "-m", "다른 사람의 커밋"]);
}

/// 사용자가 합치다 만 슬롯에서 맡은 세션이 `a/more.txt` 를 더해 냈다. 그 파일은 합친 커밋에만 있다.
fn edited_in_a_merge(tag: &str) -> SessionLab {
    static STAGE: Stage<()> = Stage::new();
    SessionLab::staged(&STAGE, "claude", tag, || (merged_by_hand(tag), ())).0
}

fn merged_by_hand(tag: &str) -> SessionLab {
    let lab = ready(tag, "");
    someone_writes(&lab, "top2.txt", "위\n");
    lab.slots.git(&lab.slot(), &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
    lab.slots.git(&lab.slot(), &["merge", "-q", "--no-ff", "--no-commit", "origin/main"]);
    assert!(close(&lab).exits(1).contains("하다 만 합침이 있다"));
    lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '합침을 끝낸다'").ok();
    let order = received(&lab, "developer-order");
    lab.fill_round(&order, "T-0001/03-developer.md", "합침을 끝냄");
    lab.edit(&order, &lab.slot().join("a/more.txt"), "더한 것\n").ok();
    lab.shell(&order, "pm session submit T-0001").ok();
    assert_eq!(lab.slots.git(&lab.slot(), &["log", "-1", "--format=%P"]).split_whitespace().count(), 2);
    lab
}

fn on_remote(lab: &SessionLab, file: &str) -> String {
    lab.slots.git(&lab.shop_remote(), &["show", &format!("main:{file}")])
}

/// 합친 커밋에만 든 고침은 원격이 앞서도 통합 브랜치에 든다. 합친 뒤에 끊겨도 같은 종결이 리뷰를 다시 청하지 않고 끝난다.
#[test]
fn edits_in_a_merge_reach_the_integration_branch() {
    let lab = edited_in_a_merge("mergeedit");
    someone_writes(&lab, "top3.txt", "위 둘\n");
    let hook = lab.shop_remote().join(".git/hooks/pre-receive");
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let stopped = close(&lab).exits(1);
    assert!(stopped.contains("재배치하지 않는다") && stopped.contains("거절했다"), "{stopped}");
    std::fs::remove_file(&hook).unwrap();
    close(&lab).exits(0);
    for (file, text) in [("a/more.txt", "더한 것\n"), ("a/x.txt", "developer-order 의 글\n"), ("b/y.txt", "developer 의 글\n"), ("top2.txt", "위\n"), ("top3.txt", "위 둘\n")] {
        assert_eq!(on_remote(&lab, file), text, "{file}");
    }
}

/// 재배치하지 못하는 브랜치가 원격과 겹치면 합침 충돌이다. 되돌리기, 풀기, 이어 하기가 재배치와 같다.
#[test]
fn a_branch_that_cannot_be_rebased_meets_a_merge_conflict() {
    let lab = edited_in_a_merge("mergeconflict");
    someone_changes(&lab, &["a/x.txt"]);
    let before = tip(&lab);
    let shown = close(&lab).exits(1);
    assert!(shown.contains("합침 충돌. 통합 브랜치의 새 변경과 겹친다.\n  a/x.txt\n"), "{shown}");
    Follower::new(&lab).follow(PM_SESSION, &shown, "pm worktree rebase work/shop_1 --abort");
    assert_eq!((tip(&lab), lab.slots.git(&lab.slot(), &["status", "--porcelain"])), (before, String::new()));

    assert!(close(&lab).exits(1).contains("합침 충돌"));
    lab.shell(PM_SESSION, "pm session assign developer-order T-0001 '충돌을 푼다'").ok();
    let order = received(&lab, "developer-order");
    lab.fill_round(&order, "T-0001/04-developer.md", "충돌을 풂");
    lab.edit(&order, &lab.slot().join("a/x.txt"), "두 글을 합침\n").ok();
    lab.shell(&order, "pm session submit T-0001").ok();
    close(&lab).exits(0);
    assert_eq!((on_remote(&lab, "a/x.txt"), on_remote(&lab, "a/more.txt")), ("두 글을 합침\n".into(), "더한 것\n".into()));
}

/// `pm worktree rebase` 도 같은 규칙이다. 하다 만 합침이 있으면 푸는 길을 다시 보인다.
#[test]
fn worktree_rebase_keeps_edits_in_a_merge() {
    let lab = edited_in_a_merge("mergeworktree");
    lab.shell(PM_SESSION, "pm session end developer-order --force").ok();
    lab.shell(PM_SESSION, "pm session end developer --force").ok();
    someone_writes(&lab, "top3.txt", "위 둘\n");
    lab.shell(PM_SESSION, "pm worktree rebase work/shop_1 --onto origin/main").ok();
    for file in ["a/more.txt", "top3.txt"] {
        lab.slots.git(&lab.slot(), &["cat-file", "-e", &format!("HEAD:{file}")]);
    }
    someone_changes(&lab, &["a/x.txt"]);
    for _ in 0..2 {
        let shown = lab.shell(PM_SESSION, "pm worktree rebase work/shop_1 --onto origin/main").exits(1);
        assert!(shown.contains("합침 충돌") && shown.contains("pm worktree rebase work/shop_1 --abort"), "{shown}");
    }
}

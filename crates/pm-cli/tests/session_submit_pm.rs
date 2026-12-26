//! PM 의 제출 — 직접 고친 코드, 티켓에 남는 기록, PM 홈의 파일, 확인이 필요한 파일(AT-012).

use crate::release_lab::type_line;
use crate::session_support::{write, SessionLab, ToolRun, BRANCH, CLUSTER, PM_SESSION, SLOT};
use pm_core::git_policy::GRANT_HEAD;
use pm_core::session_rules::submit_records;

/// PM 이 통합 브랜치를 든 슬롯에서 일하는 홈. 다른 작업 폴더는 없다.
fn on_main(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    lab.unprotect();
    lab.open_pm();
    lab.shell(PM_SESSION, &format!("pm worktree switch {SLOT} main")).ok();
    lab
}

fn submit(lab: &SessionLab, rest: &str) -> ToolRun {
    lab.shell(PM_SESSION, format!("pm session submit {rest}").trim_end())
}

fn edit(lab: &SessionLab, file: &str, text: &str) {
    lab.edit(PM_SESSION, &lab.slot().join(file), text).ok();
}

fn published(lab: &SessionLab, file: &str) -> String {
    lab.slots.git(&lab.shop_remote(), &["show", &format!("main:{file}")])
}

fn theirs(lab: &SessionLab, file: &str, text: &str) {
    write(&lab.shop_remote().join(file), text);
    lab.slots.git(&lab.shop_remote(), &["add", "-A"]);
    lab.slots.git(&lab.shop_remote(), &["commit", "-q", "-m", "다른 사람의 커밋"]);
}

/// 파일의 수와 시험 파일을 묻지 않는다. 표시한 파일만 시험하고 커밋해 통합 브랜치에 올린다.
#[test]
fn own_code_is_tested_and_published() {
    let lab = on_main("pmsub-publish");
    for file in ["a/x.txt", "b/y.txt", "c/new.py"] {
        edit(&lab, file, "PM 이 고침\n");
    }
    write(&lab.slot().join("user.txt"), "사용자의 것\n");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains(&format!("코드 올리기      {SLOT} 의 a/x.txt, b/y.txt, c/new.py: `pm session submit '<제목>'`")), "{shown}");
    let refused = submit(&lab, "").exits(1);
    assert!(refused.contains("커밋의 제목이 없다") && refused.contains(&format!("--add {SLOT}/user.txt")) && refused.contains(&format!("--leave {SLOT}/user.txt")), "{refused}");
    assert!(lab.slot_commits().is_empty());
    let out = submit(&lab, &format!("'한 번에 고친다' --leave {SLOT}/user.txt")).ok();
    let sha = lab.slots.git(&lab.slot(), &["rev-parse", "--short=7", "HEAD"]);
    assert!(out.contains("시험: 전체 통과") && out.contains(&format!("커밋: {} 한 번에 고친다", sha.trim())) && out.contains("를 origin/main 에 올렸다"), "{out}");
    assert_eq!(lab.files_of("HEAD"), ["a/x.txt", "b/y.txt", "c/new.py"]);
    assert_eq!(published(&lab, "c/new.py"), "PM 이 고침\n");
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "?? user.txt\n");
    assert!(lab.editing().is_empty());
    assert!(submit(&lab, "").ok().starts_with("낼 것이 없다"));

    // 셸로 바꾼 파일은 적어서 낸다.
    let hint = submit(&lab, "").ok();
    assert!(hint.contains(&format!("표시 없는 변경: {SLOT}/user.txt")), "{hint}");
    submit(&lab, &format!("'셸로 만든 파일' --add {SLOT}/user.txt")).ok();
    assert_eq!(published(&lab, "user.txt"), "사용자의 것\n");
}

/// 원격이 앞섰으면 그 위로 옮겨 다시 시험하고 올린다. 겹치면 고친 뒤 글 없이 잇는다.
#[test]
fn a_remote_ahead_is_rebased_tested_and_published() {
    let lab = on_main("pmsub-behind");
    let count = lab.slots.tmp.0.join("tested");
    lab.pm(None, &["config", "verify", "shop", &format!("command: git log -1 --format=%s >> \"{}\"", count.display())]).ok();
    theirs(&lab, "b/y.txt", "다른 사람\n");
    edit(&lab, "a/x.txt", "PM\n");
    let out = submit(&lab, "'하나'").ok();
    assert!(out.contains("재배치: 원격이 앞섰다. 커밋 1개를 origin/main 위로 옮긴다"), "{out}");
    assert_eq!((published(&lab, "a/x.txt"), published(&lab, "b/y.txt")), ("PM\n".into(), "다른 사람\n".into()));
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 2, "새 바탕에서 다시 시험한다");

    theirs(&lab, "a/x.txt", "다른 사람\n");
    edit(&lab, "a/x.txt", "다시 PM\n");
    let halted = submit(&lab, "'둘'").exits(1);
    assert!(halted.contains(&format!("재배치 충돌. 원격의 새 변경과 겹친다.\n  {SLOT}/a/x.txt")), "{halted}");
    assert!(submit(&lab, "").exits(1).contains("충돌을 풀지 않았다"));
    assert_eq!(published(&lab, "a/x.txt"), "다른 사람\n");
    edit(&lab, "a/x.txt", "둘을 합침\n");
    let out = submit(&lab, "").ok();
    assert!(out.contains("재배치를 이어 끝냈다"), "{out}");
    assert_eq!(published(&lab, "a/x.txt"), "둘을 합침\n");
    assert!(!lab.slots.leases().contains("solving"));
}

/// 시험이 실패하면 커밋하지 않는다. 올리지 못한 커밋은 남고 글 없이 다시 부르면 올린다.
#[test]
fn failures_leave_what_was_done() {
    let lab = on_main("pmsub-fail");
    lab.pm(None, &["config", "verify", "shop", "command: git grep --no-index -q good -- a/x.txt"]).ok();
    edit(&lab, "a/x.txt", "bad\n");
    assert!(submit(&lab, "'하나'").exits(1).contains("시험이 실패해 커밋하지 않았다."));
    assert!(lab.slot_commits().is_empty() && lab.editing().len() == 1);
    edit(&lab, "a/x.txt", "good\n");
    let away = lab.shop_remote().with_extension("away");
    std::fs::rename(lab.shop_remote(), &away).unwrap();
    assert!(submit(&lab, "'하나'").exits(1).contains("커밋은 이 PC 에 있다. 다시: `pm session submit`"));
    assert_eq!(lab.slots.git(&lab.slot(), &["log", "-1", "--format=%s"]), "하나\n");
    std::fs::rename(&away, lab.shop_remote()).unwrap();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("main 에 올리지 않은 커밋이 있다: `pm session submit`"), "{shown}");
    submit(&lab, "").ok();
    assert_eq!(published(&lab, "a/x.txt"), "good\n");

    // 보호 브랜치에는 커밋하지 않는다.
    let path = lab.slots.areas();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("| release |", "| main |")).unwrap();
    edit(&lab, "a/x.txt", "good 둘\n");
    let refused = submit(&lab, "'둘'").exits(1);
    assert!(refused.contains("main 은 보호 브랜치라 커밋하지 않는다") && refused.contains(&format!("`pm config task branch main {SLOT} <이름> --from main`")), "{refused}");
}

/// 티켓을 적으면 커밋이 그 티켓에 남고 PM 이 직접 한 것이 된다. board 에 적지 못해도 다음 제출이 적는다. 맡긴 리뷰의 지적은 종결을 막는다.
#[test]
fn a_ticket_keeps_the_commits_and_a_review_still_blocks() {
    let lab = SessionLab::new("pmsub-ticket");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    lab.unprotect();
    lab.open_pm();
    edit(&lab, "a/x.txt", "쿠폰\n");
    let away = lab.board_remote().with_extension("away");
    std::fs::rename(lab.board_remote(), &away).unwrap();
    assert!(submit(&lab, "T-0001 '쿠폰 칸'").exits(1).contains("커밋은 끝났고 티켓에 적지 못했다"));
    std::fs::rename(&away, lab.board_remote()).unwrap();
    let out = submit(&lab, "").ok();
    assert!(out.contains("티켓: T-0001 에 PM 이 직접 낸 커밋을 적었다"), "{out}");
    let ticket = std::fs::read_to_string(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
    let records = submit_records(&ticket);
    assert_eq!((records.len(), records[0].by.as_str(), records[0].commits.len(), records[0].tests.len()), (1, "pm", 1, 1));
    assert!(ticket.contains("\ntier: pm-direct\n"), "{ticket}");
    assert_eq!(lab.slot_commits(), ["T-0001 쿠폰 칸"]);

    let reviewer = lab.assigned_review(CLUSTER);
    lab.write_review(&reviewer, "T-0001/01-code-reviewer.md", &["F-001"], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    let blocked = lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main --why '까닭'")).exits(1);
    assert!(blocked.contains("T-0001") && blocked.contains("리뷰 확인 입력 미충족"), "{blocked}");
    let refused = submit(&lab, "T-0002 '글'").exits(1);
    assert!(refused.contains("낼 것이 없다"), "{refused}");
}

/// 다른 세션이 하는 티켓과 잡지 않은 티켓은 받지 않는다.
#[test]
fn a_ticket_of_another_is_refused() {
    let lab = SessionLab::new("pmsub-other");
    lab.open_pm();
    lab.assigned("developer", "T-0001");
    edit(&lab, "b/y.txt", "PM\n");
    let refused = submit(&lab, "T-0001 '글'").exits(1);
    assert!(refused.contains("T-0001 는 developer 가 하는 중이다"), "{refused}");
    let out = submit(&lab, "'묶음의 파일 하나'").ok();
    assert!(out.contains(&format!("올리지 않았다. {CLUSTER} 의 묶음 브랜치라 리뷰와 종결에 든다")), "{out}");
    assert_eq!(lab.slots.git(&lab.slot(), &["branch", "--show-current"]).trim(), BRANCH);
}

/// PM 이 고친 문서와 티켓 본문만 저마다의 저장소로 올라간다. 사용자가 고친 것은 이름만 보인다.
#[test]
fn only_own_documents_are_published() {
    let lab = SessionLab::new("pmsub-docs");
    lab.add_remote();
    lab.open_pm();
    let (roadmap, status) = (lab.home.join(".project_manager/wiki/roadmap.md"), lab.home.join(".project_manager/wiki/status.md"));
    let ticket = lab.board().join("tickets/claimed/T-0001-x.md");
    lab.edit(PM_SESSION, &roadmap, "# 로드맵\n").ok();
    let body = std::fs::read_to_string(&ticket).unwrap().replace("- 칸 하나", "- 칸 둘");
    lab.edit(PM_SESSION, &ticket, &body).ok();
    lab.edit(PM_SESSION, &lab.home.join(".project_manager/.local/note.txt"), "메모\n").ok();
    write(&status, "# 사용자의 상태\n");
    let out = submit(&lab, "'로드맵을 적는다'").ok();
    assert!(out.contains("문서: .project_manager/wiki/roadmap.md 를 PM 홈에 올렸다") && out.contains("T-0001-x.md 를 board 에 올렸다") && out.contains(".project_manager/wiki/status.md"), "{out}");
    assert_eq!(lab.remote_text(".project_manager/wiki/roadmap.md"), "# 로드맵\n");
    assert!(lab.slots.git(&lab.board_remote(), &["show", "main:tickets/claimed/T-0001-x.md"]).contains("- 칸 둘"));
    assert_eq!(lab.slots.git(&lab.home, &["status", "--porcelain"]), "?? .project_manager/wiki/status.md\n");

    // 지우기. 문서는 되고 티켓 파일은 되지 않는다.
    lab.shell(PM_SESSION, "pm session remove .project_manager/wiki/roadmap.md").ok();
    let refused = lab.shell(PM_SESSION, "pm session remove .project_manager/board/tickets/claimed/T-0001-x.md").exits(1);
    assert!(refused.contains("엔진이 적는 파일이라") && ticket.exists(), "{refused}");
    submit(&lab, "'로드맵을 지운다'").ok();
    assert!(!lab.slots.git(&lab.home_remote(), &["ls-tree", "-r", "--name-only", "main"]).contains("roadmap.md"));
}

/// 확인이 필요한 파일은 사용자가 적은 한 줄 뒤에 한 번만 커밋된다. 확인한 뒤 시험이 실패했으면 다시 묻지 않는다.
#[test]
fn asked_files_need_one_typed_line_per_commit() {
    let lab = on_main("pmsub-ask");
    let path = lab.slots.areas();
    let text = std::fs::read_to_string(&path).unwrap();
    let place = text.lines().find(|line| line.starts_with("| repo ")).unwrap().split('|').position(|cell| cell.trim() == "ask").unwrap();
    let row = text.lines().find(|line| line.starts_with("| shop ")).unwrap();
    let mut cells: Vec<&str> = row.split('|').collect();
    cells[place] = " gh release delete; file:deploy ";
    std::fs::write(&path, text.replace(row, &cells.join("|"))).unwrap();
    lab.commit_board("ask");
    lab.pm(None, &["config", "verify", "shop", "command: git grep --no-index -q good -- deploy/prod.yml"]).ok();
    edit(&lab, "deploy/prod.yml", "bad\n");
    // 보이기 전에 적은 줄은 통하지 않는다.
    type_line(&lab, PM_SESSION, &format!("{GRANT_HEAD} pm session submit"));
    let ask = submit(&lab, "'배포'").exits(1);
    let line = format!("  {GRANT_HEAD} pm session submit\n");
    assert!(ask.contains("사용자의 확인이 필요한 파일이 바뀌었다: deploy/prod.yml") && ask.contains(&line), "{ask}");
    submit(&lab, "'배포'").exits(1);
    type_line(&lab, PM_SESSION, line.trim());
    assert!(submit(&lab, "'배포'").exits(1).contains("시험이 실패해"));
    edit(&lab, "deploy/prod.yml", "good\n");
    submit(&lab, "'배포'").ok();
    assert_eq!(published(&lab, "deploy/prod.yml"), "good\n");
    // 적지 않은 파일은 묻지 않는다.
    edit(&lab, "b/y.txt", "PM\n");
    submit(&lab, "'적지 않은 파일'").ok();
    assert_eq!(published(&lab, "b/y.txt"), "PM\n");
    edit(&lab, "deploy/prod.yml", "good 둘\n");
    submit(&lab, "'다시'").exits(1);
    assert_eq!(published(&lab, "deploy/prod.yml"), "good\n");
}

/// 고침이 든 합친 커밋이 있으면 원격이 앞서도 재배치하지 않고 합쳐 올린다. 겹치면 고친 뒤 글 없이 잇는다.
#[test]
fn a_merge_with_edits_is_published_whole() {
    let lab = on_main("pmsub-merge");
    theirs(&lab, "b/y.txt", "다른 사람\n");
    let git = |args: &[&str]| lab.slots.git(&lab.slot(), args);
    write(&lab.slot().join("a/x.txt"), "PM\n");
    git(&["commit", "-q", "-am", "하나"]);
    git(&["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
    git(&["merge", "-q", "--no-ff", "--no-commit", "origin/main"]);
    write(&lab.slot().join("a/more.txt"), "합치며 더한 것\n");
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "합침"]);
    theirs(&lab, "top2.txt", "위\n");
    let out = submit(&lab, "").ok();
    assert!(out.contains("재배치하지 않고 origin/main 를 합친다"), "{out}");
    assert_eq!((published(&lab, "a/more.txt"), published(&lab, "a/x.txt"), published(&lab, "top2.txt")), ("합치며 더한 것\n".into(), "PM\n".into(), "위\n".into()));

    // 올리지 못한 합침 위에서 겹쳐도 이어 끝낸다.
    write(&lab.slot().join("a/x.txt"), "PM 둘\n");
    git(&["commit", "-q", "-am", "둘"]);
    // 원격의 작업 폴더는 받은 커밋을 따라오지 않는다.
    lab.slots.git(&lab.shop_remote(), &["reset", "-q", "--hard"]);
    theirs(&lab, "b/other.txt", "곁\n");
    git(&["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
    git(&["merge", "-q", "--no-ff", "--no-commit", "origin/main"]);
    write(&lab.slot().join("a/more.txt"), "다시 더한 것\n");
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "합침 둘"]);
    theirs(&lab, "a/x.txt", "다른 사람\n");
    let told = submit(&lab, "").exits(1);
    assert!(told.contains(&format!("합침 충돌. 원격의 새 변경과 겹친다.\n  {SLOT}/a/x.txt")), "{told}");
    edit(&lab, "a/x.txt", "두 글\n");
    submit(&lab, "").ok();
    assert_eq!((published(&lab, "a/more.txt"), published(&lab, "a/x.txt")), ("다시 더한 것\n".into(), "두 글\n".into()));
}

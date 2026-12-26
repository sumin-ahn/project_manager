//! 1.x 에서 멈춘 일이 2.x 의 역할 세션으로 이어지는가. 양식과 위임 기록은 1.11 의 코드가 만든 꼴이다.

use crate::bridge::put_v111_files;
use crate::common::{hermetic, Run};
use crate::session_review::{decide, finish_as_shown, fixed, shown_command};
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION};
use pm_core::session_rules::submit_records;

pub(crate) fn v1_form(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bridge_v111/rounds").join(name);
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// 1.11 의 양식에서 자리표시를 채운 글.
pub(crate) fn v1_written(name: &str) -> String {
    let mut text = String::new();
    let form = v1_form(name).replace("<설계 통과|수정 후 통과|반려>", "설계 통과");
    let mut rest = form.as_str();
    while let Some(open) = rest.find('<') {
        let close = open + rest[open..].find('>').unwrap();
        let note = rest[open..].starts_with("<!--");
        let close = if note { open + rest[open..].find("-->").unwrap() + 2 } else { close };
        text.push_str(&rest[..open]);
        text.push_str(if note { &rest[open..=close] } else { "적은 글" });
        rest = &rest[close + 1..];
    }
    text + rest
}

/// 1.11 의 리뷰 라운드. `finding` 이 없으면 통과다.
fn v1_review(finding: Option<&str>) -> String {
    let row = finding.map(|id| {
        format!(
            r#"{{"id":"{id}","class":"implementation-defect","severity":"must-fix","authority":"티켓의 목표","evidence":"a/x.txt:1","recommendation":"고친다","fix_contract":{{"location":"a/x.txt:1","failure":"빈 칸을 받는다","design":"빈 칸을 거절한다","test":"a/x.txt","command":"git --version","expected":"git version"}},"design_change":false}}"#
        )
    });
    let (verdict, named) = if finding.is_some() { ("반려", finding.unwrap()) } else { ("통과", "없음") };
    format!(
        "## 리뷰 (code-reviewer · 2026-12-20)\n\n## must-fix\n- {named}\n\n## 판정\n판정: {verdict}\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[{}],\"confirmations\":[]}}\n```\n",
        row.unwrap_or_default()
    )
}

/// 열린 board 를 그대로 둔 채 1.11 의 홈으로 되돌린다.
fn back_to_v111(lab: &SessionLab) {
    let ignore = lab.read(".gitignore");
    put_v111_files(&lab.slots.tmp, &lab.home);
    write(&lab.home.join(".gitignore"), &ignore);
    std::fs::remove_file(lab.home.join(".project_manager/areas.md")).unwrap();
    let _ = std::fs::remove_file(lab.home.join(".project_manager/engine.pin"));
    let conf = lab.read(".project_manager/local.conf");
    write(&lab.home.join(".project_manager/local.conf"), &format!("{conf}runtime.py=python3\nupstream.path=/x\nupstream.rev=abc\ndelegate.enabled=true\n"));
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "1.11"]] {
        lab.slots.git(&lab.home, args);
    }
}

/// 하네스를 PATH 에 두지 않고 `pm <args…>`.
fn update(lab: &SessionLab, args: &[&str]) -> Run {
    let mut command = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.slots.tmp);
    command.arg("--home").arg(&lab.home).args(args).current_dir(&lab.home);
    lab.run_with(command, "")
}

/// 1.11 의 홈으로 되돌린 뒤 넘기고 커밋한다. 그 출력이다.
fn move_over(lab: &SessionLab) -> String {
    back_to_v111(lab);
    let run = update(lab, &["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "넘어옴"]] {
        lab.slots.git(&lab.home, args);
    }
    run.out
}

fn v1_ticket(lab: &SessionLab, id: &str) {
    lab.ticket(id, "", "done");
}

/// 1.x 에서 멈춘 자리마다 넘어온 뒤 보인 명령만으로 종결까지 간다.
#[test]
fn open_tickets_go_on() {
    let lab = SessionLab::new("move-open");
    let ids = ["T-0001", "T-0002", "T-0003", "T-0004", "T-0005"];
    ids.iter().for_each(|id| v1_ticket(&lab, id));
    lab.ticket("T-0005", "", "required");
    lab.cluster(&ids);
    let round = |rel: &str, text: &str| write(&lab.round(rel), text);
    round("T-0001/01-architect.md", &v1_written("architect.md"));
    round("T-0002/01-developer.md", &v1_written("developer-cmd.md"));
    round("T-0003/01-developer.md", &v1_written("developer.md"));
    round("T-0003/02-code-reviewer.md", &v1_review(Some("F-001")));
    round("T-0004/01-developer.md", &v1_form("developer.md"));
    round("T-0005/01-architect.md", &v1_form("architect.md"));
    write(&lab.slot().join("old.txt"), "1.x 의 커밋\n");
    lab.slots.git(&lab.slot(), &["add", "-A"]);
    lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "T-0002 1.x"]);
    lab.commit_board("1.x 의 열린 일");
    let out = move_over(&lab);
    assert!(out.contains("  [board] 열린 일을 2.x 로 이었다: 티켓과 묶음의 머리말 5개, 돌려받은 라운드의 제출 기록 3개\n"), "{out}");
    lab.open_pm();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    for id in ["T-0001", "T-0002", "T-0004"] {
        assert!(shown.contains(&format!("  구현 맡기기      {id} (tier: normal)")), "{shown}");
    }
    decide(&lab, "T-0003", &lab.shell(PM_SESSION, &shown_command(&lab, "pm board review disposition-template")).ok());

    // 설계만 있던 티켓은 새 라운드를, 구현이 멈춘 티켓과 준비만 한 티켓은 1.x 의 라운드를 이어 쓴다.
    let developer = lab.assigned("developer", "T-0001 T-0002 T-0004");
    let old = v1_written("developer-cmd.md");
    let kept = lab.round("T-0002/01-developer.md");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), old, "1.x 의 글이 그대로다");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/02-developer.md", "한 일");
    let refused = lab.shell(&developer, "pm session submit").exits(1);
    for id in ["T-0002", "T-0004"] {
        assert!(refused.contains(&format!("{id}: 01-developer.md 의 `## 배운 점` 절이 비었다")) && refused.contains(&format!("{id}/01-developer.md 의 \"## DoD evidence\" 에 답이 없는")), "{refused}");
    }
    lab.edit(&developer, &kept, &format!("{old}\n- 구현: 다시 확인했다\n\n## 배운 점\n- 없음\n").replace("\n\n- 구현", "\n- 구현").replace("## DoD evidence\n", "## DoD evidence\n- 구현: 다시 확인했다\n")).ok();
    let blank = lab.round("T-0004/01-developer.md");
    lab.edit(&developer, &blank, &format!("{}\n## 배운 점\n- 없음\n", v1_written("developer.md").replace("## DoD evidence\n", "## DoD evidence\n- 구현: 했다\n"))).ok();
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session inbox").ok();

    // 준비만 한 설계는 같은 파일을 이어 쓴다.
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign architect T-0005")).ok();
    let architect = lab.launched();
    lab.join(&architect);
    let design = lab.round("T-0005/01-architect.md");
    assert_eq!(std::fs::read_to_string(&design).unwrap(), v1_form("architect.md"));
    lab.edit(&architect, &design, &format!("{}\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n", v1_written("architect.md"))).ok();
    lab.shell(&architect, "pm session submit").ok();
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign code-reviewer T-0005 --design")).ok();
    let reviewer = lab.launched();
    lab.join(&reviewer);
    lab.write_review(&reviewer, "T-0005/02-code-reviewer.md", &[], &[]);
    lab.shell(&reviewer, "pm session submit").ok();

    // 받아들인 1.x 의 지적은 확인 행으로 이어진다.
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign developer T-0003")).ok();
    lab.shell(&developer, "pm session inbox").ok();
    let fix = lab.round("T-0003/03-developer.md");
    let form = std::fs::read_to_string(&fix).unwrap();
    assert!(form.contains("F-001"), "{form}");
    lab.edit(&developer, &fix, &fixed(&form)).ok();
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "고친 쿠폰\n").ok();
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign developer T-0005")).ok();
    lab.shell(&developer, "pm session inbox").ok();
    lab.edit(&developer, &lab.slot().join("a/y.txt"), "창\n").ok();
    lab.fill_round(&developer, "T-0005/03-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();

    // 1.x 의 커밋까지 본 리뷰 뒤에 닫힌다.
    lab.shell(PM_SESSION, &shown_command(&lab, "pm session assign code-reviewer C-")).ok();
    let shown = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(shown.contains("  제출을 거치지 않은 커밋: ") && shown.contains(" T-0002 1.x"), "{shown}");
    for (id, name) in [("T-0001", "03"), ("T-0002", "02"), ("T-0003", "04"), ("T-0004", "02"), ("T-0005", "04")] {
        lab.write_review(&reviewer, &format!("{id}/{name}-code-reviewer.md"), &[], if id == "T-0003" { &["F-001"] } else { &[] });
    }
    lab.submit_review(&reviewer);
    lab.shell(PM_SESSION, "pm session inbox").ok();
    finish_as_shown(&lab, &ids);
}

/// 하나가 먼저 끝난 열린 묶음에서 넘어온 홈. `loose` 면 1.x 의 커밋이 통합 브랜치에 아직 없다.
fn half_done(tag: &str, loose: bool) -> SessionLab {
    let lab = SessionLab::new(tag);
    for id in ["T-0001", "T-0002"] {
        v1_ticket(&lab, id);
        write(&lab.round(&format!("{id}/01-developer.md")), &v1_written("developer.md"));
        write(&lab.round(&format!("{id}/02-code-reviewer.md")), &v1_review(None));
    }
    let claimed = lab.board().join("tickets/claimed/T-0001-x.md");
    let done = std::fs::read_to_string(&claimed).unwrap().replace("status: claimed", "status: done").replace("- [ ] 구현", "- [x] 구현");
    write(&lab.board().join("tickets/done/T-0001-x.md"), &done);
    std::fs::remove_file(claimed).unwrap();
    if loose {
        write(&lab.slot().join("old.txt"), "1.x 의 커밋\n");
        lab.slots.git(&lab.slot(), &["add", "-A"]);
        lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "T-0001 1.x"]);
    }
    lab.commit_board("하나가 끝난 묶음");
    move_over(&lab);
    let moved = std::fs::read_to_string(lab.board().join("tickets/done/T-0001-x.md")).unwrap();
    assert_eq!(moved, done.replace("design: done", "design: n/a").replace("tags: []\n", "tags: []\ntier: normal\n"));
    for id in ["T-0001", "T-0002"] {
        for name in ["01-developer.md", "02-code-reviewer.md"] {
            let records = submit_records(&std::fs::read_to_string(lab.round(&format!("{id}/{name}"))).unwrap());
            assert_eq!((records.len(), records[0].pm.as_str(), format!("{}.md", records[0].by)), (1, "1.11", name[3..].to_string()));
        }
    }
    lab.open_pm();
    lab
}

/// 열린 묶음에 먼저 끝난 티켓이 있어도 종결이 그 라운드에서 막히지 않는다.
#[test]
fn done_tickets_of_an_open_cluster_close() {
    finish_as_shown(&half_done("move-done", false), &["T-0002"]);
}

/// 합치지 않은 1.x 의 커밋이 있으면 종결이 리뷰를 다시 맡기게 하고, 글의 명령을 따라가면 닫힌다.
#[test]
fn loose_commits_of_a_half_done_cluster_are_reviewed_once_more() {
    let lab = half_done("move-loose", true);
    let refused = lab.shell(PM_SESSION, &shown_command(&lab, "pm finish --cluster")).exits(1);
    assert!(refused.contains("리뷰 뒤에 제출을 거치지 않은 커밋이 있다") && refused.contains(&format!("`pm session assign code-reviewer {CLUSTER} ")), "{refused}");
    let refused = lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).exits(1);
    assert!(refused.contains("`pm board reopen T-0001 --reason"), "{refused}");
    lab.shell(PM_SESSION, "pm board reopen T-0001 --reason '남은 커밋의 리뷰'").ok();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/03-developer.md", "남은 커밋을 확인했다");
    lab.shell(&developer, "pm session submit").ok();
    let reviewer = lab.assigned_review(CLUSTER);
    for round in ["T-0001/04-code-reviewer.md", "T-0002/03-code-reviewer.md"] {
        lab.write_review(&reviewer, round, &[], &[]);
    }
    lab.submit_review(&reviewer);
    lab.shell(PM_SESSION, "pm session inbox").ok();
    finish_as_shown(&lab, &["T-0001", "T-0002"]);
}

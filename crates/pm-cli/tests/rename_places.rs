//! 바꾼 뒤 옛 이름이 남는 자리(AT-016). 이름이나 번호를 적는 기록을 모두 채운 홈에서 바꾸고, 두기로 한 자리만 남는지 본다.
//!
//! 이름이나 번호를 적는 기록을 더하면 `filled` 에 그 기록을 채운다. 고치지 않는 자리면 `changed_part` 에 까닭과 함께 더한다.

use crate::session_support::{write, SessionLab, PM_SESSION, SLOT, TASK};
use pm_infra::fs::listed_names;
use std::path::{Path, PathBuf};

const BILLING_PM: &str = "bbbbbbbb-0000-4000-8000-000000000001";

/// 글에서 `open` 부터 `close` 까지를 모두 뺀다.
fn without(text: &str, open: &str, close: &str) -> String {
    let mut parts = text.split(open);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str(part.split_once(close).map_or("", |(_, rest)| rest));
    }
    out
}

/// 두기로 한 자리를 뺀 글. 여기 옛 이름이 있으면 실패다.
fn changed_part(shown: &str, text: &str) -> String {
    match shown {
        // 갱신이 내려 주는 문서.
        ".project_manager/wiki/pm_role.md" => String::new(),
        // 지난 이름의 칸, 하네스를 띄울 때의 제목, 코드의 경로, git 의 것과 견주는 커밋 제목, 돌린 시험 명령.
        ".project_manager/.local/worktree-leases.json" => {
            let kept = [
                ("\"formerly\": [", "]"),
                ("\"title\": \"", "\""),
                ("\"covers\": [", "]"),
                ("\"editing\": {", "}"),
                ("\"rebased\": [", "]"),
                ("\"loose\": [", "]"),
                ("\"tests\": [", "]"),
            ];
            kept.iter().fold(text.to_string(), |text, (open, close)| without(&text, open, close))
        }
        // 편지를 쓴 때의 세션 이름. 다른 task 의 PM 의 이름은 답할 곳이라 바뀐다.
        ".project_manager/.local/mail.jsonl" => {
            let kept = |line: &&str| !line.contains("\"names\": [\"pm@");
            text.lines().map(|line| if kept(&line) { without(line, "\"names\": [", "]") } else { line.to_string() }).collect::<Vec<_>>().join("\n")
        }
        // 잠금을 마지막으로 쥔 명령.
        _ if shown.starts_with(".project_manager/.local/slot-locks/") => String::new(),
        _ if shown.ends_with(".md") => {
            // 지난 이름의 칸, 코드의 경로와 브랜치의 칸, 제출 기록에 적힌 그때의 이름, log 에 적힌 그때의 task.
            let kept = ["formerly: ", "touches: ", "covers: ", "spike: ", "branch: ", "<!-- pm "];
            let lines = text.lines().filter(|line| !kept.iter().any(|head| line.starts_with(head)));
            without(&lines.collect::<Vec<_>>().join("\n"), "(task:", ")").replace("wip/T-0001", "")
        }
        _ => text.to_string(),
    }
}

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for name in listed_names(folder).unwrap() {
        let path = folder.join(&name);
        if path.is_dir() {
            if ![".git", ".repos", "work"].contains(&name.as_str()) {
                files(&path, found);
            }
        } else {
            found.push(path);
        }
    }
}

/// 파일 이름이나 글에 `old` 가 있는 자리.
fn left(lab: &SessionLab, old: &str) -> Vec<String> {
    let mut all = Vec::new();
    files(&lab.home, &mut all);
    let mut found = Vec::new();
    for path in all {
        let shown = path.strip_prefix(&lab.home).unwrap().display().to_string().replace('\\', "/");
        if shown.contains(old) {
            found.push(shown.clone());
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        found.extend(changed_part(&shown, &text).lines().filter(|line| line.contains(old)).map(|line| format!("{shown}: {line}")));
    }
    found
}

fn append(path: &Path, text: &str) {
    write(path, &(std::fs::read_to_string(path).unwrap_or_default() + text));
}

/// 이름과 번호가 드는 기록을 모두 채운 홈.
fn filled() -> SessionLab {
    let lab = SessionLab::new("places");
    let local = lab.home.join(".project_manager/.local");
    let wiki = lab.home.join(".project_manager/wiki");
    let order = lab.doc("ordermod", "title: 주문\ntype: module\nrepo: shop\ncovers: [a/**]\nneeds: []\ntest: git --version\n", "주문의 본문이다.\n");
    lab.module("other", &["b/**"], &["ordermod"], "");
    write(&lab.home.join("README.md"), "T-0001 과 wip/T-0001\n");
    write(&wiki.join("pm_role.md"), "예: T-0001\n");
    write(&lab.home.join(".project_manager/engine.manifest"), ".project_manager/wiki/pm_role.md\n");
    append(&lab.home.join(".gitignore"), "notes.md\n");
    write(&wiki.join("notes.md"), "T-0001 을 하는 중\n");
    append(&wiki.join("log/current.md"), "\n## [2026-12-25] note | T-0001 (task:alphatask)\n");
    lab.doc("guide", "title: 안내\ntype: guide\n", "[[ordermod]] T-0001\n");
    append(&lab.board().join("areas.md"), "\nT-0001 에서 더했다\n");
    append(&lab.board().join("tickets/claimed/T-0002-x.md"), "\nT-0001, [T-0001](T-0001-x.md), wip/T-0001\n");
    lab.commit_board("글");
    lab.add_remote();
    lab.open_pm();
    assert_eq!(lab.rename(&["config", "task", "rename", TASK, "alphatask"]).code, 0);
    write(&local.join("tasks/_ended/old-20261201/todo.json"), "{\"todos\": [{\"id\": 1, \"text\": \"T-0001 뒤에\", \"done\": false}]}\n");
    lab.pm(None, &["config", "task", "todo", "add", "alphatask", "T-0001 을 본다"]).ok();
    append(&lab.home.join(".project_manager/local.conf"), "delegate.developer.ordermod.harness=claude\ndelegate.developer.ordermod.model=opus\n");

    lab.shell(PM_SESSION, "pm session assign developer-ordermod T-0001 'T-0001 을 한다'").ok();
    let developer = lab.launches()[0].session.clone();
    lab.shell(&developer, "pm session join developer-ordermod --task alphatask").ok();
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "T-0001 의 구현");
    lab.shell(&developer, "pm session submit").ok();
    // 둘째 티켓의 일은 열어 두고, 모듈 문서를 고치는 중이다.
    lab.shell(PM_SESSION, "pm session assign developer-ordermod T-0002 'T-0001 뒤에'").ok();
    lab.shell(&developer, "pm session inbox").ok();
    let text = lab.read(&order);
    assert_eq!(lab.edit(&developer, &lab.home.join(&order), &format!("{text}T-0001 을 배웠다\n")).denied, None);
    assert!(!lab.records().home_editing.is_empty());

    // 맡기며 만든 임시 폴더. 안의 글은 티켓의 기록이 아니다.
    let tmp = local.join("tmp/T-0001");
    assert!(tmp.is_dir(), "맡긴 티켓의 임시 폴더");
    write(&tmp.join("log.txt"), "시험의 출력\n");
    // 다른 task 의 PM 과 주고받은 편지. 쉬는 세션이 없어 편지함에만 남는다(종료 1).
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();
    lab.shell(PM_SESSION, &format!("pm session send pm@billing '임시 파일은 {} 에 있다' --ticket T-0001", tmp.display())).exits(1);
    lab.shell(BILLING_PM, "pm session send pm@alphatask 'T-0001 을 봤다'").exits(1);
    // 확인을 기다리는 제출, 티켓에 적기 전의 PM 의 제출, 푸는 중인 충돌.
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        let value = |text: &str| pm_pycompat::pyjson::loads(text).unwrap();
        let row = records.sessions.iter_mut().find(|row| row.task == "alphatask" && row.name == "pm").unwrap();
        row.extra.push(("asked".into(), value(r#"{"command": "pm session submit T-0001", "files": ["a/x.txt"], "granted": false}"#)));
        row.extra.push(("made".into(), value(r#"{"tickets": ["T-0001"], "commits": [["c", "p"]], "tests": [["check T-0001", 0]], "rebased": ["T-0001.txt"]}"#)));
        let lease = records.leases.iter_mut().find(|lease| lease.slot == SLOT).unwrap();
        lease.extra.push(("solving".into(), value(r#"{"rebased": ["T-0001.txt"], "onto": "c", "from": "d", "loose": ["t@t 1 T-0001 의 칸"]}"#)));
        // 전체 시험을 기다리는 두 리뷰.
        let waiting = |name: &str| pm_core::worktree_records::Waiting { cluster: "C-T-0001".into(), name: name.into(), text: "T-0001 을 본다".into(), harness: None, model: None, new: false, since: "2026-12-27T00:00:00+09:00".into() };
        lease.waiting = ["code-reviewer", "code-reviewer#2"].map(waiting).to_vec();
        Ok(())
    })
    .unwrap();
    lab
}

#[test]
fn only_the_kept_places_hold_the_old_names() {
    let lab = filled();
    for (args, old) in [
        (&["config", "task", "rename", "alphatask", "betatask"][..], "alphatask"),
        (&["session", "rename", "developer-ordermod", "developer-salesmod"], "ordermod"),
        (&["board", "reid", "T-0001=T-0101"], "T-0001"),
        (&["board", "prefix", "rename", "none", "oldpre", "--user-ack", "oldpre"], "T-0101"),
        (&["board", "prefix", "rename", "oldpre", "newpre", "--user-ack", "newpre"], "oldpre"),
    ] {
        assert!(!left(&lab, old).is_empty(), "{old} 가 처음부터 없다");
        let run = lab.rename(args);
        assert_eq!(run.code, 0, "{run:?}");
        assert_eq!(left(&lab, old), Vec::<String>::new(), "{args:?}");
    }
    // 둔 자리는 그대로다.
    assert_eq!(lab.read(".project_manager/wiki/pm_role.md"), "예: T-0001\n");
    assert_eq!(lab.read("README.md"), "T-newpre-0101 과 wip/T-0001\n");
    assert!(lab.read(".project_manager/wiki/log/current.md").contains("T-newpre-0101 (task:alphatask)"));
    let round = std::fs::read_to_string(lab.round("T-newpre-0101/01-developer.md")).unwrap();
    assert!(round.contains("T-newpre-0101 의 구현") && round.contains("developer-ordermod"), "{round}");
    let leases = lab.slots.leases().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(leases.contains("t@t 1 T-0001 의 칸") && leases.contains("pm session submit T-newpre-0101") && leases.contains("\"tickets\": [ \"T-newpre-0101\" ]"), "{leases}");
    assert_eq!(lab.read(".project_manager/.local/tmp/T-newpre-0101/log.txt"), "시험의 출력\n");
    // 두 원격에도 같은 글이 있다.
    assert!(lab.remote_text(".project_manager/wiki/domain/salesmod.md").contains("T-newpre-0101 을 배웠다"));
    assert!(lab.slots.git(&lab.board_remote(), &["show", "main:tickets/claimed/T-newpre-0002-x.md"]).contains("T-newpre-0101, [T-newpre-0101](T-newpre-0101-x.md), wip/T-0001"));
}

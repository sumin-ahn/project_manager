//! 끊긴 이름 바꾸기와 쓰지 못하는 파일(AT-015). 권한과 죽이기로 보므로 Unix 에서 돈다.
#![cfg(unix)]

use crate::common::fake_exec::write_executable;
use crate::session_support::{SessionLab, PM_SESSION, TASK};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const SET: [&str; 7] = ["board", "prefix", "set", "pay", "T-0001", "--user-ack", "pay"];
const RENAME: [&str; 7] = ["board", "prefix", "rename", "pay", "order", "--user-ack", "order"];

/// 두 저장소의 커밋과 바뀐 파일, 이 PC 의 기록.
fn state(lab: &SessionLab) -> Vec<String> {
    let head = |folder: &Path| format!("{} {}", lab.slots.git(folder, &["rev-parse", "HEAD"]), lab.slots.git(folder, &["status", "--porcelain"]));
    let mail = std::fs::read_to_string(lab.home.join(".project_manager/.local/mail.jsonl")).unwrap();
    vec![head(&lab.board()), head(&lab.home), lab.slots.leases(), mail, lab.slots.git(&lab.board_remote(), &["rev-parse", "main"]), lab.slots.git(&lab.home_remote(), &["rev-parse", "main"])]
}

fn working(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    lab.doc("guide", "title: 안내\ntype: guide\n", "T-0001 뒤에\n");
    lab.add_remote();
    lab.open_pm();
    lab.assigned("developer", "T-0001");
    lab
}

#[test]
fn a_file_that_cannot_be_written_changes_nothing() {
    let lab = working("cut-file");
    let before = state(&lab);
    let folder = lab.board().join("tickets/claimed");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = lab.pm(Some(PM_SESSION), &SET).run.unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(state(&lab), before, "{run:?}");
    // 원격의 거절도 같다.
    let hook = lab.board_remote().join("hooks/pre-receive");
    write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let run = lab.pm(Some(PM_SESSION), &SET).run.unwrap();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(state(&lab), before, "{run:?}");
    std::fs::remove_file(&hook).unwrap();
    assert_eq!(lab.rename(&SET).code, 0);
}

/// 죽일 명령 전에 할 것과 그 명령, 옛 번호와 새 번호, 끝난 뒤 task 의 프리픽스.
struct Cut {
    tag: &'static str,
    before: &'static [&'static [&'static str]],
    /// None 이면 앞의 마지막 명령을 되돌린다.
    args: Option<&'static [&'static str]>,
    ids: (&'static str, &'static str),
    prefix: Option<&'static str>,
    reader: Option<(&'static [&'static str], &'static str)>,
}

/// board 를 올린 바로 뒤 죽으면 다음 쓰는 명령이 이어 끝내고 제 일은 하지 않는다. 그다음 명령은 돈다. 읽는 명령은 알리고 이어 간다.
#[test]
fn a_rename_killed_after_the_push_is_finished_by_the_next_command() {
    const PREFIX: &[&str] = &["config", "task", "prefix", TASK, "pay"];
    let set = Cut { tag: "cut-write", before: &[], args: Some(&SET), ids: ("T-0001", "T-pay-0001"), prefix: None, reader: None };
    let cuts = [
        Cut { tag: "cut-read", reader: Some((&["board", "show", "T-pay-0001"], "# T-pay-0001")), ..set },
        Cut { tag: "cut-models", reader: Some((&["config", "delegate", "models", "--harness=claude", "--json"], "\"models\": [\"")), ..set },
        Cut { tag: "cut-set-undo", before: &[&SET], args: None, ids: ("T-pay-0001", "T-0001"), ..set },
        Cut { tag: "cut-rename", before: &[&SET, PREFIX], args: Some(&RENAME), ids: ("T-pay-0001", "T-order-0001"), prefix: Some("order"), ..set },
        Cut { tag: "cut-rename-undo", before: &[&SET, PREFIX, &RENAME], args: None, ids: ("T-order-0001", "T-pay-0001"), prefix: Some("pay"), ..set },
        set,
    ];
    for Cut { tag, before, args, ids: (old, new), prefix, reader } in cuts {
        let lab = working(tag);
        let ran: Vec<_> = before.iter().map(|args| lab.pm(Some(PM_SESSION), args).run.unwrap()).inspect(|run| assert_eq!(run.code, 0, "{tag}: {run:?}")).collect();
        let back: Vec<String> = ran.last().filter(|_| args.is_none()).map(|run| vec!["undo".to_string(), crate::undo::undo_of(&run.out)]).unwrap_or_default();
        let args: Vec<&str> = args.map_or_else(|| back.iter().map(String::as_str).collect(), <[&str]>::to_vec);
        let pid = lab.slots.tmp.0.join("pid");
        // 원격이 받은 뒤 올리던 `pm` 을 죽인다.
        write_executable(&lab.board_remote().join("hooks/post-receive"), &format!("#!/bin/sh\nif [ -e '{0}' ]; then kill -9 $(cat '{0}'); rm '{0}'; fi\n", pid.display()));
        let mut command = std::process::Command::new("sh");
        let real = lab.pm_command(Some(PM_SESSION), &args);
        for (name, value) in real.get_envs() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command.current_dir(&lab.home).arg("-c").arg("echo $$ > \"$0\"; exec \"$@\"").arg(&pid).arg(real.get_program()).args(real.get_args());
        let run = lab.run_with(command, "");
        assert_eq!(run.code, -1, "{tag}: {run:?}");
        assert!(lab.round(old).is_dir(), "이 PC 는 아직 옛 번호다");

        if let Some((words, said)) = reader {
            // 네트워크를 쓰지 않는 읽기는 원격이 받았는지 모르면 옛 이름으로 돈다. push 가 남긴 추적 ref 로 알면 잇는다.
            // 죽은 `pm` 이 남긴 push 가 같은 때에 그 ref 를 쓰면 받기가 거절된다.
            lab.until("추적 ref", || lab.command("git", None).arg("-C").arg(lab.board()).args(["fetch", "-q"]).status().unwrap().success());
            let shown = lab.pm(None, words).run.unwrap();
            assert!(shown.code == 0 && shown.err.contains(&format!("앞의 이름 바꾸기를 이어서 끝냈다: {old} → {new}")) && shown.out.contains(said), "{shown:?}");
        } else {
            let todo = ["config", "task", "todo", "add", TASK, "할 일"];
            let first = lab.pm(None, &todo).run.unwrap();
            assert_eq!((first.code, first.err), (1, format!("멈춤: 앞의 이름 바꾸기를 이어서 끝냈다: {old} → {new}\n이 명령은 돌지 않았다. 지금 이름으로 다시 부른다\n")), "{tag}");
            assert!(!lab.home.join(".project_manager/.local/tasks/main/todo.json").exists());
            lab.pm(None, &todo).ok();
        }
        assert!(lab.round(new).is_dir() && !lab.round(old).exists(), "{tag}");
        assert_eq!(lab.records().tasks.iter().find(|task| task.name == TASK).unwrap().prefix.as_deref(), prefix, "{tag}");
        assert_eq!((lab.row("developer").work[0].ticket.as_deref(), lab.mails()[0].tickets.as_slice()), (Some(new), &[new.to_string()][..]), "{tag}");
        assert!(lab.read(".project_manager/wiki/domain/guide.md").ends_with(&format!("{new} 뒤에\n")));
        // 이어서 맞춘 PM 홈은 이 PC 의 커밋이고, 다음에 올리는 명령이 올린다.
        lab.pm(Some(PM_SESSION), &["log", "add", "note", "제목", "글"]).ok();
        assert!(lab.remote_text(".project_manager/wiki/domain/guide.md").ends_with(&format!("{new} 뒤에\n")));
        assert!(!lab.home.join(".project_manager/.local/record-board.json").exists() && !lab.home.join(".project_manager/.local/record-home.json").exists());
    }
}

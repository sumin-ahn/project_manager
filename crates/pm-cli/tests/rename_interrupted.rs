//! 끊긴 이름 바꾸기와 쓰지 못하는 파일(AT-015). 권한과 죽이기로 보므로 Unix 에서 돈다.
#![cfg(unix)]

use crate::common::fake_exec::write_executable;
use crate::session_support::{SessionLab, PM_SESSION, TASK};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const REID: [&str; 3] = ["board", "reid", "T-0001=T-0101"];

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
    let run = lab.pm(Some(PM_SESSION), &REID).run.unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(state(&lab), before, "{run:?}");
    // 원격의 거절도 같다.
    let hook = lab.board_remote().join("hooks/pre-receive");
    write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let run = lab.pm(Some(PM_SESSION), &REID).run.unwrap();
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(state(&lab), before, "{run:?}");
    std::fs::remove_file(&hook).unwrap();
    assert_eq!(lab.rename(&REID).code, 0);
}

/// board 를 올린 바로 뒤 죽으면 다음 쓰는 명령이 이어 끝내고 제 일은 하지 않는다. 그다음 명령은 돈다. 읽는 명령은 알리고 이어 간다.
#[test]
fn a_rename_killed_after_the_push_is_finished_by_the_next_command() {
    let readers: [(&str, Option<(&[&str], &str)>); 3] = [
        ("cut-write", None),
        ("cut-read", Some((&["board", "show", "T-0101"], "# T-0101"))),
        ("cut-models", Some((&["config", "delegate", "models", "--harness=claude", "--json"], "\"models\": [\""))),
    ];
    for (tag, reader) in readers {
        let lab = working(tag);
        let pid = lab.slots.tmp.0.join("pid");
        // 원격이 받은 뒤 올리던 `pm` 을 죽인다.
        write_executable(&lab.board_remote().join("hooks/post-receive"), &format!("#!/bin/sh\nif [ -e '{0}' ]; then kill -9 $(cat '{0}'); rm '{0}'; fi\n", pid.display()));
        let mut command = std::process::Command::new("sh");
        let real = lab.pm_command(Some(PM_SESSION), &REID);
        for (name, value) in real.get_envs() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command.current_dir(&lab.home).arg("-c").arg("echo $$ > \"$0\"; exec \"$@\"").arg(&pid).arg(real.get_program()).args(real.get_args());
        let run = lab.run_with(command, "");
        assert_eq!(run.code, -1, "{run:?}");
        assert!(lab.round("T-0001").is_dir(), "이 PC 는 아직 옛 번호다");

        if let Some((words, said)) = reader {
            // 네트워크를 쓰지 않는 읽기는 원격이 받았는지 모르면 옛 이름으로 돈다. push 가 남긴 추적 ref 로 알면 잇는다.
            // 죽은 `pm` 이 남긴 push 가 같은 때에 그 ref 를 쓰면 받기가 거절된다.
            lab.until("추적 ref", || lab.command("git", None).arg("-C").arg(lab.board()).args(["fetch", "-q"]).status().unwrap().success());
            let shown = lab.pm(None, words).run.unwrap();
            assert!(shown.code == 0 && shown.err.contains("앞의 이름 바꾸기를 이어서 끝냈다: T-0001 → T-0101") && shown.out.contains(said), "{shown:?}");
        } else {
            let todo = ["config", "task", "todo", "add", TASK, "할 일"];
            let first = lab.pm(None, &todo).run.unwrap();
            assert_eq!((first.code, first.err.as_str()), (1, "멈춤: 앞의 이름 바꾸기를 이어서 끝냈다: T-0001 → T-0101\n이 명령은 돌지 않았다. 지금 이름으로 다시 부른다\n"));
            assert!(!lab.home.join(".project_manager/.local/tasks/main/todo.json").exists());
            lab.pm(None, &todo).ok();
        }
        assert!(lab.round("T-0101").is_dir() && !lab.round("T-0001").exists());
        assert_eq!((lab.row("developer").work[0].ticket.as_deref(), lab.mails()[0].tickets.as_slice()), (Some("T-0101"), &["T-0101".to_string()][..]));
        assert!(lab.read(".project_manager/wiki/domain/guide.md").ends_with("T-0101 뒤에\n"));
        // 이어서 맞춘 PM 홈은 이 PC 의 커밋이고, 다음에 올리는 명령이 올린다.
        lab.pm(Some(PM_SESSION), &["log", "add", "note", "제목", "글"]).ok();
        assert!(lab.remote_text(".project_manager/wiki/domain/guide.md").ends_with("T-0101 뒤에\n"));
        assert!(!lab.home.join(".project_manager/.local/record-board.json").exists() && !lab.home.join(".project_manager/.local/record-home.json").exists());
    }
}

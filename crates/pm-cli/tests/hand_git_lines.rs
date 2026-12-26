//! 손 git 의 거절 글이 보이는 `pm` 줄은 모두 실제 명령이고, 그 세션이 부를 수 있다. 네 하네스의 훅이 같은 명령을 같게 판정한다 (ADR-0117).

use crate::session_support::{object, shell_words, text, SessionLab, CLUSTER, SLOT, TASK};
use pm_core::session_rules::{command_access, CommandAccess};
use std::ffi::OsString;

/// 하는 일의 종류마다 git 명령 하나.
const FORMS: [&str; 35] = [
    "add .",
    "commit -m x",
    "stash drop",
    "cherry-pick abc",
    "rm api/x.py",
    "rm -r api web",
    "clean -fd",
    "mv a b",
    "push",
    "push origin main",
    "push --force",
    "tag v1.0.0",
    "push origin refs/tags/v1.0.0",
    "push origin :refs/tags/v1.0.0",
    "tag -d v1.0.0",
    "merge task/coupon",
    "rebase main",
    "rebase --continue",
    "rebase --abort",
    "merge --abort",
    "pull",
    "checkout -b new",
    "branch new",
    "branch -D old",
    "checkout main",
    "switch main",
    "worktree add ../x",
    "worktree remove ../x",
    "worktree move a b",
    "worktree prune",
    "sparse-checkout add docs",
    "submodule update",
    "submodule add x",
    "reset --hard",
    "update-ref -d refs/heads/x",
];

/// 비워 둔 자리를 채운 명령을 실제 해석기로 읽는다.
fn parses(line: &str) -> Result<Vec<String>, String> {
    let mut words = shell_words(line);
    for word in &mut words {
        *word = word.replace("<커밋>", "8d64c1bc").replace("<번호>", "1").replace("<슬롯>", SLOT).replace("<묶음>", CLUSTER);
    }
    pm_cli::cli::parse(words.iter().map(OsString::from)).map(|_| words).map_err(|error| error.to_string())
}

fn denied(lab: &SessionLab, session: &str, command: &str) -> Option<String> {
    lab.blocked(session, "Bash", object(&[("command", text(command))]), false)
}

#[test]
fn every_shown_line_is_a_command_this_session_may_call() {
    let lab = SessionLab::new("hand-git-lines");
    let pm = lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    let home = lab.home.display().to_string().replace('\\', "/");
    let mut shown = 0;
    for (who, session) in [("pm", pm.as_str()), ("developer", developer.as_str()), ("unregistered", "00000000-0000-4000-8000-00000000ffff")] {
        for folder in [SLOT, ".repos/shop.git", ".project_manager/board", "."] {
            for form in FORMS {
                let command = format!("git -C {home}/{folder} {form}");
                let told = denied(&lab, session, &command).unwrap_or_else(|| panic!("{who}: {command}"));
                assert!(told.contains("손 git 은 쓰지 않는다."), "{told}");
                for line in told.lines().map(str::trim).filter(|line| line.starts_with("pm ")) {
                    let words = parses(line).unwrap_or_else(|error| panic!("{who} {command}: `{line}`\n{error}"));
                    if who == "developer" {
                        assert_eq!(command_access(&words[1..]), CommandAccess::Allowed, "{command}: {line}");
                    }
                    shown += 1;
                }
                // 마지막 줄은 보인 명령으로 되지 않을 때의 길이다.
                let last = told.lines().last().unwrap();
                match who {
                    "developer" => assert!(last.contains("pm session send pm"), "{told}"),
                    _ => assert!(last.contains("사용자에게 이 명령을 실행할지 묻는다"), "{told}"),
                }
                if who == "unregistered" && !told.contains("대신할 명령이 없다") {
                    assert!(told.contains(&format!("\n  pm bootstrap --task {TASK}\n")), "{told}");
                }
            }
        }
    }
    assert!(shown > 200, "{shown}");
}

/// 값은 기록에서 채운다.
#[test]
fn the_lines_are_filled_from_the_records() {
    let lab = SessionLab::new("hand-git-values");
    let pm = lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    let slot = lab.slot().display().to_string().replace('\\', "/");
    let told = |session: &str, form: &str| denied(&lab, session, &format!("git -C {slot} {form}")).unwrap();
    for (session, form, line) in [
        (&pm, "commit -m x", "pm session submit '<제목>'".to_string()),
        (&developer, "commit -m x", "pm session submit T-0001".to_string()),
        (&developer, "push", "pm session send pm '<부탁>'".to_string()),
        (&pm, "push", format!("pm finish --cluster {CLUSTER} --task {TASK} --why '<까닭>'")),
        (&pm, "push origin HEAD:main", "pm release push main --repo shop --commit <커밋>".to_string()),
        (&pm, "tag v1", "pm release push <태그> --repo shop --commit <커밋>".to_string()),
        (&pm, "rebase main", format!("pm worktree rebase {SLOT}")),
        (&pm, "checkout -b x", format!("pm config task branch {TASK} {SLOT} <브랜치> --from <부모>")),
        (&pm, "sparse-checkout add docs", "pm worktree sync --repo shop --slot 1 --add-folders <폴더>".to_string()),
        (&pm, "push origin :refs/tags/v1", "pm release run --repo shop -- git push origin :refs/tags/v1".to_string()),
    ] {
        assert!(told(session, form).lines().any(|shown| shown.trim() == line), "{form}: {}", told(session, form));
    }
    // 보인 지우기 줄을 그대로 치면 된다.
    let shown = told(&developer, "rm a/base.txt");
    let line = shown.lines().map(str::trim).find(|line| line.starts_with("pm session remove")).unwrap();
    std::fs::create_dir_all(lab.slot().join("a")).unwrap();
    lab.edit(&developer, &lab.slot().join("a/base.txt"), "x\n").ok();
    lab.shell(&developer, line).ok();
    assert!(!lab.slot().join("a/base.txt").exists());
}

#[test]
fn every_harness_judges_alike() {
    let judge = |harness: &str| {
        let lab = SessionLab::of(harness, &format!("hand-git-{harness}"));
        let pm = lab.open_pm();
        let commands = ["git commit -m x", "git reset --hard", "git push", "git status", "git log | head", "git branch -D x", "git -C /nowhere commit -m x", "S=$(pwd); git -C $S reset --hard", "S=$(pwd); git -C $S commit -m x"];
        let answers: Vec<Option<String>> = commands.iter().map(|command| denied(&lab, &pm, command).map(|told| told.replace("[git-check/deny] ", ""))).collect();
        // 대상을 모르는 것의 알림은 세션마다 한 번이다.
        let notice = "대상 폴더를 알 수 없어";
        let seen = |lab: &SessionLab| (0..2).map(|_| lab.next_text(&pm)).filter(|text| text.contains(notice)).count();
        assert!(seen(&lab) <= 1, "{harness}");
        answers
    };
    let claude = judge("claude");
    assert_eq!(claude.iter().map(Option::is_some).collect::<Vec<_>>(), [true, true, true, false, false, true, false, true, false]);
    for harness in ["codex", "opencode", "agy"] {
        assert_eq!(judge(harness), claude, "{harness}");
    }
}

/// 파일 도구의 거절 글이 보이는 줄도 자리를 채우면 그대로 된다.
#[test]
fn refused_pm_writes_show_commands_that_run() {
    let lab = SessionLab::new("hand-git-writes");
    lab.leave_one_draft();
    let pm = lab.open_pm();
    for (path, filled) in [
        (".project_manager/wiki/log/current.md", vec![]),
        (".project_manager/board/tickets/clusters/C-new.md", vec![("<묶음 이름>", "C-new"), ("<티켓>", "T-0001")]),
        (".project_manager/board/tickets/open/T-0100-x.md", vec![]),
        (".project_manager/board/tickets/rounds/T-0001/01-developer.md", vec![("<역할>", "developer")]),
    ] {
        let input = object(&[("file_path", text(&lab.home.join(path).display().to_string())), ("content", text("x"))]);
        let told = lab.blocked(&pm, "Write", input, false).unwrap_or_else(|| panic!("{path}"));
        let lines: Vec<&str> = told.split('`').skip(1).step_by(2).filter(|line| line.starts_with("pm ")).collect();
        assert!(!lines.is_empty(), "{path}: {told}");
        for line in lines {
            let line = filled.iter().fold(line.to_string(), |line, (blank, value)| line.replace(blank, value));
            parses(&line).unwrap_or_else(|error| panic!("{path}: `{line}`\n{error}"));
            if line.contains(" log ") || line.contains(" cluster ") {
                lab.shell(&pm, &line).ok();
                assert!(lab.home.join(path).exists(), "{line}");
            }
        }
    }
}

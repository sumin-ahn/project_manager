//! 손 git 과 확인이 필요한 명령의 판정. 홈은 `guard_topology.rs` 의 것이고, 모든 판정이 git 을 부르지 않는지 함께 본다.

use crate::guard_topology::{git_text, python_lists, rows, texts, Call, Rig};
use pm_core::git_policy::GuardCase::{Ask, FolderUnknown, HandGit};
use pm_core::git_policy::{hand_git, GuardCase};
use pm_infra::guard::{Judgment, ShellName, Verdict};
use pm_infra::paths::sh_path_text;
use pm_pycompat::pyjson::JValue;
use Verdict::{Deny, Ok as Pass, Warn};

/// 판정하고, git 을 부르지 않았는지 본다.
fn judged(rig: &Rig, at: &Call, text: &str) -> Judgment {
    let (found, calls) = rig.command_with(at, text);
    assert!(calls.is_empty(), "{text}: {calls:?}");
    found.unwrap_or_else(|error| panic!("{text}: {error:?}"))
}

fn short(rig: &Rig, cwd: &'static str, text: &str) -> (Verdict, Option<GuardCase>) {
    let found = judged(rig, &Call::at(cwd), text);
    (found.verdict, found.case)
}

/// 옛 시험의 입력 목록을 막는 자리에서 돈다. 되돌릴 수 없는 꼴은 모두 막고, 나머지는 표와 같다.
#[test]
fn listed_forms_are_judged_by_the_table() {
    let rig = Rig::product();
    let lists = python_lists();
    let mut forms: Vec<Vec<String>> = Vec::new();
    for row in rows(&lists, "slot_destructive") {
        let JValue::Arr(pair) = row else { panic!() };
        let args = texts(&pair[0]);
        assert_eq!(short(&rig, "slot", &git_text(&args)), (Deny, Some(HandGit)), "{args:?}");
        forms.push(args);
    }
    forms.extend(rows(&lists, "slot_allowed").iter().map(texts));
    for row in rows(&lists, "slot_write_forms") {
        let JValue::Arr(items) = row else { panic!() };
        let mut args = vec![items[0].as_str().unwrap().to_string()];
        args.extend(texts(&items[1]));
        forms.push(args);
    }
    let mut stopped = 0;
    for args in &forms {
        let expected = if args[0] == "submodule" && args.iter().any(|arg| arg == "foreach") { None } else { hand_git(&args[0], &args[1..]) };
        for (cwd, session) in [("slot", "S"), ("home", "S2"), ("shared", "S9")] {
            let found = judged(&rig, &Call::at(cwd).session(session), &git_text(args));
            assert_eq!(found.verdict == Deny, expected.is_some(), "{cwd} {args:?}: {}", found.reason);
            assert!(expected.is_some() || found.reason.is_empty(), "읽는 명령에는 글이 없다: {}", found.reason);
        }
        assert_eq!(short(&rig, "foreign", &git_text(args)), (Pass, None), "{args:?}");
        stopped += usize::from(expected.is_some());
    }
    assert!(stopped > 80 && stopped < forms.len(), "{stopped} / {}", forms.len());
}

/// 막는 자리와 막지 않는 자리.
#[test]
fn only_this_home_is_guarded() {
    let rig = Rig::new();
    for folder in ["H/work/code_9/src", "H/.project_manager/wiki", "H/.project_manager/.local/test-copies/code_1/x", "H/vendor/lib", "H/work/code_1/inner"] {
        std::fs::create_dir_all(rig.root.join(folder)).unwrap();
    }
    rig.git(&rig.root.join("H/vendor/lib"), &["init", "-q"]);
    rig.git(&rig.root.join("H/work/code_1/inner"), &["init", "-q"]);
    for cwd in ["home", "slot", "shared", "worktree", "H/work/code_9/src", "H/.project_manager/wiki", "H/work/code_1/inner"] {
        for text in ["git add .", "git commit -m x", "git push", "git tag v1", "git rm a", "git reset --hard"] {
            assert_eq!(short(&rig, cwd, text), (Deny, Some(HandGit)), "{cwd}: {text}");
        }
        for text in ["git status", "git log --oneline | head", "git diff", "git fetch origin main:main", "git branch", "git stash list"] {
            assert_eq!(short(&rig, cwd, text), (Pass, None), "{cwd}: {text}");
        }
    }
    for cwd in ["foreign", "nonrepo", "H/.project_manager/.local/test-copies/code_1/x", "H/vendor/lib"] {
        for text in ["git add .", "git commit -m x", "git reset --hard", "git clean -fdx", "git push --force"] {
            assert_eq!(short(&rig, cwd, text), (Pass, None), "{cwd}: {text}");
        }
    }
    // board 가 따로인 저장소면 그 자리도 막는다.
    std::fs::create_dir_all(rig.home.join(".project_manager/board/tickets")).unwrap();
    rig.git(&rig.home.join(".project_manager/board"), &["init", "-q"]);
    for cwd in ["H/.project_manager/board", "H/.project_manager/board/tickets"] {
        assert_eq!(short(&rig, cwd, "git commit -m x"), (Deny, Some(HandGit)), "{cwd}");
    }
}

/// 셸 글에서 대상을 읽는 방법.
#[test]
fn the_target_folder_is_read_from_the_command() {
    let rig = Rig::new();
    let lab = rig.root.join("lab");
    std::fs::create_dir_all(lab.join("a")).unwrap();
    let lab = sh_path_text(&lab).unwrap();
    let slot = sh_path_text(&rig.cwd("slot")).unwrap();
    let hand = (Deny, Some(HandGit));
    let unknown = (Deny, Some(FolderUnknown));
    let (pass, told) = ((Pass, None), (Warn, None));
    for (text, expected) in [
        (format!("S={lab}\ngit -C \"$S\" commit -m x && git -C ${{S}} reset --hard"), pass),
        (format!("S={slot}; git -C $S commit -m x"), hand),
        (format!("S={slot}; S={lab}; git -C $S commit -m x"), told),
        (format!("false && S={lab}; git -C $S reset --hard"), unknown),
        (format!("if true; then S={lab}; fi; git -C $S reset --hard"), unknown),
        (format!("S={lab}; read S; git -C $S reset --hard"), unknown),
        (format!("S={lab}; eval x; git -C $S reset --hard"), unknown),
        (format!("S={lab}; rm -rf \"$S/a\""), pass),
        (format!("S={slot}; rm -rf \"$S\""), (Deny, Some(GuardCase::SlotRemove))),
        (format!("git -C {lab}/$n commit -m x"), pass),
        (format!("git -C {lab}/$n reset --hard"), pass),
        (format!("git -C {lab}/../$n reset --hard"), unknown),
        ("git -C \"$S\" log".to_string(), pass),
        ("D=$(mktemp -d); git -C \"$D\" commit -m x".to_string(), told),
        ("D=$(mktemp -d); git -C \"$D\" reset --hard".to_string(), unknown),
        (format!("mkdir {lab}/new && cd {lab}/new && git commit -m x"), pass),
        (format!("mkdir {lab}/new\ncd {lab}/new\ngit commit -m x"), told),
        (format!("set -e\nmkdir {lab}/new\ncd {lab}/new\ngit commit -m x && git reset --hard"), pass),
        (format!("cd {lab} && git reset --hard"), pass),
        (format!("cd {lab}; cd {slot} && git status && git commit -m x"), hand),
        (format!("(cd {lab} && git reset --hard)"), pass),
        (format!("(cd {slot} && git commit -m x)"), hand),
        (format!("cd {lab}; (git reset --hard)"), unknown),
        ("for d in a b; do git -C $d commit -m x; done".to_string(), told),
        ("for f in a b; do git add $f; done".to_string(), hand),
        (format!("for f in a b; do git -C {lab} add $f; done"), pass),
        (format!("cd $X; git -C {slot} commit -m x"), hand),
        (format!("GIT_DIR={lab}/.git git reset --hard"), unknown),
        (format!("export GIT_DIR={slot}/.git; git -C {lab} reset --hard"), unknown),
        ("git --git-dir=x commit -m x".to_string(), told),
        ("( git reset --hard )".to_string(), hand),
        ("echo $(git reset --hard) `git add .`".to_string(), hand),
        ("env A=1 git commit -m x".to_string(), hand),
        ("sudo -u me git reset --hard".to_string(), unknown),
        ("bash -c 'git commit -m x'".to_string(), hand),
        ("bash -c 'cd /tmp && git commit -m x'".to_string(), told),
        ("xargs git add < list".to_string(), hand),
        ("python3 -c \"import subprocess; subprocess.run(['git', 'reset', '--hard'])\"".to_string(), unknown),
        ("git submodule foreach 'git status'".to_string(), pass),
        ("git submodule foreach 'git reset --hard'".to_string(), hand),
        ("echo 'git reset --hard'".to_string(), pass),
        ("grep -rn 'git commit' .".to_string(), pass),
        ("false && git reset --hard".to_string(), pass),
        ("cat <<EOF\ngit reset --hard\nEOF".to_string(), pass),
        ("ls -la && cd work".to_string(), pass),
    ] {
        assert_eq!(short(&rig, "home", &text), expected, "{text}: {}", rig.command("home", &text).reason);
    }
    assert_eq!(rig.command("home", "git --git-dir=x commit -m x").reason, rig.command("home", "for d in a; do git -C $d push; done").reason, "알림은 상수라 한 번만 보인다");
    // 역할 세션이 아니어도, 등록하지 않은 세션이어도 같다.
    assert_eq!(judged(&rig, &Call::at("slot").session(""), "git commit -m x").case, Some(HandGit));
}

/// PowerShell 의 묶음 속 지우기. 슬롯이 아닌 것은 지나간다.
#[test]
fn removals_inside_powershell_blocks_are_placed() {
    let rig = Rig::new();
    let judge = |cwd: &'static str, text: &str| judged(&rig, &Call::at(cwd).shell(ShellName::PowerShell), text).verdict;
    for text in [
        "if (Test-Path build) { Remove-Item -Recurse build }",
        "try { Remove-Item a.tmp } catch { }",
        "if ($x) { Remove-Item -Recurse out/logs }",
    ] {
        assert_eq!(judge("home", text), Pass, "{text}");
        assert_eq!(judge("slot", text), Pass, "{text}");
    }
    for text in ["if ($x) { Remove-Item -Recurse work/code_1 }", "try { Remove-Item -Recurse .repos } catch { }"] {
        assert_eq!(judge("home", text), Deny, "{text}");
    }
    // 대상이 변수뿐이면 슬롯일 수 있어 묶음 밖에서와 같이 막는다. Bash 의 `rm -rf "$X"` 와 같다.
    for text in ["Get-ChildItem *.log | ForEach-Object { Remove-Item $_.FullName }", "Remove-Item $_.FullName"] {
        assert_eq!(judge("home", text), Deny, "{text}");
    }
}

/// 저장소의 `ask` 칸과 판을 내는 명령.
#[test]
fn asked_commands_are_refused() {
    let rig = Rig::new();
    rig.write(
        &rig.home.join(".project_manager/areas.md"),
        "# areas\n\n| repo | release | ask |\n|---|---|---|\n| code | npm run release | gh release delete; file:deploy |\n| other | | terraform apply |\n",
    );
    for text in ["gh release delete v1", "env A=1 gh release delete v1", "sh -c 'gh release delete v1'", "npm run release publish 1.0", "(gh release delete v1)", "terraform apply -auto-approve"] {
        let found = judged(&rig, &Call::at("home"), text);
        assert_eq!((found.verdict, found.case), (Deny, Some(Ask)), "{text}: {}", found.reason);
    }
    let found = judged(&rig, &Call::at("slot"), "gh release delete v1");
    assert_eq!(found.reason, "`gh release delete v1` 은 사용자의 확인이 필요한 명령이다. 대신:\n  pm release run --repo code -- gh release delete v1");
    for text in ["gh release list", "echo gh release delete v1", "npm run release publish 1.0 --check", "pm release run --repo code -- gh release delete v1", "git log --grep 'gh release delete'"] {
        assert_eq!(judged(&rig, &Call::at("slot"), text).verdict, Pass, "{text}");
    }
    assert_eq!(judged(&rig, &Call::at("slot"), "terraform apply").verdict, Pass, "다른 저장소의 칸이다");
    // 칸을 읽지 못하면 판정하지 못한 것이다. 보기만 하는 명령은 지나간다.
    rig.write(&rig.home.join(".project_manager/areas.md"), "# areas\n\n| repo | ask |\n|---|---|\n| code | file:../x |\n");
    assert!(rig.command_with(&Call::at("home"), "gh pr list").0.is_err());
    assert_eq!(judged(&rig, &Call::at("home"), "cat .project_manager/areas.md").verdict, Pass);
}

/// 티켓과 라운드 파일을 셸로 옮기거나 지우는 것.
#[test]
fn ticket_files_are_not_moved_by_hand() {
    let rig = Rig::new();
    let tickets = rig.home.join(".project_manager/wiki/tickets/open");
    std::fs::create_dir_all(&tickets).unwrap();
    rig.write(&tickets.join("T-0001-a.md"), "x\n");
    for text in ["rm .project_manager/wiki/tickets/open/T-0001-a.md", "mv .project_manager/wiki/tickets/open/T-0001-a.md /tmp/", "rm -rf .project_manager/wiki/tickets/rounds/T-0001"] {
        let found = judged(&rig, &Call::at("home"), text);
        assert_eq!(found.verdict, Deny, "{text}");
        assert!(found.reason.contains("pm board discard"), "{}", found.reason);
    }
    assert_eq!(judged(&rig, &Call::at("home"), "rm .project_manager/wiki/notes.md").verdict, Pass);
}

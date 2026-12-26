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
}

/// 칸이 틀리면 읽는 git 과 보기만 하는 명령은 지나가고, 나머지는 고치는 명령을 보인다.
#[test]
fn reading_git_passes_when_the_ask_cell_is_broken() {
    let rig = Rig::new();
    let areas = rig.home.join(".project_manager/areas.md");
    rig.write(&areas, "# areas\n\n| repo | ask |\n|---|---|\n| code | file:../x |\n");
    let reads = ["git status", "git log --oneline | head", "git -C work/code_1 diff", "cat .project_manager/areas.md", "pm config verify code --ask none"];
    for text in reads {
        assert_eq!(short(&rig, "home", text), (Pass, None), "{text}");
    }
    for text in ["gh pr list", "cargo test", "git status && cargo test"] {
        let found = judged(&rig, &Call::at("home"), text);
        assert_eq!((found.verdict, found.case), (Deny, Some(Ask)), "{text}");
        assert!(found.reason.contains("pm config verify code --ask '<명령>'"), "{}", found.reason);
    }
    assert_eq!(short(&rig, "slot", "git commit -m x").0, Deny);
    std::fs::write(&areas, b"# areas\n\n| repo | ask |\n|---|---|\n| code | \xff |\n").unwrap();
    for text in reads {
        assert_eq!(short(&rig, "home", text), (Pass, None), "{text}");
    }
    assert!(rig.command_with(&Call::at("home"), "cargo test").0.is_err());
    // 칸에 적은 git 명령은 읽기여도 막는다.
    rig.write(&areas, "# areas\n\n| repo | ask |\n|---|---|\n| code | git log |\n");
    assert_eq!(short(&rig, "home", "git log"), (Deny, Some(Ask)));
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

/// 꼴마다 판정을 견준다. 거절의 종류는 폴더를 알 때 `HandGit`, 모를 때 `FolderUnknown` 이다.
fn table(rig: &Rig, shell: ShellName, forms: &[(&str, (Verdict, Option<GuardCase>))]) {
    for (text, expected) in forms {
        let found = judged(rig, &Call::at("home").shell(shell), text);
        assert_eq!((found.verdict, found.case), *expected, "{shell:?} {text}: {}", found.reason);
    }
}

const HAND: (Verdict, Option<GuardCase>) = (Deny, Some(HandGit));
const UNKNOWN: (Verdict, Option<GuardCase>) = (Deny, Some(FolderUnknown));
const PASS: (Verdict, Option<GuardCase>) = (Pass, None);
const TOLD: (Verdict, Option<GuardCase>) = (Warn, None);

/// 낱말 하나짜리 checkout 은 고친 파일을 버리는 것일 수 있다. 폴더를 아는 연습용 저장소는 지나간다.
#[test]
fn a_checkout_that_may_discard_needs_a_known_folder() {
    let rig = Rig::new();
    let lab = rig.root.join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let lab = sh_path_text(&lab).unwrap();
    rig.write(&rig.home.join("kept.txt"), "x\n");
    let (known, cloned, fresh) = (format!("cd {lab} && git checkout ."), format!("git clone x {lab}/y && cd {lab}/y && git checkout main"), format!("git -C {lab} checkout src/a.rs"));
    table(&rig, ShellName::Bash, &[
        ("cd $X; git checkout .", UNKNOWN),
        ("cd $X; git checkout src/a.rs", UNKNOWN),
        ("for d in a b; do git -C $d checkout .; done", UNKNOWN),
        ("cd $X; git checkout -", TOLD),
        ("cd $X; git checkout --detach main", TOLD),
        ("cd $X; git checkout -b new", TOLD),
        ("cd $X; git checkout", PASS),
        (&known, PASS),
        (&cloned, PASS),
        (&fresh, PASS),
        ("git checkout .", HAND),
        ("git checkout main", HAND),
    ]);
    for (text, undo) in [("git checkout .", true), ("git checkout kept.txt", true), ("git checkout main", false), ("git checkout -", false)] {
        assert_eq!(rig.command("home", text).reason.contains("고치는 도구로 되돌린다"), undo, "{text}");
    }
}

/// 뒤로 돌리는 명령, `|&`, case, 함수 정의 속의 손 git 도 판정한다. 그 곁의 읽기와 글은 지나간다.
#[test]
fn background_and_unread_commands_are_judged() {
    let rig = Rig::new();
    let lab = rig.root.join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let lab = sh_path_text(&lab).unwrap();
    let left = format!("cd {lab} & git reset --hard");
    let left_all = format!("cd {lab} && sleep 1 & git commit -m x");
    let inside = format!("cd {lab} && git reset --hard &");
    let function = format!("f() {{ cd {lab}; }}; f; git commit -m x");
    let own = format!("cd {lab}; npm run dev & git commit -m x");
    table(&rig, ShellName::Bash, &[
        ("git commit -m x &", HAND),
        ("git push origin main &", HAND),
        ("npm run dev & git add -A && git commit -m x && git push", HAND),
        ("sleep 1 & git commit -m x", HAND),
        ("sleep 1 &\ngit commit -m x\nwait", HAND),
        ("git commit -m x |& tee log", HAND),
        ("git commit -m x &> log", HAND),
        ("git push > log 2>&1 &", HAND),
        ("case x in a) git push;; esac", HAND),
        ("case $1 in\n  a|b) git push ;;\n  *) echo no ;;\nesac", HAND),
        ("case x in a) (git push);; esac", HAND),
        ("(git push) &", HAND),
        ("f() { git reset --hard; }; f", HAND),
        ("f(){ git reset --hard; }; f", HAND),
        ("f() ( git reset --hard ); f", HAND),
        ("function f { git reset --hard; }; f", HAND),
        (&left, HAND),
        (&left_all, HAND),
        (&inside, PASS),
        (&own, PASS),
        (&function, TOLD),
        ("npm run dev & grep -rn 'git reset --hard' .", PASS),
        ("npm run dev & git status", PASS),
        ("npm run dev & echo 'git push'", PASS),
        ("git log |& head", PASS),
        ("case x in a) echo 'git push';; b) git status;; esac", PASS),
        ("f() { git status; echo 'git push'; }; f", PASS),
        ("curl 'http://a/?x=1&y=2' && git status", PASS),
        ("echo 'open", PASS),
        ("echo 'open\ngit push", TOLD),
        ("echo 'open\ngit reset --hard", UNKNOWN),
    ]);
    table(&rig, ShellName::PowerShell, &[
        ("& \"C:\\Program Files\\Git\\cmd\\git.exe\" commit -m x", HAND),
        ("& git commit -m x", HAND),
        ("if ($x) { & git push }", HAND),
        ("function f { git reset --hard }; f", HAND),
        ("npm run dev &\ngit commit -m x", HAND),
        ("& git status", PASS),
        ("& npm run build; git log", PASS),
    ]);
}

/// 뒤의 낱말을 돌리는 명령과 예약어 뒤의 손 git. 글만 다루는 명령의 인자는 자료다.
#[test]
fn prefixed_commands_are_judged() {
    let rig = Rig::new();
    let lab = rig.root.join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let lab = sh_path_text(&lab).unwrap();
    let elsewhere = format!("time git -C {lab} reset --hard");
    let moved = format!("if ! cd {lab}; then exit 1; fi; git commit -m x");
    table(&rig, ShellName::Bash, &[
        ("time git reset --hard", HAND),
        ("time -p git push", HAND),
        ("! git reset --hard", HAND),
        ("if ! git push; then echo x; fi", HAND),
        ("if a; then b; elif git push; then c; fi", HAND),
        ("while ! git pull; do sleep 1; done", HAND),
        ("setsid git push", HAND),
        ("setsid -f git push --force", HAND),
        ("stdbuf -oL git reset --hard", HAND),
        ("stdbuf -o L git reset --hard", UNKNOWN),
        ("ionice -c3 git clean -fd", HAND),
        ("ionice -c 3 git clean -fd", UNKNOWN),
        ("coproc git push", HAND),
        ("coproc { git push; }", HAND),
        ("time env A=1 git push", HAND),
        ("eval git commit -m x", HAND),
        ("eval 'git commit -m x'", HAND),
        ("time bash -c 'git commit -m x'", HAND),
        ("time rm -rf work/code_1", (Deny, Some(GuardCase::SlotRemove))),
        (&elsewhere, PASS),
        (&moved, TOLD),
        ("setsid echo git push", PASS),
        ("setsid -f echo git reset --hard", PASS),
        ("ionice -c 3 grep -rn 'x' git reset --hard", PASS),
        ("time grep -rn 'git reset --hard' .", PASS),
        ("time git status", PASS),
        ("if ! git diff --quiet; then echo dirty; fi", PASS),
        ("eval echo git push", PASS),
        ("time cargo test -- git", PASS),
    ]);
}

/// 셸이 표준 입력이나 인자의 글로 돌리는 되돌릴 수 없는 git. 자료로 쓰는 글은 지나간다.
#[test]
fn lost_forms_in_text_run_by_a_shell_are_found() {
    let rig = Rig::new();
    let lab = rig.root.join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let lab = sh_path_text(&lab).unwrap();
    let elsewhere = format!("bash <<EOF\ncd {lab} && git reset --hard\nEOF");
    table(&rig, ShellName::Bash, &[
        ("bash <<EOF\ngit reset --hard\nEOF", HAND),
        ("sudo bash -s <<'EOF'\ngit clean -fd\nEOF", HAND),
        ("cat <<EOF | sh\ngit reset --hard\nEOF", HAND),
        ("echo 'git reset --hard' | bash", UNKNOWN),
        ("printf 'git reset --hard' | sudo sh -s", UNKNOWN),
        (&elsewhere, PASS),
        ("bash <<EOF\ngit status\necho 'git reset --hard'\nEOF", PASS),
        ("cat <<EOF\ngit reset --hard\nEOF", PASS),
        ("tee note.md <<EOF\ngit reset --hard\nEOF", PASS),
        ("bash check.sh <<EOF\ngit reset --hard\nEOF", PASS),
        ("ssh host bash <<EOF\ngit reset --hard\nEOF", PASS),
        ("echo 'git reset --hard' | grep git", PASS),
        ("echo 'git reset --hard' | bash check.sh", PASS),
        ("grep -rln 'git reset --hard' . | xargs sed -n 1p", PASS),
        ("echo 'git status' | bash", PASS),
    ]);
    table(&rig, ShellName::PowerShell, &[
        ("Invoke-Expression \"git reset --hard\"", UNKNOWN),
        ("iex 'git reset --hard'", UNKNOWN),
        ("'git reset --hard' | iex", UNKNOWN),
        ("Start-Process git -ArgumentList 'reset','--hard' -Wait", UNKNOWN),
        ("Start-Process -FilePath git -ArgumentList 'reset --hard'", UNKNOWN),
        ("Invoke-Expression 'git status'", PASS),
        ("Start-Process git -ArgumentList 'status'", PASS),
        ("Start-Process code .", PASS),
        ("Write-Output 'git reset --hard'", PASS),
    ]);
}

/// 막는 꼴의 곁에 있는, 일하며 흔히 치는 명령은 글 없이 지나간다.
#[test]
fn everyday_commands_beside_the_refused_forms_pass() {
    let rig = Rig::new();
    let forms = [
        "npm test & pid=$!; wait $pid",
        "(cd work && make) &",
        "command -v git && which git",
        "while read line; do echo git push $line; done < list",
        "timeout 5 git fetch origin &",
        "if [ -d .git ]; then git status; else echo 'git init'; fi",
        "sed 's/git reset --hard//' notes.md > out.md",
        "python3 - <<'EOF'\ntext = 'git reset --hard'\nprint(text)\nEOF",
        "cat > run.sh <<'EOF'\ngit push\nEOF\nchmod +x run.sh",
        "git log --grep='reset --hard' & wait",
        "awk '{ print $1 }' a.txt & sort b.txt",
        "case \"$1\" in\n  start|stop) npm run $1 ;;\n  *) echo 'usage: git push' ;;\nesac",
        "build() { cargo build \"$@\" && git rev-parse HEAD; }\nbuild --release",
        "x=$(git rev-parse HEAD); time cargo test -- \"$x\"",
        "! grep -q 'git commit' README.md",
        "stdbuf -oL cargo test 2>&1 | tee log & tail -f log",
        "setsid -f npm run dev > dev.log 2>&1 < /dev/null",
        "curl -s 'http://x/?a=1&b=git' |& head",
        "git fetch -f origin; git gc --auto",
    ];
    table(&rig, ShellName::Bash, &forms.map(|text| (text, PASS)));
    let forms = [
        "Get-Process | Where-Object { $_.Name -eq 'git' }",
        "$a = @{ git = 'reset --hard' }; $a.git",
        "& ./build.ps1 -Name git",
        "try { & git fetch } catch { Write-Error 'git push' }",
        "Start-Process powershell -ArgumentList '-File','run.ps1'",
        "Get-Content a.txt | ForEach-Object { \"git push $_\" }",
    ];
    table(&rig, ShellName::PowerShell, &forms.map(|text| (text, PASS)));
    let forms = ["git add . & git commit -m x & wait", "{ git push; } &", "until git push; do sleep 1; done", "time { git push; }", "nohup setsid git push", "sleep 1 & wait && git push"];
    table(&rig, ShellName::Bash, &forms.map(|text| (text, HAND)));
}

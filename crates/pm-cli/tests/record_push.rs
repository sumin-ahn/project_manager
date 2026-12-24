//! 티켓과 기록이 원격까지 올라가는지를 실행 파일 `pm` 으로 본다(T-1188). board 원격 하나를 두 PC(`a`, `b`)가 받아 쓴다. 저장소를 만지는 함수의
//! 끊김, 겹침, 되돌림은 `pm-infra` 의 `record_push` 시험이 본다. 여기서는 명령의 종료 코드, 출력, 원격의 글이 맞는지를 본다.

use crate::common;

use common::{git, hermetic, Home, Run};
use std::path::Path;

const TASK: &str = "t1";
const TICKET: &str = "---\nid: T-0001\ntitle: t\nstatus: open\nclaimed_by: null\nclaimed_at: null\ndesign: n/a\n---\n\n본문\n";
const UNREACHABLE: &str = "board 저장소의 원격에 닿지 못했다. 바뀐 것은 없다";

struct Pcs {
    a: Home,
    b: Home,
}

impl Pcs {
    /// open 티켓 하나가 원격에 있고 두 PC 가 받은 상태.
    fn new(tag: &str) -> Pcs {
        let a = Home::board_git(tag, Some("ann"), true);
        std::fs::write(a.tickets().join("open/T-0001-t.md"), TICKET).unwrap();
        std::fs::write(a.tickets().join("_template.md"), pm_infra::shipped::file("templates/claude_code/.project_manager/wiki/tickets/_template.md").unwrap().bytes).unwrap();
        a.git(&a.board_root, &["add", "-A"]);
        a.git(&a.board_root, &["commit", "-q", "-m", "seed"]);
        a.git(&a.board_root, &["push", "-q"]);
        a.product_slot("code", 1, TASK);
        let b = Home::empty(&format!("{tag}-b"), Some("bob"));
        git(&a.tmp, &b.root, &["clone", "-q", a.remote().to_str().unwrap(), b.board_root.to_str().unwrap()]);
        b.product_slot("code", 1, TASK);
        Pcs { a, b }
    }

    fn on_remote(&self) -> Vec<String> {
        self.a.git(&self.a.remote(), &["ls-tree", "-r", "--name-only", "main", "tickets"]).lines().filter(|path| path.ends_with(".md")).map(str::to_string).collect()
    }

    fn away(&self) -> std::path::PathBuf {
        self.a.tmp.0.join("away.git")
    }
}

/// 시험 도우미의 `pm` 과 달리 손으로 둔 티켓을 대신 올려 주지 않는다.
fn pm(home: &Home, args: &[&str]) -> Run {
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp).arg("--home").arg(&home.root).args(args).current_dir(&home.root).output().unwrap();
    Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

fn status(home: &Home) -> String {
    home.git(&home.board_root, &["status", "--porcelain", "-uall"])
}

fn board_text(home: &Home, rel: &str) -> String {
    std::fs::read_to_string(home.board_root.join(rel)).unwrap()
}

fn new(home: &Home, title: &str) -> Run {
    pm(home, &["board", "new", title, "--task", TASK])
}

/// 만들자마자 다른 PC 에 보이고 번호가 겹치지 않는다. 다른 세션이 고치던 라운드가 있어도 막히지 않고 그 글은 남는다.
#[test]
fn new_tickets_of_two_pcs_get_different_numbers() {
    let w = Pcs::new("rp-new");
    let round = "tickets/rounds/T-0001/01-architect.md";
    std::fs::create_dir_all(w.a.board_root.join(round).parent().unwrap()).unwrap();
    std::fs::write(w.a.board_root.join(round), "처음\n").unwrap();
    w.a.git(&w.a.board_root, &["add", "-A"]);
    w.a.git(&w.a.board_root, &["commit", "-q", "-m", "round"]);
    w.a.git(&w.a.board_root, &["push", "-q"]);
    std::fs::write(w.a.board_root.join(round), "고치는 중\n").unwrap();
    for (home, title, id) in [(&w.a, "one", "T-0002"), (&w.b, "two", "T-0003"), (&w.a, "three", "T-0004")] {
        let run = new(home, title);
        assert_eq!(run.code, 0, "{run:?}");
        assert!(run.out.starts_with(&format!("created {id} (")) && !run.out.contains("커밋까지"), "{run:?}");
        assert!(w.on_remote().contains(&format!("tickets/draft/{id}-{title}.md")), "{:?}", w.on_remote());
    }
    assert_eq!((status(&w.a), board_text(&w.a, round).as_str()), (format!(" M {round}\n"), "고치는 중\n"));
    assert_eq!(status(&w.b), "");
}

/// 원격에 닿지 못하거나 원격이 거절하면 종료 1 이고 남는 것이 없다. 원격이 돌아온 뒤 같은 명령은 같은 번호를 쓴다.
#[test]
fn a_command_that_cannot_push_leaves_nothing() {
    let w = Pcs::new("rp-away");
    let before = (status(&w.a), w.a.git(&w.a.board_root, &["rev-parse", "HEAD"]), w.on_remote());
    std::fs::rename(w.a.remote(), w.away()).unwrap();
    for args in [&["board", "new", "x", "--task", TASK][..], &["board", "claim", "T-0001", "--task", TASK], &["board", "discard", "T-0001", "dropped", "--reason", "r", "--task", TASK]] {
        let run = pm(&w.a, args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
        assert!(run.err.contains(UNREACHABLE), "{run:?}");
    }
    std::fs::rename(w.away(), w.a.remote()).unwrap();
    #[cfg(unix)]
    {
        let hook = w.a.remote().join("hooks/pre-receive");
        common::fake_exec::write_executable(&hook, "#!/bin/sh\necho 받지 않는다 >&2\nexit 1\n");
        let run = new(&w.a, "x");
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
        assert!(run.err.contains("받지 않는다"), "{run:?}");
        std::fs::remove_file(&hook).unwrap();
    }
    assert_eq!((status(&w.a), w.a.git(&w.a.board_root, &["rev-parse", "HEAD"]), w.on_remote()), before);
    let run = new(&w.a, "x");
    assert!(run.code == 0 && run.out.starts_with("created T-0002 ("), "{run:?}");
}

/// 두 PC 가 잇달아 같은 티켓을 잡으면 하나만 된다. 진 쪽은 받은 뒤의 상태를 말하고 이 PC 도 원격과 같다.
#[test]
fn one_ticket_is_claimed_by_one_pc() {
    let w = Pcs::new("rp-claim");
    let claim = ["board", "claim", "T-0001", "--task", TASK];
    assert_eq!(pm(&w.a, &claim).code, 0);
    let lost = pm(&w.b, &claim);
    assert_eq!((lost.code, lost.out.as_str()), (1, ""), "{lost:?}");
    assert!(lost.err.contains("cannot claim T-0001: currently in claimed/"), "{lost:?}");
    assert!(board_text(&w.b, "tickets/claimed/T-0001-t.md").contains("claimed_by: ann/t1"));
    assert_eq!((status(&w.b), w.on_remote()), (String::new(), vec!["tickets/_template.md".to_string(), "tickets/claimed/T-0001-t.md".to_string()]));
}

/// 원격에 없는 티켓, 같은 번호의 파일이 둘인 티켓, 초안은 잡지 못한다.
#[test]
fn only_a_ticket_that_is_shared_once_can_be_claimed() {
    let w = Pcs::new("rp-shared");
    let refused = |id: &str, says: &str| {
        let before = (status(&w.a), w.on_remote());
        let run = pm(&w.a, &["board", "claim", id, "--task", TASK]);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
        assert!(run.err.contains(says), "{id}: {run:?}");
        assert_eq!((status(&w.a), w.on_remote()), before);
    };
    std::fs::write(w.a.tickets().join("open/T-0008-hand.md"), TICKET.replace("T-0001", "T-0008")).unwrap();
    refused("T-0008", "원격에 없다");
    std::fs::remove_file(w.a.tickets().join("open/T-0008-hand.md")).unwrap();

    let draft = new(&w.a, "draft");
    assert!(draft.out.starts_with("created T-0002 ("), "{draft:?}");
    refused("T-0002", "draft");

    // 두 PC 가 1.x 판으로 같은 번호를 만든 뒤다.
    for name in ["T-0009-one.md", "T-0009-two.md"] {
        std::fs::write(w.a.tickets().join("open").join(name), TICKET.replace("T-0001", "T-0009")).unwrap();
    }
    w.a.git(&w.a.board_root, &["add", "-A"]);
    w.a.git(&w.a.board_root, &["commit", "-q", "-m", "twice"]);
    w.a.git(&w.a.board_root, &["push", "-q"]);
    refused("T-0009", "T-0009-two.md");
}

/// 홈이 곧 등록된 코드 저장소면 커밋까지만 하고 그렇다고 적는다. 다른 저장소만 bare 로 받은 홈도 자기 행으로 안다.
#[test]
fn a_home_that_is_a_code_repository_is_not_pushed() {
    let home = Home::inline("rp-code", Some("ann"));
    let remote = home.with_home_remote();
    let other = home.tmp.0.join("other.git");
    home.git(&home.tmp.0, &["init", "-q", "--bare", other.to_str().unwrap()]);
    std::fs::create_dir_all(home.root.join(".repos")).unwrap();
    home.git(&home.root, &["clone", "-q", "--bare", other.to_str().unwrap(), ".repos/other.git"]);
    std::fs::write(home.root.join(".git/info/exclude"), "/.repos/\n/work/\n").unwrap();
    let row = |name: &str, git: &Path| format!("| {name} | {name} | - | - | {} | main |\n", git.display());
    home.write(".project_manager/areas.md", &format!("# Area Registry\n\n| repo | prefix | 영역 | area_owner | git | base |\n|---|---|---|---|---|---|\n{}{}", row("app", &remote), row("other", &other)));
    home.write(".project_manager/wiki/log/current.md", "# log\n");
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-q", "-m", "areas"]);
    let before = home.git(&remote, &["rev-parse", "main"]);
    let run = pm(&home, &["log", "add", "note", "제목", "글"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains(" (홈이 등록된 저장소 app 이라 커밋까지)"), "{run:?}");
    assert_eq!(home.git(&remote, &["rev-parse", "main"]), before);
    assert_eq!(home.git(&home.root, &["log", "-1", "--format=%s"]), "log note: 제목\n");
}

/// 올리는 도중 `pm` 이 죽어도 다음 명령이 잇는다. 원격이 받았으면 그 티켓이 이 PC 에 놓이고, 받지 않았으면 처음과 같다. 사용자의 push 훅이 `pm` 을
/// 죽이므로 죽는 자리가 정해져 있다.
#[cfg(unix)]
#[test]
fn a_killed_command_is_continued_by_the_next_one() {
    for (accepted, tag) in [(true, "rp-kill-sent"), (false, "rp-kill-kept")] {
        let w = Pcs::new(tag);
        let hook = w.a.board_root.join(".git/hooks/pre-push");
        // 훅의 부모는 git push 이고 그 부모가 pm 이다.
        let end = i32::from(!accepted);
        common::fake_exec::write_executable(&hook, &format!("#!/bin/sh\npush=$(ps -o ppid= -p $$)\nkill -9 $(ps -o ppid= -p $push)\nexit {end}\n"));
        let mut command = hermetic(env!("CARGO_BIN_EXE_pm"), &w.a.tmp);
        let killed = command.arg("--home").arg(&w.a.root).args(["board", "claim", "T-0001", "--task", TASK]).current_dir(&w.a.root).output().unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&killed.status), Some(9), "{killed:?}");
        // 출력을 받는 관은 git push 도 쥐고 있어, 여기 오면 push 는 끝났다.
        assert_eq!(status(&w.a), "", "끊긴 자리에 반만 바뀐 것이 없다");
        std::fs::remove_file(&hook).unwrap();
        let run = new(&w.a, "next");
        assert!(run.code == 0 && run.out.contains("created T-0002 ("), "{run:?}");
        let place = if accepted { "tickets/claimed/T-0001-t.md" } else { "tickets/open/T-0001-t.md" };
        assert_eq!(w.on_remote().iter().filter(|path| path.contains("T-0001")).collect::<Vec<_>>(), [place]);
        assert!(w.a.board_root.join(place).is_file());
        assert_eq!(status(&w.a), "");
        assert_eq!(w.a.git(&w.a.board_root, &["rev-parse", "HEAD"]), w.a.git(&w.a.remote(), &["rev-parse", "main"]));
        assert_eq!(common::git_run(&w.a.tmp, &w.a.board_root, &["rev-parse", "-q", "--verify", "HEAD~3"]).code, i32::from(!accepted));
    }
}

/// 접두를 주지 않은 발행은 등록부에서 접두를 정한다. 받아 보니 등록부가 바뀌었으면 만들지 않고, 다시 부르면 새 등록부로 정한다.
#[test]
fn a_ticket_follows_the_registry_another_pc_changed() {
    let w = Pcs::new("rp-registry");
    std::fs::write(w.b.board_root.join("areas.md"), "| repo | prefix |\n|---|---|\n| shop | PAY |\n").unwrap();
    w.b.git(&w.b.board_root, &["commit", "-qam", "areas"]);
    w.b.git(&w.b.board_root, &["push", "-q"]);
    let before = w.on_remote();
    let run = new(&w.a, "one");
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("등록부의 접두를 바꿨다"), "{run:?}");
    assert_eq!(w.on_remote(), before);
    let run = new(&w.a, "one");
    assert!(run.code == 0 && run.out.starts_with("created T-PAY-"), "{run:?}");
}

/// 앞 명령이 저장소 잠금을 쥔 동안의 Ctrl+C 는 잠금을 놓기 전에 130 으로 끝낸다.
#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_ends_a_command_that_waits_for_the_record_lock() {
    use pm_infra::fs::{exclusive_file_lock, DEFAULT_LOCK_MODE};
    use std::time::{Duration, Instant};
    const LIMIT: Duration = Duration::from_secs(60);
    const SIGINT: u32 = 2;
    let lab = crate::import_support::Lab::new("rp-ctrl-c");
    let home = lab.installed("home", "claude", &[]);
    let lock = pm_infra::paths::record_lock_file(&pm_infra::paths::home_at(&home, None, None).unwrap(), false);
    let output = exclusive_file_lock(&lock, DEFAULT_LOCK_MODE, || {
        let mut command = hermetic(env!("CARGO_BIN_EXE_pm"), &lab.tmp);
        command.arg("--home").arg(&home).args(["update", "--finish"]).current_dir(&home);
        let mut child = command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let started = Instant::now();
        let fds = format!("/proc/{}/fd", child.id());
        // 막 실행되는 자식에는 이 시험이 쥔 잠금 파일의 손잡이가 잠깐 남아 있다. Ctrl+C 처리기까지 건 뒤의 것만 기다리는 것으로 본다.
        let status = format!("/proc/{}/status", child.id());
        let catches = || {
            let text = std::fs::read_to_string(&status).unwrap_or_default();
            let caught = text.lines().find_map(|line| line.strip_prefix("SigCgt:")).map_or(0, |mask| u64::from_str_radix(mask.trim(), 16).unwrap());
            caught & (1 << (SIGINT - 1)) != 0
        };
        let opened = || std::fs::read_dir(&fds).is_ok_and(|names| names.flatten().any(|name| std::fs::read_link(name.path()).is_ok_and(|to| to == lock)));
        // 기다리는 쪽은 잠금 파일을 열고 닫기를 되풀이한다. 한 번 보았으면 기다린 것이다.
        let waits = || catches() && opened();
        let mut waited = waits();
        while !waited && child.try_wait().unwrap().is_none() && started.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(10));
            waited = waits();
        }
        assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
        while child.try_wait().unwrap().is_none() && started.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(10));
        }
        let ended = child.try_wait().unwrap().is_some();
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        assert!(waited && ended, "기다리지 않았거나 끝나지 않았다: {output:?}");
        Ok::<_, pm_core::exit::PmError>(output)
    })
    .unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
}

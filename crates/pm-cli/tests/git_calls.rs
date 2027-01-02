//! 명령 하나가 부르는 git 의 수. git 한 번이 느린 PC(Windows 는 한 번에 0.1초쯤)에서 명령이 느려지지 않게 상한을 둔다.

use crate::common::direct_git_calls;
use crate::session_review::shown_command;
use crate::session_support::{object, shell_words, shipped, text, write, SessionLab, CLUSTER, PM_SESSION};

/// 명령과 git 수의 상한. 지금 나오는 수이고 여유가 없다. OS 나 git 의 판마다 다르면 큰 쪽을 적고 까닭을 옆에 둔다. git 을 더 부르게 되면 까닭을 확인한 뒤에 올린다.
const LIMITS: [(&str, usize); 11] = [
    ("bootstrap", 64),
    ("board new", 29),
    ("session assign developer", 44),
    ("session list", 8),
    ("session list --json", 8),
    ("session list --json, 아무도 하지 않는 묶음 여섯을 더함", 8),
    ("session submit (구현)", 71),
    ("session assign code-reviewer", 57),
    ("session submit (리뷰)", 52),
    ("finish --dry-run", 35),
    ("finish", 143),
];

/// 묶음의 티켓들. 둘이라 티켓마다 되풀이하는 읽기도 센다.
const TICKETS: [&str; 2] = ["T-0001", "T-0002"];

/// 명령을 차례대로 돌리며 부른 git 을 모은다.
struct Counted {
    lab: SessionLab,
    calls: Vec<(&'static str, Vec<String>)>,
}

impl Counted {
    /// `pm <args…>` 를 돌리고 `name` 의 것으로 적는다. 훅은 돌리지 않는다.
    fn pm(&mut self, name: &'static str, session: &str, args: &[&str]) {
        let trace = self.lab.slots.tmp.0.join(format!("git-calls-{}.json", self.calls.len()));
        self.lab.env.push(("GIT_TRACE2_EVENT", trace.clone()));
        self.lab.pm(Some(session), args).ok();
        self.lab.env.pop();
        let root = format!("{}{}", self.lab.slots.tmp.0.display(), std::path::MAIN_SEPARATOR);
        self.calls.push((name, direct_git_calls(&trace).iter().filter_map(|argv| counted(argv, &root)).collect()));
    }
}

/// 세는 호출의 글 — `<폴더>: <명령>`. 경로에서 시험 폴더 `root` 를 떼고 앞의 `-c 이름=값` 도 뗀다. `fetch` 는 마지막으로 받은 때에 따라 돌거나 돌지 않아
/// 세지 않는다.
fn counted(argv: &[String], root: &str) -> Option<String> {
    let (mut rest, mut folder) = (argv, "");
    while let [flag @ ("-c" | "-C"), value, after @ ..] = rest.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        if *flag == "-C" {
            folder = value;
        }
        rest = &rest[rest.len() - after.len()..];
    }
    (rest.first().map(String::as_str) != Some("fetch")).then(|| format!("{folder}: {}", rest.join(" ")).replace(root, ""))
}

/// 상한을 넘은 명령의 글 — 부른 차례와 되풀이한 것.
fn over_limit(name: &str, limit: usize, calls: &[String]) -> String {
    let mut text = format!("{name}: git {}번 (상한 {limit})\n", calls.len());
    let mut seen: Vec<(&String, usize)> = Vec::new();
    for (at, call) in calls.iter().enumerate() {
        text += &format!("  {:>3}  {call}\n", at + 1);
        match seen.iter_mut().find(|(other, _)| *other == call) {
            Some((_, times)) => *times += 1,
            None => seen.push((call, 1)),
        }
    }
    text += "  되풀이한 것 (두 번 이상)\n";
    for (call, times) in seen.iter().filter(|(_, times)| *times > 1) {
        text += &format!("  {times:>3}번  {call}\n");
    }
    text
}

/// 작업 폴더 둘과 티켓 둘인 홈에서 시작부터 종결까지의 한 바퀴.
#[test]
fn commands_stay_under_their_git_calls() {
    let lab = SessionLab::opened("claude", "git-calls");
    lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
    lab.pm(None, &["config", "alloc", "shop", "--task", "main"]).ok();
    write(&lab.board().join("tickets/_template.md"), &shipped(".project_manager/wiki/tickets/_template.md"));
    lab.commit_board("양식");
    lab.add_remote();
    let mut counted = Counted { lab, calls: Vec::new() };

    // 시작은 검사 훅이 남긴 세션 기록이 있어야 한다.
    assert_eq!(counted.lab.blocked(PM_SESSION, "Bash", object(&[("command", text("pm bootstrap --task main"))]), false), None);
    counted.pm("bootstrap", PM_SESSION, &["bootstrap", "--task", "main"]);
    counted.pm("board new", PM_SESSION, &["board", "new", "다음 일", "--task", "main", "--touches", "none"]);
    counted.pm("session assign developer", PM_SESSION, &["session", "assign", "developer", TICKETS[0], TICKETS[1], "쿠폰 칸을 더한다"]);
    let developer = counted.lab.launched();
    counted.lab.join(&developer);
    counted.pm("session list", PM_SESSION, &["session", "list"]);
    counted.pm("session list --json", PM_SESSION, &["session", "list", "--json"]);
    let added: Vec<_> = (1..=6)
        .flat_map(|number| {
            let (id, cluster) = (format!("T-010{number}"), format!("C-more{number}"));
            let ticket = counted.lab.board().join(format!("tickets/claimed/{id}-x.md"));
            let record = counted.lab.board().join(format!("tickets/clusters/{cluster}.md"));
            write(&ticket, &std::fs::read_to_string(counted.lab.board().join("tickets/claimed/T-0001-x.md")).unwrap().replace("T-0001", &id).replace(CLUSTER, &cluster));
            write(&record, &format!("---\nid: {cluster}\ntickets:\n- {id}\nbranch: task/more{number}\n---\n"));
            [ticket, record]
        })
        .collect();
    counted.pm(LIMITS[5].0, PM_SESSION, &["session", "list", "--json"]);
    added.iter().for_each(|path| std::fs::remove_file(path).unwrap());
    counted.lab.edit(&developer, &counted.lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    for id in TICKETS {
        counted.lab.fill_round(&developer, &format!("{id}/01-developer.md"), "한 일");
    }
    counted.pm("session submit (구현)", &developer, &["session", "submit"]);
    counted.pm("session assign code-reviewer", PM_SESSION, &["session", "assign", "code-reviewer", CLUSTER, "전체를 본다"]);
    let reviewer = counted.lab.launched();
    counted.lab.join(&reviewer);
    for id in TICKETS {
        counted.lab.write_review(&reviewer, &format!("{id}/02-code-reviewer.md"), &[], &[]);
    }
    counted.pm("session submit (리뷰)", &reviewer, &["session", "submit"]);
    counted.lab.compare_lessons(&reviewer);
    counted.lab.pm(Some(&reviewer), &["session", "submit"]).ok();

    counted.lab.open_integration();
    for id in TICKETS {
        let ticket = counted.lab.board().join(format!("tickets/claimed/{id}-x.md"));
        let before = std::fs::read_to_string(&ticket).unwrap();
        std::fs::write(&ticket, before.replace("- [ ] 구현", "- [x] 구현")).unwrap();
    }
    let command = shown_command(&counted.lab, "pm finish --cluster");
    let words = shell_words(&command);
    let finish: Vec<&str> = words[1..].iter().map(String::as_str).collect();
    counted.pm("finish --dry-run", PM_SESSION, &[&finish[..], &["--dry-run"]].concat());
    counted.pm("finish", PM_SESSION, &finish);
    for id in TICKETS {
        assert!(counted.lab.board().join(format!("tickets/done/{id}-x.md")).exists(), "{id}");
    }

    assert_eq!(counted.calls[4].1, counted.calls[5].1, "아무도 하지 않는 묶음이 늘어도 git 을 더 부르지 않는다");
    assert_eq!(counted.calls.iter().map(|(name, _)| *name).collect::<Vec<_>>(), LIMITS.map(|(name, _)| name));
    let over: Vec<String> = counted.calls.iter().zip(LIMITS).filter(|((_, calls), (_, limit))| calls.len() > *limit).map(|((name, calls), (_, limit))| over_limit(name, limit, calls)).collect();
    assert!(over.is_empty(), "\n{}", over.join("\n"));
}

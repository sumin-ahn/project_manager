//! 첫 티켓을 처음부터 종결까지 돌리는 흐름 시험(9단계 R9-08). 설치한 홈에서 발행, 묶음, 승격, 난이도, 잡기, 브랜치 전환, 종결을 차례로 부른다.
//!
//! 하네스는 `import_support::Lab` 의 가짜 하네스 폴더만 PATH 에 있다.

use crate::common::{git, Run};
use crate::import_support::{fill_ticket_file, rel, Lab};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const TASK: &str = "demo-task";
const GROUP: &str = "first-probe";
const TICKETS: &str = ".project_manager/wiki/tickets";
const REPOS: [&str; 2] = ["repoa", "repob"];
/// 폴더를 지목하지 않은 부름이 폴더 여럿 앞에서 멈출 때 오류 글에 든 말.
const AMBIGUOUS: &str = "모호";

fn work_branch(task: &str, number: usize) -> String {
    if number == 1 { task.to_string() } else { format!("{task}-work") }
}

/// 발행 출력 `created T-NNNN …` 의 티켓 ID.
fn created_ticket_id(run: &Run) -> String {
    let line = run.out.lines().find(|line| line.starts_with("created T-")).unwrap_or_else(|| panic!("{}", run.out));
    line["created ".len()..].split(' ').next().unwrap().to_string()
}

// ---------------------------------------------------------------- 채택자

/// 설치한 채택자 홈 하나(임시 뿌리·가짜 하네스 포함).
struct Adopter {
    lab: Lab,
    home: PathBuf,
    name: String,
}

impl Adopter {
    /// 작업 폴더에 파일 하나를 커밋한다. 종결은 커밋한 것만 합친다.
    fn write_and_commit(&self, folder: &Path, name: &str, text: &str) {
        std::fs::write(folder.join(name), text).unwrap();
        git(&self.lab.tmp, folder, &["add", name]);
        git(&self.lab.tmp, folder, &["commit", "-q", "-m", name]);
    }

    /// 설치 → 기준 커밋 → 작업 폴더 `folders` 개 만들기 → task 새로 만들고 폴더 `folders` 개 빌리기 → 폴더마다 검증 방법 `none`.
    /// 새 폴더는 브랜치 없이 만들어진다(`task branch` 는 부르는 쪽이 한다).
    fn guided(tag: &str, harness: &str, folders: usize) -> Adopter {
        let lab = Lab::new(tag);
        let home = lab.installed("adopter", harness, &[]);
        git(&lab.tmp, &home, &["config", "user.email", "t0956@example.invalid"]);
        git(&lab.tmp, &home, &["config", "user.name", "t0956"]);
        let adopter = Adopter { lab, home, name: "adopter".into() };
        for _ in 0..folders {
            adopter.ok(&["config", "worktree", "add", "adopter", "--user-ack", "adopter"]);
        }
        adopter.ok(&["config", "task", "new", TASK]);
        for _ in 0..folders {
            adopter.ok(&["config", "alloc", "adopter", "--task", TASK]);
        }
        for number in 1..=folders {
            adopter.ok(&["config", "verify", &format!("work/adopter_{number}"), "none"]);
        }
        adopter
    }

    /// `guided` 에 폴더마다 `task branch` 를 실행해 작업 브랜치까지 만든 홈.
    fn ready(tag: &str, harness: &str, folders: usize) -> Adopter {
        let adopter = Adopter::guided(tag, harness, folders);
        adopter.task_branch("adopter", TASK, 1..=folders);
        adopter
    }

    fn pm(&self, args: &[&str]) -> Run {
        self.lab.pm(&self.home, args)
    }

    fn ok(&self, args: &[&str]) -> Run {
        let run = self.pm(args);
        assert_eq!(run.code, 0, "{args:?}\n{}\n{}", run.out, run.err);
        run
    }

    fn git_dir(&self, repo: &str) -> String {
        self.home.join(".repos").join(format!("{repo}.git")).display().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.lab.tmp, &self.home, args)
    }

    /// 그 저장소 공용 저장소의 기본 브랜치(설치·등록이 areas base 로 적은 값).
    fn base_branch(&self, repo: &str) -> String {
        self.git(&["--git-dir", &self.git_dir(repo), "symbolic-ref", "--short", "HEAD"]).trim().to_string()
    }

    /// 폴더마다 작업 브랜치를 만든다. 통합 폴더(1번)는 task 이름, 그 밖은 `<task>-work` 브랜치다.
    fn task_branch(&self, repo: &str, task: &str, numbers: impl IntoIterator<Item = usize>) {
        let base = self.base_branch(repo);
        for number in numbers {
            self.ok(&["config", "task", "branch", task, &format!("work/{repo}_{number}"), &work_branch(task, number), "--from", &base]);
        }
    }

    /// `pick` 은 폴더의 지목(`--repo`, `--slot`)이다.
    fn new_ticket(&self, title: &str, pick: &[&str]) -> Run {
        self.ok(&[&["board", "new", title, "--task", TASK][..], pick].concat())
    }

    fn cluster_new(&self, tid: &str, pick: &[&str]) -> Run {
        self.pm(&[&["board", "cluster", "new", GROUP, "--tickets", tid, "--task", TASK][..], pick].concat())
    }

    fn cluster(&self, tid: &str, pick: &[&str]) {
        let run = self.cluster_new(tid, pick);
        assert_eq!(run.code, 0, "{run:?}");
    }

    /// 승격, 난이도, 잡기.
    fn promote_and_claim(&self, tid: &str, pick: &[&str]) {
        self.ok(&["board", "promote", tid]);
        self.ok(&["board", "tier", tid, "pm-direct"]);
        self.ok(&[&["board", "claim", tid, "--task", TASK][..], pick].concat());
    }

    fn switch(&self, slot: &str) -> Run {
        self.pm(&["worktree", "switch", slot, &format!("task/{GROUP}")])
    }

    fn finish(&self, tid: &str) -> Run {
        self.pm(&["finish", tid, "--task", TASK])
    }

    fn tickets_in(&self, status: &str) -> BTreeSet<String> {
        let dir = rel(&self.home, &format!("{TICKETS}/{status}"));
        match std::fs::read_dir(dir) {
            Ok(entries) => entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("T-") && name.ends_with(".md")).collect(),
            Err(_) => BTreeSet::new(),
        }
    }

    /// 티켓 파일(상태 폴더 어디든 정확히 하나).
    fn ticket(&self, tid: &str) -> PathBuf {
        let mut found = Vec::new();
        for status in std::fs::read_dir(rel(&self.home, TICKETS)).unwrap().flatten() {
            if !status.path().is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(status.path()).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&format!("{tid}-")) && name.ends_with(".md") {
                    found.push(entry.path());
                }
            }
        }
        assert_eq!(found.len(), 1, "{tid}: {found:?}");
        found.remove(0)
    }

    /// promote 전 본문 자리표시자 채우기(사람이 하는 일). `touches` 는 frontmatter 목록.
    fn fill_ticket(&self, tid: &str, touches: &[&str]) {
        fill_ticket_file(&self.ticket(tid), touches);
    }

    fn file_name_of(&self, tid: &str) -> BTreeSet<String> {
        BTreeSet::from([self.ticket(tid).file_name().unwrap().to_string_lossy().into_owned()])
    }

    fn check_dod(&self, tid: &str) {
        let path = self.ticket(tid);
        let text = std::fs::read_to_string(&path).unwrap().replace("- [ ] ", "- [x] ");
        std::fs::write(path, text).unwrap();
    }

    fn cluster_dir(&self) -> PathBuf {
        rel(&self.home, &format!("{TICKETS}/clusters"))
    }

    /// 묶음의 base_branch(머지 대상) — `board cluster show` 의 `base_branch:` 줄 값.
    fn cluster_base(&self, cluster: &str) -> String {
        let shown = self.ok(&["board", "cluster", "show", cluster]);
        let values: Vec<String> = shown.out.lines().filter_map(|line| line.trim().strip_prefix("base_branch:").map(|value| value.trim().to_string())).collect();
        assert_eq!(values.len(), 1, "{}", shown.out);
        values.into_iter().next().unwrap()
    }

    /// 저장소 공용 저장소의 브랜치 `base` 의 파일 내용(없으면 None).
    fn file_on_branch(&self, repo: &str, base: &str, relpath: &str) -> Option<String> {
        let shown = std::process::Command::new("git")
            .args(["--git-dir", &self.git_dir(repo), "show", &format!("{base}:{relpath}")])
            .env("PATH", self.lab.git_path())
            .output()
            .unwrap();
        shown.status.success().then(|| String::from_utf8_lossy(&shown.stdout).into_owned())
    }
}

// ---------------------------------------------------------------- 시험

/// 작업 폴더가 둘이면 지목한 폴더에서 고친 것이 통합 브랜치에 합쳐진다. 지목하지 않은 묶음 선언은 1 이다.
#[test]
fn integration_folder_merges_code_change() {
    let adopter = Adopter::ready("cf-integration", "claude", 2);
    let repo = adopter.name.clone();
    let (work, integration) = (["--repo", &repo, "--slot", "2"], ["--repo", &repo, "--slot", "1"]);
    let tid = created_ticket_id(&adopter.new_ticket("probe", &work));
    adopter.fill_ticket(&tid, &["probe.txt"]);
    let ambiguous = adopter.cluster_new(&tid, &[]);
    assert!(ambiguous.code == 1 && ambiguous.err.contains(AMBIGUOUS), "{}\n{}", ambiguous.out, ambiguous.err);
    adopter.cluster(&tid, &integration);
    adopter.promote_and_claim(&tid, &work);
    assert_code_change_lands(&adopter, &tid, 2);
}

/// 폴더 `number` 를 묶음 브랜치로 옮겨 고치고 종결하면 고친 것이 통합 브랜치에 있다.
fn assert_code_change_lands(home: &Adopter, tid: &str, number: usize) {
    let slot = format!("work/{}_{number}", home.name);
    assert_eq!(home.switch(&slot).code, 0);
    home.write_and_commit(&rel(&home.home, &slot), "probe.txt", "hello\n");
    home.check_dod(tid);
    let finished = home.finish(tid);
    assert_eq!(finished.code, 0, "{finished:?}");
    let base = home.cluster_base(GROUP);
    assert_eq!(home.file_on_branch(&home.name, &base, "probe.txt").as_deref(), Some("hello\n"));
    assert_eq!(home.tickets_in("done"), home.file_name_of(tid));
}

/// 폴더가 하나면 통합 브랜치를 든 폴더가 없어 코드 변경의 종결이 1 이고 아무것도 쓰지 않는다. 폴더를 하나 더 빌리면 합쳐진다. 빌릴 폴더가 없을 때의
/// 출력이 만드는 명령을 준다.
#[test]
fn one_folder_code_change_borrows_second_folder() {
    let one = Adopter::ready("cf-one", "claude", 1);
    let tid = created_ticket_id(&one.new_ticket("probe", &[]));
    one.fill_ticket(&tid, &["probe.txt"]);
    one.cluster(&tid, &[]);
    one.promote_and_claim(&tid, &[]);
    assert_eq!(one.switch("work/adopter_1").code, 0);
    one.write_and_commit(&rel(&one.home, "work/adopter_1"), "probe.txt", "hello\n");
    one.check_dod(&tid);
    let blocked = one.finish(&tid);
    assert!(blocked.code == 1 && blocked.err.contains("체크아웃한 작업 트리를 찾지 못했다"), "{}", blocked.err);
    assert_eq!(one.tickets_in("claimed"), one.file_name_of(&tid));

    let two = Adopter::ready("cf-two", "claude", 1);
    let repo = two.name.clone();
    let exhausted = two.pm(&["config", "alloc", &repo, "--task", TASK]);
    let output = format!("{}{}", exhausted.out, exhausted.err);
    let approved = output.split("`pm config worktree add ").nth(1).map(|tail| tail.split('`').next().unwrap().to_string());
    assert!(exhausted.code == 1 && approved.is_some(), "{output}");
    let approved = format!("config worktree add {}", approved.unwrap());
    two.ok(&approved.split_whitespace().collect::<Vec<_>>());
    two.task_branch(&repo, TASK, [2]);
    two.ok(&["config", "verify", &format!("work/{repo}_2"), "none"]);
    let (work, integration) = (["--repo", &repo, "--slot", "2"], ["--repo", &repo, "--slot", "1"]);
    let tid = created_ticket_id(&two.new_ticket("probe", &work));
    two.fill_ticket(&tid, &["probe.txt"]);
    two.cluster(&tid, &integration);
    two.promote_and_claim(&tid, &work);
    assert_code_change_lands(&two, &tid, 2);
}

/// 저장소 둘을 등록하고 저장소마다 작업 폴더를 `folders` 개 만든 홈(공용 저장소 원본은 임시 뿌리의 로컬 git 저장소).
fn multirepo_home(tag: &str, folders: usize) -> Adopter {
    let lab = Lab::new(tag);
    let home = lab.installed("adopter", "claude", &[]);
    git(&lab.tmp, &home, &["config", "user.email", "t0956@example.invalid"]);
    git(&lab.tmp, &home, &["config", "user.name", "t0956"]);
    let adopter = Adopter { lab, home, name: "adopter".into() };
    for repo in REPOS {
        let origin = adopter.lab.repo(&format!("origin-{repo}"));
        std::fs::write(origin.join("README.md"), format!("# {repo}\n")).unwrap();
        adopter.lab.commit(&origin);
        adopter.ok(&["config", "repo", "add", repo, "--git", &origin.display().to_string(), "--owner", "bootstrap"]);
        for _ in 0..folders {
            adopter.ok(&["config", "worktree", "add", repo, "--user-ack", repo]);
        }
    }
    adopter
}

/// 다중 저장소 홈에서 task 가 저장소마다 폴더 `folders` 개를 빌리고 폴더마다 검증 방법 `none` 을 둔다.
fn borrow_multirepo_folders(adopter: &Adopter, task: &str, folders: usize) {
    adopter.ok(&["config", "task", "new", task]);
    for repo in REPOS {
        for _ in 0..folders {
            adopter.ok(&["config", "alloc", repo, "--task", task]);
        }
    }
    for repo in REPOS {
        for number in 1..=folders {
            adopter.ok(&["config", "verify", &format!("work/{repo}_{number}"), "none"]);
        }
    }
}

/// 저장소마다 폴더가 둘인 task 가 저장소마다 묶음 하나를 차례로 종결하면, 고친 것이 그 저장소의 통합 브랜치에만 있다.
#[test]
fn multirepo_code_lands_only_in_its_own_repo() {
    let home = multirepo_home("cf-multi-land", 2);
    borrow_multirepo_folders(&home, TASK, 2);
    for name in REPOS {
        home.task_branch(name, TASK, 1..=2);
    }
    let file = |repo: &str| format!("{repo}.txt");
    let mut done = BTreeSet::new();
    for (index, repo) in REPOS.into_iter().enumerate() {
        let (work, integration) = (["--repo", repo, "--slot", "2"], ["--repo", repo, "--slot", "1"]);
        let group = format!("probe-{index}");
        let tid = created_ticket_id(&home.new_ticket(&group, &work));
        home.fill_ticket(&tid, &[&file(repo)]);
        home.ok(&[&["board", "cluster", "new", &group, "--tickets", &tid, "--task", TASK][..], &integration].concat());
        home.promote_and_claim(&tid, &work);
        let slot = format!("work/{repo}_2");
        home.ok(&["worktree", "switch", &slot, &format!("task/{group}")]);
        home.write_and_commit(&rel(&home.home, &slot), &file(repo), "hello\n");
        home.check_dod(&tid);
        let finished = home.finish(&tid);
        assert_eq!(finished.code, 0, "{finished:?}");
        done.extend(home.file_name_of(&tid));
        assert_eq!(home.tickets_in("done"), done);
        assert_eq!(home.cluster_base(&group), TASK);
        assert_eq!(home.file_on_branch(repo, TASK, &file(repo)).as_deref(), Some("hello\n"));
    }
    for repo in REPOS {
        for other in REPOS.into_iter().filter(|other| *other != repo) {
            assert_eq!(home.file_on_branch(repo, TASK, &file(other)), None, "{repo} 에 {other} 의 변경이 있다");
        }
    }
}

/// 저장소마다 폴더를 하나씩 빌린 task 가 첫 티켓을 닫는다. `--task` 만 준 묶음 선언은 1 이고, 지목하지 않은 저장소의 폴더로는 옮기지 못한다.
#[test]
fn multirepo_one_folder_each_closes_first_ticket() {
    let home = multirepo_home("cf-multi-one", 1);
    let (repo, other) = (REPOS[0], REPOS[1]);
    borrow_multirepo_folders(&home, TASK, 1);
    for name in REPOS {
        home.task_branch(name, TASK, [1]);
    }
    let pick = ["--repo", repo, "--slot", "1"];
    let tid = created_ticket_id(&home.new_ticket("probe", &pick));
    home.fill_ticket(&tid, &[]);
    let ambiguous = home.cluster_new(&tid, &[]);
    assert!(ambiguous.code == 1 && ambiguous.err.contains(AMBIGUOUS), "{}\n{}", ambiguous.out, ambiguous.err);
    home.cluster(&tid, &pick);
    home.promote_and_claim(&tid, &pick);
    let wrong = home.switch(&format!("work/{other}_1"));
    assert!(wrong.code == 1 && wrong.err.contains("지정한 브랜치가 없다"), "{}\n{}", wrong.out, wrong.err);
    let early = home.finish(&tid);
    assert!(early.code == 1 && early.err.contains("작업 트리 해소"), "{early:?}");
    assert_eq!(home.switch(&format!("work/{repo}_1")).code, 0);
    home.check_dod(&tid);
    let finished = home.finish(&tid);
    assert_eq!(finished.code, 0, "{finished:?}");
    assert_eq!(home.tickets_in("done"), home.file_name_of(&tid));
    assert!(std::fs::read_to_string(home.cluster_dir().join(format!("C-{GROUP}.md"))).unwrap().contains("status: closed"));
}

/// 발행 출력이 안내하는 승격 명령은 빈 절이 남으면 1, 본문을 채우고 묶음을 만들면 0 이다. 초안이 남아 있어도 `lint --blocking` 은 0 이다(손
/// push 의 검사가 다른 사람의 초안에 막히지 않는다).
#[test]
fn new_output_names_the_promote_command() {
    let adopter = Adopter::ready("cf-lint", "claude", 1);
    let created = adopter.new_ticket("lint probe", &[]);
    let tid = created_ticket_id(&created);
    let advised = created.out.split("채운 뒤 `").nth(1).map(|tail| tail.split('`').next().unwrap().to_string()).unwrap_or_default();
    assert_eq!(advised, format!("pm board promote {tid}"), "{}", created.out);
    // 출력은 `pm` 명령을 가리킨다: 앞의 `pm` 을 떼고 그대로 돌린다.
    let args: Vec<&str> = advised.split_whitespace().skip(1).collect();
    let unfilled = adopter.pm(&args);
    assert!(unfilled.code == 1 && unfilled.err.contains("placeholder"), "{}\n{}", unfilled.out, unfilled.err);
    adopter.ok(&["board", "lint", "--blocking"]);
    adopter.fill_ticket(&tid, &[]);
    adopter.cluster(&tid, &[]);
    let promoted = adopter.ok(&args);
    assert_eq!(promoted.out, format!("promoted {tid} (홈이 등록된 저장소 adopter 이라 커밋까지)\n"));
    assert_eq!(adopter.tickets_in("open"), adopter.file_name_of(&tid));
}

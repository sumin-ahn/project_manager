//! 실제 실행 파일 `pm --home <홈> bootstrap --task <이름>` 시험(R5-04 설계 18장 pm-cli 몫·19장 N01~N03·N09·N10·N12·N13).
//!
//! 홈은 `slot_home` 의 홈 B(board 폴더가 따로 git 저장소이고 임시 bare 원격이 있다) 위에 홈 뿌리 git 저장소를 더한 것이다. 세션 기록은
//! 가드 훅 대신 `common::record_pm_claim` 으로 쓴다(하네스를 띄우지 않는다). fetch 는 시험이 만든 임시 bare
//! 원격에만 간다. 출력 글의 Python 바이트 대조는 `tools/twoway/bootstrap.py` 가 한다. 여기서는 갈래·쓰기·종료 코드를 본다.

use crate::common;
use crate::slot_home;

use common::Run;
use slot_home::{Layout, SlotHome};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const HOME_GITIGNORE: &str = ".project_manager/.local/\nwork/\n.repos/\n.project_manager/board/\n";
const SESSION: &str = "sess-A";
const OTHER_SESSION: &str = "sess-B";

struct Boot {
    s: SlotHome,
}

impl Boot {
    /// 홈 B + 홈 뿌리 git 저장소(첫 커밋 하나).
    fn new(tag: &str) -> Boot {
        Boot::with_layout(tag, Layout::B)
    }

    fn with_layout(tag: &str, layout: Layout) -> Boot {
        let s = SlotHome::new(tag, layout);
        std::fs::write(s.home.join(".gitignore"), HOME_GITIGNORE).unwrap();
        common::ship_settings(&s.home);
        s.git(&s.home, &["init", "-q"]);
        s.git(&s.home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        s.git(&s.home, &["add", "-A"]);
        s.git(&s.home, &["commit", "-q", "-m", "home init"]);
        Boot { s }
    }

    fn home(&self) -> &Path {
        &self.s.home
    }

    fn engine_home(&self) -> pm_core::home::Home {
        pm_infra::paths::home_at(&self.s.home, None, None).unwrap()
    }

    /// 연 task 마다의 (task, 하네스 세션).
    fn open_tasks(&self) -> Vec<(String, String)> {
        pm_infra::pool_store::read_records(&self.engine_home()).unwrap().sessions.into_iter().filter(|row| !row.session.is_empty()).map(|row| (row.task, row.session)).collect()
    }

    fn local(&self, rel: &str) -> PathBuf {
        join_rel(&self.s.home, &format!(".project_manager/.local/{rel}"))
    }

    fn claim_file(&self, task: &str) -> PathBuf {
        self.local(&format!("session-claims/{task}@pm.json"))
    }

    fn log(&self) -> PathBuf {
        self.s.home.join(".project_manager/wiki/log/current.md")
    }

    /// 저장소 `code` 를 등록하고 슬롯 `count` 개를 만든다.
    fn code(&self, count: usize) {
        self.s.registered("code");
        for _ in 0..count {
            self.s.ok(&["config", "worktree", "add", "code", "--user-ack", "code"]);
        }
    }

    /// task 에 슬롯 하나를 빌리고 그 폴더에 브랜치 `branch` 를 만든다. 슬롯 이름을 돌려준다.
    fn hold(&self, task: &str, branch: &str) -> String {
        let run = self.s.ok(&["config", "alloc", "code", "--task", task]);
        let slot = ["code_1", "code_2", "code_3"]
            .into_iter()
            .find(|slot| run.out.starts_with(&format!("✓ 슬롯 대여: work/{slot} ")))
            .unwrap_or_else(|| panic!("{}", run.out))
            .to_string();
        self.s.ok(&["config", "task", "branch", task, &slot, branch, "--from", "main"]);
        format!("work/{slot}")
    }

    fn claim(&self, task: &str, session: &str) {
        crate::common::record_pm_claim(&self.s.home, task, session);
    }

    fn boot(&self, task: &str, extra: &[&str]) -> Run {
        self.boot_env(task, extra, &[])
    }

    fn boot_env(&self, task: &str, extra: &[&str], env: &[(&str, &str)]) -> Run {
        let mut args = vec!["bootstrap", "--task", task];
        args.extend_from_slice(extra);
        self.s.pm_env(&args, env)
    }

    /// 세션 기록을 쓰고 부트스트랩.
    fn run(&self, task: &str, session: &str, extra: &[&str]) -> Run {
        self.claim(task, session);
        self.boot(task, extra)
    }

    /// 성공해야 하는 부트스트랩.
    fn ok(&self, task: &str, session: &str, extra: &[&str]) -> Run {
        let run = self.run(task, session, extra);
        assert_eq!(run.code, 0, "{}{}", run.out, run.err);
        run
    }

    fn json(&self, task: &str, session: &str) -> pm_pycompat::pyjson::JValue {
        let run = self.ok(task, session, &["--json"]);
        pm_pycompat::pyjson::loads(&run.out).unwrap()
    }

    fn ticket(&self, id: &str, status: &str, title: &str, task: &str) {
        let dir = self.s.board().join("tickets").join(status);
        std::fs::create_dir_all(&dir).unwrap();
        let claimed = if status == "open" { "null".to_string() } else { format!("t@t/{task}") };
        std::fs::write(
            dir.join(format!("{id}-x.md")),
            format!(
                "---\nid: {id}\ntitle: {title}\nstatus: {status}\nclaimed_by: {claimed}\nclaimed_at: null\ncompleted_at: null\ncreated_by: t@t/{task}\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ntags: []\n---\n\n# {id} — {title}\n\n## 목표\nx\n\n## 완료 조건 (Definition of Done)\n- [x] 구현\n\n## 참고\n- 없음\n"
            ),
        )
        .unwrap();
    }

    /// 홈 아래 모든 파일 바이트(`.git` 폴더 안과 `.repos` 는 빼고, 대신 각 git 저장소의 HEAD·참조 목록을 넣는다).
    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        walk(&self.s.home, &self.s.home, &mut files);
        let mut repos = vec![self.s.home.clone(), self.s.board()];
        for slot in ["work/code_1", "work/code_2"] {
            if self.s.slot(slot).join(".git").exists() {
                repos.push(self.s.slot(slot));
            }
        }
        for repo in repos {
            let refs = self.s.git(&repo, &["for-each-ref", "--format=%(refname) %(objectname)"]);
            let head = common::git_run(&self.s.tmp, &repo, &["symbolic-ref", "-q", "HEAD"]).out;
            files.insert(format!("git:{}", repo.display()), format!("{head}{refs}").into_bytes());
        }
        files
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        self.s.git(cwd, args)
    }

    /// 슬롯 행의 도착 상태 기록(`git`)을 지운다(기록 없는 슬롯).
    fn drop_record(&self, slot: &str) {
        let home = self.engine_home();
        pm_infra::pool_store::with_lease_lock(&home, || {
            let mut leases = pm_infra::pool_store::read_leases(&home).unwrap();
            leases.iter_mut().filter(|lease| lease.slot == slot).for_each(|lease| lease.git = None);
            Ok(pm_infra::pool_store::write_leases(&home, &leases)?)
        })
        .unwrap();
    }
}

/// `rel`(`/` 로 나눈 상대 경로)을 마디마다 붙인다 — 엔진이 경로를 만드는 방식과 같아 Windows 에서도 구분자가 `\` 하나로 맞는다.
fn join_rel(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |path, part| path.join(part))
}

/// 홈 아래 모든 파일 바이트의 열쇠 — 상대 경로를 `/` 로 잇는다(OS 와 상관없이 같은 열쇠).
fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == ".git" && path.is_dir() || name == ".repos" {
            continue;
        }
        if path.is_dir() {
            walk(root, &path, files);
        } else {
            let rel: Vec<String> =
                path.strip_prefix(root).unwrap().components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
            files.insert(rel.join("/"), std::fs::read(&path).unwrap());
        }
    }
}

fn key<'a>(value: &'a pm_pycompat::pyjson::JValue, name: &str) -> &'a pm_pycompat::pyjson::JValue {
    let pm_pycompat::pyjson::JValue::Obj(pairs) = value else { panic!("객체가 아니다: {value:?}") };
    &pairs.iter().find(|(k, _)| k == name).unwrap_or_else(|| panic!("키 없음: {name}")).1
}

fn text(value: &pm_pycompat::pyjson::JValue) -> &str {
    match value {
        pm_pycompat::pyjson::JValue::Str(text) => text,
        other => panic!("글이 아니다: {other:?}"),
    }
}

fn len(value: &pm_pycompat::pyjson::JValue) -> usize {
    match value {
        pm_pycompat::pyjson::JValue::Arr(items) => items.len(),
        other => panic!("배열이 아니다: {other:?}"),
    }
}

/// 시험 프로세스 PATH 에서 찾은 git 실행 파일.
#[cfg(unix)]
fn real_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("git")).find(|path| path.is_file()).expect("git")
}

/// git 호출을 `log` 에 적고 `fail` 글이 인자에 들면 128 로 끝나는 가짜 git 폴더(Unix sh).
#[cfg(unix)]
fn logging_git(boot: &Boot, fail: Option<&str>) -> (PathBuf, PathBuf) {
    let bin = boot.s.tmp.0.join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = boot.s.tmp.0.join("git-calls.log");
    let fail_case = fail.map_or(String::new(), |word| format!("case \"$*\" in *{word}*) exit 128;; esac\n"));
    common::fake_exec::write_executable(
        &bin.join("git"),
        &format!("#!/bin/sh\necho \"$*\" >> '{}'\n{fail_case}exec '{}' \"$@\"\n", log.display(), real_git().display()),
    );
    (bin, log)
}

#[cfg(unix)]
fn path_with(bin: &Path) -> String {
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

/// 세션 기록의 시각과 같은 `YYYY-MM-DD` (지금 + `offset_hours`).
fn civil_date(offset_hours: i64) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + offset_hours * 3600;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

// ── 새 task·재개·정체성 (`test_pm_bootstrap_lease.py`·`test_task_cycle_e2e.py`·`test_worktree_pool_slot_pm_state.py`) ──

/// 새 task 는 행과 폴더를 먼저 만들고 1차를 알린다. 시작 카드와 옛 상태 파일의 줄이 없다.
#[test]
fn first_bootstrap_run_binds_and_announces_session_one() {
    let boot = Boot::new("boot-first");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 1차 부트스트랩"), "{}", run.out);
    assert!(run.out.contains("- 당신은 **task `t1`** PM · prefix=(없음) · 상태=신규 task."), "{}", run.out);
    for gone in ["pm_state", "명령 카드", "권장 첫 turn", "다른 활성 PM"] {
        assert!(!run.out.contains(gone), "{gone}\n{}", run.out);
    }
    assert_eq!(std::fs::read_dir(boot.local("tasks/t1")).unwrap().count(), 0);
    assert!(boot.s.leases().contains("\"sess-A\""));
    assert!(!boot.claim_file("t1").exists(), "세션 기록은 가져가면 지운다");
}

/// `test_bootstrap_task_prefix_surface_default_none`·`test_bootstrap_task_prefix_surface_shows_value`.
#[test]
fn bootstrap_task_prefix_surface_default_none_and_value() {
    let boot = Boot::new("boot-prefix");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- **prefix 상태 = (없음)** (기본=없음) — 사용자와 확인. 변경은 `task prefix`."), "{}", run.out);
    boot.s.ok(&["config", "task", "prefix", "t1", "JB", "--user-ack", "JB"]);
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("prefix=`JB`") || run.out.contains("prefix=JB"), "{}", run.out);
}

/// 재개는 log 와 보관 조각에서 센 차수로 열고 직전 인계, 할 일, 지금 할 수 있는 일, 다른 일을 이어서 보인다. 남은 옛 상태 파일은 읽지도 고치지도
/// 않는다.
#[test]
fn a_resumed_task_continues_from_the_last_handoff() {
    let boot = Boot::new("boot-resume");
    boot.s.ok(&["config", "task", "new", "job1"]);
    let state = "# pm_state\n\n## 세션 식별 (현재까지 사용된 이름)\n  - **30차** job1 세션\n";
    std::fs::write(boot.local("tasks/job1/pm_state.md"), state).unwrap();
    std::fs::create_dir_all(boot.log().parent().unwrap().join("archive")).unwrap();
    std::fs::write(boot.log().with_file_name("archive").join("0001-2026-07.md"), "## [2026-07-01] handoff | PM 8차 (task:job1) → 다음 PM 세션\n\n옛 글\n").unwrap();
    std::fs::write(boot.log(), "# log\n\n## [2026-07-18] handoff | PM 3차 (task:job1) → 다음 PM 세션\n\n- <!-- PM: 채울 것 -->\n").unwrap();
    boot.s.ok(&["config", "task", "todo", "add", "job1", "남은 일 하나"]);
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 9차 부트스트랩") && run.out.contains("상태=재개(resume)"), "{}", run.out);
    let at = |part: &str| run.out.find(part).unwrap_or_else(|| panic!("{part}\n{}", run.out));
    let order = ["- <!-- PM: 채울 것 -->", "#1 남은 일 하나", "지금 할 수 있는 일\n", "다른 일\n"].map(at);
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}\n{}", run.out);
    assert_eq!(std::fs::read_to_string(boot.local("tasks/job1/pm_state.md")).unwrap(), state);
}

/// 마지막 인계 뒤에 적힌 이 task 의 기록과 꼬리표 없는 기록의 수와 마지막 것을 보인다. 뒤의 기록이 없으면 그 줄이 없고, 인계가 없으면 없다고 한다.
#[test]
fn records_after_the_last_handoff_are_counted() {
    let boot = Boot::new("boot-later");
    boot.s.ok(&["config", "task", "new", "job1"]);
    std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
    let handoff = "# log\n\n## [2026-07-18] handoff | PM 3차 (task:job1) → 다음 PM 세션\n\n인계 글\n";
    let later = "\n## [2026-07-20] checkpoint | (task:job1) — 하나\n\n글\n\n## [2026-07-21] lint | 꼬리표 없음\n\n글\n\n## [2026-07-22] checkpoint | (task:other) — 남의 것\n\n글\n";
    std::fs::write(boot.log(), format!("{handoff}{later}")).unwrap();
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.contains("### 마지막 인계\n- date: 2026-07-18\n- type: handoff\n- title: PM 3차 (task:job1) → 다음 PM 세션\n- 그 뒤의 기록 2건. 마지막: [2026-07-21] lint | 꼬리표 없음\n"), "{}", run.out);
    std::fs::write(boot.log(), handoff).unwrap();
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.contains("인계 글") && !run.out.contains("그 뒤의 기록"), "{}", run.out);
    std::fs::write(boot.log(), format!("# log\n{later}")).unwrap();
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.contains("### 마지막 인계\n- log/current.md 에 이 task 의 인계가 없다\n- 기록 2건. 마지막: [2026-07-21] lint | 꼬리표 없음\n"), "{}", run.out);
}

/// `test_task_tag_log_entry_attributed_and_session_inferred` — 자기 태그 handoff 항목의 본문과 차수(3 → 4).
#[test]
fn task_tag_log_entry_attributed_and_session_inferred() {
    let boot = Boot::new("boot-logtag");
    boot.s.ok(&["config", "task", "new", "job1"]);
    std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
    std::fs::write(boot.log(), "# log\n\n## [2026-07-18] handoff | PM 3차 (task:job1) → 다음 PM 세션\n- 남은작업: TASK태그-본문-표시\n").unwrap();
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 4차 부트스트랩"), "{}", run.out);
    assert!(run.out.contains("TASK태그-본문-표시"), "{}", run.out);
}

/// `test_task_ignores_untagged_and_slot_tagged_log` — 무태그·슬롯 태그 handoff 는 자기 것이 아니다.
#[test]
fn task_ignores_untagged_and_slot_tagged_log() {
    let boot = Boot::new("boot-untagged");
    std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
    std::fs::write(
        boot.log(),
        "# log\n\n## [2026-07-12] handoff | PM 7차 → 다음 PM 세션\n- 남은작업: 무태그-타슬롯-표시\n\n## [2026-07-13] handoff | PM 5차 (project_manager_1) → 다음 PM 세션\n- 남은작업: 슬롯태그-표시\n",
    )
    .unwrap();
    let run = boot.ok("job1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 1차 부트스트랩"), "{}", run.out);
    assert!(!run.out.contains("무태그-타슬롯-표시") && !run.out.contains("슬롯태그-표시"), "{}", run.out);
}

/// `test_bootstrap_task_json_includes_task`·`test_bootstrap_json_has_verify_and_no_pytest_key`·`test_pm_bootstrap_json_payload_is_utf8`
/// — JSON 은 task·verify 칸이 있고 pytest·python 칸이 없으며 한글을 UTF-8 그대로 쓴다.
#[test]
fn bootstrap_task_json_includes_task_and_verify() {
    let boot = Boot::new("boot-json");
    let run = boot.ok("작업1", SESSION, &["--json"]);
    assert!(run.out.contains("\"name\": \"작업1\""), "{}", run.out);
    let value = pm_pycompat::pyjson::loads(&run.out).unwrap();
    assert_eq!(text(key(key(&value, "task"), "action")), "created");
    key(&value, "verify");
    assert!(!run.out.contains("pytest") && !run.out.contains("\"python\""), "{}", run.out);
    let received = key(key(&value, "git"), "received");
    assert_eq!(len(received), 2, "PM 홈과 board");
}

/// `test_task_new_identity_then_bootstrap_resumes` — `task new` 뒤 첫 부트스트랩은 재개다.
#[test]
fn task_new_identity_then_bootstrap_resumes() {
    let boot = Boot::new("boot-new-resume");
    boot.s.ok(&["config", "task", "new", "t1"]);
    let value = boot.json("t1", SESSION);
    assert_eq!(text(key(key(&value, "task"), "action")), "resumed");
}

/// `test_bootstrap_of_another_task_moves_the_same_session` — 같은 세션이 다른 task 로 가면 앞 task 의 열림 기록을 닫고 알린다.
#[test]
fn bootstrap_of_another_task_moves_the_same_session() {
    let boot = Boot::new("boot-move");
    boot.ok("t1", SESSION, &[]);
    let run = boot.ok("t2", SESSION, &[]);
    assert!(run.err.contains("[task 전환] 이 세션이 열어 둔 task t1 의 열림 기록을 닫았다."), "{}", run.err);
    assert_eq!(boot.open_tasks(), [("t2".to_string(), SESSION.to_string())]);
}

/// `test_task_resume_not_forced_to_task_first_branch` — 재개는 슬롯 브랜치를 바꾸지 않는다.
#[test]
fn task_resume_not_forced_to_task_first_branch() {
    let boot = Boot::new("boot-branch");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.hold("t1", "feat-own");
    boot.ok("t1", SESSION, &[]);
    assert_eq!(boot.git(&boot.s.slot(&slot), &["symbolic-ref", "--short", "HEAD"]), "feat-own\n");
}

// ── 다른 창·강제 인계 ──

/// `test_bootstrap_task_open_record_asks_before_dump` — 다른 세션의 열린 행은 쓰기·출력 전에 거절(세 갈래 안내).
#[test]
fn bootstrap_task_open_record_asks_before_dump() {
    let boot = Boot::new("boot-elsewhere");
    boot.ok("t1", SESSION, &[]);
    let run = boot.run("t1", OTHER_SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.out.is_empty(), "{}", run.out);
    assert!(run.err.starts_with("[중단] task 't1' 에 **열린 세션 기록**이 있습니다"), "{}", run.err);
    assert!(run.err.contains("pm config task close t1") && run.err.contains("`--force`"), "{}", run.err);
}

/// `test_bootstrap_task_force_closes_the_record_and_hands_over` — `--force` 는 열린 행을 이 세션으로 넘기고 인계 글을 쓴다.
#[test]
fn bootstrap_task_force_closes_the_record_and_hands_over() {
    let boot = Boot::new("boot-force");
    boot.ok("t1", SESSION, &[]);
    let run = boot.ok("t1", OTHER_SESSION, &["--force"]);
    assert!(run.err.starts_with("[강제 인계] task 't1' 의 열린 기록"), "{}", run.err);
    assert_eq!(boot.open_tasks(), [("t1".to_string(), OTHER_SESSION.to_string())]);
}

/// 다른 창 재료가 든 홈 — 보유 슬롯 `work/code_1`(브랜치 task/x-7), claim 티켓 T-0777, log 마지막 항목. 앞 세션 A 가 연 채다.
fn handover_home(tag: &str) -> Boot {
    let boot = Boot::new(tag);
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "job1"]);
    boot.hold("job1", "task/x-7");
    boot.ticket("T-0777", "claimed", "진행 중이던 일", "job1");
    boot.ticket("T-0778", "claimed", "남의 일", "other");
    std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
    std::fs::write(boot.log(), "# log\n\n## [2026-07-18] handoff | PM 12차 (task:job1) → 다음 PM 세션\n- 본문\n").unwrap();
    boot.ok("job1", SESSION, &[]);
    boot
}

/// `test_handover_shows_the_six_materials_with_real_values`·`test_handover_claimed_lens_is_the_session_that_held_the_place` — 다른 창
/// 글의 재료는 조회 값이다. claim 티켓은 이 task 렌즈다(남의 T-0778 없음).
#[test]
fn handover_shows_the_materials_with_real_values() {
    let boot = handover_home("boot-handover");
    let run = boot.run("job1", OTHER_SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("  - claim 중인 티켓: T-0777\n"), "{}", run.err);
    assert!(run.err.contains("  - 마지막 기록: [2026-07-18] handoff | PM 12차 (task:job1) → 다음 PM 세션"), "{}", run.err);
    assert!(run.err.contains("  - 보유 작업 폴더: work/code_1 (갈래: task/x-7)"), "{}", run.err);
}

/// `test_handover_only_reads` — 다른 창 거절은 log 와 대여 기록을 바꾸지 않는다(세션 기록만 가져간다).
#[test]
fn handover_only_reads() {
    let boot = handover_home("boot-handover-read");
    boot.claim("job1", OTHER_SESSION);
    let mut before = boot.snapshot();
    assert_eq!(boot.boot("job1", &[]).code, 1);
    before.remove(".project_manager/.local/session-claims/job1@pm.json").unwrap();
    assert_eq!(boot.snapshot(), before);
}

/// N09 — 홈 경로에 `T-1140` 이 들어 있어도 claim 티켓은 `[claimed]` 행의 ID 만이다.
#[test]
fn claimed_tickets_come_from_rows_not_paths() {
    let boot = handover_home("T-1140-claimed");
    assert!(boot.home().display().to_string().contains("T-1140"));
    let run = boot.run("job1", OTHER_SESSION, &[]);
    assert!(run.err.contains("  - claim 중인 티켓: T-0777\n"), "{}", run.err);
}

/// `test_bind_task_rejects_archived_name_with_reopen_prescription`(바꿔 옮김) — 보관된 이름은 `pm config task reopen` 안내와 1.
#[test]
fn bind_task_rejects_archived_name_with_reopen_prescription() {
    let boot = Boot::new("boot-archived");
    boot.s.ok(&["config", "task", "new", "job"]);
    boot.s.ok(&["config", "task", "end", "job"]);
    let run = boot.run("job", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] task 'job' 은(는) 종료 archive로 보관되어 있어 새 task로 만들지 않습니다 (job-"), "{}", run.err);
    assert!(run.err.contains("`pm config task reopen job`") && run.err.contains("`pm bootstrap --task job`"), "{}", run.err);
}

// ── 0단계: 사본 홈·git 아닌 홈·보유 슬롯 결함 (`test_pm_bootstrap_phase0.py`·`test_pm_bootstrap_task_slot_set.py`·`_failsoft.py`) ──

/// `test_anchor_worktree_copy_rejects_before_dump` — 슬롯(다른 PM 홈의 작업 폴더)을 홈으로 부르면 `[중단·0단계]`, 세션 기록을 건드리지
/// 않는다.
#[test]
fn anchor_worktree_copy_rejects_before_dump() {
    let boot = Boot::new("boot-copy");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.s.slot(&boot.hold("t1", "feat"));
    std::fs::create_dir_all(slot.join(".project_manager/.local")).unwrap();
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &boot.s.tmp);
    let output = cmd.arg("--home").arg(&slot).args(["bootstrap", "--task", "t1"]).current_dir(&slot).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.starts_with("[중단·0단계] 부트스트랩을 worktree(코드 전용) 트리에서 실행했습니다"), "{err}");
    assert!(err.contains(&format!("cd {}", boot.home().display())), "{err}");
    assert!(output.stdout.is_empty());
}

/// `test_non_git_repo_aborts_clearly`(바꿔 옮김) — 홈 뿌리가 git 저장소가 아니면 쓰기 전에 멈추고 세션 기록이 남는다.
#[test]
fn non_git_repo_aborts_clearly() {
    let boot = Boot::new("boot-nogit");
    std::fs::remove_dir_all(boot.home().join(".git")).unwrap();
    boot.claim("t1", SESSION);
    let run = boot.boot("t1", &[]);
    assert_eq!(run.code, 1);
    assert!(run.out.is_empty() && !run.err.contains("panicked"), "{}", run.err);
    assert!(boot.claim_file("t1").exists() && boot.s.leases().is_empty());
}

/// `test_non_git_repo_status_failure_aborts`(바꿔 옮김)·N13 — 모으기 도중 `git status` 가 실패하면 엔진 오류 1 이고 표준 출력이 비어 있다.
#[cfg(unix)]
#[test]
fn nothing_printed_when_collection_fails() {
    let boot = Boot::new("boot-collectfail");
    let (bin, _) = logging_git(&boot, Some("status"));
    boot.claim("t1", SESSION);
    let run = boot.boot_env("t1", &[], &[("PATH", &path_with(&bin))]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.out.is_empty(), "{}", run.out);
    assert!(run.err.starts_with("[엔진 오류] "), "{}", run.err);
}

/// N02 — `.git` 없는 보유 슬롯은 git 을 한 번도 부르지 않고 엔진 오류 1, 쓰기 없음(세션 기록도 남는다).
#[cfg(unix)]
#[test]
fn dotgit_less_slot_is_engine_error_without_git() {
    let boot = Boot::new("boot-dotgit");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.s.slot(&boot.hold("t1", "feat"));
    std::fs::remove_file(slot.join(".git")).unwrap();
    boot.claim("t1", SESSION);
    let before = boot.snapshot();
    let (bin, log) = logging_git(&boot, None);
    let run = boot.boot_env("t1", &[], &[("PATH", &path_with(&bin))]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{}", run.err);
    assert!(!log.exists(), "git 을 불렀다: {}", std::fs::read_to_string(&log).unwrap_or_default());
    assert_eq!(boot.snapshot(), before);
}

/// `test_stale_slot_blocks_entry_with_prune_stale` — 폴더가 없는 보유 슬롯은 stale 과 `pm config worktree prune-stale`.
#[test]
fn stale_slot_blocks_entry_with_prune_stale() {
    let boot = Boot::new("boot-stale");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.hold("t1", "feat");
    std::fs::remove_dir_all(boot.s.slot(&slot)).unwrap();
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("  - work/code_1: stale (슬롯 대여 기록에 lease 존재·worktree 폴더 부재)"), "{}", run.err);
    assert!(run.err.contains("      해소: pm config worktree prune-stale"), "{}", run.err);
}

/// `test_diverged_slot_blocks_with_reason_and_record_cmd` — 기록 갈래와 실제 갈래가 다르면 사유와 `pm worktree record <슬롯>`.
#[test]
fn diverged_slot_blocks_with_reason_and_record_cmd() {
    let boot = Boot::new("boot-diverged");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.hold("t1", "feat");
    boot.git(&boot.s.slot(&slot), &["checkout", "-q", "-b", "other"]);
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("기록↔live diverged (외부 개입 가능성)") && run.err.contains("해소: pm worktree record work/code_1"), "{}", run.err);
    assert!(run.err.contains("기록 branch `feat` ≠ live branch `other`"), "{}", run.err);
}

/// `test_protected_branch_slot_blocks_with_switch_cmd` — 보호 브랜치 직접 체크아웃은 main-참조와 엔진 한 줄 명령.
#[test]
fn protected_branch_slot_blocks_with_switch_cmd() {
    let boot = Boot::new("boot-protected");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.hold("t1", "feat");
    boot.git(&boot.s.slot(&slot), &["checkout", "-q", "main"]);
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("main-참조 (보호브랜치 직접 checkout / origin-추적)"), "{}", run.err);
    assert!(run.err.contains("해소: pm config task branch t1 work/code_1 t1 --from main"), "{}", run.err);
}

/// `test_protected_upstream_tracking_blocks_entry`·`test_feature_branch_upstream_passes` — 보호 브랜치 원격 추적은 막고 자기 feature
/// 브랜치 추적은 지난다.
#[test]
fn protected_upstream_tracking_blocks_and_feature_upstream_passes() {
    let boot = Boot::new("boot-upstream");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.s.slot(&boot.hold("t1", "feat"));
    boot.git(&slot, &["push", "-q", "-u", "origin", "feat"]);
    assert_eq!(boot.ok("t1", SESSION, &[]).code, 0);
    boot.git(&slot, &["branch", "-q", "--set-upstream-to=origin/main"]);
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("보호 브랜치 원격(`origin/main`)을 origin-추적하는 상태입니다"), "{}", run.err);
}

/// `test_all_faults_reported_at_once` — 결함 슬롯 전부를 한 번에 적는다.
#[test]
fn all_faults_reported_at_once() {
    let boot = Boot::new("boot-allfaults");
    boot.code(2);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let first = boot.hold("t1", "feat1");
    let second = boot.hold("t1", "feat2");
    std::fs::remove_dir_all(boot.s.slot(&first)).unwrap();
    boot.git(&boot.s.slot(&second), &["checkout", "-q", "main"]);
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("보유 슬롯 2개가 0단계 검증에 실패했습니다"), "{}", run.err);
    assert!(run.err.contains("  - work/code_1: stale") && run.err.contains("  - work/code_2: main-참조"), "{}", run.err);
}

/// `test_all_ok_enters_and_marks_record_live_ok`·`test_unrecorded_slot_passes_and_marks`·`test_single_slot_enumerated_as_matrix`.
#[test]
fn slot_rows_mark_record_live_state() {
    let boot = Boot::new("boot-rows");
    boot.code(2);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let first = boot.hold("t1", "feat1");
    let second = boot.hold("t1", "feat2");
    assert!(first == "work/code_1" && boot.s.leases().contains("\"branch\": \"feat1\""), "task branch 가 기록을 남긴다");
    boot.drop_record(&second);
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- 작업공간 (task 't1' 보유 2 — 전수 검증):"), "{}", run.out);
    assert!(run.out.contains("    - work/code_1 · repo=code · branch=feat1 · head="), "{}", run.out);
    assert!(run.out.contains(" · 기록↔live ✓ · clean"), "{}", run.out);
    assert!(run.out.contains("    - work/code_2 · repo=code · branch=feat2") && run.out.contains(" · 기록↔live 미기록 · clean"), "{}", run.out);
}

/// `test_task_slot_resolution_exception_blocks_bootstrap_dump`(바꿔 옮김)·`test_corrupt_real_record_blocks_bootstrap_without_rewrite` —
/// 깨진 대여 기록은 `[중단·진입검증]` 과 1, 기록 바이트를 다시 쓰지 않는다.
#[test]
fn corrupt_real_record_blocks_bootstrap_without_rewrite() {
    let boot = Boot::new("boot-corrupt");
    let payload = "{\"leases\":\"broken\",\"tasks\":[]}\n";
    std::fs::write(boot.home().join(slot_home::LEASES), payload).unwrap();
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단·진입검증] task 't1' 보유 슬롯 대여 기록 조회 실패 — "), "{}", run.err);
    assert!(run.out.is_empty());
    assert_eq!(boot.s.leases(), payload);
}

/// `test_zero_slots_shows_none_and_enters`·`test_task_zero_slots_cwd_stops_at_pm_home`·`test_task_zero_slots_verify_section_has_no_slot_lines`
/// — 보유 슬롯 0 은 들어가고 git 은 PM 홈에서 모은다. 검증 절에 슬롯 줄이 없다.
#[test]
fn zero_slots_shows_none_and_enters() {
    let boot = Boot::new("boot-zero");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- branch: main") && run.out.contains("home init"), "{}", run.out);
    assert!(!run.out.contains("task Git 대표 cwd"), "{}", run.out);
    assert!(run.out.contains("- 정하지 않은 저장소 없음 · 보유 슬롯 없음"), "{}", run.out);
    assert!(run.out.contains("- task 작업공간: 0개 — Git은 PM 홈 기준") && run.out.contains("- 작업 슬롯: (없음) — "), "{}", run.out);
}

/// `test_task_single_slot_becomes_git_cwd_before_collection`·`test_multiple_slots_all_enumerated`·
/// `test_task_multiple_slots_use_deterministic_git_and_all_freshness` — git 은 이름 순 첫 슬롯에서, 최신 맞추기는 전수.
#[test]
fn task_multiple_slots_use_deterministic_git_and_all_freshness() {
    let boot = Boot::new("boot-multi");
    boot.code(2);
    boot.s.ok(&["config", "task", "new", "t1"]);
    boot.hold("t1", "feat1");
    boot.hold("t1", "feat2");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- branch: feat1"), "{}", run.out);
    assert!(run.out.contains("- task Git 대표 cwd: `work/code_1` (보유 2개 중 정렬 첫 슬롯 · freshness·검증은 전수)"), "{}", run.out);
    assert!(run.out.contains("- freshness (작업 폴더 work/code_1):") && run.out.contains("- freshness (작업 폴더 work/code_2):"), "{}", run.out);
}

/// `test_task_multiple_slots_verify_section_lists_all_owned_workspaces`·`test_task_multiple_slots_json_surfaces_representative_and_full_verify_slots`
/// ·`test_bootstrap_shows_unset_repos_commands_and_the_same_slot_text`.
#[test]
fn task_multiple_slots_verify_section_lists_all_owned_workspaces() {
    let boot = Boot::new("boot-verify");
    boot.code(2);
    boot.s.ok(&["config", "task", "new", "t1"]);
    boot.hold("t1", "feat1");
    boot.hold("t1", "feat2");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- 저장소 code: 정하지 않음. 정하는 명령: `pm config verify code none` 또는 `pm config verify code \"command: <명령>\"`"), "{}", run.out);
    assert!(run.out.contains("\n- work/code_1: 알 수 없음. 저장소 code 의 검증 방법을 정하지 않았다. "), "{}", run.out);
    let value = boot.json("t1", SESSION);
    assert_eq!(len(key(key(&value, "verify"), "slots")), 2);
    assert_eq!(text(key(key(&value, "git"), "task_cwd_slot")), "work/code_1");
}

/// `test_task_verify_red_record_does_not_block_bootstrap` — 빨강 기록은 들어가는 것을 막지 않고 검증 절에 적힌다. `repo add` 가 bare 에
/// 보호 훅 폴더를 이었으므로(R7-06) 슬롯 기록 자리는 그 꼴의 뿌리(이 홈)이고, 뿌리에 홈 표지 `install.json` 이 있어야 기록 자리가
/// 무효가 아니다(설계 11.2절, 설치된 홈에는 늘 있다).
#[test]
fn task_verify_red_record_does_not_block_bootstrap() {
    let boot = Boot::new("boot-red");
    std::fs::write(boot.home().join(".project_manager/install.json"), "{}").unwrap();
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    boot.hold("t1", "feat1");
    // `exit 1` 은 Unix `/bin/sh -c` 와 Windows `cmd /c` 둘 다 종료 코드 1 로 끝난다(Windows 에는 `false` 명령이 없다).
    boot.s.ok(&["config", "verify", "code", "command: exit 1"]);
    let regression = boot.s.pm(&["board", "regression", "run", "--task", "t1"]);
    assert_ne!(regression.code, 0, "{}{}", regression.out, regression.err);
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- work/code_1: 실패: `exit 1` 종료 1 (커밋 "), "{}", run.out);
}

/// 읽을 수 없는 묶음 기록이 있으면 실패가 적혔는지 모른다. 검증 명령이 있는 작업 폴더면 멈추고, 검증하지 않기로 했거나 정하지 않았으면 알 수 없다고 적고 이어 간다.
#[test]
fn a_broken_cluster_record_stops_a_tested_slot() {
    let boot = Boot::new("boot-bad-cluster");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    boot.hold("t1", "feat1");
    let set = |value: &str| drop(boot.s.ok(&["config", "verify", "code", value]));
    set("none");
    let record = boot.s.areas().with_file_name("tickets").join("clusters/C-bad.md");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, "머리말이 없다\n").unwrap();
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("\n- work/code_1: 알 수 없음. 묶음 기록 파일을 읽지 못했다: "), "{}", run.out);
    set("command: git --version");
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    assert!(run.err.contains("멈춤: 묶음 기록 파일을 읽지 못했다: ") && run.err.contains("C-bad.md"), "{}", run.err);
    assert!(run.out.is_empty(), "{}", run.out);
}

/// `test_bootstrap_stored_repo_notation_error_stops` — 저장된 검증 값 표기가 틀리면 `[중단]` 과 1(계획 단계, 세션 기록만 없어짐).
#[test]
fn bootstrap_stored_repo_notation_error_stops() {
    let boot = Boot::new("boot-notation");
    boot.code(0);
    let areas = std::fs::read_to_string(boot.s.areas()).unwrap();
    let broken = areas.replacen(" |  | t@t | main", " | bogus-value | t@t | main", 1);
    assert_ne!(areas, broken, "{areas}");
    std::fs::write(boot.s.areas(), broken).unwrap();
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.starts_with("[중단] ") && run.err.contains("code"), "{}", run.err);
    assert!(boot.s.leases().is_empty());
}

/// `test_bootstrap_skips_areas_rows_without_repo_name`·`test_bootstrap_instance_areas_file_follows_board_root` — 저장소 이름 빈 행은
/// 빼고, 등록부는 board 뿌리를 따른다(홈 A 의 `.project_manager/areas.md`).
#[test]
fn bootstrap_instance_areas_file_follows_board_root() {
    let boot = Boot::with_layout("boot-areas-a", Layout::A);
    boot.s.registered("code");
    let mut areas = std::fs::read_to_string(boot.s.areas()).unwrap();
    areas.push_str("|  | X |  |  |  | main |  |  |\n");
    std::fs::write(boot.s.areas(), areas).unwrap();
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- 저장소 code: 정하지 않음."), "{}", run.out);
    assert_eq!(run.out.matches("- 저장소 ").count(), 1, "{}", run.out);
}

// ── board 조회 (`test_pm_bootstrap_parsers.py`·`test_pm_bootstrap_failsoft.py`·`test_status_dirs_single_truth.py`) ──

/// `test_task_board_lens_excludes_other_task_claim`·`test_collect_board_done_count_positive_via_separate_query`·
/// `test_pm_bootstrap_dump_counts_and_renders_every_status_dir` — 수는 이 task 렌즈이고 done 은 따로 조회한다. 여섯 상태가 모두 나온다.
#[test]
fn board_counts_use_the_task_lens_and_a_separate_done_query() {
    let boot = Boot::new("boot-counts");
    boot.ok("t1", SESSION, &[]);
    boot.ticket("T-0471", "claimed", "자기 일", "t1");
    boot.ticket("T-9999", "claimed", "남의 일", "other");
    boot.ticket("T-0100", "done", "끝난 일", "t1");
    boot.ticket("T-0101", "done", "끝난 일 둘", "t1");
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- done: 2 (task t1) / draft: 0 (task t1) / open: 0 (task t1) / claimed: 1 (task t1) / blocked: 0 (task t1) / discarded: 0 (task t1)"), "{}", run.out);
    assert!(!run.out.contains("T-9999"), "{}", run.out);
}

/// `test_parse_lint_result_matches_actual_board_lint_output`(펼침 2)·`test_collect_board_advisory_only_lint_blocking_false` — 같은 프로세스
/// lint 의 결과 줄을 읽고, 권고만 있으면 막지 않는다.
#[test]
fn lint_result_reads_the_in_process_lint() {
    let boot = Boot::new("boot-lint");
    let run = boot.ok("t1", SESSION, &[]);
    let lint = boot.s.pm(&["board", "lint"]);
    let line = run.out.lines().find(|line| line.starts_with("- lint: ")).unwrap();
    if lint.out.contains("no lint issues") {
        assert_eq!(line, "- lint: ✓ clean");
    } else {
        assert!(line.ends_with(" warnings"), "{line}\n{}", lint.out);
    }
}

/// `test_collect_board_blocking_lint_does_not_abort` — 막는 lint 는 출력을 다 낸 뒤 경고와 1 이다.
#[test]
fn collect_board_blocking_lint_does_not_abort() {
    let boot = Boot::new("boot-lintblock");
    boot.ok("t1", SESSION, &[]);
    let dir = boot.s.board().join("tickets/open");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("T-0001-x.md"), "---\nid: T-0001\ntitle: a\nstatus: open\ndepends_on: [T-0404]\n---\n본문\n").unwrap();
    let blocking = boot.s.pm(&["board", "lint", "--blocking"]);
    assert_eq!(blocking.code, 1, "선행 조건: 막는 lint 가 있어야 한다\n{}{}", blocking.out, blocking.err);
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(run.out.starts_with("## PM "), "{}", run.out);
    assert!(run.err.contains("pm board lint --blocking"), "{}", run.err);
}

/// `test_empty_repo_degrades_without_exit`·`test_empty_repo_render_shows_fresh_clone`·`test_empty_repo_json_carries_no_commits_flag` —
/// 커밋 없는 홈은 fresh clone 줄과 `no_commits` 로 들어간다.
#[test]
fn empty_repo_degrades_to_fresh_clone() {
    let boot = Boot::new("boot-empty");
    std::fs::remove_dir_all(boot.home().join(".git")).unwrap();
    boot.git(boot.home(), &["init", "-q"]);
    boot.git(boot.home(), &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.contains("- commit: (초기 커밋 없음 — fresh clone)"), "{}", run.out);
    let value = boot.json("t1", SESSION);
    assert_eq!(key(key(&value, "git"), "no_commits"), &pm_pycompat::pyjson::JValue::Bool(true));
}

// ── 받기 (임시 bare 원격만) ──

/// 고치던 파일이 있어도 PM 홈과 board 를 받고, 받은 log 로 차수를 센다. 원격에 닿지 못하면 까닭을 보이고 이 PC 의 기록으로 연다.
#[test]
fn home_and_board_are_received_before_they_are_read() {
    let boot = Boot::new("boot-receive");
    let remote = boot.s.tmp.0.join("home-remote.git");
    common::bare_remote(&boot.s.tmp, &remote);
    boot.git(boot.home(), &["remote", "add", "origin", remote.to_str().unwrap()]);
    boot.git(boot.home(), &["push", "-q", "-u", "origin", "main"]);
    let elsewhere = |from: &Path, name: &str, file: &str, text: &str| {
        let other = boot.s.tmp.0.join(name);
        boot.git(&boot.s.tmp.0, &["clone", "-q", "-b", "main", from.to_str().unwrap(), other.to_str().unwrap()]);
        std::fs::create_dir_all(join_rel(&other, file).parent().unwrap()).unwrap();
        std::fs::write(join_rel(&other, file), text).unwrap();
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", "다른 PC"], &["push", "-q", "origin", "HEAD:main"]] {
            boot.git(&other, args);
        }
    };
    elsewhere(&remote, "other-home", ".project_manager/wiki/log/current.md", "# log\n\n## [2026-07-18] handoff | PM 6차 (task:t1) → 다음 PM 세션\n\n다른 PC 의 글\n");
    elsewhere(&boot.s.tmp.0.join("board-remote.git"), "other-board", "tickets/open/.gitkeep", "x\n");
    let edited = boot.home().join(".project_manager/wiki/roadmap.md");
    std::fs::write(&edited, "고치던 글\n").unwrap();
    std::fs::write(boot.s.board().join("tickets/draft-note.md"), "고치던 글\n").unwrap();
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 7차 부트스트랩") && run.out.contains("다른 PC 의 글"), "{}", run.out);
    assert!(boot.s.board().join("tickets/open/.gitkeep").exists());
    assert_eq!(std::fs::read_to_string(&edited).unwrap(), "고치던 글\n");

    std::fs::rename(&remote, boot.s.tmp.0.join("away.git")).unwrap();
    let run = boot.ok("t1", SESSION, &[]);
    assert!(run.out.starts_with("## PM 7차 부트스트랩") && run.out.contains("받기 (PM 홈): 하지 못함. ") && run.out.contains("원격에 닿지 못했다"), "{}", run.out);
}

// ── 시각 ──

/// N10 — 머리 시각은 TZ 와 상관없이 KST 이다.
#[test]
fn the_header_time_is_kst() {
    for tz in ["XXX-14", "XXX+11"] {
        let boot = Boot::new("boot-tz");
        let (before, after) = (civil_date(9), civil_date(9));
        boot.claim("t1", SESSION);
        let run = boot.boot_env("t1", &[], &[("TZ", tz)]);
        assert_eq!(run.code, 0, "{}", run.err);
        let header = run.out.lines().next().unwrap();
        assert!(header.ends_with(" KST)") && (header.contains(&before) || header.contains(&civil_date(9)) || header.contains(&after)), "{header}");
    }
}

// ── 거절의 쓰기 ──

/// N01 — 거절 사례마다 대여 기록·할 일·작업 폴더·git 바이트가 그대로이고 세션 기록만 없어진다. 기록이 없는 사례는 아무것도
/// 바뀌지 않는다.
#[test]
fn rejected_runs_write_nothing_but_the_claim() {
    let boot = Boot::new("boot-reject");
    boot.code(1);
    boot.s.ok(&["config", "task", "new", "t1"]);
    let slot = boot.hold("t1", "feat");
    boot.s.ok(&["config", "task", "todo", "add", "t1", "할 일"]);
    // 기록 없음.
    let before = boot.snapshot();
    assert_eq!(boot.boot("t1", &[]).code, 1);
    assert_eq!(boot.snapshot(), before);
    let check = |label: &str, task: &str, session: &str| {
        boot.claim(task, session);
        let mut before = boot.snapshot();
        let run = boot.boot(task, &[]);
        assert_eq!(run.code, 1, "{label}: {}", run.out);
        assert!(run.out.is_empty(), "{label}: {}", run.out);
        before.remove(&format!(".project_manager/.local/session-claims/{task}@pm.json")).unwrap();
        assert_eq!(boot.snapshot(), before, "{label}");
    };
    // 다른 창.
    boot.ok("t1", SESSION, &[]);
    check("다른 창", "t1", OTHER_SESSION);
    boot.s.ok(&["config", "task", "close", "t1"]);
    // 슬롯 결함(보호 브랜치).
    boot.git(&boot.s.slot(&slot), &["checkout", "-q", "main"]);
    check("슬롯 결함", "t1", SESSION);
    boot.git(&boot.s.slot(&slot), &["checkout", "-q", "feat"]);
    // 보관된 이름.
    boot.s.ok(&["config", "task", "new", "gone"]);
    boot.s.ok(&["config", "task", "end", "gone"]);
    check("보관", "gone", SESSION);
}

/// N12 — 깨진 입력과 넘치는 차수는 모두 종료 1 이고 panic 이 없다.
#[test]
fn broken_inputs_never_panic() {
    type Breaker = fn(&Boot);
    let cases: [(&str, Breaker); 5] = [
        ("세션 기록", |boot| std::fs::write(boot.claim_file("t1"), b"\xff\xfe").unwrap()),
        ("대여 기록", |boot| std::fs::write(boot.home().join(slot_home::LEASES), "{broken").unwrap()),
        ("log", |boot| {
            std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
            std::fs::write(boot.log(), b"\xff\xfe").unwrap();
        }),
        ("할 일", |boot| std::fs::write(boot.local("tasks/t1/todo.json"), "[broken").unwrap()),
        ("큰 차수", |boot| {
            std::fs::create_dir_all(boot.log().parent().unwrap()).unwrap();
            std::fs::write(boot.log(), "# log\n\n## [2026-07-18] handoff | PM 99999999999999999999999차 (task:t1) → 다음 PM 세션\n").unwrap();
        }),
    ];
    for (label, breaker) in cases {
        let boot = Boot::new("boot-broken");
        boot.s.ok(&["config", "task", "new", "t1"]);
        boot.claim("t1", SESSION);
        breaker(&boot);
        let run = boot.boot("t1", &[]);
        assert_eq!(run.code, 1, "{label}: {}{}", run.out, run.err);
        assert!(!run.err.contains("panicked") && run.out.is_empty(), "{label}: {}", run.err);
    }
    let boot = Boot::new("boot-broken-areas");
    std::fs::write(boot.s.areas(), b"\xff\xfe").unwrap();
    let run = boot.run("t1", SESSION, &[]);
    assert_eq!(run.code, 1);
    assert!(!run.err.contains("panicked"), "{}", run.err);
}

/// 부적합 이름은 해석 오류 2 이고 아무것도 쓰지 않는다(`test_bootstrap_task_invalid_name_rejected_rc1` 바꿔 옮김, 종료 코드 2).
#[test]
fn invalid_task_name_is_a_usage_error() {
    let boot = Boot::new("boot-badname");
    boot.code(0);
    for name in ["../evil", "code_1"] {
        let run = boot.boot(name, &[]);
        assert_eq!(run.code, 2, "{name}: {}", run.err);
        assert!(run.err.starts_with(&format!("error: 부적합 task 명 '{name}'")), "{}", run.err);
    }
    assert!(boot.s.leases().is_empty());
}

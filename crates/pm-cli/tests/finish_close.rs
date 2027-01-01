//! 묶음 종결 `pm finish` (R4-13) 통합 시험 — 임시 PM 홈(board git 과 그 원격, PM 홈 저장소가 board 를 gitlink 로 기록, 공용 bare
//! 코드 저장소와 대여 슬롯 둘)에서 실제 실행 파일과 같은 프로세스의 `close_cluster` 를 돌린다.
//!
//! - 임시 뿌리는 시스템 임시 폴더 아래다(코드 트리 확인 `slot_worktree_at` 이 위 폴더의 `work/` 꼴을 따라 실제 홈 대여 기록을 읽지
//!   않게). git 은 작업 폴더 안 설정만 읽고(`common::hermetic`) 탐색 경계는 임시 뿌리의 부모다. `pm` 은 언제나 `--home` 을 받는다.
//! - 묶음 `C-rc`: T-0007(touches `src/a.py`)과 T-0008(touches `src/b.py`)을 커밋 하나씩으로 냈다. 묶음 브랜치 `task/rc` 는
//!   `work/code_1`, 통합 브랜치 `t1` 은 `work/code_2`(앞서 나간 커밋 하나). 검증 값은 저장소 `code` 의 `command: exit 0`.
#![allow(dead_code)]

use crate::common;
use crate::finish_support;

use common::saved::Stage;
use common::{git_run, hermetic, plain_path, Run, Tmp};
use finish_support::{Captured, Fixed, Probe, Rule};
use pm_cli::cluster_close::{close_cluster, CloseRequest};
use pm_core::exit::{Exit, PmError};
use pm_core::session_rules::{with_submit_record, SubmitRecord, UNSUBMITTED_KEY};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::Out;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// 제품 상수 `IN_PROGRESS_MARKERS` 와 같은 표지 이름(시험이 상태를 바이트로 견줄 때 본다).
const IN_PROGRESS: [&str; 6] = ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"];

pub const TASK: &str = "t1";
pub const CLUSTER: &str = "C-rc";
pub const CLUSTER_BRANCH: &str = "task/rc";
pub const INTEGRATION: &str = "t1";
pub const WORK_SLOT: &str = "work/code_1";
pub const INTEGRATION_SLOT: &str = "work/code_2";
const GITCONFIG_TEXT: &str = "[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n";
const STATUS_DIRS: [&str; 6] = ["draft", "open", "claimed", "blocked", "done", "discarded"];
const HOME_IGNORE: &str = ".project_manager/.local/\n.project_manager/wiki/board.md\n.project_manager/local.conf\nwork/\n.repos/\n";
const TITLES: [(&str, &str); 2] = [("T-0007", "종결 대상 하나"), ("T-0008", "종결 대상 둘")];
const REVIEW_DAY: &str = "2026-12-11";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시스템 임시 폴더 아래 임시 뿌리(버려질 때 `Tmp` 가 지운다).
fn temp_root(tag: &str) -> Tmp {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("pmclose-{tag}-{}-{n}", std::process::id()));
    if path.exists() {
        std::fs::remove_dir_all(&path).unwrap();
    }
    std::fs::create_dir_all(&path).unwrap();
    let root = plain_path(path.canonicalize().unwrap());
    std::fs::write(root.join("gitconfig"), GITCONFIG_TEXT).unwrap();
    Tmp(root)
}

/// `/` 로 적은 상대 경로를 마디마다 `join` 한 경로(제품이 찍는 경로와 같은 구분자가 되게, Windows 에서 `\\` 와 `/` 가 섞이지 않게).
pub fn under(base: &Path, relative: &str) -> PathBuf {
    relative.split('/').fold(base.to_path_buf(), |path, part| path.join(part))
}

/// 대여 행 하나(task t1 이 빌린 작업 폴더).
pub fn lease_row(slot: &str) -> String {
    format!("{{\"slot\": \"{slot}\", \"repo\": \"code\", \"session\": \"{TASK}\", \"state\": \"leased\", \"role\": \"work\"}}")
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// 훅 파일(Unix 는 실행 권한). 표준 오류에 글을 내고 1 로 끝난다.
fn hook(repo_git_dir: &Path, name: &str, message: &str) {
    let path = repo_git_dir.join("hooks").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    common::fake_exec::write_executable(&path, format!("#!/bin/sh\necho \"{message}\" >&2\nexit 1\n"));
}

// ── 라운드 글 (설계 18장 M2 `setup_close.py` 와 같은 꼴) ──────────────────

pub fn architect_round() -> String {
    format!("## 설계 (architect · {REVIEW_DAY})\n\n## 경계 실측\n- 측정\n\n## 불변식\n- 없음\n\n## 표면 상한\n- 없음\n\n## 테스트 전략\n- 없음\n\n검토 판정: 설계 통과\n")
}

pub fn developer_round(path: &str) -> String {
    format!("## 구현 (developer · {REVIEW_DAY})\n\n## 변경 파일\n- `{path}`: 구현\n\n## 신규 테스트\n- 없음\n\n## 회귀\n- 커맨드: `echo`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n")
}

const FINDING: &str = r#"{"id":"F-001","class":"implementation-defect","severity":"must-fix","authority":"티켓 §목표","evidence":"F-001 관측","recommendation":"F-001 권고","fix_contract":{"location":"src/a.py:1","failure":"F-001 관측","design":"F-001 수정","test":"F-001 회귀","command":"git --version","expected":"git version"},"design_change":false}"#;

pub fn review_round(with_finding: bool) -> String {
    let (findings, mustfix, verdict, count) = if with_finding { (FINDING, "- F-001", "반려", 1) } else { ("", "- 없음", "통과", 0) };
    format!(
        "## 리뷰 (code-reviewer · {REVIEW_DAY})\n\n## must-fix\n{mustfix}\n\n## 판정\n판정: {verdict} · finding {count}건\n\n```pm-review-v1\n{{\"version\":3,\"findings\":[{findings}],\"confirmations\":[]}}\n```\n"
    )
}

fn fix_round() -> String {
    format!(
        "## 구현 보충 (developer · {REVIEW_DAY})\n\n## 변경 파일\n- `src/a.py`: fix\n\n## 신규 테스트\n- 1개\n\n## 회귀\n- 커맨드: `echo`\n- 결과: 1 passed\n\n## DoD evidence\n- 완료: 됨\n\n## 민감도\n- N/A\n\n```pm-review-verify-v1\n{{\"version\":1,\"verifications\":[{{\"id\":\"F-001\",\"machine_verifiable\":true,\"command\":\"git --version\",\"expected\":\"git version\",\"before\":\"옛 값\",\"reason\":\"\"}}]}}\n```\n"
    )
}

const DISPOSITION: &str = "\n```pm-review-disposition-v1\n{\"version\":1,\"reviewer_role\":\"code-reviewer\",\"reviewer_ordinal\":3,\"dispositions\":[{\"id\":\"F-001\",\"decision\":\"accepted\",\"reason\":\"PM accepted 근거\",\"scope\":\"F-001 범위\",\"prerequisite\":\"\"}]}\n```\n";

/// 제출 기록 줄을 단 라운드.
pub fn submitted(text: &str, by: &str, commits: Vec<(String, String)>) -> String {
    let record = SubmitRecord {
        submitted: format!("{REVIEW_DAY}T12:00:00+09:00"),
        by: by.into(),
        harness: "claude".into(),
        model: None,
        commits,
        tests: Vec::new(),
        pm: TASK.into(),
        extra: Vec::new(),
    };
    with_submit_record(text, &record)
}

/// 한 번의 실행 결과.
pub struct Outcome {
    pub result: Result<Exit, PmError>,
    pub out: String,
    pub err: String,
}

impl Outcome {
    pub fn exit(&self) -> Exit {
        match &self.result {
            Ok(exit) => *exit,
            Err(error) => panic!("종결이 엔진 오류로 끝났다: {error:?}\n--- out\n{}\n--- err\n{}", self.out, self.err),
        }
    }

    /// 거절이나 엔진 오류의 글.
    fn failed(&self) -> String {
        match &self.result {
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            _ => self.rejected(),
        }
    }

    /// 거절한 글.
    pub fn rejected(&self) -> String {
        match &self.result {
            Err(PmError::Reject(text)) => text.clone(),
            other => panic!("거절이어야 한다: {other:?}\n{}\n{}", self.out, self.err),
        }
    }

    fn engine_text(&self) -> String {
        match &self.result {
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            other => panic!("엔진 오류여야 한다: {other:?}\n{}\n{}", self.out, self.err),
        }
    }
}

/// 종결할 수 있는 묶음을 가진 임시 PM 홈.
pub struct Fx {
    pub tmp: Tmp,
    pub root: PathBuf,
    pub board: PathBuf,
    pub bare: PathBuf,
    pub work: PathBuf,
    pub integration: PathBuf,
    pub env: Env,
}

impl Fx {
    /// 리뷰 지적이 없는 기본 묶음.
    pub fn new(tag: &str) -> Fx {
        Fx::build(tag, false)
    }

    /// T-0007 에 must-fix F-001(수정 계약 `git --version`/`git version`. 확인 명령은 셸 없이 띄우므로 Windows 에 없는 `echo` 를 쓰지 않는다)과 수정 라운드·처분이 있는 묶음(처분 단계가 확인을 기입한다).
    fn with_finding(tag: &str) -> Fx {
        Fx::build(tag, true)
    }

    fn build(tag: &str, finding: bool) -> Fx {
        static STAGES: [Stage<()>; 2] = [const { Stage::new() }; 2];
        let tmp = temp_root(tag);
        STAGES[usize::from(finding)].copy(&tmp, || {
            let fx = Fx::built(tag, finding);
            let root = fx.tmp.0.clone();
            (fx, root, ())
        });
        Fx::at(tmp)
    }

    fn at(tmp: Tmp) -> Fx {
        let root = tmp.0.join("proj");
        Fx {
            env: common::engine_env(&tmp),
            board: root.join(".project_manager").join("board"),
            bare: root.join(".repos").join("code.git"),
            work: under(&root, WORK_SLOT),
            integration: under(&root, INTEGRATION_SLOT),
            root,
            tmp,
        }
    }

    fn built(tag: &str, finding: bool) -> Fx {
        let fx = Fx::at(temp_root(tag));
        let (root, board) = (fx.root.clone(), fx.board.clone());
        let pm = root.join(".project_manager");
        std::fs::create_dir_all(pm.join(".local")).unwrap();
        write(&pm.join("local.conf"), "identity.user=t\n");
        common::write_engine_pin(&root);
        // board 저장소와 그 원격.
        for status in STATUS_DIRS {
            write(&board.join("tickets").join(status).join(".gitkeep"), "");
        }
        write(
            &board.join("areas.md"),
            // 주소는 board 에 커밋되어 사본에서 고칠 수 없으므로 임시 폴더의 경로를 적지 않는다. 종결은 이 칸으로 PM 홈 자신의 행인지만 가린다.
            "# Area Registry\n\n| repo | git | base | verify |\n|---|---|---|---|\n| code | https://lab.invalid/code.git | t1 | command: exit 0 |\n",
        );
        fx.git(&board, &["init", "-q"]);
        fx.git(&board, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.commit_all(&board, "board init");
        let remote = fx.tmp.0.join("board.git");
        fx.git(&fx.tmp.0, &["init", "-q", "--bare", remote.to_str().unwrap()]);
        fx.git(&fx.tmp.0, &["--git-dir", remote.to_str().unwrap(), "symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.git(&board, &["remote", "add", "origin", remote.to_str().unwrap()]);
        fx.git(&board, &["push", "-q", "-u", "origin", "main"]);
        // PM 홈 저장소(board 는 gitlink).
        write(&pm.join("wiki").join("log").join("current.md"), "# 로그\n");
        write(&root.join(".gitignore"), HOME_IGNORE);
        fx.git(&root, &["init", "-q"]);
        fx.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.commit_all(&root, "home seed");
        // 공용 bare 코드 저장소와 대여 슬롯 둘(같은 저장소의 작업 트리).
        let seed = fx.tmp.0.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        fx.git(&seed, &["init", "-q"]);
        fx.git(&seed, &["symbolic-ref", "HEAD", &format!("refs/heads/{INTEGRATION}")]);
        write(&seed.join("README.md"), "fixture\n");
        fx.commit_all(&seed, "seed");
        fx.git(&fx.tmp.0, &["init", "-q", "--bare", fx.bare.to_str().unwrap()]);
        fx.git(&fx.tmp.0, &["--git-dir", fx.bare.to_str().unwrap(), "symbolic-ref", "HEAD", &format!("refs/heads/{INTEGRATION}")]);
        fx.git(&seed, &["push", "-q", fx.bare.to_str().unwrap(), INTEGRATION]);
        fx.git(&fx.bare, &["worktree", "add", "-q", fx.integration.to_str().unwrap(), INTEGRATION]);
        fx.git(&fx.bare, &["worktree", "add", "-q", "-b", CLUSTER_BRANCH, fx.work.to_str().unwrap(), INTEGRATION]);
        write(&fx.leases_file(), &format!("{{\"leases\": [{}, {}], \"tasks\": [{{\"name\": \"{TASK}\"}}]}}", lease_row(WORK_SLOT), lease_row(INTEGRATION_SLOT)));
        // 티켓 둘, 묶음 기록, 라운드.
        fx.ticket("T-0007", "claimed", &["src/a.py"], true, "");
        fx.ticket("T-0008", "claimed", &["src/b.py"], true, "");
        fx.cluster_record(&["T-0007", "T-0008"], Some(INTEGRATION), Some(CLUSTER_BRANCH), "open");
        for (ticket, path) in [("T-0007", "src/a.py"), ("T-0008", "src/b.py")] {
            let rounds = fx.rounds(ticket);
            let text = format!("{} = 1\n", ticket.replace('-', "_"));
            let commit = fx.submit_commit(path, &text, &format!("{ticket} developer 산출"));
            write(&rounds.join("01-architect.md"), &submitted(&architect_round(), "architect", Vec::new()));
            write(&rounds.join("02-developer.md"), &submitted(&developer_round(path), "developer", vec![commit]));
            write(&rounds.join("03-code-reviewer.md"), &submitted(&review_round(finding && ticket == "T-0007"), "code-reviewer", Vec::new()));
        }
        if finding {
            write(&fx.rounds("T-0007").join("04-developer.md"), &submitted(&fix_round(), "developer", Vec::new()));
            let spec = fx.spec("T-0007");
            let text = std::fs::read_to_string(&spec).unwrap();
            write(&spec, &format!("{text}{DISPOSITION}"));
        }
        fx.commit_board("tickets");
        // 통합 브랜치가 앞서 나간다.
        write(&fx.integration.join("other.txt"), "x\n");
        fx.commit_all(&fx.integration, "통합 브랜치 진행");
        fx
    }

    /// 작업 슬롯에서 파일 하나를 고쳐 커밋하고 (번호, 변경 내용의 값)을 준다.
    pub fn submit_commit(&self, path: &str, text: &str, subject: &str) -> (String, String) {
        write(&under(&self.work, path), text);
        self.commit_all(&self.work, subject);
        let sha = self.git(&self.work, &["rev-parse", "HEAD"]).trim().to_string();
        let patch = RealGit::new(&self.env).unwrap().patch_id(&self.work, &sha).unwrap();
        (sha, patch)
    }

    /// `path` 를 고친 마지막 커밋을 T-0007 의 구현 라운드가 낸 것으로 적는다.
    fn credit(&self, path: &str) {
        let round = self.rounds("T-0007").join("02-developer.md");
        let mut record = pm_core::session_rules::submit_records(&std::fs::read_to_string(&round).unwrap()).pop().unwrap();
        let sha = self.git(&self.work, &["log", "--format=%H", "-1", "--", path]).trim().to_string();
        record.commits.push((sha, String::new()));
        write(&round, &with_submit_record(&developer_round("src/a.py"), &record));
    }

    /// 저장소 `code` 의 검증 값을 바꿔 올린다.
    pub fn verify(&self, value: &str) {
        let areas = self.board.join("areas.md");
        let text = std::fs::read_to_string(&areas).unwrap();
        let line = text.lines().find(|line| line.starts_with("| code |")).unwrap();
        let cells: Vec<&str> = line.split('|').collect();
        write(&areas, &text.replace(line, &format!("|{}|{}|{}| {value} |", cells[1], cells[2], cells[3])));
        self.commit_board("verify");
    }

    /// 부를 때마다 홈 밖의 파일에 한 줄을 더하는 검증 값과 그 횟수.
    pub fn counted(&self, then: &str) {
        self.verify(&format!("command: echo x>>\"{}\"{then}", self.ran_file().display()));
    }

    fn ran_file(&self) -> PathBuf {
        self.tmp.0.join("ran.txt")
    }

    pub fn runs(&self) -> usize {
        std::fs::read_to_string(self.ran_file()).unwrap_or_default().lines().count()
    }

    /// 코드 저장소의 원격을 만들어 지금의 브랜치를 올리고 받는다.
    pub fn with_code_remote(self) -> Fx {
        let remote = self.code_remote();
        self.git(&self.tmp.0, &["clone", "-q", "--bare", self.bare.to_str().unwrap(), remote.to_str().unwrap()]);
        self.track(&remote);
        self
    }

    pub fn code_remote(&self) -> PathBuf {
        self.tmp.0.join("code-remote.git")
    }

    /// 공용 저장소가 그 원격을 받게 한다(`pm worktree` 가 만드는 것과 같은 받기 줄).
    fn track(&self, remote: &Path) {
        for (key, value) in [("remote.origin.url", remote.to_str().unwrap()), ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")] {
            self.git(&self.bare, &["config", key, value]);
        }
        self.git(&self.bare, &["fetch", "-q", "origin"]);
    }

    /// 같은 board 원격을 보는 다른 PC. 지금의 커밋과 브랜치를 그대로 받은 코드 저장소와 슬롯 둘을 갖는다.
    pub fn other_pc(&self, tag: &str) -> Fx {
        let fx = Fx::at(temp_root(tag));
        let root = fx.root.clone();
        let pm = root.join(".project_manager");
        fx.git(&fx.tmp.0, &["clone", "-q", self.root.to_str().unwrap(), root.to_str().unwrap()]);
        fx.git(&fx.tmp.0, &["clone", "-q", self.tmp.0.join("board.git").to_str().unwrap(), fx.board.to_str().unwrap()]);
        fx.git(&fx.tmp.0, &["clone", "-q", "--bare", self.bare.to_str().unwrap(), fx.bare.to_str().unwrap()]);
        fx.git(&fx.bare, &["worktree", "add", "-q", fx.integration.to_str().unwrap(), INTEGRATION]);
        fx.git(&fx.bare, &["worktree", "add", "-q", fx.work.to_str().unwrap(), CLUSTER_BRANCH]);
        write(&pm.join("local.conf"), "identity.user=t\n");
        common::write_engine_pin(&root);
        write(&fx.leases_file(), &self.leases());
        fx.track(&self.code_remote());
        fx
    }

    pub fn leases_file(&self) -> PathBuf {
        under(&self.root, ".project_manager/.local/worktree-leases.json")
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        common::git(&self.tmp, cwd, args)
    }

    fn git_code(&self, cwd: &Path, args: &[&str]) -> i32 {
        git_run(&self.tmp, cwd, args).code
    }

    pub fn commit_all(&self, cwd: &Path, message: &str) {
        self.git(cwd, &["add", "-A"]);
        self.git(cwd, &["commit", "-qm", message]);
    }

    /// board 의 바뀐 것을 커밋하고 올린 뒤 PM 홈의 gitlink 를 맞춘다(홈 작업 트리를 깨끗하게).
    pub fn commit_board(&self, message: &str) {
        if !self.git(&self.board, &["status", "--porcelain"]).is_empty() {
            self.commit_all(&self.board, message);
            self.git(&self.board, &["push", "-q"]);
        }
        if !self.git(&self.root, &["status", "--porcelain"]).is_empty() {
            self.commit_all(&self.root, &format!("board pointer: {message}"));
        }
    }

    fn tickets(&self) -> PathBuf {
        self.board.join("tickets")
    }

    pub fn rounds(&self, ticket: &str) -> PathBuf {
        self.tickets().join("rounds").join(ticket)
    }

    fn cluster_path(&self) -> PathBuf {
        self.tickets().join("clusters").join(format!("{CLUSTER}.md"))
    }

    pub fn cluster_text(&self) -> String {
        std::fs::read_to_string(self.cluster_path()).unwrap()
    }

    /// 지금 놓인 명세 파일(상태 폴더 어디든).
    pub fn spec(&self, ticket: &str) -> PathBuf {
        STATUS_DIRS
            .iter()
            .map(|status| self.tickets().join(status).join(format!("{ticket}-x.md")))
            .find(|path| path.exists())
            .unwrap_or_else(|| panic!("{ticket} 명세가 없다"))
    }

    pub fn status_of(&self, ticket: &str) -> &'static str {
        STATUS_DIRS.iter().copied().find(|status| self.tickets().join(status).join(format!("{ticket}-x.md")).exists()).unwrap_or("없음")
    }

    /// 명세 `<상태>/<id>-x.md`(묶음 C-rc, 소유 t/t1). 다른 상태 폴더의 같은 파일은 지운다.
    pub fn ticket(&self, id: &str, status: &str, touches: &[&str], dod_closed: bool, extra: &str) {
        let title = TITLES.iter().find(|(ticket, _)| *ticket == id).map(|(_, title)| *title).unwrap_or("종결 대상");
        let mark = if dod_closed { "x" } else { " " };
        let touches: String = touches.iter().map(|touch| format!("\n- {touch}")).collect();
        let text = format!(
            "---\nid: {id}\ntitle: {title}\nstatus: {status}\ncreated: '2026-12-01'\ncreated_by: t/{TASK}\nclaimed_by: t/{TASK}\nclaimed_at: '2026-12-01T00:00:00+00:00'\ncompleted_at: null\ntouches:{touches}\ncluster: {CLUSTER}\ndesign: n/a\ntags: []\n{extra}---\n\n# {title}\n\n## 목표\n종결 시험용 티켓.\n\n## 설계\n해당 없음.\n\n## 완료 조건 (Definition of Done)\n- [{mark}] 코드가 바뀌었다\n"
        );
        for other in STATUS_DIRS {
            let stale = self.tickets().join(other).join(format!("{id}-x.md"));
            if other != status && stale.exists() {
                std::fs::remove_file(stale).unwrap();
            }
        }
        write(&self.tickets().join(status).join(format!("{id}-x.md")), &text);
    }

    pub fn cluster_record(&self, members: &[&str], base: Option<&str>, branch: Option<&str>, status: &str) {
        let mut text = format!("---\nid: {CLUSTER}\ntickets:\n");
        for member in members {
            text.push_str(&format!("- {member}\n"));
        }
        if let Some(base) = base {
            text.push_str(&format!("base_branch: {base}\n"));
        }
        if let Some(branch) = branch {
            text.push_str(&format!("branch: {branch}\n"));
        }
        text.push_str(&format!("status: {status}\n---\n"));
        write(&self.cluster_path(), &text);
    }

    // ── 실행 ──

    /// 실제 실행 파일 `pm --home <홈> finish <args>`(작업 폴더는 홈).
    pub fn pm(&self, args: &[&str]) -> Run {
        self.pm_env(args, &[])
    }

    pub fn pm_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(&self.root).arg("finish").args(args).current_dir(&self.root);
        for (key, value) in env {
            cmd.env(key, value);
        }
        let output = cmd.output().unwrap();
        Run {
            code: output.status.code().expect("종료 코드"),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    pub fn close(&self) -> Run {
        self.pm(&CLOSE)
    }

    /// 같은 프로세스에서 `close_cluster` — git 실행기와 깃발 읽기를 시험이 준다.
    pub fn close_with(&self, git: &dyn GitRunner, dry_run: bool, interrupted: &dyn Fn() -> bool) -> Outcome {
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let out = Out::new(stdout.sink(), stderr.sink());
        let clock = Fixed;
        let home = pm_infra::paths::home_at(&self.root, None, None).unwrap();
        let ctx = Ctx { home, cwd: &self.root, env: &self.env, git, out: &out, clock: &clock };
        let request = CloseRequest { cluster: CLUSTER, task: TASK, dry_run, why: Some("코드를 고쳤다"), user_ack: None };
        let result = close_cluster(&ctx, &request, interrupted);
        out.finish().unwrap();
        Outcome { result, out: stdout.text(), err: stderr.text() }
    }

    pub fn close_in_process(&self, interrupted: &dyn Fn() -> bool) -> Outcome {
        let git = RealGit::new(&self.env).unwrap();
        self.close_with(&git, false, interrupted)
    }

    // ── 관측 ──

    /// 한 저장소의 커밋 수(`rev-list --count <ref>`).
    pub fn count(&self, repo: &Path, reference: &str) -> usize {
        self.git(repo, &["rev-list", "--count", reference]).trim().parse().unwrap()
    }

    pub fn subject(&self, repo: &Path, reference: &str) -> String {
        self.git(repo, &["log", "-1", "--format=%s", reference]).trim_end().to_string()
    }

    pub fn subjects(&self, repo: &Path, reference: &str) -> Vec<String> {
        self.git(repo, &["log", "--format=%s", reference]).lines().map(str::to_string).collect()
    }

    fn head_paths(&self, repo: &Path, reference: &str) -> Vec<String> {
        let mut paths: Vec<String> =
            self.git(repo, &["show", "--name-only", "--format=", reference]).lines().filter(|line| !line.is_empty()).map(str::to_string).collect();
        paths.sort();
        paths
    }

    pub fn porcelain(&self, repo: &Path) -> String {
        self.git(repo, &["status", "--porcelain", "--untracked-files=all"])
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(under(&self.root, ".project_manager/wiki/log/current.md")).unwrap()
    }

    fn leases(&self) -> String {
        std::fs::read_to_string(self.leases_file()).unwrap()
    }

    /// 재배치·머지 진행 중 표지와 index 잠금(작업 트리 둘의 git 폴더).
    pub fn in_progress_markers(&self) -> Vec<String> {
        let mut found = Vec::new();
        for tree in [&self.work, &self.integration] {
            let git_dir = PathBuf::from(self.git(tree, &["rev-parse", "--absolute-git-dir"]).trim());
            for marker in ["rebase-merge", "rebase-apply", "MERGE_HEAD", "index.lock"] {
                if git_dir.join(marker).exists() {
                    found.push(format!("{} {marker}", tree.display()));
                }
            }
        }
        found
    }

    /// 진행 중 상태의 바이트 — 표지 자리마다 있음과 내용(폴더면 그 아래 파일 목록). 풀리지 않은 항목과 브랜치는 `REPO_STATUS` 에 있다.
    fn in_progress_view(&self, tree: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        for (marker, path) in IN_PROGRESS.iter().zip(self.marker_paths(tree, &IN_PROGRESS)) {
            let bytes = if path.is_dir() {
                let mut inner = Vec::new();
                collect(&path, &path, &mut inner);
                format!("폴더 {:?}", inner).into_bytes()
            } else {
                match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => "(없음)".as_bytes().to_vec(),
                    Err(error) => panic!("{}: {error}", path.display()),
                }
            };
            found.push((format!("{} {marker}", tree.display()), bytes));
        }
        found
    }

    /// 그 트리의 표지 자리(`git rev-parse --git-path`).
    fn marker_path(&self, tree: &Path, marker: &str) -> PathBuf {
        self.marker_paths(tree, &[marker]).remove(0)
    }

    fn marker_paths(&self, tree: &Path, markers: &[&str]) -> Vec<PathBuf> {
        let args: Vec<&str> = std::iter::once("rev-parse").chain(markers.iter().flat_map(|marker| ["--git-path", marker])).collect();
        self.git(tree, &args).lines().map(|line| tree.join(line)).collect()
    }

    /// 새 git 은 원격을 받을 때 `origin/HEAD` 가 없으면 스스로 만든다. 종결은 거절하기 전에도 board 를 받으므로 견주지 않는다.
    fn lines_of(&self, repo: &Path, args: &[&str]) -> Vec<u8> {
        self.git(repo, args).split_inclusive('\n').filter(|line| !line.starts_with("refs/remotes/origin/HEAD ")).collect::<String>().into_bytes()
    }

    /// `state` 에서 `.git` 을 잃은 폴더 하나를 저장소 목록에서 뺀 것(그 폴더의 git 은 위 저장소로 올라가므로 부르지 않는다).
    fn state_without_git_of(&self, folder: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        collect(&self.root, &self.root, &mut found);
        for repo in [&self.root, &self.board, &self.work, &self.integration].into_iter().filter(|repo| repo.as_path() != folder) {
            for args in [&["status", "--porcelain", "-z", "--untracked-files=all"][..], &["for-each-ref", "--format=%(refname) %(objectname)"][..]] {
                found.push((format!("{} {}", repo.display(), args.join(" ")), self.lines_of(repo, args)));
            }
        }
        found
    }

    /// 홈 아래 모든 파일(각 `.git`, 공용 bare, `.local` 의 잠금 파일은 뺀다)의 바이트와 저장소마다의 상태·index·브랜치 끝.
    pub fn state(&self) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        collect(&self.root, &self.root, &mut found);
        for repo in [&self.root, &self.board, &self.work, &self.integration] {
            for args in [&REPO_STATUS[..], &["for-each-ref", "--format=%(refname) %(objectname)"][..]] {
                found.push((format!("{} {}", repo.display(), args.join(" ")), self.lines_of(repo, args)));
            }
        }
        found.push(("remote".into(), self.git(&self.tmp.0.join("board.git"), &["for-each-ref"]).into_bytes()));
        for tree in [&self.work, &self.integration] {
            found.extend(self.in_progress_view(tree));
        }
        found
    }
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == ".git" || name == ".repos" || name == "slot-locks" || (name.ends_with(".lock") && dir.ends_with(".local")) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        if metadata.is_dir() {
            found.push((format!("{rel}/"), Vec::new()));
            collect(root, &path, found);
        } else {
            found.push((rel, std::fs::read(&path).unwrap_or_default()));
        }
    }
}

/// 저장소 하나의 HEAD 커밋과 브랜치, 색인에 올린 것(모드와 blob), 고친 것, 풀리지 않은 항목의 세 판, 추적하지 않는 파일.
const REPO_STATUS: [&str; 5] = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"];

/// 상태 묶음 둘이 같은가 — 다르면 다른 첫 항목을 보인다.
pub fn assert_same_state(before: &[(String, Vec<u8>)], after: &[(String, Vec<u8>)]) {
    let keys = |state: &[(String, Vec<u8>)]| state.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(before), keys(after), "파일·저장소 목록이 바뀌었다");
    for ((key, old), (_, new)) in before.iter().zip(after) {
        assert!(old == new, "{key} 가 바뀌었다:\n--- 전\n{}\n--- 뒤\n{}", String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    }
}

// ── A 정상 ─────────────────────────────────────────────────────────────

/// 종결 한 번이 재배치, 시험, 합치기, 기록을 끝내고, 다시 불러도 새 커밋을 만들지 않는다. 원격이 없는 저장소는 이 PC 에만 합친다.
#[test]
fn close_runs_every_step_and_leaves_no_hand_work() {
    let fx = Fx::new("real");
    let integration_tip = fx.git(&fx.integration, &["rev-parse", "HEAD"]).trim().to_string();
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let merge = fx.git(&fx.integration, &["rev-parse", "--short=8", "HEAD"]).trim().to_string();
    for line in [
        "재배치: 커밋 2개를 t1 위로 옮겼다\n".to_string(),
        "\n시험: 통과: `exit 0` (커밋 ".to_string(),
        format!("\n합치기: t1 에 합쳤다 ({merge}). 원격이 없어 올리지 않았다\n"),
        "\n기록: T-0007, T-0008 을 끝내고 C-rc 을 닫았다\n".to_string(),
    ] {
        assert!(run.out.contains(&line), "{line}\n{}", run.out);
    }
    assert_eq!(run.err, "");
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("done", "done"));
    let record = fx.cluster_text();
    assert!(record.contains("status: closed\n") && !record.contains("close_step"), "{record}");
    // 티켓 둘과 묶음 기록이 커밋 하나에 든다.
    assert_eq!(fx.subjects(&fx.board, "HEAD")[..2], ["C-rc board — rc", "tickets"]);
    let recorded = fx.git(&fx.board, &["show", "--name-only", "--no-renames", "--format=", "HEAD"]);
    for path in ["tickets/claimed/T-0007-x.md", "tickets/done/T-0007-x.md", "tickets/done/T-0008-x.md", "tickets/clusters/C-rc.md"] {
        assert!(recorded.lines().any(|line| line == path), "{path}\n{recorded}");
    }
    assert_eq!(fx.head_paths(&fx.work, "HEAD"), ["src/b.py"]);
    assert_eq!(fx.git_code(&fx.work, &["merge-base", "--is-ancestor", &integration_tip, "HEAD"]), 0);
    // 합친 커밋은 부모 둘(통합 브랜치 끝, 재배치된 묶음 브랜치 끝)이고 트리는 묶음 브랜치 끝과 같다.
    let commit = fx.git(&fx.integration, &["log", "-1", "--format=%P%n%B"]);
    assert_eq!(commit, format!("{integration_tip} {}\nC-rc merge — rc\n\n", fx.git(&fx.work, &["rev-parse", "HEAD"]).trim()));
    assert_eq!(fx.git(&fx.integration, &["rev-parse", "HEAD^{tree}"]), fx.git(&fx.work, &["rev-parse", "HEAD^{tree}"]));
    // PM 홈 커밋은 log 와 포인터다. 포인터는 board 의 끝을 가리킨다.
    assert_eq!(fx.head_paths(&fx.root, "HEAD"), [".project_manager/board", ".project_manager/wiki/log/current.md"]);
    let pointer = fx.git(&fx.root, &["ls-tree", "HEAD", ".project_manager/board"]);
    assert!(pointer.contains(fx.git(&fx.board, &["rev-parse", "HEAD"]).trim()), "{pointer}");
    let log = fx.log();
    assert!(log.contains(&format!("] finish | [[T-0007]] — 종결 대상 하나 (task:t1)\n\n코드를 고쳤다\n\n묶음 C-rc 을 t1 에 합쳤다: {merge}. 함께 끝난 티켓: T-0008.\n")), "{log}");
    assert!(log.contains("] finish | [[T-0008]] — 종결 대상 둘 (task:t1)\n\n[[T-0007]] 와 함께 끝났다. 까닭은 그 항목에 있다.\n"), "{log}");
    for repo in [&fx.root, &fx.board, &fx.work, &fx.integration] {
        assert_eq!(fx.porcelain(repo), "", "{}", repo.display());
    }
    assert!(fx.in_progress_markers().is_empty());
    assert_eq!(fx.leases().matches("\"session\": \"t1\"").count(), 2, "종결은 슬롯을 반납하지 않는다");

    let counts = || [fx.count(&fx.board, "HEAD"), fx.count(&fx.root, "HEAD"), fx.count(&fx.work, "HEAD"), fx.count(&fx.integration, "HEAD")];
    let before = counts();
    let again = fx.close();
    assert_eq!((again.code, again.out.as_str(), again.err.as_str()), (0, "이미 닫힌 묶음이다: C-rc\n", ""));
    assert_eq!(counts(), before);
}

/// Python `the_ticket_form_and_the_cluster_form_take_the_same_path`: 티켓 하나를 준 호출도 그 묶음으로 같은 종결을 탄다.
#[test]
fn the_ticket_form_and_the_cluster_form_take_the_same_path() {
    let fx = Fx::new("ticketform");
    let run = fx.pm(&["T-0008", "--task", TASK, "--why", "까닭"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("done", "done"));
    assert_eq!(fx.git(&fx.integration, &["log", "-1", "--format=%B"]), "C-rc merge — rc\n\n");
    assert!(fx.cluster_text().contains("status: closed\n"));
}

/// Python `close_of_an_all_discarded_cluster_runs_no_code_step`: 살아 있는 멤버가 없으면 완료 기록과 PM 홈 커밋만 돌고 작업 트리를 찾지
/// 않는다(슬롯은 그대로).
#[test]
fn close_of_an_all_discarded_cluster_runs_no_code_step() {
    let fx = Fx::new("discarded");
    fx.ticket("T-0007", "discarded", &["src/a.py"], true, "");
    fx.ticket("T-0008", "discarded", &["src/b.py"], true, "");
    fx.commit_board("discard");
    let slot_before = (fx.porcelain(&fx.work), fx.git(&fx.work, &["rev-parse", "HEAD"]), fx.git(&fx.integration, &["rev-parse", "HEAD"]));
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(run.out, "기록: C-rc 을 닫았다\n");
    assert_eq!(slot_before, (fx.porcelain(&fx.work), fx.git(&fx.work, &["rev-parse", "HEAD"]), fx.git(&fx.integration, &["rev-parse", "HEAD"])));
    assert!(fx.cluster_text().contains("status: closed\n"));
    assert_eq!(fx.subject(&fx.board, "HEAD"), "C-rc board — rc");
    assert_eq!(fx.head_paths(&fx.root, "HEAD"), [".project_manager/board"]);
}

/// 시험이 실패하면 재배치한 브랜치만 남고 티켓, 묶음, 통합 브랜치, log 는 그대로다. 같은 내용은 다시 돌리지 않고, 고쳐서 내면 끝까지 간다.
#[test]
fn failing_tests_leave_the_cluster_open() {
    let fx = Fx::new("redtests");
    fx.counted(" && exit 3");
    let (tip, log) = (fx.git(&fx.integration, &["rev-parse", "HEAD"]), fx.log());
    let run = fx.close();
    assert_step_failure(&run, "전체 시험이 실패했다: 실패: `echo x>>");
    for line in ["종료 3 (커밋 ", "\n  pm session assign developer T-0007 T-0008 '<글>'\n", "\n  pm session assign qa C-rc '<글>'\n", "--after-failure '<까닭>'"] {
        assert!(run.err.contains(line), "{line}\n{}", run.err);
    }
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008"), fx.runs()), ("claimed", "claimed", 1));
    // 실패는 묶음 기록에 올라간다. 상태는 열린 채다.
    assert!(fx.cluster_text().contains("status: open\n") && fx.cluster_text().contains("\"rc\": 3"), "{}", fx.cluster_text());
    assert_eq!((fx.git(&fx.integration, &["rev-parse", "HEAD"]), fx.log()), (tip, log));
    assert_step_failure(&fx.close(), "전체 시험이 실패했다: ");
    assert_eq!(fx.runs(), 1, "같은 내용은 다시 돌리지 않는다");
    fx.verify("command: exit 0");
    rerun_completes(&fx);
}

/// 검증하지 않기로 한 저장소는 시험 없음을 알리고 끝까지 간다.
#[test]
fn verify_none_proceeds_and_names_the_repository() {
    let fx = Fx::new("verify-none");
    fx.verify("none");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("\n시험: 시험 없음: 저장소 code 은 검증하지 않기로 했다\n"), "{}", run.out);
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("done", "done"));
}

/// 재배치로 내용이 바뀌면 앞의 통과를 쓰지 않고 다시 돌린다. 바뀌지 않으면 기록을 쓴다.
#[test]
fn the_rebased_content_is_tested_once() {
    let fx = Fx::new("retest");
    fx.counted("");
    let slot = fx.work.display().to_string();
    let regression = || {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &fx.tmp);
        cmd.arg("--home").arg(&fx.root).args(["board", "regression", "run", "--cwd", &slot]).current_dir(&fx.root);
        assert!(cmd.output().unwrap().status.success());
        fx.runs()
    };
    assert_eq!(regression(), 1);
    rerun_completes(&fx);
    assert_eq!(fx.runs(), 2, "재배치한 내용을 시험하지 않고 합쳤다");
    assert_eq!(regression(), 2, "합친 내용의 기록을 쓴다");
}

/// 시험하지 않은 커밋은 합치지 않는다. 시험하는 동안 통합 브랜치에 새 커밋이 오면 다시 재배치하고 시험한 뒤 합친다.
#[test]
fn a_commit_during_the_tests_repeats_the_rebase() {
    let fx = Fx::new("moved");
    fx.counted("");
    let outcome = fx.close_in_process(&|| {
        if fx.runs() == 1 && !fx.integration.join("late.txt").exists() {
            write(&fx.integration.join("late.txt"), "늦은 것\n");
            fx.commit_all(&fx.integration, "늦은 커밋");
        }
        false
    });
    assert_eq!(outcome.exit(), Exit::Success, "{}\n{}", outcome.out, outcome.err);
    assert!(outcome.out.contains("\n합치기: 시험하는 동안 t1 에 새 커밋이 왔다. 다시 재배치한다\n재배치: "), "{}", outcome.out);
    assert_eq!(fx.runs(), 2);
    assert!(fx.work.join("late.txt").exists(), "새 커밋 위에서 시험하지 않았다");
    assert_eq!(fx.git(&fx.integration, &["rev-parse", "HEAD^{tree}"]), fx.git(&fx.work, &["rev-parse", "HEAD^{tree}"]));
    assert_side_effects_once(&fx);

    // 시험하는 동안 묶음 브랜치에 온 커밋은 합치지 않는다. 다시 부르면 제출을 거치지 않은 커밋으로 막힌다.
    let fx = Fx::new("late");
    fx.counted("");
    let outcome = fx.close_in_process(&|| {
        if fx.runs() == 1 && !fx.work.join("late.txt").exists() {
            write(&fx.work.join("late.txt"), "시험하지 않은 것\n");
            fx.commit_all(&fx.work, "손 커밋");
        }
        false
    });
    assert!(outcome.rejected().contains("late.txt"), "{}", outcome.rejected());
    assert!(!fx.git(&fx.integration, &["ls-tree", "--name-only", "HEAD"]).contains("late.txt"));
    assert_eq!((fx.runs(), fx.status_of("T-0008")), (1, "claimed"));
    let again = fx.close();
    assert!(again.code == 1 && again.err.contains("제출을 거치지 않은 커밋 "), "{}", again.err);
}

/// 통합 브랜치가 안쪽 저장소(submodule)의 커밋을 올렸으면 재배치한 뒤 그 폴더도 맞춰 이어 간다.
#[test]
fn a_moved_submodule_follows_the_rebase() {
    let fx = Fx::new("submodule");
    let (source, shared) = (fx.tmp.0.join("lib-source"), fx.tmp.0.join("lib.git"));
    std::fs::create_dir_all(&source).unwrap();
    fx.git(&source, &["init", "-q"]);
    write(&source.join("lib.txt"), "1\n");
    fx.commit_all(&source, "lib 1");
    fx.git(&fx.tmp.0, &["clone", "-q", "--bare", source.to_str().unwrap(), shared.to_str().unwrap()]);
    const LOCAL: [&str; 2] = ["-c", "protocol.file.allow=always"];
    fx.git(&fx.integration, &[&LOCAL[..], &["submodule", "add", "-q", shared.to_str().unwrap(), "lib"]].concat());
    fx.commit_all(&fx.integration, "안쪽 저장소");
    fx.git(&fx.work, &["rebase", "-q", INTEGRATION]);
    fx.git(&fx.work, &[&LOCAL[..], &["submodule", "update", "-q", "--init"]].concat());
    fx.git(&fx.work.join("lib"), &["config", "protocol.file.allow", "always"]);
    write(&fx.integration.join("lib/lib.txt"), "2\n");
    fx.commit_all(&fx.integration.join("lib"), "lib 2");
    fx.git(&fx.integration.join("lib"), &["push", "-q", "origin", "HEAD"]);
    fx.commit_all(&fx.integration, "안쪽 저장소를 올림");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(std::fs::read_to_string(fx.work.join("lib/lib.txt")).unwrap().trim(), "2");
    assert_eq!(fx.porcelain(&fx.work), "");
}

/// 설계를 본 리뷰만 있으면 막는다. 그 뒤의 구현을 다시 리뷰하면 간다.
#[test]
fn a_design_review_is_not_an_implementation_review() {
    let fx = Fx::new("designonly");
    let rounds = fx.rounds("T-0008");
    let developed = std::fs::read_to_string(rounds.join("02-developer.md")).unwrap();
    let review = std::fs::read_to_string(rounds.join("03-code-reviewer.md")).unwrap();
    // 구현이 설계 리뷰보다 앞이라 마지막 리뷰의 바로 앞은 설계다.
    write(&rounds.join("01-developer.md"), &developed);
    write(&rounds.join("02-architect.md"), &submitted(&architect_round(), "architect", Vec::new()));
    std::fs::remove_file(rounds.join("01-architect.md")).unwrap();
    std::fs::remove_file(rounds.join("02-developer.md")).unwrap();
    fx.commit_board("design review only");
    assert_preflight_blocks(&fx, &CLOSE, &["난이도 정하기: T-0008: `pm board edit T-0008 --tier <normal|hard>`"]);
    write(&rounds.join("04-developer.md"), &developed);
    write(&rounds.join("05-code-reviewer.md"), &review);
    fx.commit_board("reviewed again");
    rerun_completes(&fx);
}

/// 리뷰 뒤에 제출하지 않고 한 커밋은 막는다. 다시 리뷰해 그 커밋이 리뷰의 기록에 들면 간다.
#[test]
fn a_commit_after_the_review_blocks_until_reviewed() {
    let fx = Fx::new("loose");
    let (sha, patch) = fx.submit_commit("src/hand.py", "H = 1\n", "손으로 고침");
    let short = &sha[..8];
    assert_preflight_blocks(&fx, &CLOSE, &[&format!("리뷰 맡기기: C-rc. 제출을 거치지 않은 커밋 {short} \"손으로 고침\" 가 있음: `pm session assign code-reviewer C-rc '<글>'`")]);
    let review = fx.rounds("T-0007").join("03-code-reviewer.md");
    let mut record = pm_core::session_rules::submit_records(&std::fs::read_to_string(&review).unwrap()).pop().unwrap();
    record.extra.push((UNSUBMITTED_KEY.into(), pm_core::session_rules::commit_pairs_value(&[(sha, patch)])));
    write(&fx.rounds("T-0007").join("04-code-reviewer.md"), &with_submit_record(&review_round(false), &record));
    fx.commit_board("reviewed again");
    rerun_completes(&fx);
}

/// 커밋하지 않은 변경은 종결이 커밋하지 않고 막는다. 추적하지 않는 파일도 같다.
#[test]
fn uncommitted_changes_in_the_slot_block() {
    let fx = Fx::new("dirtyslot");
    write(&fx.work.join("src").join("b.py"), "B = 9\n");
    write(&fx.work.join("stray.txt"), "s\n");
    let run = assert_preflight_blocks(&fx, &CLOSE, &["work/code_1 에 커밋하지 않은 변경이 있다: "]);
    assert!(run.err.contains("src/b.py, stray.txt"), "{}", run.err);
}

/// 열린 일과 전체 시험을 기다리는 리뷰는 막는다.
#[test]
fn open_work_and_a_waiting_review_block() {
    let fx = Fx::new("openwork");
    let rows = |waiting: &str, work: &str| {
        let session = format!("{{\"id\": 1, \"name\": \"developer\", \"formerly\": [], \"task\": \"{TASK}\", \"harness\": \"claude\", \"session\": \"\", \"opened_by\": \"pm\", \"model\": null, \"reasoning\": null, \"permission\": null, \"work\": [{work}], \"forked_from\": null, \"mail_to\": 0, \"read_to\": 0, \"woke_to\": 0, \"joined\": \"2026-12-25T00:00:00+09:00\"}}");
        let lease = lease_row(WORK_SLOT).replace("\"role\": \"work\"}", &format!("\"role\": \"work\"{waiting}}}"));
        write(&fx.leases_file(), &format!("{{\"leases\": [{lease}, {}], \"tasks\": [{{\"name\": \"{TASK}\"}}], \"sessions\": [{session}], \"last_session_id\": 1}}", lease_row(INTEGRATION_SLOT)));
    };
    let work = "{\"message\": 1, \"ticket\": \"T-0008\", \"cluster\": null, \"doc\": null, \"role\": \"developer\", \"module\": null, \"covers\": [], \"slot\": null, \"round\": null, \"approved\": null, \"commits\": [], \"since\": \"2026-12-25T00:00:00+09:00\", \"notice\": null}";
    rows("", work);
    assert_preflight_blocks(&fx, &CLOSE, &["developer 의 일이 끝나지 않았다: T-0008. 제출을 기다리거나 `pm session end developer --force` 로 거둔다"]);
    rows(", \"waiting\": [{\"cluster\": \"C-rc\", \"name\": \"code-reviewer\", \"text\": \"글\", \"harness\": null, \"model\": null, \"new\": false, \"since\": \"2026-12-25T00:00:00+09:00\"}]", "");
    assert_preflight_blocks(&fx, &CLOSE, &["기다림: C-rc. 리뷰 앞의 전체 시험이 도는 중. 거두려면 `pm session end code-reviewer --force`"]);
}

/// PM 홈 자신이 묶음 브랜치를 들었으면 종결하지 않는다.
#[test]
fn the_pm_home_itself_is_not_a_slot() {
    let fx = Fx::new("homebranch");
    fx.cluster_record(&["T-0007", "T-0008"], Some(INTEGRATION), Some("task/home"), "open");
    fx.commit_board("home branch");
    fx.git(&fx.root, &["checkout", "-q", "-b", "task/home"]);
    assert_tree_problem(&fx, "");
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("claimed", "claimed"));
}

/// T-0008 을 리뷰 라운드 없는 멤버로 만든다(`tier` 는 머리말 줄, `newline` 은 명세를 쓸 때의 줄 끝).
fn member_without_rounds(fx: &Fx, tier: Option<&str>, newline: &str) {
    let extra = tier.map(|tier| format!("tier: {tier}\n")).unwrap_or_default();
    fx.ticket("T-0008", "claimed", &["src/b.py"], true, &extra);
    let spec = fx.spec("T-0008");
    let text = std::fs::read_to_string(&spec).unwrap();
    write(&spec, &text.replace('\n', newline));
    std::fs::remove_dir_all(fx.rounds("T-0008")).unwrap();
    fx.credit("src/b.py");
    fx.commit_board("no rounds");
}

/// Python `test_cluster_close.py::test_close_finishes_a_pm_direct_member_without_review_rounds`: pm-direct 멤버는 리뷰 라운드가 하나도
/// 없을 때만 리뷰 없음 사유 없이 종결된다. tier 없는 같은 구성은 리뷰 없음으로 막히고, pm-direct 라도 리뷰 라운드가 있으면 처분 없는
/// must-fix 로 막힌다.
#[test]
fn close_finishes_a_pm_direct_member_without_review_rounds() {
    let pm_direct = Fx::new("pmdirect");
    member_without_rounds(&pm_direct, Some("pm-direct"), "\n");
    let run = pm_direct.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.err.contains("리뷰 라운드가 없습니다"), "{}", run.err);
    assert_eq!(pm_direct.status_of("T-0008"), "done");

    let untiered = Fx::new("untiered");
    member_without_rounds(&untiered, None, "\n");
    let run = assert_preflight_blocks(
        &untiered,
        &CLOSE,
        &["난이도 정하기: T-0008: `pm board edit T-0008 --tier <normal|hard>`"],
    );
    assert!(!run.err.contains("code-reviewer 리뷰 라운드가 없습니다"), "{}", run.err);

    let reviewed = Fx::new("pmdirect-reviewed");
    reviewed.ticket("T-0008", "claimed", &["src/b.py"], true, "tier: pm-direct\n");
    write(&reviewed.rounds("T-0008").join("03-code-reviewer.md"), &review_round(true));
    reviewed.commit_board("pm-direct reviewed");
    let run = assert_preflight_blocks(
        &reviewed,
        &CLOSE,
        &["T-0008. pm-direct 인데 앞서 맡긴 라운드가 끝나지 않았다. 이어 맡기려면 `pm board edit T-0008 --tier normal`. "],
    );
    assert!(!run.err.contains("리뷰 라운드가 없습니다"), "{}", run.err);
}

/// Python `test_cluster_close.py::test_close_finishes_a_crlf_pm_direct_member_without_review_rounds`: CRLF 로 체크아웃된 pm-direct 명세도
/// 같은 판정을 받는다(머리말 첫 줄이 `---\r\n`).
#[test]
fn close_finishes_a_crlf_pm_direct_member_without_review_rounds() {
    let fx = Fx::new("pmdirect-crlf");
    member_without_rounds(&fx, Some("pm-direct"), "\r\n");
    assert!(std::fs::read(fx.spec("T-0008")).unwrap().starts_with(b"---\r\n"));
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.err.contains("리뷰 라운드가 없습니다"), "{}", run.err);
    assert_eq!(fx.status_of("T-0008"), "done");
}

/// 확인 절(`pm-review-confirmation-v1`) 개수.
fn confirmation_blocks(fx: &Fx, ticket: &str) -> usize {
    std::fs::read_to_string(fx.spec(ticket)).unwrap().matches("```pm-review-confirmation-v1").count()
}

/// Python `close_preflight_precedes_resolve_in_dry_run_and_actual`: 확인이 아직 없는 멤버도 선검사를 통과하고, dry-run 은 확인을
/// 쓰지 않으며(계획 줄만) 실제 실행은 확인 절을 하나 쓴다.
#[test]
fn close_preflight_precedes_resolve_in_dry_run_and_actual() {
    let fx = Fx::with_finding("dryresolve");
    let before = fx.state();
    let dry = fx.pm(&[&CLOSE[..], &["--dry-run"]].concat());
    assert_eq!(dry.code, 0, "{}\n{}", dry.out, dry.err);
    assert_same_state(&before, &fx.state());
    assert_eq!(confirmation_blocks(&fx, "T-0007"), 0);
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(confirmation_blocks(&fx, "T-0007"), 1);
}

/// Python `close_resolves_the_cluster_once`·`close_task_identity_is_forwarded_to_resolve_without_ambient_env`·
/// `t0929_finish_confirmation_uses_declared_branch_tree`: 처분은 한 번 부르고(멤버마다 확인 절 하나와 board 커밋 하나), 다른 세션
/// 환경 변수가 있어도 `--task` 로 묶음 브랜치 트리를 확인 실행 트리로 고른다. 다시 실행은 확인을 다시 쓰지 않는다.
#[test]
fn close_resolves_the_cluster_once() {
    let fx = Fx::with_finding("resolve");
    let ambient = [("PM_SESSION_NAME", "other"), ("CLAUDE_SESSION_NAME", "other")];
    let run = fx.pm_env(&CLOSE, &ambient);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let step = run.out.split("처분: ").nth(1).unwrap().split("\n재배치: ").next().unwrap();
    assert!(step.contains(&format!("\n    작업 트리 → {} (묶음 기록 branch task/rc)\n", fx.work.display())), "{step}");
    assert!(step.contains("\n  T-0007: "), "{step}");
    assert_eq!(confirmation_blocks(&fx, "T-0007"), 1);
    assert_eq!(confirmation_blocks(&fx, "T-0008"), 0);
    let confirmations = |fx: &Fx| fx.subjects(&fx.board, "HEAD").iter().filter(|subject| subject.starts_with("pm-review confirmation")).count();
    assert_eq!(confirmations(&fx), 1);
    let again = fx.pm_env(&CLOSE, &ambient);
    assert_eq!(again.code, 0, "{}\n{}", again.out, again.err);
    assert_eq!((confirmation_blocks(&fx, "T-0007"), confirmations(&fx)), (1, 1));
}

/// 까닭까지 적은 종결.
pub const CLOSE: [&str; 6] = ["--cluster", CLUSTER, "--task", TASK, "--why", "코드를 고쳤다"];

/// 선검사로 막힌 실행 — 종료 1, 막는 조건 글, 그리고 모든 상태 그대로.
pub fn assert_preflight_blocks(fx: &Fx, args: &[&str], reasons: &[&str]) -> Run {
    let before = fx.state();
    let run = fx.pm(args);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(
        run.err.contains("멈춤: 종결할 수 없다. 아직 아무것도 바꾸지 않았다.\n- ") && run.err.matches("\n- ").count() == reasons.len(),
        "{}",
        run.err
    );
    for reason in reasons {
        assert!(run.err.contains(&format!("\n- {reason}")), "{reason}\n{}", run.err);
    }
    assert_same_state(&before, &fx.state());
    run
}

/// Python `close_preflight_refuses_a_member_without_a_collected_review`(없음·빈 양식): 리뷰를 돌려받지 않은 멤버는 첫 부작용 앞에서
/// 막는다.
#[test]
fn close_preflight_refuses_a_member_without_a_collected_review() {
    for shape in ["absent", "pending"] {
        let fx = Fx::new(&format!("review-{shape}"));
        let review = fx.rounds("T-0008").join("03-code-reviewer.md");
        if shape == "absent" {
            std::fs::remove_file(&review).unwrap();
        } else {
            let spec = std::fs::read_to_string(fx.spec("T-0008")).unwrap();
            let form = pm_core::round_form::render_round_form("code-reviewer", &spec, "2026-01-02", None, &[]).unwrap();
            write(&review, &form.text);
        }
        fx.commit_board(shape);
        assert_preflight_blocks(&fx, &CLOSE, &["리뷰 맡기기: C-rc. 구현 2건이 모두 제출됨: `pm session assign code-reviewer C-rc '<글>'`"]);
    }
}

/// 글을 적고 내지 않은 구현 라운드가 있으면 닫지 않는다. 받아들인 지적의 확인 행을 채웠어도, 통과한 리뷰 뒤에 더 맡긴 것이어도 같다. 빈 양식은 막지 않는다.
#[test]
fn an_unsent_development_round_is_not_closed() {
    // 받아들인 지적을 고친 라운드. 확인 행은 채워져 있다.
    let fx = Fx::with_finding("unsent-fix");
    let fix = fx.rounds("T-0007").join("04-developer.md");
    let sent = std::fs::read_to_string(&fix).unwrap();
    let unsent: String = sent.lines().filter(|line| !line.starts_with("<!-- pm {")).map(|line| format!("{line}\n")).collect();
    assert_ne!(sent, unsent);
    write(&fix, &unsent);
    fx.commit_board("내지 않은 수정");
    let reason = |ticket: &str, file: &str| format!("구현 맡기기: {ticket} ({file} 를 내지 않음): `pm session assign developer {ticket} '<글>'`");
    let blocked = |fx: &Fx, ticket: &str, file: &str| {
        // 난이도를 정하지 않은 티켓은 그것이 먼저다.
        assert_preflight_blocks(fx, &CLOSE, &[&format!("난이도 정하기: {ticket}: `pm board edit {ticket} --tier <normal|hard>`")]);
        let spec = fx.spec(ticket);
        write(&spec, &std::fs::read_to_string(&spec).unwrap().replace("tags: []\n", "tags: []\ntier: normal\n"));
        fx.commit_board("난이도");
        assert_preflight_blocks(fx, &CLOSE, &[&reason(ticket, file)]);
    };
    blocked(&fx, "T-0007", "04-developer.md");
    write(&fix, &sent);
    fx.commit_board("냄");
    rerun_completes(&fx);

    let fx = Fx::new("unsent-more");
    let more = fx.rounds("T-0008").join("04-developer.md");
    let developed = std::fs::read_to_string(fx.rounds("T-0008").join("02-developer.md")).unwrap();
    write(&more, &developed.lines().filter(|line| !line.starts_with("<!-- pm {")).map(|line| format!("{line}\n")).collect::<String>());
    fx.commit_board("더 맡긴 구현");
    blocked(&fx, "T-0008", "04-developer.md");
    let form = pm_core::round_form::render_round_form("developer", &std::fs::read_to_string(fx.spec("T-0008")).unwrap(), "2026-01-02", None, &[]).unwrap();
    write(&more, &form.text);
    fx.commit_board("빈 양식");
    rerun_completes(&fx);
}

/// Python `native_review_must_fix_blocks_completion_until_disposed`: 처분 없는 must-fix 는 종결 선검사가 막고, 처분을 적은 뒤에는 끝까지
/// 간다.
#[test]
fn native_review_must_fix_blocks_completion_until_disposed() {
    let fx = Fx::with_finding("dispose");
    let spec = fx.spec("T-0007");
    let disposed = std::fs::read_to_string(&spec).unwrap();
    write(&spec, &disposed.replace(DISPOSITION, ""));
    fx.commit_board("no disposition");
    assert_preflight_blocks(&fx, &CLOSE, &["지적 정하기: T-0007: `pm board review disposition-template --ticket T-0007`"]);
    write(&spec, &disposed);
    fx.commit_board("disposition");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
}

/// 실측 `p_multi`·Python `all_three_problem_groups_are_collected`·`ownership_rejections_match_direct_verdict`: 여러 단계의 막는 조건이
/// 단계 선언 차례로 한 번에 나오고(소유, DoD, 통합 트리), 소유 사유는 board 완료의 소유 판정 글과 같다. dry-run 도 같은 선검사를 먼저
/// 돈다.
#[test]
fn preflight_reports_every_blocking_reason_before_side_effects() {
    let fx = Fx::new("multi");
    let spec = fx.spec("T-0007");
    let text = std::fs::read_to_string(&spec).unwrap();
    write(&spec, &text.replace("claimed_by: t/t1", "claimed_by: t/t2"));
    fx.ticket("T-0008", "claimed", &["src/b.py"], false, "");
    fx.commit_board("p_multi");
    write(&fx.integration.join("stray.txt"), "s\n");
    // 소유 판정 글은 board 완료가 쓰는 것과 같은 함수에서 나온다.
    let env = &fx.env;
    let git = RealGit::new(env).unwrap();
    let home = pm_infra::paths::home_at(&fx.root, None, None).unwrap();
    let (fm, _) = pm_infra::ticket_store::load_ticket(&fx.spec("T-0007")).unwrap();
    let verdict = pm_infra::ticket_access::ticket_ownership(&home, env, &git, &common::null_out(), &fm, Some(TASK), None).unwrap();
    let ownership = format!("{}", pm_core::ticket_rules::ownership_rejection("complete", "T-0007", &verdict));
    let reasons = [ownership.as_str(), "완료 조건(DoD) 미마감 — T-0008 (1건)", "통합 브랜치 t1 를 든 work/code_2 에 남은 변경이 있다: stray.txt."];
    for args in [&CLOSE[..], &[&CLOSE[..], &["--dry-run"]].concat()] {
        assert_preflight_blocks(&fx, args, &reasons);
    }
}

/// Python `all_three_problem_groups_are_collected`: 한 멤버의 묶음 연결·소유·라운드 판정 셋이 첫 거절에서 멈추지 않고 모두 실린다.
#[test]
fn all_three_problem_groups_are_collected() {
    let fx = Fx::new("three");
    let spec = fx.spec("T-0007");
    let text = std::fs::read_to_string(&spec).unwrap();
    write(&spec, &text.replace("claimed_by: t/t1", "claimed_by: t/t2"));
    write(&fx.tickets().join("clusters").join("C-other.md"), "---\nid: C-other\ntickets:\n- T-0007\nstatus: open\n---\n");
    std::fs::remove_file(fx.rounds("T-0007").join("02-developer.md")).unwrap();
    fx.commit_board("three groups");
    let before = fx.state();
    let run = fx.close();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    for needle in ["- T-0007: 묶음 기록 owner가 정확히 하나가 아니다", "- [중단] complete T-0007: 이 티켓은 `t/t2` 소유다", "- T-0007: round-gap: "] {
        assert!(run.err.contains(needle), "{needle}\n{}", run.err);
    }
    assert_same_state(&before, &fx.state());
}

/// 실측 `p_dirty_integration`: 통합 트리에 남은 변경이 있으면 머지 선검사가 막는다.
#[test]
fn preflight_refuses_a_dirty_integration_tree() {
    let fx = Fx::new("dirtyint");
    write(&fx.integration.join("stray.txt"), "s\n");
    assert_preflight_blocks(
        &fx,
        &CLOSE,
        &["통합 브랜치 t1 를 든 work/code_2 에 남은 변경이 있다: stray.txt. 고친 세션이 `pm session submit` 으로 내거나 되돌린다"],
    );
}

/// 실측 `p_verify_unset`·검증 값이 정해지지 않았으면 검증 선검사가 정하는 명령과 함께 막는다.
#[test]
fn preflight_refuses_an_unset_verify_method() {
    let fx = Fx::new("unset");
    fx.verify("");
    assert_preflight_blocks(&fx, &CLOSE, &[&format!("저장소 code 의 검증 방법을 정하지 않았다. {}", pm_core::verify_rules::set_commands("code"))]);
}

/// 작업 트리 해소에서 단독으로 멈춘 실행 — 종료 1, 그 글, 상태 그대로.
fn assert_tree_problem(fx: &Fx, needle: &str) -> Run {
    let before = fx.state();
    let run = fx.close();
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains(&format!("멈춤: {needle}")), "{}", run.err);
    assert_same_state(&before, &fx.state());
    run
}

/// 실측 `p_two_holders`: 같은 묶음 브랜치를 든 트리가 둘이면 고르지 않는다.
#[test]
fn two_trees_holding_the_cluster_branch_are_not_chosen_between() {
    let fx = Fx::new("twoholders");
    let duplicate = fx.root.join("work").join("dup_rc");
    fx.git(&fx.bare, &["worktree", "add", "-q", "-f", duplicate.to_str().unwrap(), CLUSTER_BRANCH]);
    assert_tree_problem(&fx, "task/rc 를 체크아웃한 작업 트리가 2개다");
}

/// Python `close_refuses_to_move_a_branch_that_is_not_the_cluster_branch`(실측 `p_wrong_branch`): 슬롯이 묶음 브랜치를 들고 있지
/// 않으면 다른 브랜치를 옮기지 않고 첫 부작용 앞에서 멈춘다(통합 브랜치 그대로).
#[test]
fn close_refuses_to_move_a_branch_that_is_not_the_cluster_branch() {
    let fx = Fx::new("wrongbranch");
    fx.git(&fx.work, &["checkout", "-q", "-b", "dev/side"]);
    let run = assert_tree_problem(&fx, "묶음 기록 branch task/rc 를 체크아웃한 작업 트리가 없다");
    assert!(run.err.contains("\n  work/code_1 는 dev/side 를 들고 있다: `pm worktree switch work/code_1 task/rc`\n  work/code_2 는 t1 를 들고 있다\n"), "{}", run.err);
    assert_eq!(fx.subject(&fx.integration, "HEAD"), "통합 브랜치 진행");
}

/// Python `fresh_single_clone_home_requires_explicit_binding`: 제품 브랜치에 연결되지 않은 묶음 기록은 부작용 없이 명시 연결을
/// 요구한다.
#[test]
fn fresh_single_clone_home_requires_explicit_binding() {
    let fx = Fx::new("unbound");
    fx.cluster_record(&["T-0007", "T-0008"], Some(INTEGRATION), None, "open");
    fx.commit_board("unbound");
    let leases = fx.leases();
    let run = assert_tree_problem(&fx, "C-rc는 제품 브랜치에 연결되지 않은 묶음 기록이다");
    assert!(run.err.contains("cluster new"), "{}", run.err);
    assert_eq!(fx.leases(), leases);
}

/// 묶음 기록이 통합 브랜치를 선언하지 않았으면 작업 트리를 찾는 자리에서 멈춘다.
#[test]
fn an_undeclared_integration_branch_stops() {
    let fx = Fx::new("nobase");
    fx.cluster_record(&["T-0007", "T-0008"], None, Some(CLUSTER_BRANCH), "open");
    fx.commit_board("no base");
    assert_tree_problem(&fx, "C-rc 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다. `pm board cluster show C-rc` ");
}

/// Python `t0962_finish_without_task_stops_before_writes`·D8·D1·D16: 인자 오류는 종료 2, 부적합 task 이름(빈 이름 포함)은 종료 1 이고
/// 아무것도 바꾸지 않는다.
#[test]
fn argument_errors_stop_before_any_write() {
    let fx = Fx::new("args");
    let before = fx.state();
    for args in [
        &["--cluster", CLUSTER][..],
        &["--cluster", "rc", "--task", TASK][..],
        &["--cluster", CLUSTER, "--task", TASK, "--section", "x"][..],
        &["--cluster", CLUSTER, "--task", TASK, "--no-pytest"][..],
        &["T-0007", "--cluster", CLUSTER, "--task", TASK][..],
    ] {
        let run = fx.pm(args);
        assert_eq!(run.code, 2, "{args:?}\n{}\n{}", run.out, run.err);
        assert!(run.err.starts_with("error: "), "{args:?}: {}", run.err);
    }
    // 빈 이름은 task 이름 판정에서 멈춘다(D16, Python 은 복구 문 갈래).
    for (task, reason) in [("../x", "부적합 task 명 '../x' — "), ("code_1", "부적합 task 명 'code_1' — "), ("", "부적합 task 명 '' — ")] {
        let run = fx.pm(&["--cluster", CLUSTER, "--task", task]);
        assert_eq!(run.code, 1, "{}", run.err);
        assert!(run.err.starts_with(&format!("\n[중단] {reason}")), "{}", run.err);
    }
    for (args, missing) in [(&["--cluster", "C-nope", "--task", TASK][..], "C-nope"), (&["T-0999", "--task", TASK][..], "C-T-0999")] {
        let run = fx.pm(args);
        assert_eq!(run.code, 1, "{}", run.err);
        assert_eq!(run.err, format!("멈춤: 묶음을 찾지 못했다: {missing}. 멤버는 `pm board cluster show {missing}` 로 본다\n"));
    }
    assert_same_state(&before, &fx.state());
}

/// Python `ticket_finish_from_worktree_fails_loud_no_stray_log`: 코드 슬롯을 홈으로 부르면 틀린 저장소 가드가 쓰기 전에 멈춘다(그
/// 슬롯에 log 가 생기지 않는다).
#[test]
fn ticket_finish_from_worktree_fails_loud_no_stray_log() {
    let fx = Fx::new("guard");
    for status in ["open", "claimed", "done"] {
        write(&under(&fx.work, ".project_manager/wiki/tickets").join(status).join(".gitkeep"), "");
    }
    let before = fx.state();
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &fx.tmp);
    cmd.arg("--home").arg(&fx.work).args(["finish", "--cluster", CLUSTER, "--task", TASK]).current_dir(&fx.work);
    let output = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{err}");
    assert!(err.starts_with("[중단] `pm finish` 를 worktree(코드 전용) 트리에서 실행했습니다 — 완료 기록(log·board·git)는 PM 홈이 소유합니다."), "{err}");
    assert!(err.contains(&format!("  → PM 홈에서 실행하세요:  cd {}\n", fx.root.display())), "{err}");
    assert!(!under(&fx.work, ".project_manager/wiki/log").exists());
    assert_same_state(&before, &fx.state());
}

// ── C 단계별 실패와 다시 실행 ───────────────────────────────────────────

/// 훅 본문을 그대로 쓴다(Unix 는 실행 권한).
pub fn hook_script(repo_git_dir: &Path, name: &str, body: &str) {
    let path = repo_git_dir.join("hooks").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    common::fake_exec::write_executable(&path, format!("#!/bin/sh\n{body}"));
}

/// 실패한 단계는 종료 1 과 `멈춤: <글>` 이다.
pub fn assert_step_failure(run: &Run, text: &str) {
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.starts_with(&format!("멈춤: {text}")), "{text}\n{}", run.err);
}

/// 끝난 단계의 부작용이 한 번만 남았는가. board 의 완료 커밋, log 머리 기록, 머지 커밋.
pub fn assert_side_effects_once(fx: &Fx) {
    let board = fx.subjects(&fx.board, "HEAD");
    assert_eq!(board.iter().filter(|subject| *subject == "C-rc board — rc").count(), 1, "{board:?}");
    for ticket in ["T-0007", "T-0008"] {
        assert_eq!((fx.status_of(ticket), fx.log().matches(&format!("| [[{ticket}]] — ")).count()), ("done", 1), "{}", fx.log());
    }
    assert_eq!(fx.subjects(&fx.integration, "HEAD").iter().filter(|subject| *subject == "C-rc merge — rc").count(), 1);
    assert!(fx.cluster_text().contains("status: closed\n"));
}

pub fn rerun_completes(fx: &Fx) {
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_side_effects_once(fx);
    assert!(fx.in_progress_markers().is_empty());
}

/// 실측 `f_resolve`: 확인 명령이 수정 계약과 다른 출력을 내면 처분이 rc 1 로 멈추고 기입한 확인 커밋이 남는다. 같은 상태로 다시
/// 실행하면 선검사가 그 확인의 어긋남으로 막고 새 커밋을 만들지 않는다.
#[test]
fn resolve_failure_stops_at_the_first_step() {
    let fx = Fx::with_finding("fresolve");
    let fix = fx.rounds("T-0007").join("04-developer.md");
    write(&fix, &std::fs::read_to_string(&fix).unwrap().replace("\"command\":\"git --version\"", "\"command\":\"git rev-parse --is-inside-work-tree\""));
    fx.commit_board("bye");
    let run = fx.close();
    assert_step_failure(&run, "리뷰 지적의 처분이 실패했다 (rc=1, `pm board review resolve --cluster C-rc --task t1`).");
    assert!(run.out.contains("\n  오류: 남은 리뷰 지적 확인 실패: T-0007"), "{}", run.out);
    let board = fx.count(&fx.board, "HEAD");
    let again = fx.close();
    assert_eq!(again.code, 1, "{}\n{}", again.out, again.err);
    assert!(again.err.contains("멈춤: 종결할 수 없다.") && again.err.contains("리뷰 맡기기: C-rc. 구현 2건이 모두 제출됨: `pm session assign code-reviewer C-rc '<글>'`"), "{}", again.err);
    assert_eq!(fx.count(&fx.board, "HEAD"), board);
}

/// 합친 뒤 완료 기록을 쓰지 못하면(티켓 폴더 자리에 파일) 티켓과 묶음은 그대로다. 고친 뒤 다시 부르면 시험도 합치기도 되풀이하지 않고 기록부터 간다.
#[test]
fn record_failure_resumes_without_repeating() {
    let fx = Fx::new("frecord");
    fx.counted("");
    let done = fx.tickets().join("done");
    std::fs::remove_dir_all(&done).unwrap();
    write(&done, "not a folder\n");
    let run = fx.close();
    assert_step_failure(&run, "이 PC 에 쓸 수 없다: tickets/done");
    assert!(run.err.contains("\n통합 브랜치는 이미 올라갔고 티켓과 묶음은 열린 채다."), "{}", run.err);
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("claimed", "claimed"));
    assert!(fx.cluster_text().contains("status: open\n"), "{}", fx.cluster_text());
    assert_eq!(fx.subject(&fx.integration, "HEAD"), "C-rc merge — rc");
    std::fs::remove_file(&done).unwrap();
    write(&done.join(".gitkeep"), "");
    rerun_completes(&fx);
    assert_eq!(fx.runs(), 1);
}

/// 막는 글의 진행 중 작업 사유. 작업 슬롯의 재배치와 합침은 되돌리는 명령을 낸다.
fn marker_reason(on_integration: bool, name: &str) -> String {
    match name {
        "rebase-merge" if !on_integration => "멈춤: work/code_1 의 재배치가 강제로 끊겨 이을 수 없다.".into(),
        "MERGE_HEAD" if !on_integration => "멈춤: work/code_1 에 하다 만 합침이 있다.".into(),
        _ => format!("{} 에 git 이 도중에 멈춘 작업이 있다({name}).", if on_integration { INTEGRATION_SLOT } else { WORK_SLOT }),
    }
}

/// 표지 하나를 그 트리에 만든다. 폴더 표지는 폴더, 나머지는 HEAD 커밋 한 줄짜리 파일이다.
fn plant_marker(fx: &Fx, tree: &Path, marker: &str) {
    let path = fx.marker_path(tree, marker);
    if marker.starts_with("rebase-") {
        std::fs::create_dir_all(&path).unwrap();
    } else {
        write(&path, &fx.git(tree, &["rev-parse", "HEAD"]));
    }
}

/// 색인에 풀리지 않은 충돌 항목(같은 경로의 단계 1·2·3)을 만든다.
fn plant_unmerged(fx: &Fx, tree: &Path) {
    let blob = fx.git(tree, &["rev-parse", "HEAD:README.md"]).trim().to_string();
    let entries: String = (1..=3).map(|stage| format!("100644 {blob} {stage}\tsrc/conflict.py\n")).collect();
    let mut cmd = hermetic("git", &fx.tmp);
    cmd.arg("-C").arg(tree).args(["update-index", "--index-info"]).stdin(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    use std::io::Write as _;
    child.stdin.take().unwrap().write_all(entries.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

/// 리뷰 F-002·PM 판단 2·D17: 진행 중 표지(재배치 둘, 머지, cherry-pick, revert, bisect)와 색인의 풀리지 않은 충돌 항목이 작업
/// 트리(재배치 선검사)나 통합 트리(머지 선검사)에 있으면 첫 부작용 앞에서 종료 1 로 멈추고 두 저장소의 HEAD·색인·작업 트리·표지,
/// board, 묶음 기록이 바이트로 그대로다. 되돌리지 않는다.
#[test]
fn in_progress_markers_on_either_tree_block_before_any_write() {
    let names: Vec<&str> = IN_PROGRESS.iter().copied().chain(["풀리지 않은 충돌 항목"]).collect();
    for (index, name) in names.iter().enumerate() {
        for on_integration in [false, true] {
            let fx = Fx::new(&format!("marker{index}{}", if on_integration { "i" } else { "w" }));
            let (tree, label) = if on_integration { (fx.integration.clone(), "통합 트리") } else { (fx.work.clone(), "작업 트리") };
            if *name == "풀리지 않은 충돌 항목" {
                plant_unmerged(&fx, &tree);
            } else {
                plant_marker(&fx, &tree, name);
            }
            let before = fx.state();
            let run = fx.close();
            assert_eq!(run.code, 1, "{name} {label}\n{}\n{}", run.out, run.err);
            assert!(run.err.contains(&marker_reason(on_integration, name)), "{name} {label}\n{}", run.err);
            assert_eq!(run.out, "", "{name} {label}");
            assert_same_state(&before, &fx.state());
        }
    }
}

/// 실측 `f_board_git`·Python `close_stops_when_the_board_record_channel_cannot_commit`: 완료 기록을 올리지 못하면 `[5/6]` 에서
/// 멈추고 티켓도 묶음도 그대로다(포인터는 커밋하지 않는다). 훅을 치운 뒤 다시 실행은 끝까지 간다.
#[test]
fn close_stops_when_the_board_record_channel_cannot_commit() {
    let fx = Fx::new("fboard");
    let home_commits = fx.count(&fx.root, "HEAD");
    hook_script(&fx.board.join(".git"), "pre-push", "read -r ref commit rest\nif git log -1 --format=%s \"$commit\" | grep -q 'C-rc board'; then echo '주입: board push 거절' >&2; exit 1; fi\nexit 0\n");
    let run = fx.close();
    assert_step_failure(&run, "board 저장소의 원격이나 push 훅이 거절했다. 바뀐 것은 없다 (주입: board push 거절");
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("claimed", "claimed"));
    assert!(fx.cluster_text().contains("status: open\n"), "{}", fx.cluster_text());
    assert_eq!(fx.count(&fx.root, "HEAD"), home_commits);
    std::fs::remove_file(under(&fx.board, ".git/hooks/pre-push")).unwrap();
    rerun_completes(&fx);
}

/// Python `close_stops_when_a_working_tree_observation_fails`: 작업 트리 상태 조회가 0 밖으로 끝나면 관측 실패로 멈추고 아무것도
/// 바꾸지 않는다(빈 상태로 읽지 않는다).
#[test]
fn close_stops_when_a_working_tree_observation_fails() {
    let fx = Fx::new("obsstatus");
    let before = fx.state();
    let probe = Probe::new(&fx.env, vec![Rule::new(&["status"], 128).at(&fx.work)]);
    let outcome = fx.close_with(&probe, false, &|| false);
    assert!(outcome.engine_text().contains("128"), "{}", outcome.engine_text());
    assert_same_state(&before, &fx.state());
}

/// D17: 진행 중 표지 자리 조회(`rev-parse --git-path`)나 풀리지 않은 충돌 항목 조회(`ls-files --unmerged`)가 0 밖으로 끝나면 "표지
/// 없음" 으로 읽지 않고 관측 실패로 멈추며 아무것도 바꾸지 않는다(작업 트리·통합 트리 각각).
#[test]
fn in_progress_observation_failure_stops_before_any_write() {
    let fx = Fx::new("obsmarker");
    let before = fx.state();
    for (prefix, tree, text) in [
        (&["rev-parse", "--git-path"][..], &fx.work, "rev-parse"),
        (&["ls-files", "--unmerged"][..], &fx.work, "풀리지 않은 충돌 항목을 관측하지 못했다"),
        (&["rev-parse", "--git-path"][..], &fx.integration, "진행 중 표지 자리를 관측하지 못했다"),
        (&["ls-files", "--unmerged"][..], &fx.integration, "풀리지 않은 충돌 항목을 관측하지 못했다"),
    ] {
        let probe = Probe::new(&fx.env, vec![Rule::new(prefix, 128).at(tree)]);
        let outcome = fx.close_with(&probe, false, &|| false);
        assert!(outcome.failed().contains(text), "{prefix:?} {}", outcome.failed());
        assert_same_state(&before, &fx.state());
    }
}

/// Python `missing_ticket_remains_observation_failure`: board 에 없는 선언 멤버는 빈 성공이 아니라 관측 실패로 멈추고 아무것도 바꾸지 않는다.
#[test]
fn missing_ticket_remains_observation_failure() {
    let fx = Fx::new("missing");
    std::fs::remove_file(fx.spec("T-0008")).unwrap();
    fx.commit_board("lost member");
    let before = fx.state();
    let outcome = fx.close_in_process(&|| false);
    assert!(outcome.rejected().contains("T-0008 명세 파일을 board 에서 찾지 못했다"), "{}", outcome.rejected());
    assert_same_state(&before, &fx.state());
}

/// Python `observation_exception_is_not_empty_success`: 명세를 읽지 못하면 엔진 오류로 멈추고(D13) 아무것도 바꾸지 않는다.
#[cfg(unix)]
#[test]
fn observation_exception_is_not_empty_success() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new("unreadable");
    let spec = fx.spec("T-0007");
    let before = fx.state();
    std::fs::set_permissions(&spec, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&spec).is_ok() {
        // 권한을 무시하는 사용자(root)로 돌면 이 갈래를 만들 수 없다.
        std::fs::set_permissions(&spec, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    let outcome = fx.close_in_process(&|| false);
    std::fs::set_permissions(&spec, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(outcome.engine_text().contains("Permission denied") || outcome.engine_text().contains("OS 오류"), "{}", outcome.engine_text());
    assert_same_state(&before, &fx.state());
}

// ── D `.git` 없는 대여 슬롯 ─────────────────────────────────────────────

/// 실측 `nogit_work`·`nogit_int`·D3: 고른 작업 트리나 통합 트리가 `.git` 없는 대여 슬롯이면 그 폴더에서 git 을 부르지 않고 엔진 오류로
/// 멈춘다(위 PM 홈 저장소로 올라가지 않는다). 상태는 그대로다.
#[test]
fn a_leased_slot_without_git_is_an_engine_error_with_no_git_there() {
    for which in ["work", "integration"] {
        let fx = Fx::new(&format!("nogit-{which}"));
        let folder = if which == "work" { fx.work.clone() } else { fx.integration.clone() };
        std::fs::remove_file(folder.join(".git")).unwrap();
        let before = fx.state_without_git_of(&folder);
        let probe = Probe::new(&fx.env, Vec::new());
        let outcome = fx.close_with(&probe, false, &|| false);
        let text = outcome.engine_text();
        let slot = if which == "work" { WORK_SLOT } else { INTEGRATION_SLOT };
        assert!(text.contains(slot) && text.contains(".git"), "{which}: {text}");
        assert_eq!(probe.calls_under(&folder), 0, "{which}: {:?}", probe.calls.borrow());
        assert_same_state(&before, &fx.state_without_git_of(&folder));
    }
}

// ── F Ctrl+C ────────────────────────────────────────────────────────────

/// 깃발이 선 자리마다 130 과 멈춤 글이고, 재배치 진행 중과 index 잠금이 남지 않는다. 다시 부르면 끝까지 간다.
#[test]
fn ctrl_c_stops_at_step_boundaries_with_130() {
    let rebased = |fx: &Fx| fx.git_code(&fx.work, &["merge-base", "--is-ancestor", INTEGRATION, CLUSTER_BRANCH]) == 0;
    let cases: [(&str, &dyn Fn(&Fx) -> bool); 2] = [("before-first", &|_| true), ("before-tests", &rebased)];
    for (name, raised) in cases {
        let fx = Fx::new(&format!("ctrlc-{name}"));
        fx.counted("");
        let before = fx.state();
        let outcome = fx.close_in_process(&|| raised(&fx));
        assert_eq!(outcome.exit(), Exit::Interrupted, "{name}\n{}\n{}", outcome.out, outcome.err);
        assert!(outcome.err.ends_with("멈춤: Ctrl+C 로 멈췄다. 같은 명령을 다시 부르면 멈춘 데서 이어 간다\n"), "{name}: {}", outcome.err);
        if name == "before-first" {
            assert_same_state(&before, &fx.state());
        }
        assert!(fx.in_progress_markers().is_empty(), "{name}");
        rerun_completes(&fx);
        assert_eq!(fx.runs(), 1, "{name}: 끝난 시험을 다시 돌렸다");
    }
}

/// 시험이 도는 동안 깃발이 서면 시험이 실패로 끝나도 실패로 적지 않고 130 이다.
#[test]
fn ctrl_c_during_the_tests_records_nothing() {
    let fx = Fx::new("ctrlc-fail");
    fx.counted(" && exit 3");
    let outcome = fx.close_in_process(&|| fx.runs() > 0);
    assert_eq!(outcome.exit(), Exit::Interrupted, "{}\n{}", outcome.out, outcome.err);
    assert!(!under(&fx.root, ".project_manager/.local/regression.jsonl").exists());
    assert_eq!((fx.status_of("T-0007"), fx.status_of("T-0008")), ("claimed", "claimed"));
}

/// 막혔거나 실패했을 때 깃발이 서 있으면 그 글을 낸 뒤 130 이다.
#[test]
fn ctrl_c_during_a_refusal_still_exits_130() {
    let fx = Fx::new("ctrlc-refuse");
    fx.ticket("T-0008", "claimed", &["src/b.py"], false, "");
    fx.commit_board("open dod");
    // 잠금을 얻은 뒤에 선다.
    let holder = under(&fx.root, ".project_manager/.local/slot-locks/code_1.by");
    let outcome = fx.close_in_process(&|| holder.exists());
    assert_eq!(outcome.exit(), Exit::Interrupted, "{}\n{}", outcome.out, outcome.err);
    assert!(outcome.err.contains("완료 조건(DoD) 미마감 — T-0008 (1건)"), "{}", outcome.err);
}

// ── G dry-run ──────────────────────────────────────────────────────────

/// dry-run 은 할 일만 보이고 아무것도 바꾸지 않는다. 시험은 돌리지 않고 기록만 보인다.
#[test]
fn dry_run_shows_the_plan_and_changes_nothing() {
    let fx = Fx::new("dry");
    let before = fx.state();
    let run = fx.pm(&[&CLOSE[..], &["--dry"]].concat());
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    for line in [
        "[dry-run] work/code_1 의 task/rc 를 t1 에 합친다\n",
        "\n[dry-run] 지금 내용의 시험 기록: 기록 없음: `exit 0`\n",
        "] finish | [[T-0007]] — 종결 대상 하나 (task:t1)\n",
    ] {
        assert!(run.out.contains(line), "{line}\n{}", run.out);
    }
    assert_same_state(&before, &fx.state());
}

// ── 선언 경로와 저장소 귀속 (test_ticket_finish_diff_attribution, test_command_card_usability) ──

/// 작업 트리를 홈 밖 폴더로 옮기고 슬롯 자리에 그 폴더를 가리키는 링크를 둔다.
#[cfg(unix)]
fn symlinked_slot(tag: &str) -> Fx {
    let fx = Fx::new(tag);
    let outside = fx.tmp.0.join("outside-slot");
    fx.git(&fx.bare, &["worktree", "move", fx.work.to_str().unwrap(), outside.to_str().unwrap()]);
    std::os::unix::fs::symlink(&outside, &fx.work).unwrap();
    fx
}

/// Python `symlinked_slot_keeps_measurement_and_stage_on_one_tree`: 슬롯이 홈 밖을 가리키는 링크여도 측정·stage·커밋이 그 코드 트리
/// 하나에서 돈다.
#[cfg(unix)]
#[test]
fn symlinked_slot_keeps_measurement_and_stage_on_one_tree() {
    let fx = symlinked_slot("symlink");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(fx.head_paths(&fx.work, "HEAD"), ["src/b.py"]);
    assert_eq!(fx.head_paths(&fx.root, "HEAD"), [".project_manager/board", ".project_manager/wiki/log/current.md"]);
}

/// Python `t0959_direct_cluster_close_is_refused_then_finish_closes`: 묶음의 티켓을 board 완료로 직접 부르면 종결 밖이라 거절되고, 이어
/// `pm finish` 가 닫는다.
#[test]
fn t0959_direct_cluster_close_is_refused_then_finish_closes() {
    let fx = Fx::new("direct");
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &fx.tmp);
    cmd.arg("--home").arg(&fx.root).args(["board", "complete", "T-0007", "--tests-pass", "--task", TASK]).current_dir(&fx.root);
    let output = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{err}");
    assert!(err.contains("활성 cluster 멤버는 direct complete할 수 없다"), "{err}");
    assert_eq!(fx.status_of("T-0007"), "claimed");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_side_effects_once(&fx);
}

/// Python `t0930_rebound_finish`: 연결이 없어 멈춘 묶음을 새 묶음 기록으로 다시 연결하면(멤버·브랜치를 옮김) 그 묶음으로 끝까지 닫고,
/// 새 기록의 두 브랜치 선언은 그대로다.
#[test]
fn t0930_rebound_finish() {
    let fx = Fx::new("rebound");
    fx.cluster_record(&["T-0007", "T-0008"], Some(INTEGRATION), None, "open");
    fx.commit_board("unbound");
    assert_eq!(fx.close().code, 1);
    fx.cluster_record(&[], Some(INTEGRATION), Some(CLUSTER_BRANCH), "open");
    write(
        &fx.tickets().join("clusters").join("C-rebound.md"),
        "---\nid: C-rebound\ntickets:\n- T-0007\n- T-0008\nbase_branch: t1\nbranch: task/rebound\nstatus: open\n---\n",
    );
    for ticket in ["T-0007", "T-0008"] {
        let spec = fx.spec(ticket);
        write(&spec, &std::fs::read_to_string(&spec).unwrap().replace("cluster: C-rc", "cluster: C-rebound"));
    }
    fx.commit_board("rebound");
    fx.git(&fx.work, &["checkout", "-q", "-b", "task/rebound"]);
    let run = fx.pm(&["--cluster", "C-rebound", "--task", TASK, "--why", "까닭"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let record = std::fs::read_to_string(fx.tickets().join("clusters").join("C-rebound.md")).unwrap();
    assert!(record.contains("base_branch: t1\n") && record.contains("branch: task/rebound\n") && record.contains("status: closed\n"), "{record}");
    assert_eq!(fx.git(&fx.integration, &["log", "-1", "--format=%s"]), "C-rebound merge — rebound\n");
}

/// 고칠 파일이 없다고 적은 티켓이 있는 묶음도 종결된다.
#[test]
fn a_ticket_that_changes_no_files_closes() {
    let fx = Fx::new("nofiles");
    fx.ticket("T-0008", "claimed", &["none"], true, "");
    fx.commit_board("no files");
    rerun_completes(&fx);
}

// ── 완료 기록의 입력 ────────────────────────────────────────────────────

/// UTF-8 이 아닌 바이트가 든 log 도 있던 글을 그대로 두고 뒤에 적는다.
#[test]
fn a_log_with_odd_bytes_keeps_them() {
    let fx = Fx::new("badlog");
    let log = under(&fx.root, ".project_manager/wiki/log/current.md");
    std::fs::write(&log, b"# \xff\xfe log\n").unwrap();
    let outcome = fx.close_in_process(&|| false);
    assert_eq!(outcome.exit(), Exit::Success);
    let written = std::fs::read(&log).unwrap();
    assert!(written.starts_with(b"# \xff\xfe log\n") && String::from_utf8_lossy(&written).contains("[[T-0008]]"));
}


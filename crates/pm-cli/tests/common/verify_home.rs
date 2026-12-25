//! 회귀·라이브 시험 명령 시험의 틀 — 검증 값이 있는 임시 PM 홈과 가짜 검증 명령.
//!
//! - 홈 뿌리는 git 저장소(원격 없음)라 PM 홈 자기 행(`proj`, git 칸 = 홈 절대 경로)이 검증 대상이다.
//! - 슬롯 `work/app_1` 은 커밋 하나인 git 이고 task `t1` 이 대여한다(저장소 `app`).
//! - 가짜 검증 명령은 임시 폴더의 셸 스크립트다(Unix `#!/bin/sh`, Windows `.cmd`). 실제 cargo·pytest 는 띄우지 않는다.
#![allow(dead_code)]

use super::{git, Home, Run};
use std::path::{Path, PathBuf};

pub const TASK: &str = "t1";
pub const SLOT: &str = "work/app_1";
const AREAS_HEADER: &str =
    "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";

/// 글을 JSON 글 값(따옴표 포함)으로 — 기록 JSON 을 고쳐 쓸 때 경로를 찾는 꼴.
pub fn json_str(text: &str) -> String {
    pm_pycompat::pyjson::dumps_str(text)
}

/// 마디로 다시 이어 OS 구분자로 맞춘 경로(엔진은 `root / slot` 꼴로 표시한다 — Windows 에서 `root\work/x` 가 아니라 `root\work\x`).
pub fn native(path: PathBuf) -> PathBuf {
    path.components().collect()
}

/// 가짜 검증 명령의 종류.
#[derive(Clone, Copy)]
pub enum Fake {
    /// rc 0.
    Pass,
    /// rc 3.
    Fail,
    /// 작업 폴더에 빈 커밋을 하나 더하고 rc 0(실행 중 HEAD 바뀜).
    Commit,
    /// 파일 `during-run.txt` 를 커밋하고 rc 0.
    CommitFile,
    /// 결과 줄 하나(`PM_QA_PLATFORM`·`PM_QA_EXPECTED_HEAD` 를 그대로 되돌림, collected 3)와 rc 0.
    Platform,
    /// 결과 줄 하나, collected 0.
    PlatformEmpty,
    /// 결과 줄 둘.
    PlatformTwice,
    /// 깨진 결과 줄.
    PlatformBroken,
    /// 중복 키 결과 줄.
    PlatformDuplicate,
    /// 표준 출력에 `out-line`, 표준 오류에 `err-line` 을 쓰고 rc 0.
    Echo,
}

impl Fake {
    fn name(self) -> &'static str {
        match self {
            Fake::Pass => "pass",
            Fake::Fail => "fail",
            Fake::Commit => "commit",
            Fake::CommitFile => "commit-file",
            Fake::Platform => "platform",
            Fake::PlatformEmpty => "platform-empty",
            Fake::PlatformTwice => "platform-twice",
            Fake::PlatformBroken => "platform-broken",
            Fake::PlatformDuplicate => "platform-duplicate",
            Fake::Echo => "echo",
        }
    }

    #[cfg(unix)]
    fn body(self) -> String {
        let marker = |collected: &str| {
            format!(
                "printf 'PM_QA_RESULT_V1={{\"platform\": \"%s\", \"head\": \"%s\", \"status\": \"pass\", \"collected\": {collected}}}\\n' \"$PM_QA_PLATFORM\" \"$PM_QA_EXPECTED_HEAD\""
            )
        };
        match self {
            Fake::Pass => "exit 0".into(),
            Fake::Fail => "exit 3".into(),
            Fake::Commit => "git commit -q --allow-empty -m during-run\nexit 0".into(),
            Fake::CommitFile => "echo x > during-run.txt\ngit add during-run.txt\ngit commit -q -m during-run\nexit 0".into(),
            Fake::Platform => marker("3"),
            Fake::PlatformEmpty => marker("0"),
            Fake::PlatformTwice => format!("{}\n{}", marker("3"), marker("3")),
            Fake::PlatformBroken => "echo 'PM_QA_RESULT_V1={broken'".into(),
            Fake::PlatformDuplicate => "printf 'PM_QA_RESULT_V1={\"platform\": \"a\", \"platform\": \"%s\", \"head\": \"%s\", \"status\": \"pass\", \"collected\": 3}\\n' \"$PM_QA_PLATFORM\" \"$PM_QA_EXPECTED_HEAD\"".into(),
            Fake::Echo => "echo out-line\necho err-line >&2".into(),
        }
    }

    #[cfg(windows)]
    fn body(self) -> String {
        let marker = |collected: &str| {
            format!("echo PM_QA_RESULT_V1={{\"platform\": \"%PM_QA_PLATFORM%\", \"head\": \"%PM_QA_EXPECTED_HEAD%\", \"status\": \"pass\", \"collected\": {collected}}}")
        };
        match self {
            Fake::Pass => "exit /b 0".into(),
            Fake::Fail => "exit /b 3".into(),
            Fake::Commit => "git commit -q --allow-empty -m during-run\r\nexit /b 0".into(),
            Fake::CommitFile => "echo x> during-run.txt\r\ngit add during-run.txt\r\ngit commit -q -m during-run\r\nexit /b 0".into(),
            Fake::Platform => marker("3"),
            Fake::PlatformEmpty => marker("0"),
            Fake::PlatformTwice => format!("{}\r\n{}", marker("3"), marker("3")),
            Fake::PlatformBroken => "echo PM_QA_RESULT_V1={broken".into(),
            Fake::PlatformDuplicate => "echo PM_QA_RESULT_V1={\"platform\": \"a\", \"platform\": \"%PM_QA_PLATFORM%\", \"head\": \"%PM_QA_EXPECTED_HEAD%\", \"status\": \"pass\", \"collected\": 3}".into(),
            Fake::Echo => "echo out-line\r\n>&2 echo err-line".into(),
        }
    }
}

/// 몇 번 돌았는지 세는 가짜 명령. `fail` 을 켜면 3 으로 끝난다.
pub struct Counted {
    pub command: String,
    runs: PathBuf,
    failing: PathBuf,
}

impl Counted {
    pub fn runs(&self) -> usize {
        std::fs::read_to_string(&self.runs).unwrap_or_default().lines().count()
    }

    pub fn fail(&self, on: bool) {
        if on { std::fs::write(&self.failing, "").unwrap() } else { std::fs::remove_file(&self.failing).unwrap() }
    }
}

/// 폴더 `tmp` 에 `Counted` 명령 `name` 을 쓴다.
pub fn counted(tmp: &Path, name: &str) -> Counted {
    let folder = tmp.join("fake");
    std::fs::create_dir_all(&folder).unwrap();
    let (runs, failing) = (folder.join(format!("{name}.runs")), folder.join(format!("{name}.fail")));
    #[cfg(unix)]
    let path = {
        let path = folder.join(name);
        super::fake_exec::write_executable(&path, &format!("#!/bin/sh\necho run >> '{}'\n[ -e '{}' ] && exit 3\nexit 0\n", runs.display(), failing.display()));
        path
    };
    #[cfg(windows)]
    let path = {
        let path = folder.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\necho run>> \"{}\"\r\nif exist \"{}\" exit /b 3\r\nexit /b 0\r\n", runs.display(), failing.display())).unwrap();
        path
    };
    Counted { command: path.to_str().unwrap().to_string(), runs, failing }
}

/// 검증 값을 갖춘 홈.
pub struct VerifyHome {
    pub home: Home,
    pub slot: PathBuf,
}

impl VerifyHome {
    /// 홈 뿌리 git, 슬롯 `work/app_1`(task t1), areas.md 두 행(`proj` 홈 자기 행, `app` 슬롯 저장소). 검증 값은 둘 다 `fake`.
    pub fn new(tag: &str, fake: Fake) -> VerifyHome {
        let home = Home::empty(tag, None);
        git(&home.tmp, &home.root, &["init", "-q"]);
        git(&home.tmp, &home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(home.root.join(".gitignore"), "work/\n.project_manager/.local/\n").unwrap();
        git(&home.tmp, &home.root, &["add", "-A"]);
        git(&home.tmp, &home.root, &["commit", "-qm", "home"]);
        let slot = native(home.product_slot("app", 1, TASK));
        let made = VerifyHome { home, slot };
        let command = made.fake(fake);
        made.areas(Some(&command), Some(&command));
        made
    }

    /// 슬롯 `work/<repo>_<number>` 을 task 대여로 더하고 OS 구분자 경로를 돌려준다.
    pub fn add_slot(&self, repo: &str, number: u32, task: &str) -> PathBuf {
        native(self.home.product_slot(repo, number, task))
    }

    /// 가짜 명령 스크립트를 쓰고 명령 글(절대 경로)을 돌려준다.
    pub fn fake(&self, fake: Fake) -> String {
        let folder = self.home.tmp.0.join("fake");
        std::fs::create_dir_all(&folder).unwrap();
        #[cfg(unix)]
        let path = {
            let path = folder.join(fake.name());
            super::fake_exec::write_executable(&path, &format!("#!/bin/sh\n{}\n", fake.body()));
            path
        };
        #[cfg(windows)]
        let path = {
            let path = folder.join(format!("{}.cmd", fake.name()));
            std::fs::write(&path, format!("@echo off\r\n{}\r\n", fake.body())).unwrap();
            path
        };
        path.to_str().unwrap().to_string()
    }

    /// areas.md 를 다시 쓴다 — `proj`(홈) 행과 `app` 행의 verify 칸(None 이면 빈 칸).
    pub fn areas(&self, home_verify: Option<&str>, app_verify: Option<&str>) {
        let cell = |verify: Option<&str>| verify.map(|v| if v == "none" { "none".to_string() } else { format!("command: {v}") }).unwrap_or_default();
        let body = format!(
            "| proj |  | {} | {} | me | main |  | me |\n| app |  | https://example.invalid/me/app.git | {} | me | main |  | me |\n",
            self.home.root.display(),
            cell(home_verify),
            cell(app_verify)
        );
        std::fs::write(self.home.pm_dir().join("areas.md"), format!("{AREAS_HEADER}{body}")).unwrap();
    }

    /// 대여 기록 전체를 쓴다. 글 안의 역슬래시(Windows 경로의 가짜 명령)는 JSON 글자로 겹쳐 쓴다(시험 JSON 에는 일부러 쓴
    /// 역슬래시 이스케이프가 없다).
    pub fn leases(&self, json: &str) {
        self.home.write_leases(&json.replace('\\', "\\\\"));
    }

    pub fn local(&self) -> PathBuf {
        self.home.pm_dir().join(".local")
    }

    /// `.local/<name>` 의 JSON 글(없으면 None).
    pub fn record(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.local().join(name)).ok()
    }

    pub fn head(&self, tree: &Path) -> String {
        git(&self.home.tmp, tree, &["rev-parse", "HEAD"]).trim().to_string()
    }

    pub fn commit(&self, tree: &Path) {
        git(&self.home.tmp, tree, &["commit", "-q", "--allow-empty", "-m", "next"]);
    }

    pub fn pm(&self, args: &[&str]) -> Run {
        self.home.pm(args)
    }

    /// 실행 홈 local.conf 에 줄을 더한다.
    pub fn conf(&self, line: &str) {
        let path = self.home.pm_dir().join("local.conf");
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str(line);
        text.push('\n');
        std::fs::write(path, text).unwrap();
    }

    /// 이 PC 의 시험 기록 줄들.
    pub fn rows(&self) -> Vec<pm_core::regression_rules::TestRow> {
        pm_infra::regression_store::read_rows(&self.home.engine_home()).unwrap()
    }

    /// 슬롯 `work/app_1` 을 맡은 세션들을 등록한다. (이름, 하네스 세션 번호, 허락한 시각).
    pub fn sessions(&self, rows: &[(&str, &str, Option<&str>)]) {
        let rows: Vec<String> = rows
            .iter()
            .zip(1..)
            .map(|((name, session, approved), id)| {
                let approved = approved.map_or("null".to_string(), json_str);
                let work = if *name == "pm" { String::new() } else {
                    format!(r#"{{"message": 1, "ticket": "T-0001", "cluster": null, "doc": null, "role": "{name}", "module": null, "covers": [], "slot": "{SLOT}", "round": null, "approved": {approved}, "commits": [], "since": "t", "notice": null}}"#)
                };
                format!(r#"{{"id": {id}, "name": "{name}", "formerly": [], "task": "{TASK}", "harness": "claude", "session": "{session}", "opened_by": "pm", "model": null, "reasoning": null, "permission": null, "work": [{work}], "forked_from": null, "mail_to": 0, "read_to": 0, "woke_to": 0, "joined": "t"}}"#)
            })
            .collect();
        self.leases(&format!(
            r#"{{"leases": [{{"slot": "{SLOT}", "repo": "app", "session": "{TASK}", "state": "leased", "role": "work"}}], "tasks": [{{"name": "{TASK}"}}], "sessions": [{}]}}"#,
            rows.join(", ")
        ));
    }

    /// 세션 `session` 의 도구 명령으로 부른다.
    pub fn pm_in(&self, session: &str, args: &[&str]) -> Run {
        self.home.pm_env(args, &[("CLAUDE_CODE_SESSION_ID", session)])
    }

    pub fn counted(&self, name: &str) -> Counted {
        counted(&self.home.tmp.0, name)
    }

    /// PM 홈 local.conf 에 플랫폼 선언을 쓴다.
    pub fn platforms(&self, cells: &[(&str, &str)]) {
        let names: Vec<&str> = cells.iter().map(|(name, _)| *name).collect();
        let mut text = format!("qa.platforms={}\n", names.join(","));
        for (name, command) in cells {
            text.push_str(&format!("test.{name}.cmd={command}\n"));
        }
        self.conf(text.trim_end());
    }
}

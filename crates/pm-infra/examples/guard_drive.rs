//! Rust 판 도구 호출 가드 구동기 (Python 쪽은 `tools/twoway/guard_drive.py`, 출력이 같다. T-1144 설계 10.4절).
//!
//! 사용: guard_drive --home <홈 뿌리> --cases <사례 파일> --out <결과 파일>
//!
//! 사례 파일(`gen_guard_cases.py`)을 차례로 돌린다. 판정 사례마다 `{"id", "result"}`(판정 JSON 이나 허용 목록), `{"id",
//! "rejected"}`(허용 기록 거절 글), `{"id", "error"}`(엔진 오류) 가운데 하나와 허용 기록·세션 기록 폴더의 파일 이름과 내용
//! (`"files"`)을 JSON 한 줄로 쓴다. 상태 단계는 줄을 쓰지 않는다. 경로는 가리지 않는다(대조 장치가 기록 이름을 확인한 뒤
//! 가린다).

use pm_core::exit::EngineError;
use pm_core::git_policy::GRANT_DIR_NAME;
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::guard::{judge_git_check_command, judge_tool_input, record_git_grants, GrantError, GuardSite, Os, ShellName};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at};
use pm_infra::user_home::SystemPasswd;
use pm_pycompat::pyjson::{dumps, dumps_ascii, loads, JValue, JsonLayout};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const ERROR_TEXT: &str = "엔진 오류";
const SESSION_CLAIMS: &str = "task-session-claims";

fn option_value(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap_or_else(|| panic!("{name} 가 없다"));
    args[at + 1].clone()
}

struct Drive {
    home: PathBuf,
    outside: PathBuf,
    local: PathBuf,
    original_leases: Vec<u8>,
}

impl Drive {
    fn cwd(&self, key: &str) -> PathBuf {
        match key {
            "home" => self.home.clone(),
            "slot" => self.home.join("work").join("code_1"),
            "shared" => self.home.join(".repos").join("code.git"),
            "worktree" => self.home.join("work").join("code_9"),
            "foreign" => self.outside.join("foreign"),
            "nonrepo" => self.outside.join("nonrepo"),
            other => panic!("모르는 실행 폴더: {other}"),
        }
    }

    fn grant_dir(&self) -> PathBuf {
        self.local.join(GRANT_DIR_NAME)
    }

    fn filled(&self, text: &str) -> String {
        text.replace("{SLOT}", &display(&self.cwd("slot")))
            .replace("{BARE}", &display(&self.cwd("shared")))
            .replace("{H}", &display(&self.home))
            .replace("{GRANTS}", GRANT_DIR_NAME)
    }

    fn filled_value(&self, value: &JValue) -> JValue {
        match value {
            JValue::Str(text) => JValue::Str(self.filled(text)),
            JValue::Arr(items) => JValue::Arr(items.iter().map(|item| self.filled_value(item)).collect()),
            JValue::Obj(pairs) => JValue::Obj(pairs.iter().map(|(key, item)| (self.filled(key), self.filled_value(item))).collect()),
            other => other.clone(),
        }
    }

    fn listing(&self) -> JValue {
        let mut found = Vec::new();
        for folder in [self.grant_dir(), self.local.join(SESSION_CLAIMS)] {
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            let mut names: Vec<String> = entries.map(|entry| entry.expect("폴더 항목").file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            let prefix = folder.file_name().expect("폴더 이름").to_string_lossy().into_owned();
            for name in names {
                let item = folder.join(&name);
                let content =
                    if item.is_file() { String::from_utf8_lossy(&std::fs::read(&item).expect("파일 읽기")).into_owned() } else { "<폴더>".into() };
                found.push((format!("{prefix}/{name}"), JValue::Str(content)));
            }
        }
        JValue::Obj(found)
    }

    fn reset(&self) {
        std::fs::write(self.local.join("worktree-leases.json"), &self.original_leases).expect("대여 기록 쓰기");
        for folder in [self.grant_dir(), self.local.join(SESSION_CLAIMS)] {
            if folder.exists() {
                std::fs::remove_dir_all(&folder).expect("폴더 지우기");
            }
        }
        let todo = self.local.join("tasks").join("t1").join("todo.json");
        if todo.exists() {
            std::fs::remove_file(todo).expect("할 일 지우기");
        }
    }

    fn rewrite_grants(&self, form: &str) {
        let mut names: Vec<PathBuf> = std::fs::read_dir(self.grant_dir()).expect("허용 기록 폴더").map(|entry| entry.expect("항목").path()).collect();
        names.sort();
        for item in names {
            let text = if form == "cwd_home" {
                let JValue::Obj(pairs) = loads(&std::fs::read_to_string(&item).expect("기록 읽기")).expect("기록 JSON") else { panic!("기록이 객체가 아니다") };
                let mut pairs: Vec<(String, JValue)> = pairs;
                match pairs.iter_mut().find(|(key, _)| key == "cwd") {
                    Some((_, value)) => *value = JValue::Str(display(&self.home)),
                    None => pairs.push(("cwd".into(), JValue::Str(display(&self.home)))),
                }
                dumps_ascii(&JValue::Obj(pairs), JsonLayout::OneLine) + "\n"
            } else {
                "not json\n".to_string()
            };
            std::fs::write(&item, text).expect("기록 쓰기");
        }
    }

    fn judge(&self, case: &JValue, env: &Env) -> Result<Result<JValue, String>, EngineError> {
        let git = RealGit::new(env)?;
        let out = Out::new(
            Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 },
            Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 },
        );
        let process_cwd = std::env::current_dir().map_err(|error| EngineError::new("OSError", error.to_string()))?;
        let ctx = Ctx { home: home_at(&self.home, None, None)?, cwd: &process_cwd, env, git: &git, out: &out, clock: &SystemClock };
        let text = |key: &str| case.get(key).and_then(JValue::as_str).unwrap_or_else(|| panic!("{key} 가 없다")).to_string();
        let flag = |key: &str| matches!(case.get(key), Some(JValue::Bool(true)));
        let cwd = self.cwd(&text("cwd"));
        let session = text("session");
        let passwd = SystemPasswd;
        let site = GuardSite { session: &session, cwd: &cwd, main_thread: flag("main_thread"), os: Os::CURRENT, passwd: &passwd };
        match text("kind").as_str() {
            "command" => {
                let shell = ShellName::parse(&text("shell")).expect("셸 이름");
                Ok(Ok(judge_git_check_command(&ctx, &site, &self.filled(&text("command")), shell, flag("grants"))?.to_json()))
            }
            "tool" => {
                let input = self.filled_value(case.get("input").expect("도구 입력"));
                Ok(Ok(judge_tool_input(&ctx, &site, &text("tool"), &input)?.to_json()))
            }
            _ => match record_git_grants(&ctx, &site, &text("prompt")) {
                Ok(granted) => Ok(Ok(JValue::Arr(granted.into_iter().map(JValue::Str).collect()))),
                Err(GrantError::Rejected(text)) => Ok(Err(text)),
                Err(GrantError::Engine(error)) => Err(error),
            },
        }
    }

    fn run(&self, case: &JValue) -> JValue {
        let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        if let Some(JValue::Obj(extra)) = case.get("env") {
            for (name, value) in extra {
                pairs.retain(|(existing, _)| existing != name.as_str());
                pairs.push((name.into(), value.as_str().expect("환경 값").into()));
            }
        }
        let env = Env::from_pairs(pairs);
        let mut row = vec![("id".to_string(), case.get("id").expect("사례 번호").clone())];
        match self.judge(case, &env) {
            Ok(Ok(result)) => row.push(("result".into(), result)),
            Ok(Err(text)) => row.push(("rejected".into(), JValue::Str(text))),
            Err(_) => row.push(("error".into(), JValue::Str(ERROR_TEXT.into()))),
        }
        row.push(("files".into(), self.listing()));
        JValue::Obj(row)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = PathBuf::from(option_value(&args, "--home")).canonicalize().expect("홈 뿌리");
    let home = PathBuf::from(display(&home).trim_start_matches(r"\\?\"));
    let outside = home.parent().expect("홈 부모").to_path_buf();
    let local = home.join(".project_manager").join(".local");
    let original_leases = std::fs::read(local.join("worktree-leases.json")).expect("대여 기록");
    let drive = Drive { home, outside, local, original_leases };
    let cases_text = std::fs::read_to_string(Path::new(&option_value(&args, "--cases"))).expect("사례 파일");
    let JValue::Arr(cases) = loads(&cases_text).expect("사례 JSON") else { panic!("사례 파일이 배열이 아니다") };
    let mut lines = String::new();
    for case in &cases {
        match case.get("kind").and_then(JValue::as_str).expect("사례 종류") {
            "reset" => drive.reset(),
            "rewrite_grants" => drive.rewrite_grants(case.get("form").and_then(JValue::as_str).expect("다시 쓰기 꼴")),
            "todo" => {
                let todo = drive.local.join("tasks").join("t1").join("todo.json");
                std::fs::create_dir_all(todo.parent().expect("할 일 폴더")).expect("할 일 폴더 만들기");
                std::fs::write(todo, case.get("text").and_then(JValue::as_str).expect("할 일 글")).expect("할 일 쓰기");
            }
            _ => {
                lines.push_str(&dumps(&drive.run(case), JsonLayout::OneLine));
                lines.push('\n');
            }
        }
    }
    std::fs::write(option_value(&args, "--out"), lines).expect("결과 파일");
}

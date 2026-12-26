//! `pm import`·`pm config add-harness`·`pm config apply` 프로세스 시험의 공통 틀(R6-05).
//!
//! - 임시 뿌리(`Tmp`) 안에 가짜 하네스 폴더(`fake-bin`: claude·codex·opencode·agy 와 git 하나)와 git 만 든 폴더(`git-bin`)를 둔다. PATH 는
//!   언제나 이 둘 가운데 하나다(Windows 는 `git-bin` 대신 Git 설치 뿌리의 `cmd` 폴더를 git 폴더로 쓴다)(시스템 폴더와 실제 하네스 폴더를 넣지 않는다). 가짜 하네스는 부르면 `calls` 파일에 이름과 인자를 적는다.
//!   하네스 설정 반영(R7-05)의 모델 한도 조회에는 프로토콜대로 답한다(claude `--autocompact` 조회, codex `app-server --stdio`, opencode
//!   `OPENCODE_DISABLE_PROJECT_CONFIG=1` 의 모델 목록). 그 밖의 부름은 97 로 끝난다(Python 판 측정의 가짜 하네스와 같은 코드). 조회의
//!   갈래는 가짜 폴더의 `<하네스>.mode` 파일로 고른다(`ctx_mode`). Codex 모델 캐시는 격리한 `CODEX_HOME` 에 둔다.
//! - `pm` 은 언제나 `--home <임시>` 를 받는다(`import` 는 받고 쓰지 않으므로 임시 뿌리). 홈 폴더 환경 변수도 임시 뿌리 안으로 돌린다.
//! - 막는 조건 시험은 `snapshot` 으로 대상 트리(`.git` 제외) 바이트가 그대로인지 본다.
#![allow(dead_code)]

use crate::common::{fake_exec::write_executable, git, hermetic, plain_path, Run, Tmp};
use std::path::{Path, PathBuf};

/// 가짜 하네스가 끝나는 코드(Python 판 측정과 같다).
pub const FAKE_HARNESS_CODE: i32 = 97;
pub const HARNESSES: [&str; 4] = ["claude", "opencode", "codex", "agy"];
pub const RECEIPT: &str = ".project_manager/install.json";
pub const MANIFEST: &str = ".project_manager/engine.manifest";
pub const CONF: &str = ".project_manager/local.conf";

pub struct Lab {
    pub tmp: Tmp,
    /// 가짜 하네스 넷과 git.
    pub fake_bin: PathBuf,
    /// git 만(Windows 는 Git 설치 뿌리의 `cmd` 폴더).
    pub git_bin: PathBuf,
    /// 가짜 하네스가 부름을 적는 파일.
    pub calls: PathBuf,
}

/// git 의 셸 스크립트 하위 명령(`git submodule`)이 PATH 에서 찾는 도구(Unix). 하네스는 없다.
#[cfg(unix)]
const GIT_SHELL_TOOLS: [&str; 12] = ["basename", "dirname", "sed", "uname", "tr", "cat", "cut", "wc", "mkdir", "rm", "expr", "grep"];

/// 부모 PATH 에서 git 실행 파일을 찾는다(시험 틀 준비용).
fn find_git() -> PathBuf {
    let names: &[&str] = if cfg!(windows) { &["git.exe", "git.cmd"] } else { &["git"] };
    for dir in std::env::split_paths(&std::env::var_os("PATH").expect("PATH")) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return plain_path(candidate.canonicalize().unwrap());
            }
        }
    }
    panic!("git 이 PATH 에 없다");
}

/// `dir` 에 git 을 둔다 — Unix 는 실제 git 으로 가는 링크, Windows 는 설치 뿌리의 `cmd` 폴더를 쓴다(그 폴더를 돌려준다. 실제 git 폴더만 PATH 에 두면 로컬 복제가 sh 를 찾지 못한다).
fn place_git(dir: &Path) -> PathBuf {
    let git_path = find_git();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&git_path, dir.join("git")).unwrap();
        for tool in GIT_SHELL_TOOLS {
            if let Some(found) = ["/usr/bin", "/bin"].iter().map(|base| Path::new(base).join(tool)).find(|path| path.is_file()) {
                std::os::unix::fs::symlink(found, dir.join(tool)).unwrap();
            }
        }
        dir.to_path_buf()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        crate::common::git_cmd_folder(git_path.parent().unwrap())
    }
}

/// 가짜 Codex 모델 캐시 행(창 272,000 · 최대 872,000 · 95% → C 258,400).
pub const CODEX_CACHE: &str = r#"{"models": [{"slug": "gpt-fixture", "context_window": 272000, "max_context_window": 872000, "effective_context_window_percent": 95}]}"#;
/// 가짜 opencode 모델 목록(출하 opencode.jsonc 의 `ollama/glm-5.3:cloud`, 창 200,000 − 출력 32,768 → C 167,232).
pub const OPENCODE_LISTING: &str = r#"{"data":[{"providerID":"ollama","id":"glm-5.3:cloud","variants":[],"limit":{"context":200000,"output":32768}}]}"#;
/// 가짜 claude 의 응답 줄(초기화). 창 조회는 `--autocompact auto` 면 1,000,000/967,000, 아니면 창/창 − 33,000.
const CLAUDE_INIT: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"ctx-init","response":{"account":{"apiProvider":"firstParty"}}}}"#;
const CLAUDE_REFUSE: &str = r#"{"type":"control_response","response":{"subtype":"error","request_id":"ctx-context","error":"no"}}"#;
const CODEX_LINES: [&str; 3] = [r#"{"id":1,"result":{"userAgent":"fake"}}"#, r#"{"id":2,"result":{"config":{"model":"gpt-fixture"}}}"#, r#"{"id":3,"result":{"data":[]}}"#];

/// 가짜 하네스 — 이름과 인자를 `calls` 에 적고, 모델 한도 조회면 답하고, 그 밖은 `code` 로 끝난다. 조회 갈래는 같은 폴더의
/// `<이름>.mode`(claude: exit·answer·garbage·refuse·hang·shift(확인 조회의 예약을 30,000 으로), codex: exit, opencode: 목록 파일
/// `opencode.listing` 이 없으면 rc 1).
pub fn write_fake_harness(dir: &Path, name: &str, calls: &Path, code: i32) {
    #[cfg(unix)]
    write_executable(&dir.join(name), &unix_fake(dir, name, calls, code));
    #[cfg(not(unix))]
    write_executable(&dir.join(format!("{name}.cmd")), &windows_fake(dir, name, calls, code));
    if name == "opencode" {
        std::fs::write(dir.join("opencode.listing"), OPENCODE_LISTING).unwrap();
    }
}

#[cfg(unix)]
fn unix_fake(dir: &Path, name: &str, calls: &Path, code: i32) -> String {
    let (dir, calls) = (dir.display(), calls.display());
    let head = format!("#!/bin/sh\necho {name} \"$@\" >> '{calls}'\nmode=$(cat '{dir}/{name}.mode' 2>/dev/null)\n");
    let body = match name {
        "claude" => format!(
            "auto=\"\"; prev=\"\"\nfor a in \"$@\"; do [ \"$prev\" = \"--autocompact\" ] && auto=\"$a\"; prev=\"$a\"; done\n[ -n \"$auto\" ] || exit {code}\n\
             if [ \"$auto\" = auto ]; then raw=1000000; thr=967000; else raw=$auto; thr=$((auto - 33000)); fi\n\
             [ \"$mode\" = shift ] && [ \"$auto\" != auto ] && thr=$((auto - 30000))\n\
             case \"$mode\" in\n  exit) exit 3 ;;\n  answer) printf '%s\\n' '{{\"type\":\"assistant\",\"message\":{{}}}}' ;;\n  garbage) printf '%s\\n' 'not json' ;;\n\
               hang) : > '{dir}/claude.hung'; exec cat > /dev/null ;;\nesac\nprintf '%s\\n' '{CLAUDE_INIT}'\n\
             if [ \"$mode\" = refuse ]; then printf '%s\\n' '{CLAUDE_REFUSE}'; else printf '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{{\"model\":\"claude-fixture\",\"rawMaxTokens\":%s,\"autoCompactThreshold\":%s}}}}}}\\n' \"$raw\" \"$thr\"; fi\n\
             cat > /dev/null\n"
        ),
        "codex" => format!(
            "[ \"$1 $2\" = \"app-server --stdio\" ] || exit {code}\n[ \"$mode\" = exit ] && exit 3\n{}\ncat > /dev/null\n",
            CODEX_LINES.iter().map(|line| format!("printf '%s\\n' '{line}'")).collect::<Vec<_>>().join("\n")
        ),
        "agy" => format!("exit {code}\n"),
        _ => format!(
            "[ \"$OPENCODE_DISABLE_PROJECT_CONFIG\" = 1 ] && [ \"$*\" = \"api GET /api/model --standalone\" ] || exit {code}\n\
             [ -f '{dir}/opencode.listing' ] || {{ echo boom >&2; exit 1; }}\ncat '{dir}/opencode.listing'\n"
        ),
    };
    head + &body
}

#[cfg(not(unix))]
fn windows_fake(dir: &Path, name: &str, calls: &Path, code: i32) -> String {
    let (dir, calls) = (dir.display(), calls.display());
    // 시험의 PATH 에는 시스템 폴더가 없다. 이름으로 부르면 찾지 못해, 입력이 닫히기를 기다리지 않고 답하자마자 끝난다.
    let wait = format!("\"{}\" \"^\" > nul", pm_infra::windows_system::system_dir().unwrap().join("findstr.exe").display());
    // 방향 바꾸기를 앞에 둔다 — `echo … >> 파일` 꼴은 줄 끝에 공백을 남겨 부름 기록이 Unix 와 달라진다.
    let head = format!("@echo off\r\n>>\"{calls}\" echo {name} %*\r\nset \"mode=\"\r\nif exist \"{dir}\\{name}.mode\" set /p mode=<\"{dir}\\{name}.mode\"\r\n");
    let body = match name {
        "claude" => format!(
            "set \"auto=\"\r\n:args\r\nif \"%~1%~2\"==\"\" goto done\r\nif \"%~1\"==\"--autocompact\" set \"auto=%~2\"\r\nshift\r\ngoto args\r\n:done\r\n\
             if \"%auto%\"==\"\" exit /b {code}\r\n\
             if \"%auto%\"==\"auto\" (set raw=1000000& set thr=967000) else (set /a raw=%auto% >nul & set /a thr=%auto%-33000 >nul)\r\n\
             if \"%mode%\"==\"shift\" if not \"%auto%\"==\"auto\" set /a thr=%auto%-30000 >nul\r\n\
             if \"%mode%\"==\"exit\" exit /b 3\r\nif \"%mode%\"==\"answer\" echo {{\"type\":\"assistant\",\"message\":{{}}}}\r\nif \"%mode%\"==\"garbage\" echo not json\r\n\
             if \"%mode%\"==\"hang\" (type nul > \"{dir}\\claude.hung\" & {wait} & exit /b 0)\r\n\
             echo {CLAUDE_INIT}\r\n\
             if \"%mode%\"==\"refuse\" (echo {CLAUDE_REFUSE}) else (echo {{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{{\"model\":\"claude-fixture\",\"rawMaxTokens\":%raw%,\"autoCompactThreshold\":%thr%}}}}}})\r\n\
             {wait}\r\n"
        ),
        "codex" => format!(
            "if not \"%1 %2\"==\"app-server --stdio\" exit /b {code}\r\nif \"%mode%\"==\"exit\" exit /b 3\r\n{}\r\n{wait}\r\n",
            CODEX_LINES.iter().map(|line| format!("echo {line}")).collect::<Vec<_>>().join("\r\n")
        ),
        "agy" => format!("exit /b {code}\r\n"),
        _ => format!(
            "if not \"%OPENCODE_DISABLE_PROJECT_CONFIG%\"==\"1\" exit /b {code}\r\nif not \"%*\"==\"api GET /api/model --standalone\" exit /b {code}\r\n\
             if not exist \"{dir}\\opencode.listing\" (echo boom 1>&2 & exit /b 1)\r\ntype \"{dir}\\opencode.listing\"\r\n"
        ),
    };
    head + &body
}

impl Lab {
    pub fn new(tag: &str) -> Lab {
        Lab::with_tmp(Tmp::new(tag))
    }

    /// 주어진 임시 뿌리에 만든 틀.
    pub fn with_tmp(tmp: Tmp) -> Lab {
        let fake_bin = tmp.0.join("fake-bin");
        let git_dir = tmp.0.join("git-bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        std::fs::create_dir_all(&git_dir).unwrap();
        let calls = tmp.0.join("calls");
        for name in HARNESSES {
            write_fake_harness(&fake_bin, name, &calls, FAKE_HARNESS_CODE);
        }
        let git_bin = place_git(&git_dir);
        #[cfg(unix)]
        place_git(&fake_bin);
        // 격리한 CODEX_HOME(`common::isolated_user_env`)의 모델 캐시 — 가짜 codex 조회의 모델 행.
        let cache = tmp.0.join(crate::common::ISOLATED_USER_HOME).join(".codex");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("models_cache.json"), CODEX_CACHE).unwrap();
        Lab { tmp, fake_bin, git_bin, calls }
    }

    pub fn root(&self) -> &Path {
        &self.tmp.0
    }

    /// 이 임시 뿌리 아래 경로.
    pub fn at(&self, name: &str) -> PathBuf {
        rel(&self.tmp.0, name)
    }

    /// 시험 설치 폴더(PATH 의 첫 폴더).
    fn install_dir(&self) -> PathBuf {
        crate::common::isolated_install_dir(&self.tmp.0)
    }

    /// 가짜 하네스 PATH(시험 설치 폴더 뒤, Windows 는 git 폴더를 뒤에 붙인다).
    pub fn fake_path(&self) -> std::ffi::OsString {
        std::env::join_paths([self.install_dir(), self.fake_bin.clone(), self.git_bin.clone()]).unwrap()
    }

    /// 시험 설치 폴더와 git 만 든 PATH.
    pub fn git_path(&self) -> std::ffi::OsString {
        std::env::join_paths([self.install_dir(), self.git_bin.clone()]).unwrap()
    }

    /// 하네스 몇 개만 든 PATH(그 하네스 가짜와 git).
    pub fn path_with(&self, harnesses: &[&str]) -> std::ffi::OsString {
        let dir = self.at(&format!("bin-{}", harnesses.join("-")));
        if !dir.exists() {
            std::fs::create_dir_all(&dir).unwrap();
            for name in harnesses {
                write_fake_harness(&dir, name, &self.calls, FAKE_HARNESS_CODE);
            }
        }
        std::env::join_paths([self.install_dir(), dir, self.git_bin.clone()]).unwrap()
    }

    /// `pm --home <home> <args…>` 를 `cwd` 에서 `path` 로 띄울 명령(표준 입력·출력은 부르는 쪽이 정한다).
    pub fn pm_command(&self, cwd: &Path, home: &Path, args: &[&str], path: &std::ffi::OsStr, env: &[(&str, &str)]) -> std::process::Command {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        let user_home = self.at("user-home");
        cmd.env("HOME", &user_home).env("USERPROFILE", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config"));
        cmd.env("PATH", path);
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd.arg("--home").arg(home).args(args).current_dir(cwd);
        cmd
    }

    /// `pm --home <home> <args…>` 를 `cwd` 에서 `path` 로 돌린다.
    pub fn pm_with(&self, cwd: &Path, home: &Path, args: &[&str], path: &std::ffi::OsStr, env: &[(&str, &str)]) -> Run {
        let output = self.pm_command(cwd, home, args, path, env).output().unwrap();
        Run {
            code: output.status.code().expect("종료 코드"),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// `pm import <args…>` — 임시 뿌리에서, 가짜 하네스 PATH 로.
    pub fn import(&self, args: &[&str]) -> Run {
        self.import_env(args, &[])
    }

    pub fn import_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut argv = vec!["import"];
        argv.extend_from_slice(args);
        self.pm_with(self.root(), self.root(), &argv, &self.fake_path(), env)
    }

    /// 홈에서 `pm --home <홈> <args…>`.
    pub fn pm(&self, home: &Path, args: &[&str]) -> Run {
        self.pm_with(home, home, args, &self.fake_path(), &[])
    }

    /// `--new <이름> --harness <h>` 로 설치하고 커밋한 홈.
    pub fn installed(&self, name: &str, harness: &str, extra: &[&str]) -> PathBuf {
        let home = self.at(name);
        let shown = home.display().to_string();
        let mut args = vec!["--new", shown.as_str(), "--harness", harness];
        args.extend_from_slice(extra);
        let run = self.import(&args);
        assert_eq!(run.code, 0, "설치 실패: {}\n{}", run.out, run.err);
        self.commit(&home);
        home
    }

    /// 빈 git 저장소.
    pub fn repo(&self, name: &str) -> PathBuf {
        let path = self.at(name);
        std::fs::create_dir_all(&path).unwrap();
        git(&self.tmp, &path, &["init", "-q"]);
        git(&self.tmp, &path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        path
    }

    pub fn commit(&self, dir: &Path) {
        git(&self.tmp, dir, &["add", "-A"]);
        git(&self.tmp, dir, &["commit", "-q", "--allow-empty", "-m", "x"]);
    }

    /// `git status --porcelain` 출력.
    pub fn status(&self, dir: &Path) -> String {
        git(&self.tmp, dir, &["status", "--porcelain"])
    }

    /// 가짜 폴더(`fake-bin`)의 그 하네스 조회 갈래를 고른다(빈 글이면 정상).
    pub fn ctx_mode(&self, harness: &str, mode: &str) {
        std::fs::write(self.fake_bin.join(format!("{harness}.mode")), mode).unwrap();
    }

    /// 가짜 하네스가 불린 줄들.
    pub fn harness_calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.calls).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default()
    }
}

/// `/` 로 적은 상대 경로를 마디마다 붙인다(Windows 기대 경로를 제품과 같게).
pub fn rel(dir: &Path, relpath: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    path.extend(relpath.split('/'));
    path
}

/// `text` 의 줄 끝을 `like` 의 줄 끝 표기(CRLF 가 있으면 CRLF)에 맞춘 글. 갱신은 대상의 줄 끝 표기를 지키므로, 낡은 내용을 심을 때
/// 표기까지 바꾸면 되돌아온 바이트가 표기만 달라진다(Windows 체크아웃).
pub fn matching_newlines(text: &str, like: &[u8]) -> String {
    if like.windows(2).any(|pair| pair == b"\r\n") { text.replace('\n', "\r\n") } else { text.to_string() }
}

pub fn read(dir: &Path, relpath: &str) -> String {
    std::fs::read_to_string(rel(dir, relpath)).unwrap_or_else(|error| panic!("{relpath}: {error}"))
}

pub fn write(dir: &Path, relpath: &str, text: &str) {
    let path = rel(dir, relpath);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// 큰 파일(1MiB 초과)은 바이트 대신 길이와 sha256 표식으로 둔다 — 같음 판정은 그대로이고, 단언이 실패할 때 실패 글이 파일 바이트를 모두
/// 찍어 수 GB 로 불지 않는다(설치된 홈의 실행 파일 사본).
pub fn file_mark(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.len() <= 1 << 20 {
        return bytes;
    }
    format!("<file {} bytes sha256 {}>", bytes.len(), pm_core::sha256::sha256_hex(&bytes)).into_bytes()
}

/// 대상 트리(`.git` 제외)의 경로와 바이트(링크는 `<link>` 와 링크 글, 폴더는 `<dir>`, 큰 파일은 `file_mark`).
pub fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let relpath = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if relpath == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).map(|target| target.display().to_string()).unwrap_or_default();
                found.push((relpath, format!("<link>{target}").into_bytes()));
            } else if meta.is_dir() {
                found.push((relpath, b"<dir>".to_vec()));
                walk(base, &path, found);
            } else {
                found.push((relpath, file_mark(std::fs::read(&path).unwrap())));
            }
        }
    }
    let mut found = Vec::new();
    if dir.exists() {
        walk(dir, dir, &mut found);
    }
    found.sort();
    found
}

/// 홈 manifest 의 추가 하네스 구획 경로들.
pub fn added_block_paths(home: &Path) -> Vec<String> {
    let text = read(home, MANIFEST);
    pm_core::manifest_rules::extract_added_harness_block(&text)
        .map(|block| {
            block
                .lines()
                .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
                .map(|line| line.split_whitespace().next().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// 설치 기록의 하네스 목록.
pub fn receipt_harnesses(home: &Path) -> Vec<String> {
    let text = read(home, RECEIPT);
    let value = pm_pycompat::pyjson::loads(&text).unwrap();
    let pm_pycompat::pyjson::JValue::Obj(entries) = value else { panic!("설치 기록 꼴") };
    let Some((_, pm_pycompat::pyjson::JValue::Arr(items))) = entries.into_iter().find(|(key, _)| key == "harnesses") else { panic!("harnesses") };
    items.into_iter().map(|item| match item {
        pm_pycompat::pyjson::JValue::Str(name) => name,
        other => panic!("{other:?}"),
    }).collect()
}

/// 설치 기록의 하네스 목록에서 하나를 뺀다(사용자가 파일을 손으로 고치는 꼴).
pub fn drop_harness(home: &Path, name: &str) {
    let text = read(home, RECEIPT);
    let line = format!("    \"{name}\"");
    let kept: Vec<&str> = text.lines().filter(|found| found.trim_end_matches(',') != line).collect();
    let joined = kept.join("\n") + "\n";
    write(home, RECEIPT, &joined.replace("\",\n  ]", "\"\n  ]"));
}

/// local.conf 의 키 값(마지막 줄).
pub fn conf_value(home: &Path, key: &str) -> Option<String> {
    read(home, CONF).lines().rev().find_map(|line| line.split_once('=').filter(|(name, _)| name.trim() == key).map(|(_, value)| value.trim().to_string()))
}

/// 남은 `{{TOKEN}}` 꼴 자리 표시(자유서술 TODO 표시 자리 제외).
pub fn operational_tokens(text: &str) -> Vec<String> {
    const OPERATIONAL: [&str; 3] = ["{{PROJECT_NAME}}", "{{DATE}}", "{{PROJECT_TAGLINE}}"];
    OPERATIONAL.iter().filter(|token| text.contains(*token)).map(|token| token.to_string()).collect()
}

/// `## 제목` 부터 첫 빈 줄(없으면 글 끝)까지를 `body` 로 바꾼다(본문 자리표시자 채우기).
fn replace_section(text: &str, heading: &str, body: &str) -> String {
    let start_mark = format!("## {heading}\n");
    let start = text.find(&start_mark).unwrap_or_else(|| panic!("티켓에 `## {heading}` 가 없다")) + start_mark.len();
    let end = text[start..].find("\n\n").map_or(text.len(), |at| start + at + 2);
    format!("{}{body}\n\n{}", &text[..start], &text[end..])
}

/// 승격 전 티켓의 본문 채우기(사람이 하는 일). `touches` 는 frontmatter 목록.
pub fn fill_ticket_file(path: &Path, touches: &[&str]) {
    let mut text = std::fs::read_to_string(path).unwrap();
    for (heading, body) in [("목표", "흐름 확인."), ("인터페이스", "없음."), ("결정", "없음."), ("참고", "- 없음")] {
        text = replace_section(&text, heading, body);
    }
    text = replace_section(&text, "완료 조건 (Definition of Done)", "- [ ] 흐름 확인");
    assert!(touches.is_empty() || text.contains("touches: []"), "{text}");
    // 발행할 때 적은 것은 그대로 둔다.
    let touches = if touches.is_empty() { &["none"][..] } else { touches };
    let listed: String = touches.iter().map(|item| format!("\n- {item}")).collect();
    text = text.replacen("touches: []", &format!("touches:{listed}"), 1);
    std::fs::write(path, text).unwrap();
}

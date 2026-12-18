//! 출하본 훅 명령 글(R7-09) — Codex `hooks.json` 의 POSIX `command` 를 `sh -c` 로, Claude `settings.json` 의 명령을 `sh -c` 와
//! `CLAUDE_PROJECT_DIR` 로 돌려 홈 찾기·인자·표준 입력·대체 응답을 본다(설계 경계 실측 5절 표 5). Windows `commandWindows` 는 PM 이
//! VM 에서 잰 글(W1·W2)과 글자 그대로 같은지를 `pm-infra` 의 `shipped_hooks` 시험이 본다. 이 파일의 실행 사례는 POSIX 셸이 있어야
//! 해서 Unix 에서만 돈다.
//!
//! 홈은 시스템 임시 폴더 아래에 만든다(위 폴더에 `.project_manager/install.json` 이 없음을 먼저 확인한다). 가짜 `pm` 은
//! `examples/hook_fake_pm.rs`, 실제 `pm` 은 이 슬롯에서 지은 실행 파일을 홈에 복사한 것이다. 하네스는 띄우지 않는다.
//!
//! 옮긴 Python 시험(바꿔 옮김): `test_codex_ctx_guard.py` 셋(`hooks_precompact_allows_compaction_through_one_entrypoint_and_json_stdout`,
//! `hooks_windows_commands_match_posix_nonblocking_checkpoint_contract`, `hooks_windows_commands_parse_and_execute_for_pre_and_postcompact_when_available`),
//! `test_codex_hook_dispatch.py` 셋(`pretooluse_wrapper_blocks_when_no_dispatcher_up_to_the_project_root`,
//! `pretooluse_wrapper_finds_the_dispatcher_from_a_session_subfolder`, `stale_dispatcher_generation_blocks_pretooluse_with_the_wrapper_envelope`)과
//! 다른 몫 일곱(`posix_hook_wrapper_*` 둘, `pretooluse_wrapper_blocks_without_python_or_dispatcher`,
//! `shipped_entrypoint_runs_the_registered_guard_for_a_spawn_payload`, `shipped_entrypoint_stays_quiet_on_normal_traffic`,
//! `shipped_posix_entrypoint_blocks_when_it_cannot_decide`, `shipped_windows_entrypoint_blocks_when_it_cannot_decide`).

#[cfg(unix)]
use crate::common;
#[cfg(unix)]
use crate::hook_support;

use pm_core::hook_rules::CODEX_ENTRYPOINT_EVENTS;
use pm_pycompat::pyjson::JValue;

const CODEX_HOOKS: &str = "templates/codex/.codex/hooks.json";
const CLAUDE_SETTINGS: &str = "templates/claude_code/.claude/settings.json";

/// 출하본 설정에서 (이벤트, 키) → 명령 글.
fn commands(key: &str, command_key: &str) -> Vec<(String, String)> {
    let document = pm_pycompat::pyjson::loads(&pm_infra::shipped::file(key).unwrap().text().unwrap()).unwrap();
    let Some(JValue::Obj(events)) = document.get("hooks") else { panic!("hooks") };
    let mut out = Vec::new();
    for (event, groups) in events {
        let JValue::Arr(groups) = groups else { panic!("{event}") };
        for group in groups {
            let Some(JValue::Arr(items)) = group.get("hooks") else { panic!("{event}") };
            for item in items {
                if let Some(command) = item.get(command_key).and_then(JValue::as_str) {
                    out.push((event.clone(), command.to_string()));
                }
            }
        }
    }
    out
}

#[test]
fn shipped_hook_commands_find_the_home_and_fall_back() {
    let codex = commands(CODEX_HOOKS, "command");
    let windows = commands(CODEX_HOOKS, "commandWindows");
    assert_eq!(codex.iter().map(|(event, _)| event.as_str()).collect::<Vec<_>>(), CODEX_ENTRYPOINT_EVENTS);
    for (event, command) in &windows {
        assert!(command.contains(&format!("'/.project_manager/bin/pm.exe') --home $d hook codex {event};")), "{event}");
    }
    assert_eq!(commands(CLAUDE_SETTINGS, "command").len(), 5);
    #[cfg(unix)]
    posix::run(&codex);
}

#[cfg(unix)]
mod posix {
    use super::common::{git, Tmp};
    use super::hook_support::{fake_pm_exe, place_binary, set_mode};
    use pm_pycompat::pyjson::{loads, JValue};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const INPUT: &[u8] = b"{\"x\":1}";
    const RECEIPT: &str = ".project_manager/install.json";
    const SESSION: &str = "S-main";
    const TASK: &str = "t1";
    const SLOT: &str = "work/code_1";
    const SHELL_PATH: &str = "/usr/bin:/bin";

    fn mkdir(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path).unwrap();
        path.to_path_buf()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// 홈 표지만 둔 홈(가짜 `pm` 은 따로 놓는다).
    fn marked(path: &Path) -> PathBuf {
        write(&path.join(".project_manager").join("install.json"), "{}");
        path.to_path_buf()
    }

    /// git 이 든 PATH 폴더(실제 `pm` 이 git 을 부른다).
    fn git_dir() -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).find(|folder| folder.join("git").is_file()).expect("git 이 PATH 에 없다")
    }

    struct Ran {
        code: i32,
        stdout: String,
    }

    /// `sh -c <글>` 을 `cwd` 에서 깨끗한 환경으로 돌린다. `PWD` 는 `logical` 이 있으면 그 값.
    fn sh(tmp: &Tmp, text: &str, cwd: &Path, logical: Option<&Path>, extra: &[(&str, &Path)]) -> Ran {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(text).current_dir(cwd).env_clear();
        cmd.env("PATH", format!("{}:{SHELL_PATH}", git_dir().display())).env("HOME", tmp.0.join("user-home")).env("TZ", "UTC");
        cmd.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CEILING_DIRECTORIES", tmp.ceiling());
        cmd.env("PWD", logical.unwrap_or(cwd));
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let _ = pipe.write_all(INPUT);
        drop(pipe);
        let output = child.wait_with_output().unwrap();
        Ran { code: output.status.code().expect("종료 코드"), stdout: String::from_utf8(output.stdout).unwrap() }
    }

    fn fallback(command: &str) -> String {
        let start = command.find("fallback='").unwrap() + "fallback='".len();
        let end = command[start..].find("'; d=").unwrap() + start;
        format!("{}\n", &command[start..end])
    }

    /// 가짜 `pm` 이 받은 인자(한 줄 JSON 출력에서).
    fn fake_args(stdout: &str) -> (Vec<String>, i128) {
        assert_eq!(stdout.matches('\n').count(), 1, "한 줄: {stdout:?}");
        let value = loads(stdout.trim_end()).unwrap_or_else(|error| panic!("{error:?}: {stdout:?}"));
        let Some(JValue::Arr(args)) = value.get("args") else { panic!("{stdout}") };
        let Some(JValue::Int(stdin)) = value.get("stdin") else { panic!("{stdout}") };
        (args.iter().map(|arg| arg.as_str().unwrap().to_string()).collect(), *stdin)
    }

    fn codex_args(home: &Path, event: &str) -> Vec<String> {
        ["--home", &home.display().to_string(), "hook", "codex", event].iter().map(|text| text.to_string()).collect()
    }

    pub fn run(codex: &[(String, String)]) {
        let tmp = Tmp::new_in(&std::env::temp_dir(), "hookcmd");
        let base = tmp.0.clone();
        // 위 폴더에 홈 표지가 있으면 '홈 없음' 사례가 바깥 홈의 실행 파일을 띄운다 — 그런 자리에서는 돌리지 않는다.
        for ancestor in base.ancestors() {
            assert!(!ancestor.join(RECEIPT).exists(), "시험 폴더 위에 홈 표지가 있다: {}", ancestor.display());
        }
        let fake = fake_pm_exe();
        let home = marked(&mkdir(&base.join("home a")));
        let home_bin = place_binary(&home, fake);
        let sub = mkdir(&home.join("sub dir").join("x"));
        let slot = mkdir(&home.join("work").join("slot_1"));
        write(&slot.join(".git"), "gitdir: /nowhere\n");
        let slot_sub = mkdir(&slot.join("sub dir"));
        let product = mkdir(&home.join("work").join("project_manager_1"));
        mkdir(&product.join(".project_manager").join("tools"));
        write(&product.join(".git"), "gitdir: /nowhere\n");
        let inner = marked(&mkdir(&home.join("work").join("inner")));
        let inner_sub = mkdir(&inner.join("deep"));
        let outside = mkdir(&base.join("nohome").join("deep"));
        let rc1 = marked(&mkdir(&base.join("rc1")));
        set_mode(&place_binary(&rc1, fake), "rc", "1");
        let silent = marked(&mkdir(&base.join("silent")));
        set_mode(&place_binary(&silent, fake), "silent", "");
        let noexec = marked(&mkdir(&base.join("noexec")));
        {
            use std::os::unix::fs::PermissionsExt;
            let binary = place_binary(&noexec, fake);
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let link = base.join("link");
        std::os::unix::fs::symlink(&sub, &link).unwrap();
        assert!(!Path::new("/.project_manager").exists(), "뿌리에 .project_manager 가 있다");

        // (사례, 현재 폴더, PWD, 기대: Some(홈) 은 그 홈의 pm, None 은 대체 응답)
        let cases: Vec<(&str, PathBuf, Option<PathBuf>, Option<PathBuf>)> = vec![
            ("홈 뿌리(공백 든 경로)", home.clone(), None, Some(home.clone())),
            ("홈 아래 폴더", sub.clone(), None, Some(home.clone())),
            ("슬롯 뿌리(.git 파일)", slot.clone(), None, Some(home.clone())),
            ("슬롯 아래 폴더", slot_sub.clone(), None, Some(home.clone())),
            ("제품 슬롯(표지 없음)", product.clone(), None, Some(home.clone())),
            ("링크가 든 현재 폴더(pwd -P)", sub.clone(), Some(link.clone()), Some(home.clone())),
            ("안쪽 홈(표지, pm 없음)", inner_sub.clone(), None, None),
            ("홈 밖 폴더(뿌리까지)", outside.clone(), None, None),
            ("pm 이 1 로 끝남", rc1.clone(), None, None),
            ("pm 이 0 이고 출력 없음", silent.clone(), None, None),
            ("pm 실행 권한 없음", noexec.clone(), None, None),
        ];
        let calls_before = std::fs::read_to_string(home_bin.with_extension("calls")).unwrap_or_default().lines().count();
        let mut home_calls = 0;
        for (event, command) in codex {
            for (name, cwd, logical, expected) in &cases {
                let ran = sh(&tmp, command, cwd, logical.as_deref(), &[]);
                assert_eq!(ran.code, 0, "{event} {name}");
                match expected {
                    Some(owner) => {
                        let (args, stdin) = fake_args(&ran.stdout);
                        assert_eq!(args, codex_args(owner, event), "{event} {name}");
                        assert_eq!(stdin, INPUT.len() as i128, "{event} {name}: 표준 입력을 그대로 넘긴다");
                        home_calls += 1;
                    }
                    None => assert_eq!(ran.stdout, fallback(command), "{event} {name}"),
                }
            }
        }
        let calls = std::fs::read_to_string(home_bin.with_extension("calls")).unwrap().lines().count();
        assert_eq!(calls - calls_before, home_calls, "바깥 홈의 pm 은 기대한 사례에서만 불렸다");
        assert!(!inner.join(".project_manager").join("bin").exists(), "안쪽 홈에는 실행 파일이 없다");
        assert_eq!(std::fs::read_to_string(rc1.join(".project_manager/bin/pm.calls")).unwrap().lines().count(), super::CODEX_ENTRYPOINT_EVENTS.len());

        // ── 막는 쪽은 PreToolUse 만: 대체 JSON 이 막는 응답, 나머지는 경고 ──
        for (event, command) in codex {
            let parsed = loads(fallback(command).trim_end()).unwrap();
            assert_eq!(parsed.get("decision").and_then(JValue::as_str).is_some(), event == "PreToolUse", "{event}");
        }

        // ── Claude 명령: CLAUDE_PROJECT_DIR(공백 든 경로)로 --home·이름이 그대로 넘어간다, 상태줄은 홈 뿌리의 상대경로 ──
        let claude = super::commands(super::CLAUDE_SETTINGS, "command");
        for (event, command) in &claude {
            let ran = sh(&tmp, command, &sub, None, &[("CLAUDE_PROJECT_DIR", &home)]);
            assert_eq!(ran.code, 0, "{event} {command}");
            let (args, stdin) = fake_args(&ran.stdout);
            let name = command.rsplit(' ').next().unwrap();
            assert_eq!(args, ["--home", &home.display().to_string(), "hook", "claude", name], "{event}");
            assert_eq!(stdin, INPUT.len() as i128);
        }
        let settings = loads(&pm_infra::shipped::file(super::CLAUDE_SETTINGS).unwrap().text().unwrap()).unwrap();
        let statusline = settings.get("statusLine").and_then(|line| line.get("command")).and_then(JValue::as_str).unwrap();
        let ran = sh(&tmp, statusline, &home, None, &[]);
        assert_eq!(fake_args(&ran.stdout).0, ["--home", ".", "hook", "claude", "statusline"]);
        let missing = sh(&tmp, &claude[0].1, &outside, None, &[("CLAUDE_PROJECT_DIR", &outside)]);
        assert_ne!(missing.code, 0, "Claude 명령은 실행 파일이 없으면 실패한다(가드 항목은 onFailure block)");

        // ── 실제 pm: 홈의 pm 이 답한 줄을 그대로, 판정 불가·비정상 종료는 막는 대체 응답 ──
        real(&tmp, codex);
    }

    /// 실제 `pm` 을 복사해 둔 홈(설치 기록, 대여 기록, 슬롯 git)에서 PreToolUse·PreCompact·PostCompact 명령 글을 돌린다.
    fn real(tmp: &Tmp, codex: &[(String, String)]) {
        let home = marked(&mkdir(&tmp.0.join("real home")));
        // 설치된 홈은 판 고정을 갖는다(없으면 훅 응답에 판 어긋남 경고가 실린다, T-1162).
        super::common::write_engine_pin(&home);
        write(&home.join(".project_manager/wiki/log/current.md"), "# log\n");
        write(
            &home.join(".project_manager/.local/worktree-leases.json"),
            &format!(
                r#"{{"leases": [{{"slot": "{SLOT}", "repo": "code", "session": "", "started": "", "state": "leased", "task": "{TASK}"}}], "tasks": [{{"name": "{TASK}", "session": "{SESSION}"}}]}}"#
            ),
        );
        let slot = mkdir(&SLOT.split('/').fold(home.clone(), |path, part| path.join(part)));
        git(tmp, &slot, &["init", "-q"]);
        place_binary(&home, Path::new(env!("CARGO_BIN_EXE_pm")));
        let command = |event: &str| codex.iter().find(|(name, _)| name == event).unwrap().1.clone();
        let run = |event: &str, input: &[u8], cwd: &Path| -> String {
            let mut cmd = Command::new("/bin/sh");
            cmd.arg("-c").arg(command(event)).current_dir(cwd).env_clear();
            cmd.env("PATH", format!("{}:{SHELL_PATH}", git_dir().display())).env("HOME", tmp.0.join("user-home")).env("TZ", "UTC");
            cmd.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CEILING_DIRECTORIES", tmp.ceiling());
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            let mut pipe = child.stdin.take().unwrap();
            let _ = pipe.write_all(input);
            drop(pipe);
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(0), "{event}: {}", String::from_utf8_lossy(&output.stderr));
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.matches('\n').count(), 1, "{event} 한 줄: {stdout:?}");
            stdout
        };
        let pre_tool = command("PreToolUse");
        // 일반 입력 `{}`: 홈의 pm 이 답한 한 줄(대체 응답이 아니다).
        let normal = run("PreToolUse", b"{}", &home);
        assert_ne!(normal, fallback(&pre_tool), "일반 입력은 pm 이 답한다");
        assert!(loads(normal.trim_end()).is_ok(), "{normal}");
        // 슬롯 파괴 명령: 막는 응답(pm 의 deny).
        let destroy = format!(
            r#"{{"session_id": "{SESSION}", "hook_event_name": "PreToolUse", "cwd": {}, "tool_name": "Bash", "tool_input": {{"command": {}}}}}"#,
            pm_pycompat::pyjson::dumps_str(&home.display().to_string()),
            pm_pycompat::pyjson::dumps_str(&format!("git -C '{}' branch -D main", slot.display()))
        );
        let denied = run("PreToolUse", destroy.as_bytes(), &home);
        assert_ne!(denied, fallback(&pre_tool));
        assert!(denied.starts_with(r#"{"decision":"block","reason":"[git-check/deny] "#), "{denied}");
        // 판정 불가 입력(JSON 아님): pm 이 0 아닌 종료나 빈 출력이면 막는 대체 응답, 0 이면 그 답.
        let broken = run("PreToolUse", b"{", &slot);
        let value = loads(broken.trim_end()).unwrap();
        assert!(value.get("decision").and_then(JValue::as_str) == Some("block") || value.get("hookSpecificOutput").is_some(), "{broken}");
        for event in ["PreCompact", "PostCompact"] {
            let line = run(event, format!(r#"{{"session_id": "{SESSION}", "hook_event_name": "{event}", "cwd": {}}}"#, pm_pycompat::pyjson::dumps_str(&home.display().to_string())).as_bytes(), &home);
            assert!(loads(line.trim_end()).is_ok(), "{event}: {line}");
        }
    }
}

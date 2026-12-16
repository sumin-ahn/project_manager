//! `pm board git-grant` 명령 시험 (Python `test_git_check_guard.py::test_board_cli_records_grants_and_consumes_them_with_grant_session` 의
//! 기록 몫, `test_machine_output_encoding.py::test_board_git_grant_hook_json_is_utf8`, T-1144 설계 표 5-1).
//!
//! 실제 실행 파일에 표준 입력을 파이프로 준다. 홈은 임시 폴더의 `.project_manager` 하나다(git·하네스를 띄우지 않는다).
use crate::common;

use common::{hermetic, Run, Tmp};
use pm_core::git_policy::GRANT_DIR_NAME;
use pm_core::sha256::sha256_hex;
use pm_pycompat::pyjson::dumps_str;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const MARK: &str = "git 허용:";

fn home(tmp: &Tmp) -> PathBuf {
    let home = tmp.0.join("H");
    std::fs::create_dir_all(home.join(".project_manager").join(".local")).unwrap();
    common::write_engine_pin(&home);
    std::fs::create_dir_all(home.join("work").join("code_1")).unwrap();
    home
}

fn grant(tmp: &Tmp, home: &Path, cwd: &Path, args: &[&str], stdin: &[u8]) -> Run {
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), tmp);
    cmd.arg("--home").arg(home).args(["board", "git-grant"]).args(args).current_dir(cwd).stdin(Stdio::piped());
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    // 인자 해석에서 멈추는 갈래(종료 코드 2)는 입력을 읽지 않고 끝나므로, 쓰기 전에 끝났으면 BrokenPipe 다. 결과는 아래 종료 코드·출력으로 본다.
    match child.stdin.take().unwrap().write_all(stdin) {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
        written => written.unwrap(),
    }
    let output = child.wait_with_output().unwrap();
    Run {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// 허용 기록 폴더의 (이름, 내용).
fn records(home: &Path) -> Vec<(String, String)> {
    let folder = home.join(".project_manager").join(".local").join(GRANT_DIR_NAME);
    let Ok(entries) = std::fs::read_dir(&folder) else { return Vec::new() };
    let mut found: Vec<(String, String)> = entries
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    found.sort();
    found
}

/// 기록 하나의 (이름, 내용) — 이름은 `json.dumps([세션, cwd, argv], ensure_ascii=False)` 의 sha256. 문자열은 JSON escape 한다
/// (Windows 경로의 역사선은 `\\`).
fn record(session: &str, cwd: &Path, argv: &[&str]) -> (String, String) {
    let quoted = |text: &str| dumps_str(text);
    let argv_json = format!("[{}]", argv.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(", "));
    let cwd = cwd.to_string_lossy();
    let key = format!("[{}, {}, {argv_json}]", quoted(session), quoted(&cwd));
    (
        format!("{}.json", sha256_hex(key.as_bytes())),
        format!("{{\"session\": {}, \"cwd\": {}, \"argv\": {argv_json}}}\n", quoted(session), quoted(&cwd)),
    )
}

fn clear(home: &Path) {
    let folder = home.join(".project_manager").join(".local").join(GRANT_DIR_NAME);
    if folder.exists() {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

/// 표 5-1 의 받는 행 — 한 줄, 두 줄(`shlex.join`), 허용 줄 없음·빈 입력, CRLF, 없는 폴더, 상대 폴더(프로세스 현재 폴더 기준).
#[test]
fn git_grant_records_each_line_and_prints_the_machine_line() {
    let tmp = Tmp::new("git-grant-ok");
    let home = home(&tmp);
    let slot = home.join("work").join("code_1");
    let slot_text = slot.to_string_lossy().into_owned();
    let session_args = ["--session", "S", "--cwd", slot_text.as_str()];

    let run = grant(&tmp, &home, &home, &session_args, format!("{MARK} git branch -D main\n").as_bytes());
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (0, "{\"granted\": [\"git branch -D main\"]}\n", ""));
    assert_eq!(records(&home), [record("S", &slot, &["git", "branch", "-D", "main"])]);
    clear(&home);

    let two = format!("a\n{MARK} git reset --hard HEAD~1\n{MARK} git stash drop\n");
    let run = grant(&tmp, &home, &home, &session_args, two.as_bytes());
    assert_eq!((run.code, run.out.as_str()), (0, "{\"granted\": [\"git reset --hard 'HEAD~1'\", \"git stash drop\"]}\n"));
    let mut expected = vec![record("S", &slot, &["git", "reset", "--hard", "HEAD~1"]), record("S", &slot, &["git", "stash", "drop"])];
    expected.sort();
    assert_eq!(records(&home), expected);
    clear(&home);

    for stdin in [&"그냥 글\n".as_bytes()[..], b""] {
        let run = grant(&tmp, &home, &home, &session_args, stdin);
        assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (0, "{\"granted\": []}\n", ""));
        assert!(records(&home).is_empty());
    }

    let run = grant(&tmp, &home, &home, &session_args, format!("{MARK} git branch -D main\r\n").as_bytes());
    assert_eq!((run.code, run.out.as_str()), (0, "{\"granted\": [\"git branch -D main\"]}\n"));
    assert_eq!(records(&home), [record("S", &slot, &["git", "branch", "-D", "main"])]);
    clear(&home);

    let missing = tmp.0.join("nope");
    let missing_text = missing.to_string_lossy().into_owned();
    let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", &missing_text], format!("{MARK} git branch -D main\n").as_bytes());
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(records(&home), [record("S", &missing, &["git", "branch", "-D", "main"])]);
    clear(&home);

    let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", "work/code_1"], format!("{MARK} git branch -D main\n").as_bytes());
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(records(&home), [record("S", &slot, &["git", "branch", "-D", "main"])]);
}

/// 표 5-1 의 거절 행 — 형식 틀림·빈 세션은 `[중단]` 과 종료 코드 1 이고 아무것도 쓰지 않는다(앞 줄이 맞아도). `--cwd` 없음은
/// 해석 오류 2.
#[test]
fn git_grant_refusals_write_nothing() {
    let tmp = Tmp::new("git-grant-refused");
    let home = home(&tmp);
    let slot = home.join("work").join("code_1").to_string_lossy().into_owned();
    let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", &slot], format!("{MARK} git branch -D ok\n{MARK} git branch -D a && b\n").as_bytes());
    assert_eq!(
        (run.code, run.out.as_str(), run.err.as_str()),
        (1, "", "[중단] `git branch -D a && b`: 셸 연산자·확장 문자(`&`)가 든 명령은 허용할 수 없다 — 한 명령을 값 그대로 적는다\n")
    );
    assert!(records(&home).is_empty());
    let run = grant(&tmp, &home, &home, &["--session", "", "--cwd", &slot], format!("{MARK} git branch -D main\n").as_bytes());
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", "[중단] 세션 id 가 없어 허용을 세션에 묶을 수 없다\n"));
    assert!(records(&home).is_empty());
    let run = grant(&tmp, &home, &home, &["--session", "S"], b"x\n");
    assert_eq!((run.code, run.out.as_str()), (2, ""));
    assert!(run.err.contains("--cwd"), "{run:?}");
}

/// UTF-8 이 아닌 입력과 기록 폴더 쓰기 실패는 엔진 오류(종료 코드 1, `[엔진 오류]`, D8)이고 출력·기록이 없다.
#[test]
fn git_grant_unreadable_input_and_write_failure_are_engine_errors() {
    let tmp = Tmp::new("git-grant-engine");
    let home = home(&tmp);
    let slot = home.join("work").join("code_1").to_string_lossy().into_owned();
    let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", &slot], b"\xff\xfe");
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("[엔진 오류] UnicodeDecodeError: "), "{run:?}");
    assert!(records(&home).is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let local = home.join(".project_manager").join(".local");
        std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o555)).unwrap();
        let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", &slot], format!("{MARK} git branch -D main\n").as_bytes());
        std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((run.code, run.out.as_str()), (1, ""));
        assert!(run.err.starts_with("[엔진 오류] PermissionError: "), "{run:?}");
        assert!(records(&home).is_empty());
    }
}

/// 한글 명령의 기계 줄은 콘솔 인코딩과 상관없이 UTF-8 이고(Python `write_machine_line`), `git-grant` 는 도움말에 보이지 않는다.
#[test]
fn git_grant_machine_line_is_utf8_and_hidden_from_help() {
    let tmp = Tmp::new("git-grant-utf8");
    let home = home(&tmp);
    let slot = home.join("work").join("code_1").to_string_lossy().into_owned();
    let run = grant(&tmp, &home, &home, &["--session", "S", "--cwd", &slot], format!("{MARK} git branch -D 한글\n").as_bytes());
    // `shlex.quote` 는 ASCII 밖 글자를 따옴표로 감싼다.
    assert_eq!((run.code, run.out.as_bytes()), (0, "{\"granted\": [\"git branch -D '한글'\"]}\n".as_bytes()));
    let mut help = hermetic(env!("CARGO_BIN_EXE_pm"), &tmp);
    let output = help.args(["board", "--help"]).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("live-test") && !text.contains("git-grant"), "{text}");
}

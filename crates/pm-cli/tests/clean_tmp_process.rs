//! `pm clean-tmp` 명령 표면(T-1164) — 종료 코드, 표준 출력·오류 바이트, 홈 찾기.
//!
//! 시험 홈은 시스템 임시 폴더 아래에 둔다(작업 공간이 PM 홈 아래에 있어 위로 찾기가 실제 홈에 닿지 않게). `--home <시험 홈>` 을 주고,
//! 홈 찾기를 보는 시험 하나만 `--home` 없이 슬롯 임시 폴더에서 돌린다(그 시험은 위 폴더에 홈 표지가 없음을 먼저 확인한다). Python 판에
//! 없는 명령이라 옮긴 시험은 없다.

use crate::common;

use common::{hermetic, write_engine_pin, Run, Tmp};
use std::path::{Path, PathBuf};

const FOOTER: &str =
    "[중단] 거절한 경로가 있어 아무것도 지우지 않았습니다. 지울 수 있는 곳은 PM 홈과 그 슬롯의 .project_manager/.local/tmp/ 아래입니다.";

/// 시스템 임시 폴더 아래 시험 홈(`home/`, 판 고정과 임시 폴더)과 홈 밖 파일(`outside/victim.txt`).
fn clean_home(tag: &str) -> (Tmp, PathBuf) {
    let tmp = Tmp::new_in(&std::env::temp_dir(), tag);
    let home = tmp.0.join("home");
    std::fs::create_dir_all(temp_of(&home)).unwrap();
    write_engine_pin(&home);
    std::fs::create_dir_all(tmp.0.join("outside")).unwrap();
    std::fs::write(tmp.0.join("outside").join("victim.txt"), "keep").unwrap();
    (tmp, home)
}

fn temp_of(root: &Path) -> PathBuf {
    root.join(".project_manager").join(".local").join("tmp")
}

fn shown(path: &Path) -> String {
    pm_infra::paths::display_typed(path)
}

fn output(mut cmd: std::process::Command) -> Run {
    let output = cmd.output().unwrap();
    Run {
        code: output.status.code().expect("종료 코드"),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// `pm --home <home> clean-tmp <args…>` 를 `cwd` 에서 돌린다.
fn clean_tmp(tmp: &Tmp, home: &Path, cwd: &Path, args: &[&Path]) -> Run {
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), tmp);
    cmd.arg("--home").arg(home).arg("clean-tmp").args(args).current_dir(cwd);
    output(cmd)
}

/// T8 — 안 파일과 없는 경로: 종료 0, 인자 차례의 `삭제:`·`없음:` 두 줄, 표준 오류 빈 글.
#[test]
fn removes_inside_file_and_reports_absent() {
    let (tmp, home) = clean_home("ct-ok");
    let inside = temp_of(&home).join("a.txt");
    std::fs::write(&inside, "x").unwrap();
    let missing = temp_of(&home).join("missing.txt");
    let run = clean_tmp(&tmp, &home, &tmp.0, &[&inside, &missing]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert_eq!(run.out, format!("삭제: {}\n없음: {}\n", shown(&inside), shown(&missing)));
    assert!(!inside.exists());
}

/// T9 — 섞인 인자(안 1개, 밖 1개, 빈 글 1개): 종료 1, 표준 출력 빈 글, 표준 오류는 거절 인자마다(인자 차례) `거절:` 줄과 `[중단]` 줄, 안·밖
/// 파일 모두 남음.
#[test]
fn mixed_arguments_exit_one_and_remove_nothing() {
    let (tmp, home) = clean_home("ct-mixed");
    let inside = temp_of(&home).join("a.txt");
    std::fs::write(&inside, "x").unwrap();
    let victim = tmp.0.join("outside").join("victim.txt");
    let run = clean_tmp(&tmp, &home, &tmp.0, &[&inside, &victim, Path::new("")]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(run.err, format!("거절: 임시 폴더 밖: {}\n거절: 빈 경로: {}\n{FOOTER}\n", shown(&victim), shown(&tmp.0.join(""))));
    assert!(inside.is_file());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
}

/// T10 — 인자 없음은 해석 오류(종료 2)이고 홈을 건드리지 않는다.
#[test]
fn missing_arguments_is_usage_error() {
    let (tmp, home) = clean_home("ct-usage");
    let run = clean_tmp(&tmp, &home, &tmp.0, &[]);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{run:?}");
    assert!(!run.err.is_empty());
    assert!(temp_of(&home).is_dir());
}

/// T11 — `--home` 없이 슬롯(`work/code_1`, `.git` 파일) 임시 폴더에서 상대 경로: 위로 찾은 홈의 슬롯으로 알아보고 지운다(종료 0).
#[test]
fn finds_home_from_slot_temp_without_home_option() {
    let (tmp, home) = clean_home("ct-slot");
    assert!(
        home.ancestors().skip(1).all(|folder| !folder.join(".project_manager").join("install.json").exists()),
        "위 폴더에 홈 표지가 있다"
    );
    std::fs::write(home.join(".project_manager").join("install.json"), "{}").unwrap();
    let slot = home.join("work").join("code_1");
    std::fs::create_dir_all(temp_of(&slot)).unwrap();
    std::fs::write(slot.join(".git"), "gitdir: x\n").unwrap();
    let file = temp_of(&slot).join("s.txt");
    std::fs::write(&file, "x").unwrap();
    let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &tmp);
    cmd.arg("clean-tmp").arg("s.txt").current_dir(temp_of(&slot));
    let run = output(cmd);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert_eq!(run.out, format!("삭제: {}\n", shown(&file)));
    assert!(!file.exists());
}

/// 날 제어 문자가 없는가(줄 끝의 `\n` 은 뺀다).
fn has_raw_control(text: &str) -> bool {
    text.chars().any(|c| c.is_control() && c != '\n')
}

/// F-001 — 경로의 줄바꿈·제어 문자는 `\uXXXX` 꼴 글로 바뀌어 인자 하나에 한 줄이다(표준 출력의 `삭제:`·`없음:`, 표준 오류의 `거절:`, 엔진
/// 오류). 지우기는 그 이름 그대로 한다. 평범한 이름(공백, 한글, 따옴표)의 출력 바이트는 바꾸기 전 꼴(`display_typed` 그대로)이다.
#[test]
fn control_characters_in_paths_are_folded() {
    let (tmp, home) = clean_home("ct-ctrl");
    let tmp_dir = temp_of(&home);

    // 평범한 이름 — Windows 는 파일 이름에 `"` 를 쓸 수 없다.
    let plain_name = if cfg!(windows) { "a  b 한글 'q'" } else { "a  b 한글 'q' \"d\"" };
    let plain = tmp_dir.join(plain_name);
    std::fs::write(&plain, "x").unwrap();
    let run = clean_tmp(&tmp, &home, &tmp.0, &[&plain]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
    assert_eq!(run.out, format!("삭제: {}\n", shown(&plain)));
    assert!(!plain.exists());

    // 밖 인자 둘(줄바꿈과 가짜 거절 줄, 복귀·ESC) — 거절 줄은 인자마다 한 줄과 끝의 `[중단]` 줄이다.
    let outside = tmp.0.join("outside");
    let fake_refusal = outside.join("v\n거절: fake");
    let escape = outside.join("r\r\u{1b}[31m");
    let run = clean_tmp(&tmp, &home, &tmp.0, &[&fake_refusal, &escape]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert_eq!(run.err.lines().count(), 3, "{run:?}");
    assert!(run.err.ends_with(&format!("{FOOTER}\n")), "{run:?}");
    assert!(!has_raw_control(&run.err), "{run:?}");
    assert!(run.err.contains("v\\u000a거절: fake") && run.err.contains("r\\u000d\\u001b[31m"), "{run:?}");
    assert_eq!(std::fs::read_to_string(outside.join("victim.txt")).unwrap(), "keep");

    // 이름에 줄바꿈·제어 문자가 든 파일(Unix 만 만들 수 있다)과 없는 경로.
    #[cfg(unix)]
    {
        let forged = tmp_dir.join("x\n삭제: FAKE");
        let bell = tmp_dir.join("e\u{1b}[31m\u{7}");
        let missing = tmp_dir.join("m\n없음");
        std::fs::write(&forged, "x").unwrap();
        std::fs::write(&bell, "x").unwrap();
        let run = clean_tmp(&tmp, &home, &tmp.0, &[&forged, &bell, &missing]);
        assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
        let base = shown(&tmp_dir);
        assert_eq!(
            run.out,
            format!("삭제: {base}/x\\u000a삭제: FAKE\n삭제: {base}/e\\u001b[31m\\u0007\n없음: {base}/m\\u000a없음\n")
        );
        assert!(!forged.exists() && !bell.exists());

        // 엔진 오류 글의 경로 — 앞부분이 고리 링크면 `Symlink loop` 엔진 오류이고 그 글도 한 줄이다(이 글은 경로를 Python repr 로 싣는다).
        let looped = tmp.0.join("loop\nX");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        let arg = temp_of(&looped).join("y");
        let run = clean_tmp(&tmp, &home, &tmp.0, &[&arg]);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
        assert_eq!(run.err.lines().count(), 1, "{run:?}");
        assert!(run.err.starts_with("[엔진 오류] RuntimeError: Symlink loop from ") && run.err.contains("loop\\nX"), "{run:?}");
        assert!(!has_raw_control(&run.err), "{run:?}");
    }
}

//! 실제 실행 파일 `pm local-conf --keys [--json]` 시험(R3-06 설계 5.3절·D12): 홈을 찾지 않고 어느 폴더에서나 같은 바이트를 낸다.
//! 표와 JSON 의 내용은 `pm_core::conf_keys::tests` 가 본다.

use crate::common;

use common::{hermetic, Run, Tmp};
use pm_core::conf_keys::{key_registry_json, render_key_table};
use pm_pycompat::pyjson::{dumps, JsonLayout};
use std::path::Path;

fn local_conf(tmp: &Tmp, cwd: &Path, args: &[&str]) -> Run {
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), tmp).arg("local-conf").args(args).current_dir(cwd).output().unwrap();
    Run { code: output.status.code().unwrap(), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

/// `test_keys_cli_lists_all_keys`, `test_the_human_table_is_byte_identical_with_or_without_the_json_flag`,
/// `test_keys_json_carries_both_registries_split_by_kind`(실행 파일 몫) — PM 홈이 없는 폴더에서 표와 기계 JSON 한 줄을 낸다(rc 0, 표준
/// 오류 없음). 표는 JSON 을 함께 부른 실행 앞뒤로 같은 바이트다.
#[test]
fn keys_outside_any_home() {
    let tmp = Tmp::new("localconf-keys");
    let cwd = tmp.0.join("nowhere");
    std::fs::create_dir_all(&cwd).unwrap();
    let table = local_conf(&tmp, &cwd, &["--keys"]);
    assert_eq!((table.code, table.err.as_str()), (0, ""));
    assert_eq!(table.out, format!("{}\n", render_key_table()));
    let json = local_conf(&tmp, &cwd, &["--keys", "--json"]);
    assert_eq!((json.code, json.err.as_str()), (0, ""));
    assert_eq!(json.out, format!("{}\n", dumps(&key_registry_json(), JsonLayout::OneLine)));
    assert!(json.out.contains("한도") || json.out.chars().any(|c| c > '\u{7f}'), "기계 JSON 은 escape 없는 UTF-8 이다");
    assert_eq!(local_conf(&tmp, &cwd, &["--keys"]).out, table.out);
    assert!(!table.out.contains("runtime.py") && !json.out.contains("\"runtime.py\""));
}

/// `test_the_keys_cli_takes_only_the_declared_two_forms`(3펼침, 바꿔 옮김 D12) — `--keys` 가 없거나 모르는 인자는 rc 2 와 clap 오류,
/// `--json --keys`·되풀이는 받는다.
#[test]
fn keys_argument_forms() {
    let tmp = Tmp::new("localconf-args");
    for args in [&[][..], &["--json"], &["--keys", "--nope"], &["--keys", "x"]] {
        let run = local_conf(&tmp, &tmp.0, args);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{args:?}");
        assert!(run.err.starts_with("error: ") && run.err.ends_with("For more information, try '--help'.\n"), "{args:?}: {}", run.err);
    }
    let reference = local_conf(&tmp, &tmp.0, &["--keys", "--json"]).out;
    for args in [&["--json", "--keys"][..], &["--keys", "--json", "--json"]] {
        let run = local_conf(&tmp, &tmp.0, args);
        assert_eq!((run.code, run.out.as_str()), (0, reference.as_str()), "{args:?}");
    }
}

//! 실제 실행 파일 `pm local-conf --keys [--json]` 시험(R3-06 설계 5.3절·D12): 어느 폴더에서나 돌고, JSON 에는 그 홈의 모듈의 줄이 든다.
//! 표와 JSON 의 내용은 `pm_core::conf_keys::tests` 가 본다. 홈 밖의 시험은 시스템 임시 폴더를 쓴다(`target` 위에는 실제 PM 홈이 있을 수 있다).

use crate::common;

use common::{hermetic, Run, Tmp};
use pm_core::conf_keys::{key_registry_json, render_key_table};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::path::{Path, PathBuf};

/// 관리자 앱의 시험이 읽는 키 표. 모듈 문서 `coupon`, `order` 가 있는 홈의 출력이다.
const SAMPLE: &str = include_str!("../../../manager-rs/crates/pm-manager-model/tests/fixtures/conf-keys.sample.json");

fn outside(tag: &str) -> Tmp {
    Tmp::new_in(&std::env::temp_dir(), tag)
}

fn local_conf(tmp: &Tmp, cwd: &Path, args: &[&str]) -> Run {
    let output = hermetic(env!("CARGO_BIN_EXE_pm"), tmp).arg("local-conf").args(args).current_dir(cwd).output().unwrap();
    Run { code: output.status.code().unwrap(), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

/// `test_keys_cli_lists_all_keys`, `test_the_human_table_is_byte_identical_with_or_without_the_json_flag`,
/// `test_keys_json_carries_both_registries_split_by_kind`(실행 파일 몫) — PM 홈이 없는 폴더에서 표와 기계 JSON 한 줄을 낸다(rc 0, 표준
/// 오류 없음). 표는 JSON 을 함께 부른 실행 앞뒤로 같은 바이트다.
#[test]
fn keys_outside_any_home() {
    let tmp = outside("localconf-keys");
    let cwd = tmp.0.join("nowhere");
    std::fs::create_dir_all(&cwd).unwrap();
    let table = local_conf(&tmp, &cwd, &["--keys"]);
    assert_eq!((table.code, table.err.as_str()), (0, ""));
    assert_eq!(table.out, format!("{}\n", render_key_table()));
    let json = local_conf(&tmp, &cwd, &["--keys", "--json"]);
    assert_eq!((json.code, json.err.as_str()), (0, ""));
    assert_eq!(json.out, format!("{}\n", dumps(&key_registry_json(&[], &[]), JsonLayout::OneLine)));
    assert!(json.out.contains("한도") || json.out.chars().any(|c| c > '\u{7f}'), "기계 JSON 은 escape 없는 UTF-8 이다");
    assert_eq!(local_conf(&tmp, &cwd, &["--keys"]).out, table.out);
    assert!(!table.out.contains("runtime.py") && !json.out.contains("\"runtime.py\""));
}

/// `test_the_keys_cli_takes_only_the_declared_two_forms`(3펼침, 바꿔 옮김 D12) — `--keys` 가 없거나 모르는 인자는 rc 2 와 clap 오류,
/// `--json --keys`·되풀이는 받는다.
#[test]
fn keys_argument_forms() {
    let tmp = outside("localconf-args");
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

fn home_with(tmp: &Tmp, documents: &[(&str, &str)]) -> PathBuf {
    let home = tmp.0.join("home");
    let domain = home.join(".project_manager/wiki/domain");
    std::fs::create_dir_all(&domain).unwrap();
    std::fs::write(home.join(".project_manager/install.json"), "{}").unwrap();
    for (name, front) in documents {
        std::fs::write(domain.join(name), format!("---\ntitle: 문서\n{front}\n---\n본문\n")).unwrap();
    }
    home
}

const COUPON: (&str, &str) = ("coupon.md", "type: module\nrepo: shop\ncovers: [coupon/**]");
const ORDER: (&str, &str) = ("order.md", "type: module\nrepo: shop\ncovers: [order/**]");

/// 모듈 문서 둘이 있는 홈의 JSON 은 앱의 시험 자료와 같다. 홈은 작업 폴더에서도 `--home` 에서도 찾는다. 사람 표는 홈에 따라 달라지지 않는다.
#[test]
fn a_home_adds_its_modules_to_the_json_only() {
    let tmp = outside("localconf-home");
    // QA 문서와 모듈 문서가 아닌 문서는 줄이 없고, 다른 저장소의 같은 이름은 한 줄이다.
    let documents = [COUPON, ORDER, ("shop-tests.md", "type: module\nrole: qa\nrepo: shop\ncovers: [tests/**]"), ("guide.md", "type: guide\ncovers: [order/**]")];
    let home = home_with(&tmp, &documents);
    std::fs::create_dir_all(home.join(".project_manager/wiki/domain/web")).unwrap();
    std::fs::write(home.join(".project_manager/wiki/domain/web/order.md"), "---\ntitle: 문서\ntype: module\nrepo: web\ncovers: [order/**]\n---\n본문\n").unwrap();
    let json = local_conf(&tmp, &home, &["--keys", "--json"]);
    assert_eq!((json.code, json.err.as_str()), (0, ""));
    assert_eq!(loads(&json.out).unwrap(), loads(SAMPLE).unwrap(), "앱의 시험 자료를 이 출력으로 다시 만든다");
    let from_elsewhere = hermetic(env!("CARGO_BIN_EXE_pm"), &tmp).arg("--home").arg(&home).args(["local-conf", "--keys", "--json"]).current_dir(&tmp.0).output().unwrap();
    assert_eq!(String::from_utf8(from_elsewhere.stdout).unwrap(), json.out);
    assert_eq!(local_conf(&tmp, &home, &["--keys"]).out, format!("{}\n", render_key_table()));
}

/// 꼴이 틀린 모듈 문서는 까닭을 남기고 나머지 줄을 막지 않는다. 머리말을 읽을 수 없는 문서와 PM 홈이 아닌 `--home` 은 경로와 함께 멈춘다.
#[test]
fn a_broken_document_is_named() {
    let tmp = outside("localconf-broken");
    let home = home_with(&tmp, &[ORDER, ("pay.md", "type: module\nrepo: shop")]);
    let document = loads(&local_conf(&tmp, &home, &["--keys", "--json"]).out).unwrap();
    let units = document.get("units").unwrap();
    assert!(units.get("delegate.developer.order").is_some() && units.get("delegate.developer.pay").is_none());
    let Some(JValue::Arr(notes)) = document.get("group_notes").and_then(|notes| notes.get("delegate")) else { panic!("{document:?}") };
    let last = notes.last().and_then(JValue::as_str).unwrap();
    assert!(notes.len() == 2 && last.contains("domain/pay.md: covers"), "{last}");

    std::fs::write(home.join(".project_manager/wiki/domain/pay.md"), "---\ntype: [\n---\n본문\n").unwrap();
    let broken = local_conf(&tmp, &home, &["--keys", "--json"]);
    assert_eq!((broken.code, broken.out.as_str()), (1, ""));
    assert!(broken.err.contains("pay.md"), "{}", broken.err);
    let nowhere = hermetic(env!("CARGO_BIN_EXE_pm"), &tmp).args(["--home", "nope", "local-conf", "--keys", "--json"]).current_dir(&tmp.0).output().unwrap();
    assert_eq!(nowhere.status.code(), Some(1));
    assert!(String::from_utf8(nowhere.stderr).unwrap().contains("PM 홈이 아니다"));
}

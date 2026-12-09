//! 파이썬 대조: `tools/twoway/gen_conf_cases.py` 가 Python 판 설정·등록부 읽기를 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `함수 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일을 읽는 함수의 첫 인자는 파일 바이트 hex(null 은 파일
//! 없음)이고 Rust 도 같은 바이트를 시험 폴더에 써서 실제 읽기 함수로 읽는다. 결과가 `{"raise": 이름, "text": 글}` 이면 Python 이
//! 예외로 끝난 자리라 Rust 는 같은 이름·같은 글의 오류여야 한다(파일 경로는 `{path}` 로 바꿔 비교한다).

use pm_core::areas_rules::{areas_row_dict, registered_repos, row_for_prefix, split_areas_row, AREAS_COLUMNS};
use pm_core::conf_schema::{
    adopter_pointer_lines, blocking_legacy, is_legacy_key, legacy_error_message, legacy_keys, legacy_replacement,
    migration_lines, parse, ADOPTER_OWNED_POINTERS, LEGACY_KEY_MAP, LEGACY_SUFFIX_PREFIX, NON_BLOCKING_LEGACY_KEYS,
};
use pm_infra::fs::{io_type_name_for, ErrorNumbering};
use pm_infra::paths::{display, home_at};
use pm_infra::stores::{areas_rows, load_strict, local_config};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/conf_cases.hex");
const PATH_MARK: &str = "{path}";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unhex_bytes(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn unhex(s: &str) -> String {
    String::from_utf8(unhex_bytes(s)).unwrap()
}

/// 비교용 결과 값 — Python `json.dumps(..., separators=(",", ":"), ensure_ascii=False)` 와 같은 글로 바꾼다.
enum J {
    Null,
    Bool(bool),
    Int(i32),
    Str(String),
    List(Vec<J>),
    Obj(Vec<(&'static str, J)>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => (if *b { "true" } else { "false" }).into(),
            J::Int(n) => n.to_string(),
            J::Str(s) => dumps_str(s),
            J::List(items) => format!("[{}]", items.iter().map(J::dump).collect::<Vec<_>>().join(",")),
            J::Obj(items) => format!(
                "{{{}}}",
                items.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), v.dump())).collect::<Vec<_>>().join(",")
            ),
        }
    }
}

fn s(text: impl Into<String>) -> J {
    J::Str(text.into())
}

fn opt(text: Option<&str>) -> J {
    text.map(s).unwrap_or(J::Null)
}

fn strs<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> J {
    J::List(items.into_iter().map(|x| s(x.as_ref())).collect())
}

fn pairs(items: &[(String, String)]) -> J {
    J::List(items.iter().map(|(k, v)| J::List(vec![s(k), s(v)])).collect())
}

fn legacy_pairs(items: &[(String, Option<String>)]) -> J {
    J::List(items.iter().map(|(k, v)| J::List(vec![s(k), opt(v.as_deref())])).collect())
}

fn raised(name: &str, text: String) -> J {
    J::Obj(vec![("raise", s(name)), ("text", s(text))])
}

fn arg_str(arg: &JValue) -> &str {
    arg.as_str().unwrap_or_else(|| panic!("글 인자가 아니다: {arg:?}"))
}

fn arg_list(arg: &JValue) -> &[JValue] {
    match arg {
        JValue::Arr(items) => items,
        other => panic!("목록 인자가 아니다: {other:?}"),
    }
}

fn arg_pairs(arg: &JValue) -> Vec<(String, String)> {
    arg_list(arg).iter().map(|p| (arg_str(&arg_list(p)[0]).to_string(), arg_str(&arg_list(p)[1]).to_string())).collect()
}

fn arg_legacy(arg: &JValue) -> Vec<(String, Option<String>)> {
    arg_list(arg)
        .iter()
        .map(|p| {
            let new = match &arg_list(p)[1] {
                JValue::Null => None,
                other => Some(arg_str(other).to_string()),
            };
            (arg_str(&arg_list(p)[0]).to_string(), new)
        })
        .collect()
}

/// OS 오류 자료의 OS 몫. `windows` 는 Win32 번호를 어느 OS 에서나 번호로 맞대고, `linux` 는 실제 OS 오류 값
/// (`from_raw_os_error`)을 만들어 std 가 준 종류까지 지나 맞댄다.
#[derive(Clone, Copy)]
enum ErrorRows {
    Windows,
    Linux,
}

fn arg_os(arg: &JValue) -> ErrorRows {
    match arg_str(arg) {
        "linux" => ErrorRows::Linux,
        "windows" => ErrorRows::Windows,
        other => panic!("모르는 OS: {other}"),
    }
}

/// 이 OS 에서 확인하지 않는 묶음. `linux` 몫은 Linux 에서만 실제 오류 값으로 확인할 수 있다(다른 OS 에서는 같은 번호가
/// 다른 오류다). 그 OS 에서는 이 묶음만 "모든 줄 대조" 에서 빼고 수를 밝힌다.
const NOT_CHECKED_HERE: Option<&str> = if cfg!(target_os = "linux") { None } else { Some("linux") };

fn not_checked_here(name: &str, a: &[JValue]) -> bool {
    name.starts_with("os_error_") && Some(arg_str(&a[0])) == NOT_CHECKED_HERE
}

fn arg_int(arg: &JValue) -> i32 {
    match arg {
        JValue::Int(n) => i32::try_from(*n).expect("i32 범위 번호"),
        other => panic!("정수 인자가 아니다: {other:?}"),
    }
}

/// 번호의 예외 이름. Linux 몫은 Linux 에서 `io_type_name` 이 받는 것과 같은 실제 오류 값(종류, 번호)을 넣는다.
fn os_error_name(rows: ErrorRows, number: i32) -> &'static str {
    match rows {
        ErrorRows::Windows => io_type_name_for(ErrorNumbering::Windows, std::io::ErrorKind::Other, Some(number)),
        ErrorRows::Linux => {
            let error = std::io::Error::from_raw_os_error(number);
            io_type_name_for(ErrorNumbering::Linux, error.kind(), error.raw_os_error())
        }
    }
}

fn arg_strs(arg: &JValue) -> Vec<String> {
    arg_list(arg).iter().map(|x| arg_str(x).to_string()).collect()
}

/// 파일 사례 하나의 시험 홈 — `<뿌리>/.project_manager/` 아래에 대상 파일을 쓴다(null 이면 쓰지 않는다).
fn fresh_root() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("conf-parity-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join(".project_manager")).unwrap();
    dir
}

fn file_rule(name: &str, a: &[JValue]) -> Option<J> {
    let target_name = match name {
        "local_config" | "load_strict" => "local.conf",
        "parse_areas" | "registered_repos" | "row_for_prefix" => "areas.md",
        _ => return None,
    };
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    let target = root.join(".project_manager").join(target_name);
    if let JValue::Str(hex) = &a[0] {
        std::fs::write(&target, unhex_bytes(hex)).unwrap();
    }
    let shown = display(&target);
    let result = match name {
        "local_config" => match local_config(&home) {
            Ok(values) => pairs(&values),
            Err(error) => raised(error.type_name(), error.to_string().replace(&shown, PATH_MARK)),
        },
        "load_strict" => match load_strict(&target) {
            Ok(read) => J::List(vec![
                J::List(vec![s("values"), pairs(&read.values)]),
                J::List(vec![s("legacy"), legacy_pairs(&read.legacy)]),
                J::List(vec![s("path"), J::Bool(read.path.as_deref() == Some(shown.as_str()))]),
            ]),
            Err(error) => raised(error.type_name(), error.to_string().replace(&shown, PATH_MARK)),
        },
        "parse_areas" | "registered_repos" | "row_for_prefix" => match areas_rows(&home) {
            Err(error) => raised(&error.kind, error.detail.replace(&shown, PATH_MARK)),
            Ok(rows) => match name {
                "parse_areas" => J::List(rows.iter().map(|row| pairs(row)).collect()),
                "registered_repos" => strs(registered_repos(&rows)),
                _ => match row_for_prefix(&rows, arg_str(&a[1])) {
                    Some(row) => pairs(row),
                    None => J::Null,
                },
            },
        },
        _ => unreachable!(),
    };
    std::fs::remove_dir_all(&root).unwrap();
    Some(result)
}

fn pure_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "parse" => pairs(&parse(arg_str(&a[0]))),
        "legacy_keys" => legacy_pairs(&legacy_keys(&arg_pairs(&a[0]))),
        "blocking_legacy" => legacy_pairs(&blocking_legacy(&arg_legacy(&a[0]))),
        "migration_lines" => strs(migration_lines(&arg_legacy(&a[0]))),
        "legacy_error_message" => {
            let place = match &a[1] {
                JValue::Null => None,
                other => Some(arg_str(other)),
            };
            s(legacy_error_message(&arg_legacy(&a[0]), place))
        }
        "is_legacy_key" => J::Bool(is_legacy_key(arg_str(&a[0]))),
        "legacy_replacement" => opt(legacy_replacement(arg_str(&a[0])).as_deref()),
        "adopter_pointer_lines" => strs(adopter_pointer_lines()),
        "split_areas_row" => match split_areas_row(arg_str(&a[0])) {
            Some(cells) => strs(cells),
            None => J::Null,
        },
        "areas_row_dict" => pairs(&areas_row_dict(&arg_strs(&a[0]), &arg_strs(&a[1]))),
        name if not_checked_here(name, a) => return None,
        "os_error_name" => s(os_error_name(arg_os(&a[0]), arg_int(&a[1]))),
        "os_error_scan" => {
            let os = arg_os(&a[0]);
            J::List(
                (arg_int(&a[1])..=arg_int(&a[2]))
                    .map(|number| (number, os_error_name(os, number)))
                    .filter(|(_, name)| *name != "OSError")
                    .map(|(number, name)| J::List(vec![J::Int(number), s(name)]))
                    .collect(),
            )
        }
        _ => return None,
    })
}

fn const_row() -> J {
    let mut non_blocking: Vec<&str> = NON_BLOCKING_LEGACY_KEYS.to_vec();
    non_blocking.sort();
    J::List(vec![
        J::List(LEGACY_KEY_MAP.iter().map(|(k, v)| J::List(vec![s(*k), opt(*v)])).collect()),
        strs(non_blocking),
        s(LEGACY_SUFFIX_PREFIX),
        J::List(ADOPTER_OWNED_POINTERS.iter().map(|(p, w)| J::List(vec![s(*p), s(*w)])).collect()),
        strs(AREAS_COLUMNS),
    ])
}

fn rows() -> Vec<(usize, &'static str, Vec<JValue>, String)> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let mut parts = line.split('\t');
            let name = parts.next().unwrap();
            let args = match loads(&unhex(parts.next().unwrap())).unwrap() {
                JValue::Arr(items) => items,
                other => panic!("인자는 목록이다: {other:?}"),
            };
            (i + 1, name, args, unhex(parts.next().unwrap()))
        })
        .collect()
}

/// 맡은 줄 번호와 불일치 목록.
fn check(rule: fn(&str, &[JValue]) -> Option<J>) -> (Vec<usize>, Vec<String>) {
    let mut owned = Vec::new();
    let mut failures = Vec::new();
    for (number, name, args, expected) in rows() {
        let Some(got) = rule(name, &args) else { continue };
        owned.push(number);
        let got = got.dump();
        if got != expected {
            failures.push(format!("{number}행 {name}({args:?})\n  Python: {expected}\n  Rust:   {got}"));
        }
    }
    (owned, failures)
}

fn const_rule(name: &str, _a: &[JValue]) -> Option<J> {
    (name == "const").then(const_row)
}

#[test]
fn constants_match_python() {
    let (owned, failures) = check(const_rule);
    assert_eq!(owned.len(), 1, "상수 줄은 하나다");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn pure_rules_match_python() {
    let (owned, failures) = check(pure_rule);
    assert!(!owned.is_empty());
    // OS 오류 이름 자료는 두 OS 몫이 다 있어야 한다(어느 OS 에서 돌든 두 표를 모두 본다).
    let scanned: Vec<String> =
        rows().iter().filter(|row| row.1 == "os_error_scan").map(|row| arg_str(&row.2[0]).to_string()).collect();
    assert_eq!(scanned, ["linux", "windows"], "os_error_scan 줄");
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn file_reads_match_python() {
    let (owned, failures) = check(file_rule);
    assert!(!owned.is_empty());
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn every_fixture_row_is_checked() {
    let all: Vec<usize> = rows().iter().map(|row| row.0).collect();
    let mut owned: Vec<usize> = [const_rule as fn(&str, &[JValue]) -> Option<J>, pure_rule]
        .iter()
        .flat_map(|rule| {
            rows().into_iter().filter(|(_, name, args, _)| rule(name, args).is_some()).map(|row| row.0).collect::<Vec<_>>()
        })
        .collect();
    owned.extend(rows().iter().filter(|(_, name, _, _)| FILE_RULES.contains(name)).map(|row| row.0));
    let skipped: Vec<usize> =
        rows().iter().filter(|(_, name, args, _)| not_checked_here(name, args)).map(|row| row.0).collect();
    match NOT_CHECKED_HERE {
        None => assert!(skipped.is_empty()),
        Some(group) => {
            assert!(!skipped.is_empty(), "이 OS 에서 확인하지 않는 묶음 {group} 이 자료에 없다");
            println!("이 OS 에서 확인하지 않는 묶음 {group}: {}줄", skipped.len());
            owned.extend(&skipped);
        }
    }
    owned.sort();
    let before = owned.len();
    owned.dedup();
    assert_eq!(owned.len(), before, "두 규칙이 같은 줄을 맡았다");
    let unowned: Vec<usize> = all.iter().copied().filter(|n| !owned.contains(n)).collect();
    assert!(unowned.is_empty(), "어느 규칙도 대조하지 않은 줄 {}개: {unowned:?}", unowned.len());
}

const FILE_RULES: [&str; 5] = ["local_config", "load_strict", "parse_areas", "registered_repos", "row_for_prefix"];

// ── 자리의 OS 상태 (기대 글은 CPython 3.12 실측값. "없음" 은 NotFound·NotADirectory 뿐이다) ──────────────

fn quoted(path: &Path) -> String {
    pm_pycompat::pyfmt::py_repr_str(&display(path))
}

#[test]
fn not_found_and_not_a_directory_are_absent() {
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    assert!(local_config(&home).unwrap().is_empty());
    assert!(areas_rows(&home).unwrap().is_empty());
    std::fs::remove_dir_all(root.join(".project_manager")).unwrap();
    std::fs::write(root.join(".project_manager"), "파일").unwrap();
    let home = home_at(&root, None, None).unwrap();
    assert!(local_config(&home).unwrap().is_empty(), "중간이 폴더 아님");
    assert!(areas_rows(&home).unwrap().is_empty(), "중간이 폴더 아님");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn directory_in_place_is_an_engine_error() {
    let root = fresh_root();
    let pm = root.join(".project_manager");
    let (conf, areas) = (pm.join("local.conf"), pm.join("areas.md"));
    std::fs::create_dir(&conf).unwrap();
    std::fs::create_dir(&areas).unwrap();
    let home = home_at(&root, None, None).unwrap();
    let conf_error = local_config(&home).unwrap_err();
    let areas_error = areas_rows(&home).unwrap_err();
    #[cfg(unix)]
    {
        assert_eq!((conf_error.type_name(), conf_error.to_string()),
                   ("IsADirectoryError", format!("[Errno 21] Is a directory: {}", quoted(&conf))));
        assert_eq!((areas_error.kind.as_str(), areas_error.detail),
                   ("IsADirectoryError", format!("[Errno 21] Is a directory: {}", quoted(&areas))));
    }
    // Windows 는 Python 처럼 Win32 오류 번호 머리다. 설명 글은 OS 언어를 따르므로 머리와 경로 꼬리만 본다.
    #[cfg(windows)]
    for (kind, text, path) in [(conf_error.type_name(), conf_error.to_string(), &conf),
                               (areas_error.kind.as_str(), areas_error.detail.clone(), &areas)] {
        assert_eq!(kind, "PermissionError");
        assert!(text.starts_with("[WinError 5] ") && text.ends_with(&format!(": {}", quoted(path))), "{text}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn unreadable_file_or_folder_is_a_permission_error() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, bits: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    for locked_folder in [false, true] {
        let root = fresh_root();
        let pm = root.join(".project_manager");
        let (conf, areas) = (pm.join("local.conf"), pm.join("areas.md"));
        std::fs::write(&conf, "k=v\n").unwrap();
        std::fs::write(&areas, "| repo |\n").unwrap();
        let home = home_at(&root, None, None).unwrap();
        let locked = if locked_folder { vec![pm.clone()] } else { vec![conf.clone(), areas.clone()] };
        for path in &locked {
            mode(path, 0o000);
        }
        let conf_result = local_config(&home).map_err(|e| (e.type_name(), e.to_string()));
        let areas_result = areas_rows(&home).map_err(|e| (e.kind, e.detail));
        for path in &locked {
            mode(path, 0o755);
        }
        assert_eq!(conf_result.unwrap_err(), ("PermissionError", format!("[Errno 13] Permission denied: {}", quoted(&conf))));
        assert_eq!(areas_result.unwrap_err(),
                   ("PermissionError".to_string(), format!("[Errno 13] Permission denied: {}", quoted(&areas))));
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn symlink_loop_is_an_engine_error_and_dangling_link_is_absent() {
    let root = fresh_root();
    let pm = root.join(".project_manager");
    std::os::unix::fs::symlink("b", pm.join("a")).unwrap();
    std::os::unix::fs::symlink("a", pm.join("b")).unwrap();
    std::os::unix::fs::symlink("a", pm.join("local.conf")).unwrap();
    std::os::unix::fs::symlink("a", pm.join("areas.md")).unwrap();
    let home = home_at(&root, None, None).unwrap();
    let conf_error = local_config(&home).unwrap_err();
    let areas_error = areas_rows(&home).unwrap_err();
    // Python 판은 `Path.exists()` 가 ELOOP 를 거짓으로 봐 빈 값이다(다른 동작 표).
    assert_eq!((conf_error.type_name(), conf_error.to_string()),
               ("OSError", format!("[Errno 40] Too many levels of symbolic links: {}", quoted(&pm.join("local.conf")))));
    assert_eq!(areas_error.kind, "OSError");
    for name in ["local.conf", "areas.md"] {
        std::fs::remove_file(pm.join(name)).unwrap();
        std::os::unix::fs::symlink("없는-대상", pm.join(name)).unwrap();
    }
    assert!(local_config(&home).unwrap().is_empty());
    assert!(areas_rows(&home).unwrap().is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

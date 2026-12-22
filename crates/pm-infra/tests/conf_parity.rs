//! 파이썬 대조: `tools/twoway/gen_conf_cases.py` 가 Python 판 설정·등록부 읽기를 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `함수 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일을 읽는 함수의 첫 인자는 파일 바이트 hex(null 은 파일
//! 없음)이고 Rust 도 같은 바이트를 시험 폴더에 써서 실제 읽기 함수로 읽는다. 결과가 `{"raise": 이름, "text": 글}` 이면 Python 이
//! 예외로 끝난 자리라 Rust 는 같은 이름·같은 글의 오류여야 한다(파일 경로는 `{path}` 로 바꿔 비교한다).
//!
//! v1.10 구표기 키 판정(`is_legacy_key`·`legacy_replacement`, 키 표)은 다리(`bridge_rules`)로 옮겨 그쪽을 부른다. 구표기 키 거절과 그 글
//! (`legacy_keys`·`blocking_legacy`·`migration_lines`·`legacy_error_message`·`adopter_pointer_lines`, `local_config` 의 거절 행)은 R9-03
//! 이 지웠고 자료 행도 함께 지웠다(PM-3).

use pm_core::areas_rules::{areas_row_dict, registered_repos, row_for_prefix, split_areas_row, AREAS_COLUMNS};
use pm_core::bridge_rules::{is_legacy_key, legacy_replacement, LEGACY_KEY_MAP, LEGACY_SUFFIX_PREFIX};
use pm_core::conf_schema::parse;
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
    Str(String),
    List(Vec<J>),
    Obj(Vec<(&'static str, J)>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => (if *b { "true" } else { "false" }).into(),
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
        "is_legacy_key" => J::Bool(is_legacy_key(arg_str(&a[0]))),
        "legacy_replacement" => opt(legacy_replacement(arg_str(&a[0])).as_deref()),
        "split_areas_row" => match split_areas_row(arg_str(&a[0])) {
            Some(cells) => strs(cells),
            None => J::Null,
        },
        "areas_row_dict" => pairs(&areas_row_dict(&arg_strs(&a[0]), &arg_strs(&a[1]))),
        _ => return None,
    })
}

fn const_row() -> J {
    J::List(vec![
        J::List(LEGACY_KEY_MAP.iter().map(|(k, v)| J::List(vec![s(*k), opt(*v)])).collect()),
        s(LEGACY_SUFFIX_PREFIX),
        strs(AREAS_COLUMNS),
    ])
}

/// v1.10 구표기 키가 든 local.conf 는 거절 없이 읽는다(모르는 키, 다른 동작 D3).
#[test]
fn legacy_keys_are_read_without_refusal() {
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    std::fs::write(root.join(".project_manager/local.conf"), "user=me\ndelegate_enabled=1\nidentity.user=a\n").unwrap();
    let values = local_config(&home).unwrap();
    assert_eq!(values.len(), 3);
    std::fs::remove_dir_all(&root).unwrap();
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
                   ("OS 오류", format!("Is a directory (os error 21): {}", quoted(&conf))));
        assert_eq!((areas_error.kind.as_str(), areas_error.detail),
                   ("OS 오류", format!("Is a directory (os error 21): {}", quoted(&areas))));
    }
    // Windows 는 Python 처럼 Win32 오류 번호 머리다. 설명 글은 OS 언어를 따르므로 머리와 경로 꼬리만 본다.
    #[cfg(windows)]
    for (kind, text, path) in [(conf_error.type_name(), conf_error.to_string(), &conf),
                               (areas_error.kind.as_str(), areas_error.detail.clone(), &areas)] {
        assert_eq!(kind, "OS 오류");
        assert!(text.contains(" (os error 5)") && text.ends_with(&format!(": {}", quoted(path))), "{text}");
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
        assert_eq!(conf_result.unwrap_err(), ("OS 오류", format!("Permission denied (os error 13): {}", quoted(&conf))));
        assert_eq!(areas_result.unwrap_err(),
                   ("OS 오류".to_string(), format!("Permission denied (os error 13): {}", quoted(&areas))));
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
               ("OS 오류", format!("Too many levels of symbolic links (os error 40): {}", quoted(&pm.join("local.conf")))));
    assert_eq!(areas_error.kind, "OS 오류");
    for name in ["local.conf", "areas.md"] {
        std::fs::remove_file(pm.join(name)).unwrap();
        std::os::unix::fs::symlink("없는-대상", pm.join(name)).unwrap();
    }
    assert!(local_config(&home).unwrap().is_empty());
    assert!(areas_rows(&home).unwrap().is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

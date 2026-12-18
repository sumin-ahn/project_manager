//! 파이썬 대조: `tools/twoway/gen_conf_write_cases.py` 가 Python 판 설정·등록부 쓰기와 검증 값 표기를 입력마다 돌려 적은 결과와
//! Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일 묶음의 첫 인자는 파일 바이트 hex(null 은 파일 없음)이고
//! Rust 도 같은 꼴의 시험 홈(`.project_manager/board/tickets/`)에 같은 바이트를 써서 실제 쓰기 함수를 부른다. 결과가
//! `{"raise": 이름, "text": 글}` 이면 Python 이 예외로 끝난 자리라 Rust 는 같은 이름·같은 글의 오류여야 한다(경로는 `{conf}`·
//! `{home}` 으로 바꿔 비교한다). Python 판과 다르게 가는 입력(설계 D11~D13·D15·D16)은 자료에 없다(단위 시험이 본다).

use pm_core::areas_rules::validate_protected_tokens;
use pm_core::conf_schema::{
    default_for, key_spec, missing_required, pattern_for, required_keys, set_conf_keys, unknown_keys, HARNESS_CHOICES,
    KEY_REGISTRY, OPERATIONAL_CONF_KEYS, PATTERN_REGISTRY, ROLE_CHOICES, TIERED_ROLES,
};
use pm_core::exit::PmError;
use pm_core::home::Home;
use pm_core::verify_rules::{effective, parse, render, Layer, VerifyNotationError, VerifyValue};
use pm_infra::areas_store::{
    areas_append, areas_set_cell, repo_base, repo_protected, repo_verify, self_repo_coordinates, NewAreaRow,
};
use pm_infra::git::{GitError, GitOutput, GitRunner};
use pm_infra::conf_store::{load, write_init_local_conf};
use pm_infra::paths::{areas_file, display, home_at};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/conf_write_cases.hex");
const CONF_MARK: &str = "{conf}";
const HOME_MARK: &str = "{home}";
/// 자료의 묶음 이름(생성기 `BUNDLES` 와 같은 16개).
const BUNDLES: [&str; 16] = [
    "set_conf_keys", "key_spec", "registry", "unknown_keys", "missing_required", "load", "write_init_local_conf",
    "areas_append", "areas_set_cell", "repo_readers", "validate_protected_tokens", "origin_secret", "verify_parse",
    "verify_render", "verify_effective", "verify_with_target",
];

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unhex_bytes(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn unhex(s: &str) -> String {
    String::from_utf8(unhex_bytes(s)).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

fn arg_opt(arg: &JValue) -> Option<&str> {
    match arg {
        JValue::Null => None,
        other => Some(arg_str(other)),
    }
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

fn arg_layer(arg: &JValue) -> Layer {
    match arg_str(arg) {
        "slot" => Layer::Slot,
        "repo" => Layer::Repo,
        other => panic!("모르는 층: {other}"),
    }
}

// ── 순수 규칙 ────────────────────────────────────────────────────────────

fn spec_row(key: &str) -> J {
    let spec = key_spec(key).map(|spec| {
        J::List(vec![
            s(spec.label),
            s(spec.description),
            opt(spec.default),
            J::Bool(spec.required),
            s(spec.group),
            opt(spec.choices),
            opt(spec.unset),
            opt(spec.governed_by),
            J::Bool(spec.readonly),
        ])
    });
    J::Obj(vec![("spec", spec.unwrap_or(J::Null)), ("default", opt(default_for(key))), ("pattern", opt(pattern_for(key)))])
}

fn registry_row() -> J {
    J::List(vec![
        strs(KEY_REGISTRY.iter().map(|(key, _)| *key)),
        strs(PATTERN_REGISTRY.iter().map(|(key, _)| *key)),
        strs(HARNESS_CHOICES),
        strs(ROLE_CHOICES),
        strs(TIERED_ROLES),
        J::List(OPERATIONAL_CONF_KEYS.iter().map(|(token, key)| J::List(vec![s(*token), s(*key)])).collect()),
    ])
}

fn verify_value(value: Option<VerifyValue>) -> J {
    match value {
        None => J::Null,
        Some(VerifyValue::None) => J::Obj(vec![("method", s("none")), ("command", J::Null)]),
        Some(VerifyValue::Command(command)) => J::Obj(vec![("method", s("command")), ("command", s(command))]),
    }
}

fn notation_error(error: VerifyNotationError) -> J {
    raised(VerifyNotationError::TYPE_NAME, error.to_string())
}

fn pure_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "set_conf_keys" => {
            let updates: Vec<(String, Option<String>)> = arg_list(&a[1])
                .iter()
                .map(|p| (arg_str(&arg_list(p)[0]).to_string(), arg_opt(&arg_list(p)[1]).map(str::to_string)))
                .collect();
            let borrowed: Vec<(&str, Option<&str>)> = updates.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
            s(set_conf_keys(arg_str(&a[0]), &borrowed))
        }
        "key_spec" => spec_row(arg_str(&a[0])),
        "registry" => registry_row(),
        "unknown_keys" => strs(unknown_keys(&arg_pairs(&a[0]))),
        "missing_required" => J::List(vec![strs(missing_required(&arg_pairs(&a[0]))), strs(required_keys())]),
        "validate_protected_tokens" => match validate_protected_tokens(arg_str(&a[0])) {
            Ok(tokens) => J::List(vec![strs(tokens), s("")]),
            Err(reason) => J::List(vec![J::Null, s(reason)]),
        },
        "verify_parse" => match parse(arg_opt(&a[0]), arg_layer(&a[1])) {
            Ok(value) => verify_value(value),
            Err(error) => notation_error(error),
        },
        "verify_render" => s(render(&match arg_str(&a[0]) {
            "none" => VerifyValue::None,
            _ => VerifyValue::Command(arg_str(&a[1]).to_string()),
        })),
        "verify_effective" => match effective(arg_opt(&a[0]), arg_opt(&a[1])) {
            Ok(resolved) => J::Obj(vec![
                ("value", verify_value(resolved.value)),
                ("source", opt(resolved.source.map(Layer::name))),
            ]),
            Err(error) => notation_error(error),
        },
        "verify_with_target" => {
            let error = VerifyNotationError {
                layer: arg_layer(&a[0]),
                text: arg_str(&a[1]).to_string(),
                reason: arg_str(&a[2]).to_string(),
                target: None,
            }
            .with_target(arg_str(&a[3]));
            J::List(vec![
                s(error.to_string()),
                opt(error.target.as_deref()),
                s(error.layer.name()),
                s(error.text.as_str()),
                s(error.reason.as_str()),
            ])
        }
        _ => return None,
    })
}

// ── 파일 쓰기 ────────────────────────────────────────────────────────────

/// 시험 작업 폴더 — 시험이 끝나면(실패로 끝나도) 지운다. 정상 끝에서 지우기 실패는 시험 실패다. 실패로 풀리는 중에는 두 번째
/// panic 이 프로세스를 멈추므로 지우기 결과를 보지 않는다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

/// 파일 사례 하나의 시험 홈 — `<뿌리>/.project_manager/board/tickets/`.
fn fresh_home() -> (Scratch, Home) {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("conf-write-parity-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join(".project_manager/board/tickets")).unwrap();
    let home = home_at(&dir, None, None).unwrap();
    (Scratch(dir), home)
}

/// `.project_manager` 아래 파일 목록(`/` 로 이은 상대 경로, 정렬).
fn files(home: &Home) -> J {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(&home.root.join(".project_manager"), "", &mut out);
    out.sort();
    strs(out)
}

fn masked(text: &str, home: &Home) -> String {
    text.replace(&display(&home.local_conf), CONF_MARK).replace(&display(&home.root), HOME_MARK)
}

fn pm_raised(error: PmError, home: &Home) -> J {
    match error {
        PmError::Engine(error) => raised(&error.kind, masked(&error.detail, home)),
        PmError::Reject(message) => raised("거절", masked(&message, home)),
    }
}

fn written(target: &Path, home: &Home) -> J {
    J::Obj(vec![("bytes", s(hex(&std::fs::read(target).unwrap()))), ("files", files(home))])
}

fn file_rule(name: &str, a: &[JValue]) -> Option<J> {
    if !FILE_BUNDLES.contains(&name) {
        return None;
    }
    let (_scratch, home) = fresh_home();
    let target = match name {
        "load" | "write_init_local_conf" => home.local_conf.clone(),
        _ => areas_file(&home).unwrap(),
    };
    if let (false, JValue::Str(data)) = (name == "origin_secret", &a[0]) {
        std::fs::write(&target, unhex_bytes(data)).unwrap();
    }
    let result = match name {
        "load" => match load(&target) {
            Ok(result) => J::Obj(vec![
                ("values", pairs(&result.values)),
                (
                    "legacy",
                    J::List(result.legacy.iter().map(|(k, v)| J::List(vec![s(k), opt(v.as_deref())])).collect()),
                ),
                ("unknown", strs(result.unknown())),
                ("path", J::Bool(result.path.as_deref() == Some(display(&target).as_str()))),
            ]),
            Err(error) => raised(error.type_name(), masked(&error.to_string(), &home)),
        },
        "write_init_local_conf" => match write_init_local_conf(&home) {
            Ok(()) => written(&target, &home),
            Err(error) => pm_raised(error, &home),
        },
        "areas_append" => {
            let mut outcome = Ok(());
            for row in arg_list(&a[1]) {
                let cells: Vec<&str> = arg_list(row).iter().map(arg_str).collect();
                let new_row = NewAreaRow {
                    repo: cells[0],
                    prefix: cells[1],
                    git: cells[2],
                    owner: cells[3],
                    base: cells[4],
                    protected: cells[5],
                    area_owner: cells[6],
                };
                outcome = areas_append(&home, &new_row);
                if outcome.is_err() {
                    break;
                }
            }
            match outcome {
                Ok(()) => written(&target, &home),
                Err(error) => pm_raised(error, &home),
            }
        }
        "areas_set_cell" => match areas_set_cell(&home, arg_str(&a[1]), arg_str(&a[2]), arg_str(&a[3])) {
            Ok(Ok((old, new))) => J::Obj(vec![
                ("result", strs([old, new])),
                ("bytes", if target.exists() { s(hex(&std::fs::read(&target).unwrap())) } else { J::Null }),
                ("files", files(&home)),
            ]),
            Ok(Err(refused)) => raised(refused.type_name(), refused.to_string()),
            Err(error) => pm_raised(error, &home),
        },
        "origin_secret" => {
            let runner = OriginGit { top: display(&home.root), origin: arg_str(&a[0]).to_string() };
            match self_repo_coordinates(&runner, &home).unwrap() {
                Some((git, base)) => strs([masked(&git, &home), base]),
                None => J::Null,
            }
        }
        "repo_readers" => {
            let repo = arg_str(&a[1]);
            J::List(vec![
                strs(repo_protected(&home, repo).unwrap()),
                opt(repo_base(&home, repo).unwrap().as_deref()),
                opt(repo_verify(&home, repo).unwrap().as_deref()),
            ])
        }
        _ => unreachable!(),
    };
    Some(result)
}

/// origin 묶음의 가짜 git(생성기 `coordinates_with_origin` 와 같은 답): 최상위 = 홈, 원격 목록 = `origin`, origin = 자료의 주소,
/// HEAD = main 브랜치.
struct OriginGit {
    top: String,
    origin: String,
}

impl GitRunner for OriginGit {
    fn run(&self, _cwd: &Path, args: &[&str], _env: &[(&str, &str)], _timeout: Option<std::time::Duration>) -> Result<GitOutput, GitError> {
        let stdout = match args[0] {
            "rev-parse" => self.top.clone(),
            "remote" if args == ["remote"] => "origin\n".to_string(),
            "remote" => self.origin.clone(),
            "symbolic-ref" => "refs/heads/main".to_string(),
            other => panic!("모르는 git 명령: {other}"),
        };
        Ok(GitOutput { code: 0, stdout, stderr: String::new() })
    }
}

const FILE_BUNDLES: [&str; 6] = ["load", "write_init_local_conf", "areas_append", "areas_set_cell", "repo_readers", "origin_secret"];

// ── 대조 ─────────────────────────────────────────────────────────────────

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

/// 한 묶음의 줄을 모두 대조한다. 줄이 0개면 실패다.
fn check_bundle(bundle: &str) {
    let rule: fn(&str, &[JValue]) -> Option<J> = if FILE_BUNDLES.contains(&bundle) { file_rule } else { pure_rule };
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, name, args, expected) in rows().into_iter().filter(|row| row.1 == bundle) {
        let got = rule(name, &args).unwrap_or_else(|| panic!("{number}행 {name}: 맡는 규칙이 없다")).dump();
        checked += 1;
        if got != expected {
            failures.push(format!("{number}행 {name}({args:?})\n  Python: {expected}\n  Rust:   {got}"));
        }
    }
    assert!(checked > 0, "묶음 {bundle} 의 줄이 자료에 없다");
    assert!(failures.is_empty(), "{bundle}: {}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

/// 대조 시험마다 맡는 묶음. 합치면 `BUNDLES` 16개 전부다(`every_fixture_row_is_checked` 가 본다).
const SET_CONF_KEYS_GROUP: &[&str] = &["set_conf_keys"];
const KEY_TABLE_GROUP: &[&str] = &["key_spec", "registry", "unknown_keys", "missing_required"];
const CONF_FILE_GROUP: &[&str] = &["load", "write_init_local_conf"];
const AREAS_GROUP: &[&str] = &["areas_append", "areas_set_cell", "repo_readers"];
const AREAS_RULE_GROUP: &[&str] = &["validate_protected_tokens", "origin_secret"];
const VERIFY_GROUP: &[&str] = &["verify_parse", "verify_render", "verify_effective", "verify_with_target"];
const TEST_GROUPS: [&[&str]; 6] =
    [SET_CONF_KEYS_GROUP, KEY_TABLE_GROUP, CONF_FILE_GROUP, AREAS_GROUP, AREAS_RULE_GROUP, VERIFY_GROUP];

fn check_group(group: &[&str]) {
    for bundle in group {
        check_bundle(bundle);
    }
}

#[test]
fn set_conf_keys_matches_python() {
    check_group(SET_CONF_KEYS_GROUP);
}

#[test]
fn key_table_matches_python() {
    check_group(KEY_TABLE_GROUP);
}

#[test]
fn conf_load_and_init_write_match_python() {
    check_group(CONF_FILE_GROUP);
}

#[test]
fn areas_writes_and_readers_match_python() {
    check_group(AREAS_GROUP);
}

#[test]
fn protected_tokens_and_origin_judgement_match_python() {
    check_group(AREAS_RULE_GROUP);
}

#[test]
fn verify_notation_matches_python() {
    check_group(VERIFY_GROUP);
}

/// 자료의 모든 줄이 알려진 묶음이고 그 묶음을 대조하는 시험이 있으며 대조 규칙이 그 줄을 맡는다. 묶음 16개가 모두 1건 이상이다.
#[test]
fn every_fixture_row_is_checked() {
    let all = rows();
    assert!(!all.is_empty(), "자료가 비었다");
    let mut grouped: Vec<&str> = TEST_GROUPS.iter().flat_map(|group| group.iter().copied()).collect();
    grouped.sort();
    let mut bundles = BUNDLES.to_vec();
    bundles.sort();
    assert_eq!(grouped, bundles, "대조 시험이 맡는 묶음과 자료의 묶음이 다르다");
    let unknown: Vec<String> =
        all.iter().filter(|row| !BUNDLES.contains(&row.1)).map(|row| format!("{}행 {}", row.0, row.1)).collect();
    assert!(unknown.is_empty(), "모르는 묶음 이름: {unknown:?}");
    for bundle in BUNDLES {
        assert!(all.iter().any(|row| row.1 == bundle), "묶음 {bundle} 이 0건이다");
    }
    let unowned: Vec<usize> = all
        .iter()
        .filter(|(_, name, args, _)| !FILE_BUNDLES.contains(name) && pure_rule(name, args).is_none())
        .map(|row| row.0)
        .collect();
    assert!(unowned.is_empty(), "어느 규칙도 대조하지 않은 줄 {}개: {unowned:?}", unowned.len());
}

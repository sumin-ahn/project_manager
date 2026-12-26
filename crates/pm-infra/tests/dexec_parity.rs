//! 파이썬 대조: Python 판의 명령 인용(POSIX), 하네스 자식 환경, 역할 모델 해소를 입력마다 돌린 결과와 Rust 판 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이
//! 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::platform::Os;
use pm_infra::delegate_config;
use pm_infra::env::Env;
use pm_infra::harness::child_env;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};

const FIXTURE: &str = include_str!("fixtures/dexec_cases.hex");
const BUNDLES: [&str; 3] = ["render", "env", "config"];

struct Row {
    bundle: &'static str,
    name: &'static str,
    args: Vec<JValue>,
    expected: String,
    line: usize,
}

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let cells: Vec<&'static str> = line.split('\t').collect();
            assert_eq!(cells.len(), 4, "자료 {}번째 줄 칸 수", index + 1);
            let args = match loads(&unhex(cells[2])).expect("입력 JSON") {
                JValue::Arr(items) => items,
                other => panic!("입력이 목록이 아님: {other:?}"),
            };
            Row { bundle: cells[0], name: cells[1], args, expected: unhex(cells[3]), line: index + 1 }
        })
        .collect()
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`(자료에 나오는 꼴만).
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

fn check_bundle(bundle: &str, run: &dyn Fn(&Row) -> JValue) {
    let mut count = 0;
    let mut failures = Vec::new();
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        count += 1;
        let actual = compact(&run(row));
        // 설정이 읽는 하네스의 목록에는 1.x 에 없던 agy 가 있다.
        let expected = row.expected.replace("지원: claude, codex, opencode.", "지원: claude, codex, opencode, agy.");
        // 모델을 정하지 않았을 때의 글은 넣는 명령을 말하게 바뀌었다. 같은 입력에서 나는지만 본다.
        let unset = ["역할 매핑 미설정(", "hard 프로필 미설정("].iter().any(|old| expected.contains(old));
        let same = if unset { actual.contains(" 정하지 않았다: pm config apply --set delegate.") } else { actual == expected };
        if !same {
            failures.push(format!("{}번째 줄 {} {:?}\n  Python {}\n  Rust   {}", row.line, row.name, row.args, expected, actual));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}

// ── 값 꼴 ──

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s<T: AsRef<str>>(text: Option<T>) -> JValue {
    text.map_or(JValue::Null, |text| s(text.as_ref()))
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    JValue::Obj(vec![("raise".into(), s(name)), ("text".into(), s(text.to_string()))])
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}"))
}

fn opt_text(value: &JValue) -> Option<&str> {
    match value {
        JValue::Null => None,
        other => Some(text(other)),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| text(item).to_string()).collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn pairs_of(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Arr(items) => items
            .iter()
            .map(|item| match item {
                JValue::Arr(pair) if pair.len() == 2 => (text(&pair[0]).to_string(), text(&pair[1]).to_string()),
                other => panic!("쌍이 아님: {other:?}"),
            })
            .collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn os(value: &JValue) -> Os {
    if matches!(value, JValue::Bool(true)) { Os::Windows } else { Os::Other }
}

fn delegate<T>(result: Result<T, pm_core::delegate_errors::DelegateError>, ok: impl FnOnce(T) -> JValue) -> JValue {
    match result {
        Ok(value) => ok(value),
        Err(error) => raised("DelegateError", error.message()),
    }
}

// ── 묶음 ──

#[test]
fn render_rows_match_python() {
    check_bundle("render", &|row| match row.name {
        "shell_render::shlex_join" => {
            let argv = texts(&row.args[1]);
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            s(pm_core::shell_render::shlex_join(&refs))
        }
        "shell_render::shlex_quote" => s(pm_core::shell_render::shlex_quote(text(&row.args[1]))),
        other => panic!("모르는 이름 {other}"),
    });
}

/// 1.x 의 허용 목록에 더한 이름.
const ADDED_ENV: [&str; 4] = ["XDG_STATE_HOME", "CODEX_SQLITE_HOME", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];

#[test]
fn env_rows_match_python() {
    let dir = scratch("env");
    check_bundle("env", &|row| {
        assert_eq!(row.name, "delegate_env::child_env");
        let source = Env::from_pairs(pairs_of(&row.args[2]));
        match child_env::child_env(os(&row.args[0]), text(&row.args[1]), &source, &dir).expect("엔진 오류 없음") {
            // 1.x 가 넘기지 않던 이름은 빼고 견준다. 넘기는지는 `child_env` 의 시험이 본다.
            Ok(env) => JValue::Arr(env.iter().map(|(name, _)| name.to_string_lossy()).filter(|name| !ADDED_ENV.contains(&name.as_ref())).map(s).collect()),
            Err(error) => raised("DelegateError", error.message()),
        }
    });
    remove(&dir);
}

fn conf(value: &JValue) -> Vec<(String, String)> {
    pairs_of(value)
}

fn resolved(value: delegate_config::Resolved) -> JValue {
    JValue::Arr(vec![s(value.harness), s(value.model), opt_s(value.reasoning)])
}

#[test]
fn config_rows_match_python() {
    check_bundle("config", &|row| match row.name {
        "delegate_config::resolve_delegate" => delegate(
            delegate_config::resolve_delegate(
                &conf(&row.args[0]),
                text(&row.args[1]),
                text(&row.args[2]),
                opt_text(&row.args[3]),
                opt_text(&row.args[4]),
                opt_text(&row.args[5]),
            ),
            resolved,
        ),
        other => panic!("모르는 이름 {other}"),
    });
}

#[test]
fn every_bundle_has_rows() {
    let all = rows();
    for bundle in BUNDLES {
        assert!(all.iter().any(|row| row.bundle == bundle), "{bundle} 묶음에 줄이 없다");
    }
    for row in &all {
        assert!(BUNDLES.contains(&row.bundle), "{}번째 줄 모르는 묶음 {}", row.line, row.bundle);
    }
}

// ── 시험 폴더 ──

fn scratch(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dexec-parity-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn remove(dir: &Path) {
    std::fs::remove_dir_all(dir).unwrap();
}

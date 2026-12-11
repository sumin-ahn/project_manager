//! 파이썬 대조: `tools/twoway/gen_store_cases.py` 가 Python 판 티켓 저장·대여 기록 읽기를 입력마다 돌려 적은 결과와 Rust 결과가 같은가.
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 파일을 읽는 묶음은 같은 바이트를 시험 폴더에 써서 실제 읽기
//! 함수로 읽는다. 결과가 `{"raise": 이름, "text": 글}` 이면 Python 이 예외로 끝난 자리라 Rust 는 같은 이름·같은 글의 오류여야 한다
//! (경로는 `{leases}`·`{slot}`·`{workspace}` 자리 글로 바꿔 비교한다). Python 판과 다르게 가는 입력은 자료에 없고 모듈별 단위
//! 시험이 단언한다.

use pm_infra::env::Env;
use pm_infra::lease_store::{leased_sessions, session_name};
use pm_infra::paths::{display, home_at, leases_file, resolve_lenient};
use pm_infra::repo_coordinates::{canonicalize_path_notation, normalize_repo_path, RepoCoordError, RepoPath, SLOT_GIT_MARKER};
use pm_infra::repo_files::parse_staged_entries;
use pm_infra::ticket_store::{canonical_ticket_id, cluster_tickets, dominant_newline, ticket_document, ticket_newline};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::safe_load;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/store_cases.hex");
const LEASES_MARK: &str = "{leases}";
const SLOT_MARK: &str = "{slot}";
const WORKSPACE_MARK: &str = "{workspace}";
/// 파일을 쓰지 않는 묶음.
const PURE_GROUPS: [&str; 5] =
    ["canonicalize_path_notation", "dominant_newline", "ticket_document", "cluster_tickets", "parse_staged_entries"];
/// 시험 폴더에 파일을 쓰고 읽는 묶음.
const FILE_GROUPS: [&str; 5] = ["normalize_repo_path", "leased_sessions", "session_name", "ticket_newline", "canonical_ticket_id"];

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
    Str(String),
    List(Vec<J>),
    Obj(Vec<(&'static str, J)>),
}

impl J {
    fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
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

fn opt(text: Option<String>) -> J {
    text.map(s).unwrap_or(J::Null)
}

fn strs<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> J {
    J::List(items.into_iter().map(|x| s(x.as_ref())).collect())
}

fn raised(name: &str, text: impl Into<String>) -> J {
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

/// 파일 바이트 인자 — null 이면 파일이 없다.
fn arg_bytes(arg: &JValue) -> Option<Vec<u8>> {
    arg_opt(arg).map(unhex_bytes)
}

/// 사례 하나의 시험 홈 뿌리(실경로). `.project_manager/.local` 을 만든다.
fn fresh_root() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("store-parity-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join(".project_manager/.local")).unwrap();
    dir.canonicalize().unwrap()
}

/// 홈 뿌리에 슬롯 경로(`work/<repo>_<N>`)를 마디마다 붙인다.
fn slot_folder(root: &Path, slot: &str) -> PathBuf {
    slot.split('/').fold(root.to_path_buf(), |path, segment| path.join(segment))
}

/// 좌표가 선언한 슬롯 — 정규화 함수와 같은 접두 정규식(Python `_WORKTREE_PREFIX`).
fn declared_slot(path: &str) -> Option<String> {
    let prefix = regex::Regex::new(r"\A(?P<slot>work/[^/]+_\d+)(?:/.*)?\n?\z").unwrap();
    prefix.captures(&canonicalize_path_notation(path)).map(|found| found["slot"].to_string())
}

fn marked(text: &str, marks: &[(String, &str)]) -> String {
    marks.iter().fold(text.to_string(), |text, (path, mark)| text.replace(path.as_str(), mark))
}

fn pure_rule(name: &str, a: &[JValue]) -> Option<J> {
    Some(match name {
        "canonicalize_path_notation" => s(canonicalize_path_notation(arg_str(&a[0]))),
        "dominant_newline" => s(dominant_newline(arg_str(&a[0]), "\n")),
        "ticket_document" => {
            let fm = safe_load(arg_str(&a[0])).expect("머리말 YAML");
            s(ticket_document(&fm, arg_str(&a[1]), arg_str(&a[2])))
        }
        "cluster_tickets" => strs(cluster_tickets(&safe_load(arg_str(&a[0])).expect("묶음 YAML"))),
        "parse_staged_entries" => match parse_staged_entries(arg_str(&a[0])) {
            Ok(entries) => J::List(
                entries.into_iter().map(|entry| J::List(vec![s(entry.path), opt(entry.index_mode)])).collect(),
            ),
            Err(text) => raised("RepoFilesGitError", text),
        },
        _ => return None,
    })
}

fn write_record(root: &Path, data: Option<Vec<u8>>) -> PathBuf {
    let records = root.join(".project_manager").join(".local").join("worktree-leases.json");
    if let Some(data) = data {
        std::fs::write(&records, data).unwrap();
    }
    records
}

fn normalize_case(a: &[JValue]) -> J {
    let root = fresh_root();
    let JValue::Arr(slots) = &a[2] else { panic!("슬롯 목록") };
    // 슬롯 폴더는 git 작업 폴더 꼴(`.git` 포인터)로 만든다. 자료를 만든 Python 판은 `.git` 을 보지 않고, Rust 판은 `.git` 이 없는
    // 슬롯 폴더를 엔진 오류로 끝낸다(v1.10.1 의 확인, 그 갈래는 `repo_coordinates` 단위 시험이 본다).
    for slot in slots {
        let folder = slot_folder(&root, arg_str(slot));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(SLOT_GIT_MARKER), "gitdir: x\n").unwrap();
    }
    let records = write_record(&root, arg_bytes(&a[1]));
    let path = arg_str(&a[0]);
    let slot = declared_slot(path);
    let mut marks = vec![(display(&records), LEASES_MARK)];
    if let Some(slot) = &slot {
        marks.push((display(&slot_folder(&root, slot)), SLOT_MARK));
    }
    let result = match normalize_repo_path(path, &root) {
        Ok(RepoPath::Plain(text)) => J::List(vec![s(text), J::Null, J::Null]),
        Ok(RepoPath::Slot { relative, repo, workspace }) => {
            let expected = resolve_lenient(&slot_folder(&root, slot.as_deref().expect("슬롯 결과는 접두가 있다"))).unwrap();
            let shown = if workspace == expected { WORKSPACE_MARK.to_string() } else { display(&workspace) };
            J::List(vec![s(relative), s(repo), s(shown)])
        }
        Err(RepoCoordError::Coordinate(text)) => raised("RepoCoordinateError", marked(&text, &marks)),
        Err(RepoCoordError::Engine(error)) => raised(&error.kind, marked(&error.detail, &marks)),
    };
    std::fs::remove_dir_all(&root).unwrap();
    result
}

fn file_rule(name: &str, a: &[JValue]) -> J {
    if name == "normalize_repo_path" {
        return normalize_case(a);
    }
    let root = fresh_root();
    let home = home_at(&root, None, None).unwrap();
    let result = match name {
        "leased_sessions" => {
            let records = write_record(&root, arg_bytes(&a[0]));
            match leased_sessions(&records) {
                Ok(sessions) => strs(sessions),
                Err(error) => raised(error.type_name(), marked(&error.to_string(), &[(display(&records), LEASES_MARK)])),
            }
        }
        "session_name" => {
            let records = write_record(&root, arg_bytes(&a[3]));
            assert_eq!(records, leases_file(&home));
            let pairs: Vec<(&str, &str)> = [("PM_SESSION_NAME", &a[1]), ("CLAUDE_SESSION_NAME", &a[2])]
                .into_iter()
                .filter_map(|(key, value)| arg_opt(value).map(|value| (key, value)))
                .collect();
            match session_name(&home, &Env::from_pairs(pairs), arg_opt(&a[0])) {
                Ok(value) => opt(value),
                Err(error) => raised(&error.kind, marked(&error.detail, &[(display(&records), LEASES_MARK)])),
            }
        }
        "ticket_newline" => {
            let path = root.join("T-1-x.md");
            if let Some(data) = arg_bytes(&a[0]) {
                std::fs::write(&path, data).unwrap();
            }
            match ticket_newline(&path) {
                Ok(newline) => s(newline),
                Err(error) => raised(error.type_name(), error.to_string()),
            }
        }
        "canonical_ticket_id" => {
            let path = root.join(arg_str(&a[0]));
            if let Some(data) = arg_bytes(&a[1]) {
                std::fs::write(&path, data).unwrap();
            }
            match canonical_ticket_id(&path) {
                Ok(id) => opt(id),
                Err(error) => raised(&error.kind, error.detail),
            }
        }
        other => panic!("파일 묶음이 아니다: {other}"),
    };
    std::fs::remove_dir_all(&root).unwrap();
    result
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

fn mismatch(number: usize, name: &str, args: &[JValue], expected: &str, got: &str) -> String {
    format!("{number}행 {name}({args:?})\n  Python: {expected}\n  Rust:   {got}")
}

#[test]
fn pure_rules_match_python() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, name, args, expected) in rows() {
        let Some(got) = pure_rule(name, &args) else { continue };
        checked += 1;
        let got = got.dump();
        if got != expected {
            failures.push(mismatch(number, name, &args, &expected, &got));
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn file_reads_match_python() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for (number, name, args, expected) in rows() {
        if !FILE_GROUPS.contains(&name) {
            continue;
        }
        checked += 1;
        let got = file_rule(name, &args).dump();
        if got != expected {
            failures.push(mismatch(number, name, &args, &expected, &got));
        }
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

/// 자료의 모든 줄을 어느 한 규칙이 대조했는가. 모르는 묶음 이름이나 0건인 묶음이 있으면 실패다.
#[test]
fn every_fixture_row_is_checked() {
    let all = rows();
    let pure: Vec<usize> = all.iter().filter(|(_, name, args, _)| pure_rule(name, args).is_some()).map(|row| row.0).collect();
    let file: Vec<usize> = all.iter().filter(|(_, name, _, _)| FILE_GROUPS.contains(name)).map(|row| row.0).collect();
    assert!(pure.iter().all(|number| !file.contains(number)), "두 규칙이 같은 줄을 맡았다");
    let unowned: Vec<(usize, &str)> = all
        .iter()
        .filter(|row| !pure.contains(&row.0) && !file.contains(&row.0))
        .map(|row| (row.0, row.1))
        .collect();
    assert!(unowned.is_empty(), "어느 규칙도 대조하지 않은 줄 {}개: {unowned:?}", unowned.len());
    for group in PURE_GROUPS.iter().chain(FILE_GROUPS.iter()) {
        assert!(all.iter().any(|row| row.1 == *group), "자료에 0건인 묶음: {group}");
    }
}

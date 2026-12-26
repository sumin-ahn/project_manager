//! 파이썬 대조: `tools/twoway/gen_git_parse_cases.py` 가 Python 판 슬롯 git 조작의 git 출력 해석·검사 규칙을 입력마다 돌려 적은
//! 결과와 Rust 결과가 같은가 (T-1114 설계 6.3절).
//!
//! 자료 한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 결과는 반환값 JSON 또는 `{"raise": 예외 이름, "text": 글}` 이다.
//! Python 가짜 실행기의 출력은 표준 출력 뒤 표준 오류를 붙인 받은 글이고, Rust 는 표준 출력과 받은 글을 따로 받는다(설계 6.1절
//! R1~R4). `stderr_noise` 묶음의 기대값은 표준 출력만 준 Python 결과다(R2). 모든 줄과 묶음이 대조됐는지는 두 시험이 본다.

use pm_core::slot_git_rules::{
    apply_git_snapshot, branch_from_symref, branch_stash_count, check_tree_folder, children_of, config_bool,
    git_remote_identity, gitlink_tags, gitlink_tags_argv, left_right_counts, normalize_folders, not_cone_refused,
    parent_record, parent_records, parse_submodule_entries, parse_submodule_paths, parse_worktree_porcelain,
    porcelain_status_lines, preserved_records, require_sparse_version, sparse_list, stash_subjects, stripped_value,
    submodule_pins, timeout_setting, BranchRecords, TimeoutSetting,
};
use pm_core::worktree_records::{Lease, SlotFoldersRefused};
use pm_pycompat::pyjson::{loads, JValue};

const FIXTURE: &str = include_str!("fixtures/git_parse_cases.hex");
/// 자료의 묶음 이름(생성기 `GROUPS` 와 같은 순서).
const GROUPS: [&str; 18] = [
    "worktree_porcelain",
    "submodule_entries",
    "submodule_paths",
    "status_lines",
    "normalize_folders",
    "sparse_version",
    "tree_folders",
    "sparse_list",
    "gitlink_tags",
    "parent_records",
    "preserved_records",
    "stash_count",
    "left_right",
    "symref_branch",
    "remote_identity",
    "submodule_timeout",
    "apply_snapshot",
    "stderr_noise",
];
/// 생성기의 대상·비교 ref·저장소 이름(`TARGET`·`TREE_REF`·`PRESERVED_REPO`).
const TARGET: &str = "work/R_1";
const TREE_REF: &str = "origin/main";
const PRESERVED_REPO: &str = "R";
/// `_resolve_submodule_timeout` 의 기본 초.
const SUBMODULE_TIMEOUT_DEFAULT_SECONDS: u64 = 3600;
/// `symbolic-ref -q HEAD` 의 분리 HEAD 종료 코드.
const SYMREF_DETACHED_RC: i64 = 1;

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn rows() -> Vec<(&'static str, JValue, JValue)> {
    FIXTURE
        .lines()
        .map(|line| {
            let mut parts = line.split('\t');
            let group = parts.next().unwrap();
            let args = loads(&unhex(parts.next().unwrap())).unwrap();
            let expected = loads(&unhex(parts.next().unwrap())).unwrap();
            assert!(parts.next().is_none(), "{line}");
            (group, args, expected)
        })
        .collect()
}

// ── 값 꼴 ────────────────────────────────────────────────────────────────

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt(text: Option<String>) -> JValue {
    text.map_or(JValue::Null, JValue::Str)
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn int(value: u64) -> JValue {
    JValue::Int(i128::from(value))
}

fn raised(name: &str, text: String) -> JValue {
    JValue::Obj(vec![("raise".to_string(), s(name)), ("text".to_string(), JValue::Str(text))])
}

fn refused<T>(result: Result<T, SlotFoldersRefused>, ok: impl FnOnce(T) -> JValue) -> JValue {
    match result {
        Ok(value) => ok(value),
        Err(error) => raised("SlotFoldersRefused", error.to_string()),
    }
}

fn branch_parent<T>(result: Result<T, String>, ok: impl FnOnce(T) -> JValue) -> JValue {
    match result {
        Ok(value) => ok(value),
        Err(text) => raised("BranchParentError", text),
    }
}

fn records_json(records: &BranchRecords) -> JValue {
    JValue::Obj(
        records
            .iter()
            .map(|(branch, values)| (branch.clone(), JValue::Obj(values.iter().map(|(key, value)| (key.clone(), s(value))).collect())))
            .collect(),
    )
}

// ── 입력 꼴 ──────────────────────────────────────────────────────────────

fn arg(args: &JValue, index: usize) -> &JValue {
    let JValue::Arr(items) = args else { panic!("입력은 목록: {args:?}") };
    &items[index]
}

fn text(args: &JValue, index: usize) -> &str {
    arg(args, index).as_str().unwrap_or_else(|| panic!("{index} 번째 입력은 글: {args:?}"))
}

fn code(args: &JValue, index: usize) -> i32 {
    i32::try_from(arg(args, index).as_int().expect("종료 코드")).unwrap()
}

fn text_list(value: &JValue) -> Vec<String> {
    let JValue::Arr(items) = value else { panic!("글 목록: {value:?}") };
    items.iter().map(|item| item.as_str().unwrap().to_string()).collect()
}

/// 가짜 실행기의 답 `[rc, 표준 출력, 표준 오류]` 의 (rc, 표준 출력, 받은 글).
fn answer(args: &JValue, first: usize) -> (i32, String, String) {
    let stdout = text(args, first + 1).to_string();
    let received = format!("{stdout}{}", text(args, first + 2));
    (code(args, first), stdout, received)
}

// ── 묶음별 Rust 결과 ─────────────────────────────────────────────────────

fn rust_result(group: &str, args: &JValue) -> JValue {
    match group {
        "worktree_porcelain" => JValue::Arr(
            parse_worktree_porcelain(text(args, 0))
                .into_iter()
                .map(|entry| JValue::Arr(vec![JValue::Str(entry.path), opt(entry.branch), JValue::Bool(entry.detached), JValue::Bool(entry.bare)]))
                .collect(),
        ),
        "submodule_entries" => JValue::Arr(
            parse_submodule_entries(text(args, 0)).into_iter().map(|(flag, path)| strings(&[flag.to_string(), path])).collect(),
        ),
        "submodule_paths" => strings(&parse_submodule_paths(text(args, 0))),
        "status_lines" => strings(&porcelain_status_lines(text(args, 0))),
        "normalize_folders" => refused(normalize_folders(&text_list(arg(args, 0)), TARGET), |folders| strings(&folders)),
        "sparse_version" => {
            let (rc, stdout, received) = answer(args, 0);
            refused(require_sparse_version(rc, &stdout, &received, TARGET), |()| JValue::Null)
        }
        "tree_folders" => {
            let (rc, stdout, received) = answer(args, 1);
            refused(check_tree_folder(text(args, 0), TREE_REF, rc, &stdout, &received, TARGET), |()| JValue::Null)
        }
        "sparse_list" => refused(sparse_list_result(args), |folders| folders.map_or(JValue::Null, |folders| strings(&folders))),
        "gitlink_tags" => {
            let paths = match arg(args, 0) {
                JValue::Null => None,
                paths => Some(text_list(paths)),
            };
            let (rc, stdout, received) = answer(args, 1);
            let tags = refused(gitlink_tags(TARGET, rc, &stdout, &received), |tags| {
                JValue::Arr(tags.iter().map(|(path, tag)| strings(&[path, tag])).collect())
            });
            JValue::Obj(vec![("argv".to_string(), strings(&gitlink_tags_argv(paths.as_deref()))), ("tags".to_string(), tags)])
        }
        "parent_records" => {
            let (rc, stdout, received) = answer(args, 0);
            let branch = text(args, 3);
            let records = parent_records(rc, &stdout, &received);
            let read = branch_parent(records.clone().and_then(|records| parent_record(branch, &records)), |record| {
                record.map_or(JValue::Null, |record| {
                    JValue::Obj(vec![("name".to_string(), JValue::Str(record.name)), ("fork".to_string(), opt(record.fork))])
                })
            });
            let children = branch_parent(records.clone().map(|records| children_of(&records, branch)), |children| strings(&children));
            JValue::Obj(vec![
                ("records".to_string(), branch_parent(records, |records| records_json(&records))),
                ("read".to_string(), read),
                ("children".to_string(), children),
            ])
        }
        "preserved_records" => {
            let (rc, stdout, received) = answer(args, 0);
            branch_parent(preserved_records(PRESERVED_REPO, rc, &stdout, &received), |records| records_json(&records))
        }
        "stash_count" => {
            let (rc, stdout, received) = answer(args, 0);
            branch_parent(stash_subjects(rc, &stdout, &received), |subjects| {
                let count = branch_stash_count(&subjects, text(args, 3));
                JValue::Obj(vec![("subjects".to_string(), strings(&subjects)), ("count".to_string(), int(count as u64))])
            })
        }
        "left_right" => {
            let (rc, stdout, received) = answer(args, 0);
            branch_parent(left_right_counts(TREE_REF, "main", rc, &stdout, &received), |(left, right)| JValue::Arr(vec![int(left), int(right)]))
        }
        "symref_branch" => match arg(args, 0).as_int() {
            Some(0) => opt(branch_from_symref(text(args, 1))),
            Some(rc) if rc == i128::from(SYMREF_DETACHED_RC) => JValue::Null,
            other => panic!("자료에 없는 종료 코드: {other:?}"),
        },
        "remote_identity" => match git_remote_identity(text(args, 0)) {
            Ok(identity) => JValue::Arr(vec![
                JValue::Str(identity.kind),
                JValue::Str(identity.host),
                identity.port.map_or(JValue::Null, |port| int(u64::from(port))),
                JValue::Str(identity.path),
            ]),
            Err(text) => raised("값 오류", text),
        },
        "submodule_timeout" => match timeout_setting(arg(args, 0).as_str(), SUBMODULE_TIMEOUT_DEFAULT_SECONDS) {
            TimeoutSetting::Unlimited => JValue::Null,
            TimeoutSetting::Seconds(digits) => digits.parse::<i128>().map_or(JValue::BigInt(digits), JValue::Int),
        },
        "apply_snapshot" => {
            let mut lease = Lease {
                slot: TARGET.into(),
                repo: "R".into(),
                session: String::new(),
                started: "t".into(),
                state: "leased".into(),
                git: Some(arg(args, 3).clone()),
                role: text(args, 0).into(),
                bound: false,
                verify: None,
                editing: Vec::new(),
                waiting: Vec::new(),
                extra: Vec::new(),
            };
            let snapshot = match arg(args, 2) {
                JValue::Null => None,
                snapshot => Some(snapshot.clone()),
            };
            apply_git_snapshot(&mut lease, snapshot, arg(args, 1).as_str());
            lease.git.unwrap_or(JValue::Null)
        }
        "stderr_noise" => stderr_noise(args),
        other => panic!("모르는 묶음: {other}"),
    }
}

/// `slot_folders` — 설정 둘(`[rc, 표준 출력]`, 표준 오류 없음)과 목록 답.
fn sparse_list_result(args: &JValue) -> Result<Option<Vec<String>>, SlotFoldersRefused> {
    let setting = |index: usize, key: &str| {
        let pair = arg(args, index);
        let stdout = text(pair, 1);
        config_bool(key, code(pair, 0), stdout, stdout, TARGET)
    };
    if setting(0, "core.sparseCheckout")? != Some(true) {
        return Ok(None);
    }
    if setting(1, "core.sparseCheckoutCone")? != Some(true) {
        return Err(not_cone_refused(TARGET));
    }
    let (rc, stdout, received) = answer(arg(args, 2), 0);
    sparse_list(TARGET, rc, &stdout, &received).map(Some)
}

/// 종료 코드 0 에 표준 오류가 섞인 입력 — 값은 표준 출력에서, 메시지 몫은 받은 글로 준다.
fn stderr_noise(args: &JValue) -> JValue {
    let (rc, stdout, received) = answer(args, 1);
    assert_eq!(rc, 0, "{args:?}");
    match text(args, 0) {
        "resolve_base_commit" | "slot_head" => opt(stripped_value(&stdout)),
        "left_right_counts" => branch_parent(left_right_counts(TREE_REF, "main", rc, &stdout, &received), |(left, right)| {
            JValue::Arr(vec![int(left), int(right)])
        }),
        "current_branch" => opt(branch_from_symref(&stdout)),
        "submodule_pins" => JValue::Arr(submodule_pins(&stdout).iter().map(|(path, pin)| strings(&[path, pin])).collect()),
        "parent_records" => branch_parent(parent_records(rc, &stdout, &received), |records| records_json(&records)),
        other => panic!("모르는 함수: {other}"),
    }
}

#[test]
fn rows_match_python() {
    let rows = rows();
    let mut mismatches = Vec::new();
    let mut compared = vec![0usize; GROUPS.len()];
    for (group, args, expected) in &rows {
        let actual = rust_result(group, args);
        if actual != *expected {
            mismatches.push(format!("{group} {args:?}\n  Python {expected:?}\n  Rust   {actual:?}"));
        }
        let index = GROUPS.iter().position(|name| name == group).unwrap_or_else(|| panic!("모르는 묶음: {group}"));
        compared[index] += 1;
    }
    assert!(mismatches.is_empty(), "{} / {} 줄이 다르다:\n{}", mismatches.len(), rows.len(), mismatches.join("\n"));
    // 모든 줄을 맞댔고, 묶음마다 맞댄 줄이 있다.
    assert_eq!(compared.iter().sum::<usize>(), rows.len());
    for (group, count) in GROUPS.iter().zip(&compared) {
        assert!(*count > 0, "맞댄 줄이 없는 묶음: {group}");
    }
}

#[test]
fn every_group_has_rows_and_no_unknown_group() {
    let rows = rows();
    for group in GROUPS {
        let count = rows.iter().filter(|(name, _, _)| *name == group).count();
        assert!(count > 0, "자료에 묶음 {group} 이 없다");
    }
    let unknown: Vec<&str> = rows.iter().map(|(name, _, _)| *name).filter(|name| !GROUPS.contains(name)).collect();
    assert!(unknown.is_empty(), "모르는 묶음: {unknown:?}");
}

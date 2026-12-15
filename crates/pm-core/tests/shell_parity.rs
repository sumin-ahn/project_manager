//! 파이썬 대조: `tools/twoway/gen_shell_cases.py` 가 Python 판 셸·git 명령 판정 규칙(R7-01)을 입력마다 돌린 결과와 Rust 판 결과가
//! 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 인자 목록이고 결과는 `{"value": 값}` 이거나
//! `{"raise": 예외 이름, "text": 글}` 이다. 묶음마다 시험 하나가 그 묶음 줄을 모두 대조하고, `every_bundle_has_rows` 가 묶음 목록의
//! 묶음마다 줄이 있는지와 목록 밖 묶음·모르는 이름이 없는지 본다. Rust 판이 다르게 가는 입력(설계 D2·D4·D6·D7·D8, PM 확인 2)은
//! 생성기가 자료에서 뺐다.

use pm_core::git_policy::{self as git, GuardCase, Identity, Judgment, Verdict};
use pm_core::hook_wire::{check_wire_type, wire_shell, WireError, WireKind};
use pm_core::platform::Os;
use pm_core::session_identity::session_task;
use pm_core::shell_command::{command_word_index, indirect_executor, shell_git_command, unexpanded_parameters};
use pm_core::shell_lex::{lex, LexConfig, BASH, CMD, HEREDOC, POSIX_SPLIT, POWERSHELL};
use pm_core::shell_read::{
    git_bash_drive_path, git_prefilter_text, hidden_target_change, merge_shell_readings, normalize_line_continuations, normalize_path_notation,
    persistent_cd_prefilter, shell_check, shell_segments, strip_heredoc_bodies, without_redirections, Operator, ShellGitInvocation,
    ShellParseResult, Syntax,
};
use pm_core::shell_removal::{
    file_removal_shape, indirect_file_removal_argvs, indirect_words, is_file_removal_word, protected_removal_kind, shell_file_removal_argv,
    shell_indirect_file_removal_argvs, shell_removal_calls, ProtectedKind, RemovalScope, RemovalShape,
};
use pm_pycompat::pyfnmatch::fnmatchcase;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};

const FIXTURE: &str = include_str!("fixtures/shell_cases.hex");
const BUNDLES: [&str; 24] = [
    "read", "read_windows", "lex", "fnmatchcase", "drive", "unexpanded", "shell_check", "file_removal_shape", "protected_removal_kind",
    "shell_removal_calls", "merge_shell_readings", "git_arguments", "option_given", "git_pathspecs", "forms", "git_writes_slot",
    "guard_case_for", "guard_stop_reason", "grant_forgery_in_command", "tool_input_strings", "strongest_judgment", "session_task",
    "check_wire_type", "wire_shell",
];

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`.
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::BigInt(text) => text.clone(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        JValue::Float(number) => panic!("결과에 없는 실수: {number}"),
    }
}

struct Row {
    line: usize,
    bundle: String,
    name: String,
    args: Vec<JValue>,
    result: JValue,
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "{}번 줄 칸 수", index + 1);
            let JValue::Arr(args) = loads(&unhex(fields[2])).expect("입력 JSON") else { panic!("{}번 줄 입력이 목록이 아님", index + 1) };
            Row { line: index + 1, bundle: fields[0].into(), name: fields[1].into(), args, result: loads(&unhex(fields[3])).expect("결과 JSON") }
        })
        .collect()
}

// ── 값 만들기·읽기 ──────────────────────────────────────────────────────────

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn b(flag: bool) -> JValue {
    JValue::Bool(flag)
}

fn strings(values: &[String]) -> JValue {
    JValue::Arr(values.iter().map(|value| s(value.as_str())).collect())
}

fn opt<T>(value: Option<T>, convert: impl FnOnce(T) -> JValue) -> JValue {
    value.map_or(JValue::Null, convert)
}

fn value(inner: JValue) -> JValue {
    JValue::Obj(vec![("value".into(), inner)])
}

fn raised(kind: &str, text: impl Into<String>) -> JValue {
    JValue::Obj(vec![("raise".into(), s(kind)), ("text".into(), s(text))])
}

fn text(value: &JValue) -> String {
    value.as_str().unwrap_or_else(|| panic!("글이 아님: {value:?}")).to_string()
}

fn list(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    list(value).iter().map(text).collect()
}

fn flag(value: &JValue) -> bool {
    match value {
        JValue::Bool(flag) => *flag,
        other => panic!("참거짓이 아님: {other:?}"),
    }
}

fn opt_flag(value: &JValue) -> Option<bool> {
    match value {
        JValue::Null => None,
        other => Some(flag(other)),
    }
}

fn syntax(name: &str) -> Syntax {
    match name {
        "bash" => Syntax::Bash,
        "powershell" => Syntax::PowerShell,
        "cmd" => Syntax::Cmd,
        other => panic!("모르는 문법 {other}"),
    }
}

fn scope(name: &str) -> RemovalScope {
    match name {
        "self" => RemovalScope::SelfPath,
        "contents" => RemovalScope::Contents,
        "into" => RemovalScope::Into,
        other => panic!("모르는 범위 {other}"),
    }
}

fn shape_json(shape: RemovalShape) -> JValue {
    JValue::Arr(vec![
        s(shape.verb),
        JValue::Arr(shape.targets.into_iter().map(|target| JValue::Arr(vec![s(target.token), s(target.scope.as_str())])).collect()),
        b(shape.unresolved_is_destructive),
    ])
}

fn argvs_json(argvs: Vec<Vec<String>>) -> JValue {
    JValue::Arr(argvs.iter().map(|argv| strings(argv)).collect())
}

fn invocation_json(call: &ShellGitInvocation) -> JValue {
    JValue::Arr(vec![s(call.cwd.to_string_lossy()), strings(&call.argv), b(call.certain), b(call.target_repo_certain)])
}

fn invocation(value: &JValue) -> ShellGitInvocation {
    let items = list(value);
    ShellGitInvocation { cwd: PathBuf::from(text(&items[0])), argv: texts(&items[1]), certain: flag(&items[2]), target_repo_certain: flag(&items[3]) }
}

// ── 판독 합본 ────────────────────────────────────────────────────────────

fn command_parts(segment: &[String], os: Os) -> JValue {
    let (cleaned, redirected) = without_redirections(segment);
    let argv: Vec<String> = cleaned.iter().map(|value| normalize_path_notation(value)).collect();
    let index = command_word_index(&argv, os);
    let removal = shell_file_removal_argv(&argv, os);
    let (indirect, moves) = shell_indirect_file_removal_argvs(&argv, os);
    JValue::Arr(vec![
        b(redirected),
        if argv == segment { JValue::Null } else { strings(&argv) },
        opt(shell_git_command(&argv, os), |found| JValue::Arr(vec![JValue::Int(found.index as i128), b(found.certain), b(found.target_repo_env_override)])),
        JValue::Int(index as i128),
        opt(indirect_executor(&argv, index, os), |(name, args)| JValue::Arr(vec![s(name), strings(&args)])),
        opt(removal.clone(), |argv| strings(&argv)),
        opt(removal.and_then(|argv| file_removal_shape(&argv, os)), shape_json),
        JValue::Arr(vec![argvs_json(indirect), b(moves)]),
    ])
}

/// 판독 합본의 앞 다섯 칸(heredoc 을 지운 글, 그 불확실, 줄 이음을 합친 글, 잔존 cd 앞 거르기, 앞 거르기 글의 삭제 낱말)과 합친 글.
fn reading_head(command: &str, syntax: Syntax, os: Os) -> (Vec<JValue>, String) {
    let (stripped, heredoc_uncertain) = strip_heredoc_bodies(command);
    let joined = normalize_line_continuations(&stripped, syntax);
    let prefilter = git_prefilter_text(&joined);
    let removal_words: Vec<String> = indirect_words(&prefilter).into_iter().filter(|word| is_file_removal_word(word, os)).collect();
    let head = vec![
        if stripped == command { JValue::Null } else { s(stripped.as_str()) },
        b(heredoc_uncertain),
        if joined == stripped { JValue::Null } else { s(joined.as_str()) },
        b(persistent_cd_prefilter(&prefilter)),
        strings(&removal_words),
    ];
    (head, joined)
}

fn reading(command: &str, syntax: Syntax, os: Os) -> JValue {
    let (mut out, joined) = reading_head(command, syntax, os);
    match shell_segments(&joined, syntax) {
        None => out.extend([JValue::Null, argvs_json(indirect_file_removal_argvs(&joined, false, os))]),
        Some(read) => {
            let words: Vec<String> = read.segments.iter().flatten().cloned().collect();
            out.extend([
                JValue::Arr(read.segments.iter().map(|segment| strings(segment)).collect()),
                JValue::Arr(read.operators.iter().map(|operator| s(operator.as_str())).collect()),
                b(hidden_target_change(&words)),
                JValue::Arr(read.segments.iter().map(|segment| command_parts(segment, os)).collect()),
            ]);
        }
    }
    value(JValue::Arr(out))
}

// ── 묶음마다 ─────────────────────────────────────────────────────────────

fn lex_config(name: &str) -> &'static LexConfig {
    match name {
        "bash" => &BASH,
        "powershell" => &POWERSHELL,
        "cmd" => &CMD,
        "heredoc" => &HEREDOC,
        "posix" => &POSIX_SPLIT,
        other => panic!("모르는 설정 {other}"),
    }
}

fn operator(value: &JValue) -> Option<Operator> {
    match value {
        JValue::Null => None,
        other => Some(match text(other).as_str() {
            "&&" => Operator::And,
            "||" => Operator::Or,
            ";" => Operator::Seq,
            "\n" => Operator::Newline,
            "|" => Operator::Pipe,
            unknown => panic!("모르는 이음 기호 {unknown:?}"),
        }),
    }
}

fn protected_kind(name: &str) -> ProtectedKind {
    match name {
        "slot" => ProtectedKind::Slot,
        "slot-git" => ProtectedKind::SlotGit,
        "shared" => ProtectedKind::Shared,
        other => panic!("모르는 종류 {other}"),
    }
}

fn parse_reading(value: &JValue) -> ShellParseResult {
    let items = list(value);
    let calls = |index: usize| list(&items[index]).iter().map(invocation).collect::<Vec<_>>();
    ShellParseResult {
        invocations: calls(0),
        engine_invocations: calls(1),
        removal_invocations: calls(2),
        persistent_cd: flag(&items[3]),
        uncertain: flag(&items[4]),
        reason: text(&items[5]),
    }
}

fn reading_json(result: &ShellParseResult) -> JValue {
    let calls = |found: &[ShellGitInvocation]| JValue::Arr(found.iter().map(invocation_json).collect());
    JValue::Arr(vec![
        calls(&result.invocations),
        calls(&result.engine_invocations),
        calls(&result.removal_invocations),
        b(result.persistent_cd),
        b(result.uncertain),
        s(result.reason.as_str()),
    ])
}

fn git_arguments_json(arguments: &git::GitArguments) -> JValue {
    JValue::Arr(vec![
        JValue::Arr(arguments.options.iter().map(|(name, given)| JValue::Arr(vec![s(name.as_str()), opt(given.clone(), s)])).collect()),
        strings(&arguments.operands),
        opt(arguments.paths.as_ref(), |paths| strings(paths)),
    ])
}

fn guard_case(name: &str) -> GuardCase {
    [
        GuardCase::FolderUnknown,
        GuardCase::LiteralArguments,
        GuardCase::BranchCreate,
        GuardCase::SlotRemove,
        GuardCase::AskUser,
        GuardCase::GrantForgery,
        GuardCase::SlotNoTask,
        GuardCase::SlotNotOwned,
        GuardCase::DelegatedTask,
        GuardCase::NoOpenTodo,
    ]
    .into_iter()
    .find(|case| case.as_str() == name)
    .unwrap_or_else(|| panic!("모르는 거부 경우 {name}"))
}

fn identity(name: &str) -> Identity {
    [Identity::Slot, Identity::Worktree, Identity::SharedRepo, Identity::PmHome, Identity::Foreign, Identity::NonRepo]
        .into_iter()
        .find(|identity| identity.as_str() == name)
        .unwrap_or_else(|| panic!("모르는 정체 {name}"))
}

fn verdict(name: &str) -> Verdict {
    [Verdict::Ok, Verdict::Warn, Verdict::Deny].into_iter().find(|verdict| verdict.as_str() == name).unwrap_or_else(|| panic!("모르는 판정 {name}"))
}

fn judgment(value: &JValue) -> Judgment {
    Judgment {
        verdict: verdict(&text(value.get("verdict").expect("verdict"))),
        cwd_identity: identity(&text(value.get("cwd_identity").expect("cwd_identity"))),
        destructive: value.get("code").is_some(),
        case: value.get("case").map(|case| guard_case(&text(case))),
        reason: text(value.get("reason").expect("reason")),
    }
}

/// Python 판 판정 dict 꼴(키 차례 verdict, cwd_identity, code, case, reason).
fn judgment_pairs(judgment: &Judgment) -> Vec<(String, JValue)> {
    let mut pairs = vec![("verdict".to_string(), s(judgment.verdict.as_str())), ("cwd_identity".to_string(), s(judgment.cwd_identity.as_str()))];
    if judgment.destructive {
        pairs.push(("code".into(), s(git::DESTRUCTIVE_DENY_CODE)));
    }
    if let Some(case) = judgment.case {
        pairs.push(("case".into(), s(case.as_str())));
    }
    pairs.push(("reason".into(), s(judgment.reason.as_str())));
    pairs
}

fn wire_kind(value: &JValue) -> WireKind {
    let items = list(value);
    assert_eq!(text(&items[0]), "type");
    match text(&items[1]).as_str() {
        "str" => WireKind::Str,
        "bool" => WireKind::Bool,
        "int" => WireKind::Int,
        "dict" => WireKind::Dict,
        "None" => WireKind::None,
        other => panic!("모르는 형 {other}"),
    }
}

fn wire_result(result: Result<(), WireError>) -> JValue {
    match result {
        Ok(()) => value(JValue::Null),
        Err(WireError::Type(message)) => raised("TypeError", message),
        Err(WireError::Value(message)) => raised("ValueError", message),
    }
}

type Form = fn(&[String]) -> Option<git::DestructiveForm>;

fn form(name: &str) -> Option<Form> {
    Some(match name {
        "branch_form" => git::branch_form,
        "reset_form" => git::reset_form,
        "restore_form" => git::restore_form,
        "clean_form" => git::clean_form,
        "stash_form" => git::stash_form,
        "push_form" => git::push_form,
        "update_ref_form" => git::update_ref_form,
        "symbolic_ref_form" => git::symbolic_ref_form,
        "checkout_index_form" => git::checkout_index_form,
        "read_tree_form" => git::read_tree_form,
        _ => return None,
    })
}

/// 줄 하나의 Rust 결과. 모르는 묶음·이름이면 None.
fn rust_result(row: &Row) -> Option<JValue> {
    let a = &row.args;
    Some(match (row.bundle.as_str(), row.name.as_str()) {
        ("read", "shell_read") => reading(&text(&a[0]), syntax(&text(&a[1])), Os::Other),
        ("read_windows", "shell_read") => reading(&text(&a[0]), syntax(&text(&a[1])), Os::Windows),
        ("read", "shell_read_head") => value(JValue::Arr(reading_head(&text(&a[0]), syntax(&text(&a[1])), Os::Other).0)),
        ("read_windows", "shell_read_head") => value(JValue::Arr(reading_head(&text(&a[0]), syntax(&text(&a[1])), Os::Windows).0)),
        ("lex", "lex") => match lex(&text(&a[0]), lex_config(&text(&a[1]))) {
            Ok(tokens) => value(JValue::Arr(tokens.into_iter().map(|token| s(token.text)).collect())),
            Err(error) => raised("ValueError", error.to_string()),
        },
        ("fnmatchcase", "fnmatchcase") => value(b(fnmatchcase(&text(&a[0]), &text(&a[1])))),
        ("drive", "git_bash_drive_path") => value(s(git_bash_drive_path(&text(&a[0])))),
        ("unexpanded", "unexpanded_parameters") => value(strings(&unexpanded_parameters(&text(&a[0])))),
        ("shell_check", "shell_check") => value(opt(shell_check(operator(&a[0]), opt_flag(&a[1])), b)),
        ("file_removal_shape", "file_removal_shape") => value(opt(file_removal_shape(&texts(&a[0]), Os::Other), shape_json)),
        ("protected_removal_kind", "protected_removal_kind") => {
            let entries: Vec<(PathBuf, ProtectedKind)> =
                list(&a[2]).iter().map(|entry| (PathBuf::from(text(&list(entry)[0])), protected_kind(&text(&list(entry)[1])))).collect();
            value(opt(protected_removal_kind(Path::new(&text(&a[0])), scope(&text(&a[1])), &entries, Os::Other), |kind| s(kind.as_str())))
        }
        ("shell_removal_calls", "shell_removal_calls") => {
            let repos: Vec<PathBuf> = texts(&a[0]).into_iter().map(PathBuf::from).collect();
            value(JValue::Arr(shell_removal_calls(&repos, flag(&a[1]), &texts(&a[2]), Os::Other).iter().map(invocation_json).collect()))
        }
        ("merge_shell_readings", "merge_shell_readings") => {
            let mut readings = list(&a[0]).iter().map(parse_reading);
            let first = readings.next().expect("첫 읽기");
            value(reading_json(&merge_shell_readings(first, readings.collect())))
        }
        ("git_arguments", "git_arguments") => {
            let long = texts(&a[2]);
            let long: Vec<&str> = long.iter().map(String::as_str).collect();
            let stop = a[3].as_int().map(|number| number as usize);
            value(git_arguments_json(&git::git_arguments(&texts(&a[0]), &text(&a[1]), &long, stop)))
        }
        ("option_given", "option_given") => {
            let parsed = list(&a[0]);
            let options = list(&parsed[0]).iter().map(|option| (text(&list(option)[0]), list(option)[1].as_str().map(str::to_string))).collect();
            let paths = match &parsed[2] {
                JValue::Null => None,
                other => Some(texts(other)),
            };
            let arguments = git::GitArguments { options, operands: texts(&parsed[1]), paths };
            let names = texts(&a[1]);
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            value(b(git::option_given(&arguments, &names)))
        }
        ("git_pathspecs", "git_pathspecs") => value(strings(&git::git_pathspecs(&text(&a[0]), &texts(&a[1])))),
        ("forms", name) => value(opt(form(name)?(&texts(&a[0])), |found| JValue::Arr(vec![s(found.label), s(found.case.as_str())]))),
        ("git_writes_slot", "git_writes_slot") => value(b(git::git_writes_slot(&text(&a[0]), &texts(&a[1])))),
        ("guard_case_for", "guard_case_for") => value(s(guard_case(&text(&a[0])).for_thread(flag(&a[1])).as_str())),
        ("guard_stop_reason", "guard_stop_reason") => {
            let cases: Vec<GuardCase> = texts(&a[0]).iter().map(|case| guard_case(case)).collect();
            value(s(git::guard_stop_reason(&cases, &text(&a[1]), flag(&a[2]), &texts(&a[3]))))
        }
        ("grant_forgery_in_command", "grant_forgery_in_command") => {
            value(opt(git::grant_forgery_in_command(&text(&a[0])), |found| JValue::Obj(judgment_pairs(&found))))
        }
        ("tool_input_strings", "tool_input_strings") => value(strings(&git::tool_input_strings(&a[0]))),
        ("strongest_judgment", "strongest_judgment") => {
            let judgments: Vec<Judgment> = list(&a[0]).iter().map(judgment).collect();
            match git::strongest_judgment(&judgments) {
                Some(found) => {
                    let mut pairs = judgment_pairs(&found);
                    pairs.sort_by(|left, right| left.0.cmp(&right.0));
                    value(JValue::Arr(pairs.into_iter().map(|(key, item)| JValue::Arr(vec![s(key), item])).collect()))
                }
                None => raised("ValueError", "max() iterable argument is empty"),
            }
        }
        ("session_task", "session_task") => {
            let session = a[1].as_str();
            value(match session_task(list(&a[0]), session) {
                Ok(task) => JValue::Arr(vec![s(task), JValue::Null]),
                Err(miss) => JValue::Arr(vec![JValue::Null, s(miss.reason())]),
            })
        }
        ("check_wire_type", "check_wire_type") => {
            let expected: Vec<WireKind> = list(&a[2]).iter().map(wire_kind).collect();
            wire_result(check_wire_type(&text(&a[0]), &a[1], &expected))
        }
        ("wire_shell", "wire_shell") => wire_result(wire_shell(&a[0]).map(|_| ())),
        _ => return None,
    })
}

fn check_bundle(bundle: &str) {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        checked += 1;
        let got = rust_result(row).unwrap_or_else(|| panic!("{}번 줄 모르는 이름 {} {}", row.line, row.bundle, row.name));
        let (got, want) = (compact(&got), compact(&row.result));
        if got != want && failures.len() < 20 {
            failures.push(format!("{}번 줄 {} {}: 입력 {}\n  Rust   {got}\n  Python {want}", row.line, row.bundle, row.name, compact(&JValue::Arr(row.args.clone()))));
        }
    }
    assert!(checked > 0, "{bundle} 묶음 줄이 없음");
    assert!(failures.is_empty(), "{bundle} 불일치(처음 20건):\n{}", failures.join("\n"));
}

macro_rules! bundle_tests {
    ($($test:ident => $bundle:literal),* $(,)?) => {
        $(#[test] fn $test() { check_bundle($bundle); })*
    };
}

bundle_tests! {
    read_matches_python => "read",
    read_windows_matches_python => "read_windows",
    lex_matches_python => "lex",
    fnmatchcase_matches_python => "fnmatchcase",
    drive_matches_python => "drive",
    unexpanded_matches_python => "unexpanded",
    shell_check_matches_python => "shell_check",
    file_removal_shape_matches_python => "file_removal_shape",
    protected_removal_kind_matches_python => "protected_removal_kind",
    shell_removal_calls_matches_python => "shell_removal_calls",
    merge_shell_readings_matches_python => "merge_shell_readings",
    git_arguments_matches_python => "git_arguments",
    option_given_matches_python => "option_given",
    git_pathspecs_matches_python => "git_pathspecs",
    forms_match_python => "forms",
    git_writes_slot_matches_python => "git_writes_slot",
    guard_case_for_matches_python => "guard_case_for",
    guard_stop_reason_matches_python => "guard_stop_reason",
    grant_forgery_in_command_matches_python => "grant_forgery_in_command",
    tool_input_strings_match_python => "tool_input_strings",
    strongest_judgment_matches_python => "strongest_judgment",
    session_task_matches_python => "session_task",
    check_wire_type_matches_python => "check_wire_type",
    wire_shell_matches_python => "wire_shell",
}

/// 묶음 목록의 묶음마다 줄이 있고, 목록 밖 묶음과 Rust 가 모르는 이름이 없으며, 판독 묶음에 막을 것(파괴 형태·삭제)과 막지 않을
/// 것(일반 명령)이 함께 있다.
#[test]
fn every_bundle_has_rows() {
    let rows = rows();
    for bundle in BUNDLES {
        assert!(rows.iter().any(|row| row.bundle == bundle), "0줄 묶음 {bundle}");
    }
    for row in &rows {
        assert!(BUNDLES.contains(&row.bundle.as_str()), "{}번 줄 모르는 묶음 {}", row.line, row.bundle);
        assert!(rust_result(row).is_some(), "{}번 줄 모르는 이름 {}", row.line, row.name);
    }
    let read_commands: Vec<String> = rows.iter().filter(|row| row.bundle == "read").map(|row| text(&row.args[0])).collect();
    let with = |needle: &str| read_commands.iter().filter(|command| command.contains(needle)).count();
    assert!(with("reset --hard") > 100 && with("rm -rf") > 20 && with("git status") > 50, "판독 표본 분포");
    for syntax in ["bash", "powershell", "cmd"] {
        assert!(rows.iter().filter(|row| row.bundle == "read" && text(&row.args[1]) == syntax).count() > 500, "{syntax} 판독 줄");
    }
}

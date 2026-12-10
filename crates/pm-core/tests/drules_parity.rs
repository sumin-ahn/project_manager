//! 파이썬 대조: `tools/twoway/gen_drules_cases.py` 가 Python 판 위임·종결 순수 규칙(R4-01)을 입력마다 돌린 결과와 Rust 판
//! 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 `[인자 목록, 키워드 인자 객체]` 이고 결과는
//! `json.dumps(ensure_ascii=False, separators=(",", ":"))` 꼴이다. 묶음마다 시험 하나가 그 묶음 줄을 모두 대조하고,
//! `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다. 모르는 이름 줄은 실패다.

use pm_core::round_rules::Round;
use pm_core::verify_rules::{parse, Layer, Resolved};
use pm_core::{
    cluster_rules, conf_schema, delegate_channel_rules as channel, delegate_errors::DelegateError, delegate_prompt_rules as prompt,
    delegate_rounds as rounds, delegate_run_rules as run, delegate_scope_rules as scope, finish_rules as finish, identity_args,
    install_rules, review_diff_rules,
};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::{safe_load, Value};

const FIXTURE: &str = include_str!("fixtures/drules_cases.hex");
const BUNDLES: [&str; 13] = ["const", "cluster", "conf", "channel", "prompt", "rounds", "run", "scope", "finish", "diff", "identity", "install", "fuzz"];
/// 묶음 예산 거절 줄의 고정 인자(생성기와 같다).
const REFUSAL_CLUSTER: &str = "C-x";
const REFUSAL_TICKET: &str = "T-1";
const REFUSAL_SEQUENCE: [&str; 4] = ["architect", "developer", "code-reviewer", "developer"];
const BUDGET_CLUSTER: &str = "C-x";
const RAW_PATH: &str = "raw.txt";

fn unhex(text: &str) -> String {
    String::from_utf8((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()).expect("UTF-8 자료")
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`.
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

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s(text: Option<impl Into<String>>) -> JValue {
    text.map_or(JValue::Null, s)
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn pairs<A: AsRef<str>, B: AsRef<str>>(items: &[(A, B)]) -> JValue {
    JValue::Arr(items.iter().map(|(a, b)| JValue::Arr(vec![s(a.as_ref()), s(b.as_ref())])).collect())
}

fn raised(name: &str, text: impl std::fmt::Display) -> JValue {
    JValue::Obj(vec![("raise".into(), s(name)), ("text".into(), s(text.to_string()))])
}

fn delegate_raised(error: DelegateError) -> JValue {
    raised(DelegateError::TYPE_NAME, error)
}

/// 입력 한 칸.
struct Args<'a> {
    positional: &'a [JValue],
    keywords: &'a JValue,
}

impl<'a> Args<'a> {
    fn at(&self, index: usize) -> &'a JValue {
        &self.positional[index]
    }
    fn text(&self, index: usize) -> &'a str {
        self.at(index).as_str().expect("글 인자")
    }
    fn texts(&self, index: usize) -> Vec<&'a str> {
        list_texts(self.at(index))
    }
    fn keyword(&self, key: &str) -> Option<&'a JValue> {
        self.keywords.get(key)
    }
    fn keyword_text(&self, key: &str) -> &'a str {
        self.keyword(key).and_then(JValue::as_str).expect("글 키워드")
    }
    fn keyword_count(&self, key: &str) -> usize {
        self.keyword(key).and_then(JValue::as_int).map(|n| usize::try_from(n).expect("개수")).expect("개수 키워드")
    }
    /// `{"json": 값}` 인자의 값.
    fn json(&self, index: usize) -> &'a JValue {
        self.at(index).get("json").expect("json 인자")
    }
    /// `{"yaml": 글}` 인자를 읽은 문서(Python `yaml.safe_load(text) or {}`).
    fn yaml(&self, index: usize) -> Value {
        safe_load(self.at(index).get("yaml").and_then(JValue::as_str).expect("yaml 인자")).expect("자료의 YAML 은 두 판 모두 읽힌다")
    }
}

fn list_texts(value: &JValue) -> Vec<&str> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| item.as_str().expect("글 원소")).collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn list_pairs(value: &JValue) -> Vec<(String, String)> {
    match value {
        JValue::Arr(items) => items
            .iter()
            .map(|item| match item {
                JValue::Arr(pair) if pair.len() == 2 => (pair[0].as_str().expect("키").to_string(), pair[1].as_str().expect("값").to_string()),
                other => panic!("쌍이 아님: {other:?}"),
            })
            .collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

/// 작업 트리 상태 `[항목, digest, mode, head]`.
fn worktree_state(value: &JValue) -> scope::WorktreeState {
    let JValue::Arr(fields) = value else { panic!("상태가 아님: {value:?}") };
    let entries = list_pairs(&fields[0]).into_iter().map(|(code, path)| scope::StatusEntry { code, path }).collect();
    scope::WorktreeState { entries, digests: list_pairs(&fields[1]), modes: list_pairs(&fields[2]), head: fields[3].as_str().expect("head").to_string() }
}

fn record_id(row: &JValue) -> JValue {
    row.get("id").cloned().unwrap_or(JValue::Null)
}

/// 상수 줄의 Rust 값(Python 값의 JSON 꼴).
fn constant(name: &str) -> Option<JValue> {
    use run::*;
    let text = |value: &str| Some(s(value));
    match name {
        "cluster_rules::CLUSTER_BRANCH_PREFIX" => text(cluster_rules::CLUSTER_BRANCH_PREFIX),
        "cluster_rules::CLUSTER_STATUSES" => Some(strings(&cluster_rules::CLUSTER_STATUSES)),
        "cluster_rules::CLUSTER_MEMBER_REJECT_STATUSES" => Some(strings(&cluster_rules::CLUSTER_MEMBER_REJECT_STATUSES)),
        "cluster_rules::CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT" => Some(JValue::Int(cluster_rules::CLUSTER_INTERNAL_OVERLAP_PATH_LIMIT as i128)),
        "conf_schema::PROGRESS_SIGNAL_EVENT_STREAM" => text(conf_schema::PROGRESS_SIGNAL_EVENT_STREAM),
        "conf_schema::PROGRESS_SIGNAL_PLAINTEXT" => text(conf_schema::PROGRESS_SIGNAL_PLAINTEXT),
        "conf_schema::PROGRESS_SIGNAL_NONE" => text(conf_schema::PROGRESS_SIGNAL_NONE),
        "conf_schema::PROGRESS_SIGNAL_KINDS" => Some(strings(&conf_schema::PROGRESS_SIGNAL_KINDS)),
        "delegate_channel_rules::HARD_TIER_AGENT_NAME" => text(channel::HARD_TIER_AGENT_NAME),
        "delegate_channel_rules::WORKTREE_PLACEHOLDER" => text(channel::WORKTREE_PLACEHOLDER),
        "delegate_channel_rules::TICKET_PLACEHOLDER" => text(channel::TICKET_PLACEHOLDER),
        "delegate_channel_rules::CLUSTER_PLACEHOLDER" => text(channel::CLUSTER_PLACEHOLDER),
        "delegate_channel_rules::CODEX_PROMPT_DIR" => Some(JValue::Obj(vec![("path".into(), s(channel::CODEX_PROMPT_DIR))])),
        "delegate_prompt_rules::pm_review_fix_scope_notice()" => Some(s(prompt::pm_review_fix_scope_notice())),
        "delegate_prompt_rules::ROLE_IDENTITIES" => Some(pairs(&prompt::ROLE_IDENTITIES)),
        "delegate_rounds::ABANDON_ASSUME_DEAD_FLAG" => text(rounds::ABANDON_ASSUME_DEAD_FLAG),
        "delegate_rounds::ABANDON_SUPERSEDED_BY_FLAG" => text(rounds::ABANDON_SUPERSEDED_BY_FLAG),
        "delegate_rounds::ABANDON_DISCARD_REASON_FLAG" => text(rounds::ABANDON_DISCARD_REASON_FLAG),
        "delegate_rounds::CLUSTER_BUDGET_ROLE_SEQUENCE" => Some(pairs(&rounds::CLUSTER_BUDGET_ROLE_SEQUENCE)),
        "delegate_run_rules::TIER_CHOICES" => Some(strings(&TIER_CHOICES)),
        "delegate_run_rules::WRITE_ROLES" => Some(strings(&WRITE_ROLES)),
        "delegate_run_rules::READ_ROLES" => Some(strings(&READ_ROLES)),
        "delegate_run_rules::RESUME_MUTATING_ROLES" => Some(strings(&RESUME_MUTATING_ROLES)),
        "delegate_run_rules::DELEGATE_ENABLED_KEY" => text(DELEGATE_ENABLED_KEY),
        "delegate_run_rules::READ_REGRESSION_UNAVAILABLE_NOTE" => text(READ_REGRESSION_UNAVAILABLE_NOTE),
        "delegate_run_rules::NO_SILENT_SUBSTITUTE_NOTE" => text(NO_SILENT_SUBSTITUTE_NOTE),
        "delegate_run_rules::ATTACH_RAW_SECTION_TITLE" => text(ATTACH_RAW_SECTION_TITLE),
        "delegate_run_rules::RESUME_TICKET_PREFIX" => text(RESUME_TICKET_PREFIX),
        "delegate_run_rules::DELEGATE_RAW_SURFACE" => text(DELEGATE_RAW_SURFACE),
        "delegate_run_rules::RESUME_REQUIRED_RC" => Some(JValue::Int(RESUME_REQUIRED_RC)),
        "delegate_run_rules::RESUME_FIELD_SESSION_ID" => text(RESUME_FIELD_SESSION_ID),
        "delegate_run_rules::RESUME_FIELD_MUST_FIX" => text(RESUME_FIELD_MUST_FIX),
        "delegate_run_rules::RESUME_FIELD_BASE_REV" => text(RESUME_FIELD_BASE_REV),
        "delegate_run_rules::RESUME_FIELD_USAGE" => text(RESUME_FIELD_USAGE),
        "delegate_run_rules::RESUME_FIELD_TICKET" => text(RESUME_FIELD_TICKET),
        "delegate_run_rules::RESUME_FIELD_RESUME_FROM" => text(RESUME_FIELD_RESUME_FROM),
        "delegate_run_rules::RESUME_FIELD_RESUME_MATCHED" => text(RESUME_FIELD_RESUME_MATCHED),
        "delegate_run_rules::RESUME_FIELD_RUN_ID" => text(RESUME_FIELD_RUN_ID),
        "delegate_run_rules::RESUME_FIELD_TICKET_COPY" => text(RESUME_FIELD_TICKET_COPY),
        "delegate_run_rules::RESUME_FIELD_REPLY_EXTRACTED" => text(RESUME_FIELD_REPLY_EXTRACTED),
        "delegate_run_rules::FRESH_REASON_FIELD" => text(FRESH_REASON_FIELD),
        "delegate_run_rules::OPENCODE_TRANSPORT_PROMPT_FIELD" => text(OPENCODE_TRANSPORT_PROMPT_FIELD),
        "delegate_run_rules::RESUME_ATTEMPT" => text(RESUME_ATTEMPT),
        "delegate_run_rules::RESUME_FRESH_FALLBACK_ATTEMPT" => text(RESUME_FRESH_FALLBACK_ATTEMPT),
        "delegate_run_rules::DELEGATE_RAW_STDOUT_MARKER" => text(DELEGATE_RAW_STDOUT_MARKER),
        "delegate_scope_rules::ALWAYS_ALLOWED_PATHS" => Some(strings(&scope::ALWAYS_ALLOWED_PATHS)),
        "finish_rules::COMMITTED_ENTRY_CODE" => text(finish::COMMITTED_ENTRY_CODE),
        "finish_rules::PRIVATE_REF_UNCOMMITTED_NOTE" => text(finish::PRIVATE_REF_UNCOMMITTED_NOTE),
        "identity_args::NO_WORK_FOLDER_FIX" => text(identity_args::NO_WORK_FOLDER_FIX),
        "install_rules::ADD_HARNESS_ADAPTER" => Some(JValue::Arr(
            install_rules::ADD_HARNESS_ADAPTER
                .iter()
                .map(|(harness, dirs, doc)| JValue::Arr(vec![s(*harness), JValue::Arr(vec![strings(dirs), s(*doc)])]))
                .collect(),
        )),
        _ => None,
    }
}

/// 함수 줄의 Rust 결과. 모르는 이름이면 None.
fn call(name: &str, args: &Args) -> Option<JValue> {
    Some(match name {
        "cluster_rules::cluster_name_of" => s(cluster_rules::cluster_name_of(args.text(0))),
        "cluster_rules::cluster_branch_name" => s(cluster_rules::cluster_branch_name(args.text(0))),
        "cluster_rules::is_auto_cluster_id" => opt_s(cluster_rules::is_auto_cluster_id(args.text(0))),
        "cluster_rules::validate_cluster_name" => opt_s(cluster_rules::validate_cluster_name(args.text(0))),
        "conf_schema::platform_test_commands" => match conf_schema::platform_test_commands(&list_pairs(args.at(0))) {
            Ok(resolved) => pairs(&resolved),
            Err(error) => raised(conf_schema::PlatformCommandsError::TYPE_NAME, error),
        },
        "delegate_channel_rules::mapping_is_unset" => JValue::Bool(channel::mapping_is_unset(args.text(0), args.text(1), &list_pairs(args.at(2)))),
        "delegate_channel_rules::frontmatter_model_value" => opt_s(channel::frontmatter_model_value(args.text(0))),
        "delegate_channel_rules::frontmatter_model_scalar" => match channel::frontmatter_model_scalar(args.text(0)) {
            Ok(text) => s(text),
            Err(channel::ModelScalarError::Yaml(error)) => JValue::Obj(vec![("raise".into(), s(error.kind)), ("yaml".into(), JValue::Bool(true))]),
            Err(error) => raised(error.type_name(), error),
        },
        "delegate_channel_rules::is_unrendered_model_token" => JValue::Bool(channel::is_unrendered_model_token(args.text(0))),
        "delegate_prompt_rules::prohibition" => s(prompt::prohibition(&args.texts(0))),
        "delegate_prompt_rules::developer_verification_note" => {
            let resolved = match args.at(0) {
                JValue::Null => None,
                holder => Some(match holder.get("resolved").expect("resolved 인자") {
                    JValue::Null => Resolved { value: None, source: None },
                    JValue::Str(text) => Resolved { value: parse(Some(text), Layer::Repo).expect("검증 값"), source: Some(Layer::Repo) },
                    other => panic!("검증 값이 아님: {other:?}"),
                }),
            };
            opt_s(prompt::developer_verification_note(resolved.as_ref()))
        }
        "delegate_rounds::cluster_round_sequence" => match rounds::cluster_round_sequence(args.yaml(0).get("budget"), BUDGET_CLUSTER) {
            Ok(sequence) => strings(&sequence),
            Err(error) => delegate_raised(error),
        },
        "delegate_rounds::cluster_budget_refusal" => {
            let JValue::Arr(items) = args.at(0) else { panic!("라운드 목록이 아님") };
            let existing: Vec<Round> = items
                .iter()
                .map(|item| match item {
                    JValue::Arr(pair) => {
                        let ordinal = u64::try_from(pair[0].as_int().expect("순번")).expect("순번");
                        let role = pair[1].as_str().expect("역할").to_string();
                        Round { ordinal, file_name: format!("{ordinal:02}-{role}.md"), role, text: String::new(), pending: false }
                    }
                    other => panic!("라운드가 아님: {other:?}"),
                })
                .collect();
            opt_s(rounds::cluster_budget_refusal(REFUSAL_CLUSTER, REFUSAL_TICKET, args.text(1), &existing, &REFUSAL_SEQUENCE))
        }
        "delegate_rounds::parse_developer_regression_record" => match rounds::parse_developer_regression_record(args.text(0)) {
            Ok(record) => strings(&[record.command, record.result]),
            Err(error) => delegate_raised(error),
        },
        "delegate_rounds::cluster_record_absent" => s(rounds::cluster_record_absent(args.text(0))),
        "delegate_run_rules::contract_target_path" => opt_s(run::contract_target_path(args.text(0))),
        "delegate_run_rules::contract_repo_paths" => strings(&run::contract_repo_paths(args.text(0))),
        "delegate_run_rules::is_architect_test_id" => JValue::Bool(run::is_architect_test_id(args.text(0))),
        "delegate_run_rules::select_attached_raw_record" => {
            let JValue::Arr(rows) = args.json(0) else { panic!("행 목록이 아님") };
            match run::select_attached_raw_record(rows, args.text(1)) {
                Ok(row) => record_id(row),
                Err(error) => delegate_raised(error),
            }
        }
        "delegate_run_rules::delegate_raw_stdout" => match run::delegate_raw_stdout(args.text(0), RAW_PATH) {
            Ok(stdout) => s(stdout),
            Err(error) => delegate_raised(error),
        },
        "delegate_run_rules::additional_reviewer_raw_answer" => s(run::additional_reviewer_raw_answer(args.text(0))),
        "delegate_run_rules::select_resume_record+resume_unusable_reason" => {
            let JValue::Arr(rows) = args.json(0) else { panic!("행 목록이 아님") };
            let mut out = Vec::new();
            for selector in args.texts(1) {
                for (role, harness) in list_pairs(args.at(2)) {
                    let picked = run::select_resume_record(rows, selector, &role, &harness).map_or(JValue::Null, record_id);
                    let reason = opt_s(run::resume_unusable_reason(rows, selector, &role, &harness));
                    out.push(JValue::Arr(vec![s(selector), s(role.as_str()), s(harness.as_str()), picked, reason]));
                }
            }
            JValue::Arr(out)
        }
        "delegate_run_rules::build_resume_change_payload" => {
            let items = list_texts(args.keyword("must_fix_items").expect("must_fix_items"));
            let base_rev = args.keyword("base_rev").and_then(JValue::as_str);
            s(run::build_resume_change_payload(&items, base_rev, args.keyword_text("task_text")))
        }
        "delegate_scope_rules::parse_porcelain_z" => {
            JValue::Arr(scope::parse_porcelain_z(args.text(0)).into_iter().map(|entry| strings(&[entry.code, entry.path])).collect())
        }
        "delegate_scope_rules::parse_porcelain_v2_modes" => pairs(&scope::parse_porcelain_v2_modes(args.text(0))),
        "delegate_scope_rules::changed_status_paths" => strings(&scope::changed_status_paths(&worktree_state(args.at(0)), &worktree_state(args.at(1)))),
        "delegate_scope_rules::head_moved" => JValue::Bool(scope::head_moved(&worktree_state(args.at(0)), &worktree_state(args.at(1)))),
        "delegate_scope_rules::covered" => JValue::Bool(scope::covered(args.text(0), &args.texts(1))),
        "delegate_scope_rules::format_warning" => s(scope::format_warning(&args.texts(0))),
        "delegate_scope_rules::ticket_id_is_unsafe" => JValue::Bool(scope::ticket_id_is_unsafe(args.text(0))),
        "finish_rules::parse_utc_iso" => match finish::parse_utc_iso(args.text(0)) {
            None => JValue::Null,
            Some(stamp) => {
                let fraction = if stamp.microsecond == 0 { String::new() } else { format!(".{:06}", stamp.microsecond) };
                let iso = format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}+00:00",
                    stamp.year, stamp.month, stamp.day, stamp.hour, stamp.minute, stamp.second
                );
                JValue::Obj(vec![("iso".into(), s(iso))])
            }
        },
        "finish_rules::clean_touches" => match finish::clean_touches(args.yaml(0).get("touches")) {
            Ok(touches) => strings(&touches),
            Err(error) => raised(finish::TouchesValueError::TYPE_NAME, error),
        },
        "finish_rules::pm_direct_finish_warnings" => {
            let count = args.keyword("touched_file_count").map(|_| args.keyword_count("touched_file_count"));
            let unresolved = args.keyword("unresolved_directories").map(list_texts).unwrap_or_default();
            strings(&finish::pm_direct_finish_warnings(args.at(0).as_str(), &args.texts(1), &args.texts(2), count, &unresolved))
        }
        "finish_rules::frontmatter_head" => s(finish::frontmatter_head(args.text(0))),
        "finish_rules::fallback_frontmatter_scalar" => opt_s(finish::fallback_frontmatter_scalar(args.text(0), args.text(1))),
        "finish_rules::has_worktree_touch_prefix" => JValue::Bool(finish::has_worktree_touch_prefix(args.text(0))),
        "finish_rules::scope_covers" => JValue::Bool(finish::scope_covers(&args.texts(0), args.text(1))),
        "finish_rules::dirty_entry_path" => s(finish::dirty_entry_path(args.text(0))),
        "finish_rules::is_local_runtime_path" => JValue::Bool(finish::is_local_runtime_path(args.text(0))),
        "finish_rules::is_blame_sha" => JValue::Bool(finish::is_blame_sha(args.text(0))),
        "finish_rules::parsed_diff_added_lines" => {
            let (added, unresolved) = finish::parsed_diff_added_lines(args.text(0));
            let added = added
                .into_iter()
                .map(|(path, lines)| JValue::Arr(vec![s(path), JValue::Arr(lines.into_iter().map(|n| JValue::Int(i128::from(n))).collect())]))
                .collect();
            JValue::Arr(vec![JValue::Arr(added), strings(&unresolved)])
        }
        "finish_rules::touch_claims_path" => JValue::Bool(finish::touch_claims_path(args.text(0), args.text(1))),
        "finish_rules::close_code_tree_missing" => {
            s(finish::close_code_tree_missing(args.keyword_text("key"), args.keyword_text("branch"), args.keyword_count("folders")))
        }
        "finish_rules::close_tree_ambiguous" => {
            s(finish::close_tree_ambiguous(args.keyword_text("branch"), args.keyword_count("count"), args.keyword_text("trees")))
        }
        "finish_rules::integration_tip_undeclared" => s(finish::integration_tip_undeclared(args.keyword_text("ticket"))),
        "finish_rules::integration_tip_unresolved" => {
            s(finish::integration_tip_unresolved(args.keyword_text("ticket"), args.keyword_text("branch"), args.keyword_text("tree")))
        }
        "finish_rules::residual_population_unresolved" => s(finish::residual_population_unresolved(args.keyword_text("ticket"), args.keyword_text("tip"))),
        "finish_rules::unborn_baseline_guard_off" => s(finish::unborn_baseline_guard_off(args.keyword_text("ticket"), args.keyword_text("branch"))),
        "finish_rules::unborn_skeleton_note" => s(finish::unborn_skeleton_note(args.keyword_text("ticket"), args.keyword_count("count"))),
        "finish_rules::private_ref_unmerged_note" => s(finish::private_ref_unmerged_note(args.keyword_text("sha"))),
        "review_diff_rules::diff_block_path" => opt_s(review_diff_rules::diff_block_path(&args.texts(0))),
        "identity_args::no_work_folder_fix" => s(identity_args::no_work_folder_fix()),
        "install_rules::adapter_directories" => strings(&install_rules::adapter_directories()),
        _ => return None,
    })
}

/// 줄 하나의 Rust 결과 글. 모르는 이름이면 오류 글.
fn rust_result(bundle: &str, name: &str, input: &str) -> Result<String, String> {
    if bundle == "const" {
        return constant(name).map(|value| compact(&value)).ok_or_else(|| format!("모르는 상수 {name}"));
    }
    let parsed = loads(input).map_err(|error| format!("입력 JSON: {error}"))?;
    let JValue::Arr(parts) = &parsed else { return Err("입력이 목록이 아님".into()) };
    let JValue::Arr(positional) = &parts[0] else { return Err("인자가 목록이 아님".into()) };
    let args = Args { positional, keywords: &parts[1] };
    call(name, &args).map(|value| compact(&value)).ok_or_else(|| format!("모르는 함수 {name}"))
}

/// `bundle` 줄을 모두 대조해 (줄 수, 불일치 글) 을 돌려준다.
fn check(bundle: &str) -> (usize, Vec<String>) {
    let mut count = 0;
    let mut failures = Vec::new();
    for (index, line) in FIXTURE.lines().enumerate() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 4, "{}번째 줄의 칸 수", index + 1);
        if parts[0] != bundle {
            continue;
        }
        count += 1;
        let (input, want) = (unhex(parts[2]), unhex(parts[3]));
        match rust_result(bundle, parts[1], &input) {
            Ok(got) if got == want => {}
            Ok(got) => failures.push(format!("{}번째 줄 {} {input}\n  Python: {want}\n  Rust:   {got}", index + 1, parts[1])),
            Err(message) => failures.push(format!("{}번째 줄 {} {input}\n  Rust 오류: {message}", index + 1, parts[1])),
        }
    }
    (count, failures)
}

fn assert_bundle(bundle: &str) {
    let (count, failures) = check(bundle);
    assert!(count > 0, "{bundle} 묶음 0줄");
    assert!(failures.is_empty(), "{bundle} {}건 불일치:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn every_bundle_has_rows() {
    let mut counts = std::collections::BTreeMap::new();
    for line in FIXTURE.lines() {
        let bundle = line.split('\t').next().unwrap_or_default();
        assert!(BUNDLES.contains(&bundle), "묶음 목록 밖 줄: {bundle}");
        *counts.entry(bundle).or_insert(0usize) += 1;
    }
    for bundle in BUNDLES {
        assert!(counts.get(bundle).copied().unwrap_or(0) > 0, "{bundle} 묶음 0줄");
    }
}

#[test]
fn const_rows_match_python() {
    assert_bundle("const");
}

#[test]
fn cluster_rows_match_python() {
    assert_bundle("cluster");
}

#[test]
fn conf_rows_match_python() {
    assert_bundle("conf");
}

#[test]
fn channel_rows_match_python() {
    assert_bundle("channel");
}

#[test]
fn prompt_rows_match_python() {
    assert_bundle("prompt");
}

#[test]
fn rounds_rows_match_python() {
    assert_bundle("rounds");
}

#[test]
fn run_rows_match_python() {
    assert_bundle("run");
}

#[test]
fn scope_rows_match_python() {
    assert_bundle("scope");
}

#[test]
fn finish_rows_match_python() {
    assert_bundle("finish");
}

#[test]
fn diff_rows_match_python() {
    assert_bundle("diff");
}

#[test]
fn identity_rows_match_python() {
    assert_bundle("identity");
}

#[test]
fn install_rows_match_python() {
    assert_bundle("install");
}

#[test]
fn fuzz_rows_match_python() {
    assert_bundle("fuzz");
}

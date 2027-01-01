//! 실제 `pm` 과 맞대는 시험 — 모두 `#[ignore]` 다. 실행 파일은 시험 전용 환경 변수 `PM_BIN`(뿌리 작업공간이 빌드한 `pm`)으로 받고,
//! 없거나 파일이 아니면 실패한다. 뒤쪽 제품 코드는 이 변수를 읽지 않는다.
//!
//! `PM_BIN=<뿌리>/target/debug/pm cargo test --manifest-path manager-rs/Cargo.toml -p pm-manager-backend --test real_pm -- --ignored`
//!
//! 홈·HOME·등록부·git 설정·자료 자리(`XDG_DATA_HOME`·`LOCALAPPDATA`·`APPDATA`)는 모두 시험 폴더 안이다. PATH 의 첫 폴더는 시험 설치
//! 폴더(격리 홈 아래 이 OS 의 설치 자리)라 `pm import --new` 의 PC 설치는 그 폴더에 쓰고 사용자 PATH(HKCU)를 열지 않는다. 그 뒤는 가짜
//! claude 폴더와 git·curl 이 든 폴더뿐이다(실제 하네스가 든 폴더는 넣지 않는다). 갱신 두 호출은 여기서 부르지 않고, 새 판 확인의 받는
//! 곳은 시험 폴더의 `file://` 거울뿐이다. 서버와 준비 명령은 모두 `PM_BIN` 하나로 부른다(관리자 옆 pm 하나, T-1182 D7).

mod common;

use common::*;
use pm_core::release_rules::DEFAULT_RELEASE_BASE;
use pm_manager_backend::{Limits, Server, ServerOptions};
use pm_manager_model::{build_sections, foldable, marked_keys, row_dot, value_names, ConfKeysDocument, ConfValuesDocument, Dot,
                       Edits, SessionsDocument, StatusDocument, TicketsDocument};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const PM_BIN_VARIABLE: &str = "PM_BIN";
/// 실제 하네스 이름 — 그 실행 파일이 든 PATH 폴더는 넣지 않는다.
const REAL_HARNESSES: [&str; 4] = ["claude", "codex", "opencode", "agy"];
const SCHEMA_KEY: &str = "schema";
/// 화면 시험 자료의 하네스별 `ctx_budget` 행에 있으면 안 되는 칸(옛 Python 대조 `test_section_keys_match_the_engine` 이 막던 칸).
const NOT_BUDGET_FIELDS: [&str; 5] = ["metadata", "identity", "binding", "environment", "receipt"];

fn pm_bin() -> PathBuf {
    let value = std::env::var_os(PM_BIN_VARIABLE).unwrap_or_else(|| panic!("{PM_BIN_VARIABLE} 가 없다 — 뿌리 작업공간의 pm 경로를 준다"));
    let path = PathBuf::from(value);
    assert!(path.is_file(), "{PM_BIN_VARIABLE} 가 파일이 아니다: {}", path.display());
    path
}

/// 가짜 claude — 모델 한도 조회(`--autocompact`)에는 프로토콜대로 답하고 그 밖은 91 로 끝난다(R7-05 9.4절 꼴).
#[cfg(unix)]
fn write_fake_claude(dir: &Path) {
    let path = dir.join("claude");
    fake_exec::write_executable(&path, concat!(
        "#!/bin/sh\nauto=\"\"; prev=\"\"\nfor a in \"$@\"; do [ \"$prev\" = \"--autocompact\" ] && auto=\"$a\"; prev=\"$a\"; done\n",
        "[ -n \"$auto\" ] || exit 91\n",
        "if [ \"$auto\" = auto ]; then raw=1000000; thr=967000; else raw=$auto; thr=$((auto - 33000)); fi\n",
        "printf '%s\\n' '{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"ctx-init\",\"response\":{\"account\":{\"apiProvider\":\"firstParty\"}}}}'\n",
        "printf '{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{\"model\":\"claude-fixture\",\"rawMaxTokens\":%s,\"autoCompactThreshold\":%s}}}\\n' \"$raw\" \"$thr\"\n",
        "cat > /dev/null\n"));
}

#[cfg(windows)]
fn write_fake_claude(dir: &Path) {
    std::fs::write(dir.join("claude.cmd"), concat!(
        "@echo off\r\nset \"auto=\"\r\n:args\r\nif \"%~1%~2\"==\"\" goto done\r\nif \"%~1\"==\"--autocompact\" set \"auto=%~2\"\r\nshift\r\ngoto args\r\n:done\r\n",
        "if \"%auto%\"==\"\" exit /b 91\r\n",
        "if \"%auto%\"==\"auto\" (set raw=1000000& set thr=967000) else (set /a raw=%auto% >nul & set /a thr=%auto%-33000 >nul)\r\n",
        "echo {\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"ctx-init\",\"response\":{\"account\":{\"apiProvider\":\"firstParty\"}}}}\r\n",
        "echo {\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"ctx-context\",\"response\":{\"model\":\"claude-fixture\",\"rawMaxTokens\":%raw%,\"autoCompactThreshold\":%thr%}}}\r\n",
        "findstr \"^\" > nul\r\n")).expect("가짜 claude");
}

fn has_program(folder: &Path, name: &str) -> bool {
    folder.join(name).is_file() || folder.join(format!("{name}.exe")).is_file() || folder.join(format!("{name}.cmd")).is_file()
}

/// 부모 PATH 가운데 `name` 이 들고 실제 하네스가 없는 폴더들.
fn folders_with(name: &str) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").expect("PATH");
    std::env::split_paths(&path)
        .filter(|folder| has_program(folder, name) && !REAL_HARNESSES.iter().any(|harness| has_program(folder, harness)))
        .collect()
}

/// git 이 든 폴더 전부와, 그 가운데 curl 이 없으면 curl 이 든 첫 폴더(새 판 확인이 PATH 에서 curl 을 찾는다. Windows 러너의 git
/// 폴더에는 curl 이 없을 수 있다).
fn tool_folders() -> Vec<PathBuf> {
    let mut folders = folders_with("git");
    assert!(!folders.is_empty(), "하네스 없이 git 이 든 PATH 폴더가 없다");
    if !folders.iter().any(|folder| has_program(folder, "curl")) {
        let curl = folders_with("curl").into_iter().next().expect("하네스 없이 curl 이 든 PATH 폴더가 없다");
        folders.push(curl);
    }
    folders
}

/// 시험 하나의 바탕 — 시험 폴더, 가짜 claude, git 설정, 서버(관리자 옆 pm 은 `PM_BIN`), 그 환경.
struct Real {
    root: Scratch,
    env: Vec<(String, String)>,
    server: Option<Server>,
    port: u16,
}

impl Real {
    fn new(name: &str) -> Real {
        let pm = pm_bin();
        let root = Scratch::new(name);
        let fake_bin = root.0.join("fake-bin");
        let user_home = root.0.join("user home");
        std::fs::create_dir_all(&fake_bin).expect("가짜 폴더");
        std::fs::create_dir_all(&user_home).expect("홈");
        write_fake_claude(&fake_bin);
        let git_config = root.0.join("gitconfig");
        std::fs::write(&git_config, "[user]\n\tname = Test User\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n")
            .expect("git 설정");
        let install_dir = if cfg!(windows) {
            user_home.join("AppData").join("Local").join("project_manager").join("bin")
        } else {
            user_home.join(".local").join("bin")
        };
        let mut folders = vec![install_dir, fake_bin];
        folders.extend(tool_folders());
        let path = std::env::join_paths(folders).expect("PATH").to_string_lossy().into_owned();
        let mut env = vec![
            ("PATH".to_string(), path),
            ("HOME".to_string(), text(&user_home)),
            ("USERPROFILE".to_string(), text(&user_home)),
            ("XDG_CONFIG_HOME".to_string(), text(&user_home.join(".config"))),
            ("XDG_DATA_HOME".to_string(), text(&user_home.join(".local").join("share"))),
            ("LOCALAPPDATA".to_string(), text(&user_home.join("AppData").join("Local"))),
            ("APPDATA".to_string(), text(&user_home.join("AppData").join("Roaming"))),
            ("GIT_CONFIG_GLOBAL".to_string(), text(&git_config)),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
            ("GIT_CEILING_DIRECTORIES".to_string(), text(&root.0)),
        ];
        if cfg!(windows) {
            for name in pm_core::child_env_rules::ENV_ALLOWLIST_WINDOWS {
                if env.iter().any(|(known, _)| known == name) {
                    continue;
                }
                if let Some(value) = std::env::var_os(name) {
                    env.push((name.to_string(), value.to_string_lossy().into_owned()));
                }
            }
        }
        let options = ServerOptions {
            port: 0,
            registry: Some(root.0.join("config").join("projects.json")),
            assets: assets(),
            folder_picker: None,
            env: pm_infra::env::Env::from_pairs(env.clone()),
            limits: Limits::DEFAULT,
            observer: None,
            pm,
        };
        let server = Server::start(options).expect("시험 서버");
        let port = server.port();
        Real { root, env, server: Some(server), port }
    }

    fn post(&self, name: &str, args: Value) -> Value {
        post_as(self.port, name, args, Some("browser"))
    }

    /// 화면이 부르지 않는 준비 명령(`board new`, `task branch`)을 서버와 같은 pm 으로 직접 — 언제나 `--home <홈>`.
    fn pm(&self, home: &Path, args: &[&str]) -> std::process::Output {
        let output = Command::new(pm_bin()).arg("--home").arg(home).args(args).current_dir(home).env_clear()
            .envs(self.env.iter().map(|(name, value)| (name.as_str(), value.as_str()))).output().expect("pm 띄우기");
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        output
    }

    /// 로컬 bare 저장소(main 에 커밋 하나)와 그 checkout.
    fn repository(&self, name: &str) -> (PathBuf, PathBuf) {
        let bare = self.root.0.join(format!("{name}.git"));
        let checkout = self.root.0.join(format!("{name}-checkout"));
        self.git(&self.root.0, &["init", "-q", "--bare", &text(&bare)]);
        self.git(&self.root.0, &["clone", "-q", &text(&bare), &text(&checkout)]);
        std::fs::write(checkout.join("a.txt"), "a\n").expect("파일");
        self.git(&checkout, &["add", "a.txt"]);
        self.git(&checkout, &["commit", "-q", "-m", "init"]);
        self.git(&checkout, &["push", "-q", "origin", "HEAD:main"]);
        (bare, checkout)
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(cwd).env_clear()
            .envs(self.env.iter().map(|(name, value)| (name.as_str(), value.as_str()))).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// 관리자의 새 프로젝트 적용으로 만든 홈(prefix 와 승인).
    fn applied_home(&self, name: &str) -> (PathBuf, Value) {
        let dest = self.root.0.join(name);
        let response = self.post("apply_new", json!([text(&dest), "claude", "", "dm", "", "", "dm"]));
        (dest, response)
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
    }
}

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../pm-manager-model/tests/fixtures").join(name);
    serde_json::from_str(&std::fs::read_to_string(path).expect("시험 자료")).expect("시험 자료 JSON")
}

fn row_keys(rows: &Value) -> BTreeSet<String> {
    rows.as_array().expect("행 배열").iter().flat_map(|row| row.as_object().expect("행").keys().cloned()).collect()
}

fn keys_of(value: &Value) -> BTreeSet<String> {
    value.as_object().expect("객체").keys().cloned().collect()
}

/// R1 — 새 프로젝트 적용의 단계 셋이 0 이고 등록부에 들며 현황이 답한다. local.conf 에 `upstream.path` 줄이 없고, 판 고정의
/// 받는 곳은 엔진 기본값이다(import 가 정한다).
#[test]
#[ignore]
fn the_applied_project_answers_the_manager_and_joins_the_list() {
    let real = Real::new("real-apply");
    let (dest, response) = real.applied_home("new home");
    let steps: Vec<(String, i64)> = response["steps"].as_array().expect("단계").iter()
        .map(|step| (step["name"].as_str().expect("이름").to_string(), step["rc"].as_i64().expect("rc"))).collect();
    assert_eq!(steps, [("import".to_string(), 0), ("init".to_string(), 0), ("register".to_string(), 0)], "{response}");
    assert_eq!((response["ok"].clone(), response["path"].clone()), (json!(true), json!(text(&dest))));
    assert_eq!(real.post("list_projects", json!([]))["projects"], json!([{"path": text(&dest), "name": "new home"}]));
    let status: StatusDocument = serde_json::from_value(real.post("status", json!([text(&dest), false, false, false]))).expect("현황");
    assert_eq!(status.schema, 2);
    let values: ConfValuesDocument = serde_json::from_value(real.post("conf_values", json!([text(&dest)]))).expect("값");
    assert_eq!(values.values.get("upstream.path"), None);
    let pin = std::fs::read_to_string(dest.join(".project_manager").join("engine.pin")).expect("판 고정");
    assert!(pin.lines().any(|line| line == format!("release={DEFAULT_RELEASE_BASE}")), "{pin}");
}

/// R2 — 슬롯·task·repo·보드·어댑터가 든 홈의 무거운 현황 문서와 화면 시험 자료(`status.sample.json`)의 칸이 같고, 화면 모형이 읽는다.
/// R5 — readonly 슬롯 행의 실제 모양이 파란 점이다.
#[test]
#[ignore]
fn the_status_fixture_has_the_engine_document_fields() {
    let real = Real::new("real-status");
    let (bare, _) = real.repository("app");
    let (home, response) = real.applied_home("demo");
    assert_eq!(response["ok"], json!(true), "{response}");
    let path = text(&home);
    for argv in [json!(["config", "repo", "add", "app", "--git", text(&bare)]), json!(["config", "worktree", "add", "app", "--user-ack", "app"]),
                 json!(["config", "worktree", "add", "app", "--readonly", "--user-ack", "app"]), json!(["config", "task", "new", "demo"]),
                 json!(["config", "alloc", "app", "--task", "demo"])] {
        let answer = real.post("run", json!([path, argv]));
        assert_eq!(answer["rc"], json!(0), "{argv}: {answer}");
    }
    real.pm(&home, &["config", "task", "branch", "demo", "work/app_1", "demo", "--from", "main"]);
    real.pm(&home, &["board", "new", "픽스처 대조용 티켓", "--estimate", "small", "--task", "demo"]);
    // 새 티켓은 `draft` 다. 열린 티켓의 행을 보려고 본문을 채우지 않고 자리만 옮긴다.
    let tickets = home.join(".project_manager").join("wiki").join("tickets");
    let draft = std::fs::read_dir(tickets.join("draft")).expect("draft").next().expect("티켓 하나").expect("항목");
    std::fs::rename(draft.path(), tickets.join("open").join(draft.file_name())).expect("open 으로");
    let live = real.post("status", json!([path, true, true, false]));
    let sample = fixture("status.sample.json");
    assert_eq!(keys_of(&sample), keys_of(&live));
    for section in ["slots", "tasks", "repos"] {
        assert!(!row_keys(&live[section]).is_empty(), "{section}");
        assert_eq!(row_keys(&sample[section]), row_keys(&live[section]), "{section}");
    }
    for section in ["conf", "git", "board", "adapters"] {
        assert_eq!(keys_of(&sample[section]), keys_of(&live[section]), "{section}");
    }
    assert_eq!(sample[SCHEMA_KEY], live[SCHEMA_KEY]);
    let budgets = (&sample["conf"]["ctx_budget"], &live["conf"]["ctx_budget"]);
    assert_eq!(keys_of(budgets.0), keys_of(budgets.1));
    for harness in keys_of(budgets.1) {
        let fields = keys_of(&budgets.0[&harness]);
        assert_eq!(fields, keys_of(&budgets.1[&harness]), "{harness}");
        let forbidden: Vec<&str> = NOT_BUDGET_FIELDS.into_iter().filter(|field| fields.contains(*field)).collect();
        assert!(forbidden.is_empty(), "{harness}: {forbidden:?}");
    }
    assert_eq!(keys_of(&sample["board"]["counts"]), keys_of(&live["board"]["counts"]));
    for section in ["open", "lint"] {
        assert_eq!(row_keys(&sample["board"][section]), row_keys(&live["board"][section]), "{section}");
    }
    assert_eq!(row_keys(&sample["adapters"]["files"]), row_keys(&live["adapters"]["files"]));
    assert!(live["adapters"]["source"].as_str().expect("source").starts_with("pm v"), "{}", live["adapters"]["source"]);
    let document: StatusDocument = serde_json::from_value(live).expect("화면 모형이 읽는다");
    let readonly = document.slots.iter().find(|slot| slot.role == "readonly").expect("readonly 슬롯");
    assert_eq!(row_dot(readonly).dot, Dot::Blue);
}

/// R3 — 키 표 시험 자료는 모듈 문서 둘이 든 홈에서 실제 pm 의 `local-conf --keys --json` 과 문서 전체로 같고 화면 모형이 읽는다.
/// R4 — 값 없는 홈에서는 접히는 행이 있고 기본값이 있는 행은 접히지 않는다.
#[test]
#[ignore]
fn the_key_fixture_is_the_engines_own_registry_and_an_untouched_home_folds_rows() {
    let real = Real::new("real-keys");
    let (home, response) = real.applied_home("demo");
    assert_eq!(response["ok"], json!(true), "{response}");
    let domain = home.join(".project_manager").join("wiki").join("domain");
    for module in ["coupon", "order"] {
        std::fs::write(domain.join(format!("{module}.md")),
                       format!("---\ntitle: 문서\ntype: module\nrepo: shop\ncovers: [{module}/**]\n---\n본문\n")).expect("모듈 문서");
    }
    let keys = real.post("conf_keys", json!([text(&home)]));
    assert_eq!(keys, fixture("conf-keys.sample.json"));
    let document: ConfKeysDocument = serde_json::from_value(keys).expect("화면 모형이 읽는다");
    let values: ConfValuesDocument = serde_json::from_value(real.post("conf_values", json!([text(&home)]))).expect("값");
    let status: StatusDocument = serde_json::from_value(real.post("status", json!([text(&home), false, false, false]))).expect("현황");
    let marked = marked_keys(&status.conf);
    let names = value_names(&values.values, &Edits::default());
    let rows: Vec<_> = build_sections(&document, &names).into_iter().flat_map(|section| section.rows).collect();
    let value = |key: &str| values.values.get(key).unwrap_or_default().to_string();
    let folded: Vec<&str> = rows.iter().filter(|row| foldable(row, &value(&row.key), &marked)).map(|row| row.key.as_str()).collect();
    assert!(!folded.is_empty());
    assert!(rows.iter().filter(|row| row.default.is_some()).all(|row| !folded.contains(&row.key.as_str())));
}

/// R6 — 화면의 `config` 명령을 `run` 으로 부르면 모두 세 값이다(오류 값 0). 이름 바꾸기는 미리보기가 준 낱말로 실행하고, 세션 목록이 읽힌다.
#[test]
#[ignore]
fn every_command_of_the_screen_runs_through_the_bridge() {
    let real = Real::new("real-cycle");
    let (bare, _) = real.repository("app");
    let (home, response) = real.applied_home("demo");
    assert_eq!(response["ok"], json!(true), "{response}");
    let path = text(&home);
    let bare = text(&bare);
    let cycle: Vec<Vec<&str>> = vec![
        vec!["config", "status", "--json"],
        vec!["config", "repo", "add", "app", "--git", &bare, "--protected", "main"],
        vec!["config", "repo", "list"],
        vec!["config", "repo", "protected", "app", "main"],
        vec!["config", "worktree", "add", "app", "--user-ack", "app"],
        vec!["config", "worktree", "add", "app", "--readonly", "--user-ack", "app"],
        vec!["config", "task", "new", "t1"],
        vec!["config", "alloc", "app", "--task", "t1"],
        vec!["config", "task", "todo", "add", "t1", "할 일 한 줄"],
        vec!["config", "task", "prefix", "t1", "tp", "--user-ack", "tp"],
        vec!["config", "verify", "app", "command: git --version"],
        vec!["config", "add-harness", "codex"],
        vec!["config", "release", "work/app_1", "--task", "t1"],
        vec!["config", "worktree", "remove", "work/app_1", "--user-ack", "work/app_1"],
        vec!["config", "worktree", "prune-stale"],
        vec!["config", "task", "close", "t1"],
        vec!["config", "task", "end", "t1"],
        vec!["config", "task", "reopen", "t1"],
    ];
    let mut families = BTreeSet::new();
    for argv in &cycle {
        let answer = real.post("run", json!([path, argv]));
        assert!(answer.get("error").is_none() && answer.get("rc").is_some(), "{argv:?}: {answer}");
        // add-harness 는 하네스 실행 파일이 없는 시험 PATH 라 종료 코드를 보지 않는다.
        if argv[1] != "add-harness" {
            assert_eq!(answer["rc"], json!(0), "{argv:?}: {answer}");
        }
        let words = if ["repo", "worktree", "task"].contains(&argv[1]) { 3 } else { 2 };
        families.insert(argv[..words].join(" "));
    }
    let commands = ["add-harness", "alloc", "release", "repo add", "repo list", "repo protected", "status", "task close", "task end", "task new",
                    "task prefix", "task reopen", "task todo", "verify", "worktree add", "worktree prune-stale", "worktree remove"];
    assert_eq!(families, commands.map(|command| format!("config {command}")).into());
    let words = json!(["config", "task", "rename", "t1", "t2"]);
    let preview = real.post("preview", json!([path, words]));
    assert_eq!((&preview["argv"], &preview["changes"]), (&words, &json!([["t1", "t2"]])), "{preview}");
    assert_eq!(real.post("run", json!([path, preview["argv"]]))["rc"], json!(0));
    let tickets: TicketsDocument = serde_json::from_value(real.post("ticket_list", json!([path, true]))).expect("화면 모형이 읽는다");
    assert!(tickets.tickets.is_empty());
    let sessions: SessionsDocument = serde_json::from_value(real.post("session_list", json!([path]))).expect("화면 모형이 읽는다");
    // 그 task 의 PM 의 줄 하나다. 바꾼 이름으로 보인다.
    let rows: Vec<(&str, bool)> = sessions.sessions.iter().map(|row| (row.task.as_str(), row.is_pm)).collect();
    assert_eq!(rows, [("t2", true)]);
}

/// R7 — 설정 왕복: ctx 키와 다른 키를 섞은 저장, 기본값으로, claude 모델 목록, 어댑터 절, 관리 설정 하나를 고친 뒤 수용과 다시 읽은
/// 최신, 로컬 checkout 으로 upstream 전환.
#[test]
#[ignore]
fn the_settings_round_trip_runs_on_the_real_engine() {
    let real = Real::new("real-settings");
    let (_, checkout) = real.repository("framework");
    let (home, response) = real.applied_home("demo");
    assert_eq!(response["ok"], json!(true), "{response}");
    let path = text(&home);
    let saved = real.post("conf_save", json!([path, {"ctx.compact_at_pct": "85", "project.tagline": "한 줄"}]));
    assert_eq!(saved["changed"], json!(true), "{saved}");
    assert!(saved["applied"].as_array().expect("applied").iter().any(|line| line.as_str().expect("줄").contains(".claude")), "{saved}");
    assert!(saved["conf"].is_object());
    let reset = real.post("conf_reset", json!([path, "ctx.compact_at_pct"]));
    assert!(reset.get("error").is_none(), "{reset}");
    let models = real.post("delegate_models", json!([path, "claude"]));
    assert_eq!((models["harness"].clone(), models["kind"].clone()), (json!("claude"), json!("alias")), "{models}");
    let adapters = real.post("adapters", json!([path]));
    assert!(adapters["source"].as_str().expect("source").starts_with("pm v"), "{adapters}");
    assert!(adapters["conf"]["missing_for_latest"].is_array(), "{adapters}");
    let settings = home.join(".claude").join("settings.json");
    let mut edited = std::fs::read_to_string(&settings).expect("설정 파일");
    edited = edited.replacen('{', "{\n  \"manager_test_marker\": 1,", 1);
    std::fs::write(&settings, edited).expect("고침");
    let accepted = real.post("adapter_accept", json!([path, ".claude/settings.json"]));
    assert_eq!(accepted["rc"], json!(0), "{accepted}");
    let requeried = real.post("adapters", json!([path]));
    let row = requeried["files"].as_array().expect("행").iter()
        .find(|row| row["path"] == json!(".claude/settings.json")).expect("행").clone();
    assert_eq!(row["distance"], json!(0), "{row}");
    let switched = real.post("upstream_set", json!([path, text(&checkout)]));
    assert_eq!(switched["rc"], json!(0), "{switched}");
    let values: ConfValuesDocument = serde_json::from_value(real.post("conf_values", json!([path]))).expect("값");
    assert_eq!(values.values.get("upstream.path"), Some(text(&checkout).as_str()));
}

/// `file://` 주소(Windows 는 `file:///C:/…`).
fn file_url(path: &Path) -> String {
    let shown = text(path);
    if cfg!(windows) { format!("file:///{}", shown.replace('\\', "/")) } else { format!("file://{shown}") }
}

/// R8 — 새 판 확인: 적용한 홈의 판 고정 받는 곳을 시험 폴더 거울로 바꾸면, 높은 판의 VERSION 은 `newer`, 받는 곳 빈 값은
/// `no-release`, VERSION 없음은 `engine` 오류(엔진 종료 1)로 화면 모형까지 읽힌다.
#[test]
#[ignore]
fn the_update_check_reads_the_engine_comparison() {
    let real = Real::new("real-check");
    let (home, response) = real.applied_home("demo");
    assert_eq!(response["ok"], json!(true), "{response}");
    let path = text(&home);
    let pin_path = home.join(".project_manager").join("engine.pin");
    let pin = std::fs::read_to_string(&pin_path).expect("판 고정");
    let value = |key: &str| pin.lines().find_map(|line| line.strip_prefix(&format!("{key}="))).expect(key).to_string();
    let commit = value("commit");
    let mirror = real.root.0.join("rel");
    let with_release = |release: &str| {
        let lines: Vec<String> = pin.lines()
            .map(|line| if line.starts_with("release=") { format!("release={release}") } else { line.to_string() }).collect();
        std::fs::write(&pin_path, format!("{}\n", lines.join("\n"))).expect("판 고정 쓰기");
    };
    let read = |answer: Value| -> pm_manager_model::UpdateCheckDocument { serde_json::from_value(answer).expect("화면 모형이 읽는다") };

    with_release(&file_url(&mirror));
    let version_file = mirror.join("latest").join("download").join("VERSION");
    std::fs::create_dir_all(version_file.parent().expect("부모")).expect("거울");
    std::fs::write(&version_file, format!("pm v99.0.0 ({commit})\n")).expect("VERSION");
    let newer = read(real.post("update_check", json!([path])));
    assert_eq!(newer.outcome, pm_manager_model::CheckOutcome::Newer(pm_manager_model::EngineVersion {
        version: "v99.0.0".into(), commit: commit.clone() }));
    assert_eq!((newer.release, newer.current.version, newer.current.commit), (file_url(&mirror), value("version"), commit.clone()));

    std::fs::remove_file(&version_file).expect("VERSION 지우기");
    let failed = real.post("update_check", json!([path]));
    let error = failed["error"].clone();
    assert_eq!((error["kind"].clone(), error["rc"].clone()), (json!("engine"), json!(1)), "{failed}");
    assert!(error["message"].as_str().expect("글").starts_with("pm 이 종료 코드 1 로 끝났다: [중단] 받는 곳의 최신 판을 확인하지 못했다: "),
            "{failed}");

    with_release("");
    let none = read(real.post("update_check", json!([path])));
    assert_eq!((none.outcome, none.release), (pm_manager_model::CheckOutcome::NoRelease, String::new()));
}

/// 홈 아래 파일 이름과 바이트(`.git` 과, 엔진이 실행 중 잠금 파일을 두는 이 PC 전용 `.project_manager/.local` 밖).
fn files_of(home: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, folder: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(folder).expect("목록") {
            let path = entry.expect("항목").path();
            if path.file_name().is_some_and(|name| name == ".git") || path == root.join(".project_manager").join(".local") {
                continue;
            }
            let name = path.strip_prefix(root).expect("상대").to_string_lossy().into_owned();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push((name, std::fs::read(&path).expect("파일")));
            }
        }
    }
    let mut out = Vec::new();
    walk(home, home, &mut out);
    out.sort();
    out
}

/// R9 — 판이 다른 두 홈: 적용한 홈 둘의 맞춘 판 기록 `version=` 을 옛 판(`v0.0.1`)과 새 판(주 번호 + 1)으로 바꾸면, 관리자 옆 pm 하나가
/// 두 홈의 현황을 오류 없이 읽어 `sync.state` 가 `behind`·`ahead` 이고(화면 모형이 읽는다), 읽기는 두 홈의 파일·기록 바이트와
/// `git status --porcelain` 을 바꾸지 않는다(그대로 갈래라 맞추지 않는다). 엔진이 실행 중 두는 `.project_manager/.local` 의 잠금
/// 파일은 이 PC 전용 자리라 견주지 않는다.
#[test]
#[ignore]
fn one_pm_reads_two_homes_recorded_at_other_versions() {
    let real = Real::new("real-two-versions");
    let major: u64 = pm_core::ENGINE_REV.trim_start_matches('v').split('.').next().expect("주 번호").parse().expect("수");
    let ahead = format!("v{}.0.0", major + 1);
    for (name, version, state) in [("old home", "v0.0.1", pm_manager_model::SyncState::Behind), ("new home", ahead.as_str(), pm_manager_model::SyncState::Ahead)] {
        let (home, response) = real.applied_home(name);
        assert_eq!(response["ok"], json!(true), "{response}");
        let pin_path = home.join(".project_manager").join("engine.pin");
        let pin = std::fs::read_to_string(&pin_path).expect("판 고정");
        let lines: Vec<String> = pin.lines().map(|line| if line.starts_with("version=") { format!("version={version}") } else { line.to_string() }).collect();
        std::fs::write(&pin_path, format!("{}\n", lines.join("\n"))).expect("기록 쓰기");
        let porcelain = |home: &Path| real.git(home, &["status", "--porcelain"]);
        let (files, status_before, pin_bytes) = (files_of(&home), porcelain(&home), std::fs::read(&pin_path).expect("기록"));
        let answer = real.post("status", json!([text(&home), false, false, false]));
        assert!(answer.get("error").is_none(), "{name}: {answer}");
        let document: StatusDocument = serde_json::from_value(answer).expect("화면 모형이 읽는다");
        assert_eq!((document.sync.state, document.sync.recorded.version.as_str()), (state, version), "{name}");
        let after = files_of(&home);
        let changed: Vec<&String> = after.iter().filter(|file| !files.contains(file)).map(|(path, _)| path)
            .chain(files.iter().filter(|file| !after.contains(file)).map(|(path, _)| path)).collect();
        assert!(changed.is_empty(), "{name}: 현황 읽기가 홈 파일을 바꿨다: {changed:?}");
        assert_eq!(porcelain(&home), status_before, "{name}");
        assert_eq!(std::fs::read(&pin_path).expect("기록"), pin_bytes, "{name}: 현황 읽기가 맞춘 판 기록을 바꿨다");
    }
}

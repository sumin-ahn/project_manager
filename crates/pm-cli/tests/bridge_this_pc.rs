//! 1.x 이전에서 이 PC 에만 있던 파일: 쓰기 전의 거절(돌려받지 않은 위임), 옮기고 지우는 파일과 백업, 링크, 끊긴 뒤 이어 하기, 다른 PC, 이미 2.x 인 홈. 파일의
//! 이름과 꼴은 1.11 의 코드가 만드는 것이다.

use crate::bridge::{assert_same_tree, backup, pulled_pc2, v111_home, STUB_REMOVED};
use crate::bridge_sessions::{v1_form, v1_written};
use crate::common::update_home::{write, UpdateHome, CONF};
use crate::common::Run;
use pm_core::git_policy::GRANT_DIR_NAME;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::collections::BTreeSet;

const LOCAL: &str = ".project_manager/.local";
const TICKETS: &str = ".project_manager/wiki/tickets";
const RECORD: &str = ".project_manager/.local/delegate-rounds.jsonl";
const PIN: &str = ".project_manager/engine.pin";
const CONF_REL: &str = ".project_manager/local.conf";
const COPIES: &str = "work/app_1/.project_manager/.local/delegate-ticket-copies";
const RUN_ID: &str = "939a094e352f4465a30f238b9b7f8b93";

fn put(home: &UpdateHome, rel: &str, text: &str) {
    write(&home.path(rel), text.as_bytes());
}

fn exists(home: &UpdateHome, rel: &str) -> bool {
    std::fs::symlink_metadata(home.path(rel)).is_ok()
}

fn ran(home: &UpdateHome, args: &[&str]) -> Run {
    let run = home.pm(args);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    run
}

fn put_ticket(home: &UpdateHome, id: &str, status: &str) {
    put(home, &format!("{TICKETS}/{status}/{id}-x.md"), &format!("---\nid: {id}\ntitle: t\nstatus: {status}\ndesign: done\ncluster: C-a\n---\n\n본문\n"));
}

/// 위임 하나의 사본 폴더와 그 라운드 파일의 경로(홈 기준).
fn copy_rel(ticket: &str) -> String {
    format!("{COPIES}/C-a/{RUN_ID}/{ticket}/01-developer.md")
}

/// 1.11 이 `ticket prepare` 에서 적는 줄. 돌려받거나 버리면 같은 사본의 줄을 하나 더 적는다.
fn record_line(home: &UpdateHome, ticket: &str, collected: &str, abandoned: bool) -> String {
    let copy = dumps_str(&home.path(&copy_rel(ticket)).display().to_string());
    let abandoned = if abandoned { "\"abandoned_at\":\"2026-12-26T21:47:46+00:00\"," } else { "" };
    format!(
        "{{{abandoned}\"base_rev\":\"9ec7530cc939ea5dc066c46b8eba739e1b7d85af\",\"board_rel\":\"{TICKETS}/rounds/{ticket}/01-developer.md\",\"cluster\":\"C-a\",\"collected_at\":{collected},\"copy\":{copy},\"ordinal\":1,\"prepared_at\":\"2026-12-26T21:47:44+00:00\",\"role\":\"developer\",\"run_id\":\"{RUN_ID}\",\"ticket\":\"{ticket}\"}}\n"
    )
}

/// 준비한 위임 하나. board 에는 빈 양식이, 사본에는 `text` 가 있다.
fn put_delegation(home: &UpdateHome, ticket: &str, text: &str) {
    put(home, &format!("{TICKETS}/rounds/{ticket}/01-developer.md"), &v1_form("developer.md"));
    put(home, &copy_rel(ticket), text);
    let folder = copy_rel(ticket).replace("/01-developer.md", "");
    put(home, &format!("{folder}/spec.md"), "명세\n");
    put(home, &format!("{folder}/rounds/00.md"), "앞 라운드\n");
}

fn put_lease(home: &UpdateHome, tasks: &[&str]) {
    let tasks: Vec<String> = tasks.iter().map(|task| format!(r#"{{"name": "{task}", "prefix": null, "started": "t"}}"#)).collect();
    put(
        home,
        &format!("{LOCAL}/worktree-leases.json"),
        &format!(r#"{{"leases": [{{"slot": "work/app_1", "repo": "app", "session": "", "started": "t", "state": "idle"}}], "tasks": [{}]}}"#, tasks.join(", ")),
    );
}

// ── 쓰기 전의 거절 ──

/// 돌려받지 않은 위임이 있으면 아무것도 바꾸지 않고, 보인 1.11 의 명령에 넣을 값이 모두 있다.
#[test]
fn uncollected_work_stops_before_any_write() {
    let home = v111_home("pc-uncollected");
    put_lease(&home, &["main"]);
    for (ticket, text) in [("T-0001", v1_form("developer.md")), ("T-0002", v1_written("developer.md"))] {
        put_ticket(&home, ticket, "claimed");
        put_delegation(&home, ticket, &text);
    }
    put(&home, RECORD, &format!("{{깨진 줄\n{}{}", record_line(&home, "T-0001", "null", false), record_line(&home, "T-0002", "null", false)));
    home.commit();
    let before = home.snapshot();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("[중단] 돌려받지 않은 위임이 2건 있다. 2.x 에는 돌려받는 명령이 없다. 원격을 받은 것 말고는 바뀐 것이 없다. "), "{}", run.err);
    let python = if cfg!(windows) { "py" } else { "python3" };
    let slot = home.path("work/app_1").display().to_string();
    for (ticket, reason) in [("T-0001", ""), ("T-0002", " --discard-reason '<까닭>'")] {
        let copy = home.path(&copy_rel(ticket)).display().to_string();
        assert!(run.err.contains(&format!("  - {ticket} developer: {copy}\n")), "{}", run.err);
        let command = format!("{python} .project_manager/tools/pm_delegate.py ticket");
        assert!(run.err.contains(&format!("{command} collect --copy {copy} --cwd {slot}\n")), "{}", run.err);
        assert!(run.err.contains(&format!("{command} abandon --copy {copy} --cwd {slot} --assume-dead{reason}\n")), "{}", run.err);
    }
    assert!(run.err.contains("그 사본의 폴더를 다른 곳으로 옮긴다") && run.err.trim_end().ends_with("다시 돌리기: pm update"), "{}", run.err);
    assert_same_tree(&home.snapshot(), &before, "거절");
}

/// 티켓이 어느 상태든 끝나지 않았으면 막는다. 1.11 의 초안(`.drafts/`)도 같다. 끝난 티켓의 것, 돌려받은 초안의 것, 티켓이 없는 것만 있으면 지나간다.
#[test]
fn uncollected_work_stops_in_every_open_state() {
    let make = |tag: &str, states: &[(&str, &str, &str)]| {
        let home = v111_home(tag);
        put_lease(&home, &["main"]);
        let mut lines = String::new();
        for (ticket, status, collected) in states {
            if *status != "none" {
                put_ticket(&home, ticket, status);
            }
            put_delegation(&home, ticket, &v1_written("developer.md"));
            lines += &record_line(&home, ticket, collected, false);
        }
        put(&home, RECORD, &lines);
        home.commit();
        home
    };
    let open = [("T-0001", ".drafts", "null"), ("T-0002", "open", "null"), ("T-0003", "claimed", "null"), ("T-0004", "blocked", "null")];
    for (index, state) in open.iter().enumerate() {
        let home = make(&format!("pc-state{index}"), &[*state, ("T-0009", "done", "null")]);
        let before = home.snapshot();
        let run = home.pm(&["update"]);
        assert!(run.code == 1 && run.err.contains("위임이 1건 있다") && run.err.contains(&format!("  - {} developer: ", state.0)), "{state:?}\n{}", run.err);
        assert_same_tree(&home.snapshot(), &before, state.1);
    }
    let home = make("pc-state-all", &open);
    assert!(home.pm(&["update"]).err.contains("위임이 4건 있다"));
    let home = make("pc-state-none", &[("T-0001", ".drafts", "\"2026-12-26T22:00:00+00:00\""), ("T-0002", "done", "null"), ("T-0003", "none", "null")]);
    ran(&home, &["update"]);
}

/// 돌려받았거나 버린 것, 사본이나 티켓이 없는 것, 끝난 티켓의 것은 막지 않는다. 잃을 글이 있던 사본은 백업에 남는다.
#[test]
fn finished_or_missing_copies_do_not_stop() {
    let home = v111_home("pc-finished");
    put_lease(&home, &["main"]);
    let mut lines = "[]\n\"글\"\n".to_string();
    for (ticket, status, collected, abandoned) in
        [("T-0001", "claimed", "\"2026-12-26T22:00:00+00:00\"", false), ("T-0002", "claimed", "null", true), ("T-0003", "done", "null", false), ("T-0004", "claimed", "null", false)]
    {
        put_ticket(&home, ticket, status);
        put_delegation(&home, ticket, &v1_written("developer.md"));
        lines += &record_line(&home, ticket, "null", false);
        if collected != "null" || abandoned {
            lines += &record_line(&home, ticket, collected, abandoned);
        }
    }
    std::fs::remove_dir_all(home.path(&copy_rel("T-0004")).parent().unwrap()).unwrap();
    // board 의 글과 같은 사본은 백업하지 않는다.
    put(&home, &format!("{TICKETS}/rounds/T-0001/01-developer.md"), &v1_written("developer.md"));
    lines += &record_line(&home, "T-0009", "null", false);
    put_delegation(&home, "T-0009", &v1_written("developer.md"));
    put(&home, RECORD, &lines);
    let run = ran(&home, &["update"]);
    assert!(!exists(&home, COPIES) && !exists(&home, RECORD), "{}", run.out);
    assert_eq!(std::fs::read_to_string(backup(&home, RECORD)).unwrap(), lines);
    for ticket in ["T-0002", "T-0003", "T-0009"] {
        assert_eq!(std::fs::read_to_string(backup(&home, &copy_rel(ticket))).unwrap(), v1_written("developer.md"), "{ticket}");
        assert!(run.out.contains(&format!("    - {} (백업: ", copy_rel(ticket))), "{}", run.out);
    }
    assert!(!backup(&home, &copy_rel("T-0001")).exists());
}

// ── 옮기고 지우는 파일 ──

const ROLES: [&str; 5] = ["architect", "code-reviewer", "developer", "developer-hard", "researcher"];

fn role_files() -> Vec<String> {
    [(".claude/agents", "md"), (".codex/agents", "toml"), (".opencode/agents", "md")]
        .iter()
        .flat_map(|(folder, suffix)| ROLES.map(|role| format!("{folder}/{role}.{suffix}")))
        .collect()
}

/// 백업하고 지우는 파일. 글이 저마다 다르다.
fn backed_files() -> Vec<String> {
    let mut files = role_files();
    files.extend(
        [
            ".project_manager/review_context.local.md",
            ".project_manager/wiki/pm_state.md",
            ".project_manager/.local/tasks/main/pm_state.md",
            ".project_manager/.local/tasks/_ended/old-20261201/pm_state.md",
            RECORD,
            ".project_manager/.local/review_rounds.json",
            "work/app_1/.project_manager/.local/review_rounds.json",
            ".project_manager/.local/raw_outputs.json",
            ".project_manager/.local/delegate/pm_delegate_20261201.txt",
            ".project_manager/.local/delegate/sub/additional_reviewer_1.json",
            ".project_manager/.local/delegate/external_review_2.txt",
            ".project_manager/.local/review/C-a/prompt.md",
            ".project_manager/.local/delegate-channel/내 메모.txt",
        ]
        .map(str::to_string),
    );
    files
}

/// 백업 없이 지우는 사본과 표식.
fn dropped_files() -> Vec<String> {
    [
        "delegate-rounds.jsonl.lock",
        "raw_outputs.json.lock",
        "review_rounds.lock",
        "dashboard.lock",
        "release-must-fix",
        "delegate-channel/codex-observations.jsonl",
        "task-session-claims/main.json",
        "tasks/main/todo.lock",
        "tasks/_ended/old-20261201/todo.lock",
        "ctx-stop/compact-checkpoint.k.1",
        "ctx-stop/compact-boundary.k",
        "ctx-stop/s1.done",
        "delegate-ticket-copies/T-0001/r/spec.md",
    ]
    .iter()
    .map(|name| format!("{LOCAL}/{name}"))
    .chain([".project_manager/wiki/log/dashboard.md".to_string(), "work/app_1/.project_manager/.local/review_rounds.lock".to_string(), format!("{LOCAL}/repo-hooks/code/self-test-bypass.log")])
    .collect()
}

/// 사람의 것이거나 2.x 의 것이라 그대로 두는 파일.
fn kept_files() -> Vec<String> {
    [
        ".claude/agents/translator.md",
        ".opencode/agents/reviewer-kr.md",
        ".project_manager/.local/delegate/메모.txt",
        ".project_manager/.local/ctx-stop/s2.warn",
        ".project_manager/.local/ctx-stop/s2.compact-3",
        ".project_manager/.local/slots/app_1/pm_state.md",
        "work/app_1/pm_state.md",
    ]
    .map(str::to_string)
    .to_vec()
}

fn v1_grant() -> String {
    format!("{LOCAL}/{GRANT_DIR_NAME}/{}.json", "a".repeat(64))
}

fn v2_grants() -> [String; 2] {
    [format!("{LOCAL}/{GRANT_DIR_NAME}/{}.json", "b".repeat(64)), format!("{LOCAL}/{GRANT_DIR_NAME}/shown-{}.json", "c".repeat(64))]
}

/// 1.x 가 이 PC 에 남기는 파일을 모두 둔다.
fn put_everything(home: &UpdateHome) {
    put_lease(home, &["main", "side"]);
    for rel in backed_files().iter().chain(&dropped_files()).chain(&kept_files()) {
        put(home, rel, &format!("{rel} 의 글\n"));
    }
    put(home, &v1_grant(), r#"{"session": "s", "cwd": "/x", "argv": ["git", "push"]}"#);
    put(home, &v2_grants()[0], r#"{"harness": "claude", "session": "s", "cwd": "/x", "argv": ["git", "push"]}"#);
    put(home, &v2_grants()[1], r#"{"argv": ["pm", "finish"]}"#);
}

/// 지우는 파일마다 백업에 같은 바이트가 있거나 엔진의 사본과 표식이다. 사람의 파일과 2.x 의 파일은 그대로다. 두 번째 실행은 아무것도 바꾸지 않는다.
#[test]
fn every_removed_text_is_in_the_backup() {
    let home = v111_home("pc-everything");
    put_everything(&home);
    let run = ran(&home, &["update"]);
    let mut gone: BTreeSet<String> = BTreeSet::new();
    for rel in backed_files() {
        assert!(!exists(&home, &rel), "{rel}");
        assert_eq!(std::fs::read_to_string(backup(&home, &rel)).unwrap(), format!("{rel} 의 글\n"), "{rel}");
        gone.insert(rel);
    }
    for rel in dropped_files().into_iter().chain([v1_grant()]) {
        assert!(!exists(&home, &rel) && !backup(&home, &rel).exists(), "{rel}");
    }
    for rel in kept_files() {
        assert_eq!(home.read(&rel), format!("{rel} 의 글\n"));
    }
    assert!(v2_grants().iter().all(|rel| exists(&home, rel)));
    assert!(!exists(&home, &format!("{LOCAL}/review")) && !exists(&home, &format!("{LOCAL}/delegate-channel")) && exists(&home, &format!("{LOCAL}/delegate")));
    for line in [
        "  [지움] 역할 정의 15개. ",
        "    - .codex/agents/developer-hard.toml (백업: ",
        "  [지움] .project_manager/review_context.local.md (백업: ",
        "옮겨 적을 곳: .project_manager/wiki/roles/code-reviewer.local.md\n",
        "  [지움] .project_manager/.local/raw_outputs.json (백업: ",
        "  [지움] work/app_1/.project_manager/.local/review_rounds.json (백업: ",
        "  [지움] 옛 위임과 리뷰의 원문 4개 (백업: ",
        "  [둠] .project_manager/.local/delegate/ 의 엔진이 만들지 않은 파일 1개\n",
        "  [지움] 1.x 가 남긴 사본과 표식 16개\n",
        "    - .project_manager/.local/delegate-channel/내 메모.txt (백업: ",
    ] {
        assert!(run.out.contains(line), "{line}\n{}", run.out);
    }

    // 백업까지 그대로다.
    home.commit();
    ran(&home, &["update", "--finish"]);
    let before = home.snapshot();
    let again = ran(&home, &["update", "--finish"]);
    assert!(!again.out.contains("[지움]") && !again.out.contains("[둠]") && !again.out.contains("[클론]") && !again.out.contains("[board]"), "{}", again.out);
    assert_same_tree(&home.snapshot(), &before, "두 번째 실행");
}

fn todos(home: &UpdateHome, task: &str) -> Vec<String> {
    let path = home.path(&format!("{LOCAL}/tasks/{task}/todo.json"));
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Some(JValue::Arr(rows)) = loads(&text).unwrap().get("todos").cloned() else { panic!("{text}") };
    rows.iter().map(|row| row.get("text").and_then(JValue::as_str).unwrap().to_string()).collect()
}

fn state(rows: &[&str]) -> String {
    let example = "| (예시) board | done 0 / open 0 / claimed 0 / blocked 0 |\n";
    v1_form("pm_state.md").replace(example, &format!("{example}{}", rows.iter().map(|row| format!("| {row} |\n")).collect::<String>()))
}

/// 결정 표의 행은 그 task 의 할 일이 된다. 이미 있는 글은 다시 더하지 않고, 어느 task 의 것인지 모르는 행은 보인다.
#[test]
fn state_documents_become_todos() {
    let home = v111_home("pc-state");
    put_lease(&home, &["main", "side"]);
    let of = |task: &str| format!("{LOCAL}/tasks/{task}/pm_state.md");
    put(&home, &of("main"), &state(&["결제 창 | 물음", "환불 | 정함"]));
    put(&home, &format!("{LOCAL}/tasks/main/todo.json"), r#"{"next_id": 2, "todos": [{"id": 1, "text": "환불: 정함", "created": "2026-12-01T00:00:00+00:00"}]}"#);
    put(&home, &of("side"), &state(&[]));
    put(&home, &of("gone"), &state(&["등록 없는 task | 남음"]));
    put(&home, &of("_ended/old-20261201"), &state(&["끝난 것 | 남음"]));
    put(&home, ".project_manager/wiki/pm_state.md", &state(&["홈의 결정 | 보류"]));
    let run = ran(&home, &["update"]);
    assert_eq!(todos(&home, "main"), ["환불: 정함", "결제 창: 물음"]);
    assert_eq!(todos(&home, "side"), Vec::<String>::new());
    let moved = format!("  [옮김] {} 의 결정 2건을 task main 의 할 일로 적었다. 문서는 이제 쓰이지 않는다 (백업: ", of("main"));
    assert!(run.out.contains(&moved), "{}", run.out);
    for shown in ["    - 홈의 결정: 보류\n", "    - 등록 없는 task: 남음\n"] {
        assert!(run.out.contains(shown), "{}", run.out);
    }
    assert!(!run.out.contains("끝난 것"), "{}", run.out);
    for rel in [of("main"), of("side"), of("gone"), of("_ended/old-20261201"), ".project_manager/wiki/pm_state.md".to_string()] {
        assert!(!exists(&home, &rel) && backup(&home, &rel).is_file(), "{rel}");
    }

    // task 가 하나면 홈의 문서도 그 task 의 것이다.
    let one = v111_home("pc-state-one");
    put_lease(&one, &["main"]);
    put(&one, ".project_manager/wiki/pm_state.md", &state(&["홈의 결정 | 보류"]));
    ran(&one, &["update"]);
    assert_eq!(todos(&one, "main"), ["홈의 결정: 보류"]);
}

/// 링크는 따라가지도 지우지도 않고 이름을 알린다. 가리키는 글은 그대로다.
#[cfg(unix)]
#[test]
fn links_are_left_alone() {
    let home = v111_home("pc-links");
    put_lease(&home, &["main"]);
    let away = home.tmp.0.join("away");
    for name in ["developer.md", "agents/architect.toml", "context.md", "state.md", "copies/T-0001/r/01-developer.md", "raw/pm_delegate_1.txt", "record.jsonl"] {
        write(&away.join(name), format!("{name} 의 글").as_bytes());
    }
    let links = [
        (".claude/agents/developer.md", "developer.md"),
        (".codex/agents/architect.toml", "agents/architect.toml"),
        (".project_manager/review_context.local.md", "context.md"),
        (".project_manager/.local/tasks/main/pm_state.md", "state.md"),
        (COPIES, "copies"),
        (".project_manager/.local/delegate", "raw"),
        (RECORD, "record.jsonl"),
    ];
    for (rel, target) in links {
        let path = home.path(rel);
        if path.is_dir() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(away.join(target), path).unwrap();
    }
    let walk = || -> Vec<(String, String)> {
        ["developer.md", "agents/architect.toml", "context.md", "state.md", "copies/T-0001/r/01-developer.md", "raw/pm_delegate_1.txt", "record.jsonl"].map(|name| (name.to_string(), std::fs::read_to_string(away.join(name)).unwrap())).to_vec()
    };
    let before = walk();
    let run = ran(&home, &["update"]);
    assert_eq!(walk(), before);
    for (rel, _) in links {
        assert!(home.path(rel).is_symlink(), "{rel}");
        let line = format!("  [둠] {rel} 는 링크라 그대로 두었다. 이제 쓰이지 않는다\n");
        assert_eq!(run.out.matches(&line).count(), 1, "{rel}\n{}", run.out);
    }
}

/// 도중에 멈춰도 같은 명령이 남은 것부터 하고, 끝난 모습이 한 번에 끝난 홈과 같다.
#[cfg(unix)]
#[test]
fn a_stopped_move_resumes() {
    use std::os::unix::fs::PermissionsExt;
    let set = |home: &UpdateHome, rel: &str, mode: u32| std::fs::set_permissions(home.path(rel), std::fs::Permissions::from_mode(mode)).unwrap();
    let make = |tag: &str| {
        let home = v111_home(tag);
        put_everything(&home);
        put(&home, &format!("{LOCAL}/tasks/main/pm_state.md"), &state(&["결제 창 | 물음"]));
        put(&home, &format!("{LOCAL}/tasks/side/pm_state.md"), &state(&["환불 | 정함"]));
        // 1.11 의 설치가 적는 상류. 2.x 의 개발 폴더로 읽으면 빌드하려다 멈춘다.
        with_v1_upstream(&home);
        home
    };
    let whole = make("pc-whole");
    ran(&whole, &["update"]);
    ran(&whole, &["update", "--finish"]);
    // 등록 시각과 백업의 차례 번호만 다르다.
    let shape = |home: &UpdateHome| -> Vec<(String, Vec<String>)> {
        let left = home.snapshot().into_iter().map(|(rel, _)| rel).filter(|rel| !rel.starts_with(".pm_import_backups")).map(|rel| (rel, Vec::new()));
        left.chain(["main", "side"].map(|task| (task.to_string(), todos(home, task)))).collect()
    };
    for (index, stop) in [
        ".claude/agents/developer.md",
        ".project_manager/review_context.local.md",
        ".project_manager/.local/tasks/side/pm_state.md",
        ".project_manager/.local/raw_outputs.json",
        ".project_manager/.local/review/C-a/prompt.md",
    ]
    .into_iter()
    .enumerate()
    {
        let home = make(&format!("pc-stop{index}"));
        set(&home, stop, 0o000);
        if std::fs::read(home.path(stop)).is_ok() {
            // 권한을 보지 않는 사용자로 도는 시험이다.
            return;
        }
        let run = home.pm(&["update"]);
        assert_eq!(run.code, 1, "{stop}\n{}", run.out);
        assert!(run.err.contains("[엔진 오류]") && run.err.contains(stop.rsplit('/').next().unwrap()), "{stop}\n{}", run.err);
        assert!(exists(&home, stop) && home.read(CONF_REL).contains("runtime.py="), "표지는 마지막에 지운다: {stop}");
        assert!(run.err.ends_with("다시 돌리기: pm update\n"), "{stop}\n{}", run.err);
        set(&home, stop, 0o644);
        ran(&home, &["update"]);
        let (left, right) = (shape(&home), shape(&whole));
        let differ: Vec<_> = left.iter().filter(|item| !right.contains(item)).chain(right.iter().filter(|item| !left.contains(item))).collect();
        assert!(differ.is_empty(), "{stop}: {differ:?}");
        for rel in backed_files().into_iter().filter(|rel| !rel.contains("/tasks/")) {
            assert_eq!(std::fs::read_to_string(backup(&home, &rel)).unwrap(), format!("{rel} 의 글\n"), "{stop}: {rel}");
        }
    }
}

/// 1.11 의 `local.conf` 에 있는 `upstream.path` 의 폴더.
fn with_v1_upstream(home: &UpdateHome) {
    let folder = home.tmp.0.join("upstream");
    write(&folder.join("README.md"), b"1.x\n");
    assert!(home.read(CONF_REL).contains(&format!("upstream.path={}", folder.display())));
}

/// 이 PC 의 단계에서 멈춘 홈은 세 길로 이어진다. 다른 명령은 이 PC 의 옛 파일을 건드리지 않고 칠 명령을 알리며, 옛 판의 기록을 맞춘 뒤에도 같다. 알린 명령이 끝낸다.
#[test]
fn a_move_stopped_on_this_pc_ends_with_the_shown_command() {
    const LEFT: &str = "[알림] 1.x 에서 옮기던 것이 이 PC 에 남았다. pm update 로 마친다\n";
    // Windows 는 도는 진입 스크립트를 지울 수 없어 비워 두고 다음 명령이 지운다.
    let said = |run: &Run| if cfg!(windows) { run.err.replacen(STUB_REMOVED, "", 1) } else { run.err.clone() };
    let left = |home: &UpdateHome| backed_files().into_iter().filter(|rel| exists(home, rel)).collect::<Vec<_>>();
    // 백업할 폴더의 자리에 파일을 두어 그 앞에서 멈추게 한다.
    for (index, folder) in [".claude/agents", ".opencode/agents", ".project_manager/.local", ".project_manager/.local/review"].into_iter().enumerate() {
        for way in ["update", "finish", "command", "behind"] {
            let home = v111_home(&format!("pc-way{index}-{way}"));
            put_everything(&home);
            with_v1_upstream(&home);
            let blocked = backup(&home, folder);
            write(&blocked, b"");
            let run = home.pm(&["update"]);
            assert!(run.code == 1 && run.err.ends_with("다시 돌리기: pm update\n"), "{folder}\n{}\n{}", run.out, run.err);
            std::fs::remove_file(&blocked).unwrap();
            let before = left(&home);
            assert!(!before.is_empty() && !exists(&home, ".project_manager/tools"));
            if way == "behind" {
                put(&home, PIN, &home.read(PIN).replacen(&format!("version={}", pm_cli::engine_identity().version), "version=v1.9.0", 1));
            }
            if ["command", "behind"].contains(&way) {
                let run = ran(&home, &["board", "list"]);
                assert!(said(&run).ends_with(LEFT) && said(&run).contains("[맞춤]") == (way == "behind"), "{}", run.err);
                assert_eq!(left(&home), before);
            }
            let run = ran(&home, if way == "finish" { &["update", "--finish"] } else { &["update"] });
            assert!(!run.out.contains("빌드") && left(&home).is_empty(), "{folder} {way}\n{}", run.out);
            for rel in backed_files() {
                assert_eq!(std::fs::read_to_string(backup(&home, &rel)).unwrap(), format!("{rel} 의 글\n"), "{folder} {way}: {rel}");
            }
            let again = ran(&home, &["board", "list"]);
            assert!(said(&again).is_empty() && !home.read(CONF_REL).contains("upstream."), "{}", again.err);
        }
    }
}

/// 엔진 폴더를 지운 뒤 끊긴 이전도 이어서 끝내면 한 번에 끝난 것과 같은 안내로 끝난다: 옮기지 못한 보호 영역, 손으로 고칠 줄, 저장소를 정하지 못한 문서, 백업 자리, 새 터미널, 다른 PC. 다 끝난 홈의 다음
/// `pm update` 에는 나오지 않는다. 그 사이 손으로 고친 줄은 빠진다.
#[test]
fn a_resumed_move_ends_with_the_same_guide() {
    let guide = |run: &Run| -> Vec<String> {
        let from = run.out.lines().position(|line| line.starts_with("⚠️ 옮기지 못한 보호 영역: ")).unwrap_or_else(|| panic!("{}", run.out));
        run.out.lines().skip(from).filter(|line| !line.starts_with("  - 이 PC 의 pm: ") && !line.starts_with("  - 바뀐 파일을 커밋했다")).map(str::to_string).collect()
    };
    let put_all = |home: &UpdateHome| {
        put_everything(home);
        put(home, ".project_manager/wiki/pm_role.local.md", "## 보호 영역\n\n- `src/core/` 는 `pm_update` 로만\n- 운영 DB\n");
        put(home, ".project_manager/wiki/domain/a.md", "---\ntitle: a\nrepo: upstream\n---\n글\n");
        put(home, "CLAUDE.md", &home.read("CLAUDE.md").replacen("\n## 새 세션 부트스트랩\n", "\n## 새 세션 부트스트랩\n\n- 아침에는 배포하지 않는다.\n", 1));
        home.commit();
    };
    let whole = v111_home("pc-guide-whole");
    put_all(&whole);
    let whole = guide(&ran(&whole, &["update"]));
    for line in ["    - `src/core/` 는 `pm_update` 로만", "⚠️ 옮기지 못한 자리 1곳", "    CLAUDE.md:", "⚠️ 문서 1개의 `repo: upstream` 이 "] {
        assert!(whole.iter().any(|shown| shown.starts_with(line)), "{line}: {whole:?}");
    }
    assert!(whole.iter().any(|line| line.contains("의 백업: ")) && whole.iter().any(|line| line.contains("새로 연 터미널")) && whole.last().unwrap().contains("다른 PC 는 pull 한 뒤"), "{whole:?}");
    for way in [&["update"][..], &["update", "--finish"]] {
        let home = v111_home(&format!("pc-guide{}", way.len()));
        put_all(&home);
        with_v1_upstream(&home);
        // 이 PC 의 단계에서 멈춘다.
        let blocked = backup(&home, ".claude/agents");
        write(&blocked, b"");
        let run = home.pm(&["update"]);
        std::fs::remove_file(&blocked).unwrap();
        assert!(run.code == 1 && !exists(&home, ".project_manager/tools") && !run.out.contains("다리 끝"), "{}\n{}", run.out, run.err);
        let run = ran(&home, way);
        assert_eq!(guide(&run), whole, "{}", run.out);
        let next = ran(&home, &["update", "--finish"]);
        assert!(!next.out.contains("다리") && !next.out.contains("손으로 고친다"), "{}", next.out);
    }
}

// ── 설정 ──

/// 위임과 추가 리뷰의 키는 옛 값을 보이고 지운다. 시험 역할은 developer 의 값으로 시작한다. 남긴 키는 2.x 가 모두 안다.
#[test]
fn retired_settings_leave_with_their_values() {
    let home = v111_home("pc-conf");
    let mine = "delegate.idle_timeout=600\ndelegate.developer.harness=claude\ndelegate.developer.model=sonnet\ndelegate.developer.hard.harness=claude\ndelegate.developer.hard.model=opus\ndelegate.model_alias.best=opus\n";
    let gone = "delegate.enabled=false\ndelegate.timeout=900\ndelegate.developer.fallback.harness=codex\ndelegate.developer.fallback.model=m\nadditional_reviewer.mode=auto\nreview_paths=a,b\n";
    let base = home.read(CONF_REL);
    put(&home, CONF_REL, &format!("{base}# 내 메모\n{mine}{gone}"));
    let old = home.read(CONF_REL);
    let run = ran(&home, &["update"]);
    let conf = home.read(CONF_REL);
    assert!(conf.contains(mine) && conf.contains("# 내 메모\n"), "{conf}");
    for line in gone.lines() {
        assert!(!conf.contains(line.split('=').next().unwrap()), "{conf}");
    }
    assert!(conf.contains("delegate.qa.harness=claude\n") && conf.contains("delegate.qa.model=sonnet\n") && !conf.contains("delegate.qa.reasoning"), "{conf}");
    assert_eq!(std::fs::read_to_string(backup(&home, CONF_REL)).unwrap(), old);
    for shown in ["delegate.enabled=false", "delegate.timeout=900", "delegate.developer.fallback.harness=codex", "additional_reviewer.mode=auto", "시험 역할에 developer 의 값을 넣음 delegate.qa.harness=claude, delegate.qa.model=sonnet"] {
        assert!(run.out.contains(shown), "{shown}\n{}", run.out);
    }
    assert!(run.out.contains("  [알림] 1.x 에서 위임을 꺼 두었다(false).") && run.out.contains("`pm board edit <티켓> --tier pm-direct`"), "{}", run.out);
    let status = ran(&home, &["config", "status", "--json"]);
    let conf = loads(&status.out).unwrap().get("conf").cloned().unwrap();
    assert_eq!(conf.get("unknown"), Some(&JValue::Arr(Vec::new())), "{}", status.out);
}

/// 이미 2.x 인 홈의 `pm update` 는 사람이 정한 값과 같은 이름의 문서를 건드리지 않는다. 이름이 `fallback` 인 모듈의 설정과 지운 시험 역할도 그대로다.
#[test]
fn a_module_named_fallback_keeps_its_settings() {
    let conf = format!("{CONF}delegate.developer.harness=claude\ndelegate.developer.model=sonnet\ndelegate.developer.fallback.harness=codex\ndelegate.developer.fallback.model=m\nuser=me\n");
    let home = UpdateHome::new("pc-v2", &conf);
    put_lease(&home, &["main"]);
    ran(&home, &["update", "--finish"]);
    let kept = home.read(CONF_REL);
    assert!(kept.contains("delegate.developer.fallback.harness=codex\ndelegate.developer.fallback.model=m\n") && !kept.contains("delegate.qa."), "{kept}");
    let mine = [".claude/agents/developer.md", ".project_manager/review_context.local.md", ".project_manager/wiki/pm_state.md", ".project_manager/.local/tasks/main/pm_state.md"];
    for rel in mine {
        put(&home, rel, &state(&["내 표 | 그대로"]));
    }
    put_ticket(&home, "T-0001", "claimed");
    let round = format!("{TICKETS}/rounds/T-0001/01-architect.md");
    put(&home, &round, "## 설계 (architect · 2026-12-20)\n\n쓰는 중\n");
    // 옛 이름의 키 하나가 남아 있어도 같다.
    put(&home, CONF_REL, &format!("{kept}ctx_nudge_pct=30\n"));
    home.commit();
    let before: Vec<String> = mine.iter().map(|rel| home.read(rel)).chain([home.read(&round), home.read(&format!("{TICKETS}/claimed/T-0001-x.md"))]).collect();
    ran(&home, &["update", "--finish"]);
    let after: Vec<String> = mine.iter().map(|rel| home.read(rel)).chain([home.read(&round), home.read(&format!("{TICKETS}/claimed/T-0001-x.md"))]).collect();
    assert_eq!(after, before);
    assert!(home.read(CONF_REL).starts_with(&kept) && home.read(CONF_REL).contains("ctx.checkpoint_at_pct=70\n"), "{}", home.read(CONF_REL));
}

// ── 다른 PC ──

/// 다른 PC 가 먼저 넘긴 홈에서 이 PC 의 돌려받지 않은 글은 지우지 않고 알린다. 받은 뒤 고치지 않은 사본은 지운다. 사람이 치우면 다음 갱신이 기록을 정리한다.
/// board 는 이 PC 가 올리는 파일만 고친다.
#[test]
fn another_pc_keeps_its_copies() {
    let (_pc1, home) = pulled_pc2("pc-other");
    put_lease(&home, &["main"]);
    // 2.x 가 이미 올린 티켓과 쓰는 중인 라운드.
    put_ticket(&home, "T-0003", "claimed");
    let working = format!("{TICKETS}/rounds/T-0003/01-architect.md");
    put(&home, &working, "## 설계 (architect · 2026-12-26)\n\n2.x 의 세션이 쓰는 중\n");
    home.commit();
    // 이 PC 에만 있던 1.x 의 티켓과 돌려받은 라운드.
    put_ticket(&home, "T-0001", "claimed");
    put_ticket(&home, "T-0002", "claimed");
    put_delegation(&home, "T-0001", &v1_written("developer.md"));
    put_delegation(&home, "T-0002", &v1_form("developer.md"));
    let collected = format!("{TICKETS}/rounds/T-0001/02-architect.md");
    put(&home, &collected, &v1_written("architect.md"));
    put(&home, RECORD, &(record_line(&home, "T-0001", "null", false) + &record_line(&home, "T-0002", "null", false)));
    let record = home.read(RECORD);

    let run = ran(&home, &["update", "--finish"]);
    let notice = format!("  [알림] 돌려받지 않은 위임의 글이 이 PC 에 있다: T-0001 developer, {}. ", home.path(&copy_rel("T-0001")).display());
    assert!(run.out.contains(&notice) && !run.out.contains("이 PC 에 있다: T-0002"), "{}", run.out);
    assert_eq!((home.read(&copy_rel("T-0001")), home.read(RECORD)), (v1_written("developer.md"), record.clone()));
    assert!(!exists(&home, &copy_rel("T-0002")));
    assert!(home.read(&collected).contains(r#""by": "architect""#) && home.read(&format!("{TICKETS}/claimed/T-0001-x.md")).contains("design: n/a\n"));
    assert!(!home.read(&working).contains("submitted") && home.read(&format!("{TICKETS}/claimed/T-0003-x.md")).contains("design: done\n"), "올라가 있던 것은 그대로다");
    assert!(!home.read(CONF_REL).contains("runtime.py"));

    // 표지가 없어진 뒤에도 남은 글을 지우지 않는다.
    let again = ran(&home, &["update", "--finish"]);
    assert!(again.out.contains(&notice) && home.path(&copy_rel("T-0001")).exists(), "{}", again.out);
    std::fs::remove_dir_all(home.path(&copy_rel("T-0001")).parent().unwrap()).unwrap();
    let last = ran(&home, &["update", "--finish"]);
    assert!(!last.out.contains("[알림] 돌려받지") && !exists(&home, RECORD) && !exists(&home, COPIES), "{}", last.out);
    assert_eq!(std::fs::read_to_string(backup(&home, RECORD)).unwrap(), record);
}

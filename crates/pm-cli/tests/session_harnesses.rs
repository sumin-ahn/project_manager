//! Codex, OpenCode, agy 에서 같은 흐름과, 하네스마다 다른 깨우기(AT-011).

use crate::session_support::{object, text, write, SessionLab, CLUSTER, SLOT, TASK};
use pm_core::session_rules::submit_records;
use pm_core::worktree_records::OpenedBy;
use pm_pycompat::pyjson::JValue;

const NOTICE: &str = "읽지 않은 메시지가 있다. `pm session inbox` 를 실행한다";
const CODEX_ROLE: &str = "019c0de0-bbbb-7000-8000-000000000001";
const OPENCODE_ROLE: &str = "ses_role00000000000000000001";

fn role_number(harness: &str) -> &'static str {
    if harness == "codex" { CODEX_ROLE } else { OPENCODE_ROLE }
}

/// 가짜 `opencode` 가 받은 (METHOD, 경로, 몸).
fn api_calls(lab: &SessionLab) -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(lab.state.join("api")).unwrap_or_default();
    text.lines().map(|line| line.splitn(3, '\t').map(str::to_string).collect::<Vec<_>>()).map(|cells| (cells[0].clone(), cells[1].clone(), cells[2].clone())).collect()
}

/// 맡기기부터 리뷰, 새 대화, 끝내기까지. 기록과 편지는 Claude 와 같다.
#[test]
fn the_same_cycle_in_every_harness() {
    for (harness, values, hard) in [("codex", "codex gpt-5.5 high", "codex gpt-5.5-hard high"), ("opencode", "opencode ollama/glm high", "opencode ollama/glm-hard high"), ("agy", "agy gemini-a", "agy gemini-a-hard")] {
        let lab = SessionLab::opened(harness, &format!("cycle-{harness}"));
        let pm = lab.pm_session.to_string();
        let out = lab.shell(&pm, "pm session assign developer T-0001 '쿠폰 칸을 더한다'").ok();
        assert!(out.starts_with("맡김: developer ← T-0001 (tier: normal, 메시지 1)\n"), "{out}");
        assert!(out.contains(&format!("  슬롯 {SLOT} (묶음 {CLUSTER})\n  임시 폴더 .project_manager/.local/tmp/T-0001 (묶음을 닫을 때 지운다)\n  세션 새로 띄움 ({values})\n결과나 문제는 메시지로 온다.\n")), "{out}");
        let row = lab.row("developer");
        assert_eq!((row.session.as_str(), row.opened_by, row.permission.as_deref()), ("", OpenedBy::Pm, None));

        let session = lab.launched();
        let joined = lab.join(&session);
        assert!(joined.starts_with(&format!("developer 로 등록했다 (등록 번호 {}, task {TASK}, {harness}).\n맡은 일 1건\n  T-0001 구현, 슬롯 {SLOT}\n", row.id)), "{joined}");
        assert!(joined.contains("  글: 쿠폰 칸을 더한다\n=== .project_manager/board/tickets/rounds/T-0001/01-developer.md\n"), "{joined}");

        // 일하는 중에 온 메시지. Codex 와 agy 는 다음 도구 호출에서 알고, OpenCode 는 하네스가 글을 넣으므로 알림 줄이 없다.
        lab.shell(&pm, "pm session send developer '빈 칸도 본다'").ok();
        let told = lab.next_text(&session);
        assert_eq!(told.contains(NOTICE), harness != "opencode", "{harness}: {told}");
        assert!(lab.shell(&session, "pm session inbox").ok().contains("빈 칸도 본다"));
        assert!(!lab.next_text(&session).contains(NOTICE));

        lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
        assert_eq!(lab.editing(), [("a/x.txt".to_string(), row.id)]);
        lab.fill_round(&session, "T-0001/01-developer.md", "쿠폰 칸을 더했다.");
        let waiter = (harness == "agy").then(|| lab.agy_waiter(&pm));
        let submitted = lab.shell(&session, "pm session submit T-0001 '쿠폰 칸'").run.unwrap();
        assert_eq!(submitted.code, 0, "{}{}", submitted.out, submitted.err);
        assert!(submitted.out.contains("제출: T-0001 → pm (메시지 3)\n"), "{}", submitted.out);
        assert_eq!(submitted.err.contains("시험이 도는 동안 턴을 끝내지 않는다"), harness != "opencode", "{}", submitted.err);
        assert_eq!((lab.slot_commits(), lab.files_of("HEAD")), (vec!["T-0001 쿠폰 칸".to_string()], vec!["a/x.txt".to_string()]));
        let round = std::fs::read_to_string(lab.round("T-0001/01-developer.md")).unwrap();
        assert_eq!(submit_records(&round)[0].harness, harness);
        // 사용자가 띄운 PM 이 제출로 깨어났다. agy 의 PM 은 자기가 띄운 기다리는 명령이 끝나 깨어난다.
        let inbox = match waiter {
            Some(waiter) => String::from_utf8(waiter.wait_with_output().unwrap().stdout).unwrap(),
            None => lab.shell(&pm, "pm session inbox").ok(),
        };
        assert!(inbox.contains("구현 제출. 커밋 "), "{inbox}");
        let woken = lab.launches().into_iter().filter(|launch| launch.session == pm).collect::<Vec<_>>();
        assert_eq!(woken.len(), usize::from(harness != "agy"), "{harness}: {woken:?}");
        assert!(harness == "agy" || woken[0].line().starts_with("[pm 메시지 3] main 의 developer 가 pm 에게 (T-0001). `pm session inbox` 를 실행해 읽는다."), "{woken:?}");

        // 같은 세션에 다음 티켓을 맡기고 묶음을 리뷰한다.
        let out = lab.shell(&pm, "pm session assign developer T-0002 '둘째'").ok();
        assert!(out.contains(&format!("  세션 이어 씀 ({values}, 대화 ")), "{out}");
        assert!(lab.shell(&session, "pm session inbox").ok().contains("  글: ") || lab.row("developer").read_to == 4);
        lab.fill_round(&session, "T-0002/01-developer.md", "한 일");
        lab.shell(&session, "pm session submit").ok();
        let reviewer = lab.assigned_review(CLUSTER);
        assert!(lab.edit(&reviewer, &lab.slot().join("a/x.txt"), "고침\n").denial().contains("고칠 점은 맡은 라운드에 적는다"));
        for id in ["T-0001", "T-0002"] {
            lab.write_review(&reviewer, &format!("{id}/02-code-reviewer.md"), &[], &[]);
        }
        let (_, out) = lab.submit_review(&reviewer);
        assert!(out.starts_with("판정: 통과, 필수 지적 0건\n제출: T-0001, T-0002 → pm"), "{out}");

        // 난이도가 다르면 다른 세션이고, 새 대화로 바꿔도 등록 번호는 같다.
        lab.ticket("T-0003", "hard", "n/a");
        lab.cluster(&["T-0001", "T-0002", "T-0003"]);
        lab.commit_board("셋째 티켓");
        let out = lab.shell(&pm, "pm session assign developer T-0003 '셋째'").ok();
        assert!(out.contains("맡김: developer-hard ← T-0003") && out.contains(hard), "{out}");
        lab.set_status(&session, Some("idle"));
        lab.ticket("T-0004", "normal", "n/a");
        lab.cluster(&["T-0001", "T-0002", "T-0003", "T-0004"]);
        lab.commit_board("넷째 티켓");
        let out = lab.shell(&pm, "pm session assign developer T-0004 '넷째' --new").ok();
        assert!(out.contains("  세션 새 대화로 바꿈 ("), "{out}");
        let renewed = lab.row("developer");
        assert_eq!((renewed.id, renewed.session.as_str()), (row.id, ""));

        let table = lab.shell(&pm, "pm session list").ok();
        assert!(table.contains("developer-hard") && table.contains("T-0004 구현"), "{table}");
        let out = lab.shell(&pm, "pm session end developer --force").ok();
        assert!(out.starts_with("끝냄: developer (등록 번호 "), "{out}");
        assert!(lab.records().named(TASK, "developer").is_none());
    }
}

/// 네 하네스 모두 등록의 출력에 그 판이 출하하는 역할 카드를 싣는다. 카드는 판마다 같은 글이다.
#[test]
fn every_harness_prints_the_same_role_cards() {
    for (harness, template, number) in [("claude", "claude_code", "99990000-0000-4000-8000-00000000001"), ("codex", "codex", "019c0de0-bbbb-7000-8000-00000000001"), ("opencode", "opencode", "ses_role000000000000000000001"), ("agy", "agy", "a9100000-bbbb-4000-8000-00000000001")] {
        let lab = SessionLab::opened(harness, &format!("cards-{harness}"));
        let pm = lab.pm_session.to_string();
        for (index, role) in ["architect", "developer", "code-reviewer", "qa", "researcher"].into_iter().enumerate() {
            let rel = format!(".project_manager/wiki/roles/{role}.md");
            let card = pm_infra::shipped::file(&format!("templates/{template}/{rel}")).unwrap().text().unwrap();
            assert_eq!(card.replace("\r\n", "\n"), crate::session_support::shipped(&rel).replace("\r\n", "\n"), "{harness}: {role}");
            write(&lab.home.join(&rel), &card);
            let session = format!("{number}{index}");
            let joined = lab.shell(&session, &format!("pm session join {role} --task {TASK}")).ok();
            assert!(joined.contains(&format!("=== {rel}\n{}", card.trim_end())), "{harness}: {role}\n{joined}");
            lab.shell(&pm, &format!("pm session end {role} --force")).ok();
        }
    }
}

/// OpenCode 에 만들기는 역할 세션의 agent 와 모델을 주고, 꺼진 서비스는 부른 쪽의 환경에서 세션 번호만 뺀 것으로 켠다.
#[test]
fn opencode_sessions_are_created_with_their_own_agent() {
    let lab = SessionLab::opened("opencode", "oc-create");
    let pm = lab.pm_session.to_string();
    write(&lab.state.join("service-stopped"), "");
    let mut command = lab.pm_command(Some(&pm), &["session", "assign", "developer", "T-0001", "글"]);
    command.env("PROVIDER_KEY", "k");
    let run = lab.run_with(command, "");
    assert_eq!(run.code, 0, "{}{}", run.out, run.err);
    let created = api_calls(&lab).into_iter().find(|(method, path, _)| method == "POST" && path == "/api/session").unwrap().2;
    let home = pm_pycompat::pyjson::dumps_str(&lab.home.display().to_string());
    assert_eq!(created, format!(r#"{{"title": "main developer", "agent": "build", "location": {{"directory": {home}}}, "model": {{"providerID": "ollama", "id": "glm", "variant": "high"}}}}"#));
    let names = std::fs::read_to_string(lab.state.join("service-env")).unwrap();
    assert!(names.lines().any(|name| name == "PROVIDER_KEY"), "{names}");
    assert!(!names.lines().any(|name| name == "OPENCODE_SESSION_ID"), "{names}");

    // 첫 글을 넣지 못하면 만든 세션을 지우고, 일은 남지 않는다.
    let lab = SessionLab::opened("opencode", "oc-undo");
    let pm = lab.pm_session.to_string();
    std::fs::write(lab.state.join("fail-synthetic"), "HTTP 500 x\n").unwrap();
    let out = lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1);
    assert!(out.contains("developer 를 띄우지 못했다") && out.contains("HTTP 500"), "{out}");
    assert!(lab.records().named(TASK, "developer").is_none());
    assert!(api_calls(&lab).iter().any(|(method, _, _)| method == "DELETE"));
    assert!(!lab.state.join("sessions/ses_fake000100000000000000000").exists());
}

/// 허용 대기, 실패, 닫힘은 물은 답 그대로다. 등록 전의 세션은 여러 쪽의 목록에서 제목과 폴더로 찾는다. 서비스가 꺼져 있으면 켜지 않고 쉰다고 본다.
#[test]
fn opencode_states_come_from_the_service() {
    let lab = SessionLab::opened("opencode", "oc-state");
    let pm = lab.pm_session.to_string();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let session = lab.launched();
    let state_of = |name: &str| {
        let rows = pm_pycompat::pyjson::loads(&lab.pm(Some(&pm), &["session", "list", "--json"]).ok()).unwrap();
        let JValue::Arr(rows) = rows.get("sessions").unwrap().clone() else { panic!() };
        let row = rows.into_iter().find(|row| row.get("name").and_then(JValue::as_str) == Some(name)).unwrap();
        let cell = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
        (cell("state").unwrap(), cell("attention"))
    };
    // 새것부터 보이는 목록의 앞을 다른 세션들이 채운다. 제목이 같아도 다른 폴더의 것은 아니다.
    for number in 0..5 {
        write(&lab.state.join(format!("sessions/ses_zz{number}")), "name\tother\nstatus\tidle\ncwd\t/nowhere\n");
    }
    write(&lab.state.join("sessions/ses_zz9"), "name\tmain developer\nstatus\tidle\ncwd\t/nowhere\n");
    assert_eq!(state_of("developer").0, "working");
    lab.join(&session);
    lab.set_status(&session, Some("waiting"));
    assert!(matches!(state_of("developer"), (state, Some(why)) if state == "waiting" && why.contains("허용을 기다린다")));
    lab.set_status(&session, Some("failed"));
    assert_eq!(state_of("developer"), ("idle".into(), Some("턴이 오류로 끝났다: 한도 초과".into())));
    lab.set_status(&session, None);
    // 없어진 대화는 메시지로 이어지지 않는다.
    assert!(matches!(state_of("developer"), (state, Some(why)) if state == "closed" && why.contains("`pm session end developer --force`") && !why.contains("이어 연다")));
    write(&lab.state.join("service-stopped"), "");
    assert_eq!(state_of("developer").0, "idle");
    assert!(lab.state.join("service-stopped").exists(), "묻느라 서비스를 켰다");
    lab.fail_harness("status", Some("깨짐\n"));
    assert_eq!(state_of("developer").0, "unknown");
}

/// 맡기기가 켠 서비스가 남아 있어도 `pm` 을 부른 쪽은 출력의 끝을 받는다. Windows 의 자식은 물려받을 수 있는 손잡이를 모두 받는다.
#[test]
fn a_started_service_does_not_hold_the_output() {
    let lab = SessionLab::opened("opencode", "oc-holds");
    let pm = lab.pm_session.to_string();
    let stopped = lab.state.join("service-stopped");
    write(&stopped, "");
    write(&lab.state.join("service-lingers"), "");
    let started = std::time::Instant::now();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    let took = started.elapsed();
    assert!(!stopped.exists(), "서비스를 켜지 않았다");
    write(&stopped, "");
    assert!(took < std::time::Duration::from_secs(40), "남은 서비스가 출력을 쥐고 있었다: {took:?}");
}

/// 닿지 않은 글은 종료 1 이고 편지는 남으며, 다음 글이 다시 깨운다. 닿았는지 모르는 것은 같은 편지로 다시 보내지 않는다.
#[test]
fn unreached_sessions_are_woken_by_the_next_mail() {
    for harness in ["codex", "opencode"] {
        let lab = SessionLab::opened(harness, &format!("unreached-{harness}"));
        let pm = lab.pm_session.to_string();
        let session = role_number(harness);
        lab.shell(session, "pm session join developer --task main").ok();
        assert_eq!(lab.row("developer").opened_by, OpenedBy::User);
        let lose = |lost: bool| match (harness, lost) {
            ("codex", true) => std::fs::write(lab.state.join("queue-reply"), "1\nError: thread/queue/add failed\n").unwrap(),
            ("codex", false) => std::fs::write(lab.state.join("queue-reply"), "0\nWarning: message was queued, but could not resume thread: already has an active writer\n").unwrap(),
            (_, true) => lab.set_status(session, None),
            (_, false) => lab.set_status(session, Some("idle")),
        };
        lose(true);
        let out = lab.shell(&pm, "pm session send developer '첫째'").exits(1);
        assert!(out.contains("저장: 메시지 1 → developer") && out.contains("세션이 닫혀 있다"), "{harness}: {out}");
        assert_eq!((lab.row("developer").mail_to, lab.row("developer").woke_to), (1, 0));
        lose(false);
        let known = lab.launches().len();
        assert!(lab.shell(&pm, "pm session send developer '둘째'").ok().starts_with("보냄: 메시지 2 → developer\n"));
        assert_eq!((lab.launches().len(), lab.row("developer").woke_to), (known + 1, 2));
        let inbox = lab.shell(session, "pm session inbox").ok();
        assert!(inbox.contains("첫째") && inbox.contains("둘째"), "{inbox}");
    }

    let lab = SessionLab::opened("codex", "queued");
    let pm = lab.pm_session.to_string();
    lab.shell(CODEX_ROLE, "pm session join developer --task main").ok();
    std::fs::write(lab.state.join("queue-reply"), "0\nWarning: message was queued, but could not resume thread x: start a local daemon first\n").unwrap();
    let out = lab.shell(&pm, "pm session send developer '글'").exits(1);
    assert!(out.contains("상태를 모른다") && out.contains("창을 열면 읽는다"), "{out}");
    assert_eq!(lab.row("developer").woke_to, 1, "줄은 하네스에 남아 있다");
    let sent = &lab.launches()[0];
    assert!(sent.args.contains(&"--resume".to_string()) && sent.option("--thread") == Some(CODEX_ROLE), "{sent:?}");
}

/// 하네스가 없거나 모델 이름이 틀리면 라운드도 기록도 쓰지 않는다.
#[test]
fn a_missing_program_writes_nothing() {
    for harness in ["codex", "opencode"] {
        let lab = SessionLab::opened(harness, &format!("missing-{harness}"));
        let pm = lab.pm_session.to_string();
        for name in [harness.to_string(), format!("{harness}.cmd"), format!("{harness}.exe")] {
            let _ = std::fs::remove_file(lab.bin.join(name));
        }
        let before = lab.slots.leases();
        let out = lab.shell(&pm, "pm session assign developer T-0001 '글'").exits(1);
        assert!(out.contains(&format!("`{harness}` 를 띄울 수 없다")), "{out}");
        assert_eq!(lab.slots.leases(), before);
        assert!(!lab.round("T-0001").exists() && lab.mails().is_empty());
    }
    let lab = SessionLab::opened("opencode", "bad-model");
    let pm = lab.pm_session.to_string();
    let out = lab.shell(&pm, "pm session assign developer T-0001 '글' --harness opencode --model glm").exits(1);
    assert!(out.contains("`<공급자>/<모델>` 로 적는다") && !lab.round("T-0001").exists(), "{out}");
}

/// 공용 서비스에서 돌지 않는 창은 PM 으로도 역할로도 등록하지 않는다. 다시 연 창은 받는다.
#[test]
fn a_standalone_window_is_refused() {
    let lab = SessionLab::of("opencode", "standalone");
    lab.set_status(lab.pm_session, Some("idle"));
    let out = lab.shell(lab.pm_session, "pm bootstrap --task main").exits(1);
    assert!(out.contains("[중단] 이 창은 공용 OpenCode 서비스에서 돌지 않는다(`--standalone`)") && out.contains("새로 열어 같은 명령을 다시 부른다"), "{out}");
    assert_ne!(lab.records().named(TASK, "pm").map(|row| row.session.as_str()), Some(lab.pm_session));
    lab.set_status(lab.pm_session, Some("busy"));
    lab.open_pm();
    lab.set_status(OPENCODE_ROLE, Some("idle"));
    let out = lab.shell(OPENCODE_ROLE, "pm session join developer --task main").exits(1);
    assert!(out.contains("`--standalone`"), "{out}");
    assert!(lab.records().named(TASK, "developer").is_none());
    lab.set_status(OPENCODE_ROLE, Some("busy"));
    lab.shell(OPENCODE_ROLE, "pm session join developer --task main").ok();
}

/// Codex 의 도구 출력은 잘리지 않는 길이 안이다. 넘는 메시지는 안 읽은 채 남아 `inbox` 가 잇는다.
#[test]
fn codex_output_stays_below_the_cut() {
    const CUT: usize = 40_000;
    let lab = SessionLab::opened("codex", "long");
    let pm = lab.pm_session.to_string();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    for number in 0..12 {
        lab.shell_with(&pm, "pm session send developer -", &format!("{number}번째 {}", "가".repeat(1_900))).ok();
    }
    write(&lab.home.join(".project_manager/wiki/roles/developer.md"), &"나".repeat(15_000));
    let session = lab.launched();
    let joined = lab.join(&session);
    assert!(joined.len() < CUT, "{}", joined.len());
    assert!(joined.contains("길어서 싣지 않음") && joined.contains("`pm session inbox` 로 읽는다"), "{joined}");
    let mut read = joined;
    for _ in 0..12 {
        if lab.row("developer").read_to == lab.row("developer").mail_to {
            break;
        }
        let page = lab.shell(&session, "pm session inbox").ok();
        assert!(page.len() < CUT, "{}", page.len());
        read.push_str(&page);
    }
    for number in 0..12 {
        assert_eq!(read.matches(&format!("{number}번째 가")).count(), 1 + usize::from(number < 2 && read.contains(&format!("1{number}번째"))), "{number}번째");
    }
}

/// 샌드박스 안에서 돈 명령은 아무것도 쓰지 않고, 혼자 부를 명령을 알려 준다. 샌드박스를 쓰지 않는 세션과 읽는 명령은 막지 않는다.
#[cfg(unix)]
#[test]
fn commands_inside_the_codex_sandbox_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let lab = SessionLab::opened("codex", "sandbox");
    let pm = lab.pm_session.to_string();
    let mode = |mode: u32| {
        for file in [".git/HEAD", ".git/config"] {
            std::fs::set_permissions(lab.home.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    mode(0o444);
    let before = lab.slots.leases();
    let run = lab.pm(Some(&pm), &["session", "assign", "developer", "T-0001", "칸 'x' 를 더한다"]).run.unwrap();
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    assert!(run.err.contains("샌드박스 안에서 돌았다") && run.err.contains("명령 하나만 따로 부른다: `pm --home"), "{}", run.err);
    assert!(run.err.contains("session assign developer T-0001"), "{}", run.err);
    let adr = ["adr", "new", "--title", "제목", "--slug", "x", "--summary", "요약"];
    let spike = ".project_manager/wiki/raw/spikes/x-2026-12-01.md";
    let index = ".project_manager/wiki/decisions/README.md";
    write(&lab.home.join(index), &crate::session_support::shipped(&format!("templates/claude_code/{index}")));
    let form = ".project_manager/wiki/raw/spikes/_template.md";
    write(&lab.home.join(form), &crate::session_support::shipped(form));
    write(&lab.home.join(spike), "---\ntitle: x\nstatus: draft\n---\n\n## 결론\n\n글\n");
    for args in [&["handoff", "--task", TASK, "--user-ack", TASK, "글"][..], &adr, &["spike", "seal", "x-2026-12-01", "--user-ack", "x-2026-12-01"], &["log", "add", "checkpoint", "제목", "--task", TASK, "글"]] {
        let head = lab.slots.git(&lab.home, &["rev-parse", "HEAD"]);
        let run = lab.pm(Some(&pm), args).run.unwrap();
        assert!(run.code == 1 && run.err.contains("샌드박스 안에서 돌았다"), "{args:?} {run:?}");
        assert_eq!(lab.slots.git(&lab.home, &["rev-parse", "HEAD"]), head);
    }
    assert_eq!(lab.slots.leases(), before);
    lab.pm(Some(&pm), &["session", "list"]).ok();
    mode(0o644);
    lab.pm(Some(&pm), &["session", "assign", "developer", "T-0001", "글"]).ok();
}

/// 지켜보는 프로세스는 그것을 띄운 도구 명령의 프로세스 묶음이 모두 끊겨도 산다.
#[cfg(unix)]
#[test]
fn the_watcher_outlives_the_tool_command() {
    use std::os::unix::process::CommandExt;
    let mut lab = SessionLab::of("codex", "outlive");
    lab.allow_watchers();
    let pm = lab.open_pm();
    let done = lab.state.join("assigned");
    let mut tool = lab.command("sh", Some(&pm));
    tool.args(["-c", "\"$0\" --home \"$1\" session assign developer T-0001 글 && echo ok > \"$2\" && sleep 120"]);
    tool.arg(lab.pm_command(None, &[]).get_program()).arg(&lab.home).arg(&done).process_group(0);
    let mut child = tool.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn().unwrap();
    lab.until("맡기기", || done.exists());
    let killed = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).status().unwrap();
    assert!(killed.success());
    child.wait().unwrap();
    let id = lab.row("developer").id;
    let lock = lab.home.join(format!(".project_manager/.local/sessions/{id}.watch.lock"));
    lab.until("첫 턴", || !lab.launches().is_empty());
    assert!(pm_infra::fs::lock_is_held(&lock).unwrap(), "지켜보는 프로세스가 도구 명령과 함께 끝났다");
    let names = std::fs::read_to_string(lab.state.join("launch-env")).unwrap();
    assert!(!names.lines().any(|name| name == "CODEX_THREAD_ID"), "{names}");
}

/// 사용자가 띄운 PM 은 어느 하네스에 있든 다른 하네스의 역할 세션이 낸 것으로 깨어난다.
#[test]
fn a_pm_in_another_harness_is_woken() {
    let lab = SessionLab::opened("opencode", "mixed");
    let pm = lab.pm_session.to_string();
    lab.shell(CODEX_ROLE, "pm session join developer --task main").ok();
    let known = lab.launches().len();
    lab.shell(CODEX_ROLE, "pm session send pm '물음'").ok();
    let launches = lab.launches();
    assert_eq!((launches.len(), launches[known].session.as_str()), (known + 1, pm.as_str()));
    // 편지의 받는 쪽이 다른 하네스여도 알림 줄은 Codex 의 것이다.
    lab.shell(&pm, "pm session send developer '답'").ok();
    assert!(lab.next_text(CODEX_ROLE).contains(NOTICE));
}

/// 첫 턴이 등록 전에 실패한 세션은 메시지로 이어지지 않는다. 알림도 `send` 도 거두고 다시 맡기는 명령을 말하고, 글을 받아 두지 않는다. 새로 띄운 턴의
/// 실패는 또 알린다.
#[test]
fn a_turn_that_failed_before_joining_names_end() {
    let mut lab = SessionLab::of("opencode", "oc-failed");
    lab.allow_watchers();
    let pm = lab.open_pm();
    // 하네스의 제목으로 찾으므로 상태 줄만 바꾼다.
    let fail = |lab: &SessionLab| {
        let path = lab.state.join("sessions").join(lab.launched());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("status\tbusy"), "{text}");
        std::fs::write(&path, text.replace("status\tbusy", "status\tfailed")).unwrap();
    };
    let told = |lab: &SessionLab| lab.mails().into_iter().filter(|mail| mail.to_name == "pm").map(|mail| mail.text).collect::<Vec<_>>();
    let commands = |tickets: &str| format!("  `pm session end developer --force`\n  `pm session assign developer {tickets} '<글>'`");
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    fail(&lab);
    lab.until("첫 알림", || told(&lab).len() == 1);
    let text = &told(&lab)[0];
    assert!(text.contains("한도 초과") && text.contains(&commands("T-0001")) && !text.contains("pm session send"), "{text}");

    let mails = lab.mails().len();
    let out = lab.shell(&pm, "pm session send developer '이어서 하라'").exits(1);
    assert!(out.contains("메시지를 보내지 않았다") && out.contains("한도 초과") && out.contains(&commands("T-0001")) && !out.contains("보냄"), "{out}");
    assert_eq!(lab.mails().len(), mails);
    assert!(lab.shell(&pm, "pm session list").ok().contains(&commands("T-0001")));

    lab.shell(&pm, "pm session assign developer T-0002 '둘째'").ok();
    fail(&lab);
    lab.until("둘째 알림", || told(&lab).len() == 2);
    assert!(told(&lab)[1].contains(&commands("T-0001 T-0002")), "{:?}", told(&lab));

    lab.shell(&pm, "pm session end developer --force").ok();
    lab.shell(&pm, "pm session assign developer T-0001 '글'").ok();
    lab.join(&lab.launched());
}

/// 사용자가 띄운 Codex 는 상태를 물을 수 없다. 둘째 창의 등록은 거절하되 앞의 창이 살아 있다고 하지 않는다.
#[test]
fn a_second_codex_window_hears_the_state_is_unknown() {
    let lab = SessionLab::opened("codex", "codex-second");
    lab.shell(CODEX_ROLE, "pm session join developer --task main").ok();
    let out = lab.shell("019c0de0-bbbb-7000-8000-000000000002", "pm session join developer --task main").exits(1);
    assert!(out.contains("살아 있는지 알 수 없다") && !out.contains("살아 있다") && out.contains("`pm session end developer`"), "{out}");
    assert_eq!(lab.row("developer").session, CODEX_ROLE);
}

/// `local.conf` 에 손으로 적은 틀린 추론 값은 claude 와 codex 에서 맡기기를 거절한다. 까닭에 받는 값과 고치는 명령이 있고, 그 명령대로 고치면 맡겨진다.
/// OpenCode 의 값은 모델마다 달라 여기서 보지 않는다.
#[test]
fn a_wrong_reasoning_value_refuses_the_assignment() {
    for harness in ["claude", "codex", "opencode"] {
        let lab = SessionLab::opened(harness, &format!("reasoning-{harness}"));
        let pm = lab.pm_session.to_string();
        write(&lab.home.join(".project_manager/install.json"), &format!("{{\"harnesses\": [\"{harness}\"]}}\n"));
        let conf = lab.home.join(".project_manager/local.conf");
        let written = std::fs::read_to_string(&conf).unwrap();
        write(&conf, &format!("{written}delegate.developer.reasoning=bogus\n"));
        let assign = "pm session assign developer T-0001 '글'";
        if harness == "opencode" {
            assert!(lab.shell(&pm, assign).ok().contains("bogus"));
            continue;
        }
        let refused = lab.shell(&pm, assign).exits(1);
        let fix = "pm config apply --set delegate.developer.reasoning=";
        assert!(refused.contains(&format!("{harness} 가 받지 않는 추론 값이다(지금 bogus). 받는 값: low, medium, high, xhigh, max. `{fix}<값>` 으로 고친다")), "{refused}");
        assert!(lab.launches().is_empty(), "거절한 맡기기가 세션을 띄웠다");
        lab.shell(&pm, &format!("{fix}xhigh")).ok();
        assert!(lab.shell(&pm, assign).ok().contains(" xhigh)"), "{harness}");
    }
}

/// 하네스 자체의 서브에이전트를 부르는 도구는 PM 에게도 역할 세션에게도 막지 않는다.
#[test]
fn the_harness_may_start_its_own_agents() {
    for (harness, tool, input) in [
        ("claude", "Agent", object(&[("subagent_type", text("developer")), ("prompt", text("a/x.txt 를 읽고 요약한다"))])),
        ("codex", "spawn_agent", object(&[("message", text("a/x.txt 를 읽고 요약한다"))])),
        ("opencode", "subagent", object(&[("agent", text("developer")), ("prompt", text("a/x.txt 를 읽고 요약한다"))])),
    ] {
        let (lab, developer) = SessionLab::developing(harness, &format!("own-agents-{harness}"));
        let pm = lab.pm_session.to_string();
        for session in [&pm, &developer] {
            assert_eq!(lab.blocked(session, tool, input.clone(), false), None, "{harness} {session}");
        }
    }
}

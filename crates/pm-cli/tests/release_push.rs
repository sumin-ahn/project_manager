//! `pm release push` 와 `pm release run` — 사용자의 확인 하나로 한 번만 하는 일 (ADR-0117, AT-006).

use crate::release_lab::{codex_prompt, ReleaseLab, GO, PEER, RESUMED, V};
use crate::session_support::{object, text, write, SessionLab, AGY_PM, CODEX_PM, OPENCODE_PM, PM_SESSION};
use pm_core::git_policy::GRANT_HEAD;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// 시험을 모두 통과한 통합 브랜치의 끝. (홈, 커밋)이다.
fn tested(harness: &str, tag: &str, branch: &str) -> (ReleaseLab, String) {
    let rig = ReleaseLab::of(harness, tag, branch);
    let commit = rig.merged("work.txt");
    let slot = rig.slot().display().to_string();
    assert_eq!(rig.terminal(&["board", "regression", "run", "--cwd", &slot], &[]).code, 0);
    (rig, commit)
}

fn push_line(target: &str, commit: &str) -> String {
    format!("pm release push {target} --repo shop --commit {commit}")
}

/// 사용자가 적은 줄로 태그 하나와 보호 브랜치 하나가 한 번씩 올라간다. 하네스마다 입력 훅이 다르다.
#[test]
fn a_typed_line_pushes_once() {
    for (harness, session, tag) in [("claude", PM_SESSION, "push-claude"), ("codex", CODEX_PM, "push-codex"), ("opencode", OPENCODE_PM, "push-opencode"), ("agy", AGY_PM, "push-agy")] {
        let (rig, commit) = tested(harness, tag, "release/1.0");
        assert_eq!(rig.pm, session);
        assert_eq!(rig.live().code, 0);
        let main = rig.main();
        for (target, kind) in [(V, "태그"), ("main", "보호 브랜치")] {
            let line = push_line(target, &commit);
            let ask = rig.pm(&line).exits(1);
            assert!(ask.contains(&format!("{kind} {target} 을 커밋 {} 로 올린다", &commit[..8])) && ask.contains("전체 시험                 통과") && ask.contains("실제 환경 시험            통과"), "{ask}");
            assert_eq!(ReleaseLab::asked(&ask), push_line(target, &commit[..8]));
            rig.pm(&line).exits(1);
            if target == V {
                assert_eq!((rig.tag(), rig.main()), (None, main.clone()));
            }
            rig.confirms(&ask);
            let done = rig.pm(&line).ok();
            assert!(done.contains("로 올렸다") && done.contains("CI 없음"), "{done}");
            assert!(rig.pm(&line).ok().contains("이미"), "다시 부르면 아무것도 하지 않는다");
        }
        assert_eq!((rig.tag(), rig.main()), (Some(commit.clone()), commit.clone()));
        let heads: Vec<String> = rig.log().iter().map(|line| line.split(" — ").nth(1).unwrap().to_string()).collect();
        assert_eq!(heads, ["shop v1.0.0 태그", "shop main"]);
        assert!(rig.log_text().contains(&format!("`{}` 종료 0. 커밋 {commit}.", push_line("main", &commit[..8]))), "{}", rig.log_text());
        // 쓴 확인은 남지 않는다. 태그를 지운 뒤 다시 올리려면 다시 받는다.
        rig.git(&rig.origin, &["update-ref", "-d", "refs/tags/v1.0.0"]);
        rig.pm(&push_line(V, &commit)).exits(1);
        assert_eq!(rig.tag(), None);
    }
}

/// Codex 는 대화 기록에서 그 턴을 시작한 것이 사람의 입력일 때만 허용을 기록한다. 입력은 막지 않고, 기록하지 않은 까닭을 알린다.
#[test]
fn codex_counts_only_a_turn_a_person_started() {
    let lab = SessionLab::opened("codex", "push-codex-origin");
    let pm = lab.pm_session.to_string();
    let line = format!("{GRANT_HEAD} git push --force");
    let grants = lab.home.join(".project_manager/.local").join(pm_core::git_policy::GRANT_DIR_NAME);
    let recorded = || std::fs::read_dir(&grants).map_or(0, |entries| entries.count());
    let told = |answer: &JValue| dumps(answer, JsonLayout::OneLine);
    for (trigger, why) in [(Some("queue"), "입력창에 적은 것이 아니다"), (Some("exec"), "입력창에 적은 것이 아니다"), (Some("later"), "입력창에 적은 것이 아니다"), (None, "그 줄을 찾지 못했다")] {
        let answer = codex_prompt(&lab, &pm, &line, trigger);
        assert!(told(&answer).contains(why) && told(&answer).contains("터미널에서") && answer.get("decision").is_none(), "{trigger:?}: {}", told(&answer));
        assert_eq!(recorded(), 0, "{trigger:?}");
    }
    // 읽지 못한 기록(폴더), 하위 에이전트.
    let transcript = lab.transcript(&pm);
    std::fs::remove_file(&transcript).unwrap();
    std::fs::create_dir(&transcript).unwrap();
    let prompt = |extra: &[(&str, JValue)]| lab.codex_hook("UserPromptSubmit", &pm, &[&[("prompt", text(&line)), ("turn_id", text("turn-1"))], extra].concat());
    assert!(told(&prompt(&[])).contains("대화 기록을 읽지 못했다"), "{}", told(&prompt(&[])));
    std::fs::remove_dir(&transcript).unwrap();
    prompt(&[("agent_id", text("a1"))]);
    assert_eq!(recorded(), 0);
    // 틀린 꼴은 막지 않고 알린다.
    let answer = codex_prompt(&lab, &pm, &format!("{GRANT_HEAD} git push && git status"), Some("user"));
    assert!(told(&answer).contains("허용할 수 없다") && answer.get("decision").is_none(), "{}", told(&answer));
    // 사람이 적은 글. 일하는 중에 같은 턴에 더 적은 글도 통한다.
    codex_prompt(&lab, &pm, "시작한다", Some("user"));
    assert_eq!(recorded(), 0);
    let answer = prompt(&[]);
    assert!(told(&answer).contains("1회 실행을 허용했다"), "{}", told(&answer));
    assert_eq!(recorded(), 1);
    let push = || lab.blocked(&pm, "Bash", object(&[("command", text("git push --force"))]), false);
    assert_eq!(push(), None);
    assert!(push().unwrap().contains("pm session submit"), "허용은 한 번 쓰면 없어진다");
}

/// 근거가 없거나 실패한 커밋, 통합 브랜치에 들지 않은 커밋, 다른 커밋의 태그, 브랜치 이름은 확인이 있어도 올라가지 않는다.
#[test]
fn an_unproven_commit_is_not_pushed() {
    let (rig, commit) = tested("claude", "push-refused", "release/1.0");
    let refs = rig.refs();
    let refused = |target: &str, commit: &str, why: &str| {
        rig.says(rig.pm, &push_line(target, &commit[..8.min(commit.len())]));
        let shown = rig.pm(&push_line(target, commit)).exits(1);
        assert!(shown.contains(why) && !shown.contains(GRANT_HEAD), "{target} {commit}\n{shown}");
        assert_eq!(rig.refs(), refs);
    };
    refused(V, &commit, "실제 환경 시험의 기록이 없다");
    refused("main", &commit, "실제 환경 시험의 기록이 없다");
    rig.ends("live", Some("1"));
    assert_eq!(rig.live().code, 1);
    refused(V, &commit, "실제 환경 시험이 실패했다");
    rig.ends("live", None);
    assert_eq!(rig.live().code, 0);
    refused("release/1.0", &commit, "보호 브랜치가 아닌 브랜치의 이름이다");
    refused("a..b", &commit, "태그로 쓸 수 없는 이름이다");
    refused(V, "0123456789", "찾지 못했다");

    // 시험하지 않은 커밋과, 다른 브랜치에만 있는 커밋.
    let untested = rig.merged("later.txt");
    let refs = rig.refs();
    rig.says(rig.pm, &push_line("main", &untested[..8]));
    let shown = rig.pm(&push_line("main", &untested)).exits(1);
    assert!(shown.contains("의 전체 시험 기록이 없다") && rig.count("verify") == 1, "전체 시험은 돌리지 않는다\n{shown}");
    let work = rig.lab.slot();
    write(&work.join("w.txt"), "w\n");
    rig.git(&work, &["add", "-A"]);
    rig.git(&work, &["commit", "-q", "-m", "묶음"]);
    let bundle = rig.git(&work, &["rev-parse", "HEAD"]);
    assert!(rig.pm(&push_line(V, &bundle)).exits(1).contains("통합 브랜치에 든 커밋이 아니다"));

    // 원격이 앞서거나 태그가 다른 커밋을 가리킨다.
    rig.git(&rig.origin, &["update-ref", "refs/tags/v1.0.0", &rig.main()]);
    assert!(rig.pm(&push_line(V, &commit)).exits(1).contains("이 다른 커밋"));
    rig.git(&rig.origin, &["update-ref", "-d", "refs/tags/v1.0.0"]);
    assert_eq!(rig.refs(), refs);
}

/// 터미널의 확인. 값은 저장소 이름이어야 하고, 예외 허락은 `--user-ack` 와 함께일 때만 듣는다. 세션이 준 것은 받지 않는다.
#[test]
fn only_a_terminal_may_acknowledge() {
    let (rig, commit) = tested("claude", "push-terminal", "release/1.0");
    let skip = [("PM_SKIP_LIVE_TEST", "1")];
    let push = |extra: &[&str], env: &[(&str, &str)]| rig.terminal(&[&["release", "push", V, "--repo", "shop", "--commit", &commit][..], extra].concat(), env);
    let run = push(&["--user-ack", "shop"], &[]);
    assert!(run.code == 1 && run.err.contains("실제 환경 시험의 기록이 없다"), "{}", run.err);
    let run = push(&[], &skip);
    assert!(run.code == 1 && run.err.contains("실제 환경 시험의 기록이 없다"), "{}", run.err);
    let run = push(&["--user-ack", "other"], &skip);
    assert!(run.code == 1 && run.err.contains("저장소의 이름과 다르다"), "{}", run.err);

    // 세션 번호가 환경에 있으면 `pm` 이 스스로 거절한다. 검사 훅이 없어도 같다.
    for (args, env, why) in [(&["--user-ack", "shop"][..], &[][..], "--user-ack"), (&["--user-ack", "shop"], &skip, "--user-ack"), (&[], &skip, "PM_SKIP_LIVE_TEST")] {
        for (name, session) in [("CLAUDE_CODE_SESSION_ID", PM_SESSION), ("CODEX_THREAD_ID", "019c0de0-1"), ("OPENCODE_SESSION_ID", "ses_x"), ("ANTIGRAVITY_ROOT_CONVERSATION_ID", "a9")] {
            let env = [&[(name, session)][..], env].concat();
            let run = push(args, &env);
            assert!(run.code == 1 && run.err.contains(&format!("세션에서는 {why} 를 받지 않는다")), "{name} {args:?}: {}", run.err);
            let mut go = vec!["release", V];
            go.extend(args);
            assert!(rig.terminal(&go, &env).err.contains("를 받지 않는다"));
        }
    }
    let run = rig.terminal(&["release", "run", "--repo", "shop", "--user-ack", "shop", "--", "gh", "x"], &[("CLAUDE_CODE_SESSION_ID", PM_SESSION)]);
    assert!(run.code == 1 && run.err.contains("를 받지 않는다") && rig.count("gh x") == 0, "{}", run.err);
    assert_eq!(rig.tag(), None);

    let run = push(&["--user-ack", "shop"], &skip);
    assert_eq!(run.code, 0, "{}{}", run.out, run.err);
    assert_eq!(rig.tag(), Some(commit.clone()));
    assert!(rig.log_text().contains(&format!("커밋 {commit}. 실제 환경 시험 없이 냈다(사용자가 터미널에서 허락).")), "{}", rig.log_text());
}

/// 터미널의 예외 허락으로 낸 릴리즈는 뒤의 세션 호출도 잇고, log 에 남는다. 전체 시험에는 예외가 없다.
#[test]
fn an_exception_is_kept_with_the_confirmation() {
    let rig = ReleaseLab::new("push-exception");
    let skip = [("PM_SKIP_LIVE_TEST", "1")];
    rig.ends("verify", Some("1"));
    assert_eq!(rig.terminal(&["release", V, "--user-ack", "shop"], &skip).code, 1);
    assert!(!rig.confirmation().exists());
    rig.ends("verify", None);
    rig.merged("fix.txt");
    rig.ends("publish", Some("1"));
    let run = rig.terminal(&["release", V, "--again", "--user-ack", "shop"], &skip);
    assert!(run.code == 1 && run.err.contains("이 종료 1 로 끝났다"), "{}{}", run.out, run.err);
    assert!(std::fs::read_to_string(rig.confirmation()).unwrap().contains("\"without_live_test\": true"));
    rig.ends("publish", None);
    rig.pm(GO).ok();
    assert!(rig.log_text().contains("실제 환경 시험 없이 냈다"), "{}", rig.log_text());
}

/// 확인 앞의 터미널에는 터미널에서 칠 줄이 나온다.
#[test]
fn a_terminal_is_told_what_to_type() {
    let rig = ReleaseLab::new("push-prompt");
    rig.terminal(&["release", V], &[]);
    assert_eq!(rig.live().code, 0);
    let run = rig.terminal(&["release", V], &[]);
    assert!(run.code == 1 && run.err.contains("확인하면 터미널에서: `pm release v1.0.0 --user-ack shop`") && !run.err.contains(GRANT_HEAD), "{}", run.err);
    assert_eq!(rig.terminal(&["release", V, "--user-ack", "shop"], &[]).code, 0);
    assert!(rig.tag().is_some());
}

/// 통합 브랜치가 곧 보호 브랜치면 그 브랜치를 올릴 때 실제 환경 시험은 보이기만 한다. 태그는 막는다.
#[test]
fn the_integration_branch_itself_needs_no_live_test() {
    let (rig, commit) = tested("claude", "push-self", "main");
    let ask = rig.pm(&push_line("main", &commit)).exits(1);
    assert!(ask.contains("실제 환경 시험            없음") && ask.contains(GRANT_HEAD), "{ask}");
    rig.confirms(&ask);
    rig.pm(&push_line("main", &commit)).ok();
    assert_eq!(rig.main(), commit);
    assert!(rig.pm(&push_line(V, &commit)).exits(1).contains("실제 환경 시험의 기록이 없다"));
}

/// 슬롯이 다른 곳으로 떠난 뒤에도 통합 브랜치에 든 커밋은 올릴 수 있다.
#[test]
fn a_commit_without_a_slot_is_pushed() {
    let (rig, commit) = tested("claude", "push-noslot", "release/1.0");
    assert_eq!(rig.live().code, 0);
    rig.git(&rig.slot(), &["checkout", "-q", "--detach"]);
    let ask = rig.pm(&push_line("main", &commit)).exits(1);
    rig.confirms(&ask);
    rig.pm(&push_line("main", &commit)).ok();
    assert_eq!(rig.main(), commit);
}

/// 확인한 명령 하나를 한 번 돌린다. 폴더는 저장소의 것이고, 실패하면 종료 1 과 log 가 남는다. 다시 하려면 다시 확인한다.
#[test]
fn a_confirmed_command_runs_once() {
    let rig = ReleaseLab::new("push-run");
    let line = "pm release run --repo shop -- gh release delete v1.0.0 --yes";
    let ask = rig.pm(line).exits(1);
    assert!(ask.contains("명령  gh release delete v1.0.0 --yes") && ask.contains("폴더  .repos/shop.git"), "{ask}");
    assert_eq!(ReleaseLab::asked(&ask), line);
    rig.says(rig.pm, "pm release run --repo shop -- gh release delete v1.0.1 --yes");
    rig.pm(line).exits(1);
    assert!(rig.calls().is_empty());
    rig.confirms(&ask);
    rig.pm(line).ok();
    rig.pm(line).exits(1);
    assert_eq!(rig.calls(), ["gh release delete v1.0.0 --yes"]);
    assert!(rig.log_text().contains("`gh release delete v1.0.0 --yes` 종료 0. 폴더 .repos/shop.git."), "{}", rig.log_text());

    rig.ends("gh", Some("3"));
    rig.confirms(&ask);
    let failed = rig.pm(line).exits(1);
    assert!(failed.contains("명령이 종료 3 로 끝났다"), "{failed}");
    assert!(rig.log_text().contains("종료 3. 폴더") && rig.log().len() == 2, "{}", rig.log_text());

    // 슬롯 안에서 부르면 그 폴더에서 돌고 커밋을 적는다. 없는 프로그램과 한 줄로 적을 수 없는 명령은 확인을 쓰기 전에 멈춘다.
    rig.ends("gh", None);
    let mut command = rig.lab.pm_command(None, &["release", "run", "--repo", "shop", "--user-ack", "shop", "--", "gh", "where"]);
    command.current_dir(rig.slot());
    assert_eq!(rig.lab.run_with(command, "").code, 0);
    assert!(rig.log_text().contains(&format!("종료 0. 폴더 work/shop_2, 커밋 {}.", rig.head())), "{}", rig.log_text());
    assert!(rig.pm("pm release run --repo shop -- no-such-program").exits(1).contains("no-such-program"));
    let run = rig.lab.pm(Some(rig.pm), &["release", "run", "--repo", "shop", "--", "gh", "a\nb"]).exits(1);
    assert!(run.contains("스크립트 파일 하나로 만들어"), "{run}");
    let usage = rig.terminal(&["release"], &[]);
    assert_eq!((usage.code, usage.out.is_empty() || usage.err.is_empty()), (2, true));
}

/// 되묻는 명령은 세션에서 기다리지 않고 끝나고, 사용자가 터미널에서 칠 줄이 나온다. 그 줄은 터미널에서 대답을 받는다. 릴리즈 명령도 같다.
#[test]
fn a_command_that_asks_ends_in_a_session() {
    let rig = ReleaseLab::new("push-ask");
    rig.ends("gh", Some("ask"));
    let args = ["release", "run", "--repo", "shop", "--", "gh", "publish"];
    let line = "pm release run --repo shop -- gh publish";
    rig.confirms(&rig.pm(line).exits(1));
    // 닫히지 않는 표준 입력을 준다.
    let mut command = rig.lab.pm_command(Some(rig.pm), &args);
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let held = child.stdin.take().unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("대답을 기다리며 끝나지 않는다");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    let terminal = "`pm release run --repo shop --user-ack shop -- gh publish`";
    assert!(output.status.code() == Some(1) && err.contains("종료 7") && err.contains("답할 수 없다") && err.contains(terminal), "{err}");
    let answered = rig.lab.run_with(rig.lab.pm_command(None, &["release", "run", "--repo", "shop", "--user-ack", "shop", "--", "gh", "publish"]), "123456\n");
    assert_eq!(answered.code, 0, "{}{}", answered.out, answered.err);

    let (_, ask) = rig.ready();
    rig.ends("publish", Some("ask"));
    rig.confirms(&ask);
    let stopped = rig.pm(GO).exits(1);
    assert!(stopped.contains("이 종료 7 로 끝났다") && stopped.contains("사용자가 터미널에서: `pm release v1.0.0`"), "{stopped}");
    let answered = rig.lab.run_with(rig.lab.pm_command(None, &["release", V]), "123456\n");
    assert_eq!(answered.code, 0, "{}{}", answered.out, answered.err);
}

/// 플랫폼의 시험만 적은 홈은 시험을 돌릴 수 없으므로 확인을 묻지 않고 멈춘다. 둘 다 없는 홈은 시험 없이 간다.
#[test]
fn platforms_without_the_main_command_stop_the_release() {
    let (rig, commit) = tested("claude", "push-platform", "release/1.0");
    let conf = rig.lab.home.join(".project_manager/local.conf");
    let text_of = std::fs::read_to_string(&conf).unwrap().replace("qa.live.cmd=fake-release live\n", "");
    std::fs::write(&conf, format!("{text_of}qa.platforms=arm\ntest.arm.cmd=fake-release live\n")).unwrap();
    for line in [push_line(V, &commit), GO.to_string()] {
        let shown = rig.pm(&line).exits(1);
        assert!(shown.contains("qa.platforms") && shown.contains("qa.live.cmd") && !shown.contains(GRANT_HEAD), "{shown}");
    }
    std::fs::write(&conf, text_of).unwrap();
    assert!(rig.pm(&push_line(V, &commit)).exits(1).contains(GRANT_HEAD));
}

/// 확인 글에 보인 것과 다른 일에는 확인을 쓰지 않는다. 그 확인은 없어지고, 다시 확인하면 된다.
#[test]
fn a_confirmation_covers_what_was_shown() {
    let rig = ReleaseLab::new("push-shown");
    let line = "pm release run --repo shop -- gh publish";
    rig.confirms(&rig.pm(line).exits(1));
    let from_slot = || {
        let mut command = rig.lab.pm_command(Some(rig.pm), &["release", "run", "--repo", "shop", "--", "gh", "publish"]);
        command.current_dir(rig.slot());
        rig.lab.run_with(command, "")
    };
    let moved = from_slot();
    assert!(moved.code == 1 && moved.err.contains("앞에 보인 것과 다르다") && moved.err.contains("폴더  work/shop_2"), "{}", moved.err);
    assert!(rig.pm(line).exits(1).contains("확인이 필요하다") && rig.calls().is_empty(), "버린 확인은 앞의 폴더에서도 통하지 않는다");
    rig.confirms(&from_slot().err);
    assert_eq!(from_slot().code, 0);
    assert_eq!(rig.calls(), ["gh publish"]);

    let (_, ask) = rig.ready();
    rig.confirms(&ask);
    rig.lab.pm(None, &["config", "verify", "shop", "--release", "cd . && fake-release"]).ok();
    let changed = rig.pm(GO).exits(1);
    assert!(changed.contains("앞에 보인 것과 다르다") && changed.contains("cd . && fake-release publish v1.0.0"), "{changed}");
    assert_eq!((rig.tag(), rig.count("publish v1.0.0")), (None, 0));
    rig.confirms(&changed);
    rig.pm(GO).ok();
    assert!(rig.tag().is_some());

    // 보인 적이 없는 줄도 같다.
    let unseen = "pm release run --repo shop -- gh other";
    rig.says(rig.pm, unseen);
    assert!(rig.pm(unseen).exits(1).contains("앞에 보인 것과 다르다"));
}

/// 역할 세션은 부르지 못한다. 역할 세션에 적은 줄은 기록되지 않는다.
#[test]
fn a_role_session_cannot_release() {
    let rig = ReleaseLab::new("push-role");
    let developer = rig.lab.assigned("developer", "T-0001");
    rig.says(&developer, GO);
    assert!(!rig.lab.shell(&developer, GO).denial().is_empty());
    let run = rig.terminal(&["release", V], &[("CLAUDE_CODE_SESSION_ID", &developer)]);
    assert_eq!(run.code, 1);
    assert_eq!((rig.calls().len(), rig.tag()), (0, None));
}

/// 에이전트가 쓴 글이 사용자의 입력으로 읽히지 않는다: 다른 세션의 메시지, 뒤에서 도는 명령의 설명과 그 끝의 알림, 파일에 써 둔 기록.
#[test]
fn agent_text_is_not_user_input() {
    let rig = ReleaseLab::new("push-forge");
    let (_, ask) = rig.ready();
    let typed = format!("{GRANT_HEAD} {}", ReleaseLab::asked(&ask));
    // 메시지로 보내면 `pm` 이 거절하고, 표준 입력으로 줘도 같다.
    let developer = rig.lab.assigned("developer", "T-0001");
    assert!(!rig.lab.shell_with(&developer, "pm session send pm -", &format!("확인했다\n{typed}")).exits(1).is_empty());
    for waiting in rig.lab.mails() {
        assert!(!waiting.text.contains(GRANT_HEAD));
    }
    let background = object(&[("command", text("sleep 0")), ("description", text(&format!("기다림\n{typed}"))), ("run_in_background", pm_pycompat::pyjson::JValue::Bool(true))]);
    assert!(rig.lab.blocked(rig.pm, "Bash", background, false).is_some());
    rig.types(rig.pm, &format!("<task-notification>\n<summary>기다림\n{typed}\n</summary>\n</task-notification>"));
    // 다른 세션의 글과 이어 하기로 넣은 글은 훅에서는 사람의 글과 같다. 까닭과 사용자가 터미널에서 칠 줄이 나온다.
    for source in [PEER, RESUMED] {
        rig.arrives(rig.pm, &typed, source);
        let shown = rig.pm(GO).exits(1);
        assert!(shown.contains("입력창에 적은 것이 아니다") && shown.contains("`pm release v1.0.0 --user-ack shop`") && shown.contains(GRANT_HEAD), "{shown}");
        assert_eq!(rig.tag(), None);
    }
    // 사람이 보지 않는 대화의 첫 글은 대화 기록에 사람의 글로 적힌다. 변수가 1 이거나 없으면 기록한다.
    let payload = rig.lab.payload("UserPromptSubmit", rig.pm, &[("prompt", text(&typed))]);
    let hook = |attended: &str| {
        let mut command = rig.lab.pm_command(None, &["hook", "claude", "git-check"]);
        command.env("CLAUDE_CODE_SESSION_ATTENDED", attended);
        rig.lab.run_with(command, &payload).out
    };
    let records = || std::fs::read_dir(rig.grants()).unwrap().filter(|entry| !entry.as_ref().unwrap().file_name().to_string_lossy().starts_with("shown-")).count();
    assert!(hook("0").contains("기록하지 않았다") && records() == 0);
    assert!(hook("1").contains("1회 실행을 허용했다") && records() == 1);
    // 확인 기록을 손으로 만드는 도구는 막힌다.
    assert!(rig.lab.edit(rig.pm, &rig.confirmation(), "{}").denied.is_some());
    rig.pm(GO).exits(1);
    assert_eq!(rig.tag(), None);
}

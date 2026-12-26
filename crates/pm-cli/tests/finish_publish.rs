//! 종결이 통합 브랜치를 원격에서 받고 올린다 — 차례, 원격이 앞섬, 갈라짐, 보호 브랜치, 끊김, 까닭과 확인.

use crate::common::Tmp;
use crate::finish_close::{assert_preflight_blocks, assert_side_effects_once, hook_script, write, Fx, CLOSE, CLUSTER, CLUSTER_BRANCH, INTEGRATION, TASK};
use pm_core::exit::Exit;
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 원격의 브랜치 끝.
fn remote_tip(fx: &Fx) -> String {
    fx.git(&fx.code_remote(), &["rev-parse", INTEGRATION]).trim().to_string()
}

fn local_tip(fx: &Fx) -> String {
    fx.git(&fx.bare, &["rev-parse", INTEGRATION]).trim().to_string()
}

/// 다른 사람이 통합 브랜치에 먼저 올린다.
fn someone_pushes(fx: &Fx, file: &str, text: &str) {
    let clone = fx.tmp.0.join("someone");
    if !clone.exists() {
        fx.git(&fx.tmp.0, &["clone", "-q", "-b", INTEGRATION, fx.code_remote().to_str().unwrap(), clone.to_str().unwrap()]);
    }
    fx.git(&clone, &["pull", "-q"]);
    write(&clone.join(file), text);
    fx.commit_all(&clone, "다른 사람의 커밋");
    fx.git(&clone, &["push", "-q", "origin", INTEGRATION]);
}

fn protect(fx: &Fx) {
    let areas = fx.board.join("areas.md");
    let text = std::fs::read_to_string(&areas).unwrap();
    write(&areas, &text.replace("| verify |\n|---|---|---|---|", "| verify | protected |\n|---|---|---|---|---|").replace("| command: exit 0 |", "| command: exit 0 | t1 |"));
    fx.commit_board("protected");
}

/// 원격과 이 PC 가 같고, 폴더들이 깨끗하고, 기록이 한 번씩이다.
fn published_once(fx: &Fx) {
    assert_eq!(remote_tip(fx), local_tip(fx));
    assert_eq!((fx.porcelain(&fx.work), fx.porcelain(&fx.integration)), (String::new(), String::new()));
    assert_side_effects_once(fx);
}

#[test]
fn a_close_publishes_and_moves_this_pc() {
    let fx = Fx::new("pub").with_code_remote();
    someone_pushes(&fx, "z.txt", "z\n");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let merge = &remote_tip(&fx)[..8];
    for line in ["받기: origin/t1 의 새 커밋 1개\n", "\n재배치: 커밋 2개를 t1 위로 옮겼다\n", &format!("\n올리기: {merge} 를 origin/t1 에 올렸다\n"), "\n기록: T-0007, T-0008 을 끝내고 C-rc 을 닫았다\n"] {
        assert!(run.out.contains(line), "{line}\n{}", run.out);
    }
    assert!(fx.log().contains(&format!("묶음 C-rc 을 t1 에 합쳤다: {merge}.")), "{}", fx.log());
    // 인계가 이 항목들에서 끝난 티켓을 찾는다.
    let finished = pm_core::handoff_text::tickets_after_handoff(&fx.log(), &[TASK.to_string()]).unwrap();
    assert_eq!(finished, ["T-0007", "T-0008"]);
    assert!(fx.integration.join("z.txt").exists() && fx.integration.join("src/b.py").exists());
    published_once(&fx);
}

/// 시험하는 동안 다른 사람이 먼저 올리면 덮지 않고, 새 바탕에서 다시 시험한 뒤 올린다.
#[test]
fn a_remote_that_moved_during_the_tests_is_never_overwritten() {
    let fx = Fx::new("pubmoved").with_code_remote();
    fx.counted("");
    let outcome = fx.close_in_process(&|| {
        if fx.runs() == 1 && !fx.tmp.0.join("someone").exists() {
            someone_pushes(&fx, "z.txt", "z\n");
        }
        false
    });
    assert_eq!(outcome.exit(), Exit::Success, "{}\n{}", outcome.out, outcome.err);
    assert!(outcome.out.contains("\n올리기: 그 사이 원격이 앞섰다. 다시 받는다\n"), "{}", outcome.out);
    assert_eq!(fx.runs(), 2);
    assert!(fx.subjects(&fx.code_remote(), INTEGRATION).contains(&"다른 사람의 커밋".to_string()));
    published_once(&fx);
}

/// 서버가 거절하면 이 PC 의 통합 브랜치도 기록도 그대로다. 풀고 다시 부르면 시험을 되풀이하지 않고 끝난다.
#[test]
fn a_refusal_leaves_this_pc_as_it_was() {
    let fx = Fx::new("pubrefuse").with_code_remote();
    fx.counted("");
    hook_script(&fx.code_remote(), "pre-receive", "echo '서버의 거절' >&2\nexit 1\n");
    let before = (local_tip(&fx), remote_tip(&fx), fx.log());
    let run = fx.close();
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("멈춤: origin/t1 의 원격이나 push 훅이 거절했다. 이 PC 의 통합 브랜치는 그대로다.\n") && run.err.contains("서버의 거절"), "{}", run.err);
    assert_eq!((local_tip(&fx), remote_tip(&fx), fx.log()), before);
    assert_eq!(fx.status_of("T-0007"), "claimed");
    hook_script(&fx.code_remote(), "pre-receive", "exit 0\n");
    assert_eq!(fx.close().code, 0);
    assert_eq!(fx.runs(), 1);
    published_once(&fx);
}

/// 통합 브랜치에 올리지 않은 커밋이 있으면 함께 올리고 보인다. 원격도 앞섰으면 덮지 않고 멈춘다.
#[test]
fn unsent_commits_go_along_or_stop() {
    for behind in [false, true] {
        let fx = Fx::new(&format!("pubunsent{behind}")).with_code_remote();
        write(&fx.integration.join("h.txt"), "h\n");
        fx.commit_all(&fx.integration, "손 커밋");
        let hand = local_tip(&fx);
        if behind {
            someone_pushes(&fx, "z.txt", "z\n");
        }
        let before = remote_tip(&fx);
        let run = fx.close();
        let line = format!("\n  {} 손 커밋 (", &hand[..8]);
        if behind {
            assert_eq!(run.code, 1, "{}", run.out);
            assert!(run.err.starts_with("멈춤: 이 PC 의 t1 에 원격에 없는 커밋이 있고 원격도 앞섰다.") && run.err.contains(&line), "{}", run.err);
            assert!(run.err.contains("`pm session submit`"), "{}", run.err);
            assert_eq!((local_tip(&fx), remote_tip(&fx)), (hand, before));
        } else {
            assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
            assert!(run.out.contains("함께 올라갈 이 PC 의 커밋:") && run.out.contains(&line), "{}", run.out);
            published_once(&fx);
        }
    }
}

/// 보호 브랜치는 이 PC 에만 합치고 사용자의 확인을 받는 명령을 낸다. 그 사이 원격이 앞서도, 올라간 뒤에도 같은 종결이 잇는다.
#[test]
fn a_protected_branch_waits_for_the_user() {
    let fx = Fx::new("pubprotect").with_code_remote();
    protect(&fx);
    let before = remote_tip(&fx);
    let waits = |fx: &Fx| {
        let run = fx.close();
        assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
        let command = format!("\n  pm release push t1 --repo code --commit {}\n", &local_tip(fx)[..8]);
        assert!(run.err.starts_with("멈춤: t1 은 보호 브랜치라 ") && run.err.contains(&command), "{}", run.err);
        assert_eq!(fx.status_of("T-0007"), "claimed");
    };
    waits(&fx);
    let first = local_tip(&fx);
    waits(&fx);
    assert_eq!((local_tip(&fx), remote_tip(&fx)), (first, before), "다시 부르면 같은 커밋을 보인다");
    someone_pushes(&fx, "z.txt", "z\n");
    waits(&fx);
    assert!(fx.integration.join("z.txt").exists());
    // 사용자가 올렸다.
    fx.git(&fx.integration, &["push", "-q", "origin", INTEGRATION]);
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("올리기: task/rc 는 이미 origin/t1 에 있다 ("), "{}", run.out);
    published_once(&fx);
}

/// 통합 브랜치를 든 폴더가 없어도, 원격에 그 브랜치가 없어도 끝난다.
#[test]
fn no_folder_or_no_remote_branch_is_fine() {
    for gone in ["folder", "remote-branch"] {
        let fx = Fx::new(&format!("pub{gone}")).with_code_remote();
        if gone == "folder" {
            fx.git(&fx.bare, &["worktree", "remove", fx.integration.to_str().unwrap()]);
            let leases = std::fs::read_to_string(fx.leases_file()).unwrap();
            write(&fx.leases_file(), &leases.replace(&format!(", {}", crate::finish_close::lease_row("work/code_2")), ""));
        } else {
            fx.git(&fx.code_remote(), &["symbolic-ref", "HEAD", "refs/heads/task/rc"]);
            fx.git(&fx.code_remote(), &["branch", "-q", "-D", INTEGRATION]);
        }
        let run = fx.close();
        assert_eq!(run.code, 0, "{gone}\n{}\n{}", run.out, run.err);
        assert_eq!(remote_tip(&fx), local_tip(&fx), "{gone}");
        assert_eq!(fx.status_of("T-0008"), "done");
    }
}

/// 올린 뒤 통합 폴더에 겹치는 변경이 생기면 그 변경을 두고 알린다. 종결은 끝난다.
#[test]
fn a_change_in_the_integration_folder_is_kept() {
    let fx = Fx::new("pubdirt").with_code_remote();
    let mine = fx.integration.join("src").join("a.py");
    fx.counted("");
    let outcome = fx.close_in_process(&|| {
        if fx.runs() == 1 && !mine.exists() {
            write(&mine, "사용자의 것\n");
        }
        false
    });
    assert_eq!(outcome.exit(), Exit::Success, "{}\n{}", outcome.out, outcome.err);
    assert!(outcome.err.contains("이 PC 의 t1 를 원격에 맞추지 못했다. 다음에 받을 때 맞춘다."), "{}", outcome.err);
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "사용자의 것\n");
    assert!(remote_tip(&fx) != local_tip(&fx) && fx.status_of("T-0007") == "done");
}

// ── 끊김 ────────────────────────────────────────────────────────────────

/// 인자가 맞는 git 을 부르기 전이나 부른 뒤에 프로세스가 끝난 것과 같은 실행기.
struct Cut<'a> {
    inner: RealGit<'a>,
    at: &'a dyn Fn(&Path, &[&str]) -> bool,
    after: bool,
}

struct Ended;

impl GitRunner for Cut<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        let hit = (self.at)(cwd, args);
        if hit && !self.after {
            std::panic::resume_unwind(Box::new(Ended));
        }
        let output = self.inner.run(cwd, args, env_add, timeout);
        if hit {
            std::panic::resume_unwind(Box::new(Ended));
        }
        output
    }

    fn forget_remembered(&self) {
        self.inner.forget_remembered();
    }
}

/// 어느 단계에서 끊겨도 같은 명령이 이어 끝내고 커밋과 log 항목은 하나다. 끝난 시험은 다시 돌리지 않는다.
#[test]
fn a_cut_at_any_step_is_continued_by_the_same_command() {
    let on_slot = |fx: &Fx, cwd: &Path| cwd == fx.work;
    type At<'a> = &'a dyn Fn(&Fx, &Path, &[&str]) -> bool;
    let cases: [(&str, At, bool); 8] = [
        ("rebased", &|fx, cwd, args| on_slot(fx, cwd) && args.contains(&"rebase"), true),
        ("built", &|_, _, args| args.contains(&"commit-tree"), true),
        ("before-push", &|fx, cwd, args| on_slot(fx, cwd) && args.contains(&"push"), false),
        ("after-push", &|fx, cwd, args| on_slot(fx, cwd) && args.contains(&"push"), true),
        ("before-local", &|fx, cwd, args| cwd == fx.integration && args.contains(&"merge"), false),
        ("after-local", &|fx, cwd, args| cwd == fx.integration && args.contains(&"merge"), true),
        ("board-push", &|fx, cwd, args| cwd == fx.board && args.contains(&"push"), true),
        ("home-head", &|fx, cwd, args| cwd == fx.root && args.contains(&"update-ref"), false),
    ];
    for (name, at, after) in cases {
        let fx = Fx::new(&format!("cut-{name}")).with_code_remote();
        someone_pushes(&fx, "z.txt", "z\n");
        fx.counted("");
        let cut = Cut { inner: RealGit::new(&fx.env).unwrap(), at: &|cwd, args| at(&fx, cwd, args), after };
        let ended = catch_unwind(AssertUnwindSafe(|| fx.close_with(&cut, false, &|| false)));
        assert!(ended.is_err_and(|cause| cause.is::<Ended>()), "{name}: 끊기지 않았다");
        let run = fx.close();
        assert_eq!(run.code, 0, "{name}\n{}\n{}", run.out, run.err);
        published_once(&fx);
        assert_eq!(fx.runs(), 1, "{name}");
        assert_eq!(fx.log().matches("코드를 고쳤다").count(), 1, "{name}");
    }
}

// ── 까닭과 확인 ───────────────────────────────────────────────────────────

/// 까닭이 없거나, 항목 머리로 읽히거나, 뺀 조건을 확인하지 않은 종결은 아무것도 바꾸지 않는다.
#[test]
fn a_reason_and_a_confirmation_are_required_first() {
    let fx = Fx::new("pubwhy").with_code_remote();
    let bare = ["--cluster", CLUSTER, "--task", TASK];
    let ask = "무엇을 왜 바꿨는지 적는다: `pm finish --cluster C-rc --task t1 --why '<까닭>'`";
    assert_preflight_blocks(&fx, &bare, &[&format!("까닭이 없다. {ask}")]);
    assert_preflight_blocks(&fx, &[&bare[..], &["--why", " \n"]].concat(), &[&format!("적을 글이 없다. {ask}")]);
    assert_preflight_blocks(&fx, &[&bare[..], &["--why", "글\n## [2026-12-01] fix | x"]].concat(), &["글에 항목 머리(`## [날짜]`)로 읽히는 줄이 있다."]);

    let spec = fx.spec("T-0007");
    let text = std::fs::read_to_string(&spec).unwrap();
    write(&spec, &text.replace("- [x] 코드가 바뀌었다", "- [x] 코드가 바뀌었다\n- [>] 느린 갈래 (이월: 다음 판)"));
    fx.commit_board("dropped");
    // 세션에서 부르면 사용자의 확인이 있어야 한다.
    let close = |more: &[&str]| fx.pm_env(&[&CLOSE[..], more].concat(), &[("CLAUDE_CODE_SESSION_ID", "s-1")]);
    let before = fx.state();
    for more in [&[][..], &["--user-ack", "C-other"][..]] {
        let run = close(more);
        assert_eq!(run.code, 1, "{}", run.out);
        assert!(run.err.contains("- 뺀 완료 조건이 있다. 사용자에게 물을 것: \"아래 조건을 빼고 C-rc 을 닫을까?\"") && run.err.contains("\n    T-0007: 느린 갈래 (이월: 다음 판)"), "{}", run.err);
        assert!(run.err.contains("`pm finish --cluster C-rc --task t1 --why '코드를 고쳤다' --user-ack C-rc`"), "{}", run.err);
        crate::finish_close::assert_same_state(&before, &fx.state());
    }
    let run = close(&["--user-ack", CLUSTER]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    published_once(&fx);
}

/// 닫은 티켓의 임시 폴더를 지운다. 다른 티켓의 것은 둔다.
/// 종결의 끝이 이번에 고친 파일을 적은 상태표의 줄을 말한다. 알리기만 하므로 언제나 0 이다.
#[test]
fn the_close_names_status_rows_of_changed_files() {
    let head = "# 상태\n\n| area | 모듈 | 파일 | 상태 |\n|---|---|---|---|\n";
    let row = |name: &str, path: &str| format!("| A | {name} | `{path}` | ✅ |\n");
    let said = "줄이 이번에 고친 파일을 적고 있다. 판정이 달라졌으면 고쳐 `pm session submit '<제목>'` 으로 올린다 (.project_manager/wiki/status.md)\n";
    let close = |tag: &str, status: Option<&str>, before: &dyn Fn(&Fx)| {
        let fx = Fx::new(tag).with_code_remote();
        if let Some(text) = status {
            write(&fx.root.join(".project_manager/wiki/status.md"), text);
            fx.commit_all(&fx.root, "상태표");
        }
        before(&fx);
        let run = fx.close();
        assert_eq!(run.code, 0, "{tag}: {}\n{}", run.out, run.err);
        (run.out, run.err)
    };
    let rows = [("order", "src/a.py"), ("payment", "src/"), ("다른 것", "lib/x.py"), ("셋", "src/b.py"), ("넷", "src/*.py")].map(|(name, path)| row(name, path)).concat();
    let (out, _) = close("pubrows", Some(&format!("{head}{rows}")), &|fx| someone_pushes(fx, "lib/x.py", "남의 것\n"));
    assert!(out.contains(&format!("\n상태표: order, payment, 셋 외 1 {said}")), "{out}");
    let quiet = |(out, err): (String, String)| assert!(!out.contains("상태표") && !err.contains("상태표"), "{out}\n{err}");
    quiet(close("pubnorows", Some(&format!("{head}{}", row("다른 것", "lib/x.py"))), &|_| {}));
    quiet(close("pubnostatus", None, &|_| {}));
    // 사용자가 묶음을 손으로 맞춰 올렸다. 묶음을 합친 커밋이 없어 이번에 바뀐 파일을 가릴 수 없다.
    quiet(close("pubhandrows", Some(&format!("{head}{}{}", row("order", "src/a.py"), row("남의 것", "other.txt"))), &|fx| {
        fx.git(&fx.work, &["merge", "-q", "-m", "손으로 맞춤", INTEGRATION]);
        fx.git(&fx.integration, &["merge", "-q", "--ff-only", CLUSTER_BRANCH]);
        fx.git(&fx.integration, &["push", "-q", "origin", INTEGRATION]);
    }));
    let (out, err) = close("pubstatusdir", None, &|fx| std::fs::create_dir_all(fx.root.join(".project_manager/wiki/status.md")).unwrap());
    assert!(!out.contains("상태표") && err.contains("상태표를 견주지 못함 (") && err.contains("). 종결은 끝났다\n"), "{err}");
}

#[test]
fn the_ticket_folders_for_temporary_files_are_removed() {
    let fx = Fx::new("pubtmp");
    let tmp = |ticket: &str| -> PathBuf { fx.root.join(".project_manager/.local/tmp").join(ticket) };
    for ticket in ["T-0007", "T-0099"] {
        write(&tmp(ticket).join("deep/x.txt"), "x\n");
    }
    assert_eq!(fx.close().code, 0);
    assert_eq!((tmp("T-0007").exists(), tmp("T-0099").exists()), (false, true));
}

// ── 안쪽 저장소 ────────────────────────────────────────────────────────────

fn inner_repository(fx: &Fx) -> PathBuf {
    let Tmp(tmp) = &fx.tmp;
    let (source, shared) = (tmp.join("lib-source"), tmp.join("lib.git"));
    std::fs::create_dir_all(&source).unwrap();
    fx.git(&source, &["init", "-q"]);
    write(&source.join("lib.txt"), "1\n");
    fx.commit_all(&source, "lib 1");
    fx.git(tmp, &["clone", "-q", "--bare", source.to_str().unwrap(), shared.to_str().unwrap()]);
    shared
}

/// 안쪽 저장소의 커밋을 먼저 올린다. 올리지 못하면 바깥도 올리지 않는다.
#[test]
fn an_inner_commit_goes_up_before_the_outer_one() {
    let fx = Fx::new("pubinner").with_code_remote();
    let shared = inner_repository(&fx);
    fx.git(&fx.work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", shared.to_str().unwrap(), "lib"]);
    write(&fx.work.join("lib/lib.txt"), "2\n");
    fx.commit_all(&fx.work.join("lib"), "lib 2");
    let inner = fx.git(&fx.work.join("lib"), &["rev-parse", "HEAD"]);
    fx.commit_all(&fx.work, "안쪽 저장소를 올림");
    let commit = (fx.git(&fx.work, &["rev-parse", "HEAD"]).trim().to_string(), RealGit::new(&fx.env).unwrap().patch_id(&fx.work, "HEAD").unwrap());
    let round = fx.rounds("T-0007").join("02-developer.md");
    let mut record = pm_core::session_rules::submit_records(&std::fs::read_to_string(&round).unwrap()).pop().unwrap();
    record.commits.push(commit);
    write(&round, &pm_core::session_rules::with_submit_record(&crate::finish_close::developer_round("lib"), &record));
    fx.commit_board("inner");
    hook_script(&shared, "pre-receive", "exit 1\n");
    let before = remote_tip(&fx);
    let run = fx.close();
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("안쪽 저장소의 커밋을 올리지 못했다. lib: ") && remote_tip(&fx) == before, "{}", run.err);
    hook_script(&shared, "pre-receive", "exit 0\n");
    let run = fx.close();
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("올리기: 안쪽 저장소 lib 의 커밋을 origin/task/rc 에 올렸다\n"), "{}", run.out);
    assert_eq!(fx.git(&shared, &["rev-parse", CLUSTER_BRANCH]), inner);
    assert_eq!(remote_tip(&fx), local_tip(&fx));
}

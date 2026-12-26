//! 역할 세션의 쓰기와 명령, 고치는 중인 파일의 표시(AT-005). 판정은 검사 훅의 두 진입으로 부른다.

use crate::session_rig::{work, write, SessionRig};
use pm_core::git_policy::{Judgment, Verdict};
use pm_infra::guard::{judge_git_check_command, judge_tool_input, mark_editing, EditTarget, GuardSite, Os, ShellName};
use pm_infra::pool_store::edit_records;
use pm_infra::user_home::SystemPasswd;
use pm_pycompat::pyjson::{dumps_str, loads};
use std::path::Path;

fn judged(rig: &SessionRig, session: &str, body: impl FnOnce(&pm_infra::ctx::Ctx, &GuardSite) -> Judgment) -> Judgment {
    let passwd = SystemPasswd;
    let session = format!("s-{session}");
    let site = GuardSite { session: &session, cwd: &rig.home.root, main_thread: true, harness: "claude", permission: Some("auto"), os: Os::CURRENT, passwd: &passwd };
    rig.with_ctx(|ctx| body(ctx, &site))
}

/// 파일 쓰기 도구 하나의 거절 글. 통과면 None.
fn writes(rig: &SessionRig, session: &str, path: &Path) -> Option<String> {
    let input = loads(&format!("{{\"file_path\": {}}}", dumps_str(&path.display().to_string()))).unwrap();
    let found = judged(rig, session, |ctx, site| judge_tool_input(ctx, site, "Edit", &input).unwrap());
    (found.verdict == Verdict::Deny).then_some(found.reason)
}

fn runs(rig: &SessionRig, session: &str, command: &str) -> Option<String> {
    let found = judged(rig, session, |ctx, site| judge_git_check_command(ctx, site, command, ShellName::Bash).unwrap());
    (found.verdict == Verdict::Deny).then_some(found.reason)
}

/// 구현 둘과 리뷰 하나가 슬롯 `code_1` 의 일을 맡은 홈.
fn at_work(tag: &str) -> SessionRig {
    let rig = SessionRig::new(tag);
    rig.change("developer", |row| row.work.push(work("T-0001", "developer", "work/code_1")));
    rig.change("developer-order", |row| row.work.push(work("T-0002", "developer", "work/code_1")));
    rig.change("code-reviewer", |row| row.work.push(work("T-0003", "code-reviewer", "work/code_1")));
    rig
}

/// 역할마다 자리마다의 됨과 막음.
#[test]
fn each_role_writes_only_its_places() {
    let rig = at_work("places");
    let root = &rig.home.root;
    let rounds = pm_infra::paths::tickets_dir(&rig.home).join("rounds");
    let slot = rig.slot().join("new/file.txt");
    let other_slot = root.join("work/code_2/a.txt");
    let mine = rounds.join("T-0001/01-developer.md");
    let submitted = rounds.join("T-0001/00-developer.md");
    let review = rounds.join("T-0003/01-code-reviewer.md");
    let wiki = root.join(".project_manager/wiki/status.md");
    let leases = rig.leases_path();
    let outside = rig.root.join("scratch.txt");
    for (session, path, allowed) in [
        ("developer", &slot, true),
        ("developer", &mine, true),
        ("developer", &outside, true),
        ("developer", &other_slot, false),
        ("developer", &submitted, false),
        ("developer", &review, false),
        ("developer", &wiki, false),
        ("developer", &leases, false),
        ("code-reviewer", &review, true),
        ("code-reviewer", &slot, false),
        ("code-reviewer", &mine, false),
        ("code-reviewer", &wiki, false),
        ("pm", &slot, true),
        ("pm", &wiki, true),
    ] {
        let refused = writes(&rig, session, path);
        assert_eq!(refused.is_none(), allowed, "{session} {}: {refused:?}", path.display());
        if let Some(text) = refused {
            assert!(text.contains("pm session send pm"), "{text}");
            assert!(!text.contains(pm_core::git_policy::GUARD_STOP_LINE), "역할의 거절 글에는 멈춤 지시가 없다: {text}");
        }
        // 다음 줄이 앞 줄의 표시에 걸리지 않게 한다.
        edit_records(&rig.home, |records| {
            records.leases[0].editing.clear();
            Ok(())
        })
        .unwrap();
    }
    rig.change("developer", |row| row.work.clear());
    let text = writes(&rig, "developer", &slot).unwrap();
    assert!(text.contains("맡은 일이 없어") && text.contains("사용자 요청: "), "{text}");
    // PM 은 맡은 세션의 라운드, 기록, 명령이 만드는 티켓 파일을 손으로 쓰지 않는다. 있는 티켓의 글은 고친다.
    let tickets = pm_infra::paths::tickets_dir(&rig.home).join("open");
    std::fs::create_dir_all(&tickets).unwrap();
    std::fs::write(tickets.join("T-0009-a.md"), "x\n").unwrap();
    for (path, command) in [
        (&mine, Some("pm session assign")),
        (&root.join(".project_manager/wiki/log/current.md"), Some("pm log add")),
        (&tickets.join("T-0010-b.md"), Some("pm board new")),
        (&tickets.join("T-0009-a.md"), None),
    ] {
        let refused = writes(&rig, "pm", path);
        assert_eq!(refused.is_some(), command.is_some(), "{}: {refused:?}", path.display());
        assert!(refused.unwrap_or_default().contains(command.unwrap_or_default()), "{}", path.display());
    }
}

/// `pm` 명령의 표. 진입(`command_refusal`)과 훅이 같은 답이다.
#[test]
fn role_sessions_run_only_the_listed_commands() {
    let rig = at_work("commands");
    for (command, allowed) in [
        ("pm session", true),
        ("pm session inbox", true),
        ("pm session join developer --task main", true),
        ("pm session send pm '글'", true),
        ("pm session submit", true),
        ("grep pm update README.md", true),
        ("cat docs/pm update", true),
        ("timeout 60 pm update", false),
        ("pm session remove a.txt", true),
        ("pm session list", true),
        ("pm board show T-0001", true),
        ("pm board list", true),
        ("pm board regression check", true),
        ("pm domain affected --ticket T-0001", true),
        ("pm log tail", true),
        ("pm finish --help", true),
        ("pm --version", true),
        ("pm session assign developer T-0001 '글'", false),
        ("pm session end developer", false),
        ("pm --home /x session end developer", false),
        ("pm --home=/x update", false),
        ("pm update", false),
        ("pm finish --cluster C-x", false),
        ("pm board claim T-0001", false),
        ("pm board regression run", false),
        ("pm none", false),
        ("git status && pm config status", false),
    ] {
        let refused = runs(&rig, "developer", command);
        assert_eq!(refused.is_none(), allowed, "{command}: {refused:?}");
        if !allowed {
            assert!(refused.unwrap().starts_with("이 명령은 PM 의 일이다 (developer 세션에서 부를 수 없다)"), "{command}");
            assert_eq!(runs(&rig, "pm", command), None, "PM 은 부를 수 있다: {command}");
        }
    }
    rig.change("developer-order", |row| row.name = "qa".into());
    let qa = |command: &str| runs(&rig, "developer-order", command);
    assert_eq!((qa("pm board regression run"), qa("pm board live-test record")), (None, None));
    assert!(qa("pm update").is_some());
}

/// 리뷰는 저장소의 검증 명령을 글자 그대로 부르지 못한다. 다른 명령과 개발자는 부른다.
#[test]
fn reviewer_reads_the_recorded_result_instead_of_rerunning() {
    let rig = at_work("verify");
    let refused = runs(&rig, "code-reviewer", "git --version").unwrap();
    assert!(refused.contains("pm board regression check"), "{refused}");
    assert_eq!(runs(&rig, "code-reviewer", "git --version --build-options"), None);
    assert_eq!(runs(&rig, "developer", "git --version"), None);
}

/// 역할 세션이 자기 슬롯에서 부른 셸 명령에는 남의 슬롯 경고가 없다.
#[test]
fn role_shell_commands_in_their_slot_are_not_warned() {
    let rig = at_work("quiet");
    let command = format!("cat {}", rig.slot().join("a.txt").display());
    let found = judged(&rig, "developer", |ctx, site| judge_git_check_command(ctx, site, &command, ShellName::Bash).unwrap());
    assert_eq!(found.verdict, Verdict::Ok, "{}", found.reason);
}

/// 다른 세션의 표시는 그 파일에 변경이 남았을 때만 막는다.
#[test]
fn a_mark_blocks_only_while_the_change_remains() {
    let rig = at_work("marks");
    let (a, b) = (rig.slot().join("a.txt"), rig.slot().join("b.txt"));
    assert_eq!(writes(&rig, "developer", &a), None);
    assert_eq!(rig.editing(), [("a.txt".to_string(), 2)]);
    write(&a, "고침\n");
    let text = writes(&rig, "developer-order", &a).unwrap();
    assert!(text.starts_with("a.txt 는 developer 가 고치는 중이다 (T-0001)."), "{text}");
    assert!(text.contains("pm session send developer 'T-0002 에서 a.txt 를 고쳐야 한다. 언제 커밋하나'"), "{text}");
    assert_eq!(writes(&rig, "developer", &a), None, "자기 표시");
    assert_eq!(writes(&rig, "developer-order", &b), None, "다른 파일");
    assert_eq!(writes(&rig, "pm", &rig.home.root.join("work/code_2/a.txt")), None, "다른 슬롯의 같은 이름");
    write(&a, "a\n");
    assert_eq!(writes(&rig, "developer-order", &a), None, "되돌린 파일");
    assert_eq!(rig.editing(), [("a.txt".to_string(), 3), ("b.txt".to_string(), 3)]);
    // 끝난 세션의 표시는 막지 않는다.
    write(&a, "고침\n");
    edit_records(&rig.home, |records| {
        records.sessions.retain(|row| row.id != 3);
        Ok(())
    })
    .unwrap();
    assert_eq!(writes(&rig, "developer", &a), None);
}

/// 여러 파일 가운데 하나가 막히면 어느 것에도 표시가 없다.
#[test]
fn one_blocked_file_leaves_no_marks() {
    let rig = at_work("several");
    let b = rig.slot().join("b.txt");
    assert_eq!(writes(&rig, "developer", &b), None);
    write(&b, "고침\n");
    let patch = format!("*** Begin Patch\n*** Update File: {}\n@@\n-a\n+x\n*** Update File: {}\n@@\n-b\n+x\n*** End Patch\n", rig.slot().join("a.txt").display(), b.display());
    let input = loads(&format!("{{\"command\": {}}}", dumps_str(&patch))).unwrap();
    let found = judged(&rig, "developer-order", |ctx, site| judge_tool_input(ctx, site, "apply_patch", &input).unwrap());
    assert_eq!(found.verdict, Verdict::Deny, "{}", found.reason);
    assert_eq!(rig.editing(), [("b.txt".to_string(), 2)]);
}

/// 둘이 함께 처음 고칠 때, 판정 뒤에 생긴 표시는 덮어쓰지 않는다.
#[test]
fn a_mark_made_after_the_judgment_wins() {
    let rig = at_work("race");
    let target = |seen| [EditTarget { slot: Some("work/code_1".into()), key: "a.txt".into(), seen }, EditTarget { slot: Some("work/code_1".into()), key: "b.txt".into(), seen: None }];
    mark_editing(&rig.home, 2, &target(None)[..1]).unwrap().unwrap();
    assert_eq!(mark_editing(&rig.home, 3, &target(None)).unwrap(), Err(("a.txt".to_string(), 2)));
    assert_eq!(rig.editing().len(), 1, "하나라도 걸리면 아무것도 적지 않는다");
    mark_editing(&rig.home, 3, &target(Some(2))).unwrap().unwrap();
    assert_eq!(rig.editing(), [("a.txt".to_string(), 3), ("b.txt".to_string(), 3)]);
}

/// 모듈 문서 하나를 둔다. `front` 는 `type` 뒤의 줄들이다.
fn module_doc(rig: &SessionRig, name: &str, front: &str) {
    write(&rig.home.root.join(format!(".project_manager/wiki/domain/{name}.md")), &format!("---\ntitle: {name}\ntype: module\nrepo: code\n{front}\n---\n본문\n"));
}

/// 모듈 `order`(dir/**)를 맡은 구현, 범용 구현, 리뷰가 슬롯 `code_1` 에서 일하는 홈.
fn with_modules(tag: &str) -> SessionRig {
    let rig = at_work(tag);
    module_doc(&rig, "order", "covers: [dir/**]");
    module_doc(&rig, "web", "covers: [web/**]");
    module_doc(&rig, "tests", "role: qa\ncovers: [checks/**]");
    rig.change("developer-order", |row| (row.work[0].module, row.work[0].covers) = (Some("order".into()), vec!["dir/**".into()]));
    rig
}

/// 모듈 구현은 자기 모듈과 공용 파일을, 범용은 모두를, QA 는 자기 몫만 고친다. 거절 글은 맡은 세션을 알려 준다.
#[test]
fn modules_bound_the_files_of_their_session() {
    let rig = with_modules("modules");
    let slot = rig.slot();
    let at = |name: &str, file: &str| writes(&rig, name, &slot.join(file));
    for file in ["dir/c.txt", "dir/new/deep.txt", "a.txt", "README"] {
        assert_eq!(at("developer-order", file), None, "{file}");
    }
    let refused = at("developer-order", "web/x.ts").unwrap();
    assert_eq!(refused, "이 파일은 web 모듈의 것이다. `pm session send pm '<부탁>'` 로 부탁한다");
    assert!(at("developer-order", "checks/one.txt").unwrap().contains("tests 모듈의 것이다"));
    for file in ["web/x.ts", "checks/one.txt"] {
        assert_eq!(at("developer", file), None, "범용은 막지 않는다: {file}");
    }
    // 그 모듈의 세션이 있으면 그 이름을 알려 준다.
    rig.change("developer", |row| row.name = "developer-web-hard".into());
    assert!(at("developer-order", "web/y.ts").unwrap().contains("pm session send developer-web-hard '<부탁>'"));

    rig.change("developer-order", |row| {
        row.name = "qa".into();
        (row.work[0].role, row.work[0].module, row.work[0].covers) = ("qa".into(), Some("tests".into()), vec!["checks/**".into()]);
    });
    assert_eq!(at("developer-order", "checks/two.txt"), None);
    assert!(at("developer-order", "shared.txt").unwrap().contains("QA 의 몫이 아니다"));
    assert!(at("developer-order", "dir/z.txt").unwrap().contains("order 모듈의 것이다"));
}

/// 맡은 뒤에 문서의 범위가 줄거나 문서를 읽을 수 없게 돼도 맡을 때의 범위와 고치던 파일은 막지 않는다.
#[test]
fn work_in_hand_keeps_its_bounds() {
    let rig = with_modules("bounds");
    let slot = rig.slot();
    let at = |file: &str| writes(&rig, "developer-order", &slot.join(file));
    assert_eq!(at("shared.txt"), None);
    module_doc(&rig, "order", "covers: [dir/only.txt]");
    module_doc(&rig, "web", "covers: [web/**, dir/c.txt, shared.txt]");
    assert_eq!((at("dir/c.txt"), at("shared.txt")), (None, None));
    module_doc(&rig, "web", "covers: 3");
    assert_eq!((at("dir/c.txt"), at("shared.txt")), (None, None));
    assert!(at("other.txt").unwrap().contains("모듈 문서를 읽을 수 없어 other.txt 가 누구의 파일인지 모른다"));
}

/// PM 홈의 문서는 역할마다 정한 것만 고치고, 고치면 홈의 표시가 생긴다. 맡은 일이 없으면 고치지 못한다.
#[test]
fn home_documents_are_marked_and_bounded() {
    let rig = with_modules("home-docs");
    for args in [&["init", "-q"][..], &["add", ".project_manager/wiki"], &["commit", "-q", "-m", "home"]] {
        rig.git(&rig.home.root, args);
    }
    let wiki = rig.home.root.join(".project_manager/wiki");
    for (session, file, allowed) in [
        ("developer-order", "domain/order.md", true),
        ("developer-order", "domain/web.md", false),
        ("developer", "domain/web.md", true),
        ("developer", "architecture.md", false),
        ("developer", "log/current.md", false),
        ("code-reviewer", "roles/code-reviewer.local.md", true),
        ("code-reviewer", "domain/tests.md", false),
        ("pm", "status.md", true),
    ] {
        assert_eq!(writes(&rig, session, &wiki.join(file)).is_none(), allowed, "{session} {file}");
    }
    let marks = |rig: &SessionRig| rig.records().home_editing;
    let name = |file: &str| format!(".project_manager/wiki/{file}");
    assert_eq!(marks(&rig), [(name("domain/order.md"), 3), (name("domain/web.md"), 2), (name("roles/code-reviewer.local.md"), 4), (name("status.md"), 1)]);
    assert!(rig.editing().is_empty(), "슬롯의 표시와 섞이지 않는다");
    write(&wiki.join("domain/web.md"), "고침\n");
    let refused = writes(&rig, "pm", &wiki.join("domain/web.md")).unwrap();
    assert!(refused.contains("developer 가 고치는 중이다"), "{refused}");
    rig.change("developer", |row| row.name = "architect".into());
    for file in ["architecture.md", "raw/spikes/x.md", "testing.local.md", "domain/new.md"] {
        assert_eq!(writes(&rig, "developer", &wiki.join(file)), None, "{file}");
    }
    assert!(writes(&rig, "developer", &wiki.join("status.md")).is_some());
    rig.change("developer-order", |row| row.work.clear());
    assert!(writes(&rig, "developer-order", &wiki.join("domain/order.md")).is_some());
}

/// 시험 사본은 그 슬롯을 리뷰하는 세션만 고친다. 사본에서 되돌리는 git 명령도 막지 않는다.
#[test]
fn only_the_reviewer_touches_the_test_copy() {
    let rig = with_modules("copy");
    let copy = pm_infra::test_copy::copy_path(&rig.home, "work/code_1");
    rig.git(&rig.home.root, &["clone", "-q", &rig.slot().display().to_string(), &copy.display().to_string()]);
    let file = copy.join("web/bug.ts");
    assert_eq!(writes(&rig, "code-reviewer", &file), None);
    assert!(writes(&rig, "developer", &file).unwrap().contains("시험 사본은 리뷰와 커밋할 때의 시험이 쓴다"));
    let other = pm_infra::test_copy::copy_path(&rig.home, "work/code_2").join("a.txt");
    assert!(writes(&rig, "code-reviewer", &other).is_some());
    assert_eq!(runs(&rig, "code-reviewer", &format!("git -C {} checkout -- a.txt", copy.display())), None);
}

/// 번호를 바꾼 뒤 옛 경로의 라운드에 쓰면 막고, 지금 맡은 라운드의 경로를 말한다.
#[test]
fn a_refused_round_names_the_assigned_one() {
    let rig = at_work("round-path");
    let rounds = pm_infra::paths::tickets_dir(&rig.home).join("rounds");
    let old = rounds.join("T-0009/01-developer.md");
    let mine = pm_infra::paths::rel_to_repo(&rig.home, &rounds.join("T-0001/01-developer.md")).replace('\\', "/");
    let refusal = writes(&rig, "developer", &old).expect("맡지 않은 라운드다");
    assert!(refusal.contains(&format!("맡은 라운드: {mine}")), "{refusal}");
}

//! `pm release <판>` 을 되풀이해 부르는 릴리즈 하나 (ADR-0117, AT-005). 원격은 임시 폴더의 맨 저장소, 릴리즈 명령과 CI 와 `gh` 는 가짜다.

use crate::release_lab::{ReleaseLab, GO, V};
use crate::session_progress::{progress, works};
use crate::session_support::{write, PM_SESSION, TASK};
use pm_pycompat::pyjson::JValue;

const CHECK: &str = "publish v1.0.0 --check";
const PUBLISH: &str = "publish v1.0.0";
const PREPARE: &str = "prepare v1.0.0";
const AFTER: &str = "after v1.0.0";

/// 출력의 `끝나면 다시` 나 `적은 뒤 다시` 의 명령.
fn again(shown: &str) -> String {
    let line = shown.lines().find(|line| line.starts_with("끝나면 다시: ") || line.starts_with("적은 뒤 다시: ")).unwrap_or_else(|| panic!("다시 부를 줄이 없다\n{shown}"));
    line.split('`').nth(1).unwrap().to_string()
}

/// 끝난 릴리즈. 태그, 공개한 내용, 보호 브랜치가 한 커밋이고 다시 불러도 아무것도 바뀌지 않는다.
fn assert_done(rig: &ReleaseLab, commit: &str) {
    assert_eq!(rig.tag().as_deref(), Some(commit));
    assert_eq!(rig.main(), commit);
    assert_eq!(rig.log().len(), 1, "{}", rig.log_text());
    assert!(rig.log()[0].ends_with("release | (task:main) — shop v1.0.0"));
    let (refs, log, calls) = (rig.refs(), rig.log_text(), rig.calls().into_iter().filter(|call| call != CHECK).collect::<Vec<_>>());
    rig.pm(GO).ok();
    assert_eq!((rig.refs(), rig.log_text()), (refs, log));
    assert_eq!(rig.calls().into_iter().filter(|call| call != CHECK).collect::<Vec<_>>(), calls);
    assert!(!rig.lab.home.join(".project_manager/.local/test-copies/release-shop").exists());
}

/// 출력에 나온 명령만으로 준비, 시험, 확인, 태그, 공개, 보호 브랜치, 마무리까지 간다. 확인 없이 되풀이한 호출은 태그를 올리지 않는다.
#[test]
fn the_same_line_finishes_a_release() {
    let rig = ReleaseLab::new("flow-all");
    rig.with_ci();
    let (before, main) = (rig.head(), rig.main());
    let first = rig.pm(GO).exits(1);
    let commit = rig.head();
    assert_ne!(commit, before);
    assert_eq!(rig.git(&rig.slot(), &["log", "-1", "--format=%s %P"]), format!("release: v1.0.0 {before}"));
    assert_eq!(rig.at("refs/heads/release/1.0"), Some(commit.clone()));
    assert_eq!(std::fs::read_to_string(rig.slot().join("VERSION")).unwrap().trim(), V);
    assert!(first.contains("릴리즈 v1.0.0 (shop, 통합 브랜치 release/1.0)") && first.contains("시험 시작: `fake-release verify` (work/shop_2"), "{first}");
    assert!(first.contains("멈춤: 실제 환경 시험의 기록이 없다") && first.contains("기록이 없는 명령: `fake-release live`"), "{first}");
    assert!(first.contains(&format!("--onto {}", &commit[..8])) && first.contains("`pm session assign qa <티켓> 'v1.0.0 의 실제 환경 시험' --user-ack shop`"), "{first}");
    assert!(rig.next().contains("진행 중인 릴리즈 `pm release v1.0.0`"));
    let release = || works(&progress(&rig.lab, Some(PM_SESSION))).into_iter().find(|work| work.id == "release-shop-v1.0.0").map(|work| (work.title, work.now));
    // 릴리즈 커밋의 CI 가 이미 끝났는지에 따라 앞의 글은 다르다.
    assert!(release().is_some_and(|(title, now)| title == "릴리즈 v1.0.0" && now.ends_with(" (PM 창이 닫혀 있음)")));

    assert_eq!(rig.live().code, 0);
    let ask = rig.settled(&again(&first), 1);
    for line in ["통합 브랜치 release/1.0)", "전체 시험                 통과", "실제 환경 시험            통과", "CI                        통과", "fake-release publish v1.0.0", "    공개할 글 notes.md (12자)", "태그 v1.0.0 올리기"] {
        assert!(ask.contains(line), "{line}\n{ask}");
    }
    assert_eq!(ReleaseLab::asked(&ask), format!("{GO} --commit {}", &commit[..8]));
    for _ in 0..2 {
        rig.pm(&again(&ask)).exits(1);
    }
    assert_eq!((rig.tag(), rig.main()), (None, main));
    assert_eq!((rig.count("verify"), rig.count(PREPARE), rig.count(PUBLISH)), (1, 1, 0));

    // 태그의 CI 는 아직 돈다.
    rig.ends("ci-v1.0.0", Some("hang"));
    rig.confirms(&ask);
    let tagged = rig.pm(&again(&ask)).exits(1);
    assert!(tagged.contains("4 사용자의 확인  받음 (") && tagged.contains("5 태그           올렸다") && tagged.contains("태그의 CI 가 끝나야 공개한다"), "{tagged}");
    assert_eq!((rig.tag(), rig.count(PUBLISH)), (Some(commit.clone()), 0));
    // 태그의 CI 가 끝나면 알림이 오므로 쉬는 PM 은 내가 할 것이 아니다. 끝난 것을 읽고도 쉬면 내가 할 것이다.
    rig.lab.set_status(PM_SESSION, Some("idle"));
    rig.lab.shell(PM_SESSION, "pm session inbox").ok();
    // 앞 커밋의 CI 를 지켜보던 프로세스가 늦게 끝나기도 해, 줄과 할 것은 한 번에 읽은 것을 견준다.
    let seen = |now: &str, todo: usize| {
        let found = progress(&rig.lab, Some(PM_SESSION));
        let mine = if let Some(JValue::Arr(todo)) = found.get("todo") { Some(todo.len()) } else { None };
        works(&found).iter().any(|work| work.id == "release-shop-v1.0.0" && work.now == now) && mine == Some(todo)
    };
    rig.lab.until("지켜보는 CI", || seen("CI 가 끝나기를 기다림", 0));
    rig.ends("ci-v1.0.0", Some("0"));
    rig.lab.until("끝난 CI", || rig.lab.shell(PM_SESSION, "pm session inbox").ok().contains("CI 통과: shop v1.0.0"));
    rig.lab.until("쉬는 PM", || {
        rig.lab.shell(PM_SESSION, "pm session inbox").ok();
        seen("PM 이 하던 중", 1)
    });
    rig.lab.set_status(PM_SESSION, None);
    let done = rig.settled(&again(&tagged), 0);
    for line in ["5 태그           이미 올라가 있다", "6 공개           공개했다", "7 보호 브랜치    main 을 올렸다", "8 마무리         마쳤다"] {
        assert!(done.contains(line), "{line}\n{done}");
    }
    assert_eq!((rig.count(PUBLISH), rig.count(AFTER), rig.count(PREPARE)), (1, 1, 1));
    assert_eq!(std::fs::read_to_string(rig.state.join("published-version")).unwrap().trim(), V);
    assert!(rig.log_text().contains(&format!("커밋 {commit} 의 태그, 공개, main 을 올렸다. 사용자의 확인 ")), "{}", rig.log_text());
    assert!(!rig.next().contains("진행 중인 릴리즈") && release().is_none());
    assert_done(&rig, &commit);
}

/// 한 저장소의 통합 브랜치 둘에서 나란히 하는 릴리즈는 줄도 번호도 둘이다.
#[test]
fn releases_side_by_side_are_two_lines() {
    let rig = ReleaseLab::new("flow-two");
    rig.git(&rig.origin, &["branch", "release/2.0", "main"]);
    write(&rig.lab.board().join("tickets/clusters/C-next.md"), "---\nid: C-next\ntickets: []\nbase_branch: release/2.0\nbranch: task/next\nstatus: open\n---\n");
    rig.lab.commit_board("둘째 통합 브랜치");
    for args in [&["config", "worktree", "add", "shop", "--user-ack", "shop"][..], &["config", "alloc", "shop", "--task", TASK], &["config", "task", "branch", TASK, "shop_3", "release/2.0", "--from", "main"]] {
        rig.lab.pm(None, args).ok();
    }
    for (slot, version) in [(rig.slot(), "v1.0.0"), (rig.lab.home.join("work/shop_3"), "v2.0.0")] {
        rig.git(&slot, &["commit", "-q", "--allow-empty", "-m", &format!("release: {version}")]);
    }
    let ids: Vec<String> = works(&progress(&rig.lab, Some(PM_SESSION))).into_iter().map(|work| work.id).filter(|id| id.starts_with("release-")).collect();
    assert_eq!(ids, ["release-shop-v1.0.0", "release-shop-v2.0.0"]);
}

/// 릴리즈 커밋이나 릴리즈 명령이 바뀌면 앞의 확인은 쓰지 않는다. 다른 판이나 다른 커밋의 줄, 다른 세션이 받은 줄도 쓰지 않는다. 확인을 낸 뒤에 붙은 줄은 한 번이다.
#[test]
fn a_confirmation_belongs_to_one_commit_and_command() {
    let rig = ReleaseLab::new("flow-confirm");
    let (commit, ask) = rig.ready();
    let short = &commit[..8];
    for wrong in [format!("{GO} --commit 00000000"), format!("pm release v1.0.1 --commit {short}"), GO.to_string(), format!("pm release push {V} --repo shop --commit {short}")] {
        rig.says(rig.pm, &wrong);
        rig.pm(GO).exits(1);
    }
    rig.says("99990000-0000-4000-8000-00000000ffff", &ReleaseLab::asked(&ask));
    rig.pm(GO).exits(1);
    assert_eq!(rig.tag(), None);

    // 확인을 받은 뒤 공개에서 멈춘 릴리즈의 칸을 바꾼다.
    rig.ends("check", Some("2"));
    rig.confirms(&ask);
    let unknown = rig.pm(GO).exits(1);
    assert!(unknown.contains("공개했는지 알 수 없다. `fake-release publish v1.0.0 --check` 이 종료 2"), "{unknown}");
    assert!(!rig.confirmation().exists(), "알 수 없으면 확인을 쓰지 않는다");
    rig.ends("check", None);
    rig.git(&rig.origin, &["config", "receive.denyDeletes", "true"]);
    let hook = rig.origin.join("hooks/update");
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\necho 서버가 받지 않는다 >&2\nexit 1\n".to_string());
    let refused = rig.pm(GO).exits(1);
    assert!(refused.contains("태그 v1.0.0 의 push 가 거절됐다") && rig.confirmation().is_file(), "{refused}");
    rig.lab.pm(None, &["config", "verify", "shop", "--release", "fake-release  "]).ok();
    rig.lab.pm(None, &["config", "verify", "shop", "--release", "cd . && fake-release"]).ok();
    assert!(rig.pm(GO).exits(1).contains("사용자의 확인이 필요하다"));
    rig.lab.pm(None, &["config", "verify", "shop", "--release", "fake-release"]).ok();
    assert!(rig.pm(GO).exits(1).contains("push 가 거절됐다"), "같은 커밋과 명령이면 확인이 남는다");

    // 다시 준비하면 커밋이 바뀌어 다시 확인받는다. 앞의 줄을 또 적어도 맞지 않는다.
    std::fs::remove_file(hook).unwrap();
    rig.merged("fix.txt");
    let prepared = rig.pm("pm release v1.0.0 --again").exits(1);
    let second = rig.head();
    assert!(second != commit && prepared.contains("실제 환경 시험의 기록이 없다"), "{prepared}");
    assert_eq!(rig.live().code, 0);
    rig.confirms(&ask);
    let asked = rig.pm(GO).exits(1);
    assert_eq!(ReleaseLab::asked(&asked), format!("{GO} --commit {}", &second[..8]));
    assert_eq!(rig.tag(), None);
    rig.confirms(&asked);
    rig.pm(GO).ok();
    assert_done(&rig, &second);
}

/// 준 `--commit` 이 릴리즈 커밋이 아니면 확인이 있어도 멈추고 지금 커밋의 줄을 보인다.
#[test]
fn another_commit_is_refused() {
    let rig = ReleaseLab::new("flow-commit");
    let early = rig.pm("pm release v1.0.0 --commit 00000000").exits(1);
    assert!(early.contains("새 릴리즈 커밋을 만든다") && rig.count(PREPARE) == 0, "{early}");
    let (commit, ask) = rig.ready();
    rig.confirms(&ask);
    let refused = rig.pm("pm release v1.0.0 --commit 00000000").exits(1);
    assert!(refused.contains(&format!("준 커밋 00000000 이 릴리즈 커밋 {} 이 아니다", &commit[..8])) && refused.contains(&ReleaseLab::asked(&ask)), "{refused}");
    assert_eq!(rig.tag(), None);
    rig.pm(&ReleaseLab::asked(&ask)).ok();
    assert_done(&rig, &commit);
}

/// 시험의 기록이 없거나 실패면 확인을 묻지도 쓰지도 않는다.
#[test]
fn failed_tests_stop_before_the_confirmation() {
    let rig = ReleaseLab::new("flow-tests");
    rig.with_ci();
    rig.ends("verify", Some("3"));
    let failed = rig.pm(GO).exits(1);
    assert!(failed.contains("전체 시험이 실패했다 (`fake-release verify` 종료 3") && failed.contains("고쳐 합친 뒤 `pm release v1.0.0 --again`"), "{failed}");
    let commit = rig.head();
    rig.says(rig.pm, &format!("{GO} --commit {}", &commit[..8]));
    let same = rig.pm(GO).exits(1);
    assert!(!same.contains("사용자의 확인이 필요하다") && rig.count("verify") == 1, "실패한 시험은 다시 돌지 않는다\n{same}");

    // 실제 환경 시험의 실패와 CI 의 실패도 같다. 고치면 새 커밋이다.
    rig.ends("verify", None);
    rig.ends("live", Some("4"));
    rig.ends("ci", Some("5"));
    rig.merged("fix.txt");
    rig.pm("pm release v1.0.0 --again").exits(1);
    assert_eq!(rig.live().code, 1);
    let red = rig.settled(GO, 1);
    assert!(red.contains("멈춤: 실제 환경 시험이 실패했다") && red.contains("의 CI 가 실패했다. 출력 .project_manager/.local/ci/shop-"), "{red}");
    rig.says(rig.pm, &format!("{GO} --commit {}", &rig.head()[..8]));
    assert!(!rig.settled(GO, 1).contains("사용자의 확인"));
    assert_eq!((rig.tag(), rig.count(PUBLISH)), (None, 0));
}

/// 태그의 CI 가 실패하면 공개하지 않고 태그를 지우는 줄을 보인다. 러너의 탓이라 다시 통과하면 같은 줄이 잇는다.
#[test]
fn a_failed_workflow_is_not_published() {
    let rig = ReleaseLab::new("flow-workflow");
    rig.with_ci();
    rig.ends("ci-v1.0.0", Some("1"));
    let (commit, ask) = rig.ready();
    let main = rig.main();
    rig.confirms(&ask);
    let red = rig.settled(GO, 1);
    assert!(red.contains("태그의 CI 가 실패했다. 공개하지 않았다") && red.contains("`pm release run --repo shop -- git push origin :refs/tags/v1.0.0`") && red.contains("--again"), "{red}");
    assert_eq!((rig.count(PUBLISH), rig.main()), (0, main.clone()));
    // 태그가 있는 동안 다시 준비하지 않는다.
    let again = rig.settled("pm release v1.0.0 --again", 1);
    assert!(again.contains("태그를 먼저 지운다") && rig.head() == commit, "{again}");
    rig.ends("ci-v1.0.0", Some("0"));
    rig.settled(GO, 0);
    assert_done(&rig, &commit);
}

/// 릴리즈 커밋 뒤에 합쳐진 묶음은 이번 판에 들지 않는다. 시험의 기록도 릴리즈 커밋의 것을 본다.
#[test]
fn a_later_merge_stays_out() {
    let rig = ReleaseLab::new("flow-later");
    let (commit, _) = rig.ready();
    let later = rig.merged("later.txt");
    let ask = rig.pm(GO).exits(1);
    rig.confirms(&ask);
    rig.pm(GO).ok();
    assert_eq!(rig.head(), later);
    assert_eq!(rig.count(PREPARE), 1);
    assert_done(&rig, &commit);
}

/// 두 칸이 빈 저장소도 태그와 보호 브랜치까지 간다. 저장소가 둘이면 `--repo` 를 적는 줄이 나온다.
#[test]
fn a_repository_without_commands_still_releases() {
    let rig = ReleaseLab::new("flow-bare");
    rig.lab.pm(None, &["config", "verify", "shop", "--release", "none"]).ok();
    let (commit, ask) = rig.ready();
    assert_eq!(rig.git(&rig.slot(), &["diff", "--stat", "HEAD~1", "HEAD"]), "", "바꿀 것이 없는 릴리즈 커밋");
    assert!(ask.contains("CI                        CI 없음") && ask.contains("공개 명령                 없음"), "{ask}");
    rig.confirms(&ask);
    let done = rig.pm(GO).ok();
    assert!(done.contains("6 공개           공개 명령 없음"), "{done}");
    assert_eq!(rig.calls(), ["verify", "live"]);
    assert_done(&rig, &commit);

    let second = rig.lab.slots.code_remote("web-remote");
    rig.lab.pm(None, &["config", "repo", "add", "web", "--git", second.to_str().unwrap()]).ok();
    let which = rig.pm("pm release v1.1.0").exits(1);
    assert!(which.contains("`pm release v1.1.0 --repo shop`") && which.contains("`pm release v1.1.0 --repo web`"), "{which}");
}

/// 통합 브랜치가 곧 보호 브랜치인 저장소. 브랜치 없는 슬롯에서 준비하고, 보호 브랜치는 확인 뒤에만 움직인다.
#[test]
fn a_release_from_the_protected_branch() {
    let rig = ReleaseLab::of("claude", "flow-main", "main");
    let main = rig.main();
    let (commit, ask) = rig.ready();
    assert_eq!(rig.main(), main, "확인 앞에서는 올리지 않는다");
    assert_ne!(commit, main);
    rig.pm(GO).exits(1);
    rig.confirms(&ask);
    rig.pm(GO).ok();
    assert_done(&rig, &commit);
}

/// 다른 PC 가 같은 판을 먼저 냈다. 이 PC 에 올리지 않은 옛 릴리즈 커밋이 남아 있어도 태그의 커밋을 따르고 다시 내지 않는다.
#[test]
fn a_release_made_elsewhere_is_followed() {
    let rig = ReleaseLab::of("claude", "flow-elsewhere", "main");
    rig.ready();
    let stale = rig.head();
    let other = rig.lab.slots.tmp.0.join("other-pc");
    rig.git(&rig.lab.slots.tmp.0, &["clone", "-q", rig.origin.to_str().unwrap(), other.to_str().unwrap()]);
    write(&other.join("VERSION"), "v1.0.0\n");
    rig.git(&other, &["commit", "-q", "-am", "release: v1.0.0"]);
    rig.git(&other, &["commit", "-q", "--amend", "-m", "release: v1.0.0", "--date", "2020-01-01T00:00:00"]);
    rig.git(&other, &["tag", "-a", "-m", V, V]);
    rig.git(&other, &["push", "-q", "origin", "main", V]);
    std::fs::write(rig.state.join("published"), "v1.0.0\n").unwrap();
    let theirs = rig.git(&other, &["rev-parse", "HEAD"]);
    assert_ne!(theirs, stale);
    let done = rig.pm(GO).ok();
    assert!(done.contains("모두 올라가 있다"), "{done}");
    assert_eq!((rig.count(PREPARE), rig.count(PUBLISH)), (1, 0));
    assert_done(&rig, &theirs);
}

/// 단계마다 한 뒤에 죽은 것처럼 만들고 다시 부른다. 한 일은 되풀이하지 않는다.
#[test]
fn every_stage_resumes_where_it_stopped() {
    let rig = ReleaseLab::new("flow-resume");
    let before = rig.head();
    // 준비의 명령이 실패한다. 슬롯과 원격은 그대로다.
    rig.ends("prepare", Some("6"));
    let refs = rig.refs();
    let failed = rig.pm(GO).exits(1);
    assert!(failed.contains("`fake-release prepare v1.0.0` 이 종료 6 로 끝났다"), "{failed}");
    assert_eq!((rig.head(), rig.refs(), rig.git(&rig.slot(), &["status", "--porcelain"])), (before.clone(), refs.clone(), String::new()));
    // 준비하는 도중에 `pm` 이 죽는다.
    rig.ends("prepare", Some("hang"));
    let mut dying = rig.lab.pm_command(Some(rig.pm), &["release", V]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    rig.lab.until("도는 준비", || rig.count(PREPARE) == 2);
    dying.kill().unwrap();
    dying.wait().unwrap();
    assert_eq!((rig.head(), rig.refs()), (before.clone(), refs));
    rig.ends("prepare", None);

    // 릴리즈 커밋을 올린 뒤, 슬롯을 감기 전.
    let shown = rig.settle_lock(GO);
    assert!(shown.contains("2 준비           릴리즈 커밋"), "{shown}");
    let commit = rig.head();
    rig.git(&rig.slot(), &["reset", "-q", "--hard", &before]);
    rig.pm(GO).exits(1);
    assert_eq!((rig.head(), rig.count(PREPARE), rig.count("verify")), (commit.clone(), 3, 1));

    // 태그를 올린 뒤. 공개가 실패한다.
    assert_eq!(rig.live().code, 0);
    let ask = rig.pm(GO).exits(1);
    rig.confirms(&ask);
    rig.ends("publish", Some("7"));
    let failed = rig.pm(GO).exits(1);
    assert!(failed.contains("`fake-release publish v1.0.0` 이 종료 7"), "{failed}");
    let tag = rig.refs().lines().find(|line| line.contains("refs/tags/")).unwrap().to_string();
    // 확인 기록을 잃으면 다시 묻는다. 태그는 그대로다.
    let kept = std::fs::read(rig.confirmation()).unwrap();
    std::fs::remove_file(rig.confirmation()).unwrap();
    assert!(rig.pm(GO).exits(1).contains("사용자의 확인이 필요하다"));
    std::fs::write(rig.confirmation(), kept).unwrap();

    // 공개한 뒤. 서버가 보호 브랜치를 받지 않는다.
    rig.ends("publish", None);
    let hook = rig.origin.join("hooks/update");
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\ncase \"$1\" in refs/heads/main) echo 막은 브랜치 >&2; exit 1;; esac\n".to_string());
    let refused = rig.pm(GO).exits(1);
    assert!(refused.contains("6 공개           공개했다") && refused.contains("main 의 push 가 거절됐다") && refused.contains("막은 브랜치"), "{refused}");
    std::fs::remove_file(hook).unwrap();

    // 보호 브랜치를 올린 뒤. 마무리가 실패한다.
    rig.ends("after", Some("8"));
    let failed = rig.pm(GO).exits(1);
    assert!(failed.contains("6 공개           이미 공개했다") && failed.contains("`fake-release after v1.0.0` 이 종료 8"), "{failed}");
    assert_eq!((rig.main(), rig.log().len()), (commit.clone(), 0));
    rig.ends("after", None);
    // 확인 기록과 시험 기록이 없는 PC 에서도 남은 마무리는 한다.
    std::fs::remove_file(rig.confirmation()).unwrap();
    std::fs::remove_file(rig.lab.home.join(".project_manager/.local/regression.jsonl")).unwrap();
    rig.pm(GO).ok();
    assert_eq!(rig.refs().lines().find(|line| line.contains("refs/tags/")), Some(tag.as_str()), "태그를 다시 만들지 않는다");
    assert_eq!((rig.count(PUBLISH), rig.count(AFTER), rig.count("verify")), (2, 2, 1));
    assert_done(&rig, &commit);
}

/// 이 PC 의 기록이 없으면 전체 시험을 다시 하고 확인을 다시 받는다. 릴리즈 커밋은 그대로다.
#[test]
fn another_pc_continues_the_release() {
    let rig = ReleaseLab::new("flow-pc");
    let (commit, _) = rig.ready();
    std::fs::remove_file(rig.lab.home.join(".project_manager/.local/regression.jsonl")).unwrap();
    let shown = rig.pm(GO).exits(1);
    assert!(shown.contains("시험 시작") && shown.contains("실제 환경 시험의 기록이 없다"), "{shown}");
    assert_eq!((rig.head(), rig.count("verify"), rig.count(PREPARE)), (commit, 2, 1));
}

/// 들어온 것이 없는 `--again` 과 공개한 판의 `--again` 은 커밋을 만들지 않는다. 공개한 판의 태그를 지우라고 하지 않는다.
#[test]
fn again_needs_something_new() {
    let rig = ReleaseLab::new("flow-again");
    let (commit, ask) = rig.ready();
    let same = rig.pm("pm release v1.0.0 --again").exits(1);
    assert!(same.contains("뒤에 들어온 것이 없다"), "{same}");
    rig.confirms(&ask);
    rig.pm(GO).ok();
    rig.merged("later.txt");
    let refs = rig.refs();
    let published = rig.pm("pm release v1.0.0 --again").exits(1);
    assert!(published.contains("이미 공개했다") && published.contains("새 판 이름") && !published.contains(":refs/tags/"), "{published}");
    assert_eq!((rig.refs(), rig.count(PREPARE), rig.tag()), (refs, 1, Some(commit)));
}

/// 한 저장소의 릴리즈는 한 번에 하나다. 판의 글자, 커밋하지 않은 변경은 아무것도 바꾸기 전에 멈춘다.
#[test]
fn nothing_is_written_before_the_checks() {
    let rig = ReleaseLab::new("flow-checks");
    let refs = rig.refs();
    let bad = rig.pm("pm release v1..0").exits(1);
    assert!(bad.contains("을 쓸 수 없다"), "{bad}");
    write(&rig.slot().join("VERSION"), "손\n");
    let dirty = rig.pm(GO).exits(1);
    assert!(dirty.contains("work/shop_2 에 커밋하지 않은 변경이 있다: VERSION"), "{dirty}");
    rig.git(&rig.slot(), &["checkout", "-q", "--", "VERSION"]);
    let lock = rig.lab.home.join(".project_manager/.local/release/shop.lock");
    write(&lock, "");
    let held = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
    held.lock().unwrap();
    assert!(rig.pm(GO).exits(1).contains("다른 호출이 저장소 shop 의 릴리즈를 하는 중이다"));
    drop(held);
    assert_eq!((rig.refs(), rig.calls().len()), (refs, 0));
}

/// Ctrl+C 는 도는 준비를 자손까지 끊고 130 으로 끝난다.
#[cfg(unix)]
#[test]
fn an_interrupt_ends_the_running_command() {
    let rig = ReleaseLab::new("flow-interrupt");
    let before = rig.head();
    rig.ends("prepare", Some("hang"));
    let mut child = rig.lab.pm_command(Some(rig.pm), &["release", V]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    rig.lab.until("도는 준비", || rig.count(PREPARE) == 1);
    assert!(std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!((rig.head(), rig.tag()), (before, None));
}

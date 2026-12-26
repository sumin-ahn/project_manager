//! `live-test record|check`. 허락, 전체 시험이 통과한 커밋, 칸마다의 기록.
//!
//! 실제 환경 시험 명령, 검증 명령, 플랫폼 칸은 임시 폴더의 가짜 스크립트다(`common::verify_home`).
use crate::common;

use common::verify_home::{Fake, VerifyHome, SLOT, TASK};
use common::Run;
use crate::session_support::{SessionLab, CLUSTER, PM_SESSION, SLOT as SHOP_SLOT};
use std::path::Path;

fn ok(run: &Run) {
    code(run, 0);
}

fn code(run: &Run, expected: i32) {
    assert_eq!(run.code, expected, "{run:?}");
}

/// 실제 환경 시험 명령을 정한 홈.
fn live_home(tag: &str, live: Fake) -> VerifyHome {
    let v = VerifyHome::new(tag, Fake::Pass);
    v.conf(&format!("qa.live.cmd={}", v.fake(live)));
    v
}

/// 슬롯의 전체 시험이 통과한 홈.
fn tested_home(tag: &str, live: Fake) -> VerifyHome {
    let v = live_home(tag, live);
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    v
}

fn record_at(v: &VerifyHome, cwd: &Path) -> Run {
    v.pm(&["live-test", "record", "--cwd", cwd.to_str().unwrap()])
}

fn check(v: &VerifyHome, rev: &str) -> Run {
    v.pm(&["live-test", "check", "--rev", rev])
}

/// 실제 환경 시험의 줄 (명령, 통과).
fn live_rows(v: &VerifyHome) -> Vec<(String, bool)> {
    v.rows().into_iter().filter(|row| row.approved.is_some()).map(|row| (row.command, row.passed)).collect()
}

// ── 기록과 확인 ───────────────────────────────────────────────────────

/// 통과하면 한 줄이 남고 그 커밋의 확인이 통과한다. 번호는 일곱 글자부터 맞고, 다른 커밋이면 통과가 아니다.
#[test]
fn a_pass_is_recorded_for_its_commit() {
    let v = tested_home("lt-pass", Fake::Echo);
    let head = v.head(&v.slot);
    let missing = check(&v, &head);
    code(&missing, 1);
    assert!(missing.err.contains("기록 없음: `"), "{missing:?}");
    let run = record_at(&v, &v.slot);
    ok(&run);
    assert!(run.out.contains("out-line") && run.err.contains("err-line") && run.out.contains(&format!("(커밋 {}, ", &head[..7])), "{run:?}");
    assert_eq!(live_rows(&v), [(v.fake(Fake::Echo), true)]);
    assert_eq!(v.rows().last().unwrap().approved, Some(None));
    for rev in [&head[..], &head[..7]] {
        ok(&check(&v, rev));
    }
    ok(&v.pm(&["live-test", "check", "--task", TASK]));
    for rev in [&head[..6], "1111111111111111111111111111111111111111", "HEAD"] {
        code(&check(&v, rev), 1);
    }
    // 실제 환경 시험의 통과는 전체 시험의 통과가 아니다.
    v.areas(None, Some(&v.fake(Fake::Echo)));
    code(&v.pm(&["regression", "check", "--task", TASK]), 1);
}

/// 실패는 줄로 남고, 다시 돌려 통과하면 가장 늦은 것이 판정이다. 명령을 바꾸면 다시 돌려야 한다.
#[test]
fn a_failure_is_recorded_and_the_last_one_counts() {
    let v = VerifyHome::new("lt-fail", Fake::Pass);
    let live = v.counted("live");
    v.conf(&format!("qa.live.cmd={}", live.command));
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    live.fail(true);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with(&format!("실패: `{}` 종료 3 ", live.command)), "{run:?}");
    let head = v.head(&v.slot);
    code(&check(&v, &head), 1);
    live.fail(false);
    ok(&record_at(&v, &v.slot));
    ok(&check(&v, &head));
    assert_eq!(live_rows(&v).into_iter().map(|row| row.1).collect::<Vec<_>>(), [false, true]);
    v.conf(&format!("qa.live.cmd={}", v.fake(Fake::Echo)));
    code(&check(&v, &head), 1);
}

#[test]
fn without_a_command_nothing_runs() {
    for (index, line) in [None, Some("qa.live.cmd="), Some("qa.live.cmd=   ")].into_iter().enumerate() {
        let v = VerifyHome::new(&format!("lt-nocmd-{index}"), Fake::Pass);
        if let Some(line) = line {
            v.conf(line);
        }
        for run in [record_at(&v, &v.slot), check(&v, &v.head(&v.slot))] {
            code(&run, 1);
            assert!(run.err.starts_with("live-test: 릴리즈 라이브 시험 명령을 정하지 않았다(local.conf `qa.live.cmd`)."), "{run:?}");
        }
        assert!(v.rows().is_empty());
    }
}

/// 전체 시험이 통과하지 않은 커밋, 커밋하지 않은 변경에서는 돌지 않는다. 검증하지 않기로 한 저장소는 돈다.
#[test]
fn it_runs_only_on_a_tested_commit() {
    let v = live_home("lt-untested", Fake::Echo);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with("멈춤: 이 커밋의 전체 시험이 통과하지 않았다.\n") && run.err.contains("기록 없음"), "{run:?}");
    v.areas(None, Some(&v.fake(Fake::Fail)));
    code(&v.pm(&["regression", "run", "--task", TASK]), 1);
    code(&record_at(&v, &v.slot), 1);
    v.areas(None, Some("none"));
    std::fs::write(v.slot.join("draft.txt"), "x").unwrap();
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with("멈춤: 커밋하지 않은 변경이 있다: draft.txt."), "{run:?}");
    assert!(live_rows(&v).is_empty());
    std::fs::remove_file(v.slot.join("draft.txt")).unwrap();
    ok(&record_at(&v, &v.slot));
}

/// 도는 동안 파일을 커밋하면 줄이 남지 않는다.
#[test]
fn a_commit_during_the_run_leaves_no_row() {
    let v = tested_home("lt-moved", Fake::CommitFile);
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with("멈춤: 시험하는 동안 바뀌었다"), "{run:?}");
    assert!(live_rows(&v).is_empty());
}

// ── 허락 ──────────────────────────────────────────────────────────────

/// 세션에서는 허락이 적힌 QA 의 일에서만 돈다. 아니면 명령, 지난번, 다음 명령을 알리고 돌지 않는다.
#[test]
fn a_session_needs_the_users_approval() {
    let v = tested_home("lt-approval", Fake::Echo);
    let command = v.fake(Fake::Echo);
    let record = |session: &str| v.pm_in(session, &["live-test", "record", "--task", TASK]);
    v.sessions(&[("pm", "s-pm", None), ("qa", "s-qa", None), ("developer", "s-dev", Some("2026-12-24T10:00:00+09:00"))]);
    let refused = record("s-dev");
    code(&refused, 1);
    assert!(refused.err.starts_with("이 명령은 PM 의 일이다 (developer 세션에서 부를 수 없다)."), "{refused:?}");
    for session in ["s-pm", "s-qa", "s-unknown"] {
        let run = record(session);
        code(&run, 1);
        assert!(run.err.starts_with(&format!("멈춤: 실제 환경 시험은 사용자의 허락이 있어야 돈다.\n  명령    {command}\n  지난번  없음\n")), "{run:?}");
        assert!(run.err.contains("--user-ack app`") && !run.out.contains("out-line"), "{run:?}");
        assert_eq!(run.err.contains("pm session send pm"), session == "s-qa");
    }
    v.sessions(&[("qa", "s-qa", Some("2026-12-24T10:00:00+09:00"))]);
    ok(&record("s-qa"));
    assert_eq!(v.rows().last().unwrap().approved, Some(Some("2026-12-24T10:00:00+09:00".into())));
    assert!(record("s-pm").err.contains("  지난번  0초, 통과 (20"));
}

/// 구현을 낸 홈. 실제 환경 시험의 명령과 QA 의 하네스가 정해져 있다.
fn submitted_lab(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    lab.pm(None, &["config", "verify", "shop", "none"]).ok();
    let conf = lab.home.join(".project_manager/local.conf");
    let text = std::fs::read_to_string(&conf).unwrap_or_default();
    std::fs::write(&conf, format!("{text}\nqa.live.cmd=git --version\ndelegate.qa.harness=claude\ndelegate.qa.model=sonnet\n")).unwrap();
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
    lab
}

/// QA 의 라운드를 채워 제출하고, 제출 기록의 실제 환경 시험 결과를 준다.
fn submitted_live(lab: &SessionLab, qa: &str) -> Vec<pm_pycompat::pyjson::JValue> {
    let work = lab.row("qa").work.remove(0);
    assert_eq!(work.slot.as_deref(), Some(SHOP_SLOT));
    let round = lab.round(&work.round.unwrap());
    let form = std::fs::read_to_string(&round).unwrap();
    let answered = form.lines().map(|line| if line.starts_with("- <") { "- 확인했다" } else { line }).collect::<Vec<_>>().join("\n") + "\n";
    lab.edit(qa, &round, &answered).ok();
    lab.shell(qa, "pm session submit").ok();
    let submitted = std::fs::read_to_string(&round).unwrap();
    let record = pm_core::session_rules::submit_records(&submitted).pop().unwrap();
    match record.extra.into_iter().find(|(key, _)| key == pm_core::session_rules::LIVE_KEY) {
        Some((_, pm_pycompat::pyjson::JValue::Arr(live))) => live,
        other => panic!("{other:?}\n{submitted}"),
    }
}

/// PM 이 `--user-ack` 로 다시 맡기면 하던 QA 의 일에 허락이 적혀 시험이 돌고, 그 결과가 QA 의 제출 기록으로 옮겨진다. 다른 저장소의
/// 이름이나 QA 가 아닌 역할에는 주지 못한다.
#[test]
fn the_pm_passes_the_approval_to_the_open_work() {
    let lab = submitted_lab("lt-ack");
    let refused = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글' --user-ack shop").exits(1);
    assert!(refused.contains("`--user-ack` 는 `qa` 에게"), "{refused}");
    let refused = lab.shell(PM_SESSION, &format!("pm session assign qa {CLUSTER} '글' --user-ack other")).exits(1);
    assert!(refused.contains("값 other 가 시험할 저장소 shop 와 다르다"), "{refused}");

    let qa = lab.assigned("qa", CLUSTER);
    let slot = lab.slot().display().to_string();
    let record = || lab.shell(&qa, &format!("pm board live-test record --cwd {slot}"));
    assert_eq!(lab.row("qa").work[0].approved, None);
    let refused = record().exits(1);
    let next = refused.split('`').find(|part| part.starts_with("pm session assign qa ")).expect("다시 맡기는 명령");
    assert!(next.ends_with(" '<글>' --user-ack shop"), "{refused}");
    let next = next.replace("<글>", "허락했다");
    let wrong = lab.shell(PM_SESSION, &next.replace("shop", "other")).exits(1);
    assert!(wrong.contains("값 other 가"), "{wrong}");
    let out = lab.shell(PM_SESSION, &next).ok();
    assert!(out.starts_with("허락을 적음: qa ← ") && lab.row("qa").work.len() == 1, "{out}");
    let approved = lab.row("qa").work[0].approved.clone().expect("허락한 시각");
    assert_eq!(lab.mails().pop().unwrap().text, "허락했다");
    lab.shell(&qa, "pm session inbox").ok();
    record().ok();

    let live = submitted_live(&lab, &qa);
    let cell = |key: &str| live[0].get(key).and_then(|value| value.as_str()).unwrap().to_string();
    let head = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!((live.len(), cell("head"), cell("command"), cell("status")), (1, head, "git --version".into(), "pass".into()));
    // 일이 끝나면 허락도 끝난다. 시험 기록에는 허락한 시각이 남는다.
    let rows = pm_infra::regression_store::read_rows(&lab.engine_home()).unwrap();
    assert_eq!(rows.last().unwrap().approved, Some(Some(approved)));
    lab.shell(PM_SESSION, &format!("pm session assign qa {CLUSTER} '한 번 더'")).ok();
    assert_eq!(lab.row("qa").work[0].approved, None);
}

/// 실제 환경 시험을 마친 뒤 허락을 한 번 더 받아도 그 결과가 QA 의 제출 기록에 있다.
#[test]
fn a_second_approval_keeps_the_result() {
    let lab = submitted_lab("lt-ack-again");
    lab.shell(PM_SESSION, &format!("pm session assign qa {CLUSTER} '글' --user-ack shop")).ok();
    let qa = lab.launched();
    lab.join(&qa);
    // 허락한 시각은 초까지다. 두 허락의 시각이 갈리게 앞의 것을 옛 시각으로 둔다.
    const FIRST: &str = "2026-12-24T10:00:00+09:00";
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        let row = records.sessions.iter_mut().find(|row| row.name == "qa").unwrap();
        assert!(row.work[0].approved.replace(FIRST.into()).is_some());
        Ok(())
    })
    .unwrap();
    lab.shell(&qa, &format!("pm board live-test record --cwd {}", lab.slot().display())).ok();
    lab.shell(PM_SESSION, &format!("pm session assign qa {CLUSTER} '한 번 더 허락했다' --user-ack shop")).ok();
    assert_eq!(lab.mails().pop().unwrap().text, "한 번 더 허락했다");
    assert_eq!(lab.row("qa").work[0].approved.as_deref(), Some(FIRST));
    lab.shell(&qa, "pm session inbox").ok();
    assert_eq!(submitted_live(&lab, &qa).len(), 1);
}

/// 이 PC 의 기록이 없어도 QA 가 낸 라운드의 기록으로 통과한다. 다른 커밋, 실패한 줄, 빠진 플랫폼 칸은 통과가 아니다. 릴리즈의 확인 글은 그 티켓의 라운드에서
/// 나온다.
#[test]
fn a_submitted_round_proves_the_commit_elsewhere() {
    let lab = submitted_lab("lt-elsewhere");
    lab.shell(PM_SESSION, &format!("pm session assign qa {CLUSTER} '글' --user-ack shop")).ok();
    let qa = lab.launched();
    lab.join(&qa);
    lab.shell(&qa, &format!("pm board live-test record --cwd {}", lab.slot().display())).ok();
    let round = lab.round(&lab.row("qa").work[0].round.clone().unwrap());
    submitted_live(&lab, &qa);
    let head = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    let check = |rev: &str| lab.pm(None, &["board", "live-test", "check", "--rev", rev]);
    std::fs::remove_file(lab.home.join(".project_manager/.local/regression.jsonl")).unwrap();
    assert!(check(&head).ok().starts_with("live-test: green @ "));

    let site = pm_infra::release_run::Site { repo: "shop".into(), task: "main".into(), slot: SHOP_SLOT.into(), tree: lab.slot(), branch: "main".into(), targets: Vec::new() };
    let env = crate::common::engine_env(&lab.slots.tmp);
    let (git, out) = (pm_infra::git::RealGit::new(&env).unwrap(), crate::common::null_out());
    let ctx = pm_infra::ctx::Ctx { home: lab.engine_home(), cwd: &lab.home, env: &env, git: &git, out: &out, clock: &pm_infra::clock::SystemClock };
    let shown = pm_infra::release_run::evidence(&ctx, &site, &head, true, &|| false).unwrap();
    let ticket = shown.ticket.unwrap();
    assert_eq!((ticket.id.as_str(), ticket.review, ticket.promise), ("T-0001", None, None));
    assert_eq!(ticket.unchecked.as_deref(), Some("확인했다 (T-0001)"));

    let other = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD~1"]).trim().to_string();
    check(&other).exits(1);
    let text = std::fs::read_to_string(&round).unwrap();
    std::fs::write(&round, text.replace("\"status\": \"pass\"", "\"status\": \"fail\"")).unwrap();
    assert!(check(&head).exits(1).contains("실패: "));
    std::fs::write(&round, &text).unwrap();
    let conf = lab.home.join(".project_manager/local.conf");
    let conf_text = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("{conf_text}qa.platforms=arm\ntest.arm.cmd=git --version --build-options\n")).unwrap();
    assert!(check(&head).exits(1).contains("기록 없음"));
}

// ── 플랫폼 칸 ─────────────────────────────────────────────────────────

/// 칸들을 적은 차례로 돌리고 주 명령을 돌린다. 끝난 것마다 한 줄이고, 확인은 모두 통과해야 통과다.
#[test]
fn platforms_run_in_order_before_the_command() {
    let v = tested_home("lt-platforms", Fake::Echo);
    let platform = v.fake(Fake::Platform);
    v.platforms(&[("arm", &platform), ("windows", &platform)]);
    let run = record_at(&v, &v.slot);
    ok(&run);
    let at = |needle: &str| run.out.find(needle).unwrap_or_else(|| panic!("{needle}: {run:?}"));
    assert!(at("\"arm\"") < at("\"windows\"") && at("\"windows\"") < at("out-line"), "{run:?}");
    assert_eq!(live_rows(&v), [(platform.clone(), true), (platform, true), (v.fake(Fake::Echo), true)]);
    let head = v.head(&v.slot);
    ok(&check(&v, &head));
    v.platforms(&[("arm", &v.fake(Fake::PlatformTwice))]);
    code(&check(&v, &head), 1);
}

/// 칸 하나가 실패하거나 결과 줄이 틀리면 그 칸까지 적고 멈춘다.
#[test]
fn a_bad_platform_result_stops_the_rest() {
    for (index, bad) in [Fake::Fail, Fake::Pass, Fake::PlatformEmpty, Fake::PlatformTwice, Fake::PlatformBroken, Fake::PlatformDuplicate].into_iter().enumerate() {
        let v = tested_home(&format!("lt-badcell-{index}"), Fake::Echo);
        let (platform, bad) = (v.fake(Fake::Platform), v.fake(bad));
        v.platforms(&[("arm", &platform), ("windows", &bad), ("mac", &platform)]);
        let run = record_at(&v, &v.slot);
        code(&run, 1);
        assert!(run.err.contains("실제 환경 시험이 실패했다: 플랫폼 windows. 남은 시험은 돌리지 않았다") && !run.out.contains("out-line"), "{run:?}");
        assert_eq!(live_rows(&v), [(platform, true), (bad, false)]);
    }
}

/// 칸의 명령이 없거나 설정을 읽지 못하면 돌기 전에 거절한다.
#[test]
fn a_broken_platform_setting_is_refused() {
    let v = tested_home("lt-badconf", Fake::Echo);
    v.conf("qa.platforms=arm");
    for run in [record_at(&v, &v.slot), check(&v, &v.head(&v.slot))] {
        code(&run, 1);
        assert!(run.err.starts_with("멈춤: 플랫폼 설정(qa.platforms)을 읽지 못했다."), "{run:?}");
    }
    assert!(live_rows(&v).is_empty());
}

// ── 대상 ──────────────────────────────────────────────────────────────

/// `--cwd` 는 고르는 인자와 함께 쓰지 못한다. 빈 경로, 없는 폴더, `.git` 없는 슬롯에서는 돌지 않는다.
#[test]
fn unclear_targets_are_refused() {
    let v = tested_home("lt-target", Fake::Echo);
    let slot = v.slot.to_str().unwrap().to_string();
    for selector in [&["--task", TASK][..], &["--repo", "app"], &["--slot", "1"], &["--task", ""]] {
        let run = v.pm(&[&["live-test", "record", "--cwd", &slot][..], selector].concat());
        assert_ne!(run.code, 0, "{selector:?}: {run:?}");
        assert!(!run.out.contains("out-line"), "{run:?}");
    }
    code(&v.pm(&["live-test", "record", "--cwd", ""]), 1);
    code(&record_at(&v, &v.home.root.join("none")), 1);
    std::fs::remove_dir_all(v.slot.join(".git")).unwrap();
    let run = record_at(&v, &v.slot);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(live_rows(&v).is_empty());
    assert_eq!(v.rows()[0].place, SLOT);
}

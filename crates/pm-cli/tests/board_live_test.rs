//! `live-test record|check`. 허락, 전체 시험이 통과한 커밋, 칸마다의 기록, 남은 must-fix.
//!
//! 실제 환경 시험 명령, 검증 명령, 플랫폼 칸은 임시 폴더의 가짜 스크립트다(`common::verify_home`).
use crate::common;

use common::verify_home::{Fake, VerifyHome, SLOT, TASK};
use common::Run;
use crate::session_support::{SessionLab, CLUSTER, PM_SESSION, SLOT as SHOP_SLOT};
use std::path::{Path, PathBuf};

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

// ── 남은 must-fix ─────────────────────────────────────────────────────

const ADDITIONAL: &str = "additional-reviewer";
const INTERNAL: &str = "code-reviewer";

fn finding(id: &str) -> String {
    format!(
        r#"{{"id": "{id}", "class": "implementation-defect", "severity": "must-fix", "authority": "[[ADR-0001]] §경계", "evidence": "{id} probe rc=1", "recommendation": "{id}만 수정", "fix_contract": {{"location": "src/example.py:1", "failure": "{id} probe rc=1", "design": "{id} 수정", "test": "{id} 회귀", "command": "python3 --version", "expected": "Python"}}, "design_change": false}}"#
    )
}

fn review_block(findings: &[String]) -> String {
    let verdict = if findings.is_empty() { "판정: 통과\n\n## must-fix\n- 없음\n\n" } else { "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n" };
    format!("{verdict}```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": []}}\n```\n", findings.join(", "))
}

fn confirmation_only_block(id: &str) -> String {
    format!(
        "판정: 통과\n\n## must-fix\n- 없음\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [], \"confirmations\": [{{\"id\": \"{id}\", \"status\": \"resolved\", \"evidence\": \"재검토 결과 해소 확인\"}}]}}\n```\n"
    )
}

fn decision(id: &str, kind: &str, reason: Option<&str>) -> String {
    let reason = reason.map_or_else(|| format!("PM {kind} 근거"), str::to_string);
    let scope = if kind == "accepted" { format!("{id} 허용 범위") } else { String::new() };
    format!(r#"{{"id": "{id}", "decision": "{kind}", "reason": "{reason}", "scope": "{scope}", "prerequisite": ""}}"#)
}

fn disposition_block(ordinal: u32, rows: &[String], role: &str) -> String {
    format!(
        "```pm-review-disposition-v1\n{{\"version\": 1, \"reviewer_ordinal\": {ordinal}, \"reviewer_role\": \"{role}\", \"dispositions\": [{}]}}\n```\n",
        rows.join(", ")
    )
}

fn developer_round_block(ids: &[&str]) -> String {
    let rows: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id": "{id}", "machine_verifiable": true, "command": "echo hi", "expected": "hi", "before": "bye", "reason": ""}}"#))
        .collect();
    format!("```pm-review-verify-v1\n{{\"version\": 1, \"verifications\": [{}]}}\n```\n", rows.join(", "))
}

fn machine_confirmation_block(round: u32, ids: &[&str]) -> String {
    let rows: Vec<String> =
        ids.iter().map(|id| format!(r#"{{"id": "{id}", "status": "resolved", "command": "echo hi", "observed": "hi"}}"#)).collect();
    format!("```pm-review-confirmation-v1\n{{\"version\": 1, \"round\": {round}, \"confirmations\": [{}]}}\n```\n", rows.join(", "))
}

fn round_outcome(sequence: u32, must_fix: u32) -> String {
    format!(
        r#"{{"sequence": {sequence}, "verdict": 1, "must_fix": {must_fix}, "suggestions": 0, "started_at": "2026-08-01T00:00:0{sequence}+00:00", "target_rev": "sha256:{}{sequence}", "ts": "2026-08-01T01:00:0{sequence}+00:00"}}"#,
        "a".repeat(63)
    )
}

const PM_VERIFIED: &str = r#""resolution": {"kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1, "round_sequence": 1, "rounds": 1}"#;

fn entry(rounds: &[String], extra: &str) -> String {
    let extra = if extra.is_empty() { String::new() } else { format!(", {extra}") };
    format!(r#"{{"count": {}, "confirm_fix": 0, "rounds": [{}]{extra}}}"#, rounds.len(), rounds.join(", "))
}

fn write_ticket(v: &VerifyHome, tid: &str, body: &str) -> PathBuf {
    let path = v.home.root.join(format!(".project_manager/board/tickets/claimed/{tid}-fixture.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        format!("---\nid: {tid}\ntitle: 픽스처\ntouches:\n- x.py\n---\n\n# {tid}\n\n{body}\n## 완료 조건 (Definition of Done)\n- [x] 픽스처\n"),
    )
    .unwrap();
    path
}

fn write_round(v: &VerifyHome, tid: &str, ordinal: u32, role: &str, body: &str) {
    let path = v.home.root.join(format!(".project_manager/board/tickets/rounds/{tid}/{ordinal:02}-{role}.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("## 라운드 ({role} · 2026-08-01)\n\n{body}")).unwrap();
}

fn write_records(v: &VerifyHome, records: &str) {
    std::fs::write(v.local().join("review_rounds.json"), records).unwrap();
}

/// v1.7.8 구성 — 남은 지적 1, X-001 rejected(사유 있음), 기계 확인 0.
fn seed_v178(v: &VerifyHome, tid: &str) {
    write_ticket(v, tid, &disposition_block(1, &[decision("X-001", "rejected", None)], ADDITIONAL));
    write_round(v, tid, 1, ADDITIONAL, &review_block(&[finding("X-001")]));
}

/// 혼합 채널 구성 — 두 채널 모두 accepted, 기계 확인은 한 채널(`machine_internal` 이면 리뷰 라운드 채널 F-001).
fn seed_mixed(v: &VerifyHome, tid: &str, machine_internal: bool) {
    let machine: &[&str] = if machine_internal { &["F-001"] } else { &["X-001"] };
    write_round(v, tid, 1, INTERNAL, &review_block(&[finding("F-001")]));
    write_round(v, tid, 2, ADDITIONAL, &review_block(&[finding("X-001")]));
    write_round(v, tid, 3, "developer", &developer_round_block(machine));
    let (role, id) = if machine_internal { (ADDITIONAL, "X-001") } else { (INTERNAL, "F-001") };
    write_round(v, tid, 4, role, &confirmation_only_block(id));
    write_ticket(
        v,
        tid,
        &format!(
            "{}{}{}",
            disposition_block(1, &[decision("F-001", "accepted", None)], INTERNAL),
            disposition_block(2, &[decision("X-001", "accepted", None)], ADDITIONAL),
            machine_confirmation_block(3, machine)
        ),
    );
}

/// 전체 시험이 통과한 뒤의 실제 환경 시험.
fn release_record(v: &VerifyHome) -> Run {
    // board 폴더가 있는 홈은 저장소 표를 거기서 읽는다.
    let board = v.home.pm_dir().join("board");
    if board.exists() {
        std::fs::copy(v.home.pm_dir().join("areas.md"), board.join("areas.md")).unwrap();
    }
    ok(&v.pm(&["regression", "run", "--task", TASK]));
    record_at(v, &v.slot)
}

fn passed(v: &VerifyHome) -> bool {
    v.rows().last().is_some_and(|row| row.passed && row.approved.is_some())
}

fn marker(v: &VerifyHome) -> String {
    v.record("release-must-fix").unwrap_or_default()
}

#[test]
fn pm_verified_resolution_opens_the_v178_release_shape() {
    let v = live_home("pv-v178", Fake::Echo);
    seed_v178(&v, "T-9764");
    write_records(&v, &format!(r#"{{"T-9764": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    ok(&run);
    assert!(run.out.contains("out-line"), "라이브 실행이 돌아야 한다: {run:?}");
    assert!(passed(&v));
    assert_eq!(marker(&v), "clear\n");
}

#[test]
fn pm_fixed_resolution_is_still_rejected_on_the_release_records() {
    let v = live_home("pv-fixed", Fake::Echo);
    seed_v178(&v, "T-9765");
    let fixed = r#""pm_fixed": 1, "resolution": {"kind": "pm-fixed", "pm_fixed_evidence": {"change": "x.py:1", "regression": "r", "result": "rc=0"}, "round_sequence": 1, "rounds": 1}"#;
    write_records(&v, &format!(r#"{{"T-9765": {}}}"#, entry(&[round_outcome(1, 1)], fixed).replace("\"confirm_fix\": 0", "\"confirm_fix\": 1")));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.contains("처분 선언 없음"), "{run:?}");
    assert_eq!(marker(&v), "blocked\n");
}

/// 처분 목록·라운드 꼴의 실패 갈래 — 릴리즈 기록이 사유 글로 막는다(Python 은 판정 함수를 직접 부른다).
fn pv_blocked(tag: &str, tid: &str, setup: impl Fn(&VerifyHome), must_fix: u32, needle: &str) {
    let v = live_home(tag, Fake::Echo);
    setup(&v);
    write_records(&v, &format!(r#"{{"{tid}": {}}}"#, entry(&[round_outcome(1, must_fix)], &PM_VERIFIED.replace("\"must_fix\": 1", &format!("\"must_fix\": {must_fix}")))));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.contains(needle), "{needle}: {run:?}");
}

#[test]
fn pm_verified_declaration_blocks_when_surface_finding_count_is_short() {
    pv_blocked(
        "pv-short",
        "T-9770",
        |v| {
            let rows: Vec<String> = (1..=3).map(|i| decision(&format!("X-00{i}"), "rejected", None)).collect();
            write_ticket(v, "T-9770", &disposition_block(1, &rows, ADDITIONAL));
            let findings: Vec<String> = (1..=3).map(|i| finding(&format!("X-00{i}"))).collect();
            write_round(v, "T-9770", 1, ADDITIONAL, &review_block(&findings));
        },
        5,
        "5건",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_undisposed_finding() {
    pv_blocked(
        "pv-undisposed",
        "T-9771",
        |v| {
            write_ticket(v, "T-9771", &disposition_block(1, &[decision("X-001", "rejected", None)], ADDITIONAL));
            write_round(v, "T-9771", 1, ADDITIONAL, &review_block(&[finding("X-001"), finding("X-002")]));
        },
        2,
        "pending",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_blank_rejection_reason() {
    pv_blocked(
        "pv-blank",
        "T-9772",
        |v| {
            write_ticket(v, "T-9772", &disposition_block(1, &[decision("X-001", "rejected", Some(""))], ADDITIONAL));
            write_round(v, "T-9772", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
        },
        1,
        "malformed",
    );
}

#[test]
fn pm_verified_declaration_blocks_on_open_accepted_finding() {
    pv_blocked(
        "pv-open",
        "T-9773",
        |v| {
            write_ticket(v, "T-9773", &disposition_block(1, &[decision("X-001", "accepted", None)], ADDITIONAL));
            write_round(v, "T-9773", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
        },
        1,
        "accepted 남은 지적이 있습니다",
    );
}

#[test]
fn pm_verified_declaration_blocks_when_accepted_lacks_machine_confirmation() {
    pv_blocked(
        "pv-nomachine",
        "T-9774",
        |v| {
            write_ticket(v, "T-9774", &disposition_block(1, &[decision("X-001", "accepted", None)], ADDITIONAL));
            write_round(v, "T-9774", 1, ADDITIONAL, &review_block(&[finding("X-001")]));
            write_round(v, "T-9774", 2, ADDITIONAL, &confirmation_only_block("X-001"));
        },
        1,
        "기계 확인",
    );
}

#[test]
fn pm_verified_declaration_is_re_blocked_by_a_new_round() {
    let v = live_home("pv-newround", Fake::Echo);
    seed_v178(&v, "T-9775");
    let stale = entry(&[round_outcome(1, 1), round_outcome(2, 1)], PM_VERIFIED);
    write_records(&v, &format!(r#"{{"T-9775": {stale}}}"#));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
}

#[test]
fn pm_verified_re_verification_uses_the_live_surface_not_the_stored_declaration() {
    let v = live_home("pv-surface", Fake::Echo);
    seed_v178(&v, "T-9776");
    write_records(&v, &format!(r#"{{"T-9776": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    ok(&release_record(&v));
    let path = v.home.root.join(".project_manager/board/tickets/claimed/T-9776-fixture.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("PM rejected 근거", "")).unwrap();
    code(&release_record(&v), 1);
}

/// 민감도 — pm-verified 를 허용하지 않는 판정(처분 없음)이면 같은 구성이 막힌다. Rust 는 릴리즈 판정이 허용 값을 늘 참으로 넘기므로
/// 처분 종류를 바꿔 같은 갈래를 본다.
#[test]
fn sensitivity_allow_pm_verified_reverted_reblocks_the_v178_shape() {
    let v = live_home("pv-sensitivity", Fake::Echo);
    seed_v178(&v, "T-9777");
    write_records(&v, &format!(r#"{{"T-9777": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    ok(&release_record(&v));
    write_records(&v, &format!(r#"{{"T-9777": {}}}"#, entry(&[round_outcome(1, 1)], &PM_VERIFIED.replace("pm-verified", "pm-other"))));
    code(&release_record(&v), 1);
}

#[test]
fn additional_source_opens_on_the_mixed_channel_shape() {
    let v = live_home("pv-mixed", Fake::Echo);
    seed_mixed(&v, "T-9792", false);
    write_records(&v, &format!(r#"{{"T-9792": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    ok(&run);
    assert!(passed(&v));
}

/// 리뷰 라운드 채널 기계 확인이 있으면 완료 통과 조건이 열린다(완료 판정 `complete`).
#[test]
fn review_completion_opens_with_review_channel_machine_evidence() {
    let v = live_home("pv-complete", Fake::Echo);
    seed_mixed(&v, "T-9793", true);
    let run = v.pm(&["complete", "T-9793", "--allow-missing-log", "--tests-pass"]);
    assert!(!run.err.contains("리뷰"), "{run:?}");
}

#[test]
fn release_check_stays_closed_when_only_the_internal_channel_is_confirmed() {
    let v = live_home("pv-internal", Fake::Echo);
    seed_mixed(&v, "T-9794", true);
    write_records(&v, &format!(r#"{{"T-9794": {}}}"#, entry(&[round_outcome(1, 1)], PM_VERIFIED)));
    let run = release_record(&v);
    code(&run, 1);
    assert!(run.err.contains("additional-reviewer 채널의 기계 확인"), "{run:?}");
}

#[test]
fn unresolved_must_fix_blocks_before_live_run() {
    let v = live_home("mf-block", Fake::Echo);
    write_records(&v, &format!(r#"{{"T-0001": {}}}"#, entry(&[round_outcome(1, 2)], "")));
    let run = release_record(&v);
    code(&run, 1);
    assert!(!run.out.contains("out-line"), "{run:?}");
    assert!(run.err.starts_with("live-test: fail — 미해소로 남은 must-fix 1건 (릴리즈 차단 · 우회 플래그 없음).\n  · T-0001: "), "{run:?}");
    assert!(!passed(&v));
    assert_eq!(marker(&v), "blocked\n");
    let check = check(&v, &v.head(&v.slot));
    code(&check, 1);
    assert!(check.err.starts_with("live-test: fail — 미해소로 남은 must-fix 1건"), "{check:?}");
}

#[test]
fn legacy_record_resolution_does_not_open_release() {
    let v = live_home("mf-legacy", Fake::Echo);
    write_records(&v, &format!(r#"{{"T-0002": {}}}"#, entry(&[round_outcome(1, 1)], r#""resolution": {"kind": "legacy", "rounds": 1}"#)));
    code(&release_record(&v), 1);
}

#[test]
fn suggestion_only_and_reserved_session_budget_section_do_not_block() {
    let v = live_home("mf-suggest", Fake::Echo);
    write_records(&v, &format!(r#"{{"wave": {{"spent": 3}}, "T-0003": {}}}"#, entry(&[round_outcome(1, 0)], "")));
    ok(&release_record(&v));
    assert_eq!(marker(&v), "clear\n");
}

/// 손상된 리뷰 집계 항목은 라이브 실행 전에 엔진 오류이고 표시는 `blocked` 다(D7).
#[test]
fn corrupt_review_ticket_entry_fails_closed_before_live_run() {
    let v = live_home("mf-corrupt", Fake::Echo);
    write_records(&v, "{broken");
    let run = release_record(&v);
    code(&run, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{run:?}");
    assert!(!run.out.contains("out-line"));
    assert_eq!(marker(&v), "blocked\n");
}

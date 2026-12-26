//! `pm board review`: PM 의 판정 양식, 받은 지적, 확인 양식, 확인의 기입.

use crate::common::Run;
use crate::session_support::{SessionLab, BRANCH, CLUSTER, PM_SESSION, TASK};
use pm_core::round_rules::Round;
#[path = "../../pm-infra/tests/support/review_fixture.rs"]
#[allow(dead_code)]
mod review_fixture;

use review_fixture::{accepted_ticket, decision, developer_round_text, disposition_block, finding, partially_confirmed_pm_owned_ticket, reviewer_round_text, round, verify_row};

fn review(lab: &SessionLab, args: &[&str]) -> Run {
    lab.pm(None, &[&["board", "review"], args].concat()).run.unwrap()
}

/// 티켓의 본문 뒤에 PM 의 글을 붙이고 라운드 파일을 둔 뒤 올린다.
fn install(lab: &SessionLab, ticket: &str, pm_area: &str, rounds: &[Round]) {
    let spec = lab.board().join(format!("tickets/claimed/{ticket}-x.md"));
    let text = std::fs::read_to_string(&spec).unwrap();
    std::fs::write(&spec, format!("{text}\n{pm_area}")).unwrap();
    let folder = lab.board().join("tickets/rounds").join(ticket);
    std::fs::create_dir_all(&folder).unwrap();
    for item in rounds {
        std::fs::write(folder.join(&item.file_name), &item.text).unwrap();
    }
    lab.commit_board("review fixture");
}

fn spec_text(lab: &SessionLab, ticket: &str) -> String {
    std::fs::read_to_string(lab.board().join(format!("tickets/claimed/{ticket}-x.md"))).unwrap()
}

/// 지적이 없는 리뷰 하나.
fn clean_review() -> Round {
    round(1, "code-reviewer", reviewer_round_text(&[]))
}

/// 수락한 지적을 보인다. 빈 양식 라운드는 판정에서 빠지고, 순번이 비면 멈춘다.
#[test]
fn accepted_renders_and_blocks_on_gaps() {
    let lab = SessionLab::new("breview-accepted");
    let (spec, mut rounds) = accepted_ticket("git --version", "git version");
    let form = pm_core::round_form::render_round_form("code-reviewer", &spec, "2026-12-10", Some((2, "developer")), &rounds, None).expect("code-reviewer 빈 양식");
    rounds.push(round(3, "code-reviewer", form.text));
    install(&lab, "T-0001", &spec, &rounds);
    let run = review(&lab, &["accepted", "--ticket", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("## PM 이 수락한 리뷰 지적 — T-0001\n") && run.out.contains("F-001"), "{}", run.out);
    let folder = lab.board().join("tickets/rounds/T-0001");
    std::fs::rename(folder.join("02-developer.md"), folder.join("04-developer.md")).unwrap();
    let gap = review(&lab, &["accepted", "--ticket", "T-0001"]);
    assert_eq!(gap.code, 1);
    assert!(gap.err.starts_with("오류: review accepted 거부[unsealed]: [round-gap] 순번 빈틈(삭제 의심): ") && gap.err.contains("\n  · "), "{}", gap.err);
    let missing = review(&lab, &["verify-template", "--ticket", "T-0099"]);
    assert_eq!((missing.code, missing.err.as_str()), (1, "오류: review verify-template 실패: ticket not found: T-0099\n"));
    let claimed = lab.board().join("tickets/claimed/T-0002-x.md");
    let blocked = lab.board().join("tickets/blocked");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::rename(claimed, blocked.join("T-0002-x.md")).unwrap();
    let closed = review(&lab, &["accepted", "--ticket", "T-0002"]);
    assert_eq!((closed.code, closed.err.as_str()), (1, "오류: review accepted 실패: review accepted는 open/claimed 티켓만 허용: T-0002 in blocked/\n"));
}

/// 순번이 라운드를 정한다. 1.x 티켓의 추가 리뷰 라운드도 순번으로 고른다. 정하지 않은 지적을 알리는 명령은 그대로 부를 수 있다.
#[test]
fn the_ordinal_picks_the_round() {
    let lab = SessionLab::new("breview-ordinal");
    let rounds = [round(1, "additional-reviewer", reviewer_round_text(&[finding("X-001")])), round(2, "code-reviewer", reviewer_round_text(&[finding("F-001")]))];
    install(&lab, "T-0001", "", &rounds);
    let latest = review(&lab, &["disposition-template", "--ticket", "T-0001"]);
    assert!(latest.code == 0 && latest.out.contains("F-001") && !latest.out.contains("X-001"), "{}{}", latest.out, latest.err);
    let refused = review(&lab, &["accepted", "--ticket", "T-0001"]);
    let shown: Vec<&str> = refused.err.split('`').filter(|part| part.starts_with("pm board review ")).collect();
    assert_eq!(shown, ["pm board review disposition-template --ticket T-0001 --ordinal 1", "pm board review disposition-template --ticket T-0001 --ordinal 2"], "{}", refused.err);
    let first = lab.shell(PM_SESSION, shown[0]).ok();
    assert!(first.contains("X-001") && !first.contains("F-001"), "{first}");
    let absent = review(&lab, &["disposition-template", "--ticket", "T-0001", "--ordinal", "9"]);
    assert!(absent.code == 1 && absent.err.contains("ordinal=9 라운드가 없습니다"), "{}", absent.err);
}

/// 받아들인 지적 전부의 확인 양식을 내고, 확인 행이 없는 지적이 있으면 나머지를 내고 1 로 끝난다.
#[test]
fn verify_template_full_coverage_and_missing() {
    let lab = SessionLab::new("breview-verify");
    let (spec, rounds) = accepted_ticket("git --version", "git version");
    install(&lab, "T-0001", &spec, &rounds);
    let full = review(&lab, &["verify-template", "--ticket", "T-0001"]);
    assert_eq!((full.code, full.err.as_str()), (0, ""), "{}", full.err);
    assert_eq!(full.out.matches("```pm-review-confirmation-v1").count(), 1, "{}", full.out);
    let reviewer = round(1, "code-reviewer", reviewer_round_text(&[finding("F-001"), finding("F-002")]));
    let spec = disposition_block(1, vec![decision("F-001", "accepted", None), decision("F-002", "accepted", None)]);
    let developer = round(2, "developer", developer_round_text(vec![verify_row("F-001", "git --version", "git version", true, "")]));
    install(&lab, "T-0002", &spec, &[reviewer, developer]);
    let missing = review(&lab, &["verify-template", "--ticket", "T-0002"]);
    assert_eq!(missing.code, 1);
    assert!(missing.out.contains("\"F-001\""), "{}", missing.out);
    assert!(missing.err.starts_with("오류: verify 행이 없는 accepted finding(자리표시자 그대로 포함): F-002 — "), "{}", missing.err);
}

/// 빈틈 보고는 안내 줄과 종료 0 이다. 낼 양식이 없으면 표준 출력이 비어 있다.
#[test]
fn verify_template_gap_reports() {
    let lab = SessionLab::new("breview-gap");
    let reviewer = round(1, "code-reviewer", reviewer_round_text(&[finding("F-001")]));
    let spec = disposition_block(1, vec![decision("F-001", "accepted", None)]);
    let developer = round(2, "developer", developer_round_text(vec![verify_row("F-001", "", "수정 방법이 모자람", false, "prescription-gap")]));
    install(&lab, "T-0001", &spec, &[reviewer, developer]);
    let run = review(&lab, &["verify-template", "--ticket", "T-0001"]);
    assert_eq!((run.code, run.out.as_str()), (0, ""), "{}", run.err);
    assert_eq!(
        run.err,
        "안내: F-001 는 빈틈 보고(reason=prescription-gap) 상태입니다 — 선언 round=2 · 요지: 수정 방법이 모자람 · 수정 방법을 보강한 뒤 다음 fix 라운드로 보내세요(이번 라운드 무활동은 정상 산출입니다)\n"
    );
}

/// 확인이 끝난 라운드의 선언은 낡은 것이라 1 이다. `--round` 는 그 구현 라운드만 본다.
#[test]
fn verify_template_stale_and_explicit_round() {
    let lab = SessionLab::new("breview-stale");
    let (spec, rounds) = accepted_ticket("git --version", "git version");
    let confirmation = pm_core::review_contract::render_pm_review_confirmation_section(&[(
        2,
        pm_core::review::MachineConfirmation { id: "F-001".into(), status: "unresolved".into(), command: "git --version".into(), observed: "rc=0\ngit version".into(), round: 2 },
    )]);
    install(&lab, "T-0001", &format!("{spec}\n{confirmation}"), &rounds);
    let stale = review(&lab, &["verify-template", "--ticket", "T-0001"]);
    assert_eq!((stale.code, stale.out.as_str()), (1, ""));
    assert!(stale.err.starts_with("오류: 확인 창을 지난 verify 행: F-001(선언 round=2 ≤ 확인 커서=2) — "), "{}", stale.err);
    install(&lab, "T-0002", &spec, &rounds);
    let explicit = review(&lab, &["verify-template", "--ticket", "T-0002", "--round", "2"]);
    assert_eq!(explicit.code, 0, "{}", explicit.err);
    let absent = review(&lab, &["verify-template", "--ticket", "T-0002", "--round", "5"]);
    assert_eq!(absent.code, 1);
    assert!(absent.err.starts_with("오류: review verify-template 거부[malformed]: developer ordinal=5 라운드가 없습니다\n  · "), "{}", absent.err);
}

/// 라운드 파일을 읽지 못하면 엔진 오류다.
#[cfg(unix)]
#[test]
fn unreadable_round_file_is_an_engine_error() {
    use std::os::unix::fs::PermissionsExt;
    let lab = SessionLab::new("breview-unread");
    let (spec, rounds) = accepted_ticket("git --version", "git version");
    install(&lab, "T-0001", &spec, &rounds);
    let file = lab.round("T-0001/02-developer.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&file).is_ok() {
        return; // 권한을 무시하는 사용자(root)에서는 재현할 수 없다.
    }
    let run = review(&lab, &["accepted", "--ticket", "T-0001"]);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] OS 오류: "), "{}", run.err);
}

/// 멤버마다 확인 명령을 돌려 적고 완료 판정을 다시 본다. 지적이 없는 멤버는 대상이 아니다. 등록된 PM 은 task 를 적지 않는다.
#[test]
fn resolve_writes_confirmations_and_rechecks_completion() {
    for registered in [true, false] {
        let lab = SessionLab::new("breview-resolve");
        let (spec, rounds) = accepted_ticket("git --version", "git version");
        install(&lab, "T-0001", &spec, &rounds);
        install(&lab, "T-0002", "", &[clean_review()]);
        let out = if registered {
            lab.open_pm();
            lab.shell(PM_SESSION, &format!("pm board review resolve --cluster {CLUSTER}")).ok()
        } else {
            let nameless = review(&lab, &["resolve", "--cluster", CLUSTER]);
            assert!(nameless.code == 1 && nameless.err.contains(&format!("`pm board review resolve --cluster {CLUSTER} --task <task>`")), "{}", nameless.err);
            lab.pm(None, &["board", "review", "resolve", "--cluster", CLUSTER, "--task", TASK]).ok()
        };
        assert!(out.contains("T-0001: 기계 확인 1건 기입 (미해소 0) · 실행 트리="), "{out}");
        assert!(out.contains("T-0002: 처분할 남은 리뷰 지적 없음(must-fix 0건) — 무대상\n"), "{out}");
        assert!(spec_text(&lab, "T-0001").contains("PM 기계 확인"));
        assert!(lab.slots.git(&lab.board_remote(), &["log", "--format=%s", "main"]).contains("pm-review confirmation T-0001"));
    }
}

/// PM 소유 행만 남은 재실행은 명령 없이 같은 라운드의 블록에 합쳐 닫는다.
#[test]
fn resolve_retry_merges_the_pm_owned_row() {
    let lab = SessionLab::new("breview-owned");
    let (spec, rounds) = partially_confirmed_pm_owned_ticket();
    install(&lab, "T-0001", &spec, &rounds);
    install(&lab, "T-0002", "", &[clean_review()]);
    let run = review(&lab, &["resolve", "--cluster", CLUSTER, "--task", TASK]);
    assert_eq!(run.code, 0, "{}{}", run.out, run.err);
    assert!(run.out.contains("T-0001: 기계 확인 0건 + PM-owned terminal 확인 1건 기입 (미해소 0)"), "{}", run.out);
    let text = spec_text(&lab, "T-0001");
    assert_eq!(text.matches("```pm-review-confirmation-v1").count(), 1, "{text}");
}

/// 묶음이 브랜치에 묶이지 않았거나 묶음 브랜치를 꺼낸 작업 폴더가 없으면 적기 전에 거절한다.
#[test]
fn resolve_refuses_trees_off_the_cluster_branch() {
    let lab = SessionLab::new("breview-tree");
    let (spec, rounds) = accepted_ticket("git --version", "git version");
    install(&lab, "T-0001", &spec, &rounds);
    let record = lab.board().join(format!("tickets/clusters/{CLUSTER}.md"));
    let bound = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, bound.replace(&format!("branch: {BRANCH}\n"), "")).unwrap();
    let unbound = review(&lab, &["resolve", "--cluster", CLUSTER, "--task", TASK]);
    assert_eq!(unbound.code, 1);
    assert!(unbound.err.starts_with(&format!("오류: {CLUSTER}는 제품 브랜치에 연결되지 않은 묶음 기록이다.")), "{}", unbound.err);
    std::fs::write(&record, bound).unwrap();
    lab.slots.git(&lab.slot(), &["checkout", "-q", "-b", "other"]);
    let wrong = review(&lab, &["resolve", "--cluster", CLUSTER, "--task", TASK]);
    assert_eq!(wrong.code, 1, "{}", wrong.err);
    assert!(wrong.err.starts_with("오류: "), "{}", wrong.err);
    assert!(!spec_text(&lab, "T-0001").contains("PM 기계 확인"));
    let none = review(&lab, &["resolve", "--cluster", "C-none", "--task", TASK]);
    assert_eq!((none.code, none.err.as_str()), (1, "오류: 클러스터 멤버가 없습니다: C-none — `pm board cluster show C-none` 로 묶음 기록을 확인하세요\n"));
}

/// 확인 명령이 도는 중의 Ctrl+C 는 그 프로세스들을 끊고 130 으로 끝난다. 적지 않는다.
#[cfg(unix)]
#[test]
fn interrupted_resolve_exits_130() {
    let lab = SessionLab::new("breview-sigint");
    let script = lab.slots.tmp.0.join("slow-confirm.sh");
    let started = lab.slots.tmp.0.join("slow-started");
    crate::common::fake_exec::write_executable(&script, format!("#!/bin/sh\nsleep 30 &\necho $! > '{0}.part'\nmv '{0}.part' '{0}'\nwait\n", started.display()));
    let (spec, rounds) = accepted_ticket(&script.display().to_string(), "never");
    install(&lab, "T-0001", &spec, &rounds);
    let mut command = lab.pm_command(None, &["board", "review", "resolve", "--cluster", CLUSTER, "--task", TASK]);
    let child = command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    lab.until("확인 명령의 시작", || started.exists());
    std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    let grandchild = std::fs::read_to_string(&started).unwrap().trim().to_string();
    lab.until("손자 프로세스의 끝", || {
        let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", &grandchild]).output().unwrap().stdout;
        state.is_empty() || state.starts_with(b"Z")
    });
    assert!(!spec_text(&lab, "T-0001").contains("PM 기계 확인"));
}

/// 역할 세션은 부르지 못하고 PM 은 부른다.
#[test]
fn only_the_pm_calls_it() {
    let lab = SessionLab::new("breview-role");
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001 T-0002");
    for command in ["disposition-template --ticket T-0001", "accepted --ticket T-0001", "verify-template --ticket T-0001", "resolve --cluster C-coupon"] {
        let words: Vec<&str> = ["board", "review"].into_iter().chain(command.split(' ')).collect();
        let refused = lab.pm(Some(&developer), &words).run.unwrap();
        assert!(refused.code == 1 && refused.err.contains("PM"), "{command}: {}", refused.err);
        assert!(lab.blocked(&developer, "Bash", crate::session_support::object(&[("command", crate::session_support::text(&format!("pm board review {command}")))]), false).is_some(), "{command}");
    }
    let from_pm = lab.pm(Some(PM_SESSION), &["board", "review", "accepted", "--ticket", "T-0099"]).run.unwrap();
    assert!(from_pm.err.contains("ticket not found: T-0099"), "{}", from_pm.err);
}

/// 번호, 순번, 묶음 이름의 꼴과 없앤 옵션은 인자 오류다.
#[test]
fn malformed_arguments_are_usage_errors() {
    let lab = SessionLab::new("breview-usage");
    for args in [
        &["accepted"][..],
        &["accepted", "--ticket", "bad"],
        &["accepted", "--cluster", CLUSTER],
        &["disposition-template", "--ticket", "T-0001", "--ordinal", "0"],
        &["disposition-template", "--ticket", "T-0001", "--reviewer-role", "code-reviewer"],
        &["verify-template", "--ticket", "T-0001", "--round", "x"],
        &["resolve", "--task", TASK],
        &["resolve", "--cluster", "bad"],
        &["resolve", "--cluster", CLUSTER, "--pm-verified"],
        &["resolve", "--cluster", CLUSTER, "--task", TASK, "--repo", "shop"],
    ] {
        let run = review(&lab, args);
        assert_eq!(run.code, 2, "{args:?}: {}{}", run.out, run.err);
    }
}

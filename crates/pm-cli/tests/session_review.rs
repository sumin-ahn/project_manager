//! 리뷰 맡기기와 제출, 그 뒤의 수정(AT-013).

use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, SLOT};

/// 묶음의 두 티켓을 한 세션이 구현해 낸 홈. 개발 세션의 번호를 돌려준다.
fn developed(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::new(tag);
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001 T-0002");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    for id in ["T-0001", "T-0002"] {
        lab.fill_round(&session, &format!("{id}/01-developer.md"), "한 일");
    }
    lab.shell(&session, "pm session submit").ok();
    (lab, session)
}

/// 묶음으로 맡기면 티켓마다 라운드가 열리고, 범위 한 줄을 보고, 낸 판정이 PM 에게 간다.
#[test]
fn a_cluster_review_opens_a_round_per_ticket() {
    let (lab, _) = developed("review-pass");
    let out = lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok();
    assert!(out.starts_with(&format!("맡김: code-reviewer ← {CLUSTER} (티켓 2건, 메시지 3)\n")), "{out}");
    assert!(out.contains("rounds/T-0001/02-code-reviewer.md") && out.contains("rounds/T-0002/02-code-reviewer.md"), "{out}");
    let session = lab.launches().pop().unwrap().session;
    let joined = lab.join(&session);
    assert!(joined.contains(&format!("  범위: git -C {} diff ", lab.slot().display())) && joined.contains("..task/coupon\n"), "{joined}");
    assert!(joined.contains("# Code Reviewer") || joined.contains("wiki/roles/code-reviewer.md (없음)"), "{joined}");

    // 빈 양식은 내지 못한다. 리뷰어는 코드를 고치지도 검증을 다시 돌리지도 않는다.
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains("T-0001: 02-code-reviewer.md 이 빈 양식 그대로다") && text.contains("T-0002: "), "{text}");
    assert!(lab.edit(&session, &lab.slot().join("a/x.txt"), "고침\n").denial().contains("고칠 점은 맡은 라운드에 적는다"));
    let reruns = lab.shell(&session, "git --version");
    assert!(reruns.denial().contains("pm board regression check"));

    lab.write_review(&session, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.write_review(&session, "T-0002/02-code-reviewer.md", &["F-001"], &[]);
    write(&lab.slot().join("stray.txt"), "남은 것\n");
    let text = lab.shell(&session, "pm session submit").exits(1);
    assert!(text.contains(&format!("{SLOT} 에 변경이 있다: stray.txt")), "{text}");
    std::fs::remove_file(lab.slot().join("stray.txt")).unwrap();
    let commits = lab.slot_commits();
    let out = lab.shell(&session, "pm session submit").ok();
    assert!(out.starts_with("판정: 반려, 필수 지적 1건\n제출: T-0001, T-0002 → pm"), "{out}");
    assert_eq!(lab.slot_commits(), commits, "리뷰는 커밋하지 않는다");
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("리뷰 제출. 판정 반려, 필수 지적 1건"));
}

/// 내지 않은 구현이나 커밋하지 않은 변경이 있으면 리뷰를 맡기지 않는다. 리뷰하는 동안 그 묶음의 구현도 맡기지 않는다.
#[test]
fn reviews_start_from_submitted_and_clean_work() {
    let lab = SessionLab::new("review-early");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    let refuse = |hints: &[&str]| {
        let text = lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
        for hint in hints {
            assert!(text.contains(hint), "{text}");
        }
        assert!(!lab.round("T-0002/01-code-reviewer.md").exists());
    };
    refuse(&["T-0001 는 developer 가 구현 하는 중이다", "T-0002 에 제출한 구현 라운드가 없다"]);
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session assign developer T-0002 '글'").ok();
    lab.fill_round(&session, "T-0002/01-developer.md", "한 일");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "고침\n").ok();
    refuse(&["T-0002 는 developer 가 구현 하는 중이다", "커밋하지 않은 변경이 있다: a/x.txt (developer)"]);
    lab.shell(&session, "pm session submit").ok();
    let text = lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 '글'").exits(1);
    assert!(text.contains("묶음에는 티켓이 더 있다"), "{text}");
    lab.assigned_review(CLUSTER);
    let text = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").exits(1);
    assert!(text.contains("리뷰를 code-reviewer 가 하는 중이다"), "{text}");
    let text = lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '글'")).exits(1);
    assert!(text.contains("하는 중이다"), "{text}");
}

/// 받아들인 지적의 확인 행을 지운 수정 라운드는 내지 못한다.
#[test]
fn a_fix_round_keeps_its_confirmation_rows() {
    let (lab, developer) = developed("review-fix");
    let reviewer = lab.assigned_review(CLUSTER);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
    lab.write_review(&reviewer, "T-0002/02-code-reviewer.md", &[], &[]);
    lab.shell(&reviewer, "pm session submit").ok();
    let form = lab.shell(PM_SESSION, "pm delegate review disposition-template --ticket T-0001").ok();
    decide(&lab, "T-0001", &form);
    lab.shell(PM_SESSION, "pm session assign developer T-0001 '지적을 고친다'").ok();
    let path = lab.round("T-0001/03-developer.md");
    let round = std::fs::read_to_string(&path).unwrap();
    assert!(round.contains("F-001"), "{round}");
    let stripped = format!("{}\n\n고쳤다.\n", round.lines().next().unwrap());
    lab.edit(&developer, &path, &stripped).ok();
    let text = lab.shell(&developer, "pm session submit").exits(1);
    assert!(text.contains("T-0001: ") && text.contains("F-001"), "{text}");
    lab.edit(&developer, &path, &fixed(&round)).ok();
    lab.shell(&developer, "pm session submit").ok();
}

/// PM 이 지적을 모두 받아들이고 티켓에 적는다.
pub fn decide(lab: &SessionLab, id: &str, form: &str) {
    let block = &form[form.find("```").unwrap()..=form.rfind("```").unwrap() + 2];
    let accepted: String = block.lines().map(|line| if line.contains("\"decision\"") { format!("{}\n", replaced(line)) } else { format!("{line}\n") }).collect();
    let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n{accepted}")).unwrap();
}

/// `"decision": "<…>"` 의 자리에 받아들임을 적는다.
fn replaced(line: &str) -> String {
    let start = line.find("\"decision\"").unwrap();
    let open = start + line[start..].find('<').unwrap();
    let close = open + line[open..].find('>').unwrap();
    format!("{}accepted{}", &line[..open], &line[close + 1..]).replace("\"reason\":\"\"", "\"reason\":\"맞다\"").replace("\"scope\":\"\"", "\"scope\":\"a/x.txt\"")
}

/// 확인 행을 채운 수정 라운드.
pub fn fixed(round: &str) -> String {
    let filled = round
        .replace("<true|false>", "true")
        .lines()
        .map(|line| match line.split_once("\": \"<") {
            Some((key, rest)) if rest.contains(">\"") => {
                let value = match key.trim().trim_start_matches('"') {
                    "command" => "git --version",
                    "expected" => "git version",
                    "before" => "없었다",
                    _ => "",
                };
                let tail = if line.trim_end().ends_with(',') { "," } else { "" };
                format!("{key}\": \"{value}\"{tail}")
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{filled}\n\n고쳤다.\n")
}

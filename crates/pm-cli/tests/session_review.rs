//! 리뷰 맡기기와 제출, 그 뒤의 수정(AT-013).

use crate::common::saved::Stage;
use crate::session_support::{harness_at, object, text, write, SessionLab, CLUSTER, LESSON_BLANK, PM_SESSION, SLOT};
use pm_core::session_rules::submit_records;
use pm_pycompat::pyjson::JValue;

/// 묶음의 두 티켓을 한 세션이 구현해 낸 홈. 개발 세션의 번호를 돌려준다.
fn developed(tag: &str) -> (SessionLab, String) {
    static STAGE: Stage<String> = Stage::new();
    SessionLab::staged(&STAGE, "claude", tag, || both_submitted(tag))
}

fn both_submitted(tag: &str) -> (SessionLab, String) {
    let lab = SessionLab::opened("claude", tag);
    let session = lab.assigned("developer", "T-0001 T-0002");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    for id in ["T-0001", "T-0002"] {
        lab.fill_round(&session, &format!("{id}/01-developer.md"), "한 일");
    }
    lab.shell(&session, "pm session submit").ok();
    (lab, session)
}

/// 그 묶음의 리뷰가 T-0001 에 지적 F-001 을 냈다. 개발 세션의 번호를 돌려준다.
fn one_rejected(tag: &str) -> (SessionLab, String) {
    static STAGE: Stage<String> = Stage::new();
    SessionLab::staged(&STAGE, "claude", tag, || {
        let (lab, developer) = developed(tag);
        let reviewer = lab.assigned_review(CLUSTER);
        lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
        lab.write_review(&reviewer, "T-0002/02-code-reviewer.md", &[], &[]);
        lab.submit_review(&reviewer);
        (lab, developer)
    })
}

/// 티켓 하나짜리 묶음의 첫 리뷰가 낸 F-001 을 PM 이 받아들였다. 개발 세션과 리뷰 세션의 번호를 돌려준다.
fn accepted(tag: &str) -> (SessionLab, String, String) {
    static STAGE: Stage<(String, String)> = Stage::new();
    let (lab, (developer, reviewer)) = SessionLab::staged(&STAGE, "claude", tag, || {
        let (lab, developer) = SessionLab::submitted(tag);
        let reviewer = lab.assigned_review(CLUSTER);
        lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
        lab.submit_review(&reviewer);
        decide(&lab, "T-0001", &lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok());
        (lab, (developer, reviewer))
    });
    (lab, developer, reviewer)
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
    let slot = lab.slot().display().to_string().replace('\\', "/");
    assert!(joined.contains(&format!("  범위: git -C {slot} diff ")) && joined.contains("..task/coupon\n"), "{joined}");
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
    let (first, out) = lab.submit_review(&session);
    assert!(first.starts_with("판정: 반려, 필수 지적 1건\n판정을 남겼다 (board 커밋 ") && first.contains("한 일"), "{first}");
    assert!(out.starts_with("판정: 반려, 필수 지적 1건\n제출: T-0001, T-0002 → pm"), "{out}");
    assert_eq!(lab.slot_commits(), commits, "리뷰는 커밋하지 않는다");
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("리뷰 제출. 판정 반려, 필수 지적 1건"));
}

/// 구현 라운드에만 있는 글.
const SECRET: &str = "구현자만 아는 설명";
const DEVELOPER_ROUND: &str = "T-0001/01-developer.md";
const REVIEW_ROUND: &str = "T-0001/02-code-reviewer.md";

/// 한 하네스에서 리뷰를 맡아 등록한 세션. 구현 라운드에는 `SECRET` 이 있다. (홈, 리뷰 세션, 등록의 출력)이다.
fn reviewing(harness: &str, tag: &str) -> (SessionLab, String, String) {
    static STAGES: [Stage<(String, String)>; 4] = [const { Stage::new() }; 4];
    let tag = format!("{tag}-{harness}");
    let (lab, (reviewer, joined)) = SessionLab::staged(&STAGES[harness_at(harness)], harness, &tag, || review_joined(harness, &tag));
    // 리뷰의 제출이 PM 의 창에 들어간다.
    lab.allow_deliveries();
    (lab, reviewer, joined)
}

fn review_joined(harness: &str, tag: &str) -> (SessionLab, (String, String)) {
    let lab = SessionLab::one_ticket(harness, tag);
    lab.allow_deliveries();
    let developer = lab.assigned("developer", "T-0001");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round_with(&developer, DEVELOPER_ROUND, SECRET, &["첫째 사실", "둘째 사실"]);
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(lab.pm_session, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok();
    let reviewer = lab.launched();
    let joined = lab.join(&reviewer);
    (lab, (reviewer, joined))
}

/// 판정을 내기 전에는 `pm` 의 어느 출력과 훅의 글에도 구현 라운드가 없고, 도구로도 열지 못한다. 낸 뒤에는 막지 않는다.
#[test]
fn developer_rounds_stay_hidden_until_the_verdict() {
    for harness in ["claude", "codex", "opencode", "agy"] {
        let (lab, reviewer, joined) = reviewing(harness, "review-hidden");
        let hidden = |what: &str, shown: &str| {
            assert!(!shown.contains(SECRET) && !shown.contains("첫째 사실") && !shown.contains("01-developer.md"), "{harness} {what}\n{shown}");
        };
        hidden("join", &joined);
        assert!(joined.contains("구현 라운드 1건은 판정을 낸 뒤에 보인다"), "{joined}");
        lab.shell(lab.pm_session, "pm session send code-reviewer '빈 칸도 본다'").ok();
        let inbox = lab.shell(&reviewer, "pm session inbox").ok();
        assert!(inbox.contains("빈 칸도 본다"));
        hidden("inbox", &inbox);
        for command in ["pm session", "pm session list", "pm session list --json", "pm board show T-0001", "pm board list", "pm log tail", "pm domain affected --ticket T-0001"] {
            let ran = lab.shell(&reviewer, command);
            hidden(command, &(ran.context + &ran.run.unwrap().out));
        }
        assert!(lab.shell(&reviewer, "pm board show T-0001").ok().contains("구현 라운드 1건은 판정을 낸 뒤에 보인다"));
        assert!(lab.shell(lab.pm_session, "pm board show T-0001").ok().contains(SECRET), "PM 에게는 보인다");
        let at_once = lab.compact(&reviewer);
        hidden("압축 뒤 글", &if at_once.is_empty() { lab.next_text(&reviewer) } else { at_once });
        hidden("다시 등록", &lab.shell(&reviewer, "pm session join code-reviewer --task main").ok());
        hidden("거절된 제출", &lab.shell(&reviewer, "pm session submit").exits(1));

        let round = lab.round(DEVELOPER_ROUND);
        let folder = round.parent().unwrap().display().to_string();
        let shell = if harness == "opencode" { "shell" } else { "Bash" };
        let command = |command: String| (shell, object(&[("command", text(&command))]));
        let path = |tool: &'static str, key: &str, value: String| (tool, object(&[(key, text(&value))]));
        let mut calls = vec![
            command(format!("cat {}", round.display())),
            command(format!("cd {folder} && head -5 01-developer.md")),
            command(format!("cat {folder}/*.md")),
        ];
        match harness {
            "claude" => calls.extend([path("Read", "file_path", round.display().to_string()), path("Grep", "path", round.display().to_string()), path("Glob", "pattern", format!("{folder}/01-*.md"))]),
            "opencode" => calls.push(path("read", "path", round.display().to_string())),
            // 이름을 모르는 읽는 도구는 인자의 글을 모두 본다.
            "agy" => calls.extend([
                path("read_file", "Path", round.display().to_string()),
                ("some_reader", object(&[("Requests", JValue::Arr(vec![object(&[("Target", text(&round.display().to_string()))])]))])),
            ]),
            _ => {}
        }
        for (tool, input) in &calls {
            for child in [false, true] {
                let denied = lab.blocked(&reviewer, tool, input.clone(), child).unwrap_or_else(|| panic!("{harness} {tool} 이 막히지 않았다: {input:?}"));
                assert!(denied.contains("구현 라운드 T-0001/01-developer.md 는 판정을 낸 뒤에 연다") && denied.contains("`pm session submit`"), "{denied}");
            }
        }
        // 막지 않아야 할 것 — 자기 라운드, 티켓, 코드, 다른 세션.
        for (tool, input) in [command(format!("cat {}", lab.round(REVIEW_ROUND).display())), command(format!("git -C {} diff", lab.slot().display()))] {
            assert_eq!(lab.blocked(&reviewer, tool, input, false), None);
        }
        if harness == "agy" {
            // 자기 라운드에 구현 라운드의 이름을 적는 것은 여는 것이 아니다.
            let own = object(&[("file_path", text(&lab.round(REVIEW_ROUND).display().to_string())), ("content", text("T-0001/01-developer.md"))]);
            assert_eq!(lab.blocked(&reviewer, "Write", own, false), None);
        }
        assert_eq!(lab.blocked(lab.pm_session, calls[0].0, calls[0].1.clone(), false), None);

        lab.write_review(&reviewer, REVIEW_ROUND, &[], &[]);
        let shown = lab.shell(&reviewer, "pm session submit").ok();
        assert!(shown.contains("판정을 남겼다") && shown.contains(SECRET), "{shown}");
        for (tool, input) in calls {
            assert_eq!(lab.blocked(&reviewer, tool, input, false), None, "{harness} {tool}");
        }
        assert!(lab.shell(&reviewer, "pm board show T-0001").ok().contains(SECRET));
    }
}

/// 지운 시험 파일과 시험이 아닌 자리로 옮긴 시험 파일은 리뷰의 볼 곳에 옛 이름이 나온다. 시험에서 시험으로 이름만 바꾼 파일과 지운 다른 파일은 나오지 않는다.
#[test]
fn a_review_is_told_about_deleted_test_files() {
    let lab = SessionLab::new("review-deleted");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    for (rel, body) in [("tests/gone_test.py", "def test_gone():\n    assert 1\n"), ("tests/old_test.py", "def test_kept():\n    assert 2\n"), ("a/unused.txt", "쓰지 않는 글\n"), ("tests/moved_test.py", "def test_moved():\n    assert 3\n"), ("tests/renamed_test.py", "def test_renamed():\n    assert 4\n")] {
        write(&lab.slot().join(rel), body);
        lab.slots.git(&lab.slot(), &["add", rel]);
    }
    lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "있던 파일"]);
    // 묶음이 갈라진 커밋을 지금으로 옮긴다.
    lab.slots.git(&lab.slot(), &["branch", "-f", "main", "HEAD"]);
    let joined = reviewed_after(&lab, &[("tests/new_test.py", "def test_kept():\n    assert 2\n"), ("tests/next_test.py", "def test_renamed():\n    assert 4\n"), ("a/moved.py", "def test_moved():\n    assert 3\n")], &["tests/gone_test.py", "tests/old_test.py", "tests/renamed_test.py", "tests/moved_test.py", "a/unused.txt"]);
    assert!(joined.contains("  볼 곳: QA 라운드가 없음, 지운 시험 파일: tests/gone_test.py, tests/moved_test.py\n"), "{joined}");
}

/// PM 을 열고 Developer 가 `written` 을 쓰고 `removed` 를 지워 낸 뒤, 리뷰를 맡은 세션의 등록 출력.
fn reviewed_after(lab: &SessionLab, written: &[(&str, &str)], removed: &[&str]) -> String {
    lab.open_pm();
    let developer = lab.assigned("developer", "T-0001");
    for (rel, body) in written {
        lab.edit(&developer, &lab.slot().join(rel), body).ok();
    }
    let removed: Vec<String> = removed.iter().map(|rel| format!("'{}/{rel}'", lab.slot().display())).collect();
    lab.shell(&developer, &format!("pm session remove {}", removed.join(" "))).ok();
    lab.fill_round(&developer, DEVELOPER_ROUND, "한 일");
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '전체를 본다'")).ok();
    lab.join(&lab.launched())
}

/// 지운 시험 파일이 많으면 열 개까지 적고 나머지는 수로 적는다. 역할 카드가 밀려나지 않는다.
#[test]
fn many_deleted_test_files_are_counted() {
    let lab = SessionLab::new("review-many");
    lab.cluster(&["T-0001"]);
    lab.commit_board("티켓 하나");
    let names: Vec<String> = (10..22).map(|number| format!("tests/case_{number}.py")).collect();
    for (number, rel) in names.iter().enumerate() {
        write(&lab.slot().join(rel), &format!("def test_{number}():\n    assert {number}\n"));
        lab.slots.git(&lab.slot(), &["add", rel]);
    }
    lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "있던 파일"]);
    lab.slots.git(&lab.slot(), &["branch", "-f", "main", "HEAD"]);
    let removed: Vec<&str> = names.iter().map(String::as_str).collect();
    let joined = reviewed_after(&lab, &[("a/x.txt", "쿠폰\n")], &removed);
    assert!(joined.contains(&format!("지운 시험 파일: {} 외 2개\n", names[..10].join(", "))), "{joined}");
}

/// 첫 제출은 판정만 남긴다. 배운 점을 모두 대조해야 끝나고, 라운드에는 두 기록이 남는다.
#[test]
fn a_review_ends_with_the_comparison() {
    let (lab, reviewer, joined) = reviewing("claude", "review-stages");
    assert!(joined.contains("  시험 사본: ") && joined.contains("  볼 곳: 시험 파일의 변경이 없음, QA 라운드가 없음\n"), "{joined}");
    lab.write_review(&reviewer, REVIEW_ROUND, &[], &[]);
    let mails = lab.mails().len();
    lab.shell(&reviewer, "pm session submit").ok();
    assert_eq!((lab.mails().len(), lab.row("code-reviewer").work.len()), (mails, 1), "판정만으로는 PM 에게 가지 않는다");
    let path = lab.round(REVIEW_ROUND);
    let judged = std::fs::read_to_string(&path).unwrap();
    assert_eq!(judged.matches("<맞음|틀림>").count(), 2, "{judged}");
    let text = lab.shell(&reviewer, "pm session submit").exits(1);
    assert!(text.contains("02-code-reviewer.md 의 대조가 끝나지 않았다. 볼 구현 라운드: T-0001/01-developer.md"), "{text}");
    let halfway = lab.pm(Some(PM_SESSION), &["finish", "--cluster", CLUSTER, "--task", "main"]).exits(1);
    assert!(halfway.contains(&format!("- code-reviewer 의 일이 끝나지 않았다: {CLUSTER}. ")), "{halfway}");

    // 기록 줄을 지우고 판정을 바꿔도 앞 판정은 board 에 남아 있어 대조로 받는다.
    let answered: String = judged.replace("<맞음|틀림>, <까닭>", "맞음").lines().filter(|line| !line.starts_with("<!-- pm ")).map(|line| format!("{line}\n")).collect();
    lab.edit(&reviewer, &path, &answered).ok();
    lab.write_review(&reviewer, REVIEW_ROUND, &["F-001"], &[]);
    let changed = std::fs::read_to_string(&path).unwrap();
    lab.edit(&reviewer, &path, &format!("{changed}\n{}", &answered[answered.find("## 배운 점 대조").unwrap()..])).ok();
    let out = lab.shell(&reviewer, "pm session submit").ok();
    assert!(out.starts_with("판정: 반려, 필수 지적 1건\n제출: T-0001 → pm"), "{out}");
    let head = lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]).trim().to_string();
    let records = submit_records(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(records.iter().map(|record| (record.stage(), record.head())).collect::<Vec<_>>(), [(Some("verdict"), Some(head.as_str())), (Some("compare"), Some(head.as_str()))]);
    let inbox = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(inbox.contains("리뷰 제출. 판정 반려, 필수 지적 1건. 구현 라운드를 보기 전의 판정은 통과, 필수 지적 0건"), "{inbox}");
}

/// 받아들이지 않은 지적은 다음 리뷰에 까닭과 함께 나온다. 볼 구현 라운드가 새로 없는 리뷰는 한 번에 끝난다.
#[test]
fn a_review_without_new_rounds_ends_at_once() {
    let (lab, reviewer, _) = reviewing("claude", "review-again");
    lab.write_review(&reviewer, REVIEW_ROUND, &["F-001"], &[]);
    lab.submit_review(&reviewer);
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    decide_as(&lab, "T-0001", &form, "rejected");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("pm finish --cluster") && !shown.contains("멈춘 일"), "모두 받아들이지 않았으면 닫을 수 있다: {shown}");
    lab.shell(PM_SESSION, &format!("pm session assign code-reviewer {CLUSTER} '다시 본다'")).ok();
    let inbox = lab.shell(&reviewer, "pm session inbox").ok();
    assert!(inbox.contains("  받아들여지지 않은 지적: T-0001 F-001. 맞다\n") && !inbox.contains("판정을 낸 뒤에 보인다"), "{inbox}");
    lab.write_review(&reviewer, "T-0001/03-code-reviewer.md", &[], &[]);
    let out = lab.shell(&reviewer, "pm session submit").ok();
    assert!(out.starts_with("판정: 통과, 필수 지적 0건\n제출: T-0001 → pm"), "{out}");
}

/// 내지 않은 구현이나 커밋하지 않은 변경이 있으면 리뷰를 맡기지 않는다. 리뷰하는 동안 그 묶음의 구현도 맡기지 않는다.
#[test]
fn reviews_start_from_submitted_and_clean_work() {
    let (lab, session) = SessionLab::developing("claude", "review-early");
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
    let (lab, developer) = one_rejected("review-fix");
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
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

/// 앞 지적 하나가 풀리지 않았다고 쓴 반려 리뷰.
pub fn unresolved(lab: &SessionLab, reviewer: &str, round: &str, finding: &str) {
    lab.write_review(reviewer, round, &[], &[finding]);
    let path = lab.round(round);
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace("\"status\": \"resolved\"", "\"status\": \"unresolved\"").replace("- 없음\n", &format!("- {finding}\n")).replace("판정: 통과", "판정: 반려");
    lab.edit(reviewer, &path, &text).ok();
}

/// 받아들인 지적이 한 번 풀리지 않으면 다시 고치고, 두 번 이어 풀리지 않으면 새 설계와 그 리뷰를 거쳐 다시 고친다. 그 길로 종결까지 간다.
#[test]
fn a_finding_unsolved_twice_goes_back_to_design() {
    const REPEATED: &str = "같은 지적이 두 번 이어 풀리지 않았다: T-0001 F-001. 다시 설계하거나 티켓을 나눈다: `pm session assign architect T-0001 '<글>'`";
    let (lab, developer, reviewer) = accepted("review-repeat");

    let assign = "pm session assign developer T-0001 '지적을 고친다'";
    let fix = |ordinal: u32| {
        lab.shell(PM_SESSION, assign).ok();
        let path = lab.round(&format!("T-0001/{ordinal:02}-developer.md"));
        lab.edit(&developer, &path, &fixed(&std::fs::read_to_string(&path).unwrap())).ok();
        lab.shell(&developer, "pm session submit").ok();
        lab.assigned_review(CLUSTER);
    };
    let refused = |hint: &str| {
        let text = lab.shell(PM_SESSION, assign).exits(1);
        assert!(text.contains(hint), "{text}");
    };
    for (ordinal, repeated) in [(3, false), (5, true)] {
        fix(ordinal);
        unresolved(&lab, &reviewer, &format!("T-0001/{:02}-code-reviewer.md", ordinal + 1), "F-001");
        lab.submit_review(&reviewer);
        assert_eq!(lab.mails().last().unwrap().text.contains(REPEATED), repeated, "{:?}", lab.mails().last());
    }
    refused("T-0001 의 지적 F-001 이 두 번 이어 풀리지 않았다(06-code-reviewer.md). 설계를 다시 맡긴다: `pm session assign architect T-0001 '<글>'`");
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("설계 맡기기      T-0001 (지적 F-001 이 두 번 이어 풀리지 않음)") && !shown.contains("구현 맡기기"), "{shown}");

    let architect = lab.assigned("architect", "T-0001");
    let path = lab.round("T-0001/07-architect.md");
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &path, &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    lab.shell(&architect, "pm session submit").ok();
    refused("T-0001 의 설계(07-architect.md)를 아직 리뷰하지 않았다");
    // 코드는 아직 그대로라 설계의 리뷰가 앞 지적을 풀리지 않았다고 적을 수 있다. 다시 막지 않는다.
    lab.shell(PM_SESSION, "pm session assign code-reviewer T-0001 --design '설계를 본다'").ok();
    lab.shell(&reviewer, "pm session inbox").ok();
    unresolved(&lab, &reviewer, "T-0001/08-code-reviewer.md", "F-001");
    lab.shell(&reviewer, "pm session submit").ok();
    fix(9);
    lab.write_review(&reviewer, "T-0001/10-code-reviewer.md", &[], &["F-001"]);
    lab.submit_review(&reviewer);
    finish_as_shown(&lab, &["T-0001"]);
}

/// 확인 명령이 통과한 기록이 티켓에 있고, 그 뒤의 리뷰가 새 지적을 내도 고치기를 맡길 수 있다. 고칠 것은 새 지적뿐이다.
#[test]
fn a_new_finding_after_the_recorded_check_can_be_assigned() {
    let (lab, developer, _) = accepted("review-after-check");
    let judged = |ordinal: u32, findings: &[&str], resolved: &[&str]| {
        let reviewer = lab.assigned_review(CLUSTER);
        lab.write_review(&reviewer, &format!("T-0001/{ordinal:02}-code-reviewer.md"), findings, resolved);
        lab.submit_review(&reviewer);
        decide(&lab, "T-0001", &lab.shell(PM_SESSION, &format!("pm board review disposition-template --ticket T-0001 --ordinal {ordinal}")).ok());
    };
    let assign = || {
        lab.shell(PM_SESSION, "pm session assign developer T-0001 '지적을 고친다'").ok();
        lab.shell(&developer, "pm session inbox").ok();
    };
    assign();
    let path = lab.round("T-0001/03-developer.md");
    lab.edit(&developer, &path, &fixed(&std::fs::read_to_string(&path).unwrap())).ok();
    lab.shell(&developer, "pm session submit").ok();
    lab.shell(PM_SESSION, &format!("pm board review resolve --cluster {CLUSTER} --task main")).exits(0);
    judged(4, &["F-002"], &["F-001"]);
    assert!(lab.shell(PM_SESSION, "pm session").ok().contains("받아들인 지적 1건"));
    assign();
    let form = std::fs::read_to_string(lab.round("T-0001/05-developer.md")).unwrap();
    assert!(form.contains("\"F-002\"") && !form.contains("\"F-001\""), "{form}");
}

/// PM 이 지적을 모두 받아들이고 티켓에 적는다.
pub fn decide(lab: &SessionLab, id: &str, form: &str) {
    decide_as(lab, id, form, "accepted");
}

pub fn decide_as(lab: &SessionLab, id: &str, form: &str, decision: &str) {
    let block = &form[form.find("```").unwrap()..=form.rfind("```").unwrap() + 2];
    let accepted: String = block.lines().map(|line| if line.contains("\"decision\"") { format!("{}\n", replaced(line, decision)) } else { format!("{line}\n") }).collect();
    let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n{accepted}")).unwrap();
}

/// `"decision": "<…>"` 의 자리에 PM 의 판단을 적는다.
fn replaced(line: &str, decision: &str) -> String {
    let start = line.find("\"decision\"").unwrap();
    let open = start + line[start..].find('<').unwrap();
    let close = open + line[open..].find('>').unwrap();
    format!("{}{decision}{}", &line[..open], &line[close + 1..]).replace("\"reason\":\"\"", "\"reason\":\"맞다\"").replace("\"scope\":\"\"", if decision == "accepted" { "\"scope\":\"a/x.txt\"" } else { "\"scope\":\"\"" })
}

/// 확인 행을 채운 수정 라운드.
pub fn fixed(round: &str) -> String {
    let filled = round
        .replace("<true|false>", "true")
        .replace("<충족 근거>", "다시 했다")
        .replace(LESSON_BLANK, "없음")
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

/// `pm session` 이 보인 명령 가운데 `start` 로 시작하는 것.
pub fn shown_command(lab: &SessionLab, start: &str) -> String {
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let command = shown.split('`').skip(1).step_by(2).find(|command| command.starts_with(start));
    command.unwrap_or_else(|| panic!("`{start}` 가 없다\n{shown}")).replace("<글>", "전체를 본다").replace("<까닭>", "쿠폰 칸이 필요하다")
}

/// PM 이 직접 고치는 티켓이 섞인 묶음은 보인 명령대로 리뷰와 종결까지 간다. 라운드는 맡기는 티켓에만 열린다.
#[test]
fn a_cluster_with_a_pm_direct_ticket_is_reviewed() {
    let lab = SessionLab::new("review-direct");
    lab.ticket("T-0002", "pm-direct", "n/a");
    lab.commit_board("tier");
    lab.open_pm();
    let session = lab.assigned("developer", "T-0001");
    lab.edit(&session, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    lab.fill_round(&session, "T-0001/01-developer.md", "한 일");
    lab.shell(&session, "pm session submit").ok();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("구현 1건이 모두 제출됨"), "{shown}");
    let command = shown_command(&lab, "pm session assign code-reviewer");
    let out = lab.shell(PM_SESSION, &command).ok();
    assert!(out.contains("(티켓 1건, ") && !lab.round("T-0002/01-code-reviewer.md").exists(), "{out}");
    let reviewer = lab.launches().pop().unwrap().session;
    lab.join(&reviewer);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.submit_review(&reviewer);
    finish_as_shown(&lab, &["T-0001", "T-0002"]);
    // 끝난 티켓을 다시 맡기는 길은 잡기가 아니라 되돌리기다.
    let refused = lab.shell(PM_SESSION, "pm session assign developer T-0001 '글'").exits(1);
    assert!(refused.contains("pm board reopen T-0001 --reason") && !refused.contains("pm board claim T-0001"), "{refused}");
}

/// 남은 지적이 있는 티켓을 pm-direct 로 바꿔도 종결로 보내지 않는다. 지적을 정하고, 고치기로 한 것이면 되돌려 맡기는 명령을 보인다.
#[test]
fn a_pm_direct_ticket_with_open_findings_is_not_ready() {
    let (lab, _) = one_rejected("review-direct-open");
    lab.shell(PM_SESSION, "pm board edit T-0001 --tier pm-direct").ok();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("disposition-template --ticket T-0001") && !shown.contains("pm finish"), "{shown}");
    decide(&lab, "T-0001", &lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok());
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("`pm board edit T-0001 --tier normal`") && !shown.contains("pm finish"), "{shown}");
    lab.shell(PM_SESSION, "pm board edit T-0001 --tier normal").ok();
    assert!(lab.shell(PM_SESSION, "pm session").ok().contains("`pm session assign developer T-0001 '<글>'`"));
}

/// 묶음이 모두 PM 이 직접 고치는 티켓이면 종결로 이어진다. 낸 것이 없으면 리뷰를 맡길 수 없고, 낸 뒤에는 원하면 맡긴다.
#[test]
fn a_cluster_of_pm_direct_tickets_goes_to_the_close() {
    let lab = SessionLab::new("review-all-direct");
    for id in ["T-0001", "T-0002"] {
        lab.ticket(id, "pm-direct", "n/a");
    }
    lab.commit_board("tier");
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.slot().join("a/x.txt"), "PM 이 고침\n").ok();
    let review = format!("pm session assign code-reviewer {CLUSTER} '글'");
    let refused = lab.shell(PM_SESSION, &review).exits(1);
    assert!(refused.contains("T-0002 에 낸 것이 없다. 고친 것을 낸다: `pm session submit T-0002 '<글>'`"), "{refused}");
    lab.shell(PM_SESSION, "pm session submit T-0001 T-0002 'PM 이 고침'").ok();
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    assert!(shown.contains("PM 이 직접 고치는 티켓뿐이다") && !shown.contains("리뷰가 끝났고") && !shown.contains("pm session assign"), "{shown}");
    let reviewer = lab.assigned_review(CLUSTER);
    for ticket in ["T-0001", "T-0002"] {
        lab.write_review(&reviewer, &format!("{ticket}/01-code-reviewer.md"), &[], &[]);
    }
    lab.shell(&reviewer, "pm session submit").ok();
    lab.shell(PM_SESSION, "pm session inbox").ok();
    finish_as_shown(&lab, &["T-0001", "T-0002"]);
}

/// 완료 조건을 채우고 보인 종결 명령을 부른다. 그 출력이다.
pub fn finish_as_shown(lab: &SessionLab, ids: &[&str]) -> String {
    lab.open_integration();
    for id in ids {
        let path = lab.board().join(format!("tickets/claimed/{id}-x.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("- [ ] 구현", "- [x] 구현")).unwrap();
    }
    let command = shown_command(lab, "pm finish --cluster");
    let out = lab.shell(PM_SESSION, &command).exits(0);
    for id in ids {
        assert!(lab.board().join(format!("tickets/done/{id}-x.md")).exists(), "{id}");
    }
    out
}

/// 읽을 수 없는 판정 블록이면 리뷰를 맡기지 않고 까닭을 말한다. 맡긴 뒤에 그렇게 되면 리뷰어는 까닭 줄과 함께 나머지를 모두 받는다.
#[test]
fn an_unreadable_disposition_never_stops_the_reviewer() {
    let (lab, reviewer, _) = reviewing("claude", "review-broken");
    lab.write_review(&reviewer, REVIEW_ROUND, &["F-001"], &[]);
    lab.submit_review(&reviewer);
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    let ticket = lab.board().join("tickets/claimed/T-0001-x.md");
    let bare = std::fs::read_to_string(&ticket).unwrap();
    decide_as(&lab, "T-0001", &form, "rejected");
    let good = std::fs::read_to_string(&ticket).unwrap();
    let start = good.rfind("\"version\"").unwrap();
    let wrong_field = format!("{}{}", &good[..start], good[start..].replace("\"scope\":\"\"", "\"scope\":\"a/x.txt\""));
    let broken_json = format!("{}{}", &good[..start], good[start..].replacen("\"version\"", "\"version", 1));
    assert!(bare.len() < good.len() && wrong_field != good && broken_json != good);
    let assign = format!("pm session assign code-reviewer {CLUSTER} '다시 본다'");
    for text in [&wrong_field, &broken_json] {
        std::fs::write(&ticket, text).unwrap();
        let before = (lab.mails().len(), lab.round("T-0001/03-code-reviewer.md").exists());
        let refused = lab.shell(PM_SESSION, &assign).exits(1);
        assert!(refused.contains("T-0001 의 판정을 읽을 수 없다") && !refused.contains("엔진 오류"), "{refused}");
        assert_eq!((lab.mails().len(), lab.round("T-0001/03-code-reviewer.md").exists()), before);
    }
    std::fs::write(&ticket, &good).unwrap();
    lab.shell(PM_SESSION, &assign).ok();
    for (text, how) in [(&wrong_field, "pm session inbox"), (&broken_json, "pm session join code-reviewer --task main")] {
        std::fs::write(&ticket, text).unwrap();
        let shown = lab.shell(&reviewer, how).ok();
        assert!(shown.contains("  받아들여지지 않은 지적: T-0001 의 판정을 읽을 수 없다(") && shown.contains("PM 에게 알린다"), "{shown}");
        assert!(shown.contains("  범위: git -C ") && shown.contains("=== .project_manager/board/tickets/rounds/T-0001/03-code-reviewer.md"), "{shown}");
    }
}

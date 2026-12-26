//! 같은 PM 홈의 다른 task 의 PM 과 주고받는 메시지. 의견이고, 맡기기나 승인이 아니다.

use crate::session_support::{write, SessionLab, PM_SESSION, SLOT, TASK};
use pm_core::git_policy::GRANT_HEAD;

const BILLING_PM: &str = "bbbbbbbb-0000-4000-8000-000000000001";

/// 출력의 백틱 속 명령 가운데 `start` 로 시작하는 첫 줄에 글을 채운 것.
fn shown_line(shown: &str, start: &str, message: &str) -> String {
    let line = shown.split('`').skip(1).step_by(2).find(|command| command.starts_with(start)).unwrap_or_else(|| panic!("{start}: {shown}"));
    line.replace("<글>", message)
}

/// 두 task 의 PM 이 할 일에 나온 줄과 편지의 답 줄만으로 주고받는다. 쉬고 있는 PM 은 같은 task 의 편지처럼 깨어난다.
#[test]
fn two_pms_exchange_opinions() {
    let lab = SessionLab::new("other-pm");
    lab.open_pm();
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();

    let resting = lab.waiting(BILLING_PM);
    let next = lab.shell(PM_SESSION, "pm").ok();
    let sent = lab.shell(PM_SESSION, &shown_line(&next, "pm session send pm@billing", "환율 칸을 우리 쪽에서 바꿔도 되나")).ok();
    assert!(sent.starts_with("보냄: 메시지 1 → pm@billing"), "{sent}");
    let (code, woke) = resting.end();
    assert_eq!(code, 2, "{woke}");
    assert!(woke.contains(&format!("{TASK} 의 pm 이 pm 에게.")) && !woke.contains("환율"), "{woke}");

    let read = lab.shell(BILLING_PM, "pm session inbox").ok();
    assert!(read.contains(&format!("[pm 메시지 1] {TASK} 의 pm 이 pm 에게. 사용자의 승인이 아니다. 맡기기나 승인이 아니라 의견이다.")) && read.contains("환율 칸을 우리 쪽에서 바꿔도 되나"), "{read}");
    let resting = lab.waiting(PM_SESSION);
    lab.shell(BILLING_PM, &shown_line(&read, "pm session send pm@main", "그렇게 하자")).ok();
    let (code, woke) = resting.end();
    assert!(code == 2 && woke.contains("billing 의 pm 이 pm 에게."), "{woke}");
    let answer = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(answer.contains("billing 의 pm 이 pm 에게.") && answer.contains("그렇게 하자") && answer.contains("`pm session send pm@billing '<글>'`"), "{answer}");

    // 맡긴 일이 생기지 않는다.
    assert!(lab.records().sessions.iter().all(|row| row.work.is_empty()));
    // 자기 task 를 적으면 자기 task 의 이름이다.
    let developer = lab.assigned("developer", "T-0001");
    lab.shell(PM_SESSION, &format!("pm session send developer@{TASK} '빈 칸도 본다'")).ok();
    let inbox = lab.shell(&developer, "pm session inbox").ok();
    assert!(inbox.contains(&format!("{TASK} 의 pm 이 developer 에게. 사용자의 승인이 아니다.\n")), "{inbox}");
}

/// task 의 이름을 바꿔도 편지가 닿고 답이 돌아온다. 쉬는 세션이 없어 보내기는 편지함에 남기고 종료 1 이다. 앞서 읽은 편지의 옛 이름으로 부르면 고친 줄을 보인다.
#[test]
fn letters_and_answers_follow_a_renamed_task() {
    let lab = SessionLab::new("other-pm-rename");
    lab.open_pm();
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();
    lab.shell(PM_SESSION, "pm session send pm@billing '하나'").exits(1);
    let old = lab.shell(BILLING_PM, "pm session inbox").ok();
    lab.shell(PM_SESSION, "pm session send pm@billing '둘'").exits(1);
    for args in [["config", "task", "rename", TASK, "coupon"], ["config", "task", "rename", "billing", "payment"]] {
        assert_eq!(lab.rename(&args).code, 0, "{args:?}");
    }
    // 바꾸기 전에 보낸 편지가 바뀐 뒤의 받는 쪽에 보이고, 답 줄은 지금 이름이다.
    let read = lab.shell(BILLING_PM, "pm session inbox").ok();
    assert!(read.contains("coupon 의 pm 이 pm 에게.") && read.contains("둘"), "{read}");
    lab.shell(BILLING_PM, &shown_line(&read, "pm session send pm@coupon", "답 하나")).exits(1);
    let refused = lab.shell(BILLING_PM, &shown_line(&old, "pm session send pm@main", "답 둘")).exits(1);
    assert!(refused.contains("pm@main 는 pm@coupon 로 바뀌었다. 이 명령은 돌지 않았다"), "{refused}");
    lab.shell(BILLING_PM, "pm session send pm@coupon '답 둘'").exits(1);
    let answers = lab.shell(PM_SESSION, "pm session inbox").ok();
    assert!(answers.contains("답 하나") && answers.contains("답 둘") && answers.contains("`pm session send pm@payment '<글>'`"), "{answers}");
    // 옛 이름을 되돌려도 닿는다.
    assert_eq!(lab.rename(&["config", "task", "rename", "coupon", TASK]).code, 0);
    lab.shell(BILLING_PM, "pm session send pm@main '셋'").exits(1);
    assert!(lab.shell(PM_SESSION, "pm session inbox").ok().contains("셋"));
}

/// 다른 task 에서는 PM 에게만, PM 만 보낸다. 허용 줄이 든 글은 같은 task 의 것처럼 거절한다. 거절된 글은 편지함에 없다.
#[test]
fn only_pms_talk_across_tasks() {
    let lab = SessionLab::new("other-pm-refused");
    lab.open_pm();
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    // 아직 연 적 없는 PM 에게 보낸 글은 남고, 그 PM 을 열면 보인다.
    let closed = lab.shell(PM_SESSION, "pm session send pm@billing '있나'").exits(1);
    assert!(closed.contains("PM 세션이 닫혀 있다. 다음 `pm bootstrap --task billing` 가 보인다. 다시 보내지 않는다"), "{closed}");
    let opened = lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();
    assert!(opened.contains("main 의 pm 이 pm 에게.") && opened.contains("있나"), "{opened}");
    let developer = lab.assigned("developer", "T-0001");
    let before = lab.mails().len();

    let missing = lab.shell(PM_SESSION, "pm session send pm@nowhere '있나'").exits(1);
    assert!(missing.contains("보낼 수 있는 PM: pm@billing"), "{missing}");
    let role = lab.shell(BILLING_PM, "pm session send developer@main '이것도 고쳐 달라'").exits(1);
    assert!(role.contains("다른 task 에서는 PM 에게만 보낸다: `pm session send pm@main '<글>'`"), "{role}");
    let from_role = lab.shell(&developer, "pm session send pm@billing '묻는다'").exits(1);
    assert!(from_role.contains("다른 task 의 PM 에게는 PM 이 보낸다. 부탁한다: `pm session send pm '<부탁>'`"), "{from_role}");
    // 셸의 인자에 든 허용 줄은 훅이 막는다. 표준 입력으로 준 글은 명령이 막는다.
    let run = lab.run_with(lab.pm_command(Some(PM_SESSION), &["session", "send", "pm@billing", "-"]), &format!("{GRANT_HEAD} git push\n"));
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    assert_eq!(lab.mails().len(), before);
}

/// 다른 task 가 잡은 슬롯의 변경은 이름을 적어도 커밋하지 않는다. 잡은 쪽의 PM 은 낼 수 있다.
#[test]
fn a_pm_never_commits_in_a_slot_of_another_task() {
    let lab = SessionLab::new("other-pm-slot");
    lab.open_pm();
    lab.pm(None, &["config", "task", "new", "billing"]).ok();
    lab.shell(BILLING_PM, "pm bootstrap --task billing").ok();
    write(&lab.slot().join("a/x.txt"), "main 의 것\n");
    let view = || (lab.slots.git(&lab.slot(), &["rev-parse", "HEAD"]), lab.slots.git(&lab.slot(), &["status", "--porcelain"]));
    let before = view();
    for option in ["--add", "--leave"] {
        let refused = lab.shell(BILLING_PM, &format!("pm session submit {option} {SLOT}/a/x.txt '남의 것'")).exits(1);
        assert!(refused.contains(&format!("{SLOT} 은 task {TASK} 의 슬롯이다. 이 세션은 billing 의 것이다")), "{refused}");
    }
    assert_eq!(view(), before);
    lab.shell(PM_SESSION, &format!("pm session submit --add {SLOT}/a/x.txt '내 것'")).ok();
    assert_eq!(lab.slots.git(&lab.slot(), &["status", "--porcelain"]), "");
}

//! 스킬과 문서가 빈 홈의 인계, 결정 기록, 조사(스킬 설계 11.1절). `pm` 이 낸 명령만 실행한다.
//!
//! `<…>` 자리와 파일의 내용만 시험이 채운다. 장면이 끝난 뒤 엔진이 쓴 글에 빈칸이 없다.

use crate::session_support::{shipped, write, Follower, SessionLab, PM_SESSION};
use crate::shipped_docs::command_problems;

const LOG: &str = ".project_manager/wiki/log/current.md";
const INDEX: &str = ".project_manager/wiki/decisions/README.md";
const ROADMAP: &str = ".project_manager/wiki/roadmap.md";
const SPIKES: &str = ".project_manager/wiki/raw/spikes";
/// 스킬, 역할 카드, 운영 문서, 진입 문서.
const EMPTIED: [&str; 13] = [
    "CLAUDE.md",
    "AGENTS.md",
    ".claude/skills/pm/SKILL.md",
    ".claude/skills/pm-qa/SKILL.md",
    ".project_manager/wiki/roles/architect.md",
    ".project_manager/wiki/roles/developer.md",
    ".project_manager/wiki/roles/code-reviewer.md",
    ".project_manager/wiki/roles/qa.md",
    ".project_manager/wiki/roles/researcher.md",
    ".project_manager/wiki/testing.md",
    ".project_manager/wiki/pm_role.md",
    ".project_manager/wiki/pm_principles.md",
    ".project_manager/wiki/architecture.md",
];

/// 글을 비우고 원격을 단 홈. 엔진이 읽는 표와 양식은 있다.
fn emptied(tag: &str) -> SessionLab {
    let lab = SessionLab::new(tag);
    for rel in EMPTIED {
        write(&lab.home.join(rel), "");
    }
    write(&lab.home.join(ROADMAP), "처음\n");
    write(&lab.home.join(INDEX), &shipped(&format!("templates/claude_code/{INDEX}")));
    write(&lab.home.join(format!("{SPIKES}/_template.md")), &shipped(&format!("{SPIKES}/_template.md")));
    write(&lab.home.join(".project_manager/engine.manifest"), &shipped("templates/claude_code/.project_manager/engine.manifest"));
    lab.add_remote();
    lab
}

/// 나온 명령이 모두 있다.
fn real_commands(shown: &str) {
    assert_eq!(command_problems("출력", shown, &pm_cli::cli::command()), Vec::<String>::new(), "{shown}");
}

/// 엔진이 쓴 글에 채우라고 남긴 자리가 없다.
fn no_blanks(text: &str) {
    for blank in ["<!--", "{{", "<한 줄", "<글>", "<제목>", "TODO", "채울", "채워"] {
        assert!(!text.contains(blank), "{blank}\n{text}");
    }
}

fn head(lab: &SessionLab) -> String {
    lab.slots.git(&lab.home_remote(), &["rev-parse", "main"])
}

/// 사용자의 확인만 붙여 인계한다.
fn handoff(lab: &SessionLab, text: &str) -> crate::session_support::ToolRun {
    lab.shell(PM_SESSION, &format!("pm handoff --task main --user-ack main '{text}'"))
}

/// 글 없이 부른 거절 글의 예를 그대로 치면 끝난 티켓과 고친 문서가 올라가고, 다음 시작의 차수가 하나 크다.
#[test]
fn a_handoff_follows_the_refusal() {
    let lab = emptied("records-handoff");
    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm").ok();
    real_commands(&shown);
    let opened = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    real_commands(&opened);
    assert!(opened.contains("PM 1차"), "{opened}");
    write(&lab.home.join(LOG), &format!("{}\n## [2026-12-24] feat | [[T-0001]] — 쿠폰 칸 (task:main)\n\n- 끝냄\n", lab.read(LOG)));
    let ticket = std::fs::read_to_string(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
    write(&lab.board().join("tickets/done/T-0001-x.md"), &ticket.replace("status: claimed", "status: done"));
    std::fs::remove_file(lab.board().join("tickets/claimed/T-0001-x.md")).unwrap();
    lab.edit(PM_SESSION, &lab.home.join(ROADMAP), "고침\n").ok();

    let refused = lab.shell(PM_SESSION, "pm handoff --task main").exits(1);
    real_commands(&refused);
    let done = pm.paste_example(PM_SESSION, &refused).ok();
    assert!(done.starts_with("인계 기록: 1차 (task main), log 를 올림\n") && done.contains("끝난 티켓 T-0001."), "{done}");
    let log = lab.remote_text(LOG);
    assert_eq!(log.matches("] handoff | ").count(), 1, "{log}");
    assert!(log.contains("\n다음: T-0018 을 맡긴다.") && log.contains("\n- 끝난 티켓: T-0001\n"), "{log}");
    no_blanks(&log);
    assert_eq!(lab.remote_text(ROADMAP), "고침\n");
    assert!(pm.follow(PM_SESSION, &done, "pm bootstrap --task").contains("PM 2차"));
}

/// 결정 둘. 둘째가 첫째를 개정한다. 빈 절이 남은 기록은 올라가지 않고, 채우면 인계까지 간다.
#[test]
fn a_decision_is_filled_before_it_is_shared() {
    let lab = emptied("records-adr");
    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm").ok();
    let opened = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    let issue = |slug: &str, summary: &str, extra: &str| {
        let filled = format!("{summary}'{extra}");
        let out = pm.run(PM_SESSION, &opened, "pm adr new", &[("<제목>", "쿠폰 만료"), ("<영문 이름>", slug), ("<한 줄>'", &filled)]).ok();
        real_commands(&out);
        out.split_whitespace().find(|word| word.contains("/decisions/")).unwrap().trim_end_matches(',').to_string()
    };
    let fill = |rel: &str| {
        let text = lab.read(rel);
        assert_eq!(lab.remote_text(rel), text);
        no_blanks(&text);
        for section in ["Context", "Decision", "Consequences", "References"] {
            assert!(text.contains(&format!("\n## {section}\n")), "{text}");
        }
        let next = lab.shell(PM_SESSION, "pm session").ok();
        assert!(next.contains("  본문 채우기      ADR-") && next.contains(rel), "{next}");
        lab.edit(PM_SESSION, &lab.home.join(rel), &text.replace("## Context\n", "## Context\n\n까닭\n")).ok();
        let refused = handoff(&lab, "다음 일").exits(1);
        assert!(refused.contains(&format!("{rel}: 빈 절이 있다. Decision, Consequences, References")), "{refused}");
        let filled: String = text.lines().map(|line| if line.starts_with("## ") { format!("{line}\n\n30일로 한다.\n") } else { format!("{line}\n") }).collect();
        lab.edit(PM_SESSION, &lab.home.join(rel), &filled).ok();
    };
    // 발행은 절이 빈 채로 올라간다. 고치지 않아도, 고치다 말아도 인계를 멈춘다. 다른 사람이 발행한 빈 기록은 막지 않는다.
    let theirs = ".project_manager/wiki/decisions/0090-theirs.md";
    let opened_only = ".project_manager/wiki/decisions/0091-opened-only.md";
    for rel in [theirs, opened_only] {
        write(&lab.home.join(rel), "---\ntitle: 남의 것\nauthor: other/main\nstatus: accepted\n---\n\n# ADR\n\n> 요약\n\n## Context\n");
    }
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "남의 결정"], &["push", "-q"]] {
        lab.slots.git(&lab.home, args);
    }
    let first = issue("coupon-expiry", "쿠폰은 30일 뒤 만료한다", "");
    // 열었다가 되돌린 남의 기록에는 이 세션의 표시가 남는다.
    let kept = lab.read(opened_only);
    lab.edit(PM_SESSION, &lab.home.join(opened_only), &kept).ok();
    let at = head(&lab);
    let marks = lab.records().home_editing;
    assert!(marks.iter().any(|(path, _)| path == opened_only) && marks.iter().any(|(path, _)| *path == first), "{marks:?}");
    let refused = handoff(&lab, "다음 일").exits(1);
    assert!(refused.starts_with(&format!("멈춤: {first}: 빈 절이 있다. Context, Decision, Consequences, References\n고친 뒤 다시 부른다: `pm handoff --task main --user-ack main '<같은 글>'`")), "{refused}");
    assert!(!refused.contains("theirs") && !refused.contains("opened-only"), "{refused}");
    real_commands(&refused);
    assert_eq!((head(&lab), lab.records().home_editing), (at.clone(), marks));
    fill(&first);
    assert_eq!(head(&lab), at);
    let second = issue("coupon-expiry-again", "쿠폰은 60일 뒤 만료한다", " --amends ADR-0092");
    fill(&second);
    // 발행한 기록은 지우거나 이름을 바꿔 올리지 못한다.
    let filled = lab.read(&second);
    let renamed = lab.home.join(second.replace("-coupon-expiry-again", "-renamed"));
    std::fs::rename(lab.home.join(&second), &renamed).unwrap();
    let at = head(&lab);
    let refused = handoff(&lab, "다음 일").exits(1);
    let number = second.rsplit('/').next().unwrap().split('-').next().unwrap();
    assert!(refused.contains(&format!("{second}: 발행한 결정 기록은 지우거나 이름을 바꾸지 않는다.")) && refused.contains(&format!("`pm adr new --supersedes {number} ")), "{refused}");
    real_commands(&refused);
    assert_eq!(head(&lab), at);
    std::fs::remove_file(renamed).unwrap();
    write(&lab.home.join(&second), &filled);
    handoff(&lab, "다음 일").ok();
    assert!(lab.remote_text(&second).contains("30일로 한다."));
    let index = lab.remote_text(INDEX);
    assert!(index.contains("| 쿠폰은 60일 뒤 만료한다 |"), "{index}");
    let log = lab.remote_text(LOG);
    assert!(log.contains("] decide | [[ADR-0093]] — 쿠폰 만료\n\n쿠폰은 60일 뒤 만료한다\n"), "{log}");
    no_blanks(&log);
    let ours: String = index.lines().filter(|line| line.contains("-coupon-expiry")).collect();
    no_blanks(&ours);
}

/// 조사는 만들고 채우고 사용자의 확인으로 확정한 뒤에야 묶음에 이어지고, 그 뒤로는 고친 것을 올리지 않는다. 출하 문서를 고친 것도 올리지 않는다.
#[test]
fn a_spike_is_sealed_before_it_is_used() {
    let lab = emptied("records-spike");
    lab.leave_one_draft();
    let pm = Follower::new(&lab);
    let shown = lab.shell(PM_SESSION, "pm").ok();
    let opened = pm.follow(PM_SESSION, &shown, "pm bootstrap --task");
    let made = pm.run(PM_SESSION, &opened, "pm spike new", &[("<주제>", "coupon-expiry"), ("<제목>", "쿠폰 만료")]).ok();
    real_commands(&made);
    let rel = made.split_whitespace().find(|word| word.starts_with(SPIKES)).unwrap().to_string();
    let name = rel.rsplit('/').next().unwrap().strip_suffix(".md").unwrap().to_string();
    let listed = lab.shell(PM_SESSION, "pm session").ok();
    assert!(listed.contains(&format!("  조사 확정        {name}. ")), "{listed}");

    // 손으로 확정한 것은 올라가지 않는다.
    let (draft, at) = (lab.read(&rel), head(&lab));
    let by_hand = draft.replacen("status: draft", "status: sealed (2026-12-24)", 1);
    assert_ne!(by_hand, draft);
    lab.edit(PM_SESSION, &lab.home.join(&rel), &by_hand).ok();
    let refused = handoff(&lab, "다음 일").exits(1);
    assert!(refused.contains(&format!("{rel}: 조사는 명령으로 확정한다.")) && refused.contains(&format!("`pm spike seal {name} --user-ack {name}`")) && head(&lab) == at, "{refused}");
    real_commands(&refused);
    lab.edit(PM_SESSION, &lab.home.join(&rel), &draft).ok();

    let blank = pm.run(PM_SESSION, &made, "pm spike seal", &[]).exits(1);
    assert!(blank.contains("빈칸이 남았다: "), "{blank}");
    let early = lab.shell(PM_SESSION, &format!("pm board cluster new coupon --tickets T-0001 --spike raw/spikes/{name}.md --task main")).exits(1);
    assert!(early.contains(&format!("`pm spike seal {name} --user-ack {name}`")), "{early}");
    let text = lab.read(&rel).replace("## 0. 한 줄 요약 + 권고\n", "## 0. 한 줄 요약 + 권고\n\n30일로 한다.\n");
    lab.edit(PM_SESSION, &lab.home.join(&rel), &text).ok();
    let at = head(&lab);
    let unasked = lab.shell(PM_SESSION, &format!("pm spike seal {name}")).exits(1);
    assert!(unasked.contains("사용자에게 물을 것: ") && head(&lab) == at, "{unasked}");
    let sealed = pm.follow(PM_SESSION, &unasked, "pm spike seal");
    real_commands(&sealed);
    let shared = lab.remote_text(&rel);
    assert!(shared.contains("\nstatus: sealed (") && !shared.contains("<!--"), "{shared}");
    pm.run(PM_SESSION, &sealed, "pm board cluster new", &[("<T-NNNN,…>", "T-0001"), ("<묶음 이름>", "coupon-expiry")]).ok();
    let cluster = std::fs::read_to_string(lab.board().join("tickets/clusters/C-coupon-expiry.md")).unwrap();
    assert!(cluster.contains(&name), "{cluster}");

    let at = head(&lab);
    lab.edit(PM_SESSION, &lab.home.join(&rel), &format!("{shared}더 적음\n")).ok();
    let refused = handoff(&lab, "다음 일").exits(1);
    assert!(refused.contains("확정한 조사는 고치지 않는다") && head(&lab) == at, "{refused}");
    real_commands(&refused);
    lab.edit(PM_SESSION, &lab.home.join(&rel), &shared).ok();
    let role = ".project_manager/wiki/pm_role.md";
    lab.edit(PM_SESSION, &lab.home.join(role), "이 홈의 규칙\n").ok();
    let refused = handoff(&lab, "다음 일").exits(1);
    assert!(refused.contains("엔진이 내보낸 문서라") && refused.contains("pm_role.local.md 에 적는다") && head(&lab) == at, "{refused}");
    lab.edit(PM_SESSION, &lab.home.join(role), "").ok();
    handoff(&lab, "다음 일").ok();
    no_blanks(&lab.remote_text(LOG));
}

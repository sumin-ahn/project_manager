//! `pm spike new|seal` 시험(스킬 설계 3.7절).

use crate::logadr_support::{LHome, LOG_HEADER};
use crate::session_support::{shipped, write, SessionLab, PM_SESSION};

const SPIKES: &str = ".project_manager/wiki/raw/spikes";
/// 시험 시계의 날짜.
const TODAY: &str = "2026-12-11";

fn home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.write(&format!("{SPIKES}/_template.md"), &shipped(&format!("{SPIKES}/_template.md")));
    h.commit("template");
    h
}

fn spike(name: &str) -> String {
    format!("{SPIKES}/{name}.md")
}

/// 첫 절을 채운다.
fn fill(h: &LHome, name: &str) {
    let text = h.read(&spike(name));
    h.write(&spike(name), &text.replace("## 0. 한 줄 요약 + 권고\n", "## 0. 한 줄 요약 + 권고\n\n30일로 한다.\n"));
}

/// 만들고, 같은 주제를 다시 부르면 쓰던 것을 보이고, 채워서 확정하면 원격에 있다. 확정한 날의 같은 주제는 다른 파일이다.
#[test]
fn a_spike_goes_from_new_to_sealed() {
    let h = home("spike-cycle");
    h.with_remote();
    let name = format!("coupon-expiry-{TODAY}");
    let run = h.ok(&["spike", "new", "coupon-expiry", "쿠폰: 만료 기준"]);
    let seal = format!("사용자가 확인하면: `pm spike seal {name} --user-ack {name}`");
    assert_eq!(run.out, format!("조사 문서: {} (draft)\n나누기: `pm session submit '<제목>'`\n{seal}\n", spike(&name)));
    let text = h.read(&spike(&name));
    assert!(text.starts_with(&format!("---\ntitle: '쿠폰: 만료 기준'\ncreated: {TODAY}\n")) && text.contains("\nstatus: draft\n"), "{text}");
    let again = h.ok(&["spike", "new", "coupon-expiry", "다른 제목"]);
    assert!(again.out.starts_with(&format!("쓰던 조사: {} (draft). 새로 만들지 않았다\n", spike(&name))), "{}", again.out);
    assert_eq!(h.read(&spike(&name)), text, "있는 파일을 덮지 않는다");

    let refused = h.run(&["spike", "seal", &name]);
    assert_eq!((refused.code, refused.out.as_str()), (1, ""), "{refused:?}");
    assert_eq!(refused.err, "멈춤: 빈칸이 남았다: 0. 한 줄 요약 + 권고. 뜻이 있는 글이면 백틱으로 감싼다\n");
    fill(&h, &name);
    // 터미널에서는 확인을 묻지 않는다. 경로로 불러도 같은 조사다.
    let run = h.ok(&["spike", "seal", &spike(&name)]);
    assert!(run.out.starts_with(&format!("확정: {}, PM 홈에 올림\n  지운 절          1. 배경 / 현황, 2. 옵션 비교 + 권고, 3. 설계 상세, 4. ADR 후보, 5. ticket 분할안, 6. 위험 / 열린 질문, 7. 결정 · 후속\n", spike(&name))), "{}", run.out);
    assert!(run.out.contains(&format!("--related {name}`")) && run.out.contains(&format!("--spike raw/spikes/{name}.md --task <task>`")), "{}", run.out);
    let sealed = h.read(&spike(&name));
    assert!(sealed.contains(&format!("\nstatus: sealed ({TODAY})\n")) && !sealed.contains("<!--"), "{sealed}");
    assert_eq!(h.on_remote(&spike(&name)), sealed);
    let done = h.ok(&["spike", "seal", &name]);
    assert!(done.out.starts_with("이미 확정한 조사다: "), "{}", done.out);

    let second = h.ok(&["spike", "new", "coupon-expiry", "다시"]);
    assert!(second.out.starts_with(&format!("조사 문서: {} (draft)\n", spike(&format!("{name}-2")))), "{}", second.out);
    assert_eq!(h.read(&spike(&name)), sealed);
}

/// 쓸 수 없는 주제, 없는 양식, 없는 이름, 머리말 없는 글, 닿지 못하는 원격은 1 이고 파일이 그대로다.
#[test]
fn refusals_leave_the_files_alone() {
    let h = home("spike-refuse");
    let before = h.documents();
    for topic in ["Coupon", "a b", "../x", ""] {
        let run = h.run(&["spike", "new", topic, "제목"]);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{topic:?}: {run:?}");
        assert!(run.err.starts_with("멈춤: 주제"), "{run:?}");
    }
    assert_eq!(h.run(&["spike", "new", "x", "두\n줄"]).code, 1);
    for name in ["nope", "../../roadmap"] {
        let run = h.run(&["spike", "seal", name]);
        assert_eq!(run.code, 1);
        assert!(run.err.contains(&format!("{name} 이라는 조사가 없다. 쓰던 조사가 없다")), "{run:?}");
    }
    assert_eq!(h.documents(), before);
    h.write(&spike("plain-2026-12-01"), "# 머리말 없음\n\n## 결론\n\n글\n");
    let run = h.run(&["spike", "seal", "plain-2026-12-01"]);
    assert!(run.code == 1 && run.err.contains("머리말(`---`"), "{run:?}");

    h.with_remote();
    h.write(&spike("net-2026-12-01"), "---\nstatus: draft\n---\n\n## 결론\n\n글\n");
    std::fs::rename(h.tmp.0.join("remote.git"), h.tmp.0.join("away.git")).unwrap();
    let before = h.documents();
    let run = h.run(&["spike", "seal", "net-2026-12-01"]);
    assert!(run.code == 1 && run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{run:?}");
    assert_eq!(h.documents(), before);
    std::fs::remove_file(h.path(&format!("{SPIKES}/_template.md"))).unwrap();
    let run = h.run(&["spike", "new", "other", "제목"]);
    assert!(run.code == 1 && run.err.contains("조사 양식") && run.err.contains("`pm update`"), "{run:?}");
    assert_eq!(h.log(), LOG_HEADER);
}

/// 세션은 사용자의 확인 없이 확정하지 못하고, 다른 세션이 고치는 조사는 그 세션이 낼 때까지 확정하지 못한다.
#[test]
fn a_session_confirms_and_respects_other_marks() {
    let lab = SessionLab::new("spike-session");
    write(&lab.home.join(format!("{SPIKES}/_template.md")), &shipped(&format!("{SPIKES}/_template.md")));
    lab.open_pm();
    let shown = lab.shell(PM_SESSION, "pm spike new coupon '쿠폰 만료'").ok();
    let file = shown.lines().next().unwrap().strip_prefix("조사 문서: ").unwrap().strip_suffix(" (draft)").unwrap().to_string();
    let name = file.rsplit('/').next().unwrap().strip_suffix(".md").unwrap().to_string();
    let pm = lab.row("pm").id;
    assert!(lab.records().home_editing.contains(&(file.clone(), pm)));
    write(&lab.home.join(&file), "---\ntitle: 쿠폰 만료\nstatus: draft\n---\n\n## 결론\n\n30일\n");
    let refused = lab.shell(PM_SESSION, &format!("pm spike seal {name}")).exits(1);
    assert!(refused.contains("\"쿠폰 만료\" 을 확정할까? 확정한 뒤에는 고치지 않는다") && refused.contains(&format!("`pm spike seal {name} --user-ack {name}`")), "{refused}");
    // 다른 세션의 표시로 바꾼다.
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        records.home_editing.iter_mut().for_each(|(_, id)| *id = pm + 100);
        Ok(())
    })
    .unwrap();
    let held = lab.shell(PM_SESSION, &format!("pm spike seal {name} --user-ack {name}")).exits(1);
    assert!(held.contains("고치는 중이다"), "{held}");
    pm_infra::pool_store::edit_records(&lab.engine_home(), |records| {
        records.home_editing.iter_mut().for_each(|(_, id)| *id = pm);
        Ok(())
    })
    .unwrap();
    let sealed = lab.shell(PM_SESSION, &format!("pm spike seal {name} --user-ack {name}")).ok();
    assert!(sealed.starts_with(&format!("확정: {file}")) && sealed.contains("--task main`"), "{sealed}");
    assert!(lab.records().home_editing.is_empty(), "확정한 문서의 표시를 지운다");
}

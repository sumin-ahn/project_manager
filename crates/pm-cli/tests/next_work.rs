//! 인자 없는 `pm` 의 지금 할 수 있는 일과 다른 일(스킬 설계 3.2절).

use crate::common::Tmp;
use crate::bridge_sessions::{v1_form, v1_written};
use crate::finish_conflict::someone_changes;
use crate::session_review::{decide_as, fixed};
use crate::session_support::{write, SessionLab, CLUSTER, PM_SESSION, TASK};
use crate::shipped_docs::command_problems;
use pm_core::session_rules::{submit_records, with_submit_record, without_engine_lines, SubmitRecord};
use pm_infra::pool_store::edit_records;
use std::collections::BTreeMap;
use std::path::Path;

const OTHER_PM: &str = "99990000-0000-4000-8000-000000000002";
const STRANGER: &str = "99990000-0000-4000-8000-0000000000ff";
const WIKI: &str = ".project_manager/wiki";

/// PM 홈과 board 의 파일들. git 의 기록은 빼되 HEAD 는 본다.
fn files(lab: &SessionLab) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == ".git" || name == ".repos") {
                continue;
            }
            if path.is_dir() {
                walk(&path, found);
            } else {
                // 잠금 파일은 Windows 에서 잡혀 있어 읽지 못한다. 있는지만 본다.
                found.insert(path.display().to_string(), std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(&lab.home, &mut found);
    for repo in [lab.home.clone(), lab.board()] {
        found.insert(format!("git {}", repo.display()), lab.slots.git(&repo, &["rev-parse", "HEAD"]).into_bytes());
    }
    found
}

fn real_commands(shown: &str) {
    assert_eq!(command_problems("출력", shown, &pm_cli::cli::command()), Vec::<String>::new(), "{shown}");
}

/// 이 task 의 채우지 않은 초안.
fn blank_draft(lab: &SessionLab) {
    write(
        &lab.board().join("tickets/draft/T-0009-x.md"),
        &format!("---\nid: T-0009\ntitle: 빈 초안\nstatus: draft\ncreated: '2026-12-01'\ncreated_by: t@t/{TASK}\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\ntier: normal\ntags: []\n---\n\n# T-0009 — 빈 초안\n\n## 목표\n칸을 더한다.\n\n## 인터페이스\n- 없음\n\n## 완료 조건 (Definition of Done)\n- [ ] 구현\n\n## 참고\n- 없음\n"),
    );
}

/// 항목마다 한 줄이고 이름표마다 세 줄까지다. 아무 파일도 바꾸지 않고 원격에 닿지 못해도 된다.
#[test]
fn every_kind_of_work_has_its_command() {
    let lab = SessionLab::new("next-kinds");
    lab.add_remote();
    lab.slots.registered("web");
    lab.open_pm();
    blank_draft(&lab);
    write(&lab.home.join(format!("{WIKI}/decisions/0003-expiry.md")), "# ADR-0003 — 만료\n\n> 30일\n\n## Context\n\n글\n\n## Decision\n\n## Consequences\n\n## References\n");
    for name in ["old-2026-12-01", "new-2026-12-02"] {
        write(&lab.home.join(format!("{WIKI}/raw/spikes/{name}.md")), "---\ntitle: 조사\nstatus: draft\n---\n\n## 결론\n\n글\n");
    }
    write(&lab.home.join(format!("{WIKI}/raw/spikes/done-2026-12-03.md")), "---\ntitle: 끝\nstatus: sealed (2026-12-03)\n---\n\n## 결론\n\n글\n");
    lab.edit(PM_SESSION, &lab.home.join(format!("{WIKI}/roadmap.md")), "고침\n").ok();
    for text in ["하나", "둘", "셋", "넷", "다섯"] {
        lab.pm(None, &["config", "task", "todo", "add", TASK, text]).ok();
    }
    std::fs::rename(lab.home_remote(), lab.slots.tmp.0.join("away.git")).unwrap();
    let before = files(&lab);
    let out = lab.shell(PM_SESSION, "pm").ok();
    assert_eq!(files(&lab), before);
    real_commands(&out);
    for line in [
        "  본문 채우기      T-0009 의 빈 절: 결정, touches (.project_manager/board/tickets/draft/T-0009-x.md)\n",
        "  본문 채우기      ADR-0003 의 빈 절: Decision, Consequences, References (.project_manager/wiki/decisions/0003-expiry.md). 채운 뒤 `pm session submit '<제목>'`\n",
        "  검증 방법 정하기 web: `pm config verify web 'command: <명령>'`",
        "  확인할 명령 적기 shop: `pm config verify shop --ask '<명령>'`. 사용자의 확인이 필요한 명령이나 `file:<경로>` 다. 보호 영역의 파일과 폴더도 `file:<경로>` 로 적는다(폴더는 그 아래까지). 없으면 `pm config verify shop --ask none`\n",
        "  문서 올리기      .project_manager/wiki/roadmap.md: `pm session submit '<제목>'`\n",
        "  조사 확정        new-2026-12-02. 사용자가 확인하면: `pm spike seal new-2026-12-02 --user-ack new-2026-12-02`\n  조사 확정        old-2026-12-01. ",
        "  할 일            3. 셋: `pm config task todo done main 3`\n  할 일            외 2건\n",
        "\n다른 일\n  새 티켓          `pm board new '<제목>' --touches '<경로,…>' --task main`\n",
        "  이름 바꾸기      `pm config task rename`, `pm session rename`, `pm board reid`, `pm board prefix rename`\n",
        "  끝낼 때          사용자가 끝내자고 하면 `pm handoff --task main --user-ack main '<글>'`\n명령의 목록은 `pm --help`, 고르는 기준은 `pm <명령> --help` 에 있다.\n",
    ] {
        assert!(out.contains(line), "{line}\n{out}");
    }
    assert!(!out.contains("assign developer T-0009") && !out.contains("done-2026-12-03") && !out.contains("다른 PM"), "{out}");
    // 거절 글이 아니라 표준 출력이고, `pm session` 과 같은 글이다.
    assert_eq!(lab.shell(PM_SESSION, "pm session").ok(), out);
}

/// 홈을 새로 받은 PC 의 PM 에게 갖추는 명령이 맨 먼저 보인다. 갖추면 줄이 없어지고 역할 세션에는 보이지 않는다.
#[test]
fn this_pc_is_set_up_first() {
    let lab = SessionLab::new("next-setup");
    lab.open_pm();
    let conf = lab.home.join(".project_manager/local.conf");
    let kept = std::fs::read(&conf).unwrap();
    let developer = lab.assigned("developer", "T-0001");
    let first = "지금 할 수 있는 일\n  이 PC 갖추기     이 PC 의 설정과 push 훅이 없다: `pm config init`\n";
    assert!(!lab.shell(PM_SESSION, "pm").ok().contains("갖추기"));
    std::fs::remove_file(&conf).unwrap();
    let before = files(&lab);
    let out = lab.shell(PM_SESSION, "pm").ok();
    assert!(out.contains(first), "{out}");
    assert_eq!(files(&lab), before);
    real_commands(&out);
    assert!(!lab.shell(&developer, "pm").ok().contains("갖추기"));
    // 폴더가 그 자리에 있으면 없는 것이 아니다.
    std::fs::create_dir(&conf).unwrap();
    let run = lab.pm(Some(PM_SESSION), &[]).run.unwrap();
    assert!(!run.out.contains("갖추기"), "{}", run.out);
    std::fs::remove_dir(&conf).unwrap();
    std::fs::write(lab.home.join(".project_manager/install.json"), "{\"schema\": 2, \"harnesses\": [\"claude\"]}").unwrap();
    lab.shell(PM_SESSION, "pm config init").ok();
    assert!(conf.is_file() && !lab.shell(PM_SESSION, "pm").ok().contains("갖추기"));
    std::fs::write(&conf, kept).unwrap();
}

/// 다른 PM 의 일은 보이지 않고 열려 있다는 줄만 붙는다. 등록하지 않은 세션과 터미널에는 있는 task 가 모두 보이고 역할 세션에는 `다른 일` 이 없다.
#[test]
fn each_session_sees_its_own_work() {
    let lab = SessionLab::new("next-who");
    lab.open_pm();
    lab.pm(None, &["config", "task", "new", "doc"]).ok();
    lab.pm(None, &["config", "task", "todo", "add", "doc", "문서의 할 일"]).ok();
    let out = lab.shell(PM_SESSION, "pm").ok();
    assert!(!out.contains("문서의 할 일") && !out.contains("다른 PM"), "{out}");
    lab.shell(OTHER_PM, "pm bootstrap --task doc").ok();
    assert!(lab.shell(PM_SESSION, "pm").ok().contains("  다른 PM          doc 가 열려 있다. 의견 보내기: `pm session send pm@doc '<글>'`\n"));
    let doc = lab.shell(OTHER_PM, "pm").ok();
    assert!(doc.contains("1. 문서의 할 일: `pm config task todo done doc 1`") && !doc.contains("T-0001") && doc.contains("  다른 PM          main 이 열려 있다. 의견 보내기: `pm session send pm@main '<글>'`\n"), "{doc}");
    let developer = lab.assigned("developer", "T-0001");
    let out = lab.shell(&developer, "pm").ok();
    assert!(out.contains("`pm session submit T-0001`") && !out.contains("다른 일"), "{out}");
    lab.pm(None, &["config", "task", "close", "doc"]).ok();
    for session in [Some(STRANGER), None] {
        let out = lab.pm(session, &[]).ok();
        assert!(out.starts_with("이 세션은 등록하지 않았다.\n지금 할 수 있는 일\n  PM 으로 열기     main (다른 세션이 열어 둠): `pm bootstrap --task main`\n  PM 으로 열기     doc (닫힘): `pm bootstrap --task doc`\n  역할 등록        `pm session join <이름> --task <task>`\n다른 일\n"), "{out}");
        assert!(out.contains("--touches '<경로,…>' --task <task>`"), "{out}");
        real_commands(&out);
    }
}

/// 읽지 못하는 문서는 까닭 한 줄이 되고 나머지를 가리지 않는다. 깨진 세션 기록은 1 이고, 기록이 없으면 task 가 없는 것이다.
#[test]
fn unreadable_places_are_named() {
    let lab = SessionLab::new("next-broken");
    lab.open_pm();
    lab.pm(None, &["config", "task", "todo", "add", TASK, "보이는 할 일"]).ok();
    write(&lab.board().join("tickets/claimed/T-0002-x.md"), "머리말이 없다\n");
    let adr = format!("{WIKI}/decisions/0001-x.md");
    write(&lab.home.join(&adr), "");
    std::fs::write(lab.home.join(&adr), b"\xff\xfe").unwrap();
    let spike = |name: &str| lab.home.join(format!("{WIKI}/raw/spikes/{name}.md"));
    write(&spike("good-2026-12-01"), "---\nstatus: draft\n---\n\n# 정상\n");
    std::fs::write(spike("broken-2026-12-02"), b"\xff\xfe").unwrap();
    write(&spike("_template"), &crate::session_support::shipped(&format!("{WIKI}/raw/spikes/_template.md")));
    let out = lab.shell(PM_SESSION, "pm").ok().replace('\\', "/");
    let (now, stuck) = out.split_once("\n멈춘 일\n").unwrap_or_else(|| panic!("{out}"));
    assert!(now.contains("보이는 할 일") && now.contains("T-0001"), "{out}");
    assert!(stuck.contains("T-0002-x.md 를 읽을 수 없다.") && stuck.contains("decisions/0001-x.md 를 읽을 수 없다."), "{out}");
    for (name, shown) in [("T-0002-x.md", stuck), ("broken-2026-12-02.md", stuck), ("  조사 확정        good-2026-12-01. ", now)] {
        assert_eq!(out.lines().filter(|line| line.contains(name)).count(), 1, "{name}\n{out}");
        assert!(shown.contains(name), "{name}\n{out}");
    }
    lab.shell(PM_SESSION, "pm spike new other '다른 주제'").ok();
    assert!(lab.shell(PM_SESSION, "pm spike new broken '읽지 못하는 주제'").run.unwrap().err.contains("broken-2026-12-02.md"));
    write(&lab.home.join(format!(".project_manager/.local/tasks/{TASK}/todo.json")), "[broken");
    let out = lab.shell(PM_SESSION, "pm").ok();
    assert!(out.contains("todo.json") && out.contains("다른 일\n"), "{out}");

    let records = lab.slots.leases();
    std::fs::write(lab.leases_path(), "{broken").unwrap();
    let run = lab.pm(None, &[]).run.unwrap();
    assert!(run.code == 1 && run.err.contains("worktree-leases.json"), "{run:?}");
    std::fs::remove_file(lab.leases_path()).unwrap();
    let out = lab.pm(None, &[]).ok();
    assert!(out.contains("  PM 으로 열기     `pm bootstrap --task <task>`\n"), "{out}");
    std::fs::write(lab.leases_path(), records).unwrap();
}

/// PM 홈이 아닌 폴더에서도 0 이고 세 줄이 나온다. 준 홈이 틀리면 거절이다. 다른 세션이 고치는 문서는 올릴 일로 나오지 않는다.
#[test]
fn outside_a_home_there_is_still_a_next_step() {
    let lab = SessionLab::new("next-outside");
    // 슬롯이 PM 홈 안에 있어 이 저장소 아래의 폴더는 모두 어떤 홈의 안이다.
    let folder = Tmp::new_in(&std::env::temp_dir(), "next-outside");
    let outside = |args: &[&str]| {
        let mut command = lab.command(env!("CARGO_BIN_EXE_pm"), None);
        command.args(args).current_dir(&folder.0);
        lab.run_with(command, "")
    };
    let run = outside(&[]);
    assert_eq!(
        (run.code, run.out.as_str(), run.err.as_str()),
        (0, "PM 홈이 아닌 폴더다.\n지금 할 수 있는 일\n  새 홈 만들기     `pm import --help`\n  이 PC 의 갱신    `pm update`\n  화면             `pm desktop`\n", "")
    );
    real_commands(&run.out);
    assert_eq!(outside(&["session", "list"]).code, 1);
    let missing = lab.slots.tmp.0.join("nowhere").display().to_string();
    assert_eq!(outside(&["--home", &missing]).code, 1);
    lab.open_pm();
    write(&lab.home.join(format!("{WIKI}/status.md")), "고침\n");
    let pm = lab.row("pm").id;
    edit_records(&lab.engine_home(), |records| {
        records.home_editing.push((format!("{WIKI}/status.md"), pm + 7));
        Ok(())
    })
    .unwrap();
    assert!(!lab.shell(PM_SESSION, "pm").ok().contains("문서 올리기"));
}

// ── 묶음의 상태마다의 다음 일 (T-1204 의 상태 표) ─────────────────────────────

/// 티켓과 묶음의 일을 말하는 이름표.
const WORK_LABELS: [&str; 9] = ["기다림", "난이도 정하기", "설계 맡기기", "설계 리뷰 맡기기", "구현 맡기기", "리뷰 맡기기", "지적 정하기", "직접 고치기", "종결"];
const STUCK: &str = "멈춘 일";

/// 할 일 목록에서 티켓과 묶음의 (이름표, 글). 멈춘 일의 이름표는 `멈춘 일` 이다.
pub fn work_lines(shown: &str) -> Vec<(String, String)> {
    let (mut found, mut stuck) = (Vec::new(), false);
    for line in shown.lines() {
        let Some(line) = line.strip_prefix("  ") else {
            stuck = line == STUCK;
            continue;
        };
        if stuck {
            found.push((STUCK.to_string(), line.to_string()));
        } else if let Some(label) = WORK_LABELS.iter().find(|label| line.strip_prefix(**label).is_some_and(|rest| rest.starts_with(' '))) {
            found.push((label.to_string(), line[label.len()..].trim_start().to_string()));
        }
    }
    found
}

fn commands_of(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// `pm finish --dry-run` 의 답.
enum Finish {
    /// 종료 0 이다.
    Closes,
    /// 할 일 목록의 줄이 그대로 거절 글에 있고, 이 글들도 있다. 비면 다른 까닭이 없다.
    Refuses(&'static [&'static str]),
}
use Finish::{Closes, Refuses};

/// 상태 하나. `next` 는 할 일 목록의 (이름표, 글의 일부) 전부다.
struct State {
    name: &'static str,
    build: fn(&SessionLab),
    /// 할 일 목록이 비면 기다리는 것이다.
    next: &'static [(&'static str, &'static str)],
    finish: Finish,
    /// 리뷰 맡기기가 거절하면 그 글의 일부. None 이면 받아들인다.
    review: Option<&'static str>,
    /// 첫 줄에서 부를 명령의 머리들. 비면 첫 줄의 명령을 모두 차례로 부른다.
    follow: &'static [&'static str],
}

fn state(name: &'static str, build: fn(&SessionLab), next: &'static [(&'static str, &'static str)], finish: Finish, review: Option<&'static str>) -> State {
    State { name, build, next, finish, review, follow: &[] }
}

fn claimed(lab: &SessionLab, id: &str) -> std::path::PathBuf {
    lab.board().join(format!("tickets/claimed/{id}-x.md"))
}

/// 맡기고, 뜬 세션이면 등록하고 이미 있는 세션이면 일을 읽는다. 그 번호다.
fn given(lab: &SessionLab, name: &str, target: &str) -> String {
    lab.shell(PM_SESSION, &format!("pm session assign {name} {target} '글'")).ok();
    let session = lab.row(name).session;
    if session.is_empty() {
        let launched = lab.launched();
        lab.join(&launched);
        return launched;
    }
    lab.shell(&session, "pm session inbox").ok();
    session
}

fn withdraw(lab: &SessionLab, name: &str) {
    lab.shell(PM_SESSION, &format!("pm session end {name} --force")).ok();
}

fn change(lab: &SessionLab, session: &str, words: &str) {
    lab.edit(session, &lab.slot().join("a/x.txt"), words).ok();
}

/// 사람이 제출을 거치지 않고 커밋한다.
fn commit_by_hand(lab: &SessionLab, words: &str) {
    write(&lab.slot().join("a/x.txt"), words);
    lab.slots.git(&lab.slot(), &["add", "-A"]);
    lab.slots.git(&lab.slot(), &["commit", "-q", "-m", "손으로 한 커밋"]);
}

fn developed(lab: &SessionLab) {
    let developer = given(lab, "developer", "T-0001");
    change(lab, &developer, "쿠폰\n");
    lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
    lab.shell(&developer, "pm session submit").ok();
}

fn judged(lab: &SessionLab, findings: &[&str]) {
    developed(lab);
    let reviewer = lab.assigned_review(CLUSTER);
    lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", findings, &[]);
    lab.submit_review(&reviewer);
}

fn passed(lab: &SessionLab) {
    judged(lab, &[]);
}

fn rejected(lab: &SessionLab) {
    judged(lab, &["F-001"]);
}

fn decided(lab: &SessionLab, decision: &str) {
    rejected(lab);
    let form = lab.shell(PM_SESSION, "pm board review disposition-template --ticket T-0001").ok();
    decide_as(lab, "T-0001", &form, decision);
    lab.commit_board("판정");
}

fn accepted(lab: &SessionLab) {
    decided(lab, "accepted");
}

/// 받아들인 지적을 고치는 라운드에 글을 적었다. `filled` 면 확인 행도 채운다.
fn fixing(lab: &SessionLab, filled: bool) -> String {
    accepted(lab);
    let developer = given(lab, "developer", "T-0001");
    let path = lab.round("T-0001/03-developer.md");
    if filled {
        let form = std::fs::read_to_string(&path).unwrap();
        lab.edit(&developer, &path, &fixed(&form)).ok();
    } else {
        lab.fill_round(&developer, "T-0001/03-developer.md", "고치는 중");
    }
    developer
}

fn fixed_unsent(lab: &SessionLab) {
    fixing(lab, true);
    withdraw(lab, "developer");
}

/// 통과한 뒤 더 맡긴 구현.
fn more_work(lab: &SessionLab) -> String {
    passed(lab);
    given(lab, "developer", "T-0001")
}

fn verdict_only(lab: &SessionLab, findings: &[&str]) {
    developed(lab);
    let first = lab.assigned_review(CLUSTER);
    let second = lab.assigned_review_to("code-reviewer#2", CLUSTER, "");
    lab.write_review(&first, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.submit_review(&first);
    lab.write_review(&second, "T-0001/03-code-reviewer.md", findings, &[]);
    lab.shell(&second, "pm session submit").ok();
    withdraw(lab, "code-reviewer#2");
}

fn beside(lab: &SessionLab) {
    developed(lab);
    let first = lab.assigned_review(CLUSTER);
    lab.assigned_review_to("code-reviewer#2", CLUSTER, "");
    lab.write_review(&first, "T-0001/02-code-reviewer.md", &[], &[]);
    lab.submit_review(&first);
}

/// 구현을 낸 뒤 이름마다 차례로 맡긴다. 라운드는 02, 03 이다. `findings` 가 있으면 글을 적고, `submits` 면 낸 뒤, 아니면 거둔다.
fn reviews(lab: &SessionLab, order: [(&str, Option<&[&str]>, bool); 2]) {
    developed(lab);
    let sessions = order.map(|(name, ..)| lab.assigned_review_to(name, CLUSTER, ""));
    for (at, (name, findings, submits)) in order.into_iter().enumerate() {
        if let Some(findings) = findings {
            lab.write_review(&sessions[at], &format!("T-0001/0{}-code-reviewer.md", at + 2), findings, &[]);
        }
        if submits { drop(lab.submit_review(&sessions[at])) } else { withdraw(lab, name) }
    }
}

/// 통과한 이름이 다시 보다가 반려를 적고 거두어졌다.
fn looked_again(lab: &SessionLab) {
    passed(lab);
    let reviewer = lab.assigned_review(CLUSTER);
    lab.write_review(&reviewer, "T-0001/03-code-reviewer.md", &["F-001"], &[]);
    withdraw(lab, "code-reviewer");
}

/// 설계의 리뷰 둘 가운데 뒤의 것이 반려를 적고 거두어졌다.
fn design_reviews(lab: &SessionLab) {
    needs_design(lab);
    design(lab, "T-0001/01-architect.md");
    let sessions = ["code-reviewer", "code-reviewer#2"].map(|name| lab.assigned_review_to(name, "T-0001", " --design"));
    lab.write_review(&sessions[1], "T-0001/03-code-reviewer.md", &["F-001"], &[]);
    withdraw(lab, "code-reviewer#2");
    lab.write_review(&sessions[0], "T-0001/02-code-reviewer.md", &[], &[]);
    lab.shell(&sessions[0], "pm session submit").ok();
}

/// 내지 않은 리뷰가 남은 티켓을 PM 이 직접 하는 것으로 바꿨다.
fn to_direct(lab: &SessionLab) {
    looked_again(lab);
    lab.shell(PM_SESSION, "pm board tier T-0001 pm-direct").ok();
}

const SECOND_PASSED: [(&str, Option<&[&str]>, bool); 2] = [("code-reviewer", Some(&[]), true), ("code-reviewer#2", Some(&["F-001"]), false)];

fn failing(lab: &SessionLab) {
    lab.pm(None, &["config", "verify", "shop", "command: git rev-parse --verify nope"]).ok();
}

fn design(lab: &SessionLab, round: &str) {
    let architect = given(lab, "architect", "T-0001");
    let path = lab.round(round);
    let head = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_string();
    lab.edit(&architect, &path, &format!("{head}\n\n## 경계 실측\n- 봤다\n\n## 무엇이 통과하면 끝인가\n- 빈 칸을 거절한다\n")).ok();
    lab.shell(&architect, "pm session submit").ok();
}

fn needs_design(lab: &SessionLab) {
    lab.ticket("T-0001", "normal", "required");
    lab.commit_board("설계가 필요한 티켓");
}

fn redesigned(lab: &SessionLab) {
    passed(lab);
    design(lab, "T-0001/03-architect.md");
}

fn closing(lab: &SessionLab) -> String {
    let path = claimed(lab, "T-0001");
    write(&path, &std::fs::read_to_string(&path).unwrap().replace("- [ ] 구현", "- [x] 구현"));
    lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task {TASK} --why '까닭'")).exits(1)
}

/// 낸 라운드들의 기록을 이전이 더한 꼴로 바꾼다. 커밋의 번호가 없다. 내지 않은 라운드는 그대로다.
fn to_v1(lab: &SessionLab) {
    for entry in std::fs::read_dir(lab.round("T-0001")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        if let Some(record) = submit_records(&text).pop() {
            let old = SubmitRecord { commits: Vec::new(), tests: Vec::new(), extra: Vec::new(), model: None, harness: String::new(), pm: "1.11".into(), ..record };
            write(&path, &with_submit_record(&format!("{}\n", without_engine_lines(&text)), &old));
        }
    }
    lab.commit_board("1.x 의 기록");
}

const REVIEW: &str = "`pm session assign code-reviewer C-coupon '<글>'`";
const CLOSE_TEXT: &str = "C-coupon. 리뷰가 끝났고 남은 지적이 없음: `pm finish --cluster C-coupon --task main --why '<까닭>'`";
const UNSENT_FIX: &[(&str, &str)] = &[("구현 맡기기", "T-0001 (03-developer.md 를 내지 않음): `pm session assign developer T-0001 '<글>'`")];
const UNSENT_FIRST: &[(&str, &str)] = &[("구현 맡기기", "T-0001 (01-developer.md 를 내지 않음): `pm session assign developer T-0001 '<글>'`")];
const TO_REVIEW: &[(&str, &str)] = &[("리뷰 맡기기", "C-coupon. 구현 1건이 모두 제출됨: `pm session assign code-reviewer C-coupon '<글>'`")];
const LEFT_REVIEW: &[(&str, &str)] = &[("리뷰 맡기기", "C-coupon. T-0001 의 03-code-reviewer.md 를 내지 않음: `pm session assign code-reviewer C-coupon '<글>'`")];
const LOOSE: &[(&str, &str)] = &[("리뷰 맡기기", "가 있음: `pm session assign code-reviewer C-coupon '<글>'`")];
const TO_CLOSE: &[(&str, &str)] = &[("종결", CLOSE_TEXT)];
const CLOSE_OR_REVIEW: &[(&str, &str)] = &[("리뷰 맡기기", REVIEW), ("종결", "C-coupon. 리뷰의 지적을 모두 고쳐 냄: `pm finish ")];
const NOT_DEVELOPED: Option<&str> = Some("T-0001 에 제출한 구현 라운드가 없다. `pm session assign developer T-0001 '<글>'`");
const DEVELOPING: &[&str] = &["developer 의 일이 끝나지 않았다: T-0001. 제출을 기다리거나 `pm session end developer --force` 로 거둔다"];

/// 설계 라운드의 상태 표 32가지. 번호는 그 표의 것이다. 24와 25의 할 일 목록은 종결을 보인 채 둔다(PM 판단 1): 종결이 맞는 할 일을 말하고 그대로 하면 닫힌다.
fn states() -> Vec<State> {
    vec![
        state("1", |_| {}, &[("구현 맡기기", "T-0001 (tier: normal): `pm session assign developer"), ("직접 고치기", "T-0001. ")], Refuses(&[]), NOT_DEVELOPED),
        state("1 빈 양식", |lab| { given(lab, "developer", "T-0001"); withdraw(lab, "developer"); }, &[("구현 맡기기", "T-0001 (tier: normal): ")], Refuses(&[]), NOT_DEVELOPED),
        state("1 (1.x)", |lab| { write(&lab.round("T-0001/01-developer.md"), &v1_form("developer.md")); lab.commit_board("1.x"); }, UNSENT_FIRST, Refuses(&[]), NOT_DEVELOPED),
        state("2", |lab| {
            let developer = given(lab, "developer", "T-0001");
            lab.fill_round(&developer, "T-0001/01-developer.md", "한 일");
            withdraw(lab, "developer");
        }, UNSENT_FIRST, Refuses(&[]), NOT_DEVELOPED),
        state("2 (1.x)", |lab| {
            write(&lab.round("T-0001/01-developer.md"), &v1_written("developer.md"));
            commit_by_hand(lab, "1.x\n");
            lab.commit_board("1.x");
        }, UNSENT_FIRST, Refuses(&[]), NOT_DEVELOPED),
        state("3", |lab| { given(lab, "developer", "T-0001"); }, &[], Refuses(DEVELOPING), Some("T-0001 는 developer 가 구현 하는 중이다")),
        state("4", |lab| { fixing(lab, false); }, &[], Refuses(DEVELOPING), Some("T-0001 는 developer 가 구현 하는 중이다")),
        state("5", |lab| { fixing(lab, false); withdraw(lab, "developer"); }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("5 (1.x)", |lab| { fixing(lab, false); withdraw(lab, "developer"); commit_by_hand(lab, "고침\n"); to_v1(lab); }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("6", |lab| { fixed_unsent(lab); commit_by_hand(lab, "고침\n"); }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("6 (1.x)", |lab| { fixed_unsent(lab); commit_by_hand(lab, "고침\n"); to_v1(lab); }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("7", |lab| { let developer = fixing(lab, true); change(lab, &developer, "고침\n"); withdraw(lab, "developer"); }, UNSENT_FIX, Refuses(&["커밋하지 않은 변경이 있다: a/x.txt"]), NOT_DEVELOPED),
        state("8", fixed_unsent, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("9", |lab| { let developer = more_work(lab); lab.fill_round(&developer, "T-0001/03-developer.md", "더 한 일"); withdraw(lab, "developer"); }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("9 커밋", |lab| {
            let developer = more_work(lab);
            lab.fill_round(&developer, "T-0001/03-developer.md", "더 한 일");
            withdraw(lab, "developer");
            commit_by_hand(lab, "더\n");
        }, UNSENT_FIX, Refuses(&[]), NOT_DEVELOPED),
        state("10", |lab| { more_work(lab); withdraw(lab, "developer"); }, TO_CLOSE, Closes, None),
        state("11", |lab| {
            lab.cluster(&["T-0001", "T-0002"]);
            lab.commit_board("티켓 둘");
            developed(lab);
        }, &[("구현 맡기기", "T-0002 (tier: normal): "), ("직접 고치기", "T-0002. ")], Refuses(&[]), Some("T-0002 에 제출한 구현 라운드가 없다. `pm session assign developer T-0002 '<글>'`")),
        state("12", |lab| { accepted(lab); change(lab, PM_SESSION, "PM 이 고침\n"); lab.shell(PM_SESSION, "pm session submit T-0001 'PM 이 고침'").ok(); }, &[("구현 맡기기", "T-0001 (받아들인 지적 1건): ")], Refuses(&[]), None),
        state("13", developed, TO_REVIEW, Refuses(&[]), None),
        state("14", |lab| { let developer = fixing(lab, true); change(lab, &developer, "고침\n"); lab.shell(&developer, "pm session submit").ok(); }, CLOSE_OR_REVIEW, Closes, None),
        state("14 더", |lab| {
            let developer = more_work(lab);
            change(lab, &developer, "더\n");
            lab.fill_round(&developer, "T-0001/03-developer.md", "더 한 일");
            lab.shell(&developer, "pm session submit").ok();
        }, CLOSE_OR_REVIEW, Closes, None),
        state("15", |lab| { developed(lab); commit_by_hand(lab, "손으로\n"); lab.shell(PM_SESSION, &REVIEW.replace('`', "")).ok(); }, &[("기다림", "C-coupon. 리뷰 앞의 전체 시험이 도는 중. 거두려면 `pm session end code-reviewer --force`")], Refuses(&[]), Some("전체 시험이 도는 중이다")),
        State { follow: &["pm session assign developer"], ..state("16", |lab| {
            developed(lab);
            failing(lab);
            lab.shell(PM_SESSION, &REVIEW.replace('`', "")).ok();
            lab.watch_tests();
        }, &[(STUCK, "C-coupon. 전체 시험이 실패했다: `git rev-parse --verify nope` 종료 128 (커밋 ")], Refuses(&[]), Some("실패: `git rev-parse --verify nope`")) },
        state("17", |lab| { developed(lab); lab.assigned_review(CLUSTER); }, &[], Refuses(&["code-reviewer 의 일이 끝나지 않았다: C-coupon"]), Some("code-reviewer 가 리뷰 하는 중이다")),
        state("18", |lab| { developed(lab); lab.assigned_review(CLUSTER); withdraw(lab, "code-reviewer"); }, TO_REVIEW, Refuses(&[]), None),
        state("18 (1.x)", |lab| { developed(lab); lab.assigned_review(CLUSTER); withdraw(lab, "code-reviewer"); to_v1(lab); }, TO_REVIEW, Refuses(&[]), None),
        state("19", |lab| verdict_only(lab, &[]), &[("리뷰 맡기기", "C-coupon. code-reviewer#2 가 판정까지만 냄: `pm session assign code-reviewer#2 C-coupon '<글>'`")], Refuses(&[]), None),
        state("19 지적", |lab| verdict_only(lab, &["F-001"]), &[("리뷰 맡기기", "C-coupon. code-reviewer#2 가 판정까지만 냄: ")], Refuses(&[]), None),
        state("20", rejected, &[("지적 정하기", "T-0001: `pm board review disposition-template --ticket T-0001`")], Refuses(&[]), None),
        state("20 (1.x)", |lab| { rejected(lab); to_v1(lab); }, &[("지적 정하기", "T-0001: ")], Refuses(&[]), None),
        state("21", accepted, &[("구현 맡기기", "T-0001 (받아들인 지적 1건): ")], Refuses(&[]), None),
        state("21 (1.x)", |lab| { accepted(lab); to_v1(lab); }, &[("구현 맡기기", "T-0001 (받아들인 지적 1건): ")], Refuses(&[]), None),
        state("22 통과", passed, TO_CLOSE, Closes, None),
        state("22 거절", |lab| decided(lab, "rejected"), TO_CLOSE, Closes, None),
        state("22 둘째", beside, &[], Refuses(&["code-reviewer#2 의 일이 끝나지 않았다: C-coupon"]), None),
        state("22 둘째의 빈 라운드", |lab| { beside(lab); withdraw(lab, "code-reviewer#2"); }, TO_CLOSE, Closes, None),
        state("18 적음", |lab| {
            developed(lab);
            let reviewer = lab.assigned_review(CLUSTER);
            lab.write_review(&reviewer, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
            withdraw(lab, "code-reviewer");
        }, &[("리뷰 맡기기", "C-coupon. T-0001 의 02-code-reviewer.md 를 내지 않음: `pm session assign code-reviewer C-coupon '<글>'`")], Refuses(&[]), None),
        state("22 둘째가 반려를 적음", |lab| reviews(lab, SECOND_PASSED), LEFT_REVIEW, Refuses(&[]), None),
        state("22 다시 보다 반려를 적음", looked_again, LEFT_REVIEW, Refuses(&[]), None),
        // 앞 라운드가 남으면 뒤에 낸 이름은 그것을 이어 쓰지 않는다. 다른 이름을 보인다.
        state("22 첫째가 반려를 적음", |lab| reviews(lab, [("code-reviewer#2", Some(&["F-001"]), false), ("code-reviewer", Some(&[]), true)]), &[("리뷰 맡기기", "C-coupon. T-0001 의 02-code-reviewer.md 를 내지 않음: `pm session assign code-reviewer#2 C-coupon '<글>'`")], Refuses(&[]), None),
        state("22 적은 것과 빈 것", |lab| {
            developed(lab);
            let second = lab.assigned_review_to("code-reviewer#2", CLUSTER, "");
            lab.write_review(&second, "T-0001/02-code-reviewer.md", &["F-001"], &[]);
            lab.assigned_review_to("code-reviewer#3", CLUSTER, "");
            withdraw(lab, "code-reviewer#2");
            withdraw(lab, "code-reviewer#3");
        }, &[("리뷰 맡기기", "C-coupon. T-0001 의 02-code-reviewer.md 를 내지 않음: ")], Refuses(&[]), None),
        state("22 (1.x) 빈 양식", |lab| {
            passed(lab);
            write(&lab.round("T-0001/03-code-reviewer.md"), &v1_form("code-reviewer.md"));
            lab.commit_board("1.x");
        }, TO_CLOSE, Closes, None),
        state("22 (1.x) 엔진이 거부한 리뷰", |lab| {
            passed(lab);
            write(&lab.round("T-0001/03-code-reviewer.md"), &v1_form("refused.md"));
            lab.commit_board("1.x");
        }, TO_CLOSE, Closes, None),
        // 고친 구현을 낸 뒤에는 그 앞의 리뷰가 막지 않는다.
        state("22 앞 구현의 리뷰", |lab| {
            reviews(lab, SECOND_PASSED);
            let developer = given(lab, "developer", "T-0001");
            change(lab, &developer, "더\n");
            lab.fill_round(&developer, "T-0001/04-developer.md", "더 한 일");
            lab.shell(&developer, "pm session submit").ok();
            let reviewer = lab.assigned_review(CLUSTER);
            lab.write_review(&reviewer, "T-0001/05-code-reviewer.md", &[], &[]);
            lab.submit_review(&reviewer);
        }, TO_CLOSE, Closes, None),
        state("22 다른 묶음의 리뷰", |lab| {
            passed(lab);
            lab.ticket("T-0002", "normal", "n/a");
            let path = claimed(lab, "T-0002");
            write(&path, &std::fs::read_to_string(&path).unwrap().replace("cluster: C-coupon\n", ""));
            let review = std::fs::read_to_string(lab.round("T-0001/02-code-reviewer.md")).unwrap();
            write(&lab.round("T-0002/01-code-reviewer.md"), &format!("{}\n", without_engine_lines(&review)));
            lab.commit_board("묶음이 다른 티켓");
        }, TO_CLOSE, Closes, None),
        state("22 직접 고치는 티켓", |lab| {
            to_direct(lab);
            change(lab, PM_SESSION, "PM 이 고침\n");
            lab.shell(PM_SESSION, "pm session submit T-0001 'PM 이 고침'").ok();
        }, LEFT_REVIEW, Refuses(&[]), None),
        state("22 직접 고치기 전", to_direct, &[(STUCK, "이어 맡기려면 `pm board tier T-0001 normal`. T-0001 의 03-code-reviewer.md 를 내지 않음")], Refuses(&[]), Some("T-0001 에 낸 것이 없다.")),
        state("31 둘째가 반려를 적음", design_reviews, &[("설계 리뷰 맡기기", "T-0001: `pm session assign code-reviewer T-0001 --design '<글>'`")], Refuses(&[]), Some("를 아직 리뷰하지 않았다 (03-code-reviewer.md 를 내지 않음): `pm session assign code-reviewer T-0001 --design '<글>'`")),
        state("22 깨진 판정", |lab| {
            rejected(lab);
            let path = claimed(lab, "T-0001");
            let text = std::fs::read_to_string(&path).unwrap();
            write(&path, &format!("{text}\n```pm-review-disposition-v1\n{{\"version\":1\n```\n"));
        }, &[(STUCK, "T-0001")], Refuses(&[]), Some("판정을 읽을 수 없다")),
        state("23", |lab| { passed(lab); commit_by_hand(lab, "손으로\n"); }, LOOSE, Refuses(&["C-coupon. 제출을 거치지 않은 커밋 "]), None),
        state("23 (1.x)", |lab| { passed(lab); to_v1(lab); }, LOOSE, Refuses(&["C-coupon. 제출을 거치지 않은 커밋 "]), None),
        state("24", |lab| { passed(lab); write(&lab.slot().join("b/y.txt"), "고치던 것\n"); }, TO_CLOSE, Refuses(&["커밋하지 않은 변경이 있다: b/y.txt. 맡은 세션이 `pm session submit` 으로 제출하거나 되돌린다"]), Some("커밋하지 않은 변경이 있다: b/y.txt")),
        state("25", |lab| {
            passed(lab);
            let path = claimed(lab, "T-0001");
            write(&path, &std::fs::read_to_string(&path).unwrap().replace("- [x] 구현", "- [ ] 구현"));
        }, TO_CLOSE, Refuses(&["완료 조건(DoD) 미마감 — T-0001 (1건)"]), None),
        State { follow: &["pm session assign qa"], ..state("26", |lab| {
            passed(lab);
            lab.open_integration();
            failing(lab);
            assert!(closing(lab).contains("실패"));
        }, &[(STUCK, "C-coupon. 전체 시험이 실패했다: `git rev-parse --verify nope` 종료 128 (커밋 ")], Closes, Some("실패: `git rev-parse --verify nope`")) },
        State { follow: &["pm session assign developer T-0001"], ..state("27", |lab| {
            write(&lab.shop_remote().join("a/x.txt"), "처음\n");
            passed(lab);
            lab.open_integration();
            lab.slots.git(&lab.shop_remote(), &["add", "-A"]);
            someone_changes(lab, &["a/x.txt"]);
            assert!(closing(lab).contains("재배치 충돌"));
        }, &[(STUCK, "work/shop_1. 재배치 충돌. ")], Refuses(&["재배치 충돌. 통합 브랜치의 새 변경과 겹친다.\n  a/x.txt   (T-0001, developer)", DEVELOP_CONFLICT]), Some("재배치 충돌")) },
        state("28", redesigned, &[("구현 맡기기", "T-0001 (tier: normal): ")], Refuses(&[]), Some("T-0001 는 설계를 다시 낸 뒤 구현을 내지 않았다. `pm session assign developer T-0001 '<글>'`")),
        state("29", |lab| {
            redesigned(lab);
            let developer = given(lab, "developer", "T-0001");
            change(lab, &developer, "새 설계\n");
            lab.fill_round(&developer, "T-0001/04-developer.md", "새 설계대로");
            lab.shell(&developer, "pm session submit").ok();
        }, TO_REVIEW, Refuses(&[]), None),
        state("30", needs_design, &[("설계 맡기기", "T-0001 (design: required): `pm session assign architect T-0001 '<글>'`")], Refuses(&[]), Some("T-0001 에 설계 라운드가 없다 (design: required). 먼저 맡긴다: `pm session assign architect T-0001 '<글>'`")),
        state("31", |lab| { needs_design(lab); design(lab, "T-0001/01-architect.md"); }, &[("설계 리뷰 맡기기", "T-0001: `pm session assign code-reviewer T-0001 --design '<글>'`")], Refuses(&[]), Some("를 아직 리뷰하지 않았다: `pm session assign code-reviewer T-0001 --design '<글>'`")),
        state("31 (1.x)", |lab| { needs_design(lab); design(lab, "T-0001/01-architect.md"); to_v1(lab); }, &[("설계 리뷰 맡기기", "T-0001: ")], Refuses(&[]), Some("를 아직 리뷰하지 않았다: ")),
        state("32", |lab| {
            passed(lab);
            to_v1(lab);
            let done = std::fs::read_to_string(claimed(lab, "T-0001")).unwrap().replace("status: claimed", "status: done");
            write(&lab.board().join("tickets/done/T-0001-x.md"), &done);
            std::fs::remove_file(claimed(lab, "T-0001")).unwrap();
            // 다른 하나는 PM 이 직접 하는 티켓이라 리뷰를 맡길 것이 T-0001 뿐이다.
            lab.ticket("T-0002", "pm-direct", "n/a");
            lab.cluster(&["T-0001", "T-0002"]);
            write(&claimed(lab, "T-0002"), &std::fs::read_to_string(claimed(lab, "T-0002")).unwrap().replace("- [ ] 구현", "- [x] 구현"));
            lab.commit_board("하나가 먼저 끝난 1.x 의 묶음");
        }, &[("리뷰 맡기기", "가 있음. `pm board reopen T-0001 --reason '<사유>'`, `pm board claim T-0001 --task main` 뒤에 `pm session assign code-reviewer C-coupon '<글>'`"), ("직접 고치기", "T-0002. ")], Refuses(&["C-coupon. 제출을 거치지 않은 커밋 "]), Some("T-0001 는 끝난 티켓이다 (done). 다시 맡기려면 `pm board reopen T-0001 --reason '<사유>'` 뒤에 맡긴다")),
        // 표에 없는 하나: 설계를 따로 리뷰하지 않고 구현의 리뷰까지 끝난 티켓은 지금처럼 닫힌다.
        state("설계 리뷰 없이 통과", |lab| {
            passed(lab);
            let path = claimed(lab, "T-0001");
            write(&path, &std::fs::read_to_string(&path).unwrap().replace("design: n/a", "design: required"));
            lab.commit_board("설계가 필요하다고 적음");
        }, TO_CLOSE, Closes, None),
    ]
}

const DEVELOP_CONFLICT: &str = "맡기기: `pm session assign developer T-0001 '재배치 충돌을 푼다.'`";

/// 상태 하나를 만들어 네 자리를 견준다.
fn check(index: usize, state: &State) {
    let lab = SessionLab::new(&format!("next-state-{index}"));
    let conf = lab.home.join(".project_manager/local.conf");
    write(&conf, &format!("{}delegate.qa.harness=claude\ndelegate.qa.model=sonnet\n", std::fs::read_to_string(&conf).unwrap()));
    lab.cluster(&["T-0001"]);
    write(&claimed(&lab, "T-0001"), &std::fs::read_to_string(claimed(&lab, "T-0001")).unwrap().replace("- [ ] 구현", "- [x] 구현"));
    lab.commit_board("티켓 하나");
    lab.open_pm();
    (state.build)(&lab);
    let name = state.name;
    let shown = lab.shell(PM_SESSION, "pm session").ok();
    let lines = work_lines(&shown);
    let matches = lines.len() == state.next.len() && lines.iter().zip(state.next).all(|((label, text), (wanted, part))| label == wanted && text.contains(part));
    assert!(matches, "[{name}] 할 일 목록 {lines:#?}\n바란 것 {:#?}", state.next);

    // 다음 일이 아닌 것을 맡기라고 하지 않는다.
    let only_shown = |told: &str| commands_of(told).into_iter().filter(|command| command.starts_with("pm session assign")).all(|command| shown.contains(command));
    let run = lab.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task {TASK} --why '까닭' --dry-run")).run.unwrap();
    match &state.finish {
        Closes => assert_eq!(run.code, 0, "[{name}] {}", run.err),
        Refuses(parts) => {
            assert_eq!(run.code, 1, "[{name}] {}{}", run.out, run.err);
            for (label, text) in lines.iter().filter(|(label, _)| label != "종결" && label != "직접 고치기") {
                let same = if label == STUCK { format!("- {text}\n") } else { format!("- {label}: {text}\n") };
                assert!(run.err.contains(&same) || parts.contains(&DEVELOP_CONFLICT), "[{name}] {same}\n{}", run.err);
            }
            assert!(parts.iter().all(|part| run.err.contains(part)), "[{name}] {parts:?}\n{}", run.err);
            assert!(only_shown(&run.err), "[{name}] {}", run.err);
        }
    }

    let review = REVIEW.replace('`', "");
    if let Some(part) = state.review {
        let refused = lab.shell(PM_SESSION, &review).exits(1);
        assert!(refused.contains(part) && only_shown(&refused), "[{name}] {part}\n{refused}");
    }
    // 보인 명령은 그 자리에서 받아들여진다.
    let mut followed = Vec::new();
    if let Some((_, text)) = lines.first() {
        for command in commands_of(text) {
            if state.follow.is_empty() || state.follow.iter().any(|start| command.starts_with(start)) {
                let refused = matches!(state.finish, Refuses(_)) && command.starts_with("pm finish");
                if !refused {
                    let filled = command.replace("<글>", "글").replace("<까닭>", "까닭").replace("<사유>", "사유");
                    let filled = if command.starts_with("pm finish") { format!("{filled} --dry-run") } else { filled };
                    let run = lab.shell(PM_SESSION, &filled).run.unwrap();
                    assert_eq!(run.code, 0, "[{name}] {filled}\n{}{}", run.out, run.err);
                    followed.push(command);
                }
            }
        }
        assert!(!followed.is_empty() || matches!(name, "22 깨진 판정" | "24" | "25"), "[{name}] {text}");
    }
    if state.review.is_none() && !followed.iter().any(|command| command.starts_with("pm session assign")) {
        lab.shell(PM_SESSION, &review).ok();
    }
}

/// 할 일 목록, `pm finish`, 리뷰 맡기기가 같은 다음 일을 말하고, 보인 명령은 받아들여진다. 상태마다 홈 하나라 나누어 돌린다.
#[test]
fn every_place_names_the_same_next_work() {
    const WORKERS: usize = 4;
    let states = states();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(state) = states.get(index) else { break };
                if std::panic::catch_unwind(|| check(index, state)).is_err() {
                    failed.lock().unwrap().push(state.name);
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "어긋난 상태 {}개: {failed:?}", failed.len());
}

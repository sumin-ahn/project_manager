//! 인자 없는 `pm` 의 지금 할 수 있는 일과 다른 일(스킬 설계 3.2절).

use crate::common::Tmp;
use crate::session_support::{write, SessionLab, PM_SESSION, TASK};
use crate::shipped_docs::command_problems;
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

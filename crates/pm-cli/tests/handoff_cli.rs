//! `pm handoff` 시험(스킬 설계 3.5절). 거절, 함께 올리는 문서, 차수, 다시 부르기, 닿지 못하는 원격.

use crate::session_support::{write, SessionLab, PM_SESSION, SLOT, TASK};
use pm_infra::pool_store::edit_records;

const LOG: &str = ".project_manager/wiki/log/current.md";
const ROADMAP: &str = ".project_manager/wiki/roadmap.md";
const GONE: &str = ".project_manager/wiki/gone.md";
const TEXT: &str = "다음: T-0002 를 맡긴다.";
const HANDOFF: &str = "pm handoff --task main --user-ack main";

fn handoff(lab: &SessionLab, text: &str) -> crate::session_support::ToolRun {
    lab.shell(PM_SESSION, &format!("{HANDOFF} '{text}'"))
}

/// 이 task 의 인계 머리의 차수들.
fn numbers(log: &str) -> Vec<String> {
    log.lines().filter(|line| line.contains("] handoff | PM ") && line.contains("(task:main)")).map(|line| line.split("PM ").nth(1).unwrap().split('차').next().unwrap().to_string()).collect()
}

/// 티켓 하나를 종결한 기록과 파일.
fn finished(lab: &SessionLab, id: &str) {
    let log = lab.read(LOG);
    write(&lab.home.join(LOG), &format!("{log}\n## [2026-12-24] feat | [[{id}]] — 쿠폰 칸 (task:main)\n\n- 끝냄\n"));
    let (from, to) = (lab.board().join(format!("tickets/claimed/{id}-x.md")), lab.board().join(format!("tickets/done/{id}-x.md")));
    let ticket = std::fs::read_to_string(&from).unwrap().replace("status: claimed", "status: done");
    write(&to, &ticket);
    std::fs::remove_file(from).unwrap();
}

fn is_open(lab: &SessionLab) -> bool {
    !lab.row("pm").session.is_empty()
}

/// 까닭을 모두 한 번에 내고 아무것도 바꾸지 않는다. 글이 까닭일 때만 적을 것과 예가 붙는다.
#[test]
fn every_reason_is_listed_and_nothing_changes() {
    let lab = SessionLab::opened("claude", "handoff-reasons");
    write(&lab.slot().join("api/order.py"), "누가 고쳤는지 모르는 것\n");
    let before = (lab.read(LOG), lab.slots.leases());
    let shown = lab.shell(PM_SESSION, "pm handoff --task main").exits(1);
    assert!(shown.starts_with("멈춤: 3가지가 걸린다.\n  - 사용자의 확인이 없다."), "{shown}");
    for part in ["\n  - 인계 글이 없다\n", "\n  - work/shop_1 에 누가 고쳤는지 모르는 변경이 있다: api/order.py. ", "--add api/order.py`", "`--force-handoff`\n적을 것 ", "\n예:\npm handoff --task main --user-ack main - <<'EOF'\n"] {
        assert!(shown.contains(part), "{part}\n{shown}");
    }
    let one = handoff(&lab, TEXT).exits(1);
    assert!(one.starts_with("멈춤: work/shop_1 에 누가") && !one.contains("적을 것"), "{one}");
    let wrong = lab.pm(None, &["handoff", "--task", TASK, "--user-ack", "other", "--force-handoff", TEXT]).exits(1);
    assert!(wrong.starts_with("멈춤: 사용자의 확인이 없다."), "{wrong}");
    let long = lab.shell_with(PM_SESSION, &format!("{HANDOFF} --force-handoff -"), &"가".repeat(3_001)).exits(1);
    assert!(long.starts_with("멈춤: 인계 글이 3001자다."), "{long}");
    let there = lab.pm(None, &["handoff", "--task", "nope", TEXT]).exits(1);
    assert_eq!(there, "멈춤: task nope 가 없다. 있는 task: main\n");
    assert_eq!((lab.read(LOG), lab.slots.leases()), before);

    let out = lab.shell(PM_SESSION, &format!("{HANDOFF} --force-handoff '{TEXT}'")).ok();
    assert!(out.contains("  남긴 변경        work/shop_1: api/order.py (표시 없음)\n"), "{out}");
    assert!(lab.read(LOG).ends_with("\n- 남긴 변경: work/shop_1 의 api/order.py\n"), "{}", lab.read(LOG));
    assert!(lab.slot().join("api/order.py").exists());
}

/// 작업 폴더를 하나도 만들지 않은 새 프로젝트에서도 PM 이 문서를 고친다. `pm` 이 처음 쓴 대여 기록을 검사 훅이 읽는다.
#[test]
fn a_home_without_a_slot_lets_the_pm_edit() {
    let lab = SessionLab::new("handoff-noslot");
    std::fs::remove_file(lab.leases_path()).unwrap();
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.home.join(ROADMAP), "첫 일\n").ok();
    lab.shell(PM_SESSION, "pm session").ok();
}

/// 잘못 친 옵션을 글로 읽어 인계하거나 기록하거나 묶음을 끝내지 않는다. `- ` 로 시작하는 글과 표준 입력은 받는다.
#[test]
fn a_mistyped_option_is_not_read_as_the_text() {
    let lab = SessionLab::opened("claude", "handoff-option");
    let before = (lab.read(LOG), lab.slots.leases());
    for command in [HANDOFF, "pm log add note '제목'", "pm board idea new '제목'", "pm finish --cluster C-work --task main --why"] {
        for option in ["--dryrun", "--auto-trigger=1"] {
            let shown = lab.shell(PM_SESSION, &format!("{command} {option}")).exits(2);
            assert!(shown.contains(option) && shown.contains("옵션"), "{command} {option}\n{shown}");
        }
    }
    assert_eq!((lab.read(LOG), lab.slots.leases()), before);
    assert!(is_open(&lab) && !lab.board().join("ideas").exists());
    lab.shell_with(PM_SESSION, "pm log add note '옵션' -", "--dryrun\n").ok();
    assert!(lab.read(LOG).ends_with("\n--dryrun\n"), "{}", lab.read(LOG));
    for text in ["- 다음: T-0002 를 맡긴다.", "--dryrun 을 쓰면 안 바뀐다"] {
        lab.shell(PM_SESSION, &format!("pm log add note '글' '{text}'")).ok();
        assert!(lab.read(LOG).ends_with(&format!("\n{text}\n")), "{}", lab.read(LOG));
    }
    handoff(&lab, "- 다음: T-0002 를 맡긴다.").ok();
    assert!(!is_open(&lab));
}

/// 한 줄로 인계 항목과 이 세션이 고친 문서가 원격에 있고 task 가 닫힌다. 다른 세션의 것은 이름만 보인다.
#[test]
fn one_line_shares_the_records_and_closes_the_task() {
    let lab = SessionLab::new("handoff-one");
    for name in ["roadmap", "status", "loose", "gone"] {
        write(&lab.home.join(format!(".project_manager/wiki/{name}.md")), "처음\n");
    }
    write(&lab.home.join(".project_manager/wiki/pm_state.md"), "옛 상태\n");
    lab.add_remote();
    lab.open_pm();
    lab.pm(None, &["config", "task", "todo", "add", TASK, "환불 문구 정하기"]).ok();
    let developer = lab.assigned("developer", "T-0002");
    lab.edit(&developer, &lab.slot().join("a/x.txt"), "쿠폰\n").ok();
    finished(&lab, "T-0001");
    for rel in [ROADMAP, GONE] {
        lab.edit(PM_SESSION, &lab.home.join(rel), "고침\n").ok();
    }
    std::fs::remove_file(lab.home.join(GONE)).unwrap();
    for name in ["status", "loose", "pm_state"] {
        write(&lab.home.join(format!(".project_manager/wiki/{name}.md")), "고침\n");
    }
    let status = ".project_manager/wiki/status.md".to_string();
    let role = lab.row("developer").id;
    edit_records(&lab.engine_home(), |records| {
        records.home_editing.push((status.clone(), role));
        Ok(())
    })
    .unwrap();

    let preview = lab.shell(PM_SESSION, &format!("pm handoff --task main --dry-run '{TEXT}'")).ok();
    assert!(preview.contains("PM 1차 (task:main)") && preview.contains(&format!("올릴 문서: {GONE} (지움), {ROADMAP}\n")) && is_open(&lab), "{preview}");
    assert!(numbers(&lab.read(LOG)).is_empty());

    let out = lab.shell_with(PM_SESSION, &format!("{HANDOFF} -"), &format!("{TEXT}\r\n둘째 줄\r\n")).ok();
    for part in [
        "인계 기록: 1차 (task main), log 를 올림\n",
        "  이 세션의 일     끝난 티켓 T-0001. 열린 티켓 T-0002\n",
        "  열린 할 일       1건\n",
        "  다른 세션의 일   T-0002 developer 가 일하는 중 (work/shop_1)\n",
        &format!("  함께 올린 문서   {GONE} (지움), {ROADMAP}\n"),
        &format!("{status} (developer 가 고치는 중)"),
        ".project_manager/wiki/loose.md (표시 없음)",
        "  남긴 변경        work/shop_1: a/x.txt (developer 가 고치는 중)\n",
        "다음 세션의 첫 줄: `pm bootstrap --task main`\n",
    ] {
        assert!(out.contains(part), "{part}\n{out}");
    }
    let log = lab.read(LOG);
    assert_eq!(lab.remote_text(LOG), log);
    let entry = &log[log.find("\n## [").unwrap()..];
    let entry = &entry[entry.find("] handoff | ").unwrap()..];
    assert!(entry.starts_with(&format!("] handoff | PM 1차 (task:main) → 다음 PM 세션\n\n{TEXT}\n둘째 줄\n\n- 끝난 티켓: T-0001\n- 열린 티켓: T-0002\n- 작업 폴더 {SLOT}: task/coupon ")), "{entry}");
    assert!(entry.ends_with("\n- 열린 할 일: 1. 환불 문구 정하기\n") && !entry.contains('\r'), "{entry}");
    assert_eq!(lab.remote_text(ROADMAP), "고침\n");
    assert_eq!(lab.slots.git(&lab.home_remote(), &["ls-tree", "--name-only", "main", GONE]), "");
    for kept in ["status", "loose", "pm_state"] {
        let rel = format!(".project_manager/wiki/{kept}.md");
        assert_ne!(lab.remote_text(&rel), "고침\n");
        assert_eq!(lab.read(&rel), "고침\n");
    }
    assert!(!is_open(&lab) && lab.records().home_editing == [(status, role)], "{}", lab.slots.leases());
    let lease = lab.records().leases.remove(0);
    assert!(lease.git.is_some(), "다음 시작이 견줄 슬롯의 git 상태");

    // 다음 시작의 차수와 직전 인계.
    let next = lab.shell(PM_SESSION, "pm bootstrap --task main").ok();
    assert!(next.contains("PM 2차") && next.contains("둘째 줄") && !next.contains("pm_state"), "{next}");
}

/// 같은 글을 다시 부르면 항목을 더하지 않고 닫는다. 올린 뒤 닫기 전에 끊긴 인계도 그렇다. 글이 다르거나 티켓이 더 끝났으면 다음 차수다.
#[test]
fn calling_again_closes_without_a_second_entry() {
    let lab = SessionLab::new("handoff-again");
    lab.add_remote();
    lab.open_pm();
    finished(&lab, "T-0002");
    handoff(&lab, TEXT).ok();
    let log = lab.read(LOG);
    // 기록만 앞으로 돌려, 올린 뒤 닫지 못한 상태를 만든다.
    edit_records(&lab.engine_home(), |records| {
        records.sessions.iter_mut().filter(|row| row.is_pm()).for_each(|row| row.session = PM_SESSION.to_string());
        Ok(())
    })
    .unwrap();
    let out = handoff(&lab, TEXT).ok();
    assert!(out.starts_with("인계 기록: 1차 (task main), 이미 올라가 있음\n") && !is_open(&lab), "{out}");
    assert!(out.contains("  이 세션의 일     끝난 티켓 T-0002. "), "log 에 적힌 것을 말한다\n{out}");
    assert_eq!(lab.read(LOG), log);
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.home.join(ROADMAP), "더 고침\n").ok();
    let out = handoff(&lab, TEXT).ok();
    assert!(out.starts_with("인계 기록: 1차 (task main), 문서를 올림\n"), "{out}");
    assert_eq!((lab.read(LOG), lab.remote_text(ROADMAP)), (log, "더 고침\n".to_string()));
    // 닫힌 task 에도 고친 글을 다시 남길 수 있다.
    assert!(lab.pm(None, &["handoff", "--task", TASK, "--user-ack", TASK, "고친 글"]).ok().starts_with("인계 기록: 2차 (task main), log 를 올림\n"));
    finished(&lab, "T-0001");
    assert!(lab.pm(None, &["handoff", "--task", TASK, "--user-ack", TASK, "고친 글"]).ok().contains("끝난 티켓 T-0001."));
    assert_eq!(numbers(&lab.remote_text(LOG)), ["1", "2", "3"]);
}

/// 차수는 보관 조각과, 다른 PC 가 먼저 올린 항목까지 센다. 두 항목이 모두 남는다.
#[test]
fn numbers_follow_the_archive_and_the_other_pc() {
    let lab = SessionLab::new("handoff-numbers");
    write(&lab.home.join(".project_manager/wiki/log/archive/0001-2026-11.md"), "## [2026-11-01] handoff | PM 43차 (task:main) → 다음 PM 세션\n\n- <!-- PM: 채울 것 -->\n");
    lab.add_remote();
    let other = lab.slots.tmp.0.join("other-pc");
    lab.slots.git(&lab.slots.tmp.0, &["clone", "-q", lab.home_remote().to_str().unwrap(), other.to_str().unwrap()]);
    let theirs = "\n## [2026-12-24] handoff | PM 41차 (task:main) → 다음 PM 세션\n\n다른 PC 의 글\n";
    write(&other.join(LOG), &format!("{}{theirs}", lab.read(LOG)));
    for args in [&["commit", "-q", "-am", "다른 PC"][..], &["push", "-q"]] {
        lab.slots.git(&other, args);
    }
    lab.open_pm();
    let out = handoff(&lab, TEXT).ok();
    assert!(out.starts_with("인계 기록: 44차 (task main), log 를 올림\n"), "{out}");
    let shared = lab.remote_text(LOG);
    assert_eq!(numbers(&shared), ["41", "44"]);
    assert!(shared.contains("다른 PC 의 글") && shared.contains(TEXT), "{shared}");
}

/// 원격에 닿지 못하면 항목, task, 문서, 표시가 그대로다. 닿으면 같은 명령이 끝낸다.
#[test]
fn an_unreachable_remote_changes_nothing() {
    let lab = SessionLab::new("handoff-net");
    lab.add_remote();
    lab.open_pm();
    lab.edit(PM_SESSION, &lab.home.join(ROADMAP), "고침\n").ok();
    let away = lab.slots.tmp.0.join("away.git");
    std::fs::rename(lab.home_remote(), &away).unwrap();
    let before = (lab.read(LOG), lab.read(ROADMAP), lab.records().home_editing, lab.row("pm").session, lab.slots.git(&lab.home, &["rev-parse", "HEAD"]));
    let shown = handoff(&lab, TEXT).exits(1);
    assert!(shown.contains("원격에 닿지 못했다") && shown.contains("task main 는 열려 있고 고친 문서는 그대로다"), "{shown}");
    assert_eq!((lab.read(LOG), lab.read(ROADMAP), lab.records().home_editing, lab.row("pm").session, lab.slots.git(&lab.home, &["rev-parse", "HEAD"])), before);
    std::fs::rename(&away, lab.home_remote()).unwrap();
    handoff(&lab, TEXT).ok();
    assert_eq!((lab.remote_text(ROADMAP).as_str(), numbers(&lab.remote_text(LOG)).len()), ("고침\n", 1));
}

/// PM 행이 없는 task 도 터미널에서 닫는다. 끝낸 task 는 되살리는 명령을 말하고, 되살린 뒤의 차수는 이어진다. 폴더가 없어진 슬롯은 막지 않는다.
#[test]
fn closed_ended_and_reopened_tasks() {
    let lab = SessionLab::new("handoff-ended");
    let solo = |text: &str| lab.pm(None, &["handoff", "--task", "solo", "--user-ack", "solo", text]);
    lab.pm(None, &["config", "task", "new", "solo"]).ok();
    let out = solo("첫 글").ok();
    assert!(out.starts_with("인계 기록: 1차 (task solo) (원격이 없어 커밋까지)\n") && out.contains("  이 세션의 일     끝난 티켓 없음. 열린 티켓 없음\n"), "{out}");
    lab.pm(None, &["config", "task", "end", "solo"]).ok();
    assert_eq!(solo("둘째 글").exits(1), "멈춤: task solo 는 끝나 보관했다. 되살린다: `pm config task reopen solo`\n");
    lab.pm(None, &["config", "task", "reopen", "solo"]).ok();
    assert!(solo("둘째 글").ok().starts_with("인계 기록: 2차 (task solo)"));

    lab.open_pm();
    std::fs::rename(lab.slot(), lab.slots.tmp.0.join("moved")).unwrap();
    handoff(&lab, TEXT).ok();
    assert!(lab.read(LOG).contains(&format!("- 작업 폴더 {SLOT}: 폴더 없음\n")));
    // 깨진 기록과 없는 log 는 지어내지 않고 멈춘다.
    let records = lab.slots.leases();
    std::fs::write(lab.leases_path(), "{broken").unwrap();
    assert!(lab.pm(None, &["handoff", "--task", TASK, "--user-ack", TASK, TEXT]).exits(1).contains("worktree-leases.json"));
    std::fs::write(lab.leases_path(), records).unwrap();
    std::fs::remove_file(lab.home.join(LOG)).unwrap();
    assert_eq!(lab.pm(None, &["handoff", "--task", TASK, "--user-ack", TASK, "다른 글"]).run.unwrap().code, 1);
    assert!(!lab.home.join(LOG).exists());
}

/// 인계의 날짜는 이 PC 의 날짜다. 두 시간대는 25시간 떨어져 언제나 다른 날이다.
#[cfg(unix)]
#[test]
fn the_date_is_the_local_one() {
    let lab = SessionLab::opened("claude", "handoff-date");
    let date = |zone: &str| {
        let mut command = lab.pm_command(None, &["handoff", "--task", TASK, "--dry-run", TEXT]);
        command.env("TZ", zone);
        let run = lab.run_with(command, "");
        assert_eq!(run.code, 0, "{run:?}");
        run.out.split_once("## [").unwrap_or_else(|| panic!("{run:?}")).1.split(']').next().unwrap().to_string()
    };
    let (east, west) = (date("XXX-14"), date("XXX+11"));
    assert!(east > west, "{east} {west}");
}

/// 빌린 슬롯이 둘이면 줄도, 다음 시작이 견줄 git 상태도 둘이다. 검증 방법을 읽지 못하는 슬롯은 까닭을 적고, 끝나지 않은 티켓은 끝난 것으로 적지 않는다.
#[test]
fn every_slot_and_only_finished_tickets_are_written() {
    let lab = SessionLab::new("handoff-slots");
    lab.pm(None, &["config", "worktree", "add", "shop", "--user-ack", "shop"]).ok();
    lab.pm(None, &["config", "alloc", "shop", "--task", TASK]).ok();
    lab.pm(None, &["config", "task", "branch", TASK, "shop_2", "task/free", "--from", "main"]).ok();
    lab.open_pm();
    finished(&lab, "T-0001");
    write(&lab.home.join(LOG), &format!("{}\n## [2026-12-24] feat | [[T-0002]] — 아직 (task:main)\n\n- 하는 중\n", lab.read(LOG)));
    let areas = lab.slots.areas();
    let text = std::fs::read_to_string(&areas).unwrap();
    let wrong = text.replace(&format!("command: {}", crate::session_support::PASSING_VERIFY), "틀린 표기");
    assert_ne!(wrong, text);
    write(&areas, &wrong);
    let out = handoff(&lab, TEXT).ok();
    assert!(out.contains("끝난 티켓 T-0001. 열린 티켓 T-0002\n"), "{out}");
    let log = lab.read(LOG);
    assert!(log.contains("\n- 끝난 티켓: T-0001\n- 열린 티켓: T-0002\n"), "{log}");
    for place in [format!("{SLOT}: {} ", crate::session_support::BRANCH), "work/shop_2: task/free ".to_string()] {
        let line = log.lines().find(|line| line.starts_with(&format!("- 작업 폴더 {place}"))).unwrap_or_else(|| panic!("{place}\n{log}"));
        assert!(line.contains(", 알 수 없음. "), "{line}");
    }
    let leases = lab.records().leases;
    assert_eq!(leases.len(), 2);
    assert!(leases.iter().all(|lease| lease.git.is_some()), "{}", lab.slots.leases());
}

/// 다른 PC 가 확정한 조사를 고치던 인계는 받은 뒤의 규칙이 멈춘다. 원격과 log 는 그대로다.
#[test]
fn a_spike_sealed_on_the_other_pc_is_not_overwritten() {
    let lab = SessionLab::new("handoff-sealed");
    let spike = ".project_manager/wiki/raw/spikes/coupon-2026-12-01.md";
    let draft = format!("---\nstatus: draft\n---\n\n# 쿠폰\n{}끝\n", "줄\n".repeat(20));
    write(&lab.home.join(spike), &draft);
    lab.add_remote();
    let other = lab.slots.tmp.0.join("other-pc");
    lab.slots.git(&lab.slots.tmp.0, &["clone", "-q", "-b", "main", lab.home_remote().to_str().unwrap(), other.to_str().unwrap()]);
    // 시작할 때 받으므로, 연 뒤에 올라온 것이라야 인계가 처음 받는다.
    lab.open_pm();
    write(&other.join(spike), &draft.replace("status: draft", "status: sealed (2026-12-24)"));
    for args in [&["commit", "-q", "-am", "확정"][..], &["push", "-q"]] {
        lab.slots.git(&other, args);
    }
    let mine = format!("{draft}더 적음\n");
    lab.edit(PM_SESSION, &lab.home.join(spike), &mine).ok();
    let before = (lab.slots.git(&lab.home_remote(), &["rev-parse", "main"]), lab.read(LOG));
    let shown = handoff(&lab, TEXT).exits(1);
    assert!(shown.contains(&format!("{spike}: 확정한 조사는 고치지 않는다")), "{shown}");
    assert_eq!((lab.slots.git(&lab.home_remote(), &["rev-parse", "main"]), lab.read(LOG)), before);
    assert!(is_open(&lab) && lab.read(spike).ends_with("더 적음\n"));
}

/// 올리기 앞, 올리는 중, 올린 뒤의 Ctrl+C 는 모두 130 이고 무엇이 남았는지 말한다. 항목은 하나이고 같은 명령이 task 를 닫는다.
#[cfg(unix)]
#[test]
fn ctrl_c_says_what_is_left_and_the_same_command_ends_it() {
    use crate::common::fake_exec::write_executable;
    for (tag, hook, end) in [("before", "", 0), ("during", "pre-receive", 0), ("refused", "pre-receive", 1), ("after", "post-receive", 0)] {
        let lab = SessionLab::new(&format!("handoff-int-{tag}"));
        lab.add_remote();
        lab.open_pm();
        let folder = lab.slots.tmp.0.join("interrupt");
        std::fs::create_dir_all(&folder).unwrap();
        // 훅은 `pm` 의 번호를 적은 파일을 기다렸다가 한 번만 보낸다.
        let (pid, sent) = (folder.join("pid"), folder.join("sent"));
        let send = format!("if [ ! -e '{1}' ]; then n=0; while [ ! -s '{0}' ] && [ $n -lt 1000 ]; do sleep 0.02; n=$((n+1)); done; kill -INT \"$(cat '{0}')\"; : > '{1}'; fi", pid.display(), sent.display());
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("git")).find(|path| path.is_file()).unwrap();
        if hook.is_empty() {
            write_executable(&folder.join("git"), format!("#!/bin/sh\n'{}' \"$@\"\nrc=$?\ncase \"$*\" in *\"rev-parse HEAD\"*) {send} ;; esac\nexit $rc\n", real.display()));
        } else {
            write_executable(&lab.home_remote().join("hooks").join(hook), format!("#!/bin/sh\n{send}\nexit {end}\n"));
        }
        let head = || lab.slots.git(&lab.home_remote(), &["rev-parse", "main"]);
        let at = head();
        let mut command = lab.pm_command(Some(PM_SESSION), &["handoff", "--task", TASK, "--user-ack", TASK, TEXT]);
        if hook.is_empty() {
            let inherited = command.get_envs().find(|(name, _)| *name == "PATH").and_then(|(_, value)| value).unwrap().to_os_string();
            command.env("PATH", std::env::join_paths(std::iter::once(folder.clone()).chain(std::env::split_paths(&inherited))).unwrap());
        }
        let child = command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        write(&pid, &child.id().to_string());
        let output = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(130), "{tag}\n{err}");
        assert!(sent.exists() && is_open(&lab), "{tag}");
        let shared = tag == "during" || tag == "after";
        if shared {
            assert_eq!(numbers(&lab.remote_text(LOG)), ["1"], "{tag}");
            assert!(err.contains("[중단] Ctrl+C. 인계 1차는 올라가 있고 task main 는 열려 있다.") && err.contains(HANDOFF), "{tag}\n{err}");
        } else {
            assert_eq!(head(), at, "{tag}");
            let said = if tag == "before" { "[중단] Ctrl+C. 바뀐 것은 없다." } else { "인계하지 않았다. task main 는 열려 있고" };
            assert!(err.contains(said), "{tag}\n{err}");
        }
        if end != 0 {
            std::fs::remove_file(lab.home_remote().join("hooks").join(hook)).unwrap();
        }
        let out = handoff(&lab, TEXT).ok();
        assert!(out.starts_with(if shared { "인계 기록: 1차 (task main), 이미 올라가 있음\n" } else { "인계 기록: 1차 (task main), log 를 올림\n" }), "{tag}\n{out}");
        assert!(!is_open(&lab) && numbers(&lab.remote_text(LOG)) == ["1"], "{tag}");
    }
}

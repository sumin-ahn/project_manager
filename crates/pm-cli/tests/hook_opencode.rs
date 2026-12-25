//! `pm hook opencode <이름>` 이 하는 일마다 하나와 막지 않아야 할 것(AT-009).

use crate::session_support::{object, shipped, text, write, SessionLab, OPENCODE_PM, SLOT};
use pm_pycompat::pyjson::JValue;
use std::path::Path;

const PM: &str = OPENCODE_PM;
const CHILD: &str = "ses_child000000000000000000001";
/// 사용자에게 물어야 하는 명령.
const DISCARD: &str = "git checkout -- a/x.txt";
const PRINCIPLES: &str = ".project_manager/wiki/pm_principles.md";

/// 출하 원칙과 대화 한도 기록이 있는 OpenCode 홈. PM 은 등록해 두었다.
fn lab(tag: &str) -> SessionLab {
    let lab = SessionLab::of("opencode", tag);
    lab.open_pm();
    lab.opencode_context(PM);
    write(&lab.home.join(PRINCIPLES), &shipped(PRINCIPLES));
    write(&lab.home.join(".project_manager/.local/ctx-budget.json"), crate::hook_cli::BUDGET_RECORD);
    lab
}

/// 셸 도구의 판정 글(빈 글은 통과).
fn shell_in(lab: &SessionLab, session: &str, root: &str, folder: &Path, command: &str) -> String {
    let input = object(&[("command", text(command)), ("workdir", text(&folder.display().to_string()))]);
    lab.opencode_hook("tool", session, root, &[("tool_name", text("shell")), ("tool_input", input)]).exits_with(0)
}

fn prompt(lab: &SessionLab, session: &str, root: &str, words: &str) -> String {
    lab.opencode_hook("prompt", session, root, &[("prompt", text(words)), ("cwd", text(&lab.slot().display().to_string()))]).exits_with(0)
}

fn step(lab: &SessionLab, session: &str, root: &str, input: i64) -> String {
    let tokens = object(&[("input", JValue::Int(input.into())), ("output", JValue::Int(0.into()))]);
    lab.opencode_hook("event", session, root, &[("type", text("session.step.ended")), ("tokens", tokens)]).exits_with(0)
}

/// 거부 글이 사용자에게 적으라고 한 한 줄. 명령 자리에 `command` 를 넣는다.
fn grant_line(denial: &str, command: &str) -> String {
    const SLOT_OF_COMMAND: &str = "<명령 원문>";
    let line = denial.split('`').find(|part| part.ends_with(SLOT_OF_COMMAND)).unwrap_or_else(|| panic!("허용 안내가 없다: {denial}"));
    line.replace(SLOT_OF_COMMAND, command)
}

fn local_files(lab: &SessionLab, folder: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(lab.home.join(".project_manager/.local").join(folder)) else { return Vec::new() };
    let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).filter(|name| name.ends_with(".json")).collect();
    names.sort();
    names
}

/// 거부는 글로 돌아오고, 허용 줄을 적으면 그 명령이 한 번만 지나간다. 경고와 허용 안내는 다음 모델 호출에 한 번 나온다. 셸 명령의 `workdir` 이
/// 판정 폴더다.
#[test]
fn denials_warnings_and_grants() {
    let lab = lab("oc-grant");
    let slot = lab.slot();
    let removal = DISCARD;
    let denial = shell_in(&lab, PM, PM, &slot, removal);
    assert!(denial.starts_with("[git-check/deny] "), "{denial}");
    assert_eq!(lab.opencode_context(PM), "", "막힌 까닭은 도구의 답으로 이미 갔다");
    assert_eq!(prompt(&lab, PM, PM, &grant_line(&denial, removal)), "");
    let notice = lab.opencode_context(PM);
    assert!(notice.contains("사용자가 폴더") && notice.contains(removal), "{notice}");
    assert_eq!(shell_in(&lab, PM, PM, &slot, removal), "");
    assert_ne!(shell_in(&lab, PM, PM, &slot, removal), "", "허용은 한 번이다");
    // 빈 명령의 허용은 입력을 막는다.
    assert_ne!(prompt(&lab, PM, PM, &grant_line(&denial, "")), "");

    lab.opencode_context(PM);
    assert_eq!(shell_in(&lab, PM, PM, &lab.home, "git -C $WHERE push origin main"), "");
    let warned = lab.opencode_context(PM);
    assert!(warned.contains("[git-check/warn] "), "{warned}");
    assert_eq!(lab.opencode_context(PM), "");
    let ended = lab.opencode_hook("event", PM, PM, &[("type", text("session.other"))]);
    assert_eq!((ended.0.code, ended.0.out.as_str()), (1, ""));
}

/// 자식 세션과 역할 세션의 허용 줄, 줄 머리가 아닌 허용 줄은 기록하지 않는다.
#[test]
fn grants_from_the_wrong_place_are_not_recorded() {
    let lab = lab("oc-forged");
    let (slot, removal) = (lab.slot(), DISCARD);
    let line = grant_line(&shell_in(&lab, PM, PM, &slot, removal), removal);
    assert_eq!(prompt(&lab, CHILD, PM, &line), "");
    assert_eq!(lab.opencode_context(CHILD), "");
    assert_eq!(prompt(&lab, PM, PM, &format!("이렇게 적는다 \"{line}\"")), "");
    assert_ne!(shell_in(&lab, PM, PM, &slot, removal), "");

    let role = &lab.assigned("developer", "T-0001");
    assert_eq!(prompt(&lab, role, role, &line), "");
    let told = lab.opencode_context(role);
    assert!(told.contains("PM 세션에"), "{told}");
    assert_ne!(shell_in(&lab, PM, PM, &slot, removal), "");
}

/// 찬 정도의 안내는 구간마다 한 번이고, 압축이 끝나면 앞의 안내를 버리고 다시 켜진다. 압축은 log 와 checkpoint 를 남기지 않는다. 자식 세션과
/// 역할 세션은 안내가 없다.
#[test]
fn guidance_once_per_level_and_again_after_compaction() {
    let lab = lab("oc-ctx");
    let log = lab.home.join(".project_manager/wiki/log/current.md");
    let before = std::fs::read(&log).unwrap();
    assert_eq!(step(&lab, CHILD, PM, 198_000), "");
    assert_eq!((lab.opencode_context(CHILD), lab.opencode_context(PM)), (String::new(), String::new()));
    step(&lab, PM, PM, 198_000);
    let full = lab.opencode_context(PM);
    assert!(full.contains('%'), "{full}");
    step(&lab, PM, PM, 198_500);
    assert_eq!(lab.opencode_context(PM), "", "같은 구간은 한 번이다");
    lab.compact(PM);
    step(&lab, PM, PM, 198_000);
    assert_ne!(lab.opencode_context(PM), "", "압축 뒤에는 다시 켜진다");
    // 압축 앞에 담긴 안내는 압축 뒤에 나오지 않는다.
    lab.compact(PM);
    step(&lab, PM, PM, 198_000);
    let recovery = lab.compact(PM);
    assert!(recovery.contains("pm"), "{recovery}");
    assert_eq!(lab.opencode_context(PM), "");
    assert_eq!(lab.opencode_hook("event", CHILD, PM, &[("type", text("session.compaction.ended"))]).exits_with(0), "");
    assert_eq!(std::fs::read(&log).unwrap(), before);
    // 음수 토큰은 0 이 아니라 까닭이다. 막지 않는다.
    step(&lab, PM, PM, -1);
    let failed = lab.opencode_context(PM);
    assert!(failed.contains("[ctx-guard] 판정 실패("), "{failed}");

    let role = "ses_role000000000000000000001";
    lab.shell(role, "pm session join developer --task main").ok();
    lab.opencode_context(role);
    step(&lab, role, role, 198_000);
    assert_eq!(lab.opencode_context(role), "");
    let seen = pm_infra::session_store::read_seen(&lab.engine_home(), role).unwrap().unwrap();
    assert_eq!((seen.pct, seen.model.as_deref()), (Some(99), Some("ollama/glm")));
}

/// 출하 원칙은 맞는 도구 호출에서 다음 모델 호출에 한 번 나온다. 자식 세션과 막힌 호출은 원칙을 쓰지 않는다. 읽지 않은 메시지는 알리지 않는다.
#[test]
fn principles_are_recalled_once() {
    let lab = lab("oc-principle");
    let slot = lab.slot();
    let before = local_files(&lab, "principle-recall");
    shell_in(&lab, CHILD, PM, &lab.home, "pm board new X");
    shell_in(&lab, PM, PM, &slot, DISCARD);
    assert_eq!(local_files(&lab, "principle-recall"), before);
    shell_in(&lab, PM, PM, &lab.home, "python3 tools/board.py new X");
    assert_eq!(lab.opencode_context(PM), "");
    shell_in(&lab, PM, PM, &lab.home, "pm board new X");
    let recalled = lab.opencode_context(PM);
    assert!(recalled.contains("[principle-recall]"), "{recalled}");
    shell_in(&lab, PM, PM, &lab.home, "pm board new X");
    assert_eq!(lab.opencode_context(PM), "");

    let role = "ses_role000000000000000000001";
    lab.shell(role, "pm session join developer --task main").ok();
    lab.opencode_context(role);
    lab.shell(role, "pm session send pm '물음'");
    assert!(lab.row("pm").mail_to > lab.row("pm").read_to, "{SLOT}");
    assert_eq!(lab.opencode_context(PM), "");
}

/// 읽을 수 없는 입력은 종료 1 이고 표준 출력이 비어 있다(플러그인이 도구 호출과 입력을 막는다).
#[test]
fn unreadable_input_is_an_error() {
    let lab = lab("oc-input");
    for (name, extra) in [
        ("tool", vec![("tool_name", text("shell")), ("tool_input", text("x"))]),
        ("tool", vec![("tool_name", text("shell")), ("tool_input", object(&[])), ("cwd", text("relative"))]),
        ("context", vec![("root_id", text(""))]),
        ("prompt", Vec::new()),
    ] {
        let run = lab.opencode_hook(name, PM, PM, &extra).0;
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{name}: {}", run.err);
    }
}

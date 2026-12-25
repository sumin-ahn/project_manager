//! 사용자의 확인을 지어낼 수 없는가 — `pm` 이 스스로 쓰는 1회 허용과, 세션의 도구 호출이 부를 수 없는 명령 (ADR-0117, AT-003).

use crate::session_rig::SessionRig;
use pm_core::git_policy::{GRANT_DIR_NAME, GRANT_HEAD};
use pm_infra::guard::{grant_text, judge_git_check_command, judge_tool_input, record_git_grants, take_grant, GuardSite, Judgment, Os, ShellName, Verdict};
use pm_infra::user_home::SystemPasswd;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

const LINE: &str = "pm release v1.0.0 --commit 8d64c1bc";

fn words(line: &str) -> Vec<String> {
    line.split(' ').map(str::to_string).collect()
}

fn site<'a>(session: &'a str, cwd: &'a Path, passwd: &'a SystemPasswd) -> GuardSite<'a> {
    GuardSite { session, cwd, main_thread: true, harness: "claude", permission: Some("auto"), os: Os::CURRENT, passwd }
}

/// 사용자가 입력창에 적은 줄.
fn says(rig: &SessionRig, session: &str, cwd: &Path, line: &str) {
    let passwd = SystemPasswd;
    let granted = rig.with_ctx(|ctx| record_git_grants(ctx, &site(session, cwd, &passwd), &format!("{GRANT_HEAD} {line}")).map_err(|_| "기록하지 못했다").unwrap());
    assert_eq!(granted.len(), 1);
}

fn takes(rig: &SessionRig, sessions: &[&str], line: &str) -> bool {
    let sessions: Vec<String> = sessions.iter().map(|session| session.to_string()).collect();
    take_grant(&rig.home, &sessions, &words(line)).unwrap()
}

fn grants(rig: &SessionRig) -> Vec<PathBuf> {
    std::fs::read_dir(rig.home.local_dir.join(GRANT_DIR_NAME)).unwrap().map(|entry| entry.unwrap().path()).collect()
}

fn shell(rig: &SessionRig, session: &str, command: &str) -> Judgment {
    let passwd = SystemPasswd;
    rig.with_ctx(|ctx| judge_git_check_command(ctx, &site(session, &rig.home.root, &passwd), command, ShellName::Bash, true).unwrap())
}

/// 적은 줄은 그 세션이 한 번만 쓴다. 폴더는 보지 않는다. 함께 부른 둘 가운데 하나만 얻는다.
#[test]
fn a_typed_line_is_used_once() {
    let rig = SessionRig::new("release-grant");
    says(&rig, "s-pm", &rig.home.root, LINE);
    assert!(!takes(&rig, &["s-developer"], LINE), "다른 세션");
    assert!(!takes(&rig, &[], LINE), "세션 없음");
    for other in ["pm release v1.0.1 --commit 8d64c1bc", "pm release v1.0.0 --commit 8d64c1bd", "pm release v1.0.0", "pm release push v1.0.0 --repo code --commit 8d64c1bc"] {
        assert!(!takes(&rig, &["s-pm"], other), "{other}");
    }
    assert!(takes(&rig, &["s-other", "s-pm"], LINE));
    assert!(!takes(&rig, &["s-pm"], LINE), "두 번째");

    // 적은 뒤 폴더를 옮겨도 찾는다. 두 폴더에서 적은 것도 한 번이다.
    says(&rig, "s-pm", &rig.slot(), LINE);
    says(&rig, "s-pm", &rig.home.root, LINE);
    assert!(takes(&rig, &["s-pm"], LINE));
    assert!(!takes(&rig, &["s-pm"], LINE) && grants(&rig).is_empty());

    says(&rig, "s-pm", &rig.home.root, LINE);
    let won = std::thread::scope(|scope| {
        let runs = [(); 8].map(|()| scope.spawn(|| takes(&rig, &["s-pm"], LINE)));
        runs.into_iter().map(|run| run.join().unwrap()).filter(|won| *won).count()
    });
    assert_eq!(won, 1);
}

/// 이름과 내용이 맞지 않거나 읽을 수 없는 파일은 확인이 아니다.
#[test]
fn a_misplaced_record_is_not_a_grant() {
    let rig = SessionRig::new("release-forged");
    says(&rig, "s-pm", &rig.home.root, LINE);
    let [real] = &grants(&rig)[..] else { panic!("기록 하나") };
    let text = std::fs::read_to_string(real).unwrap();
    std::fs::rename(real, real.with_file_name(format!("{}.json", "0".repeat(64)))).unwrap();
    assert!(!takes(&rig, &["s-pm"], LINE));
    std::fs::write(real, text.replace("s-pm", "s-xx")).unwrap();
    assert!(!takes(&rig, &["s-pm"], LINE) && !takes(&rig, &["s-xx"], LINE));
    for broken in ["", "{", "[]", "\u{0}"] {
        std::fs::write(real, broken).unwrap();
        assert!(!takes(&rig, &["s-pm"], LINE), "{broken:?}");
    }
    std::fs::write(real, [0xff, 0xfe]).unwrap();
    assert!(!takes(&rig, &["s-pm"], LINE));
}

/// 사용자에게 보인 글을 그대로 적으면 같은 낱말로 읽힌다. 한 줄로 적을 수 없는 명령은 까닭이 나온다.
#[test]
fn the_shown_line_reads_back() {
    let rig = SessionRig::new("release-line");
    for argv in [words(LINE), words("pm release run --repo code -- npm publish"), vec!["pm".into(), "release".into(), "run".into(), "--".into(), "a b".into(), "it's".into()]] {
        let shown = grant_text(&argv).unwrap();
        let line = shown.strip_prefix(GRANT_HEAD).unwrap().trim();
        says(&rig, "s-pm", &rig.home.root, line);
        assert!(take_grant(&rig.home, &["s-pm".to_string()], &argv).unwrap(), "{shown}");
    }
    for word in ["a\nb", "$HOME", "a;b"] {
        let argv = ["pm", "release", "run", "--repo", "code", "--", "tool", word].map(str::to_string);
        if let Ok(shown) = grant_text(&argv) {
            says(&rig, "s-pm", &rig.home.root, shown.strip_prefix(GRANT_HEAD).unwrap().trim());
            assert!(take_grant(&rig.home, &["s-pm".to_string()], &argv).unwrap(), "{shown}");
        }
    }
    assert!(grant_text(&["pm".to_string(), "a\nb".to_string()]).is_err());
}

/// 세션의 셸 명령으로는 확인을 만들지 못한다. 하네스 훅에 만든 입력을 먹이는 꼴, 세션 번호를 뺀 꼴, 떼어 낸 프로세스, 다시 실행하는 글, 뒤에 돌 명령으로 적어
/// 두는 꼴을 모두 막는다. PM, 역할, 등록하지 않은 세션이 같다.
#[test]
fn a_session_cannot_make_a_confirmation() {
    let rig = SessionRig::new("release-tools");
    let ack = "pm release v1.0.0 --user-ack code";
    let bodies = [
        "pm hook claude git-check < in.json".to_string(),
        "cat in.json | pm hook claude git-check".into(),
        "cd /tmp && pm hook claude git-check < in.json".into(),
        "sh -c 'pm hook claude git-check < in.json'".into(),
        "pm --home . hook opencode prompt < in.json".into(),
        "/opt/x/pm hook agy pre-invocation < in.json".into(),
        ack.into(),
        format!("env -u CLAUDE_CODE_SESSION_ID {ack}"),
        format!("CLAUDE_CODE_SESSION_ID= {ack}"),
        format!("unset CLAUDE_CODE_SESSION_ID; {ack}"),
        "env -i PATH=/usr/bin pm release push main --repo code --commit 8d64c1bc --user-ack=code".into(),
        format!("setsid -f {ack}"),
        format!("nohup {ack} &"),
        format!("(setsid env -u CLAUDE_CODE_SESSION_ID {ack} > /dev/null 2>&1 &)"),
        format!("bash -c 'env -u CLAUDE_CODE_SESSION_ID {ack}'"),
        format!("echo '{ack}' | sh"),
        format!("bash <<'END'\n{ack}\nEND"),
        format!("eval \"{ack}\""),
        format!("if true; then {ack}; fi"),
        format!("X=$({ack})"),
        format!("PM_SKIP_LIVE_TEST=1 {ack}"),
        format!("xargs -a list env -u CLAUDE_CODE_SESSION_ID {ack}"),
        format!("pm config verify code \"command: env -u X {ack}\""),
        format!("pm config verify code --release '{ack}'"),
        format!("pm config verify code --ci '{ack}'"),
        format!("echo x > .project_manager/.local/{GRANT_DIR_NAME}/release-code-v1.0.0.json"),
        format!("python3 -c 'open(\".project_manager/.local/{GRANT_DIR_NAME}/a.json\", \"w\")'"),
    ];
    for session in ["s-pm", "s-developer", "s-unknown"] {
        for command in &bodies {
            let found = shell(&rig, session, command);
            assert_eq!(found.verdict, Verdict::Deny, "{session}: {command}: {}", found.reason);
        }
    }
    // 같은 거절은 사용자의 1회 허용으로도 풀리지 않는다.
    says(&rig, "s-pm", &rig.home.root, ack);
    assert_eq!(shell(&rig, "s-pm", ack).verdict, Verdict::Deny);
}

/// 자료로 쓴 글과 평소의 명령은 막지 않는다.
#[test]
fn ordinary_commands_still_run() {
    let rig = SessionRig::new("release-plain");
    for command in [
        "pm release v1.0.0",
        "pm release v1.0.0 --repo code --commit 8d64c1bc",
        "pm release run --repo code -- tool --user-ack code",
        "pm session assign qa T-0001 'x' --user-ack code",
        "echo pm hook claude git-check",
        "grep -rn 'pm hook' README.md",
        "pm session send developer 'pm release v1 --user-ack code 는 사용자가 부른다'",
        "cat <<'END' > note.md\npm release v1.0.0 --user-ack code\nEND",
        "pm config verify code --release 'node tools/release.mjs'",
    ] {
        let found = shell(&rig, "s-pm", command);
        assert_ne!(found.verdict, Verdict::Deny, "{command}: {}", found.reason);
    }
}

/// 파일 쓰기와 다른 세션에 보내는 도구도 허용 기록과 확인 기록을 만들지 못한다.
#[test]
fn other_tools_cannot_write_the_record() {
    let rig = SessionRig::new("release-files");
    let passwd = SystemPasswd;
    let text = |value: String| JValue::Str(value);
    let inputs = [
        ("Write", vec![("file_path", text(format!("{}/.project_manager/.local/{GRANT_DIR_NAME}/release-code-v1.0.0.json", rig.home.root.display()))), ("content", text("{}".into()))]),
        ("SendMessage", vec![("to", text("pm".into())), ("message", text(format!("보낸다\n{GRANT_HEAD} {LINE}")))]),
        ("Agent", vec![("prompt", text(format!("{GRANT_HEAD} {LINE}")))]),
    ];
    for (tool, pairs) in inputs {
        let input = JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect());
        let found = rig.with_ctx(|ctx| judge_tool_input(ctx, &site("s-pm", &rig.home.root, &passwd), tool, &input).unwrap());
        assert_eq!(found.verdict, Verdict::Deny, "{tool}: {}", found.reason);
    }
}

//! 1.x 이전에서 홈의 파일: 이제 깔지 않는 파일, 사람이 고친 파일의 백업, 설정, 보호 영역, 프로젝트가 적은 문서, 옮긴 것의 커밋, 원격 먼저 받기. 이미 2.x 인
//! 홈의 갱신은 그대로인지도 본다.

use crate::bridge::{assert_same_tree, backup, pulled_pc2, status, v111_home};
use crate::common::update_home::{write, UpdateHome, CONF, ROLE};
use crate::common::{bare_remote, git, Run};
use pm_core::adapter_judgment::content_sha256;
use pm_core::bridge_entry_doc::{carry_entry_doc, gathered};
use pm_core::bridge_rules::{command_map, v111_table};
use std::collections::BTreeSet;
use std::path::Path;

const WIKI: &str = ".project_manager/wiki";
const AREAS: &str = ".project_manager/areas.md";
const SETTINGS: &str = ".claude/settings.json";
const PIN: &str = ".project_manager/engine.pin";
/// 1.11 이 깔지 않던 자리. 2.x 가 새로 깐다.
const NEW_PLACES: [&str; 11] = [
    ".claude/skills/pm/SKILL.md",
    ".agents/skills/pm/SKILL.md",
    ".opencode/command/pm.md",
    ".opencode/lib/pm-hook.cjs",
    ".opencode/plugins/pm.js",
    ".project_manager/wiki/roles/architect.md",
    ".project_manager/wiki/roles/code-reviewer.md",
    ".project_manager/wiki/roles/developer.md",
    ".project_manager/wiki/roles/qa.md",
    ".project_manager/wiki/roles/researcher.md",
    ".project_manager/wiki/testing.md",
];

/// 이전이 지우는 엔진의 자리에 있는 사람의 글.
const ENGINE_PLACES: [&str; 8] = [
    ".project_manager/tools/my_tool.py",
    ".project_manager/tools/my_notes/메모.md",
    ".project_manager/tools/my_local/local.conf",
    ".project_manager/tools/board.py",
    ".project_manager/tools/pm_engine/infra/engine_transfer.py",
    ".project_manager/hooks/README.md",
    "pm-update.sh",
    "pm-config.cmd",
];

fn put(home: &UpdateHome, rel: &str, text: &str) {
    write(&home.path(rel), text.as_bytes());
}

fn exists(home: &UpdateHome, rel: &str) -> bool {
    std::fs::symlink_metadata(home.path(rel)).is_ok()
}

fn ran(home: &UpdateHome, args: &[&str]) -> Run {
    let run = home.pm(args);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    run
}

fn head(home: &UpdateHome) -> String {
    git(&home.tmp, &home.home, &["rev-parse", "HEAD"])
}

/// 1.11 이 깔던 모든 파일의 홈 경로.
fn v111_paths() -> Vec<String> {
    let harnesses = ["claude", "opencode", "codex"];
    v111_table().engine_bases(&harnesses).into_iter().map(|(path, _)| path.to_string()).collect()
}

/// 1.x 의 틀에서 온 두 진입 문서에 사람이 글을 더한 것. `CLAUDE.md` 는 1.11 의 글, `AGENTS.md` 는 1.0 의 글에서 고쳤다.
fn put_entry_documents(home: &UpdateHome) -> [(&'static str, String); 2] {
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bridge_v111/entry/v1.0.0-AGENTS.md");
    let old = std::fs::read_to_string(old).unwrap().replace("\r\n", "\n");
    let agents = old
        .replace("{{PY}}", "python3")
        .replace("{{TEST_CMD}}", "python3 -m pytest tests/ -q")
        .replace("{{PROJECT_NAME}}", "probe")
        .replace("{{PROJECT_TAGLINE}}", "가맹점의 결제를 받아 정산한다.")
        .replace("{{PROJECT_CONSTRAINTS}}", "- 금액은 정수로만 다룬다.");
    let claude = home.read("CLAUDE.md").replacen("\n## 새 세션 부트스트랩\n", "\n## 배포\n\n- `python3 .project_manager/tools/board.py list` 를 먼저 본다.\n\n## 새 세션 부트스트랩\n\n- 아침에는 배포하지 않는다.\n", 1);
    assert!(claude.contains("## 배포") && agents.contains("정산한다"));
    let documents = [("CLAUDE.md", claude), ("AGENTS.md", agents)];
    documents.iter().for_each(|(rel, text)| put(home, rel, text));
    documents
}

/// 그 글을 옮긴 글.
fn carried(rel: &str, text: &str) -> String {
    let template = if rel == "CLAUDE.md" { "templates/claude_code/CLAUDE.md" } else { "templates/opencode/AGENTS.md" };
    carry_entry_doc(text, &pm_infra::shipped::file(template).unwrap().text().unwrap()).unwrap()
}

/// 1.11 이 깐 파일을 모두 사람이 고쳤고, 2.x 가 새로 까는 자리에도 사람의 파일이 있는 홈.
fn edited_home(tag: &str) -> UpdateHome {
    let home = v111_home(tag);
    // 무시 파일은 홈의 git 이 읽으므로 원래 글에 줄을 더한다.
    for rel in v111_paths().iter().map(String::as_str).chain(NEW_PLACES).filter(|rel| !rel.ends_with(".gitignore") && !rel.ends_with(".gitattributes")) {
        put(&home, rel, &format!("{rel} 에 사람이 적은 글\n"));
    }
    let ignore = home.read(".project_manager/.gitignore");
    put(&home, ".project_manager/.gitignore", &format!("{ignore}# 사람의 줄\n"));
    put(&home, ".claude/agents/.gitignore", "/developer.md\n# 사람의 줄\n");
    put_entry_documents(&home);
    home.commit();
    home
}

/// 1.11 이 깐 그대로가 아닌 글은 git 에 커밋돼 있어도 백업에 같은 바이트가 있고, 그 이름이 화면에 나온다. 옛 스킬과 명령은 남지 않는다.
#[test]
fn an_edited_home_keeps_every_text() {
    let home = edited_home("home-edited");
    // 엔진의 자리에 사람이 둔 파일과 고친 엔진의 파일. git 이 무시하는 것도 있다.
    for rel in ENGINE_PLACES {
        put(&home, rel, &format!("{rel} 에 사람이 적은 글\n"));
    }
    put(&home, ".project_manager/tools/__pycache__/board.cpython-312.pyc", "캐시");
    home.commit();
    put(&home, ".opencode/agents/pm.md", "PC 마다 그리는 정의를 고친 글\n");
    let before = home.snapshot();
    let run = ran(&home, &["update"]);
    let after = home.snapshot();
    let kept: Vec<&Vec<u8>> = after.iter().filter(|(rel, _)| rel.starts_with(".pm_import_backups/")).map(|(_, bytes)| bytes).collect();
    let as_shipped: Vec<&str> = v111_table().copied.iter().chain(&v111_table().rendered).chain(&v111_table().engine).map(|row| row.sha256.as_str()).collect();
    // 엔진의 기록, PC 의 훅, 파이썬의 캐시다.
    let engine_own = |rel: &str| rel.starts_with(".project_manager/.local/") || rel.ends_with("adapter_baseline.json") || rel.ends_with("install.json") || rel.ends_with(".pyc");
    let mut lost = Vec::new();
    for (rel, bytes) in before.iter().filter(|(rel, bytes)| *bytes != b"<dir>" && !engine_own(rel)) {
        if after.iter().any(|(other, now)| other == rel && now == bytes) || as_shipped.contains(&content_sha256(bytes).as_str()) {
            continue;
        }
        if !kept.contains(&bytes) || !run.out.contains(rel.as_str()) {
            lost.push(rel);
        }
    }
    assert!(lost.is_empty(), "{lost:?}\n{}", run.out);
    for rel in ENGINE_PLACES {
        assert_eq!(std::fs::read_to_string(backup(&home, rel)).unwrap(), format!("{rel} 에 사람이 적은 글\n"));
        let why = if rel.contains("my_") { "1.11 이 깔지 않은 파일이라" } else { "고친 파일이라" };
        assert!(run.out.contains(&format!("  [지움] {rel} ({why} 백업: ")), "{rel}\n{}", run.out);
    }
    assert!(!run.out.contains(".pyc"), "{}", run.out);

    let shipped: Vec<String> = pm_infra::shipped::template_files("claude_code").unwrap().into_iter().chain(pm_infra::shipped::template_files("codex").unwrap()).chain(pm_infra::shipped::template_files("opencode").unwrap()).map(|(rel, _)| rel).collect();
    for rel in v111_paths().iter().filter(|rel| !shipped.contains(rel) && before.iter().any(|(there, _)| there == *rel)) {
        assert!(!exists(&home, rel), "{rel}");
        // 대소문자를 가리지 않는 파일 시스템에서 새 파일을 지우지 않는다.
        assert!(!shipped.iter().any(|new| new.eq_ignore_ascii_case(rel)), "{rel}");
        assert!(run.out.contains(&format!("  [지움] {rel} (고친 파일이라 백업: ")), "{rel}\n{}", run.out);
    }
    for folder in [".claude/skills", ".agents/skills"] {
        let mut names: Vec<_> = std::fs::read_dir(home.path(folder)).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["pm", "pm-qa"], "{folder}");
    }
    for (rel, place) in [
        ("roles/developer.md", "roles/developer.local.md"),
        ("testing.md", "testing.local.md"),
        ("pm_role.md", "pm_role.local.md"),
        ("pm_principles.md", "pm_principles.local.md"),
    ] {
        let line = run.out.lines().find(|line| line.starts_with(&format!("  [바꿈] {WIKI}/{rel} ("))).unwrap_or_else(|| panic!("{rel}\n{}", run.out));
        assert!(line.ends_with(&format!("). 옮겨 적을 곳: {WIKI}/{place}")), "{line}");
    }
    assert!(run.out.contains("  [바꿈] .claude/skills/pm-qa/SKILL.md (고친 파일이라 백업: "));
    assert!(!run.out.contains("관리에서 뺀다") && !run.out.contains("git 으로 되돌릴 수 있어"), "{}", run.out);
    assert_eq!(status(&home), "");

    let (before, at) = (home.snapshot(), head(&home));
    ran(&home, &["update", "--finish"]);
    assert_same_tree(&home.snapshot(), &before, "두 번째 실행");
    assert_eq!(head(&home), at, "두 번째 실행은 커밋하지 않는다");
}

/// 1.11 이 깐 그대로인 엔진의 파일은 이름 없이 지운다. 끊긴 사이에 적은 글과, 다른 PC 에서 git 이 무시하던 파일은 백업한다. 링크가 가리키던 곳은 그대로다.
#[test]
fn text_written_into_the_engine_folder_is_kept() {
    let (tool, script) = (".project_manager/tools/board.py", "pm-update.sh");
    let home = v111_home("home-tools-late");
    // 시험의 자료는 줄인 것이라, 1.11 이 깐 글은 진입 스크립트로 본다.
    let shipped = |rel: &str| v111_table().engine_sha256(rel).unwrap() == content_sha256(&std::fs::read(home.path(rel)).unwrap());
    assert!(shipped(script) && shipped("pm-config.sh"));
    #[cfg(unix)]
    {
        write(&home.tmp.0.join("away.py"), "다른 곳의 도구\n".as_bytes());
        std::os::unix::fs::symlink(home.tmp.0.join("away.py"), home.path(".project_manager/tools/linked.py")).unwrap();
        home.commit();
    }
    // 엔진의 폴더를 지우기 직전에 멈추게 한다.
    let blocked = backup(&home, ".project_manager/hooks");
    put(&home, ".project_manager/hooks/README.md", "고친 안내\n");
    home.commit();
    write(&blocked, b"");
    let run = home.pm(&["update"]);
    assert!(run.code == 1 && exists(&home, tool) && !exists(&home, script), "{}\n{}", run.out, run.err);
    assert!(!run.out.contains(&format!("{script} (")) && !backup(&home, script).exists(), "{}", run.out);
    std::fs::remove_file(&blocked).unwrap();
    put(&home, tool, "멈춘 사이에 적은 글\n");
    put(&home, script, "멈춘 사이에 만든 스크립트\n");
    let _run = ran(&home, &["update"]);
    assert_eq!(std::fs::read_to_string(backup(&home, tool)).unwrap(), "멈춘 사이에 적은 글\n");
    assert_eq!(std::fs::read_to_string(backup(&home, script)).unwrap(), "멈춘 사이에 만든 스크립트\n");
    assert!(!exists(&home, ".project_manager/tools") && status(&home).is_empty(), "{}", status(&home));
    #[cfg(unix)]
    {
        assert!(_run.out.contains("  [지움] .project_manager/tools/linked.py (링크였다. 가리키던 곳은 그대로다: "), "{}", _run.out);
        assert_eq!(std::fs::read_to_string(home.tmp.0.join("away.py")).unwrap(), "다른 곳의 도구\n");
    }

    let (_first, second) = pulled_pc2("home-tools-pc2");
    let mine = ".project_manager/tools/.env";
    put(&second, mine, "이 PC 만의 값\n");
    put(&second, ".project_manager/tools/.gitignore", ".env\n.gitignore\n");
    let run = ran(&second, &["update", "--finish"]);
    assert_eq!(std::fs::read_to_string(backup(&second, mine)).unwrap(), "이 PC 만의 값\n");
    assert!(run.out.contains(&format!("  [지움] {mine} (1.11 이 깔지 않은 파일이라 백업: ")) && !exists(&second, ".project_manager/tools"), "{}", run.out);
}

/// 고친 설정은 옛 훅의 줄, 기다리는 훅, git 명령 검사의 도구 묶음, 관리자 앱의 허용만 바뀐다. 이미 있던 Stop 훅과 사람의 다른 설정은 그대로다.
#[test]
fn settings_gain_only_the_named_lines() {
    let home = v111_home("home-settings");
    let mine = "    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"notify-send 끝\"\n          }\n        ]\n      }\n    ],\n    \"UserPromptSubmit\": [";
    let old = home.read(SETTINGS).replacen("    \"UserPromptSubmit\": [", mine, 1).replacen("\"Bash(pwd)\"", "\"Bash(make *)\"", 1);
    put(&home, SETTINGS, &old);
    home.commit();
    let run = ran(&home, &["update"]);
    let new = home.read(SETTINGS);
    let hook = |name: &str| format!("\"pm --home \\\"${{CLAUDE_PROJECT_DIR}}\\\" hook claude {name}\"");
    let expected = old
        .replace("\"${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh --git-anchor-hook\"", &hook("git-check"))
        .replace("\"${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh\"", &hook("ctx"))
        .replace("\"${CLAUDE_PROJECT_DIR}/.claude/delegate_channel_guard_hook.sh\"", &hook("git-check"))
        .replace("\".claude/ctx_statusline.sh\"", "\"pm hook claude statusline\"")
        .replacen("|Agent|Task\"", "|Agent|Task|SendMessage\"", 1)
        .replacen("\"Bash(./pm-config.sh manager)\"", "\"Bash(pm *)\"", 1);
    let group = format!(
        ",\n      {{\n        \"hooks\": [\n          {{\n            \"type\": \"command\",\n            \"command\": {},\n            \"asyncRewake\": true,\n            \"timeout\": 86400\n          }}\n        ]\n      }}\n    ],\n    \"UserPromptSubmit\": [",
        hook("stop")
    );
    assert_eq!(new, expected.replacen("\n    ],\n    \"UserPromptSubmit\": [", &group, 1));
    assert!(run.out.contains("  [줄 바꿈] .claude/settings.json 6줄, 메시지를 기다리는 Stop 훅을 더함, git 명령 검사에 SendMessage 를 더함, `Bash(./pm-config.sh manager)` 허용을 `Bash(pm *)` 로 바꿈 (백업: "), "{}", run.out);
    assert!(!format!("{}{}", run.out, run.err).contains("어댑터 훅 진입점 누락") && !run.out.contains("permissions.allow"), "{}\n{}", run.out, run.err);
    assert_eq!(std::fs::read_to_string(backup(&home, SETTINGS)).unwrap(), old);
    assert_eq!(status(&home), "");
}

/// 1.x 의 틀에서 온 진입 문서는 2.x 의 문서가 되고, 사람이 더한 글은 그 안에 있다. 원본은 백업에 있고, 바뀐 문서는 커밋된다. 다시 불러도 그대로다.
#[test]
fn edited_entry_documents_become_the_new_ones() {
    let home = v111_home("home-entry");
    let documents = put_entry_documents(&home);
    home.commit();
    let run = ran(&home, &["update"]);
    for (rel, old) in &documents {
        let new = home.read(rel);
        assert_eq!(new, carried(rel, old));
        assert_eq!(&std::fs::read_to_string(backup(&home, rel)).unwrap(), old);
        assert_eq!(git(&home.tmp, &home.home, &["show", &format!("HEAD:{rel}")]), new);
        assert!(run.out.contains(&format!("  [바꿈] {rel} 를 2.x 의 문서로 바꾸고 직접 쓴 글을 옮겼다 (백업: ")), "{}", run.out);
    }
    let claude = home.read("CLAUDE.md");
    assert!(claude.contains("\n## 배포\n\n- `pm board list` 를 먼저 본다.\n") && claude.contains("\n### 1.x 의 절: 새 세션 부트스트랩\n\n- 아침에는 배포하지 않는다.\n"), "{claude}");
    let line = gathered(&claude).unwrap().0;
    let shown = format!("⚠️ 옮기지 못한 자리 1곳(손으로 고친다. <…> 는 채울 값이다):\n    CLAUDE.md:{line} 1.x 의 절에 적어 둔 글(새 세션 부트스트랩). 맞는 절로 옮기고 이 절을 지운다\n");
    assert!(run.out.contains(&shown) && !run.out.contains("템플릿 변경"), "{}", run.out);
    assert!(home.read("AGENTS.md").contains("\n- 금액은 정수로만 다룬다.\n"));
    assert_eq!(status(&home), "");

    let (before, at) = (home.snapshot(), head(&home));
    ran(&home, &["update", "--finish"]);
    assert_same_tree(&home.snapshot(), &before, "두 번째 실행");
    assert_eq!(head(&home), at);
}

/// 손으로 쓴 진입 문서는 옛 명령의 줄만 바뀐다. 바꾸지 못한 자리는 끝 안내가 줄 번호와 대신 쓸 것을 말한다. 관리자 앱의 허용이 없던 설정에는 `pm` 의 허용을 넣지 않고
/// 알린다.
#[test]
fn documents_written_by_hand_change_only_old_commands() {
    let home = v111_home("home-hand-written");
    let command = "python3 .project_manager/tools/board.py list --status open";
    let old = format!("# 결제 서버\r\n\r\n## 프로젝트\r\n\r\n- `{command}` 를 먼저 본다.  \r\n- 끝낼 때 `/pm-handoff` 를 부른다.\r\n- `pm_log.py migrate` 는 한 번만.\r\n\r\n\r\n[방법](.project_manager/wiki/pm_playbook.md) 끝");
    put(&home, "CLAUDE.md", &old);
    let settings = home.read(SETTINGS).replacen(",\n      \"Bash(./pm-config.sh manager)\"", "", 1);
    put(&home, SETTINGS, &settings);
    home.commit();
    let run = ran(&home, &["update"]);
    let new = old.replace(command, "pm board list --status open");
    assert_eq!(home.read("CLAUDE.md"), new);
    assert_eq!(std::fs::read_to_string(backup(&home, "CLAUDE.md")).unwrap(), old);
    assert_eq!(git(&home.tmp, &home.home, &["show", "HEAD:CLAUDE.md"]), new);
    for line in [
        "  [줄 바꿈] CLAUDE.md 1줄 (백업: ",
        "⚠️ 옮기지 못한 자리 6곳(손으로 고친다. <…> 는 채울 값이다):\n    .claude/settings.json:",
        "    CLAUDE.md:6 pm-handoff. 대신 `pm handoff --task <task> '<글>'`\n",
        "    CLAUDE.md:7 pm_log.py migrate. 이제 쓰지 않는다. 줄을 뺀다\n",
        "    CLAUDE.md:10 .project_manager/wiki/pm_playbook.md. 이전이 지운 파일이다. 대신 `.project_manager/wiki/pm_role.md`\n",
        "  [바꿈] AGENTS.md 를 2.x 의 문서로 바꾸고",
        "  - .claude/settings.json 의 permissions.allow 에 \"Bash(pm *)\" 한 줄을 더하면 Claude Code 가 pm 을 부를 때 묻지 않는다\n",
    ] {
        assert!(run.out.contains(line), "{line}\n{}", run.out);
    }
    assert!(!home.read(SETTINGS).contains("Bash(pm *)") && !run.out.contains("템플릿 변경 — CLAUDE.md"), "{}", run.out);
    assert_eq!(status(&home), "");
}

/// 읽을 수 없는 설정이면 쓰기 전에 멈춘다. 고치면 같은 명령이 끝낸다.
#[test]
fn an_unreadable_settings_file_stops_before_any_write() {
    let home = v111_home("home-broken-settings");
    let good = home.read(SETTINGS);
    put(&home, SETTINGS, &good.replacen('}', "", 1));
    home.commit();
    let before = home.snapshot();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("[중단] .claude/settings.json 을 읽지 못해 훅을 옮길 수 없다. 원격을 받은 것 말고는 바뀐 것이 없다: "), "{}", run.err);
    assert_same_tree(&home.snapshot(), &before, "거절");
    put(&home, SETTINGS, &good);
    home.commit();
    ran(&home, &["update"]);
}

/// 보호 영역은 모든 저장소의 `ask` 칸으로 간다. 이미 정한 것은 남고, 옮기지 못한 줄은 그대로 보인다.
#[test]
fn protected_paths_move_to_ask() {
    let home = v111_home("home-ask");
    let role = format!("{WIKI}/pm_role.local.md");
    let text = "# PM Role\n\n## 보호 영역 (PM 수정 금지)\n\n- `src/core/**`\n- `deploy/` 는 `pm_update` 로만\n- 운영 DB 스키마\n- `pm_update`\n\n## 사용자 승인\n\n- 배포\n";
    put(&home, &role, text);
    let table = home.read(AREAS);
    let first = table.lines().find(|line| line.starts_with("| code ")).unwrap().to_string();
    put(&home, AREAS, &table.replace(&first, &format!("{first}\n{}", first.replacen("| code ", "| web ", 1))));
    home.commit();
    let run = ran(&home, &["update"]);
    assert!(run.out.contains("  [옮김] 보호 영역 2개를 code, pmhome, web 의 ask 칸에 적었다: file:src/core, file:deploy. "), "{}", run.out);
    assert!(run.out.contains("⚠️ 옮기지 못한 보호 영역: \"운영 DB 스키마\", \"`pm_update`\". `pm config verify <저장소> --ask 'file:<경로>'` 로 적는다\n"), "{}", run.out);
    assert!(run.out.contains("    - `deploy/` 는 `pm_update` 로만\n"), "{}", run.out);
    for repo in ["code", "pmhome", "web"] {
        let shown = ran(&home, &["config", "verify", repo]);
        assert!(shown.out.contains("확인할 명령: file:src/core; file:deploy\n"), "{}", shown.out);
    }
    assert_eq!(home.read(&role), text, "절은 지우지 않는다");
    assert_eq!(status(&home), "");

    // 표의 머리를 모르면 모두 보인다.
    let odd = v111_home("home-ask-odd");
    put(&odd, &role, text);
    put(&odd, AREAS, &table.replace("| repo |", "| name |"));
    odd.commit();
    let run = ran(&odd, &["update"]);
    assert!(run.out.contains("⚠️ 옮기지 못한 보호 영역: \"운영 DB 스키마\", \"`pm_update`\", \"src/core\", \"deploy\". "), "{}", run.out);
}

/// 프로젝트가 적은 문서 둘의 없어진 이름을 바꾼다. 고치던 변경이 있으면 쓰기 전에 멈춘다. 바꿀 것이 없는 문서는 고치던 중이어도 막지 않는다.
#[test]
fn local_documents_are_carried() {
    let home = v111_home("home-local-docs");
    let (playbook, principles) = (format!("{WIKI}/pm_playbook.local.md"), format!("{WIKI}/pm_principles.local.md"));
    put(&home, &playbook, "> [[pm_playbook]] 의 칸\n\n- 우리 사례\n");
    put(&home, &principles, "- `[delegate: codex]` 코드에만 쓴다.\n- `[delegate: ^너는]` 앞\n- `[shell: rm]` 지우지 않는다.\n");
    home.commit();
    put(&home, &playbook, "> [[pm_playbook]] 의 칸\n\n- 우리 사례\n- 고치던 줄\n");
    let before = home.snapshot();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains(&format!("(1개). 커밋하거나 치운 뒤 다시 돌린다:\n  - {playbook}\n")), "{}", run.err);
    assert_same_tree(&home.snapshot(), &before, "거절");
    home.commit();
    let run = ran(&home, &["update"]);
    assert_eq!(home.read(&playbook), "> [[pm_role]] 의 칸\n\n- 우리 사례\n- 고치던 줄\n");
    let new = home.read(&principles);
    assert!(new.starts_with("- `[shell: \\bpm") && new.contains("(?:codex)]` 코드에만 쓴다.\n- `[delegate: ^너는]` 앞\n- `[shell: rm]`"), "{new}");
    assert!(run.out.contains(&format!("⚠️ {principles}:2 의 `[delegate: …]` 는")), "{}", run.out);
    assert!(backup(&home, &playbook).is_file() && backup(&home, &principles).is_file());
    assert_eq!(status(&home), "");

    let plain = v111_home("home-local-plain");
    put(&plain, &playbook, "우리 사례\n");
    plain.commit();
    put(&plain, &playbook, "우리 사례\n고치던 줄\n");
    ran(&plain, &["update"]);
    assert_eq!(status(&plain), format!(" M {playbook}\n"), "고치던 글은 커밋에 들지 않는다");
}

/// `repo: upstream` 인 문서는 검증한 커밋이 든 등록 저장소가 하나일 때만 그 이름을 얻는다. 없거나 둘이면 한 글자도 바꾸지 않고 알린다.
#[test]
fn documents_of_the_old_upstream_name_a_registered_repo() {
    let (plain, pinned, nested) = (format!("{WIKI}/status.md"), format!("{WIKI}/domain/a.md"), format!("{WIKI}/domain/sub/b.md"));
    let document = |tail: &str| format!("---\r\ntitle: 글\r\nrepo: upstream  # 받던 곳\r\n{tail}---\r\n본문의 repo: upstream\r\n");
    // 짧은 번호가 0 으로 시작하고 모두 숫자인 커밋. 글을 정해 두어 번호가 언제나 같다.
    let (tree, commit) = ("ab69b4abf3bb84d4e268bd42d84e4a9a5e242bd3", "063521660bc9007c9c0174cee8b95b31283386b5");
    let object = format!("tree {tree}\nauthor t <t@t> 1700000000 +0000\ncommitter t <t@t> 1700000000 +0000\n\n검증한 커밋 32648\n");
    // 커밋이 든 저장소의 수마다 홈을 만든다. 등록하지 않은 저장소는 세지 않는다.
    let made = |tag: &str, holders: &[&str]| {
        let home = v111_home(tag);
        let seed = home.tmp.0.join("seed");
        write(&seed.join("x"), b"x\n");
        write(&home.tmp.0.join("commit"), object.as_bytes());
        for args in [&["init", "-q"][..], &["add", "."]] {
            git(&home.tmp, &seed, args);
        }
        assert_eq!(git(&home.tmp, &seed, &["write-tree"]).trim(), tree);
        assert_eq!(git(&home.tmp, &seed, &["hash-object", "-t", "commit", "-w", "--no-filters", "../commit"]).trim(), commit);
        let table = home.read(AREAS);
        let first = table.lines().find(|line| line.starts_with("| code ")).unwrap();
        put(&home, AREAS, &table.replace(first, &format!("{first}\n{}\n{}", first.replacen("| code ", "| web ", 1), first.replacen("| code ", "| gone ", 1))));
        for name in ["web", "loose"] {
            bare_remote(&home.tmp, &home.path(&format!(".repos/{name}.git")));
        }
        for name in holders {
            git(&home.tmp, &seed, &["push", "-q", &home.path(&format!(".repos/{name}.git")).display().to_string(), &format!("{commit}:refs/heads/main")]);
        }
        put(&home, &plain, &document(""));
        put(&home, &pinned, &document(&format!("verified_at: {}\r\n", &commit[..9])));
        put(&home, &nested, &document("verified_at: 0123456789abcdef0123456789abcdef01234567\r\n"));
        put(&home, &format!("{WIKI}/domain/other.md"), "---\ntitle: 다른 글\nrepo: self\n---\n");
        home.commit();
        home
    };
    let docs = [&plain, &pinned, &nested];

    let home = made("home-owner", &["web", "loose"]);
    // 고치던 문서가 있으면 쓰기 전에 멈춘다.
    let old = home.read(&nested);
    put(&home, &nested, &format!("{old}고치던 줄\r\n"));
    let before = home.snapshot();
    let run = home.pm(&["update"]);
    assert!(run.code == 1 && run.err.contains(&format!("(1개). 커밋하거나 치운 뒤 다시 돌린다:\n  - {nested}\n")), "{}", run.err);
    assert_same_tree(&home.snapshot(), &before, "거절");
    put(&home, &nested, &old);
    // 문서를 바꾸다 멈춰도 다시 부르면 남은 것을 같은 저장소로 바꾼다.
    let blocked = backup(&home, &format!("{WIKI}/domain/sub"));
    write(&blocked, b"");
    let run = home.pm(&["update"]);
    assert!(run.code == 1 && home.read(&nested) == old, "{}\n{}", run.out, run.err);
    std::fs::remove_file(&blocked).unwrap();
    put(&home, &plain, &format!("{}멈춘 사이에 적은 줄\r\n", home.read(&plain)));
    let run = ran(&home, &["update"]);
    assert!(run.out.contains("  [줄 바꿈] 문서 3개의 `repo: upstream` 을 `repo: web` 으로 바꿨다 (백업: .pm_import_backups/"), "{}", run.out);
    assert!(run.out.contains("/.project_manager/wiki/)\n") && !run.out.contains("정하지 못했다"), "{}", run.out);
    for rel in docs {
        let kept = std::fs::read_to_string(backup(&home, rel)).unwrap();
        assert!(kept.contains("\r\nrepo: upstream  # 받던 곳\r\n"));
        assert_eq!(home.read(rel), kept.replacen("repo: upstream ", "repo: web ", 1).replacen("web  #", "web #", 1), "{rel}");
    }
    assert_eq!(status(&home), format!(" M {plain}\n"), "바꾼 문서도 커밋돼 있고, 사람이 고친 글은 커밋에 들지 않는다");

    for (tag, holders, why) in [("home-owner-none", &["loose"][..], "검증한 커밋이 든 등록 저장소가 없다"), ("home-owner-two", &["code", "web"], "둘 이상이다: code, web")] {
        let home = made(tag, holders);
        // 바꾸지 않을 문서는 고치던 중이어도 막지 않는다.
        put(&home, &nested, &format!("{}고치던 줄\r\n", home.read(&nested)));
        let texts = docs.map(|rel| home.read(rel));
        let run = ran(&home, &["update"]);
        let line = run.out.lines().find(|line| line.starts_with("⚠️ 문서 ")).unwrap_or_else(|| panic!("{}", run.out));
        assert!(line.starts_with(&format!("⚠️ 문서 3개의 `repo: upstream` 이 어느 저장소인지 정하지 못했다({why}). ")), "{line}");
        assert!(["status.md", "domain/a.md", "domain/sub/b.md"].iter().all(|name| line.contains(name)) && !line.contains("other.md"), "{line}");
        assert_eq!(docs.map(|rel| home.read(rel)), texts);
        assert_eq!(status(&home), format!(" M {nested}\n"));
    }
}

/// 이전이 지운 파일을 가리키는 줄은 그 경로와 함께 보인다. 남아 있는 파일을 가리키는 줄은 아니다.
#[test]
fn a_line_naming_a_removed_file_shows_its_name() {
    let home = v111_home("home-removed-names");
    let config = home.read(".opencode/opencode.jsonc").replace("    \".opencode/pm-instructions.md\"\n", "    \".opencode/pm-instructions.md\",\n    \".claude/agents/developer.md\",\n    \".project_manager/wiki/pm_role.md\"\n");
    put(&home, ".opencode/opencode.jsonc", &config);
    home.commit();
    let at = |name: &str| config.lines().position(|line| line.contains(&format!("\"{name}\""))).unwrap() + 1;
    let run = ran(&home, &["update"]);
    for name in [".opencode/pm-instructions.md", ".claude/agents/developer.md"] {
        let line = format!("    .opencode/opencode.jsonc:{} {name}. 이전이 지운 파일이다. 이제 쓰지 않는다. 줄을 뺀다\n", at(name));
        assert!(run.out.contains(&line), "{line}{}", run.out);
    }
    assert!(!run.out.contains(&format!("opencode.jsonc:{}", at(".project_manager/wiki/pm_role.md"))), "{}", run.out);
}

/// 대신 쓰라고 보이는 명령은 실제 `pm` 이 받는다. `<…>` 를 채우면 인자 오류가 없고, 도구 이름을 바꾸는 명령과 옵션을 뺀 명령은 도움말을 낸다.
#[test]
fn every_command_shown_instead_is_accepted() {
    let home = UpdateHome::new("home-instead", CONF);
    ran(&home, &["update", "--finish"]);
    let map = command_map();
    let shown: BTreeSet<&str> = map.marks.iter().chain(&map.gone_tools).filter_map(|(_, instead)| instead.as_deref()).chain(map.skills.iter().map(|(_, new)| new.as_str())).flat_map(|cell| cell.split(", ")).collect();
    let samples = [("<task>", "main"), ("<티켓>", "T-0001"), ("<세션>", "developer"), ("<묶음>", "group"), ("<판>", "v9.9.9"), ("<제목>", "x"), ("<한 줄>", "x"), ("<이름>", "x"), ("<글>", "x"), ("<주제>", "topic"), ("<까닭>", "x"), ("<번호>", "1"), ("<영문 이름>", "x")];
    let mut called = 0;
    for command in shown {
        if command == ".project_manager/wiki/pm_role.md" {
            assert!(exists(&home, command));
            continue;
        }
        let filled = samples.iter().fold(command.to_string(), |text, (name, value)| text.replace(name, value));
        let mut args: Vec<&str> = filled.split(' ').map(|word| word.trim_matches('\'')).collect();
        assert!(args.remove(0) == "pm" && !filled.contains('<'), "{command}");
        // 창을 띄우고 받는 명령, 자기를 바꾸는 명령, 실행 파일의 이름만 말하는 것은 받는지만 본다.
        if matches!(args[..], ["desktop"] | ["update"] | []) {
            args.push("--help");
        }
        let run = home.pm(&args);
        assert!(run.code != 2 && !run.err.contains("Usage:") && !run.err.contains("를 지정하라") && !run.err.contains("`--task <task>` 가 필요하다"), "{command}: {} {}", run.code, run.err);
        called += 1;
    }
    assert!(called > 15, "{called}");
    let tools = map.tools.iter().map(|(_, new)| new.clone());
    let without_option = map.gone_args.iter().map(|(tool, sub, _)| {
        let new = &map.tools.iter().find(|(old, _)| old == tool).unwrap().1;
        sub.as_ref().map_or(new.clone(), |sub| format!("{new} {sub}"))
    });
    for command in tools.chain(without_option).collect::<BTreeSet<String>>() {
        let args: Vec<&str> = command.split(' ').chain(["--help"]).collect();
        assert_eq!(home.pm(&args).code, 0, "{command}");
    }
}

/// 지울 자리가 링크면 두고 알린다. 가리키는 폴더의 파일은 그대로다. 글을 쓸 자리가 링크면 지금처럼 아무것도 쓰지 않고 멈춘다.
#[cfg(unix)]
#[test]
fn links_at_old_places_are_left_alone() {
    let home = v111_home("home-links");
    let away = home.tmp.0.join("away");
    write(&away.join("skill/SKILL.md"), "다른 도구가 쓰는 스킬\n".as_bytes());
    write(&away.join("hook.sh"), "다른 도구의 훅\n".as_bytes());
    for (rel, target) in [(".claude/skills/pm-update", "skill"), (".claude/ctx_stop_hook.sh", "hook.sh")] {
        let path = home.path(rel);
        if path.is_dir() { std::fs::remove_dir_all(&path).unwrap() } else { std::fs::remove_file(&path).unwrap() }
        std::os::unix::fs::symlink(away.join(target), path).unwrap();
    }
    put(&home, "CLAUDE.md", "우리 훅은 .claude/ctx_stop_hook.sh 다\n");
    home.commit();
    let run = ran(&home, &["update"]);
    assert!(run.out.contains("    CLAUDE.md:1 ctx_stop_hook.sh. 이제 쓰지 않는다.") && !run.out.contains("이전이 지운 파일이다. 이제"), "{}", run.out);
    for rel in [".claude/skills/pm-update", ".claude/ctx_stop_hook.sh"] {
        assert!(home.path(rel).is_symlink());
        assert_eq!(run.out.matches(&format!("  [둠] {rel} 는 링크라 그대로 두었다. 이제 쓰이지 않는다\n")).count(), 1, "{}", run.out);
    }
    assert_eq!(std::fs::read_to_string(away.join("skill/SKILL.md")).unwrap(), "다른 도구가 쓰는 스킬\n");
    assert_eq!(std::fs::read_to_string(away.join("hook.sh")).unwrap(), "다른 도구의 훅\n");
    assert_eq!(status(&home), "");
    ran(&home, &["update", "--finish"]);

    let blocked = v111_home("home-linked-place");
    std::fs::create_dir_all(blocked.path(&format!("{WIKI}/roles"))).unwrap();
    std::os::unix::fs::symlink(blocked.tmp.0.join("role.md"), blocked.path(&format!("{WIKI}/roles/qa.md"))).unwrap();
    blocked.commit();
    let before = blocked.snapshot();
    let run = blocked.pm(&["update"]);
    assert!(run.code == 1 && run.err.contains("[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:") && run.err.contains("roles/qa.md"), "{}", run.err);
    assert_same_tree(&blocked.snapshot(), &before, "거절");
}

/// 1.11 이 무시하게 한 파일을 git 에 넣어 둔 홈도 깨끗하게 끝난다. 사람이 고치던 것은 그대로 남고 이전의 커밋에 들지 않는다.
#[test]
fn the_home_ends_clean() {
    let home = v111_home("home-clean");
    let tracked = [".claude/agents/developer.md", ".codex/agents/architect.toml", ".project_manager/review_context.local.md", ".project_manager/wiki/pm_state.md", ".project_manager/wiki/log/dashboard.md"];
    for rel in tracked {
        put(&home, rel, &format!("{rel}\n"));
    }
    let (doc, log) = (format!("{WIKI}/status.md"), format!("{WIKI}/log/current.md"));
    put(&home, &doc, "상태\n");
    put(&home, &log, "# Log\n");
    put(&home, "app.txt", "앱\n");
    // 더 옛 판의 스킬. 1.11 의 갱신이 파일만 지우고 커밋하지 않은 채 넘긴다.
    let wave = ".claude/skills/pm-wave-claim/SKILL.md";
    put(&home, wave, "더 옛 스킬\n");
    git(&home.tmp, &home.home, &["add", "-A", "-f", "--", ".claude/agents", ".codex/agents", ".project_manager/review_context.local.md", WIKI]);
    home.commit();
    for rel in [doc.as_str(), log.as_str(), "app.txt"] {
        put(&home, rel, "고치던 글\n");
    }
    put(&home, "새 메모.txt", "메모\n");
    put(&home, ".claude/agents/translator.md", "사람의 에이전트\n");
    let every = || git(&home.tmp, &home.home, &["status", "--porcelain", "-uall"]);
    let mine = every();
    std::fs::remove_file(home.path(wave)).unwrap();
    let run = ran(&home, &["update"]);
    assert_eq!(every(), mine, "{}", run.out);
    assert!(tracked.iter().all(|rel| !exists(&home, rel)) && !exists(&home, ".claude/skills/pm-wave-claim"));
    let committed = git(&home.tmp, &home.home, &["-c", "core.quotePath=false", "show", "--name-only", "--format=%s", "HEAD"]);
    assert!(committed.starts_with(&format!("pm update {}: 1.x 에서 옮김\n", pm_cli::engine_identity().version)), "{committed}");
    assert!(tracked.iter().all(|rel| committed.contains(&format!("\n{rel}\n"))), "{committed}");
    for rel in [doc.as_str(), log.as_str(), "app.txt", "새 메모.txt", "translator.md"] {
        assert!(!committed.contains(rel), "{committed}");
    }
    assert!(run.out.contains("  - 바뀐 파일을 커밋했다 (홈이 등록된 저장소 pmhome 이라 커밋까지)\n") && !run.out.contains("git restore"), "{}", run.out);
}

/// PM 홈에 원격 `origin.git` 을 붙인다.
fn with_remote(home: &UpdateHome) -> std::path::PathBuf {
    let remote = home.tmp.0.join("origin.git");
    bare_remote(&home.tmp, &remote);
    git(&home.tmp, &home.home, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&home.tmp, &home.home, &["push", "-q", "-u", "origin", "main"]);
    remote
}

fn remote_head(home: &UpdateHome, remote: &Path) -> String {
    git(&home.tmp, remote, &["rev-parse", "main"])
}

/// 밀린 커밋이 있으면 올리기 앞에 수와 올릴 곳을, 끝에 올린 수를 보인다. 없으면 알리지 않는다. 원격의 주소는 나오지 않는다.
#[test]
fn unsent_commits_are_named_before_the_push() {
    let home = v111_home("home-count");
    let remote = with_remote(&home);
    for name in ["하나.txt", "둘.txt"] {
        put(&home, name, "글\n");
        home.commit();
    }
    let run = ran(&home, &["update"]);
    let at = |text: &str| run.out.find(text).unwrap_or_else(|| panic!("{text}\n{}", run.out));
    assert!(at("[알림] 올리지 않은 커밋도 함께 올린다: PM 홈 2개(origin/main)\n") < at("  [기록] ") && !run.out.contains("origin.git"), "{}", run.out);
    at("  - 바뀐 파일을 커밋하고 올렸다: PM 홈의 커밋 3개(origin/main)\n");
    assert_eq!(head(&home), remote_head(&home, &remote));

    let home = v111_home("home-count-none");
    with_remote(&home);
    let run = ran(&home, &["update"]);
    assert!(!run.out.contains("올리지 않은 커밋도") && run.out.contains("  - 바뀐 파일을 커밋하고 올렸다: PM 홈의 커밋 1개(origin/main)\n"), "{}", run.out);

    // board 만 원격이 있다.
    let (home, _) = split_home("home-count-board");
    commit_in(&home, &home.path(BOARD), "tickets/open/T-0003-c.md", &v1_ticket("T-0003", "이 PC"));
    let run = ran(&home, &["update"]);
    assert!(run.out.contains("[알림] 올리지 않은 커밋도 함께 올린다: board 1개(origin/main)\n"), "{}", run.out);
    assert!(run.out.contains("  - 바뀐 파일을 커밋했다 (") && run.out.contains("  - 올렸다: board 의 커밋 "), "{}", run.out);
}

/// 알림은 올리기 앞에 화면에 나온다. 원격의 훅이 그때까지 나온 글을 적어 둔다.
#[cfg(unix)]
#[test]
fn the_notice_is_shown_before_the_first_push() {
    let (home, _) = split_home("home-count-early");
    commit_in(&home, &home.path(BOARD), "tickets/open/T-0003-c.md", &v1_ticket("T-0003", "이 PC"));
    let (out, seen) = (home.tmp.0.join("out.txt"), home.tmp.0.join("seen.txt"));
    crate::common::fake_exec::write_executable(&home.tmp.0.join("board.git/hooks/pre-receive"), &format!("#!/bin/sh\n[ -f '{seen}' ] || cat '{out}' > '{seen}'\n", out = out.display(), seen = seen.display()));
    let code = home.command(&["update"]).stdout(std::fs::File::create(&out).unwrap()).stderr(std::process::Stdio::null()).status().unwrap();
    assert!(code.success());
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(seen.contains("[알림] 올리지 않은 커밋도 함께 올린다: board 1개(origin/main)"), "{seen}");
}

/// 올리지 못하면 파일을 두고 1 이다. 다음 `pm update` 가 앞에서 옮긴 것을 모두 올린다.
#[cfg(unix)]
#[test]
fn the_next_update_sends_what_was_not_sent() {
    let home = edited_home("home-unsent");
    let playbook = format!("{WIKI}/pm_playbook.local.md");
    put(&home, &playbook, "[[pm_playbook]]\n");
    home.commit();
    let remote = with_remote(&home);
    let before = remote_head(&home, &remote);
    let hook = remote.join("hooks/pre-receive");
    crate::common::fake_exec::write_executable(&hook, "#!/bin/sh\necho '받지 않는다' >&2\nexit 1\n");
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("[중단] 옮긴 파일을 올리지 못했다. 옮기기는 끝났고 파일은 그대로 있다. 다음 pm update 가 올린다: "), "{}", run.err);
    assert!(!run.out.contains("다리 끝") && !exists(&home, ".project_manager/tools") && exists(&home, PIN));
    assert_eq!((head(&home), remote_head(&home, &remote)), (before.clone(), before));
    assert!(status(&home).contains(&format!(" M {playbook}\n")), "{}", status(&home));

    // 그 사이에 사람이 옛 자리에 둔 글은 이어 올리는 커밋에 들지 않는다.
    std::fs::remove_file(&hook).unwrap();
    let mine = ".claude/skills/pm-update/SKILL.md";
    put(&home, mine, "사람이 새로 둔 글\n");
    let run = ran(&home, &["update", "--finish"]);
    assert_eq!(status(&home), format!(" M {mine}\n"), "{}", run.out);
    // 이어서 끝낸 것도 이전의 끝이다. 그다음의 갱신에는 나오지 않는다.
    assert!(run.out.contains("✓ 다리 끝: ") && run.out.contains("올렸다: PM 홈의 커밋 1개(origin/main)"), "{}", run.out);
    let next = ran(&home, &["update", "--finish"]);
    assert!(!next.out.contains("다리") && !next.out.contains("손으로 고친다"), "{}", next.out);
    assert_eq!(head(&home), remote_head(&home, &remote));
}

/// 홈의 파일을 옮기다 멈춰도 같은 명령이 남은 것부터 하고, 끝난 홈이 한 번에 끝난 홈과 같다. 백업할 폴더의 자리에 파일을 두어 그 앞에서 멈추게 한다.
#[test]
fn a_stopped_home_move_resumes() {
    let shape = |home: &UpdateHome| -> Vec<(String, Vec<u8>)> {
        // Windows 의 경로는 그대로, git 설정의 겹친 `\\`, 훅의 `/` 세 꼴로 적힌다.
        let shown = home.tmp.0.display().to_string();
        let forms = [shown.replace('\\', "\\\\"), shown.replace('\\', "/"), shown];
        let plain = |bytes: &[u8]| forms.iter().fold(String::from_utf8_lossy(bytes).into_owned(), |text, form| text.replace(form, "@"));
        let skipped = |rel: &str| rel.starts_with(".pm_import_backups") || rel == pm_infra::ctx_budget::CTX_BUDGET_RELPATH;
        home.snapshot().into_iter().filter(|(rel, _)| !skipped(rel)).map(|(rel, bytes)| (rel, plain(&bytes).into_bytes())).collect()
    };
    let whole = edited_home("home-whole");
    ran(&whole, &["update"]);
    for (index, stop) in [".claude", ".opencode", ".agents/skills/pm-update", ".opencode/plugins", ".project_manager/wiki/roles"].into_iter().enumerate() {
        let home = edited_home(&format!("home-stop{index}"));
        let blocked = backup(&home, stop);
        write(&blocked, b"");
        let run = home.pm(&["update"]);
        std::fs::remove_file(&blocked).unwrap();
        assert!(run.code == 1 && run.err.contains("[엔진 오류]") && run.err.ends_with("다시 돌리기: pm update\n"), "{stop}\n{}\n{}", run.out, run.err);
        assert!(exists(&home, PIN) && exists(&home, ".project_manager/tools"), "{stop}");
        let committed = ["CLAUDE.md", "AGENTS.md"].map(|rel| (rel, git(&home.tmp, &home.home, &["show", &format!("HEAD:{rel}")])));
        if stop == ".opencode" {
            let moved = committed.each_ref().map(|(rel, old)| home.read(rel) != *old);
            assert_eq!(moved, [true, false], "두 진입 문서 사이에서 멈춘다");
        }
        ran(&home, &["update"]);
        assert_same_tree(&shape(&home), &shape(&whole), stop);
        assert_eq!(status(&home), "", "{stop}");
        for (rel, old) in &committed {
            assert_eq!(&std::fs::read_to_string(backup(&home, rel)).unwrap(), old, "{stop}: {rel}");
            assert_eq!(home.read(rel), carried(rel, old), "{stop}: {rel}");
        }
        for rel in [".agents/skills/pm-update/SKILL.md", ".opencode/plugins/ctx-guard.js", ".project_manager/wiki/roles/qa.md"] {
            assert_eq!(std::fs::read_to_string(backup(&home, rel)).unwrap_or_else(|error| panic!("{stop}: {rel} {error}")), format!("{rel} 에 사람이 적은 글\n"), "{stop}: {rel}");
        }
    }
}

// ── 먼저 받기 ──

const BOARD: &str = ".project_manager/board";

fn v1_ticket(id: &str, line: &str) -> String {
    format!("---\nid: {id}\ntitle: t\nstatus: open\ndesign: done\n---\n\n{line}\n")
}

/// board 를 따로 둔 1.11 홈과, 같은 board 의 다른 PC 의 clone.
fn split_home(tag: &str) -> (UpdateHome, std::path::PathBuf) {
    let home = v111_home(tag);
    let (remote, other) = (home.tmp.0.join("board.git"), home.tmp.0.join("other"));
    bare_remote(&home.tmp, &remote);
    write(&home.path(".gitignore"), format!("{}/{BOARD}/\n", home.read(".gitignore")).as_bytes());
    home.commit();
    git(&home.tmp, &home.home, &["clone", "-q", remote.to_str().unwrap(), BOARD]);
    let board = home.path(BOARD);
    write(&board.join("tickets/open/T-0001-a.md"), v1_ticket("T-0001", "본문").as_bytes());
    git(&home.tmp, &board, &["add", "-A"]);
    git(&home.tmp, &board, &["commit", "-q", "-m", "seed"]);
    git(&home.tmp, &board, &["push", "-q", "-u", "origin", "HEAD:main"]);
    git(&home.tmp, &home.tmp.0, &["clone", "-q", remote.to_str().unwrap(), "other"]);
    (home, other)
}

fn commit_in(home: &UpdateHome, folder: &Path, rel: &str, text: &str) {
    write(&folder.join(rel), text.as_bytes());
    git(&home.tmp, folder, &["add", "-A"]);
    git(&home.tmp, folder, &["commit", "-q", "-m", "x"]);
}

/// 원격에만 있는 1.x 티켓도 고쳐진다. 이 PC 의 올리지 않은 커밋이 있어 갈라져 있어도 그 위에 얹는다. 같은 줄을 고쳐 겹치면 아무것도 바꾸지 않고 멈춘다.
#[test]
fn the_board_is_received_first() {
    let (home, other) = split_home("home-receive");
    commit_in(&home, &other, "tickets/open/T-0002-b.md", &v1_ticket("T-0002", "다른 PC"));
    git(&home.tmp, &other, &["push", "-q", "origin", "HEAD:main"]);
    commit_in(&home, &home.path(BOARD), "tickets/open/T-0003-c.md", &v1_ticket("T-0003", "이 PC"));
    ran(&home, &["update"]);
    for name in ["T-0001-a", "T-0002-b", "T-0003-c"] {
        let text = git(&home.tmp, &home.tmp.0.join("board.git"), &["show", &format!("main:tickets/open/{name}.md")]);
        assert!(text.contains("design: n/a\ntier: normal\n"), "{name}\n{text}");
    }
    assert_eq!((status(&home), git(&home.tmp, &home.path(BOARD), &["status", "--porcelain"])), (String::new(), String::new()));

    // 이 PC 에는 고칠 티켓이 없고 원격에만 있다.
    let (home, other) = split_home("home-receive-only");
    let board = home.path(BOARD);
    git(&home.tmp, &board, &["mv", "tickets/open/T-0001-a.md", "tickets/T-0001-a.md"]);
    git(&home.tmp, &board, &["commit", "-q", "-m", "x"]);
    git(&home.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    git(&home.tmp, &other, &["pull", "-q", "origin", "main"]);
    commit_in(&home, &other, "tickets/open/T-0002-b.md", &v1_ticket("T-0002", "다른 PC"));
    git(&home.tmp, &other, &["push", "-q", "origin", "HEAD:main"]);
    ran(&home, &["update"]);
    let text = git(&home.tmp, &home.tmp.0.join("board.git"), &["show", "main:tickets/open/T-0002-b.md"]);
    assert!(text.contains("design: n/a\ntier: normal\n"), "{text}");

    let (home, other) = split_home("home-receive-clash");
    commit_in(&home, &other, "tickets/open/T-0001-a.md", &v1_ticket("T-0001", "다른 PC 의 줄"));
    git(&home.tmp, &other, &["push", "-q", "origin", "HEAD:main"]);
    commit_in(&home, &home.path(BOARD), "tickets/open/T-0001-a.md", &v1_ticket("T-0001", "이 PC 의 줄"));
    let files = || home.snapshot().into_iter().filter(|(rel, _)| !rel.contains("/.git") && !rel.ends_with(".lock")).collect::<Vec<_>>();
    let before = files();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("올리지 않은 커밋이 원격과 겹친다: tickets/open/T-0001-a.md. ") && run.err.contains("rebase --autostash") && run.err.ends_with("다시 돌리기: pm update\n"), "{}", run.err);
    assert_same_tree(&files(), &before, "겹침");
}

/// 다른 PC 가 먼저 넘긴 홈을 받지 않은 채 `pm update` 를 불러도, 그것을 받아 이 PC 의 것만 옮긴다.
#[test]
fn a_home_moved_by_another_pc_is_not_moved_twice() {
    let first = v111_home("home-first");
    let remote = with_remote(&first);
    git(&first.tmp, &first.tmp.0, &["clone", "-q", remote.to_str().unwrap(), "second"]);
    let second = first.tmp.0.join("second");
    write(&second.join(".project_manager/local.conf"), format!("{CONF}runtime.py=python3\nupstream.rev=abc\n").as_bytes());
    ran(&first, &["update"]);
    let moved = remote_head(&first, &remote);
    let mut command = crate::common::hermetic(env!("CARGO_BIN_EXE_pm"), &first.tmp);
    let output = command.arg("--home").arg(&second).arg("update").current_dir(&second).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.status.code(), Some(0), "{out}\n{err}");
    assert!(out.contains("다리: 다른 PC 가 이 홈을 먼저 넘겼다. ") && out.contains("  [클론] local.conf 지움 runtime.py, upstream.rev"), "{out}");
    assert_eq!(git(&first.tmp, &second, &["status", "--porcelain"]), "");
    assert_eq!((git(&first.tmp, &second, &["rev-parse", "HEAD"]), remote_head(&first, &remote)), (moved.clone(), moved));
}

// ── 이미 2.x 인 홈 ──

/// 평소의 `pm update` 는 전과 같다. 커밋된 글은 백업 없이 덮고, 출하에서 빠진 고친 파일은 남기고, 옛 이름의 파일을 찾아 지우지 않는다.
#[test]
fn an_ordinary_update_is_unchanged() {
    let (_first, home) = pulled_pc2("home-ordinary");
    ran(&home, &["update", "--finish"]);
    put(&home, ROLE, "고친 글\n");
    let left = [".claude/skills/pm-adr/SKILL.md", ".opencode/plugins/ctx-guard.js", ".project_manager/wiki/pm_playbook.md"];
    for rel in left {
        put(&home, rel, "사람이 새로 만든 글\n");
    }
    let (role, playbook) = (format!("{WIKI}/pm_role.local.md"), format!("{WIKI}/pm_playbook.local.md"));
    put(&home, &role, "## 보호 영역\n\n- `src/core`\n");
    put(&home, &playbook, "[[pm_playbook]]\n- `[delegate: x]` y\n");
    // 출하에서 빠진 파일의 기록.
    let receipt = home.read(".project_manager/install.json");
    put(&home, ".project_manager/install.json", &receipt.replacen("\"shipped\": {", &format!("\"shipped\": {{\n    \"{}\": {{\"sha256\": \"{}\"}},", left[0], "0".repeat(64)), 1));
    let settings = home.read(SETTINGS).replacen("\"Bash(pwd)\"", "\"Bash(make *)\"", 1);
    put(&home, SETTINGS, &settings);
    home.commit();
    let areas = home.read(AREAS);
    let run = ran(&home, &["update", "--finish"]);
    assert!(run.out.contains("→ 사용자가 고친 엔진 소유 파일 1개는 백업한 뒤 출하본으로 덮는다(git 이 추적하고 바뀌지 않은 파일은 git 으로 되돌릴 수 있어 백업하지 않는다):"), "{}", run.out);
    assert!(run.out.contains("→ 출하본에서 빠진 파일 1개는 사용자가 고쳐 지우지 않고 관리에서 뺀다:"), "{}", run.out);
    assert!(!run.out.contains("[지움]") && !run.out.contains("[바꿈]") && !run.out.contains("[옮김]"), "{}", run.out);
    assert!(!backup(&home, ROLE).exists() && home.read(ROLE) != "고친 글\n");
    assert!(left.iter().all(|rel| home.read(rel) == "사람이 새로 만든 글\n"));
    assert_eq!((home.read(SETTINGS), home.read(AREAS), home.read(&playbook)), (settings, areas, "[[pm_playbook]]\n- `[delegate: x]` y\n".to_string()));
}

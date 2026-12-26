//! agy 홈의 설치·더하기·갱신·빼기와 거절(T-1201). 가짜 하네스 PATH 와 임시 홈만 쓴다(`import_support`).

use crate::import_support;

use import_support::*;
use std::path::Path;

const SKILL: &str = ".agents/skills/pm-qa/SKILL.md";
const HOOKS: &str = ".agents/hooks.json";
const RULES: &str = ".codex/rules/default.rules";
const QUIET: &str = "최신 — 변경 없음.";

fn skill_records(home: &Path) -> usize {
    read(home, RECEIPT).matches("\".agents/skills/").count()
}

fn skill_files(home: &Path) -> usize {
    snapshot(&rel(home, ".agents/skills")).iter().filter(|(_, bytes)| bytes != b"<dir>").count()
}

fn finish(lab: &Lab, home: &Path) -> String {
    lab.commit(home);
    let run = lab.pm(home, &["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    run.out
}

/// 새 홈 넷: 기록·스킬 기록·manifest, 두 판의 내용 불일치 경고 없음, 바로 갱신해도 변경 없음, 끝의 처음 할 일 안내는 agy 를 고른 설치에만.
#[test]
fn new_homes_are_recorded_and_the_first_update_is_quiet() {
    let lab = Lab::new("agy-new");
    for (harness, agents) in [("agy", "agy"), ("claude,agy", "agy"), ("opencode,agy", "opencode"), ("codex,agy", "codex")] {
        let home = lab.at(&harness.replace(',', "-"));
        let run = lab.import(&["--new", &home.display().to_string(), "--harness", harness]);
        assert_eq!(run.code, 0, "{harness}: {}", run.err);
        assert!(!run.err.contains("내용 불일치"), "{harness}: {}", run.err);
        assert!(run.out.contains("이 PC 에서 agy 를 처음 쓰면, 먼저 `agy` 를 한 번 열어 약관과 자료 사용을 직접 정한다. 세션이 대신 고르지 않는다."), "{}", run.out);
        assert!(run.out.contains(pm_core::agy_hook_rules::AGY_STATUSLINE_SETUP), "{}", run.out);
        assert!(read(&home, HOOKS).contains("pm --home .. hook agy pre-tool"), "{harness}");
        assert_eq!(receipt_harnesses(&home).last().map(String::as_str), Some("agy"));
        assert_eq!(skill_records(&home), skill_files(&home), "{harness}: 스킬이 설치 기록에 없다");
        assert!(skill_files(&home) > 0);
        assert!(read(&home, RECEIPT).contains(&format!("\"template\": \"templates/{agents}/AGENTS.md\"")), "{harness}");
        assert!(finish(&lab, &home).ends_with(&format!("{QUIET}\n")), "{harness}");
    }
    let run = lab.import(&["--new", &lab.at("plain").display().to_string(), "--harness", "claude"]);
    assert!(run.code == 0 && !run.out.contains("agy 를 처음 쓰") && !run.out.contains("statusLine") && !rel(&lab.at("plain"), HOOKS).exists(), "{}", run.out);
}

/// 갱신은 설치 기록의 하네스로 판을 고른다 — 함께 읽는 자리만 가진 agy 의 스킬도 되돌리고 manifest 행을 지우지 않는다.
#[test]
fn update_refreshes_agy_skills_in_every_combination() {
    let lab = Lab::new("agy-update");
    for harness in ["agy", "claude,agy", "opencode,agy"] {
        let home = lab.installed(&harness.replace(',', "-"), harness, &[]);
        let (manifest, original) = (read(&home, MANIFEST), read(&home, SKILL));
        write(&home, SKILL, &matching_newlines("stale\n", original.as_bytes()));
        finish(&lab, &home);
        assert_eq!(read(&home, SKILL), original, "{harness}: 갱신이 스킬을 되돌리지 않았다");
        assert_eq!(read(&home, MANIFEST), manifest, "{harness}: 갱신이 manifest 를 바꿨다");
    }
    let home = lab.installed("added", "claude", &[]);
    assert_eq!(lab.pm(&home, &["config", "add-harness", "agy"]).code, 0);
    let (manifest, original) = (read(&home, MANIFEST), read(&home, SKILL));
    write(&home, SKILL, &matching_newlines("stale\n", original.as_bytes()));
    finish(&lab, &home);
    assert_eq!((read(&home, SKILL), read(&home, MANIFEST)), (original, manifest));
    // 고친 훅 파일은 갱신이 덮지 않는다.
    let edited = read(&home, HOOKS).replacen("{", "{\n  \"mine\": {},", 1);
    write(&home, HOOKS, &edited);
    lab.commit(&home);
    let run = lab.pm(&home, &["update", "--finish"]);
    assert!((run.out + &run.err).contains(".agents/hooks.json — 채택자 편집이라 보존한다"));
    assert_eq!(read(&home, HOOKS), edited);
}

/// 함께 읽는 자리에 뒤에 더한 하네스: 두 순서 모두 고친 스킬과 사용자 스킬이 그대로이고, 다음 갱신이 고친 스킬만 백업하고 새 판으로 바꾼다. 설치와 더하기에서 없던 AGENTS.md 는 원본 하네스의 것.
#[test]
fn codex_and_agy_share_skills_in_both_orders() {
    let lab = Lab::new("agy-share");
    for (base, added) in [("codex", "agy"), ("agy", "codex")] {
        let home = lab.installed(&format!("{base}-{added}"), base, &[]);
        let shipped = read(&home, SKILL);
        let recorded = || pm_pycompat::pyjson::loads(&read(&home, RECEIPT)).unwrap().get("shipped").and_then(|rows| rows.get(SKILL)).cloned().unwrap();
        let installed = recorded();
        let edited = format!("{shipped}LOCAL\n");
        write(&home, SKILL, &edited);
        write(&home, ".agents/skills/mine/SKILL.md", "/pm-qa 를 부른다\n");
        let run = lab.pm(&home, &["config", "add-harness", added]);
        assert_eq!(run.code, 0, "{base}+{added}: {}", run.err);
        assert_eq!(read(&home, SKILL), edited, "{base}+{added}");
        // 고친 내용을 엔진이 쓴 것으로 적으면 다음 갱신이 백업 없이 덮는다.
        assert_eq!(recorded(), installed, "{base}+{added}");
        // 하네스 더하기가 바뀐 파일을 커밋하므로 다시 고쳐 git 이 되돌릴 수 없게 한다.
        let edited = format!("{edited}LOCAL 2\n");
        write(&home, SKILL, &edited);
        let update = lab.pm(&home, &["update", "--finish"]);
        assert!(update.code == 0 && update.out.contains("사용자가 고친 엔진 소유 파일 1개는"), "{base}+{added}: {} {}", update.out, update.err);
        assert_eq!(read(&home, SKILL), shipped, "{base}+{added}");
        let today = crate::common::today_utc();
        assert_eq!(read(&home, &format!(".pm_import_backups/{today}/{SKILL}")), edited);
        assert_eq!(read(&home, ".agents/skills/mine/SKILL.md"), "/pm-qa 를 부른다\n");
        assert!(finish(&lab, &home).ends_with(&format!("{QUIET}\n")), "{base}+{added}");
    }
    for by_import in [true, false] {
        let home = lab.installed(&format!("no-agents-{by_import}"), "codex", &[]);
        std::fs::remove_file(home.join("AGENTS.md")).unwrap();
        let run = if by_import {
            lab.import(&["--into", &home.display().to_string(), "--harness", "agy"])
        } else {
            lab.pm(&home, &["config", "add-harness", "agy"])
        };
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(read(&home, RECEIPT).contains("\"template\": \"templates/codex/AGENTS.md\""), "import={by_import}");
    }
}

/// 기록에서 하나를 빼고 갱신: 그 하네스만 쓰던 엔진 파일은 지우고 고친 파일·설정·진입 문서는 남기며, 함께 쓰던 자리는 남는다.
#[test]
fn removing_one_harness_from_the_record() {
    let lab = Lab::new("agy-remove");
    let home = lab.installed("keep-agy", "codex,agy", &[]);
    drop_harness(&home, "codex");
    let out = finish(&lab, &home);
    assert!(out.contains(&format!("  [delete] {RULES}")), "{out}");
    assert!(!rel(&home, RULES).exists() && rel(&home, ".codex/config.toml").is_file() && home.join("AGENTS.md").is_file());
    assert!(rel(&home, SKILL).is_file() && read(&home, MANIFEST).contains("@source=templates/agy/.project_manager/engine.manifest"));
    assert!(finish(&lab, &home).ends_with(&format!("{QUIET}\n")));
    let home = lab.installed("edited", "codex,agy", &[]);
    write(&home, RULES, "# mine\n");
    drop_harness(&home, "codex");
    finish(&lab, &home);
    assert_eq!(read(&home, RULES), "# mine\n", "고친 파일을 지웠다");
    let home = lab.installed("keep-codex", "codex,agy", &[]);
    drop_harness(&home, "agy");
    finish(&lab, &home);
    assert!(rel(&home, SKILL).is_file() && rel(&home, RULES).is_file());
    assert!(rel(&home, HOOKS).is_file(), "하네스 설정은 남는다");
    let home = lab.installed("keep-claude", "claude,agy", &[]);
    drop_harness(&home, "agy");
    finish(&lab, &home);
    assert!(!rel(&home, SKILL).exists() && rel(&home, ".claude/skills/pm-qa/SKILL.md").is_file() && !read(&home, MANIFEST).contains(".agents/skills"));
}

/// 위임과 추가 리뷰는 agy 를 띄우지 않고 거절한다. 자동 채우기는 한 번 띄우고, 답을 얻지 못하면 TODO 로 남긴다.
#[test]
fn delegation_refuses_and_filling_runs_once() {
    let lab = Lab::new("agy-refuse");
    let home = lab.installed("home", "agy", &[]);
    let shown = home.display().to_string();
    let prompt = lab.at("prompt.md");
    std::fs::write(&prompt, "x\n").unwrap();
    let prompt = prompt.display().to_string();
    let direct = lab.pm(&home, &["delegate", "--harness", "agy", "--role", "developer", "--cwd", &shown, "--prompt-file", &prompt]);
    assert_eq!(direct.code, 2, "{}", direct.err);
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}delegate.developer.harness=agy\ndelegate.developer.model=x\nadditional_reviewer.harness=agy\nadditional_reviewer.model=x\nadditional_reviewer.reasoning=high\n"));
    let refusal = "이 명령은 agy 를 띄우지 않는다(띄우는 하네스: claude, codex, opencode). agy 는 세션으로만 돈다. `pm session assign` 으로 맡긴다.";
    let run = lab.pm(&home, &["delegate", "--role", "developer", "--cwd", &shown, "--prompt-file", &prompt]);
    assert!(run.code == 1 && run.err.contains(refusal), "{} {}", run.code, run.err);
    write(&home, "AGENTS.md", "x\n");
    let run = lab.pm(&home, &["additional-reviewer", "--no-review-ticket", "--paths", "AGENTS.md"]);
    assert!(run.code == 1 && run.err.contains(refusal), "{} {}", run.code, run.err);
    assert_eq!(lab.harness_calls(), Vec::<String>::new(), "하네스를 띄웠다");
    let filled = lab.at("filled");
    let run = lab.import_env(&["--new", &filled.display().to_string(), "--harness", "agy", "--fill", "auto"], &[("PM_IMPORT_LIVE_HARNESS", "1")]);
    assert!(run.code == 1 && run.err.contains("오류: --fill auto 제안을 얻지 못했습니다") && read(&filled, "AGENTS.md").contains("TODO"), "{} {}", run.code, run.err);
    assert_eq!(lab.harness_calls(), ["agy --input-format stream-json --output-format stream-json"]);
}

//! 실제 실행 파일 `pm --home <홈> config add-harness HARNESS [--dry-run]` 시험(R6-05 설계 4.2절). 홈은 `pm import --new` 로 깐 뒤
//! 커밋한 임시 홈이고 PATH 는 가짜 하네스와 git 만이다(`import_support`). 시험마다 옮긴 Python 시험 이름을 적는다.

use crate::common;
use crate::import_support;

use import_support::*;
use pm_core::install_rules::{ADD_HARNESS_ADAPTER, SESSION_REOPEN_NOTICE};
use std::collections::BTreeMap;
use std::path::Path;

const MODEL: &str = "ollama/glm-5.3:cloud";

fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// 하네스의 어댑터 폴더와 진입 문서.
fn adapter(harness: &str) -> (&'static [&'static str], &'static str) {
    let (_, dirs, doc) = ADD_HARNESS_ADAPTER.iter().find(|(name, _, _)| *name == harness).unwrap();
    (dirs, doc)
}

fn in_namespace(path: &str, harness: &str) -> bool {
    let (dirs, doc) = adapter(harness);
    path == doc || dirs.iter().any(|dir| path == *dir || path.starts_with(&format!("{dir}/")))
}

const RAW_README: &str = ".project_manager/wiki/raw/README.md";

/// 계획 줄(`  [copy] …`·`  [backup+copy] …` 등)의 홈 상대 경로.
fn plan_paths(home: &Path, out: &str) -> Vec<String> {
    let prefix = format!("{}{}", shown(home), std::path::MAIN_SEPARATOR);
    out.lines()
        .filter(|line| line.starts_with("  [") && !line.starts_with("  [keep]") && !line.starts_with("  [rerender]"))
        .filter_map(|line| line.split_once("] ").map(|(_, rest)| rest.split("  (").next().unwrap_or(rest).trim_end().to_string()))
        .filter_map(|path| path.strip_prefix(&prefix).map(|relpath| relpath.replace('\\', "/")))
        .collect()
}

fn as_map(tree: Vec<(String, Vec<u8>)>) -> BTreeMap<String, Vec<u8>> {
    tree.into_iter().collect()
}

/// add-harness 가 범위 밖에서 바꿔도 되는 자리 — 홈 manifest·설치 기록·백업·잠금·상황판·다시 그린 공유 wiki.
fn allowed_outside(path: &str, bytes: &[u8], rerendered: &[String]) -> bool {
    bytes == b"<dir>"
        || path == MANIFEST
        || path == RECEIPT
        || path == ".project_manager/wiki/board.md" // 커밋 뒤 다시 만드는 상황판
        || path.starts_with(".pm_import_backups")
        || path.starts_with(".project_manager/.local")
        || rerendered.iter().any(|relpath| relpath == path)
}

/// 거절 — 1, 표준 출력에 계획 없음, 홈 트리 그대로.
fn refused(lab: &Lab, home: &Path, args: &[&str], needle: &str) -> String {
    let before = snapshot(home);
    let run = lab.pm(home, args);
    assert_eq!(run.code, 1, "{args:?}\n{}\n{}", run.out, run.err);
    assert!(run.err.contains(needle), "{args:?}: {}", run.err);
    assert!(!run.err.contains("Traceback") && !run.err.contains("panicked"));
    assert_eq!(snapshot(home), before, "{args:?}: 막는 조건에서 홈을 바꿨다");
    run.err
}

/// claude 홈에 codex: 계획(범위·공유 문서 다시 그리기·manifest 등재 예정)은 아무것도 쓰지 않고, 적용은 범위 안만 쓰며 공유 문서를 백업 뒤
/// 병기 표기로 그리고, 기록·manifest 구획·신뢰 안내, 다시 하면 다시 그리기·등재 예정 없음, 같은 설정은 계획에 없음, 진입 문서는 그대로,
/// 그 뒤 갱신 왕복.
/// Python `test_add_harness_codex_onto_claude_host_lays_down_adapter`, `test_add_harness_codex_namespace_invariant_zero_outside`,
/// `test_add_harness_codex_apply_prints_trust_guidance`, `test_add_harness_extends_the_receipt`, `test_planning_paths_do_not_write_a_receipt`
/// (add-harness 몫), `test_add_harness_dry_run_lists_shared_doc_rerender`, `test_add_harness_backs_up_shared_docs_before_rerender`,
/// `test_add_harness_rerender_is_idempotent`, `test_add_harness_does_not_double_backup_copied_shared_doc`,
/// `test_add_harness_dry_run_preview_subtracts_existing`, `test_add_harness_codex_registers_dual_namespace_added_harness_render`,
/// `test_add_harness_codex_seeds_absent_instance_owned_config`(2), `test_add_harness_codex_refresh_quietly_preserves_identical_instance_config`(2),
/// `test_add_harness_codex_refresh_preserves_agents_md_and_refreshes_agent_cards`, `test_add_harness_records_baseline_only_for_unpreserved_configs`
/// (R6-03 기록 꼴), R6-06 넘김 `test_add_harness_added_harness_render_survives_pm_update`.
#[test]
fn codex_onto_claude_home() {
    let lab = Lab::new("ah-codex");
    let home = lab.installed("home", "claude", &["--name", "Live Inst"]);
    let role_before = read(&home, ".project_manager/wiki/pm_role.md");
    // 커밋하지 않은 줄이 있어 git 이 되돌릴 수 없는 공유 문서.
    let raw_before = format!("{}\n채택자가 쓴 줄\n", read(&home, RAW_README));
    write(&home, RAW_README, &raw_before);
    let before = snapshot(&home);
    let dry = lab.pm(&home, &["config", "add-harness", "codex", "--dry-run"]);
    assert_eq!(dry.code, 0, "{}", dry.err);
    assert_eq!(snapshot(&home), before, "dry-run 이 홈을 바꿨다");
    let planned = plan_paths(&home, &dry.out);
    assert!(planned.contains(&"AGENTS.md".to_string()) && planned.iter().any(|p| p.starts_with(".codex/agents/")) && planned.iter().any(|p| p.starts_with(".agents/skills/")), "{planned:?}");
    assert!(planned.iter().all(|path| in_namespace(path, "codex")), "범위 밖 계획: {planned:?}");
    assert!(dry.out.contains("  [rerender] .project_manager/wiki/pm_role.md") && dry.out.contains("공유 문서 재렌더"));
    assert!(dry.out.contains("  engine.manifest 추가 하네스 절 등재 예정 (") && dry.out.contains("    + .codex/agents    @render    @target-owned"));
    assert!(dry.out.starts_with(&format!("[pm import add-harness] codex → {}\n  소스: pm ", shown(&home))));

    let run = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("2단계 trust 승인") && run.out.contains("hook trust") && !run.out.contains("trust_level") && !run.out.contains("Claude Code permissions.allow"));
    assert!(!run.out.contains("안 먹는다"));
    let applied = plan_paths(&home, &run.out);
    assert!(applied.contains(&".codex/config.toml".to_string()) && applied.contains(&".codex/hooks.json".to_string()), "없던 설정은 깐다: {applied:?}");
    assert!(run.out.contains(SESSION_REOPEN_NOTICE));
    assert!(home.join("AGENTS.md").is_file() && rel(&home, ".codex/agents").is_dir() && rel(&home, ".agents/skills").is_dir());
    assert_eq!(receipt_harnesses(&home), ["claude", "codex"]);
    let receipt = read(&home, RECEIPT);
    for relpath in [".codex/config.toml", ".codex/hooks.json"] {
        assert!(receipt.contains(&format!("\"{relpath}\": {{\n      \"sha256\": ")), "{relpath}");
        assert_eq!(std::fs::read(rel(&home, relpath)).unwrap(), pm_infra::shipped::file(&format!("templates/codex/{relpath}")).unwrap().bytes);
    }
    let block = added_block_paths(&home);
    assert!(block.contains(&".codex/agents".to_string()) && block.contains(&".agents/skills".to_string()), "{block:?}");
    assert!(block.iter().all(|path| path.starts_with(".codex/") || path.starts_with(".agents/")), "{block:?}");
    let today = common::today_utc();
    // 다시 그린 공유 문서 가운데 git 이 추적하지 않는 것(커밋하지 않은 줄이 있는 raw/README.md)은 백업 뒤 바꾸고, 추적·미변경인 것(pm_role.md)은 백업을 건너뛴다.
    assert_eq!(read(&home, &format!(".pm_import_backups/{today}/{RAW_README}")), raw_before);
    assert!(!rel(&home, &format!(".pm_import_backups/{today}/.project_manager/wiki/pm_role.md")).exists());
    assert!(run.out.contains(&format!("  ✓ 공유 문서 1건 백업: {RAW_README}")), "{}", run.out);
    let role = read(&home, ".project_manager/wiki/pm_role.md");
    assert!(role != role_before && role.contains("(codex)") && role.contains("(claude)"));
    assert!(!rel(&home, &format!(".pm_import_backups/{today}/AGENTS.md.1")).exists());
    let after = as_map(snapshot(&home));
    let base = as_map(before);
    let rerendered: Vec<String> = dry.out.lines().filter_map(|line| line.strip_prefix("  [rerender] ").map(str::to_string)).collect();
    for (path, bytes) in &after {
        if base.get(path) != Some(bytes) && !in_namespace(path, "codex") && !allowed_outside(path, bytes, &rerendered) {
            panic!("범위 밖 파일을 바꿨다: {path}");
        }
    }
    assert!(base.keys().all(|path| after.contains_key(path)), "파일을 지웠다");
    for path in after.keys().filter(|path| in_namespace(path, "codex")) {
        if let Ok(text) = std::str::from_utf8(&after[path]) {
            assert!(operational_tokens(text).is_empty(), "{path}");
        }
    }

    // 다시: 다시 그리기·등재 예정 없음, manifest 그대로, 같은 설정은 계획에 없고(백업도 없다) 진입 문서는 그대로 두며, 손댄 카드는 다시
    // 깔아 손대기 전 바이트로 돌아간다(카드 값의 단일 진실은 local.conf).
    lab.commit(&home);
    write(&home, "AGENTS.md", "LOCAL AGENTS\n");
    let mut cards = Vec::new();
    for (name, local) in [("developer.toml", Some("\nmodel = \"adopter/dev\"\n")), ("code-reviewer.toml", Some("\nmodel_reasoning_effort = \"high\"\n")), ("architect.toml", None)] {
        let relpath = format!(".codex/agents/{name}");
        let original = read(&home, &relpath);
        write(&home, &relpath, &match local {
            Some(extra) => format!("{original}{extra}"),
            None => "LOCAL ENGINE-MANAGED EDIT\n".to_string(),
        });
        cards.push((relpath, original));
    }
    let manifest = read(&home, MANIFEST);
    let again_dry = lab.pm(&home, &["config", "add-harness", "codex", "--dry-run"]);
    assert!(!again_dry.out.contains("등재 예정"), "{}", again_dry.out);
    let again = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert!(!again.out.contains("[rerender]") && again.out.lines().any(|line| line == "  [keep] AGENTS.md"));
    assert_eq!(read(&home, MANIFEST), manifest);
    assert_eq!(read(&home, "AGENTS.md"), "LOCAL AGENTS\n");
    let replanned = plan_paths(&home, &again.out);
    assert!(!replanned.contains(&".codex/config.toml".to_string()) && !replanned.contains(&"AGENTS.md".to_string()), "{replanned:?}");
    assert!(replanned.iter().any(|path| path.starts_with(".codex/agents/")), "카드는 다시 깐다: {replanned:?}");
    for (relpath, original) in &cards {
        assert!(replanned.contains(relpath), "{relpath} 이 계획에서 빠졌다: {}", again.out);
        assert_eq!(&read(&home, relpath), original, "{relpath} 이 다시 깔리지 않았다");
    }
    assert!(!again.out.contains("수동 반영"));
    for name in ["config.toml", "hooks.json"] {
        assert!(!rel(&home, &format!(".pm_import_backups/{today}/.codex/{name}")).exists(), "같은 설정을 백업했다: {name}");
    }

    // R6-06 넘김: 갱신 뒤에도 구획과 병기 표기가 남고, 카드에 손으로 박은 모델은 local.conf 값으로 되돌아가며, 두 번째 갱신은 조용하다.
    lab.commit(&home);
    let card = read(&home, ".codex/agents/developer.toml");
    write(&home, ".codex/agents/developer.toml", &format!("{}\nmodel = \"USER/OVERRIDE\"\n", card.trim_end()));
    let update = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    let block = added_block_paths(&home);
    assert!(block.contains(&".codex/agents".to_string()) && block.contains(&".agents/skills".to_string()), "{block:?}");
    assert!(!read(&home, ".codex/agents/developer.toml").contains("USER/OVERRIDE"), "갱신이 카드를 다시 그리지 않았다");
    let role = read(&home, ".project_manager/wiki/pm_role.md");
    assert!(role.contains("(claude)") && role.contains("`$pm-bootstrap`(codex)"));
    let settled = snapshot(&home);
    assert_eq!(lab.pm(&home, &["update", "--finish"]).code, 0);
    let skip = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
    assert_eq!(skip(snapshot(&home)), skip(settled), "두 번째 갱신이 바꿨다");

    // 미리 있던(값이 다른) hooks.json 은 그대로 두고 설치 기록에 올리지 않는다. 함께 깐 config.toml 은 기록한다.
    let local = lab.installed("baseline", "claude", &[]);
    let local_hooks = "{\"hooks\": {\"PreCompact\": [\"채택자 값\"]}}\n";
    write(&local, ".codex/hooks.json", local_hooks);
    assert_eq!(lab.pm(&local, &["config", "add-harness", "codex"]).code, 0);
    let receipt = read(&local, RECEIPT);
    assert!(!receipt.contains("\".codex/hooks.json\"") && receipt.contains("\".codex/config.toml\""), "{receipt}");
    assert_eq!(read(&local, ".codex/hooks.json"), local_hooks);
}

const CODEX_RULES: &str = ".codex/rules/default.rules";

/// 커밋한 홈의 파일들을 낡은 내용으로 바꾼 뒤 갱신 한 번이 바꾸기 전 바이트로 되돌린다.
fn converges_on_update(lab: &Lab, home: &Path, paths: &[&str]) {
    let originals: Vec<(&str, Vec<u8>)> = paths.iter().map(|path| (*path, std::fs::read(rel(home, path)).unwrap())).collect();
    for (path, original) in &originals {
        write(home, path, &matching_newlines("# stale adopter copy\n", original));
    }
    lab.commit(home);
    let update = lab.pm(home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    for (path, original) in originals {
        assert_eq!(std::fs::read(rel(home, path)).unwrap(), original, "{path} 가 상류와 같아지지 않았다");
    }
}

/// 추가 하네스 엔진 파일(행이 폴더면 바로 아래 파일)과 `@render` 아래 파일을 낡게 만들고, 어느 manifest 에도 없는 하네스 설정에는 로컬 주석을
/// 붙인 뒤 갱신 한 번: 엔진 파일은 바꾸기 전 바이트로, 렌더물은 낡은 내용이 아닌 것으로 돌아오고, 하네스 설정은 그대로다
/// (Python `test_add_harness_added_harness_engine_files_sync_on_pm_update`).
fn engine_and_render_files_sync_on_update(lab: &Lab, home: &Path, engine_rows: &[String], block: &[String], base: &str, added: &str) {
    const STALE: &str = "# STALE ADOPTER COPY (added harness engine sync check)\n";
    let mut engine = Vec::new();
    for row in engine_rows {
        let path = rel(home, row);
        let files: Vec<String> = if path.is_file() {
            vec![row.clone()]
        } else {
            std::fs::read_dir(&path).unwrap().flatten().filter(|entry| entry.path().is_file()).map(|entry| format!("{row}/{}", entry.file_name().to_string_lossy())).collect()
        };
        for file in files {
            let original = std::fs::read(rel(home, &file)).unwrap();
            write(home, &file, &matching_newlines(STALE, &original));
            engine.push((file, original));
        }
    }
    assert_eq!(engine.is_empty(), engine_rows.is_empty(), "{base}->{added}: 대조할 엔진 파일 없음");
    let engine_paths: Vec<&str> = engine.iter().map(|(path, _)| path.as_str()).collect();
    let render: Vec<String> = snapshot(home)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| block.iter().any(|root| (path == root || path.starts_with(&format!("{root}/"))) && !engine_paths.contains(&path.as_str())))
        .filter(|path| rel(home, path).is_file())
        .collect();
    assert!(!render.is_empty(), "{base}->{added}: 렌더물 없음");
    for path in &render {
        let original = std::fs::read(rel(home, path)).unwrap();
        write(home, path, &matching_newlines(STALE, &original));
    }
    let mut planted = Vec::new();
    for path in [".claude/settings.json", ".opencode/opencode.jsonc", ".codex/config.toml"] {
        if rel(home, path).is_file() {
            // `settings.json` 은 JSON 이라 주석을 심으면 깨진 설정이 되고 갱신이 엔진 오류로 끝난다(R7-09 D6). 값 하나를 심는다.
            let text = if path.ends_with(".json") {
                read(home, path).replacen('{', "{\n  \"localAdopterConfig\": \"must not be touched by update\",", 1)
            } else {
                let comment = if path.ends_with(".toml") { "#" } else { "//" };
                format!("{comment} LOCAL ADOPTER CONFIG (must not be touched by update)\n{}", read(home, path))
            };
            write(home, path, &text);
            planted.push((path, text));
        }
    }
    assert!(!planted.is_empty(), "{base}->{added}: 심은 설정 없음");
    lab.commit(home);
    let update = lab.pm(home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{base}->{added}: {}\n{}", update.out, update.err);
    for (path, original) in engine {
        assert_eq!(std::fs::read(rel(home, &path)).unwrap(), original, "{base}->{added}: 엔진 파일 {path} 가 상류와 같아지지 않았다");
    }
    for path in render {
        assert!(!read(home, &path).starts_with(STALE.trim_end()), "{base}->{added}: 렌더물 {path} 가 다시 그려지지 않았다");
    }
    for (path, text) in planted {
        assert_eq!(read(home, path), text, "{base}->{added}: 하네스 설정 {path} 를 바꿨다");
    }
}

/// 하네스 여섯 쌍(바탕 → 더함): 범위 안만 쓰고 지우지 않음, 어댑터 폴더·진입 문서에 토큰 없음, manifest 구획은 그 하네스 범위·판 `@render` 만이고
/// 모두 target-owned·디스크에 있음, 다시 하면 manifest 그대로, 손으로 넣은 폐기 행은 다음 실행이 뺌, 갱신 왕복.
/// Python `test_fresh_adopter_add_harness_adds_only_adapter_namespace`(6), `test_add_harness_added_harness_registration_within_namespace_or_variant_render`(6),
/// `test_add_harness_registers_variant_engine_rows`(6), `test_add_harness_apply_zero_operational_token_leak`(6),
/// `test_add_harness_engine_row_sync_is_idempotent_and_prunes_stale`(3), R6-06 넘김 `test_add_harness_added_harness_engine_files_sync_on_pm_update`(6)·
/// `test_codex_rules_converge_on_update_for_main_harness_and_added_harness`.
#[test]
fn every_host_and_added_pair() {
    let lab = Lab::new("ah-pairs");
    for base in HARNESSES {
        for added in HARNESSES.iter().copied().filter(|name| *name != base) {
            let home = lab.installed(&format!("{base}-{added}"), base, &["--name", "Adopter"]);
            if base == "codex" && added == "claude" {
                // 주하네스 codex 의 실행 규칙 파일도 갱신 한 번으로 상류와 같아진다.
                converges_on_update(&lab, &home, &[CODEX_RULES]);
            }
            let before = as_map(snapshot(&home));
            let run = lab.pm(&home, &["config", "add-harness", added]);
            assert_eq!(run.code, 0, "{base}->{added}: {}\n{}", run.out, run.err);
            let rerendered: Vec<String> = run.out.lines().filter_map(|line| line.strip_prefix("  [rerender] ").map(str::to_string)).collect();
            let after = as_map(snapshot(&home));
            assert!(before.keys().all(|path| after.contains_key(path)), "{base}->{added}: 파일을 지웠다");
            let manifest_rows = pm_core::manifest_rules::parse_manifest_text(&read(&home, MANIFEST));
            let variant_render: Vec<String> =
                pm_infra::shipped::template_manifest(first_dir(added)).unwrap().into_iter().filter(|entry| entry.render).map(|entry| entry.path).collect();
            let owned_by_variant = |path: &str| variant_render.iter().any(|root| path == root || path.starts_with(&format!("{root}/")));
            for (path, bytes) in &after {
                if before.get(path) != Some(bytes) && !in_namespace(path, added) && !owned_by_variant(path) && !allowed_outside(path, bytes, &rerendered) {
                    panic!("{base}->{added}: 범위 밖 파일을 바꿨다: {path}");
                }
            }
            let (dirs, doc) = adapter(added);
            for dir in dirs {
                let place = rel(&home, dir);
                assert!(place.is_dir() || place.is_file(), "{base}->{added}: {dir}");
                let shown = if place.is_file() { dir.to_string() } else { format!("{dir}/**") };
                let scope = run.out.lines().find(|line| line.contains("스코프:")).unwrap();
                assert!(scope.split([' ', '(', ')', ',']).any(|word| word == shown), "{base}->{added}: {shown}: {scope}");
            }
            for (path, bytes) in after.iter().filter(|(path, _)| in_namespace(path, added) && !path.ends_with(".py")) {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    assert!(operational_tokens(text).is_empty(), "{base}->{added}: {path} 에 토큰");
                }
            }
            assert!(home.join(doc).is_file());
            // 공유 진입 문서는 codex 와 `/` 표기 독자(opencode·agy)의 쌍에서만 두 표기를 병기하고, 그 밖에서 미리 있던 것은 그대로다.
            if let Some(doc_before) = before.get(doc) {
                let doc_after = std::str::from_utf8(&after[doc]).unwrap();
                let other = if base == "codex" { added } else { base };
                if [base, added].contains(&"codex") && ["opencode", "agy"].contains(&other) {
                    assert!(doc_after.contains("`$pm-bootstrap`(codex)") && doc_after.contains(&format!("`/pm-bootstrap`({other})")), "{base}->{added}");
                } else {
                    assert_eq!(doc_before, &after[doc], "{base}->{added}: {doc} 를 바꿨다");
                }
            }
            // 설치 기록은 정확히 바탕 ∪ 더한 것(등록 순서).
            let expected: Vec<&str> = HARNESSES.iter().copied().filter(|name| *name == base || *name == added).collect();
            assert_eq!(receipt_harnesses(&home), expected, "{base}->{added}");
            // 다시 그린 생성 산출물은 줄 수가 같고 바뀐 줄은 모두 두 라벨 병기다. 진입 앞붙임이 갈리는 쌍(codex 낌)은 pm_role.md 가 반드시 바뀐다.
            for path in [RAW_README] {
                let (Some(old), Some(new)) = (before.get(path), after.get(path)) else { continue };
                if old == new {
                    continue;
                }
                let (old, new) = (std::str::from_utf8(old).unwrap(), std::str::from_utf8(new).unwrap());
                assert_eq!(old.lines().count(), new.lines().count(), "{base}->{added}: {path} 줄 수");
                let changed: Vec<&str> = old.lines().zip(new.lines()).filter(|(a, b)| a != b).map(|(_, b)| b).collect();
                assert!(!changed.is_empty(), "{base}->{added}: {path}");
                for line in changed {
                    assert!(line.contains(&format!("({base}")) || line.contains(&format!("·{base})")), "{base}->{added}: {path}: {line}");
                    assert!(line.contains(&format!("({added}")) || line.contains(&format!("·{added})")), "{base}->{added}: {path}: {line}");
                }
            }
            let role = ".project_manager/wiki/pm_role.md";
            if [base, added].contains(&"codex") {
                assert_ne!(before[role], after[role], "{base}->{added}: {role} 표기가 따라오지 않았다");
            } else {
                // claude·opencode 는 진입 앞붙임(`/`)이 같아 공유 wiki 가 그대로다.
                assert_eq!(before[role], after[role], "{base}->{added}: {role} 를 바꿨다");
            }
            // manifest 는 뒤에 붙이기만 한다.
            let manifest_before = std::str::from_utf8(&before[MANIFEST]).unwrap();
            assert!(read(&home, MANIFEST).starts_with(manifest_before), "{base}->{added}: manifest 앞부분을 바꿨다");
            let block = added_block_paths(&home);
            // agy 가 더하는 행은 `.agents/skills` 하나이고 codex 홈은 이미 가진다.
            assert_eq!(block.is_empty(), (base, added) == ("codex", "agy"), "{base}->{added}: {block:?}");
            for path in &block {
                assert!(in_namespace(path, added) || owned_by_variant(path), "{base}->{added}: 구획 밖 행 {path}");
                assert!(rel(&home, path).exists(), "{base}->{added}: 구획 행이 디스크에 없다 {path}");
            }
            assert!(manifest_rows.iter().filter(|entry| block.contains(&entry.path)).all(|entry| entry.target_owned));
            // 엔진 행(비 `@render`) 수는 더한 하네스별로 정해져 있다(codex 1·opencode 3·claude 1·agy 0).
            let engine_rows: Vec<String> =
                manifest_rows.iter().filter(|entry| block.contains(&entry.path) && !entry.render).map(|entry| entry.path.clone()).collect();
            let expected_rows = match added { "agy" => 0, "opencode" => 3, _ => 1 };
            assert_eq!(engine_rows.len(), expected_rows, "{base}->{added}: {engine_rows:?}");
            if added == "codex" {
                assert!(engine_rows.iter().any(|row| CODEX_RULES == row || CODEX_RULES.starts_with(&format!("{row}/"))), "{engine_rows:?}");
            }
            let manifest = read(&home, MANIFEST);
            assert_eq!(lab.pm(&home, &["config", "add-harness", added]).code, 0);
            assert_eq!(read(&home, MANIFEST), manifest, "{base}->{added}: 다시 하면 manifest 가 바뀐다");
            lab.commit(&home);
            let update = lab.pm(&home, &["update", "--finish"]);
            assert_eq!(update.code, 0, "{base}->{added}: {}\n{}", update.out, update.err);
            assert_eq!(added_block_paths(&home), block, "{base}->{added}: 갱신이 구획을 바꿨다");
            let settled = snapshot(&home);
            assert_eq!(lab.pm(&home, &["update", "--finish"]).code, 0);
            let skip = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
            assert_eq!(skip(snapshot(&home)), skip(settled), "{base}->{added}: 두 번째 갱신이 바꿨다");
            // 폐기 행은 다음 실행이 뺀다(바탕마다 한 번이면 하네스 셋을 모두 지난다).
            if base == "claude" || (base == "opencode" && added == "claude") {
                let stale = format!("{}/obsolete_engine.py    @target-owned", dirs[0]);
                let text = read(&home, MANIFEST).replace("# <<< ", &format!("{stale}\n# <<< "));
                write(&home, MANIFEST, &text);
                assert!(added_block_paths(&home).contains(&format!("{}/obsolete_engine.py", dirs[0])), "폐기 행을 넣지 못했다");
                assert_eq!(lab.pm(&home, &["config", "add-harness", added]).code, 0);
                assert!(!added_block_paths(&home).contains(&format!("{}/obsolete_engine.py", dirs[0])), "{base}->{added}: 폐기 행이 남았다");
            }
            // 구획이 빈 쌍(codex 홈의 agy)은 그 판의 `@render` 행으로 본다.
            let managed = if block.is_empty() { &variant_render } else { &block };
            engine_and_render_files_sync_on_update(&lab, &home, &engine_rows, managed, base, added);
        }
    }
}

fn first_dir(harness: &str) -> &'static str {
    pm_core::install_rules::HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).unwrap().1[0]
}

/// opencode 홈에 claude: 계획은 카드·진입 문서·설정이고 호스트가 가진 `.claude/skills` 는 빼며, 적용은 이름을 넣고 wiki 를 그대로 두고
/// claude 안내만, 무시 파일은 claude 와 함께 온다, 갱신 뒤에도 구획이 남고 카드는 local.conf 값으로 다시 그린다.
/// Python `test_add_harness_claude_added_harness_copies_agents_excludes_host_owned_skills`,
/// `test_add_harness_apply_claude_creates_adapter_and_preserves_devstate`, `test_add_harness_claude_prints_only_claude_trust_guidance`,
/// `test_claude_ignore_file_arrives_only_with_the_claude_harness`, R6-06 넘김 `test_add_harness_claude_added_harness_survives_pm_update_roundtrip`·
/// `test_pm_update_rerenders_claude_added_harness_card_from_conf`.
#[test]
fn claude_onto_opencode_home() {
    let lab = Lab::new("ah-claude");
    let home = lab.installed("home", "opencode", &["--name", "Live Inst"]);
    assert!(!rel(&home, ".claude/.gitignore").exists());
    let dry = lab.pm(&home, &["config", "add-harness", "claude", "--dry-run"]);
    let planned = plan_paths(&home, &dry.out);
    assert!(!planned.iter().any(|path| path.starts_with(".claude/skills/")), "{planned:?}");
    assert!(planned.iter().any(|path| path.starts_with(".claude/agents/")) && planned.contains(&"CLAUDE.md".to_string()) && planned.contains(&".claude/settings.json".to_string()));
    assert!(planned.iter().all(|path| in_namespace(path, "claude")));
    let wiki_before = snapshot(&rel(&home, ".project_manager/wiki/tickets"));
    // opencode 가 이미 가진 `.claude/skills` 와 opencode 어댑터·공유 wiki 는 바이트 그대로여야 한다.
    assert!(rel(&home, ".claude/skills").is_dir());
    let kept: Vec<(&str, Vec<u8>)> = ["AGENTS.md", ".opencode/agents/pm.md", ".project_manager/wiki/pm_role.md"].into_iter().map(|path| (path, std::fs::read(rel(&home, path)).unwrap())).collect();
    let skills_before = snapshot(&rel(&home, ".claude/skills"));
    let run = lab.pm(&home, &["config", "add-harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("Claude Code permissions.allow 적용 조건 안내") && run.out.contains("Ignoring N permissions.allow entries"));
    assert!(!run.out.contains("2단계 trust 승인") && !run.out.contains("hook trust"));
    let claude_md = read(&home, "CLAUDE.md");
    assert!(claude_md.contains("Live Inst") && !claude_md.contains("{{PROJECT_NAME}}"));
    assert!(rel(&home, ".claude/agents/developer.md").is_file() && rel(&home, ".claude/.gitignore").is_file());
    assert!(rel(&home, ".claude/settings.json").is_file());
    for (path, bytes) in snapshot(&rel(&home, ".claude/agents")) {
        assert!(!String::from_utf8_lossy(&bytes).contains("{{PROJECT_NAME}}"), ".claude/agents/{path}");
    }
    for (path, bytes) in &kept {
        assert_eq!(&std::fs::read(rel(&home, path)).unwrap(), bytes, "범위 밖 {path} 를 바꿨다");
    }
    assert_eq!(snapshot(&rel(&home, ".claude/skills")), skills_before, "opencode 소유 .claude/skills 를 바꿨다");
    assert_eq!(snapshot(&rel(&home, ".project_manager/wiki/tickets")), wiki_before);
    write(&home, ".claude/settings.local.json", "{}\n");
    lab.commit(&home);
    assert!(!lab.status(&home).contains("settings.local.json"));
    assert!(added_block_paths(&home).contains(&".claude/agents".to_string()));
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}delegate.developer.harness=claude\ndelegate.developer.model=sonnet\n"));
    let update = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    assert!(added_block_paths(&home).contains(&".claude/agents".to_string()), "갱신이 claude 구획을 지웠다");
    let agents_row = pm_core::manifest_rules::parse_manifest_text(&read(&home, MANIFEST)).into_iter().find(|entry| entry.path == ".claude/agents").unwrap();
    assert!(agents_row.render, "{agents_row:?}");
    // 두 번째 갱신은 manifest 를 바꾸지 않는다.
    let manifest = read(&home, MANIFEST);
    assert_eq!(lab.pm(&home, &["update", "--finish"]).code, 0);
    assert_eq!(read(&home, MANIFEST), manifest, "추가 하네스 구획 때문에 manifest 가 매번 바뀐다");
    let card = read(&home, ".claude/agents/developer.md");
    assert!(card.starts_with("---\n") && card.lines().any(|line| line == "model: \"sonnet\""), "{}", &card[..card.len().min(400)]);
}

/// opencode 더하기: 계획 범위, 적용(토큰 없음, wiki 그대로), 다시 하면 손댄 카드를 백업, 호스트에 따라 `.claude/skills` 등재 여부, 두 추가
/// 하네스가 구획 머리 하나를 나눔, 다른 추가 하네스의 채택자 파일은 그리지 않음, 미리 놓인 토큰 꼴 파일은 그림, 홈의 opencode 모델 값으로 그림,
/// 호스트 core 가 소유한 경로는 등재하지 않음.
/// Python `test_add_harness_dry_run_opencode_scope`, `test_add_harness_apply_opencode_creates_adapter_and_preserves_devstate`,
/// `test_add_harness_apply_refresh_backs_up_and_stays_scoped`, `test_add_harness_opencode_added_harness_cross_ns_skills_by_host`(2),
/// `test_add_harness_two_added_harnesses_share_single_header`, `test_add_harness_render_scope_excludes_other_added_harness_adopter_files`,
/// `test_add_harness_renders_preexisting_token_form_added_harness_file`, `test_add_harness_draws_the_homes_opencode_and_delegate_values`,
/// `test_add_harness_subtracts_core_owned_ancestor_paths`, `test_add_harness_preserves_crlf_manifest_notation`.
#[test]
fn opencode_added_scope_and_rendering() {
    let lab = Lab::new("ah-opencode");
    let claude = lab.installed("claude", "claude", &["--name", "Live Inst"]);
    let dry = lab.pm(&claude, &["config", "add-harness", "opencode", "--dry-run"]);
    let planned = plan_paths(&claude, &dry.out);
    assert!(planned.contains(&"AGENTS.md".to_string()) && planned.contains(&".opencode/agents/pm.md".to_string()));
    assert!(planned.iter().all(|path| in_namespace(path, "opencode")) && !claude.join(".opencode").exists() && !claude.join("AGENTS.md").exists());
    // 미리 놓인 토큰 꼴 카드(출하 바이트 그대로)와 다른 추가 하네스의 채택자 파일.
    let token_card = pm_infra::shipped::file("templates/opencode/.opencode/agents/architect.md").unwrap();
    std::fs::create_dir_all(rel(&claude, ".opencode/agents")).unwrap();
    std::fs::write(rel(&claude, ".opencode/agents/architect.md"), token_card.bytes).unwrap();
    assert!(read(&claude, ".opencode/agents/architect.md").contains("{{"));
    assert_eq!(lab.pm(&claude, &["config", "add-harness", "codex"]).code, 0);
    write(&claude, ".codex/custom.md", "ADOPTER CUSTOM has {{PROJECT_NAME}} token\n");
    let conf = read(&claude, CONF);
    write(&claude, CONF, &format!("{conf}harness.opencode.pro_model={MODEL}\n"));
    let crlf = read(&claude, MANIFEST).replace('\n', "\r\n");
    write(&claude, MANIFEST, &crlf);
    let tickets = snapshot(&rel(&claude, ".project_manager/wiki/tickets"));
    let claude_md = read(&claude, "CLAUDE.md");
    let run = lab.pm(&claude, &["config", "add-harness", "opencode"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let manifest = read(&claude, MANIFEST);
    assert!(manifest.starts_with(&crlf[..crlf.find(pm_core::manifest_rules::ADDED_HARNESS_MANIFEST_BEGIN).unwrap()]), "core 줄이 바뀌었다");
    assert!(!manifest.replace("\r\n", "").contains('\n'), "LF 만 남은 줄이 생겼다");
    assert_eq!(manifest.matches(pm_core::manifest_rules::ADDED_HARNESS_MANIFEST_BEGIN).count(), 1);
    let block = added_block_paths(&claude);
    assert!([".opencode/agents", ".codex/agents", ".agents/skills"].iter().all(|path| block.contains(&path.to_string())), "{block:?}");
    assert!(!block.contains(&".claude/skills".to_string()), "claude 호스트는 .claude/skills 를 이미 가진다");
    for (path, bytes) in snapshot(&rel(&claude, ".opencode")) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("{{PROJECT_NAME}}") && !text.contains("{{OPENCODE_PRO_MODEL}}"), ".opencode/{path}");
    }
    // claude 홈의 진입 문서는 그대로다(공유 wiki 는 codex 를 이미 더한 홈이라 다시 그려진다. 두 하네스만인 경우는 `every_host_and_added_pair`).
    assert_eq!(read(&claude, "CLAUDE.md"), claude_md);
    assert!(!read(&claude, ".opencode/agents/architect.md").contains("{{"), "미리 놓인 토큰 꼴 파일을 그리지 않았다");
    assert!(read(&claude, ".opencode/agents/pm.md").lines().any(|line| line == format!("model: \"{MODEL}\"")));
    assert!(!read(&claude, ".opencode/agents/pm.md").contains("{{OPENCODE_PRO_MODEL}}"));
    assert!(read(&claude, "AGENTS.md").contains("Live Inst"));
    assert_eq!(read(&claude, ".codex/custom.md"), "ADOPTER CUSTOM has {{PROJECT_NAME}} token\n");
    assert_eq!(snapshot(&rel(&claude, ".project_manager/wiki/tickets")), tickets);
    // 다시: 손댄 카드를 백업하고 범위 안만.
    lab.commit(&claude);
    let pm_card = read(&claude, ".opencode/agents/pm.md");
    write(&claude, ".opencode/agents/pm.md", &format!("{pm_card}LOCAL CUSTOMIZE\n"));
    let role = read(&claude, ".project_manager/wiki/pm_role.md");
    let again = lab.pm(&claude, &["config", "add-harness", "opencode"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert!(plan_paths(&claude, &again.out).iter().all(|path| in_namespace(path, "opencode")));
    let today = common::today_utc();
    assert!(read(&claude, &format!(".pm_import_backups/{today}/.opencode/agents/pm.md")).contains("LOCAL CUSTOMIZE"));
    assert_eq!(read(&claude, ".project_manager/wiki/pm_role.md"), role);

    // codex 호스트: opencode 가 읽는 `.claude/skills` 를 복사·등재·그림.
    let codex = lab.installed("codex", "codex", &[]);
    assert_eq!(lab.pm(&codex, &["config", "add-harness", "opencode"]).code, 0);
    assert!(added_block_paths(&codex).contains(&".claude/skills".to_string()));
    let skills_entry = pm_core::manifest_rules::parse_manifest_text(&read(&codex, MANIFEST)).into_iter().find(|entry| entry.path == ".claude/skills").unwrap();
    assert!(skills_entry.render && skills_entry.target_owned, "{skills_entry:?}");
    let skills = snapshot(&rel(&codex, ".claude/skills"));
    assert!(skills.iter().any(|(path, _)| path.ends_with("SKILL.md")), "codex 호스트에 .claude/skills 가 복사되지 않았다");
    for (path, bytes) in &skills {
        assert!(operational_tokens(&String::from_utf8_lossy(bytes)).is_empty(), "codex 호스트의 .claude/skills/{path} 가 그려지지 않았다");
    }
    let manifest = read(&codex, MANIFEST);
    assert_eq!(lab.pm(&codex, &["config", "add-harness", "opencode"]).code, 0);
    assert_eq!(read(&codex, MANIFEST), manifest);

    // opencode 호스트에 opencode: core 가 소유한 경로는 등재하지 않는다.
    let opencode = lab.installed("opencode", "opencode", &[]);
    let run = lab.pm(&opencode, &["config", "add-harness", "opencode"]);
    assert_eq!(run.code, 0);
    assert!(!run.out.contains("추가 하네스 절"), "core 가 소유한 경로를 더하거나 뺐다: {}", run.out);
    assert!(!added_block_paths(&opencode).iter().any(|path| path.starts_with(".opencode")));
    assert!(read(&opencode, MANIFEST).lines().filter(|line| line.starts_with(".opencode/agents ")).count() <= 1);
}

/// 홈에 이미 있는 진입 문서·설정은 그대로(이전 설치가 깐 것이라 그대로 두는 파일 안내도 없음).
/// Python `test_add_harness_keeps_the_homes_entry_docs_and_settings`, `test_add_harness_codex_seeds_absent_and_quietly_skips_identical_agents_md`.
#[test]
fn existing_entry_docs_and_settings_are_kept() {
    let lab = Lab::new("ah-keep");
    let claude = lab.installed("claude", "claude", &[]);
    write(&claude, "CLAUDE.md", "# 우리 CLAUDE\n");
    write(&claude, ".claude/settings.json", "{\"mine\": true}\n");
    let run = lab.pm(&claude, &["config", "add-harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    // 진입 문서·설정 파일은 그대로 두고, 하네스 설정 반영(R7-05)이 설정 파일의 관리 키(`idleCompaction`) 한 멤버만 더한다(Python 과 같다).
    assert_eq!(
        (read(&claude, "CLAUDE.md"), read(&claude, ".claude/settings.json")),
        ("# 우리 CLAUDE\n".to_string(), "{\"mine\": true, \"idleCompaction\": false}\n".to_string())
    );
    let lines: Vec<&str> = run.out.lines().collect();
    assert!(lines.contains(&"  ✓ 하네스 설정 반영: .claude/settings.json idleCompaction (없음) → false"), "{}", run.out);
    assert!(lines.contains(&"  [keep] CLAUDE.md") && lines.contains(&"  [keep] .claude/settings.json"));
    assert!(!lines.iter().any(|line| line.starts_with("⚠️  그대로 두는 파일 ")));
    let codex = lab.installed("codex", "codex", &[]);
    let agents = read(&codex, "AGENTS.md");
    write(&codex, "AGENTS.md", &format!("{agents}LOCAL LINE\n"));
    let run = lab.pm(&codex, &["config", "add-harness", "opencode"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(read(&codex, "AGENTS.md").ends_with("LOCAL LINE\n"));
    assert!(run.out.lines().any(|line| line == "  [keep] AGENTS.md") && !run.out.lines().any(|line| line.starts_with("⚠️  그대로 두는 파일 ")));
    assert!(!plan_paths(&codex, &run.out).contains(&"AGENTS.md".to_string()));
    // 출하본과 같은 진입 문서도 계획에 없이 조용히 둔다.
    let same = lab.installed("same", "codex", &[]);
    let run = lab.pm(&same, &["config", "add-harness", "opencode"]);
    assert!(!plan_paths(&same, &run.out).contains(&"AGENTS.md".to_string()) && run.out.lines().any(|line| line == "  [keep] AGENTS.md"), "{}", run.out);
    assert!(!run.out.lines().any(|line| line.starts_with("⚠️  그대로 두는 파일 ")));
    // 없던 홈에는 깐다.
    let fresh = lab.installed("fresh", "claude", &["--name", "Live Inst"]);
    let run = lab.pm(&fresh, &["config", "add-harness", "codex"]);
    assert!(plan_paths(&fresh, &run.out).contains(&"AGENTS.md".to_string()) && read(&fresh, "AGENTS.md").contains("Live Inst"));
}

/// 거절은 쓰기 전이고 홈 트리 그대로: 모르는 하네스·`all`·`both`(Python 글), git 저장소 아닌 홈, 링크 manifest(홈 밖 파일 그대로), 링크 공유
/// 문서, manifest 없음, 깨진 설치 기록, 막힌 백업 자리(공유 문서 다시 그리기를 백업할 수 없음). 그리기 누출은 `[중단]` 한 줄.
/// Python `test_add_harness_rejects_both_and_unknown`, `test_pm_config.py::test_add_harness_bad_harness_end_to_end_rc1`,
/// `test_add_harness_rejects_symlink_manifest_before_copy`, `test_add_harness_rejects_symlinked_shared_doc_before_copy`,
/// `test_add_harness_render_failure_stops_with_one_line`, `test_add_harness_codex_root_doc_protection_bypasses_broken_backup_root`(쓰기 전 거절로 바꿈),
/// 설계 8.1 의 11·13·14.
#[test]
fn refusals_leave_the_home_unchanged() {
    let lab = Lab::new("ah-refuse");
    let home = lab.installed("home", "claude", &[]);
    for name in ["bogus", "all", "both"] {
        let err = refused(&lab, &home, &["config", "add-harness", name], "오류: add_harness: harness 는 ('claude', 'opencode', 'codex', 'agy') 중 하나여야 한다");
        assert!(err.trim_end().ends_with(&format!("(단일 harness 추가·집합 선택은 최초 import 소관): '{name}'")), "{err}");
    }
    let empty = lab.at("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let run = lab.pm(&empty, &["config", "add-harness", "bogus"]);
    assert_eq!(run.code, 1);
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);

    let plain = lab.at("plain");
    for (path, bytes) in snapshot(&home) {
        let target = rel(&plain, &path);
        if bytes == b"<dir>" {
            std::fs::create_dir_all(&target).unwrap();
        } else if !bytes.starts_with(b"<link>") {
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, &bytes).unwrap();
        }
    }
    refused(&lab, &plain, &["config", "add-harness", "codex"], "PM 홈은 자기 git 저장소의 최상위여야 합니다");

    let recorded = read(&home, RECEIPT);
    let misspelled = recorded.replace("\"claude\"", "\"claude\", \"codx\"");
    assert_ne!(misspelled, recorded);
    // 설치 기록이 없거나 깨졌으면 깔린 하네스를 알 수 없다. 더하는 하네스만 적은 기록을 만들지 않는다. 등록되지 않은 이름을
    // 뺀 기록도 만들지 않는다.
    for added in ["codex", "agy"] {
        for args in [&["config", "add-harness", added][..], &["config", "add-harness", added, "--dry-run"]] {
            std::fs::remove_file(rel(&home, RECEIPT)).unwrap();
            refused(&lab, &home, args, "[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: ");
            for broken in ["{broken", "{\"harnesses\": []}"] {
                write(&home, RECEIPT, broken);
                refused(&lab, &home, args, "InstallReceiptError");
            }
            write(&home, RECEIPT, &misspelled);
            let err = refused(&lab, &home, args, "[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: codx. ");
            assert!(err.contains(" 를 고친 뒤 같은 명령을 다시 실행한다 (") && !err.contains("판정에서 제외합니다"), "{err}");
        }
    }
    common::git(&lab.tmp, &home, &["checkout", "--", RECEIPT]);

    let manifest = read(&home, MANIFEST);
    std::fs::remove_file(rel(&home, MANIFEST)).unwrap();
    refused(&lab, &home, &["config", "add-harness", "codex"], "");
    write(&home, MANIFEST, &manifest);

    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}delegate.architect.reasoning=bogus\n"));
    let run = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(run.code, 1, "{}", run.out);
    let stops: Vec<&str> = run.err.lines().filter(|line| line.starts_with("[중단]")).collect();
    assert_eq!(stops.len(), 1, "{}", run.err);
    assert!(stops[0].starts_with("[중단] 하네스 추가를 마치지 못했습니다: ") && stops[0].contains("`delegate.architect.reasoning=bogus`") && stops[0].ends_with("고친 뒤 같은 명령을 다시 실행하십시오."));
    assert!(!run.err.contains("Traceback"));
    // 그리기의 값 확인은 복사한 파일을 그리는 자리라 첫 쓰기 뒤다(F-003 전수 표): 어댑터 파일·구획은 남고 설치 기록에는 codex 가 없다.
    // 값을 고친 뒤 같은 명령이 맞춘다.
    assert!(home.join(".codex").exists() && receipt_harnesses(&home) == ["claude"]);
    write(&home, CONF, &conf);
    let again = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert_eq!(receipt_harnesses(&home), ["claude", "codex"]);
    let home = lab.installed("home2", "claude", &[]);
    // 백업해야 바꿀 수 있는 공유 문서.
    write(&home, RAW_README, &format!("{}\n채택자가 쓴 줄\n", read(&home, RAW_README)));

    write(&home, ".pm_import_backups", "not a directory");
    write(&home, "AGENTS.md", "LOCAL AGENTS\n");
    refused(&lab, &home, &["config", "add-harness", "codex"], ".pm_import_backups");
    assert_eq!(read(&home, "AGENTS.md"), "LOCAL AGENTS\n");
    assert_eq!(read(&home, ".pm_import_backups"), "not a directory");
    std::fs::remove_file(rel(&home, ".pm_import_backups")).unwrap();
    std::fs::remove_file(rel(&home, "AGENTS.md")).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = lab.at("outside");
        write(&outside, "manifest", "ORIGINAL EXTERNAL\n");
        write(&outside, "role.md", "EXTERNAL ROLE `/pm-bootstrap`\n");
        let manifest_path = rel(&home, MANIFEST);
        let saved = std::fs::read(&manifest_path).unwrap();
        std::fs::remove_file(&manifest_path).unwrap();
        symlink(rel(&outside, "manifest"), &manifest_path).unwrap();
        refused(&lab, &home, &["config", "add-harness", "opencode"], "add-harness 거부: engine.manifest 경로가 안전하지 않습니다");
        std::fs::remove_file(&manifest_path).unwrap();
        std::fs::write(&manifest_path, saved).unwrap();
        let role = rel(&home, ".project_manager/wiki/pm_role.md");
        std::fs::remove_file(&role).unwrap();
        symlink(rel(&outside, "role.md"), &role).unwrap();
        refused(&lab, &home, &["config", "add-harness", "codex"], "오류: ");
        assert_eq!(read(&outside, "manifest"), "ORIGINAL EXTERNAL\n");
        assert_eq!(read(&outside, "role.md"), "EXTERNAL ROLE `/pm-bootstrap`\n");
        assert!(!home.join(".codex").exists() && !home.join(".opencode").exists());
    }
}

/// 도중 실패: 어댑터 폴더에 쓸 수 없으면 사유 줄과 멈춤 글, 1, 설치 기록·manifest 구획은 그대로. 원인을 없앤 뒤 같은 명령이 맞춘다(unix).
#[cfg(unix)]
#[test]
fn copy_failure_stops_before_records_and_rerun_converges() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("ah-midrun");
    let home = lab.installed("home", "claude", &[]);
    std::fs::create_dir_all(rel(&home, ".codex/agents")).unwrap();
    std::fs::set_permissions(rel(&home, ".codex/agents"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let receipt = read(&home, RECEIPT);
    let manifest = read(&home, MANIFEST);
    let run = lab.pm(&home, &["config", "add-harness", "codex"]);
    std::fs::set_permissions(rel(&home, ".codex/agents"), std::fs::Permissions::from_mode(0o755)).unwrap();
    if run.code == 0 {
        return; // root 로 돌면 권한이 막지 않는다.
    }
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.lines().last().unwrap().starts_with("오류: 복사하지 못한 파일이 ") && run.err.contains("하네스 추가를 멈췄습니다(engine.manifest 등재·설치 기록 전)"), "{}", run.err);
    assert_eq!((read(&home, RECEIPT), read(&home, MANIFEST)), (receipt, manifest));
    let again = lab.pm(&home, &["config", "add-harness", "codex"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert_eq!(receipt_harnesses(&home), ["claude", "codex"]);
}

/// 도움말과 사용법: `pm config` 목록에 있고, `--help` 는 0, 위치 인자 없음은 2(사용법 줄에 `config add-harness`).
/// Python `test_add_harness_help_usage_shows_facade_prog`, `test_add_harness_error_usage_shows_facade_prog`, `test_add_harness_surfaced_in_help`.
#[test]
fn help_and_usage() {
    let lab = Lab::new("ah-help");
    let home = lab.installed("home", "claude", &[]);
    let help = lab.pm(&home, &["config", "add-harness", "--help"]);
    assert_eq!(help.code, 0);
    assert!(help.out.contains("Usage: pm config add-harness") && !help.out.contains("pm_import.py") && !help.out.contains("pm_config.py"));
    let missing = lab.pm(&home, &["config", "add-harness"]);
    assert_eq!(missing.code, 2);
    assert!(missing.err.contains("pm config add-harness"));
    let listing = lab.pm(&home, &["config"]);
    assert_eq!(listing.code, 1);
    assert!(listing.out.contains("add-harness") && listing.out.contains("apply"));
}

/// local.conf 는 첫 쓰기 전에 읽는다 — UTF-8 이 아닌 줄이 든 local.conf 와 폴더인 local.conf 에서 add-harness(와 `--dry-run`)는 1, 표준 오류에
/// 읽기 오류, 홈 트리 그대로다(R6-05 F-003).
#[test]
fn unreadable_local_conf_is_refused_before_writing() {
    let lab = Lab::new("ah-conf");
    let home = lab.installed("home", "claude", &[]);
    let conf = rel(&home, CONF);
    let mut bytes = std::fs::read(&conf).unwrap();
    bytes.extend_from_slice(b"project.name=\xff\n");
    std::fs::write(&conf, &bytes).unwrap();
    for args in [&["config", "add-harness", "codex"][..], &["config", "add-harness", "codex", "--dry-run"]] {
        let err = refused(&lab, &home, args, "UTF-8 오류");
        assert!(err.starts_with("[엔진 오류] UTF-8 오류: 'utf-8' codec can't decode byte 0xff"), "{err}");
    }
    assert!(!home.join("AGENTS.md").exists() && !home.join(".codex").exists());
    std::fs::remove_file(&conf).unwrap();
    std::fs::create_dir_all(&conf).unwrap();
    refused(&lab, &home, &["config", "add-harness", "codex"], "[엔진 오류] ");
    assert!(!home.join(".codex").exists());
}

//! 훅 세트 검사(R7-09, `pm_infra::hook_sets`) — 설정 읽기 갈래(없음·깨짐·링크·폴더·아주 큰 파일·꼴이 어긋난 칸), 설치 안 된 하네스,
//! 읽기만 함(J-4), 출력 틀의 Python 바이트 대조(`tests/data/hook_set_py_lines.txt`, 생성기 `tools/twoway/gen_hook_set_py_lines.py`).
//! 실행 파일 없음 소견은 T-1181 이 지웠다(홈에 실행 파일을 두지 않는다).
//!
//! 옮긴 Python 시험(`tests/test_adapter_hook_set_generation.py`, 바꿔 옮김): `broken_config_json_is_not_a_finding`(Rust 는 엔진 오류, D6),
//! `broken_or_absent_config_yields_no_entrypoint_finding`(없음만 건너뜀).

use pm_core::hook_set_rules::{hook_set, HookSetKind, HOOK_SETS};
use pm_infra::hook_sets::*;
use pm_infra::shipped::file;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 시험 하나의 임시 홈 — 버려질 때(실패로 풀릴 때도) 지운다.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("hook-sets-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/hook_set_py_lines.txt");

fn path_of(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = path_of(root, rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// 출하본 설정을 모두 둔 홈.
fn home() -> TempDir {
    let dir = TempDir::new();
    for spec in HOOK_SETS {
        put(dir.path(), spec.config_relpath, file(spec.template_key).unwrap().bytes);
    }
    dir
}

/// 홈 트리의 (경로 → 바이트·수정 시각).
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path.clone());
                out.insert(path, (Vec::new(), meta.modified().unwrap()));
            } else if meta.is_file() {
                out.insert(path.clone(), (std::fs::read(&path).unwrap(), meta.modified().unwrap()));
            } else {
                out.insert(path, (Vec::new(), meta.modified().unwrap()));
            }
        }
    }
    out
}

fn kinds(report: &HookSetReport) -> Vec<(&str, HookSetKind, String)> {
    report.findings.iter().map(|finding| (finding.harness, finding.kind, finding.subject.clone())).collect()
}

/// Python 자료의 묶음 — 이름 → 줄.
fn python_sections() -> BTreeMap<String, Vec<String>> {
    let text = std::fs::read_to_string(DATA).unwrap();
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current = String::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("## ") {
            current = name.to_string();
            sections.insert(current.clone(), Vec::new());
        } else {
            sections.get_mut(&current).expect("묶음 머리 뒤의 줄").push(line.to_string());
        }
    }
    sections
}

/// Python 줄을 (머리, 하네스, 사유, 고칠 줄) 소견으로 나눠 Rust 틀로 다시 그린다. 머리·구분·끝 마침표·고칠 줄 앞붙임이 Rust 상수와 같아야
/// 나뉜다(다르면 실패).
fn reframe(lines: &[String], heads: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = &lines[index];
        let head = heads.iter().find(|head| line.starts_with(&format!("{head}("))).unwrap_or_else(|| panic!("모르는 머리: {line}"));
        let rest = &line[head.len() + 1..];
        let (harness, detail) = rest.split_once(") — ").unwrap_or_else(|| panic!("구분 없음: {line}"));
        let detail = detail.strip_suffix('.').unwrap_or_else(|| panic!("끝 마침표 없음: {line}"));
        index += 1;
        let mut fixes = Vec::new();
        while index < lines.len() && lines[index].starts_with(FIX_PREFIX) {
            fixes.push(lines[index][FIX_PREFIX.len()..].to_string());
            index += 1;
        }
        out.extend(frame_lines(head, harness, detail, &fixes));
        if index < lines.len() && lines[index] == DRY_RUN_NOTE.replace("pm update", "pm-update") {
            out.push(DRY_RUN_NOTE.replace("pm update", "pm-update"));
            index += 1;
        }
    }
    out
}

/// 다른 동작 D7 — Python 막는 문·dry-run 표시의 `pm-update` 를 `pm update` 로, `rc2 로 ` 를 지운다(그 둘만).
fn d7(text: &str) -> String {
    text.replace("pm-update", "pm update").replace("rc2 로 ", "")
}

#[test]
fn hook_sets_read_judge_and_match_python_frames() {
    let harnesses = ["claude", "codex", "agy"];

    // ── 출하본 그대로: 소견 0(홈에 실행 파일이 없어도). 설치 안 된 하네스는 건너뜀 ──
    let healthy = home();
    let before = snapshot(healthy.path());
    let report = check_hook_sets(healthy.path(), &harnesses).unwrap();
    assert_eq!(report, HookSetReport::default());
    assert!(!report.failed());
    assert_eq!(snapshot(healthy.path()), before, "판정은 읽기만 한다");
    assert!(check_hook_sets(healthy.path(), &["opencode"]).unwrap().findings.is_empty());
    assert!(check_hook_sets(healthy.path(), &[]).unwrap().findings.is_empty());

    // ── 설정 없음은 건너뜀(Python F1), 진입점만 빠짐은 알림 ──
    let partial = home();
    std::fs::remove_file(path_of(partial.path(), ".codex/hooks.json")).unwrap();
    let settings = file(hook_set("claude").unwrap().template_key).unwrap().text().unwrap();
    let narrowed = settings.replacen("\"matcher\": \"Agent\"", "\"matcher\": \"AgentX\"", 1);
    assert_ne!(narrowed, settings);
    put(partial.path(), ".claude/settings.json", narrowed.as_bytes());
    let report = check_hook_sets(partial.path(), &harnesses).unwrap();
    assert!(report.findings.is_empty());
    assert_eq!(report.entrypoints.len(), 1);
    let lines = update_report_lines(&report, false);
    assert_eq!(
        lines,
        [
            "⚠️  어댑터 훅 진입점 누락(claude) — .claude/settings.json 에 PreToolUse 진입점(matcher 'Agent' → pm hook claude delegate-channel)이 없다 — 이 진입점의 가드는 실행되지 않는다.",
            "    → pm config sync-adapter-config --accept .claude/settings.json (이 판의 진입점을 담은 config 로 되돌린다)",
            "    → 채택자가 그 이벤트의 훅을 의도적으로 끈 상태면 이 줄은 무시해도 된다(차단 아님)",
        ]
    );
    assert!(check_report_lines(&report).is_empty(), "--check 는 진입점 소견을 내지 않는다");

    // ── agy: 진입점 하나를 지우거나 훅을 끄면 알림, 모르는 이름은 막음 ──
    let agy = home();
    let hooks = file(hook_set("agy").unwrap().template_key).unwrap().text().unwrap();
    let judged = |text: &str| {
        put(agy.path(), ".agents/hooks.json", text.as_bytes());
        check_hook_sets(agy.path(), &["agy"]).unwrap()
    };
    let missing = judged(&hooks.replacen("PreToolUse", "PostToolUse", 1));
    assert!(missing.findings.is_empty());
    let lines = update_report_lines(&missing, false);
    assert!(lines.iter().any(|line| line.contains("누락(agy)") && line.contains("pm hook agy pre-tool")), "{lines:?}");
    assert_eq!(judged(&hooks.replacen("\"pm\": {", "\"pm\": { \"enabled\": false,", 1)).entrypoints.len(), 3);
    let lines = update_report_lines(&judged(&hooks.replacen("\"Stop\"", "\"PostToolUse\"", 1)), false);
    assert!(lines.iter().any(|line| line.contains("누락(agy)") && line.contains("pm hook agy stop")), "{lines:?}");
    let added = hooks.replacen("\"pm\": {", "\"mine\": {\"Stop\": [{\"type\": \"command\", \"command\": \"./x.sh\"}]},\n  \"pm\": {", 1);
    assert_eq!(judged(&added), HookSetReport::default(), "채택자가 더한 훅");
    assert_eq!(kinds(&judged(&hooks.replacen("agy pre-tool", "agy pre-tools", 1))), [("agy", HookSetKind::UnsupportedName, "pre-tools".to_string())]);

    // ── 모르는 이름은 정방향 소견(막음, dry-run 표시) ──
    let unknown = home();
    put(unknown.path(), ".claude/settings.json", settings.replacen("hook claude ctx\"", "hook claude ctxx\"", 1).as_bytes());
    let before = snapshot(unknown.path());
    let report = check_hook_sets(unknown.path(), &["claude"]).unwrap();
    assert_eq!(snapshot(unknown.path()), before, "판정은 읽기만 한다");
    assert_eq!(kinds(&report), [("claude", HookSetKind::UnsupportedName, "ctxx".to_string())]);
    assert_eq!(report.entrypoints.len(), 1, "첫 ctx 진입점이 빠진다");
    assert!(report.failed());
    assert!(check_report_lines(&report)[0].starts_with("[중단] 어댑터 훅 세트 버전 불일치(claude) — .claude/settings.json 이 부르는 훅 이름 `ctxx` "));
    assert_eq!(update_report_lines(&report, true).last().unwrap(), DRY_RUN_NOTE);
    assert!(!update_report_lines(&report, false).contains(&DRY_RUN_NOTE.to_string()));

    // ── 깨진 설정은 엔진 오류(D6), 꼴이 어긋난 칸은 판정 단위에서 빠짐, 어떤 바이트에도 panic 없음 ──
    let broken = home();
    let cases: [(&str, &[u8], Option<&str>); 9] = [
        ("JSON 아님", b"{\"hooks\": ", Some("JSON")),
        ("UTF-8 아님", b"{\"a\": \"\xff\"}", Some("UTF-8 이 아님")),
        ("최상위 배열", b"[]", Some("최상위가 객체가 아님")),
        ("깊은 중첩", &[b'['; 100_000], Some("JSON")),
        ("hooks 글", b"{\"hooks\": \"x\"}", None),
        ("묶음 숫자", b"{\"hooks\": {\"PreToolUse\": 3}}", None),
        ("항목 꼴", b"{\"hooks\": {\"PreToolUse\": [7, {\"hooks\": {}}, {\"matcher\": 1, \"hooks\": [1, {\"command\": 5}]}]}}", None),
        ("빈 객체", b"{}", None),
        ("널 바이트", b"{\"hooks\": {\"A\": [{\"hooks\": [{\"command\": \".project_manager/bin/pm hook claude \\u0000\"}]}]}}", None),
    ];
    for (name, bytes, error) in cases {
        put(broken.path(), ".claude/settings.json", bytes);
        let result = check_hook_sets(broken.path(), &["claude"]);
        match error {
            Some(part) => {
                let error = result.expect_err(name);
                assert_eq!(error.kind, "AdapterConfigChannelUnavailable", "{name}");
                assert!(error.detail.contains(".claude/settings.json") && error.detail.contains(part), "{name}: {}", error.detail);
            }
            None => assert!(result.unwrap().findings.is_empty(), "{name}"),
        }
    }
    let mut big = String::from("{\"hooks\": {\"PreToolUse\": [");
    for index in 0..5_000 {
        big.push_str(&format!("{{\"matcher\": \"m{index}\", \"hooks\": [{{\"command\": \".project_manager/bin/pm hook claude ctx\"}}]}},"));
    }
    big.push_str("{\"hooks\": []}]}}");
    put(broken.path(), ".claude/settings.json", big.as_bytes());
    let report = check_hook_sets(broken.path(), &["claude"]).unwrap();
    assert!(report.findings.is_empty() && report.entrypoints.len() == 6, "아주 큰 파일: {}", report.entrypoints.len());
    std::fs::remove_file(path_of(broken.path(), ".claude/settings.json")).unwrap();
    std::fs::create_dir_all(path_of(broken.path(), ".claude/settings.json")).unwrap();
    let error = check_hook_sets(broken.path(), &["claude"]).expect_err("폴더");
    assert!(error.detail.contains("어댑터 config 를 읽을 수 없다"), "{}", error.detail);

    #[cfg(unix)]
    {
        let linked = home();
        let real = path_of(linked.path(), ".claude/real.json");
        std::fs::rename(path_of(linked.path(), ".claude/settings.json"), &real).unwrap();
        std::os::unix::fs::symlink(&real, path_of(linked.path(), ".claude/settings.json")).unwrap();
        assert_eq!(check_hook_sets(linked.path(), &["claude"]).unwrap(), HookSetReport::default(), "링크는 따라가 읽는다");
        std::fs::remove_file(&real).unwrap();
        let error = check_hook_sets(linked.path(), &["claude"]).expect_err("끊긴 링크");
        assert!(error.detail.contains("어댑터 config 를 읽을 수 없다"), "{}", error.detail);
    }

    // ── 출하본 단위: 모든 하네스가 읽힌다 ──
    for spec in HOOK_SETS {
        assert!(!shipped_units(&spec).unwrap().is_empty(), "{}", spec.harness);
    }

    // ── 출력 틀: Python 줄을 같은 (하네스, 사유, 고칠 줄)로 Rust 틀에 넣으면 바이트가 같다. 막는 문·dry-run 표시는 D7 둘만 바꾼 뒤 같다 ──
    let python = python_sections();
    assert_eq!(python.keys().map(String::as_str).collect::<Vec<_>>(), ["block-after-apply", "block-no-change", "check", "update", "update-dry-run"]);
    assert_eq!(reframe(&python["check"], &[CHECK_HEAD]), python["check"]);
    assert_eq!(reframe(&python["update"], &[UPDATE_HEAD, ENTRYPOINT_HEAD]), python["update"]);
    assert_eq!(reframe(&python["update-dry-run"], &[UPDATE_HEAD, ENTRYPOINT_HEAD]), python["update-dry-run"]);
    assert_eq!(d7(python["update-dry-run"].last().unwrap()), DRY_RUN_NOTE);
    assert_eq!(python["block-no-change"].len(), 1);
    assert_eq!(d7(&python["block-no-change"][0]), UPDATE_GATE_NO_CHANGE);
    assert_eq!(d7(&python["block-after-apply"][0]), update_gate_after_apply(3));
}

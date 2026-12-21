//! 출하에서 빠진 경로가 계획 경로와 대소문자만 다를 때(R6-06 수정 F-003, K2). 대소문자를 가리는 파일 시스템에서는 기록과 내용이 같은
//! `.claude/skills/PM-BOOTSTRAP/SKILL.md` 가 계획의 `pm-bootstrap/SKILL.md` 와 다른 파일이라 지우고 `[delete]` 줄을 낸다. 대소문자를 가리지
//! 않는 파일 시스템(Windows, macOS 기본값)에서는 그 경로가 계획의 파일로 열리므로 지우지 않고 기록에서만 빼며, 정확한 이름 없이 다른 파일로
//! 열리는 빠진 경로는 지우지 않고 N2 로 알린다. 어느 갈래인지는 실행 때 시험 폴더에서 잰다(OS 이름으로 가르지 않는다).

use crate::common;

use common::update_home::{write, UpdateHome, CONF, RECEIPT};
use pm_core::adapter_judgment::content_sha256;
use pm_core::shipped_record::{apply_receipt_patch, parse_shipped, render_install_receipt, ReceiptPatch, ShippedEntry};
use pm_pycompat::pyjson::loads;

const PLANNED: &str = ".claude/skills/pm-bootstrap/SKILL.md";
const UPPER: &str = ".claude/skills/PM-BOOTSTRAP/SKILL.md";

fn record(home: &UpdateHome, rel: &str, bytes: &[u8]) {
    let mut document = loads(&home.read(RECEIPT)).unwrap();
    let entry = ShippedEntry::EngineOwned { sha256: content_sha256(bytes) };
    apply_receipt_patch(&mut document, &ReceiptPatch { harnesses: None, set: vec![(rel.to_string(), entry)], remove: Vec::new() }).unwrap();
    write(&home.path(RECEIPT), render_install_receipt(&document).as_bytes());
}

fn recorded(home: &UpdateHome, rel: &str) -> bool {
    parse_shipped(&loads(&home.read(RECEIPT)).unwrap()).unwrap().contains_key(rel)
}

/// 시험 폴더의 파일 시스템이 대소문자를 가리는가(이름만 바꿔 열어 본다).
fn case_sensitive(home: &UpdateHome) -> bool {
    let probe = home.tmp.0.join("CaseProbe");
    std::fs::write(&probe, b"x").unwrap();
    let sensitive = !home.tmp.0.join("caseprobe").exists();
    std::fs::remove_file(&probe).unwrap();
    sensitive
}

#[test]
fn dropped_path_differing_only_in_case() {
    let home = UpdateHome::new("update-case-fold", CONF);
    assert_eq!(home.pm(&["update", "--finish"]).code, 0);
    home.commit();
    let planned = std::fs::read(home.path(PLANNED)).unwrap();
    if case_sensitive(&home) {
        // 다른 파일: 기록과 같으면 지우고 알린다. 계획의 파일은 그대로다.
        write(&home.path(UPPER), b"old upper\n");
        record(&home, UPPER, b"old upper\n");
        let run = home.pm(&["update", "--finish"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.out.contains(&format!("  [delete] {}\n", UPPER)), "{}", run.out);
        assert!(!home.path(UPPER).exists());
        assert_eq!(std::fs::read(home.path(PLANNED)).unwrap(), planned);
        assert!(!recorded(&home, UPPER));
    } else {
        // 같은 파일로 열린다: 지우지 않고 알리지도 않으며 기록에서만 뺀다.
        record(&home, UPPER, &planned);
        let run = home.pm(&["update", "--finish"]);
        // 설치본이 아닌 파일로 띄운 `--finish` 는 PC 설치 판정 줄(`  설치본: … (그대로, 같은 판)`)을 앞에 낸다(T-1181).
        let rest: Vec<&str> = run.out.lines().filter(|line| !line.starts_with("  설치본: ")).collect();
        assert_eq!((run.code, rest), (0, vec!["최신 — 변경 없음."]), "{}", run.out);
        assert_eq!(std::fs::read(home.path(PLANNED)).unwrap(), planned);
        assert!(!recorded(&home, UPPER));
        // 정확한 이름 없이 대소문자만 다른 다른 파일로 열리는 빠진 경로: 지우지 않고 N2 로 알린다.
        let lower = ".claude/skills/pm-zzz/skill.md";
        let upper = ".claude/skills/pm-zzz/SKILL.md";
        write(&home.path(lower), b"zzz\n");
        record(&home, upper, b"zzz\n");
        let run = home.pm(&["update", "--finish"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.out.contains(&format!("    - {upper}\n")) && !run.out.contains("[delete]"), "{}", run.out);
        assert_eq!(std::fs::read(home.path(lower)).unwrap(), b"zzz\n");
    }
}

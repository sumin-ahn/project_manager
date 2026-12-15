//! 어댑터 설정 판정 규칙 (Python `infra/adapter_baseline.content_sha256`, `app/adapter_report.judge_adapter_configs` 의 판정 갈래와
//! `adapter_config_convergence_status`, `cli/config_adapter.py` 의 라벨 표, `app/adapter_templates._template_generation_size`,
//! `app/adapter_accept.adapter_config_drift_summary`, `app/update_adapters.py` 의 안내 상수 넷).
//!
//! 판정은 내용 해시 셋(dest, 최신 출하본, 기록)만 본다. 수렴은 기록 유무와 무관하게 in-sync managed 를 수렴으로 본다(K8, 다른 동작 D7).

use crate::adapter_specs::{ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_REPORT};
use crate::sha256::sha256_hex;
use pm_pycompat::pydifflib::{OpTag, SequenceMatcher};
use pm_pycompat::pyfmt::py_splitlines;

/// `_ADAPTER_CONFIG_ACCEPT_HINT`.
pub const ADAPTER_CONFIG_ACCEPT_HINT: &str = "./pm-config.sh sync-adapter-config --accept";
/// `_ADAPTER_CONFIG_LIST_HINT`.
pub const ADAPTER_CONFIG_LIST_HINT: &str = "./pm-config.sh sync-adapter-config --list (Windows 는 `.\\pm-config.cmd`)";
/// `_ADAPTER_CONFIG_WINDOWS_HINT`.
pub const ADAPTER_CONFIG_WINDOWS_HINT: &str = "Windows 는 `.\\pm-config.cmd`";
/// `_ADAPTER_BACKUP_HINT`.
pub const ADAPTER_BACKUP_HINT: &str = ".pm_import_backups/<DATE>/";

const CONVERGED: &str = "converged";
const REPORT_ONLY: &str = "report-only";

/// `content_sha256(bytes)` — UTF-8 이면 `\r\n` 을 `\n` 으로 접은 뒤, 아니면 원 바이트의 sha256 16진.
pub fn content_sha256(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if text.contains("\r\n") => sha256_hex(text.replace("\r\n", "\n").as_bytes()),
        _ => sha256_hex(bytes),
    }
}

/// 3방향 판정.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigStatus {
    InSync,
    Unedited,
    Edited,
    Unrecorded,
}

impl ConfigStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ConfigStatus::InSync => "in-sync",
            ConfigStatus::Unedited => "unedited",
            ConfigStatus::Edited => "edited",
            ConfigStatus::Unrecorded => "unrecorded",
        }
    }
}

/// dest == 최신 → in-sync, 아니고 기록 없음 → unrecorded, 기록 == dest → unedited, 그 밖 edited.
pub fn judge_status(dest_sha256: &str, template_sha256: &str, record_sha256: Option<&str>) -> ConfigStatus {
    match record_sha256 {
        _ if dest_sha256 == template_sha256 => ConfigStatus::InSync,
        None => ConfigStatus::Unrecorded,
        Some(record) if record == dest_sha256 => ConfigStatus::Unedited,
        Some(_) => ConfigStatus::Edited,
    }
}

/// 완료 판정 — report 는 `report-only`, in-sync managed 는 `converged`(기록 유무와 무관, D7), 그 밖은 판정 이름.
pub fn adapter_config_convergence_status(mode: &str, status: ConfigStatus) -> &'static str {
    if mode != ADAPTER_CONFIG_MANAGED {
        return REPORT_ONLY;
    }
    match status {
        ConfigStatus::InSync => CONVERGED,
        other => other.as_str(),
    }
}

/// 수렴이거나 report 인가(완료를 막지 않는 판정).
pub fn is_settled(mode: &str, status: ConfigStatus) -> bool {
    matches!(adapter_config_convergence_status(mode, status), CONVERGED | REPORT_ONLY)
}

/// 목록 라벨(Python `_ADAPTER_CONFIG_STATUS_LABEL`·`_ADAPTER_CONFIG_REPORT_LABEL`).
pub fn list_label(mode: &str, status: ConfigStatus) -> &'static str {
    let report = mode == ADAPTER_CONFIG_REPORT;
    match status {
        ConfigStatus::InSync => "최신 (template 과 동일)",
        ConfigStatus::Unedited if report => "무편집 — 보고 전용(자동 갱신 안 함·수용은 --accept)",
        ConfigStatus::Unedited => "무편집 — 다음 동기가 자동 갱신",
        ConfigStatus::Edited if report => "채택자 편집 — 보고 전용(수용은 --accept)",
        ConfigStatus::Edited => "채택자 편집 — 보존(수용은 --accept)",
        ConfigStatus::Unrecorded if report => "기록 없음 — 보고 전용(수용은 --accept)",
        ConfigStatus::Unrecorded => "기록 없음 — 보존(수용은 --accept)",
    }
}

/// `_template_generation_size(old, current)` — (+줄, -줄, 첫 차이 current 줄 번호, 차이 없으면 1). autojunk 끔.
pub fn template_generation_size(old: &[&str], current: &[&str]) -> (usize, usize, usize) {
    let matcher = SequenceMatcher::new(old, current, false);
    let (mut added, mut removed, mut first) = (0, 0, None);
    for code in matcher.get_opcodes().into_iter().filter(|code| code.tag != OpTag::Equal) {
        first.get_or_insert(code.j1 + 1);
        removed += code.i2 - code.i1;
        added += code.j2 - code.j1;
    }
    (added, removed, first.unwrap_or(1))
}

/// 표시용 글 — 깨진 바이트는 U+FFFD, 범용 줄바꿈(Python `read_text(errors="replace")`).
pub fn display_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.into_owned()
    }
}

/// `adapter_config_drift_summary` — `채택자 N줄 ↔ template M줄 · 첫 차이 K줄`.
pub fn adapter_config_drift_summary(dest: &[u8], template: &[u8]) -> String {
    let (dest_text, template_text) = (display_text(dest), display_text(template));
    let (dest_lines, template_lines) = (py_splitlines(&dest_text, false), py_splitlines(&template_text, false));
    let first = dest_lines
        .iter()
        .zip(&template_lines)
        .position(|(left, right)| left != right)
        .map_or(dest_lines.len().min(template_lines.len()) + 1, |index| index + 1);
    format!("채택자 {}줄 ↔ template {}줄 · 첫 차이 {first}줄", dest_lines.len(), template_lines.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_content_sha256_folds_newline_notation`, `test_content_sha256_accepts_bytes_payload`(옮김), 판정 네 갈래, 수렴, 라벨,
    /// 줄 차이 크기, 차이 요약.
    #[test]
    fn hashes_judgments_and_labels() {
        assert_eq!(content_sha256(b"a\r\nb\r\n"), content_sha256(b"a\nb\n"));
        assert_eq!(content_sha256(b"a\nb\n"), sha256_hex(b"a\nb\n"));
        assert_ne!(content_sha256(b"a\rb"), content_sha256(b"a\nb"));
        assert_eq!(content_sha256(b"\xff\r\n"), sha256_hex(b"\xff\r\n"));
        assert_eq!(judge_status("d", "d", None), ConfigStatus::InSync);
        assert_eq!(judge_status("d", "t", None), ConfigStatus::Unrecorded);
        assert_eq!(judge_status("d", "t", Some("d")), ConfigStatus::Unedited);
        assert_eq!(judge_status("d", "t", Some("r")), ConfigStatus::Edited);
        assert_eq!(adapter_config_convergence_status("managed", ConfigStatus::InSync), "converged");
        assert_eq!(adapter_config_convergence_status("managed", ConfigStatus::Unrecorded), "unrecorded");
        assert_eq!(adapter_config_convergence_status("report", ConfigStatus::Edited), "report-only");
        assert!(is_settled("report", ConfigStatus::Edited) && !is_settled("managed", ConfigStatus::Unedited));
        assert_eq!(list_label("report", ConfigStatus::Unedited), "무편집 — 보고 전용(자동 갱신 안 함·수용은 --accept)");
        assert_eq!(list_label("managed", ConfigStatus::Unedited), "무편집 — 다음 동기가 자동 갱신");
        assert_eq!(list_label("report", ConfigStatus::InSync), list_label("managed", ConfigStatus::InSync));
        assert_eq!(template_generation_size(&["a\n", "b\n"], &["a\n", "c\n", "d\n"]), (2, 1, 2));
        assert_eq!(template_generation_size(&["a\n"], &["a\n"]), (0, 0, 1));
        assert_eq!(template_generation_size(&["a"], &["a\n"]), (1, 1, 1));
        assert_eq!(adapter_config_drift_summary(b"a\r\nb\n", b"a\nc\nd\n"), "채택자 2줄 ↔ template 3줄 · 첫 차이 2줄");
        assert_eq!(adapter_config_drift_summary(b"a\n", b"a\nb\n"), "채택자 1줄 ↔ template 2줄 · 첫 차이 2줄");
    }
}

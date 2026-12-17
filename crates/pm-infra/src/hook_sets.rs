//! 어댑터 훅 세트 검사 (Python `app/update_adapters.py` 의 `check_adapter_hook_sets`·`_adapter_hook_set_check_failed`·
//! `_print_adapter_hook_set_finding`, `cli/config_adapter.py` 의 `_report_hook_set_findings`, `app/hook_sets.py` 의 판정 차례).
//!
//! 판정은 읽기만 한다(쓰는 파일 0, git 0회, 하위 프로세스 0). 설정 파일이 없으면 그 하네스를 건너뛰고, 그 밖의 읽기 실패와 UTF-8·JSON
//! 오류는 엔진 오류다(Python 은 조용히 건너뛴다, 다른 동작 D6). 기대 진입점은 실행 파일 안 출하본 설정에서 뽑는다.

use crate::adapter_config::{read_dest, AdapterReadError};
use crate::fs::is_file;
use crate::out::Out;
use crate::shipped::file;
use pm_core::adapter_documents::parse_adapter_config;
use pm_core::exit::EngineError;
use pm_core::hook_set_rules::{
    entrypoint_detail, entrypoint_fix_lines, expected_entrypoints, finding_detail, finding_fix_lines, hook_binary_rel, hook_set,
    hook_units, judge_config, judge_entrypoints, EntrypointFinding, HookSetFinding, HookSetSpec, HookUnit,
};
use pm_core::platform::Os;
use std::path::{Path, PathBuf};

/// 막는 문 A — 엔진 파일 변경이 없는 실행에서 정방향 소견이 남았다.
pub const UPDATE_GATE_NO_CHANGE: &str = "[중단] 설치된 훅 세트가 채택자 config 가 요구하는 버전이 아니다 — 위 해결 방법을 적용한 뒤 pm update 를 다시 \
                                         실행하라(방치하면 훅이 도구 호출을 막는다).";
/// dry-run 표시(정방향 소견이 있을 때).
pub const DRY_RUN_NOTE: &str = "    (dry-run — 판정만 했다. 위 해결 방법을 적용한 뒤 실 pm update 를 돌려라.)";
/// `--check` 의 정방향 소견 머리.
pub const CHECK_HEAD: &str = "[중단] 어댑터 훅 세트 버전 불일치";
/// `pm update` 의 정방향 소견 머리.
pub const UPDATE_HEAD: &str = "⚠️  어댑터 훅 세트 버전 불일치";
/// `pm update` 의 진입점 소견 머리.
pub const ENTRYPOINT_HEAD: &str = "⚠️  어댑터 훅 진입점 누락";
/// 고칠 줄의 앞붙임.
pub const FIX_PREFIX: &str = "    → ";

/// 막는 문 B — 엔진 파일 `change_files` 건을 적용한 뒤에도 정방향 소견이 남았다.
pub fn update_gate_after_apply(change_files: usize) -> String {
    format!(
        "[중단] 엔진 파일 {change_files}건은 적용됐지만 설치된 훅 세트가 채택자 config 가 요구하는 버전이 아니다 — 위 해결 방법을 적용한 뒤 \
         pm update 를 다시 실행하라(방치하면 훅이 도구 호출을 막는다)."
    )
}

/// 검사 결과 — 정방향 소견(막음)과 진입점 소견(알림).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookSetReport {
    pub findings: Vec<HookSetFinding>,
    pub entrypoints: Vec<EntrypointFinding>,
}

impl HookSetReport {
    /// 정방향 소견이 있으면 참(`pm update`·`--check` 를 1 로 끝낸다). 진입점 소견은 보지 않는다.
    pub fn failed(&self) -> bool {
        !self.findings.is_empty()
    }
}

/// 출하본 설정의 훅 명령 줄. 빌드가 넣는 파일이라 없거나 풀리지 않으면 엔진 오류다.
pub fn shipped_units(spec: &HookSetSpec) -> Result<Vec<HookUnit>, EngineError> {
    let shipped = file(spec.template_key)
        .ok_or_else(|| EngineError::new("ShippedError", format!("실행 파일에 넣은 출하 파일이 없다: {}", spec.template_key)))?;
    let document = parse_adapter_config(spec.config_relpath, shipped.bytes).map_err(|error| EngineError::from(AdapterReadError::Document(error)))?;
    Ok(hook_units(&document))
}

fn home_path(home_root: &Path, relpath: &str) -> PathBuf {
    let mut path = home_root.to_path_buf();
    path.extend(relpath.split('/'));
    path
}

/// 설치 하네스(`installed_harnesses` 차례)마다 훅 세트를 판정한다. 소견은 하네스 차례, 하네스 안에서는 실행 파일 없음 먼저, 이름은
/// 처음 나온 차례다. 실행 파일은 이 OS 의 자리(`bin/pm`, Windows `bin/pm.exe`)를 본다(없음·폴더는 없음, 그 밖 OS 오류는 엔진 오류).
pub fn check_hook_sets(home_root: &Path, harnesses: &[&str]) -> Result<HookSetReport, EngineError> {
    let binary_rel = hook_binary_rel(Os::CURRENT);
    let mut report = HookSetReport::default();
    for harness in harnesses {
        let Some(spec) = hook_set(harness) else { continue };
        let Some(bytes) = read_dest(home_root, spec.config_relpath)? else { continue };
        let document = parse_adapter_config(spec.config_relpath, &bytes).map_err(|error| EngineError::from(AdapterReadError::Document(error)))?;
        let units = hook_units(&document);
        let binary_present = is_file(&home_path(home_root, binary_rel))?;
        report.findings.extend(judge_config(spec, &units, binary_rel, binary_present));
        let expected = expected_entrypoints(&shipped_units(spec)?, spec.harness);
        report.entrypoints.extend(judge_entrypoints(spec, &units, &expected));
    }
    Ok(report)
}

/// 소견 하나의 줄 틀 — `{머리}({하네스}) — {사유}.` 와 고칠 줄마다 `    → {줄}`(Python 출력 틀과 같다).
pub fn frame_lines(head: &str, harness: &str, detail: &str, fix_lines: &[String]) -> Vec<String> {
    let mut lines = vec![format!("{head}({harness}) — {detail}.")];
    lines.extend(fix_lines.iter().map(|line| format!("{FIX_PREFIX}{line}")));
    lines
}

fn finding_lines(head: &str, finding: &HookSetFinding) -> Vec<String> {
    frame_lines(head, finding.harness, &finding_detail(finding), &finding_fix_lines(finding))
}

/// `pm config sync-adapter-config --check` 의 출력 — 정방향 소견만(진입점 소견은 내지 않는다), 모두 표준 오류.
pub fn check_report_lines(report: &HookSetReport) -> Vec<String> {
    report.findings.iter().flat_map(|finding| finding_lines(CHECK_HEAD, finding)).collect()
}

/// `pm update` 의 출력 — 정방향 소견, 진입점 소견, (정방향 소견이 있고 dry-run 이면) dry-run 표시. 모두 표준 오류.
pub fn update_report_lines(report: &HookSetReport, dry_run: bool) -> Vec<String> {
    let mut lines: Vec<String> = report.findings.iter().flat_map(|finding| finding_lines(UPDATE_HEAD, finding)).collect();
    for finding in &report.entrypoints {
        lines.extend(frame_lines(ENTRYPOINT_HEAD, finding.harness, &entrypoint_detail(finding), &entrypoint_fix_lines(finding)));
    }
    if report.failed() && dry_run {
        lines.push(DRY_RUN_NOTE.to_string());
    }
    lines
}

/// `--check` 출력을 표준 오류에 쓴다.
pub fn print_check_report(out: &Out, report: &HookSetReport) {
    check_report_lines(report).iter().for_each(|line| out.err_line(line));
}

/// `pm update` 출력을 표준 오류에 쓴다.
pub fn print_update_report(out: &Out, report: &HookSetReport, dry_run: bool) {
    update_report_lines(report, dry_run).iter().for_each(|line| out.err_line(line));
}

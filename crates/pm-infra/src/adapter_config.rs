//! 어댑터 설정 판정·수용·보고 행·버전 요약 (Python `app/adapter_report.py` 의 `adapter_config_targets`, `judge_adapter_configs`,
//! `unconverged_managed_adapter_configs`, `adapter_config_reports`, `instance_owned_template_change_lines`, `app/adapter_templates.py` 의
//! `instance_owned_template_targets`, `app/adapter_accept.py` 의 `accept_target_template`·`accept_adapter_config`).
//!
//! 최신본은 실행 파일에 넣은 출하본이고(U1-A), 기준은 설치 기록의 `shipped` 항목이다(P5). 판정은 dest 바이트, 출하본 바이트, 기록
//! 항목만으로 정해진다(git 0회). 받아들이기는 백업과 교체만 하고 새 기록 항목을 돌려준다 — 기록은 부르는 쪽이 `write_install_receipt` 로
//! 쓴다(R6-06 K7). 막는 조건(링크·일반 파일 아님·사라짐·판정 뒤 바뀜)은 첫 쓰기(백업 폴더 무시 파일) 앞에서 본다(D10).

use crate::clock::{today_local, Clock};
use crate::fs::{is_absent, read_bytes, FsError};
use crate::install_files::{
    atomic_temp_place, copy_within, ensure_dir_ignored_pinned, inplace_candidate, read_dest_bytes, write_dest_atomic, DestError, DestRoot,
};
use crate::install_receipt::InstallReceipt;
use crate::shipped::{file, template_files, ShippedFile};
use pm_core::adapter_documents::{parse_adapter_config, AdapterDocError};
use pm_core::adapter_features::{feature_distance, feature_rows, AdapterFeature};
use pm_core::adapter_judgment::{
    adapter_config_convergence_status, content_sha256, display_text, is_settled, judge_status, template_generation_size, ConfigStatus,
};
use pm_core::adapter_specs::{harness_channel, ADAPTER_CONFIG_MANAGED, ADAPTER_CONFIG_NO_CHANNEL};
use pm_core::exit::EngineError;
use pm_core::install_rules::{neutral_shared_entry_docs, Weight, BACKUP_DIR_NAME, HARNESS_TEMPLATE_DIRS, INSTANCE_OWNED_ADAPTER_FILES, LITE_SUFFIX};
use pm_core::shipped_record::ShippedEntry;
use pm_core::ENGINE_REV;
use pm_pycompat::pydifflib::unified_diff;
use pm_pycompat::pyfmt::py_splitlines;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// 설정을 읽지 못함의 종류 이름(Python 예외 이름).
pub const ADAPTER_UNAVAILABLE_TYPE_NAME: &str = "AdapterConfigChannelUnavailable";
const CONVERGED: &str = "converged";
const RACED_AFTER_JUDGMENT: &str = "판정 뒤 파일이 바뀌었다(동시 편집) — 검증 없이 덮지 않는다. 다시 실행해 새 판정을 받아라";
const RACED_BACKUP: &str = "백업 시점 내용이 판정 내용과 달랐다(동시 편집) — 덮지 않았다";
const MANUAL_FIX: &str = "출하본의 바뀐 부분을 손으로 옮긴다(재설치는 이 파일을 덮지 않는다)";
const COORDINATE_UNKNOWN: &str = "⚠️  인스턴스 소유 템플릿 좌표 미기록·수동 확인 — 자동 비교 생략(변경 없음 아님).";

/// 채널 대상 하나 — 경로, 하네스, 채널, 최신 출하본.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterTarget {
    pub relpath: &'static str,
    pub harness: &'static str,
    pub mode: &'static str,
    pub template: ShippedFile,
}

/// 그 하네스의 첫 판 폴더.
pub(crate) fn template_dir(harness: &str) -> &'static str {
    HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).map(|(_, dirs)| dirs[0]).expect("등록 하네스는 판 폴더가 있다")
}

/// `adapter_config_targets(harnesses)` — 하네스 차례로, 그 하네스 채널의 managed·report 경로를 이름 차례로.
pub fn adapter_config_targets(harnesses: &[&str]) -> Vec<AdapterTarget> {
    let mut targets = Vec::new();
    for harness in harnesses {
        let Some((registered, _)) = HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| name == harness) else { continue };
        let mut rows: Vec<(&'static str, &'static str)> = harness_channel(harness).to_vec();
        rows.sort_unstable();
        for (relpath, mode) in rows.into_iter().filter(|(_, mode)| *mode != ADAPTER_CONFIG_NO_CHANNEL) {
            let key = format!("templates/{}/{relpath}", template_dir(registered));
            let template = file(&key).expect("채널 대상의 출하본은 빌드가 넣었다(시험이 전수를 본다)");
            targets.push(AdapterTarget { relpath, harness: registered, mode, template });
        }
    }
    targets
}

/// 판정 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterJudgment {
    pub target: AdapterTarget,
    pub status: ConfigStatus,
    pub dest_bytes: Vec<u8>,
    pub dest_sha256: String,
    pub template_sha256: String,
    pub record_sha256: Option<String>,
}

/// 설정을 읽지 못함(있는데 못 읽음) 또는 풀지 못함.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterReadError {
    Unreadable { path: String, detail: String },
    Document(AdapterDocError),
}

impl fmt::Display for AdapterReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdapterReadError::Unreadable { path, detail } => write!(f, "어댑터 config 를 읽을 수 없다: {path} ({detail})"),
            AdapterReadError::Document(error) => write!(f, "{error}"),
        }
    }
}

fn dest_path(root: &Path, relpath: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(relpath.split('/'));
    path
}

fn unreadable(path: &Path, error: FsError) -> AdapterReadError {
    AdapterReadError::Unreadable { path: crate::paths::display(path), detail: error.to_string() }
}

/// dest 바이트 — 없으면(`NotFound`·`NotADirectory`) None, 있는데 못 읽으면(폴더·끊긴 링크·권한) 오류(Python 은 report 를 뺀다, D9).
pub(crate) fn read_dest(root: &Path, relpath: &str) -> Result<Option<Vec<u8>>, AdapterReadError> {
    let path = dest_path(root, relpath);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(unreadable(&path, FsError::io(error, &path))),
    }
    read_bytes(&path).map(Some).map_err(|error| unreadable(&path, error))
}

/// `judge_adapter_configs` — 채널 대상마다 3방향 판정(dest 가 없으면 뺀다).
pub fn judge_adapter_configs(root: &Path, receipt: &InstallReceipt, harnesses: &[&str]) -> Result<Vec<AdapterJudgment>, AdapterReadError> {
    let mut judgments = Vec::new();
    for target in adapter_config_targets(harnesses) {
        let Some(dest_bytes) = read_dest(root, target.relpath)? else { continue };
        let dest_sha256 = content_sha256(&dest_bytes);
        let template_sha256 = content_sha256(target.template.bytes);
        let record_sha256 = receipt.shipped.get(target.relpath).and_then(ShippedEntry::sha256).map(str::to_string);
        let status = judge_status(&dest_sha256, &template_sha256, record_sha256.as_deref());
        judgments.push(AdapterJudgment { target, status, dest_bytes, dest_sha256, template_sha256, record_sha256 });
    }
    Ok(judgments)
}

/// `unconverged_managed_adapter_configs` — 완료를 막는 managed 판정과 그 정규화 이름.
pub fn unconverged_managed_adapter_configs(judgments: &[AdapterJudgment]) -> Vec<(&AdapterJudgment, &'static str)> {
    judgments
        .iter()
        .filter(|judgment| !is_settled(judgment.target.mode, judgment.status))
        .map(|judgment| (judgment, adapter_config_convergence_status(judgment.target.mode, judgment.status)))
        .collect()
}

/// instance-owned 대상 하나(진입 문서 포함).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceTarget {
    pub relpath: &'static str,
    pub harness: &'static str,
    pub mode: &'static str,
}

/// `instance_owned_template_targets` — 하네스 차례로 소유 파일을 이름 차례로. 함께 읽는 진입 문서는 중립 소유 하네스 한 줄이다.
pub fn instance_owned_targets(harnesses: &[&str]) -> Vec<InstanceTarget> {
    let neutral: Vec<(&'static str, &'static str)> = neutral_shared_entry_docs()
        .into_iter()
        .filter(|(_, members, _)| members.iter().all(|member| harnesses.contains(member)))
        .map(|(doc, _, owner)| (doc, owner))
        .collect();
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for harness in harnesses {
        let Some((registered, files)) = INSTANCE_OWNED_ADAPTER_FILES.iter().find(|(name, _)| name == harness) else { continue };
        let mut files: Vec<&'static str> = files.to_vec();
        files.sort_unstable();
        for relpath in files {
            let owner = neutral.iter().find(|(doc, _)| *doc == relpath).map_or(*registered, |(_, owner)| *owner);
            if owner != *registered || !seen.insert(relpath) {
                continue;
            }
            let mode = harness_channel(owner).iter().find(|(path, _)| *path == relpath).map(|(_, mode)| *mode).expect("소유 선언 경로는 채널 표에 있다");
            targets.push(InstanceTarget { relpath, harness: owner, mode });
        }
    }
    targets
}

/// 그 하네스 판의 지금 출하본 — 무게(`Lite` 면 lite 고르기)와 dest 경로로 찾는다.
fn current_template(harness: &str, relpath: &str, weight: Weight) -> ShippedFile {
    template_files(template_dir(harness), weight)
        .expect("등록 판 폴더다")
        .into_iter()
        .find(|(dest, _)| dest == relpath)
        .map(|(_, file)| file)
        .expect("instance-owned 경로는 그 판이 출하한다(시험이 전수를 본다)")
}

/// 기록 키의 무게(`LITE_SUFFIX` 로 끝나면 lite).
fn recorded_weight(template_key: &str) -> Weight {
    if template_key.ends_with(LITE_SUFFIX) {
        Weight::Lite
    } else {
        Weight::Full
    }
}

/// `instance_owned_template_change_lines` — 기록 항목의 `template_sha256` 과 지금 출하본 내용 해시가 다른 파일마다 한 줄(줄 수 없음, D5).
/// 항목이 없는 대상이 있으면 맨 앞에 좌표 미기록 한 줄. managed 이고 수렴한 파일은 조용하다.
pub fn instance_owned_template_change_lines(
    shipped: &BTreeMap<String, ShippedEntry>,
    harnesses: &[&str],
    judgments: &[AdapterJudgment],
) -> Vec<String> {
    let converged: BTreeSet<&str> = judgments
        .iter()
        .filter(|judgment| {
            judgment.target.mode == ADAPTER_CONFIG_MANAGED && adapter_config_convergence_status(judgment.target.mode, judgment.status) == CONVERGED
        })
        .map(|judgment| judgment.target.relpath)
        .collect();
    let (mut unknown, mut findings) = (false, Vec::new());
    for target in instance_owned_targets(harnesses) {
        let Some((key, recorded, version)) = shipped.get(target.relpath).and_then(ShippedEntry::template) else {
            unknown = true;
            continue;
        };
        let current = current_template(target.harness, target.relpath, recorded_weight(key));
        if content_sha256(current.bytes) == recorded || (target.mode == ADAPTER_CONFIG_MANAGED && converged.contains(target.relpath)) {
            continue;
        }
        let fix =
            if target.mode == ADAPTER_CONFIG_NO_CHANNEL { MANUAL_FIX.to_string() } else { format!("pm config sync-adapter-config --accept {}", target.relpath) };
        findings.push(format!(
            "⚠️  인스턴스 소유 템플릿 변경 — {} · {version} → {ENGINE_REV} · 해결 방법(버전 변경; 기존 config 채널 보고는 내용 drift): {fix}",
            target.relpath
        ));
    }
    if unknown {
        findings.insert(0, COORDINATE_UNKNOWN.to_string());
    }
    findings
}

/// 설정 항목(지금 판).
fn config_entry(judgment: &AdapterJudgment) -> ShippedEntry {
    ShippedEntry::AdapterConfig {
        sha256: judgment.dest_sha256.clone(),
        template: judgment.target.template.key.to_string(),
        template_sha256: judgment.template_sha256.clone(),
        version: ENGINE_REV.to_string(),
    }
}

/// in-sync 판정 가운데 기록 항목이 없거나 (`sha256`, `template_sha256`) 이 지금 값과 다른 것의 새 항목(같으면 돌려주지 않는다, D16).
pub fn in_sync_config_entries(judgments: &[AdapterJudgment], shipped: &BTreeMap<String, ShippedEntry>) -> Vec<(String, ShippedEntry)> {
    judgments
        .iter()
        .filter(|judgment| judgment.status == ConfigStatus::InSync)
        .filter(|judgment| {
            !matches!(shipped.get(judgment.target.relpath), Some(ShippedEntry::AdapterConfig { sha256, template_sha256, .. })
                if *sha256 == judgment.dest_sha256 && *template_sha256 == judgment.template_sha256)
        })
        .map(|judgment| (judgment.target.relpath.to_string(), config_entry(judgment)))
        .collect()
}

/// 진입 문서 항목 가운데 `template_sha256` 이 지금 출하본과 다른 것의 새 항목(같은 무게의 지금 키, `ENGINE_REV`). 항목이 없는 진입 문서는
/// 무게를 몰라 돌려주지 않는다(R6-06 이 갱신 성공 뒤 쓴다, P7).
pub fn entry_document_entries(shipped: &BTreeMap<String, ShippedEntry>, harnesses: &[&str]) -> Vec<(String, ShippedEntry)> {
    let mut entries = Vec::new();
    for target in instance_owned_targets(harnesses).into_iter().filter(|target| target.mode == ADAPTER_CONFIG_NO_CHANNEL) {
        let Some(ShippedEntry::EntryDocument { template, template_sha256, .. }) = shipped.get(target.relpath) else { continue };
        let current = current_template(target.harness, target.relpath, recorded_weight(template));
        let digest = content_sha256(current.bytes);
        if digest != *template_sha256 {
            entries.push((
                target.relpath.to_string(),
                ShippedEntry::EntryDocument { template: current.key.to_string(), template_sha256: digest, version: ENGINE_REV.to_string() },
            ));
        }
    }
    entries
}

/// 보고 행 하나(`status --json --with-adapters` 의 `files` 행).
#[derive(Clone, Debug, PartialEq)]
pub struct AdapterConfigReport {
    pub relpath: String,
    pub harness: String,
    pub mode: String,
    pub status: Option<ConfigStatus>,
    pub template_rev: Option<String>,
    pub added: Option<usize>,
    pub removed: Option<usize>,
    pub diff_vs_baseline: Option<String>,
    pub diff_vs_latest: String,
    pub features: Vec<AdapterFeature>,
    pub distance: usize,
}

/// `adapter_config_reports` — 판정 행마다 최신 diff, 기준 diff(기록 항목의 출하본이 지금과 같을 때만, D4), 기능 표. 판정 없는 채널 대상은
/// `status` 없는 행이다.
pub fn adapter_config_reports(root: &Path, receipt: &InstallReceipt, harnesses: &[&str]) -> Result<Vec<AdapterConfigReport>, AdapterReadError> {
    let judgments = judge_adapter_configs(root, receipt, harnesses)?;
    let mut reports = Vec::new();
    for judgment in &judgments {
        let relpath = judgment.target.relpath;
        let (current_text, latest_text) = (display_text(&judgment.dest_bytes), display_text(judgment.target.template.bytes));
        let (current, latest) = (py_splitlines(&current_text, true), py_splitlines(&latest_text, true));
        let diff_vs_latest = unified_diff(&current, &latest, relpath, &format!("{relpath}@latest"));
        let recorded = receipt.shipped.get(relpath).and_then(ShippedEntry::template);
        let template_rev = recorded.map(|(_, _, version)| version.to_string());
        let (mut added, mut removed, mut diff_vs_baseline) = (None, None, None);
        if let Some((_, _, version)) = recorded.filter(|(_, recorded_sha256, _)| *recorded_sha256 == judgment.template_sha256) {
            let (plus, minus, _) = template_generation_size(&latest, &current);
            added = Some(plus);
            removed = Some(minus);
            diff_vs_baseline = Some(unified_diff(&latest, &current, &format!("{relpath}@{version}"), relpath));
        }
        let project = parse_adapter_config(relpath, &judgment.dest_bytes).map_err(AdapterReadError::Document)?;
        let newest = parse_adapter_config(relpath, judgment.target.template.bytes).map_err(AdapterReadError::Document)?;
        let features = feature_rows(relpath, &project, &newest).map_err(AdapterReadError::Document)?;
        reports.push(AdapterConfigReport {
            relpath: relpath.to_string(),
            harness: judgment.target.harness.to_string(),
            mode: judgment.target.mode.to_string(),
            status: Some(judgment.status),
            template_rev,
            added,
            removed,
            diff_vs_baseline,
            diff_vs_latest,
            distance: feature_distance(&features),
            features,
        });
    }
    let judged: BTreeSet<&str> = judgments.iter().map(|judgment| judgment.target.relpath).collect();
    for target in adapter_config_targets(harnesses).into_iter().filter(|target| !judged.contains(target.relpath)) {
        reports.push(AdapterConfigReport {
            relpath: target.relpath.to_string(),
            harness: target.harness.to_string(),
            mode: target.mode.to_string(),
            status: None,
            template_rev: None,
            added: None,
            removed: None,
            diff_vs_baseline: None,
            diff_vs_latest: String::new(),
            features: Vec::new(),
            distance: 0,
        });
    }
    Ok(reports)
}

/// 받아들이기 실패.
#[derive(Debug)]
pub enum AcceptError {
    /// 링크·일반 파일 아님 등 쓰기 전 거절(R6-02 거절 글).
    Refused(String),
    /// 판정 뒤 바뀜(백업 뒤면 백업 자리).
    Raced { detail: String, backup: Option<String> },
    /// 교체 실패(원본은 그대로, 백업은 남음).
    Replace { detail: String, backup: String },
    Dest(DestError),
    Engine(EngineError),
}

/// 받아들인 결과 — 백업 자리(홈 기준 POSIX)와 기록에 쓸 새 항목.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    pub relpath: String,
    pub backup: String,
    pub entry: ShippedEntry,
}

/// `accept_adapter_config` — 대상 확인(링크·일반 파일 아님은 거절, 사라짐은 raced) → dest 다시 읽어 판정 해시 확인 → 백업(무시 파일, 오늘 날짜,
/// 순번) 뒤 백업 내용 확인 → 출하본으로 원자 교체(임시 자리는 성분마다 링크를 거절하며 열고, 링크·폴더면 백업 앞에서 거절). 기록은
/// 쓰지 않는다(새 항목을 돌려준다).
pub fn accept_adapter_config(root: &DestRoot, judgment: &AdapterJudgment, clock: &dyn Clock) -> Result<Accepted, AcceptError> {
    let relpath = judgment.target.relpath;
    match inplace_candidate(root, relpath) {
        Ok(true) => {}
        Ok(false) => return Err(AcceptError::Raced { detail: RACED_AFTER_JUDGMENT.to_string(), backup: None }),
        Err(DestError::Unsafe(message)) => return Err(AcceptError::Refused(message)),
        Err(error) => return Err(AcceptError::Dest(error)),
    }
    // 교체의 임시 자리도 첫 쓰기(백업) 앞에서 본다 — 링크·폴더면 아무것도 쓰지 않고 거절한다.
    match atomic_temp_place(root, relpath) {
        Ok(_) => {}
        Err(DestError::Unsafe(message)) => return Err(AcceptError::Refused(message)),
        Err(error) => return Err(AcceptError::Dest(error)),
    }
    let current = read_dest_bytes(root, relpath).map_err(AcceptError::Dest)?;
    if content_sha256(&current) != judgment.dest_sha256 {
        return Err(AcceptError::Raced { detail: RACED_AFTER_JUDGMENT.to_string(), backup: None });
    }
    let date = today_local(clock).map_err(AcceptError::Engine)?;
    ensure_dir_ignored_pinned(root, BACKUP_DIR_NAME).map_err(AcceptError::Dest)?;
    let backup = copy_within(root, relpath, &format!("{BACKUP_DIR_NAME}/{date}/{relpath}")).map_err(AcceptError::Dest)?;
    let saved = read_dest_bytes(root, &backup).map_err(AcceptError::Dest)?;
    if content_sha256(&saved) != judgment.dest_sha256 {
        return Err(AcceptError::Raced { detail: RACED_BACKUP.to_string(), backup: Some(backup) });
    }
    let template = judgment.target.template;
    if let Err(error) = write_dest_atomic(root, relpath, template.bytes) {
        return Err(AcceptError::Replace { detail: error.to_string(), backup });
    }
    let digest = content_sha256(template.bytes);
    Ok(Accepted {
        relpath: relpath.to_string(),
        backup,
        entry: ShippedEntry::AdapterConfig {
            sha256: digest.clone(),
            template: template.key.to_string(),
            template_sha256: digest,
            version: ENGINE_REV.to_string(),
        },
    })
}

impl From<AdapterReadError> for EngineError {
    fn from(error: AdapterReadError) -> Self {
        EngineError::new(ADAPTER_UNAVAILABLE_TYPE_NAME, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::UtcInstant;
    use crate::tempdir::TempDir;
    use pm_core::adapter_features::FEATURE_SAME;
    use pm_core::adapter_specs::{ADAPTER_CONFIG_CHANNEL, ADAPTER_SETTINGS_KEYS};
    use pm_core::install_rules::REGISTERED_HARNESSES;
    use pm_pycompat::pyjson::JValue;

    struct FixedDate;

    impl Clock for FixedDate {
        fn now(&self) -> UtcInstant {
            UtcInstant { secs: 1_781_049_600, micros: 0 }
        }
        fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
            Ok(0)
        }
    }

    fn receipt(harnesses: &[&'static str], shipped: Vec<(String, ShippedEntry)>) -> InstallReceipt {
        InstallReceipt { document: JValue::Obj(Vec::new()), harnesses: harnesses.to_vec(), shipped: shipped.into_iter().collect() }
    }

    /// 하네스의 채널 설정 전부를 출하본 그대로 깐 홈.
    fn laid_down(harnesses: &[&str]) -> TempDir {
        let dir = TempDir::new();
        for target in adapter_config_targets(harnesses) {
            let path = dest_path(dir.path(), target.relpath);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, target.template.bytes).unwrap();
        }
        dir
    }

    fn entry_doc(template: &str, template_sha256: &str) -> ShippedEntry {
        ShippedEntry::EntryDocument { template: template.into(), template_sha256: template_sha256.into(), version: "v1.9.0".into() }
    }

    fn config(relpath: &str, sha256: &str, template_sha256: &str) -> (String, ShippedEntry) {
        let template = adapter_config_targets(&REGISTERED_HARNESSES).into_iter().find(|target| target.relpath == relpath).unwrap().template.key;
        (relpath.into(), ShippedEntry::AdapterConfig { sha256: sha256.into(), template: template.into(), template_sha256: template_sha256.into(), version: "v1.9.0".into() })
    }

    /// 대상 차례(하네스 차례, 경로 이름 차례, none 뺌), 출하본 전수, 중립 소유(opencode+codex 의 AGENTS.md 는 codex 한 줄), 두 무게의 지금 출하본,
    /// `test_declared_settings_keys_resolve_in_the_shipped_templates`, `test_shipped_config_has_no_feature_distance_against_itself`(옮김),
    /// `test_adapter_baseline_records_is_not_registered_and_not_shipped`(바꿔 옮김: 출하본에 설치 기록·옛 기준 기록 파일이 없다),
    /// `test_shipped_opencode_config_document_is_unchanged_by_the_comma_pass`(옮김: 주석을 가린 출하 opencode 설정에 끝 쉼표가 없다).
    #[test]
    fn targets_and_shipped_documents() {
        let targets: Vec<(&str, &str, &str)> = adapter_config_targets(&REGISTERED_HARNESSES).iter().map(|t| (t.relpath, t.harness, t.mode)).collect();
        assert_eq!(
            targets,
            [(".claude/settings.json", "claude", "report"), (".opencode/opencode.jsonc", "opencode", "report"), (".codex/config.toml", "codex", "report"), (".codex/hooks.json", "codex", "managed")]
        );
        let owned: Vec<(&str, &str)> = instance_owned_targets(&["opencode", "codex"]).iter().map(|t| (t.relpath, t.harness)).collect();
        assert_eq!(owned, [(".opencode/opencode.jsonc", "opencode"), (".codex/config.toml", "codex"), (".codex/hooks.json", "codex"), ("AGENTS.md", "codex")]);
        assert_eq!(instance_owned_targets(&["opencode"]).iter().map(|t| (t.relpath, t.harness)).last(), Some(("AGENTS.md", "opencode")));
        for target in instance_owned_targets(&REGISTERED_HARNESSES) {
            for weight in [Weight::Full, Weight::Lite] {
                assert!(!current_template(target.harness, target.relpath, weight).bytes.is_empty(), "{}", target.relpath);
            }
        }
        let mut declared = 0;
        for (relpath, keys) in ADAPTER_SETTINGS_KEYS {
            let target = adapter_config_targets(&REGISTERED_HARNESSES).into_iter().find(|target| target.relpath == relpath).unwrap();
            let document = parse_adapter_config(relpath, target.template.bytes).unwrap();
            for key in keys {
                assert!(key.split('.').try_fold(&document, |node, part| node.get(part)).is_some(), "{relpath}: {key}");
                declared += 1;
            }
        }
        assert!(declared > 0);
        for weight in [Weight::Full, Weight::Lite] {
            let masked = pm_core::jsonc::mask_jsonc_comments(&current_template("opencode", ".opencode/opencode.jsonc", weight).text().unwrap());
            assert_eq!(pm_core::jsonc::strip_jsonc_trailing_commas(&masked), masked);
        }
        assert!(crate::shipped::files().all(|file| !file.key.ends_with("/install.json") && !file.key.ends_with("/adapter_baseline.json")));
        for (harness, _) in ADAPTER_CONFIG_CHANNEL {
            for target in adapter_config_targets(&[harness]) {
                let document = parse_adapter_config(target.relpath, target.template.bytes).unwrap();
                let rows = feature_rows(target.relpath, &document, &document).unwrap();
                assert!(rows.iter().all(|row| row.verdict == FEATURE_SAME), "{}: {rows:?}", target.relpath);
            }
        }
    }

    /// `test_adapter_config_explicit_claude_receipt_ignores_foreign_codex_managed_file` — 기록이 claude 뿐이면 codex hooks.json 을 판정하지
    /// 않는다. 판정 네 갈래와 수렴(in-sync managed 는 기록이 없어도 수렴, D7), in-sync 채울 항목은 바뀔 때만.
    #[test]
    fn judgments_follow_the_receipt_and_record() {
        let dir = laid_down(&["claude", "codex"]);
        let only_claude = judge_adapter_configs(dir.path(), &receipt(&["claude"], Vec::new()), &["claude"]).unwrap();
        assert!(only_claude.iter().all(|judgment| judgment.target.harness == "claude"));
        std::fs::write(dest_path(dir.path(), ".codex/config.toml"), "# edited\n").unwrap();
        let hooks = dest_path(dir.path(), ".codex/hooks.json");
        std::fs::write(&hooks, "{}\n").unwrap();
        let edited_hash = content_sha256(b"{}\n");
        let record = receipt(&["codex"], vec![config(".codex/hooks.json", &edited_hash, "old")]);
        let judgments = judge_adapter_configs(dir.path(), &record, &["codex"]).unwrap();
        let statuses: Vec<(&str, ConfigStatus)> = judgments.iter().map(|j| (j.target.relpath, j.status)).collect();
        assert_eq!(statuses, [(".codex/config.toml", ConfigStatus::Unrecorded), (".codex/hooks.json", ConfigStatus::Unedited)]);
        assert_eq!(unconverged_managed_adapter_configs(&judgments).iter().map(|(j, s)| (j.target.relpath, *s)).collect::<Vec<_>>(), [(".codex/hooks.json", "unedited")]);
        let record = receipt(&["codex"], vec![config(".codex/hooks.json", "other", "old")]);
        assert_eq!(judge_adapter_configs(dir.path(), &record, &["codex"]).unwrap()[1].status, ConfigStatus::Edited);
        let fresh = laid_down(&["codex"]);
        let in_sync = judge_adapter_configs(fresh.path(), &receipt(&["codex"], Vec::new()), &["codex"]).unwrap();
        assert!(unconverged_managed_adapter_configs(&in_sync).is_empty());
        let filled = in_sync_config_entries(&in_sync, &BTreeMap::new());
        assert_eq!(filled.len(), 2);
        let recorded: BTreeMap<String, ShippedEntry> = filled.into_iter().collect();
        assert!(in_sync_config_entries(&in_sync, &recorded).is_empty());
    }

    /// `test_entry_document_template_change_is_loud_with_manual_fix`, `test_config_template_change_points_to_explicit_accept`,
    /// `test_unchanged_template_generation_is_completely_silent`, `test_terminal_newline_only_change_is_not_folded_as_unchanged`,
    /// `test_edited_managed_change_repeats_until_explicit_accept`, `test_converged_managed_change_does_not_prescribe_accept`,
    /// `test_lite_entry_uses_recorded_lite_coordinate_and_detects_change`, `test_lite_entry_ignores_full_only_template_change`,
    /// `test_missing_baseline_is_one_fail_soft_line_not_false_unchanged`(바꿔 옮김: 기록 `template_sha256` 과 지금 출하본, 줄 수 없음 D5).
    #[test]
    fn instance_owned_change_lines() {
        let full = current_template("codex", "AGENTS.md", Weight::Full);
        let hooks = current_template("codex", ".codex/hooks.json", Weight::Full);
        let config_toml = current_template("codex", ".codex/config.toml", Weight::Full);
        let all_recorded = |agents: ShippedEntry, hooks_entry: (String, ShippedEntry)| -> BTreeMap<String, ShippedEntry> {
            [
                ("AGENTS.md".to_string(), agents),
                hooks_entry,
                config(".codex/config.toml", &content_sha256(config_toml.bytes), &content_sha256(config_toml.bytes)),
            ]
            .into_iter()
            .collect()
        };
        let current_hooks = config(".codex/hooks.json", &content_sha256(hooks.bytes), &content_sha256(hooks.bytes));
        let silent = all_recorded(entry_doc(full.key, &content_sha256(full.bytes)), current_hooks.clone());
        assert!(instance_owned_template_change_lines(&silent, &["codex"], &[]).is_empty());
        let changed = all_recorded(entry_doc(full.key, "old"), current_hooks.clone());
        assert_eq!(
            instance_owned_template_change_lines(&changed, &["codex"], &[]),
            [format!("⚠️  인스턴스 소유 템플릿 변경 — AGENTS.md · v1.9.0 → {ENGINE_REV} · 해결 방법(버전 변경; 기존 config 채널 보고는 내용 drift): {MANUAL_FIX}")]
        );
        let text = std::str::from_utf8(full.bytes).unwrap();
        let without_newline = text.strip_suffix('\n').unwrap();
        let newline_only = all_recorded(entry_doc(full.key, &content_sha256(without_newline.as_bytes())), current_hooks.clone());
        assert_eq!(instance_owned_template_change_lines(&newline_only, &["codex"], &[]).len(), 1);
        let edited_hooks = all_recorded(entry_doc(full.key, &content_sha256(full.bytes)), config(".codex/hooks.json", "x", "old"));
        let lines = instance_owned_template_change_lines(&edited_hooks, &["codex"], &[]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].ends_with("pm config sync-adapter-config --accept .codex/hooks.json"), "{lines:?}");
        let dir = laid_down(&["codex"]);
        let converged = judge_adapter_configs(dir.path(), &receipt(&["codex"], Vec::new()), &["codex"]).unwrap();
        assert!(instance_owned_template_change_lines(&edited_hooks, &["codex"], &converged).is_empty());
        let claude_lite = current_template("claude", "CLAUDE.md", Weight::Lite);
        assert!(claude_lite.key.ends_with(LITE_SUFFIX) && claude_lite.bytes != current_template("claude", "CLAUDE.md", Weight::Full).bytes);
        let settings = current_template("claude", ".claude/settings.json", Weight::Full);
        let claude = |document: ShippedEntry| -> BTreeMap<String, ShippedEntry> {
            [("CLAUDE.md".to_string(), document), config(".claude/settings.json", &content_sha256(settings.bytes), &content_sha256(settings.bytes))].into_iter().collect()
        };
        let lite_changed = claude(entry_doc(claude_lite.key, "old"));
        let lines = instance_owned_template_change_lines(&lite_changed, &["claude"], &[]);
        assert!(lines.len() == 1 && lines[0].contains("CLAUDE.md"), "{lines:?}");
        let lite_same = claude(entry_doc(claude_lite.key, &content_sha256(claude_lite.bytes)));
        assert!(instance_owned_template_change_lines(&lite_same, &["claude"], &[]).is_empty(), "full 만 다른 것은 lite 기록에 보이지 않는다");
        let mut missing = silent.clone();
        missing.remove("AGENTS.md");
        missing.insert("AGENTS.md".into(), entry_doc(full.key, "old"));
        missing.remove(".codex/config.toml");
        assert_eq!(instance_owned_template_change_lines(&missing, &["codex"], &[])[0], COORDINATE_UNKNOWN);
        assert_eq!(instance_owned_template_change_lines(&missing, &["codex"], &[]).len(), 2);
        assert!(instance_owned_template_change_lines(&BTreeMap::new(), &[], &[]).is_empty());
        let documents = entry_document_entries(&changed, &["codex"]);
        assert_eq!(documents, [("AGENTS.md".to_string(), ShippedEntry::EntryDocument { template: full.key.into(), template_sha256: content_sha256(full.bytes), version: ENGINE_REV.into() })]);
        assert!(entry_document_entries(&silent, &["codex"]).is_empty() && entry_document_entries(&BTreeMap::new(), &["codex"]).is_empty());
        assert_eq!(entry_document_entries(&lite_changed, &["claude"])[0].1.template().unwrap().0, claude_lite.key);
    }

    /// 보고 행 — 기준 diff 는 기록 출하본이 지금과 같을 때만(D4), `template_rev` 는 기록 판, 판정 없는 대상은 `status` 없는 행.
    #[test]
    fn reports_and_baseline_condition() {
        let dir = laid_down(&["codex"]);
        std::fs::write(dest_path(dir.path(), ".codex/config.toml"), [current_template("codex", ".codex/config.toml", Weight::Full).bytes, b"x = 1\n"].concat()).unwrap();
        std::fs::remove_file(dest_path(dir.path(), ".codex/hooks.json")).unwrap();
        let toml_template = content_sha256(current_template("codex", ".codex/config.toml", Weight::Full).bytes);
        let record = receipt(&["codex"], vec![config(".codex/config.toml", "x", &toml_template)]);
        let reports = adapter_config_reports(dir.path(), &record, &["codex"]).unwrap();
        assert_eq!(reports.len(), 2);
        assert_eq!((reports[0].relpath.as_str(), reports[0].status, reports[0].template_rev.as_deref()), (".codex/config.toml", Some(ConfigStatus::Edited), Some("v1.9.0")));
        assert_eq!((reports[0].added, reports[0].removed), (Some(1), Some(0)));
        assert!(reports[0].diff_vs_baseline.as_deref().unwrap().starts_with("--- .codex/config.toml@v1.9.0\n+++ .codex/config.toml\n"));
        assert!(reports[0].diff_vs_latest.starts_with("--- .codex/config.toml\n+++ .codex/config.toml@latest\n"));
        assert_eq!((reports[1].relpath.as_str(), reports[1].status, reports[1].diff_vs_latest.as_str()), (".codex/hooks.json", None, ""));
        let moved = receipt(&["codex"], vec![config(".codex/config.toml", "x", "older")]);
        let reports = adapter_config_reports(dir.path(), &moved, &["codex"]).unwrap();
        assert_eq!((reports[0].diff_vs_baseline.as_ref(), reports[0].added, reports[0].template_rev.as_deref()), (None, None, Some("v1.9.0")));
        let none = adapter_config_reports(dir.path(), &receipt(&["codex"], Vec::new()), &["codex"]).unwrap();
        assert_eq!((none[0].template_rev.as_ref(), none[0].diff_vs_baseline.as_ref()), (None, None));
    }

    /// 받아들이기 — 백업(무시 파일, 날짜 폴더, 같은 날 둘째는 `.1`) 뒤 출하본으로 바꾸고 기록 파일은 쓰지 않는다. 판정 뒤 바뀐 파일은 raced.
    #[test]
    fn accept_backs_up_replaces_and_leaves_the_record_alone() {
        let dir = laid_down(&["codex"]);
        std::fs::create_dir_all(dir.path().join(".project_manager")).unwrap();
        std::fs::write(dir.path().join(".project_manager/install.json"), "{\"harnesses\": [\"codex\"]}").unwrap();
        let hooks = dest_path(dir.path(), ".codex/hooks.json");
        let root = DestRoot::pin(dir.path()).unwrap();
        for (round, expected_backup) in [(0, ".pm_import_backups/2026-06-10/.codex/hooks.json"), (1, ".pm_import_backups/2026-06-10/.codex/hooks.json.1")] {
            std::fs::write(&hooks, format!("{{\"round\": {round}}}\n")).unwrap();
            let judgments = judge_adapter_configs(dir.path(), &receipt(&["codex"], Vec::new()), &["codex"]).unwrap();
            let judgment = judgments.iter().find(|j| j.target.relpath == ".codex/hooks.json").unwrap();
            let accepted = accept_adapter_config(&root, judgment, &FixedDate).unwrap();
            assert_eq!(accepted.backup, expected_backup);
            assert_eq!(std::fs::read(dest_path(dir.path(), expected_backup)).unwrap(), format!("{{\"round\": {round}}}\n").into_bytes());
            assert_eq!(std::fs::read(&hooks).unwrap(), judgment.target.template.bytes);
            assert_eq!(accepted.entry.sha256(), Some(judgment.template_sha256.as_str()));
        }
        assert_eq!(std::fs::read_to_string(dir.path().join(".pm_import_backups/.gitignore")).unwrap(), "*\n");
        assert_eq!(std::fs::read_to_string(dir.path().join(".project_manager/install.json")).unwrap(), "{\"harnesses\": [\"codex\"]}");
        std::fs::write(&hooks, "{\"a\": 1}\n").unwrap();
        let judgments = judge_adapter_configs(dir.path(), &receipt(&["codex"], Vec::new()), &["codex"]).unwrap();
        std::fs::write(&hooks, "{\"a\": 2}\n").unwrap();
        let judgment = judgments.iter().find(|j| j.target.relpath == ".codex/hooks.json").unwrap();
        let AcceptError::Raced { detail, backup } = accept_adapter_config(&root, judgment, &FixedDate).unwrap_err() else { panic!() };
        assert_eq!((detail.as_str(), backup), (RACED_AFTER_JUDGMENT, None));
        assert_eq!(std::fs::read_to_string(&hooks).unwrap(), "{\"a\": 2}\n");
    }
}

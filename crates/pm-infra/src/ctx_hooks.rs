//! 하네스 ctx 관측의 판정·원칙 recall·세션 1회 안내 (Python `app/ctx_hooks.py`, `cli/hooks.py` 의 ctx·recall·1회 안내 공개 API,
//! `app/principle_recall.py`, `app/session/relay.py` 의 세션 1회 기록).
//!
//! 훅(R7-07)이 형이 정해진 값(하네스, 세션 글, u64 토큰, 모델, 주 스레드 여부, 경계)을 넘긴다. 하네스 JSON 해석과 응답 합치기는 이
//! 모듈 밖이다. 판정은 압축 한도 기록의 E 와 두 비율로 쓴 %·구간을 정하고, 구간 안내와 압축 경계 처리 표식을 먼저 차지한다. 서브에이전트
//! 판정은 파일을 읽지도 쓰지도 않고 상태 조회는 쓰지 않는다. 설정·한도 기록 읽기는 경계 표식을 차지하기 전에 한다(Python 은 경계 표식을
//! 먼저 써서 설정 실패 뒤 그 경계의 처리를 잃는다, 설계 결함 D4). 1회 안내 기록의 읽기·쓰기 실패는 원인을 담은 `Unavailable` 이다(PM
//! 확인 4: 기록 때문에 안내를 막지 않는다). namespace 는 `git-check` 하나로 고정이다(예약 이름 갈래는 옮기지 않음, C4).

use crate::compaction_store::{ctx_marker_path, claim_ctx_marker, reset_ctx_cycle, CtxMarker, LevelMarker, CTX_MARKER_DIR};
use crate::ctx_budget::{read_ctx_budget, CtxBudget};
use crate::fs::{append_atomic, read_bytes, FsError};
use crate::principle_store::{load_registry, load_seen_marker, record_seen_marker, reset_seen_marker};
use crate::stores::local_config;
use pm_core::ctx_recovery::{
    build_ctx_guard_guidance, classify, context_used_pct, safe_session_id, CtxHarness, CtxLevel, CtxThresholds, GuidanceLevel,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::principle_rules::{judge_recall, RecallOn, RecallResult};
use pm_core::sha256::sha256_hex;
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

/// 응답 형식 번호.
pub const CTX_RESPONSE_VERSION: i64 = 1;
/// 세션 1회 안내 기록의 이름 꼬리(`<세션 키>.git-check`).
pub const NOTICE_NAMESPACE: &str = "git-check";
/// 1회 안내 키의 길이(안내 글 sha256 hex 앞자리).
pub const NOTICE_KEY_CHARS: usize = 16;

/// 데이터 홈 뿌리(`.local` 의 두 단계 위).
pub(crate) fn data_root(home: &Home) -> &Path {
    home.local_dir.parent().and_then(Path::parent).expect("local_dir 은 <홈>/.project_manager/.local 이다")
}

/// 상태 6키(`version, status, measured, used_pct, level, notice`). `available` 이 거짓이면 status 는 `unavailable`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtxStatus {
    pub available: bool,
    pub measured: bool,
    pub used_pct: Option<i64>,
    pub level: Option<CtxLevel>,
    pub notice: Option<String>,
}

/// 판정 11키 — 상태 6키 뒤에 `guidance, emit, compaction_new, compaction_guidance, compaction_boundary_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtxDecision {
    pub status: CtxStatus,
    pub guidance: Option<String>,
    pub compaction_new: bool,
    pub compaction_guidance: Option<String>,
    pub compaction_boundary_id: Option<String>,
}

fn optional_text(value: Option<&str>) -> JValue {
    value.map_or(JValue::Null, |text| JValue::Str(text.to_string()))
}

impl CtxStatus {
    fn pairs(&self) -> Vec<(String, JValue)> {
        vec![
            ("version".into(), JValue::Int(i128::from(CTX_RESPONSE_VERSION))),
            ("status".into(), JValue::Str(if self.available { "ok" } else { "unavailable" }.into())),
            ("measured".into(), JValue::Bool(self.measured)),
            ("used_pct".into(), self.used_pct.map_or(JValue::Null, |used| JValue::Int(i128::from(used)))),
            ("level".into(), optional_text(self.level.map(CtxLevel::as_str))),
            ("notice".into(), optional_text(self.notice.as_deref())),
        ]
    }

    /// Python 차례의 6키 객체.
    pub fn to_json(&self) -> JValue {
        JValue::Obj(self.pairs())
    }
}

impl CtxDecision {
    /// Python 차례의 11키 객체(`emit` 은 안내가 있는가).
    pub fn to_json(&self) -> JValue {
        let mut pairs = self.status.pairs();
        pairs.extend([
            ("guidance".into(), optional_text(self.guidance.as_deref())),
            ("emit".into(), JValue::Bool(self.guidance.is_some())),
            ("compaction_new".into(), JValue::Bool(self.compaction_new)),
            ("compaction_guidance".into(), optional_text(self.compaction_guidance.as_deref())),
            ("compaction_boundary_id".into(), optional_text(self.compaction_boundary_id.as_deref())),
        ]);
        JValue::Obj(pairs)
    }
}

/// `_observe` — 상태와 읽은 한도(판정할 수 없으면 None). 설정 읽기 실패와 한도 기록 읽기 OS 오류는 오류, 한도 기록 문제는 unavailable.
fn observe(home: &Home, harness: CtxHarness, tokens: u64, model: Option<&str>) -> Result<(CtxStatus, Option<CtxBudget>), PmError> {
    let values = local_config(home).map_err(EngineError::from)?;
    let measured = tokens > 0;
    Ok(match read_ctx_budget(data_root(home), &values, harness, model)? {
        Err(problem) => (CtxStatus { available: false, measured, used_pct: None, level: None, notice: Some(problem.0) }, None),
        Ok(budget) => {
            let used = context_used_pct(tokens, budget.e);
            let status = CtxStatus {
                available: true,
                measured,
                used_pct: Some(used),
                level: Some(classify(used, budget.thresholds)),
                notice: budget.warning.clone(),
            };
            (status, Some(budget))
        }
    })
}

/// `context_status(home, harness=, tokens=, model=)` — 읽기만 하는 상태 6키.
pub fn context_status(home: &Home, harness: CtxHarness, tokens: u64, model: Option<&str>) -> Result<CtxStatus, PmError> {
    Ok(observe(home, harness, tokens, model)?.0)
}

/// 처음 본 압축 경계면 (precompact 안내, 받은 경계). 안내를 먼저 만들고 경계 표식을 차지한 뒤 구간 표식 셋과 원칙 기록을 지운다.
/// 지우기가 실패하면 이번에 차지한 경계 표식을 되돌리고(되돌리기도 실패하면 두 오류를 함께) 실패로 끝낸다.
fn claim_compaction(home: &Home, session: &str, boundary: &str) -> Result<Option<(String, String)>, PmError> {
    let guidance = build_ctx_guard_guidance(GuidanceLevel::Precompact, None, None);
    let marker = CtxMarker::Compaction(boundary.to_string());
    if !claim_ctx_marker(home, session, &marker)? {
        return Ok(None);
    }
    let reopened = reset_ctx_cycle(home, session).and_then(|()| reset_seen_marker(home, session));
    if let Err(error) = reopened {
        let path = ctx_marker_path(home, session, &marker);
        return Err(match std::fs::remove_file(&path) {
            Ok(()) => error,
            Err(undo) => {
                let undo = FsError::io(undo, &path);
                error.caused_by(format!("이번에 차지한 경계 표식을 되돌리지 못했습니다 ({}: {undo})", undo.type_name()))
            }
        }
        .into());
    }
    Ok(Some((guidance, boundary.to_string())))
}

/// `_level_guidance` — 사이클당 구간마다 한 번. 찬 정도를 아는(`measured`) ok 는 사이클을 다시 열고, 모르면 표식을 둔다.
pub fn level_guidance(home: &Home, session: &str, used_pct: i64, measured: bool, thresholds: CtxThresholds) -> Result<Option<String>, PmError> {
    let Some(guidance_level) = classify(used_pct, thresholds).guidance_level() else {
        if measured {
            reset_ctx_cycle(home, session)?;
        }
        return Ok(None);
    };
    let guidance = build_ctx_guard_guidance(guidance_level, Some(used_pct), Some(thresholds.precompact_at_pct));
    let marker = match guidance_level {
        GuidanceLevel::Warn => LevelMarker::Warn,
        GuidanceLevel::Warn2 => LevelMarker::Warn2,
        GuidanceLevel::Final | GuidanceLevel::Precompact => LevelMarker::Final,
    };
    Ok(claim_ctx_marker(home, session, &CtxMarker::Level(marker))?.then_some(guidance))
}

/// `judge_context(home, harness=, session=, tokens=, model=, main_thread=, boundary=)` — 판정 11키. 빈 경계는 쓰기 전에 거절한다.
pub fn judge_context(
    home: &Home,
    harness: CtxHarness,
    session: &str,
    tokens: u64,
    model: Option<&str>,
    main_thread: bool,
    boundary: Option<&str>,
) -> Result<CtxDecision, PmError> {
    if boundary == Some("") {
        return Err(EngineError::new("값 오류", "boundary 는 빈 문자열일 수 없다").into());
    }
    if !main_thread {
        let status = CtxStatus { available: true, measured: false, used_pct: None, level: None, notice: None };
        return Ok(CtxDecision { status, guidance: None, compaction_new: false, compaction_guidance: None, compaction_boundary_id: None });
    }
    let (status, budget) = observe(home, harness, tokens, model)?;
    let compaction = match boundary {
        Some(boundary) => claim_compaction(home, session, boundary)?,
        None => None,
    };
    let guidance = match &budget {
        Some(budget) => level_guidance(home, session, status.used_pct.unwrap_or(0), status.measured, budget.thresholds)?,
        None => None,
    };
    let (compaction_guidance, compaction_boundary_id) = compaction.map_or((None, None), |(guidance, id)| (Some(guidance), Some(id)));
    Ok(CtxDecision { status, guidance, compaction_new: compaction_guidance.is_some(), compaction_guidance, compaction_boundary_id })
}

/// `recall_principles(home, session=, on=, text=, main_thread=)` — 이 호출에 맞는 아직 주입하지 않은 원칙. 일치도 파손도 없으면 None.
/// 서브에이전트는 기록을 읽지도 쓰지도 않는다. 레지스트리·기록 읽기와 기록 쓰기 실패는 오류다.
pub fn recall_principles(home: &Home, session: &str, on: RecallOn, text: &str, main_thread: bool) -> Result<Option<RecallResult>, PmError> {
    if !main_thread {
        return Ok(None);
    }
    let seen = load_seen_marker(home, session)?;
    let (rules, broken) = load_registry(home)?;
    let result = judge_recall(&rules, broken, on, text, &seen);
    if let Some(result) = &result {
        record_seen_marker(home, session, &result.keys)?;
    }
    Ok(result)
}

/// `reset_principles(home, session=)` — 세션의 원칙 기록을 지워 다시 주입할 수 있게 한다.
pub fn reset_principles(home: &Home, session: &str) -> Result<(), PmError> {
    Ok(reset_seen_marker(home, session)?)
}

/// 1회 안내 판정 — 처음 차지(claimed), 이미 봄(seen), 기록을 쓸 수 없음(unavailable, 원인 글).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeClaim {
    Claimed,
    Seen,
    Unavailable(String),
}

impl NoticeClaim {
    /// 응답의 status 글.
    pub fn status(&self) -> &'static str {
        match self {
            NoticeClaim::Claimed => "claimed",
            NoticeClaim::Seen => "seen",
            NoticeClaim::Unavailable(_) => "unavailable",
        }
    }
}

/// 세션의 1회 안내 기록 자리.
pub fn notice_path(home: &Home, session: &str) -> PathBuf {
    home.local_dir.join(CTX_MARKER_DIR).join(format!("{}.{NOTICE_NAMESPACE}", safe_session_id(session)))
}

fn notice_claim(path: &Path, key: &str) -> Result<NoticeClaim, FsError> {
    let parent = path.parent().expect("기록은 폴더 아래에 있다");
    std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    let seen = match read_bytes(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    if py_splitlines(&seen, false).contains(&key) {
        return Ok(NoticeClaim::Seen);
    }
    append_atomic(path, &format!("{key}\n"))?;
    Ok(NoticeClaim::Claimed)
}

/// `claim_notice(home, session=, text=)` — 같은 세션에서 같은 안내 글(sha256 앞 16 hex)을 처음 내는가. 키는 세션마다 한 파일에 줄로 쌓인다.
pub fn claim_notice(home: &Home, session: &str, text: &str) -> NoticeClaim {
    let key = &sha256_hex(text.as_bytes())[..NOTICE_KEY_CHARS];
    notice_claim(&notice_path(home, session), key).unwrap_or_else(|error| NoticeClaim::Unavailable(format!("{}: {error}", error.type_name())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx_budget::testrecord::{install, RECORD};
    use crate::paths::home_at;
    use crate::principle_store::seen_marker_path;
    use crate::tempdir::TempDir;
    use std::collections::BTreeMap;

    const RULES: &str = "#### 번들\n- `[shell: git\\s+push\\s+--force]` 강제 push 는 경고 신호다. 어기면 원격 히스토리가 덮인다.\n- `[edit: (^|/)tests?/]` 테스트 파일 편집이다. 어기면 회귀가 비활성화될 수 있다.\n";

    /// 압축 한도 기록을 둔 홈(local.conf 없음 — 입력은 엔진 기본값과 같다).
    fn budget_home(d: &TempDir, name: &str) -> Home {
        let root = d.path().join(name);
        install(&root, RECORD);
        home_at(&root, None, None).unwrap()
    }

    fn markers(home: &Home) -> BTreeMap<String, Vec<u8>> {
        let dir = home.local_dir.join(CTX_MARKER_DIR);
        let Ok(entries) = std::fs::read_dir(&dir) else { return BTreeMap::new() };
        entries.map(|e| e.unwrap()).filter(|e| e.path().is_file()).map(|e| (e.file_name().into_string().unwrap(), std::fs::read(e.path()).unwrap())).collect()
    }

    fn marker_names(home: &Home) -> Vec<String> {
        markers(home).into_keys().collect()
    }

    /// `.local` 아래 모든 파일과 바이트.
    fn local_files(home: &Home) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for entry in entries.map(|e| e.unwrap()) {
                let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
                if entry.path().is_dir() {
                    walk(&entry.path(), &format!("{name}/"), out);
                } else {
                    out.insert(name, std::fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&home.local_dir, "", &mut out);
        out
    }

    fn judge(home: &Home, tokens: u64, session: &str, boundary: Option<&str>) -> CtxDecision {
        judge_context(home, CtxHarness::Claude, session, tokens, None, true, boundary).unwrap()
    }

    fn status(home: &Home, tokens: u64) -> (Option<i64>, &'static str) {
        let status = context_status(home, CtxHarness::Claude, tokens, None).unwrap();
        (status.used_pct, status.level.map_or("-", CtxLevel::as_str))
    }

    fn write_registry(home: &Home, text: &str) {
        let wiki = crate::paths::wiki_dir(home);
        std::fs::create_dir_all(&wiki).unwrap();
        std::fs::write(wiki.join("pm_principles.md"), text).unwrap();
    }

    /// `test_level_rounding_table` 의 공개 API 몫 — 기록 E 200,000 에서 69.5% 는 70%(warn), 70.5% 도 70%.
    #[test]
    fn level_rounding_table_through_status() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let table = [(139_000, 70, "warn"), (141_000, 70, "warn"), (153_000, 76, "warn"), (154_000, 77, "warn2"), (159_000, 80, "stop"), (500_000, 100, "stop")];
        for (tokens, used, level) in table {
            assert_eq!(status(&h, tokens), (Some(used), level), "{tokens}");
        }
    }

    /// `test_statusline_is_read_only` 의 엔진 몫 — 상태 조회는 6키만 내고 파일을 바꾸지 않는다. 기록이 없으면 unavailable 과 다시 적용 안내.
    #[test]
    fn statusline_is_read_only() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let dir = h.local_dir.join(CTX_MARKER_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for kind in ["warn", "warn2", "final"] {
            std::fs::write(dir.join(format!("s-1.{kind}")), format!("fired-{kind}\n")).unwrap();
        }
        let before = local_files(&h);
        for (tokens, measured, used, level) in [(0, false, 0, "ok"), (100_000, true, 50, "ok"), (150_000, true, 75, "warn"), (190_000, true, 95, "stop")] {
            let got = context_status(&h, CtxHarness::Claude, tokens, None).unwrap();
            assert_eq!((got.available, got.measured, got.used_pct, got.level.map(CtxLevel::as_str), got.notice), (true, measured, Some(used), Some(level), None));
        }
        assert_eq!(local_files(&h), before);
        std::fs::remove_file(crate::ctx_budget::ctx_budget_path(data_root(&h))).unwrap();
        let unavailable = context_status(&h, CtxHarness::Claude, 150_000, None).unwrap();
        assert_eq!((unavailable.available, unavailable.measured, unavailable.used_pct, unavailable.level), (false, true, None, None));
        assert!(unavailable.notice.unwrap().contains("`pm config apply`"));
        assert_eq!(markers(&h).len(), 3);
    }

    /// 모델 — 기록 모델과 `provider/id` 꼴은 같은 모델, 다른 모델은 값을 두고 notice.
    #[test]
    fn status_model_change_notice() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let notice = |model| context_status(&h, CtxHarness::Claude, 150_000, Some(model)).unwrap().notice;
        assert_eq!(notice("fixture-model"), None);
        assert_eq!(notice("firstParty/fixture-model"), None);
        let other = context_status(&h, CtxHarness::Claude, 150_000, Some("other-model")).unwrap();
        assert_eq!((other.used_pct, other.level), (Some(75), Some(CtxLevel::Warn)));
        assert_eq!(other.notice.as_deref(), Some("claude 모델이 바뀌었습니다 (기록 fixture-model · 현재 other-model) — `pm config apply` 를 다시 실행하십시오."));
    }

    /// `test_nudge2_and_final_are_independent`.
    #[test]
    fn nudge2_and_final_are_independent() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let first = judge(&h, 156_000, "s-1", None);
        assert_eq!((first.status.level, first.guidance.clone()), (Some(CtxLevel::Warn2), Some(build_ctx_guard_guidance(GuidanceLevel::Warn2, Some(78), Some(80)))));
        assert!(judge(&h, 156_000, "s-1", None).guidance.is_none());
        let final_ = judge(&h, 190_000, "s-1", None);
        assert_eq!(final_.guidance, Some(build_ctx_guard_guidance(GuidanceLevel::Final, Some(95), Some(80))));
        assert_eq!(judge(&h, 190_000, "s-1", None), CtxDecision { guidance: None, ..final_ });
        assert_eq!(marker_names(&h), ["s-1.final", "s-1.warn2"]);
        assert!(judge(&h, 190_000, "s-2", None).guidance.is_some());
        assert_eq!(marker_names(&h), ["s-1.final", "s-1.warn2", "s-2.final"]);
    }

    /// `test_measured_ok_and_zero_reset` — 양수 ok 만 다시 열고 미측정 0 은 둔다. 두 홈은 섞이지 않는다.
    #[test]
    fn measured_ok_and_zero_reset() {
        let d = TempDir::new();
        let (first, second) = (budget_home(&d, "first"), budget_home(&d, "second"));
        assert!(judge(&first, 150_000, "s-1", None).guidance.is_some());
        assert!(judge(&second, 150_000, "s-1", None).guidance.is_some());
        let unmeasured = judge(&first, 0, "s-1", None);
        assert_eq!((unmeasured.status.measured, unmeasured.status.used_pct, unmeasured.status.level, unmeasured.guidance), (false, Some(0), Some(CtxLevel::Ok), None));
        assert_eq!(marker_names(&first), ["s-1.warn"]);
        assert!(judge(&first, 150_000, "s-1", None).guidance.is_none());
        assert_eq!(judge(&first, 4_000, "s-1", None).status.level, Some(CtxLevel::Ok));
        assert!(markers(&first).is_empty());
        assert_eq!(marker_names(&second), ["s-1.warn"]);
        assert!(judge(&first, 150_000, "s-1", None).guidance.is_some() && judge(&second, 150_000, "s-1", None).guidance.is_none());
    }

    /// 측정 표 2-1 의 차례(세 하네스 같은 결과) — 건너뛴 warn2 는 차지하지 않는다.
    #[test]
    fn measured_level_sequence() {
        let d = TempDir::new();
        let steps: [(u64, i64, &str, Option<&str>, &[&str]); 11] = [
            (0, 0, "ok", None, &[]),
            (138_999, 69, "ok", None, &[]),
            (139_000, 70, "warn", Some("[ctx-warn]"), &["s.warn"]),
            (140_000, 70, "warn", None, &["s.warn"]),
            (153_999, 77, "warn2", Some("[ctx-warn/강화]"), &["s.warn", "s.warn2"]),
            (159_999, 80, "stop", Some("[ctx-warn/최종]"), &["s.final", "s.warn", "s.warn2"]),
            (140_000, 70, "warn", None, &["s.final", "s.warn", "s.warn2"]),
            (120_000, 60, "ok", None, &[]),
            (140_000, 70, "warn", Some("[ctx-warn]"), &["s.warn"]),
            (200_000, 100, "stop", Some("[ctx-warn/최종]"), &["s.final", "s.warn"]),
            (0, 0, "ok", None, &["s.final", "s.warn"]),
        ];
        for harness in CtxHarness::ALL {
            let h = home_at(&d.path().join(harness.as_str()), None, None).unwrap();
            install(data_root(&h), RECORD);
            for (tokens, used, level, head, after) in steps {
                let decision = judge_context(&h, harness, "s", tokens, None, true, None).unwrap();
                assert_eq!((decision.status.used_pct, decision.status.level.unwrap().as_str()), (Some(used), level), "{tokens}");
                assert_eq!(decision.guidance.as_deref().map(|g| g.split(' ').next().unwrap()), head, "{tokens}");
                assert_eq!(marker_names(&h), after, "{tokens}");
            }
        }
    }

    /// 한도 기록이 없는 하네스가 % 를 바로 줄 때 — 구간마다 한 번이고, 내려가면 다시 열린다.
    #[test]
    fn level_guidance_takes_a_percentage() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        let thresholds = CtxThresholds { checkpoint_at_pct: 60, precompact_at_pct: 80 };
        let heads: Vec<Option<String>> = [44, 66, 67, 92, 95, 47, 66]
            .map(|pct| level_guidance(&h, "s", pct, true, thresholds).unwrap().map(|text| text.split(' ').next().unwrap().to_string()))
            .to_vec();
        let shown: Vec<Option<&str>> = heads.iter().map(Option::as_deref).collect();
        assert_eq!(shown, [None, Some("[ctx-warn]"), None, Some("[ctx-warn/최종]"), None, None, Some("[ctx-warn]")]);
    }

    /// `test_durable_compaction_is_idempotent` 바꿔 옮김(하위 프로세스 대신 새 호출) — 새 경계는 구간 표식과 원칙 기록을 지우고 같은 경계는
    /// 다시 처리하지 않는다. 기록이 없어도 경계는 처리하고, 경계 값은 받은 그대로 돌려준다.
    #[test]
    fn durable_compaction_is_idempotent() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let b1 = "00000000-0000-4000-8000-000000000001";
        assert!(judge(&h, 150_000, "s-1", None).guidance.is_some());
        record_seen_marker(&h, "s-1", &["shell:git".into()]).unwrap();
        let child = judge(&h, 0, "s-1", Some(b1));
        assert_eq!((child.compaction_new, child.compaction_boundary_id.as_deref()), (true, Some(b1)));
        assert_eq!(child.compaction_guidance, Some(build_ctx_guard_guidance(GuidanceLevel::Precompact, None, None)));
        assert_eq!(marker_names(&h), [format!("s-1.compact-{b1}")]);
        assert!(load_seen_marker(&h, "s-1").unwrap().is_empty());
        let same = judge(&h, 0, "s-1", Some(b1));
        assert_eq!((same.compaction_new, same.compaction_guidance, same.compaction_boundary_id), (false, None, None));
        assert!(judge(&h, 150_000, "s-1", Some(b1)).guidance.is_some());
        std::fs::remove_file(crate::ctx_budget::ctx_budget_path(data_root(&h))).unwrap();
        let retried = judge(&h, 150_000, "s-1", Some("b-2"));
        assert_eq!((retried.status.available, retried.guidance.is_some(), retried.compaction_new), (false, false, true));
        let opaque = judge(&h, 0, "ses_1", Some("20261027T000000Z-uuid/ses_1"));
        assert_eq!(opaque.compaction_boundary_id.as_deref(), Some("20261027T000000Z-uuid/ses_1"));
        assert!(markers(&h).contains_key("ses_1.compact-20261027T000000Z-uuidses_1"));
        assert_eq!(judge(&h, 0, "s-1", Some("7")).compaction_boundary_id.as_deref(), Some("7"));
        assert_eq!(judge(&h, 0, "s", Some("../x y")).compaction_boundary_id.as_deref(), Some("../x y"));
        assert!(markers(&h).contains_key("s.compact-xy"));
    }

    /// 새 경계와 150,000 토큰을 함께 주면 다시 연 사이클에서 warn 을 바로 낸다.
    #[test]
    fn compaction_with_tokens_fires_warn_after_reset() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        assert!(judge(&h, 150_000, "s-1", None).guidance.is_some());
        let both = judge(&h, 150_000, "s-1", Some("b-1"));
        assert!(both.compaction_new && both.guidance.as_deref().unwrap().starts_with("[ctx-warn] 컨텍스트 사용 75%."));
        assert_eq!(marker_names(&h), ["s-1.compact-b-1", "s-1.warn"]);
    }

    /// `test_durable_compaction_is_idempotent` 의 되돌림 몫 바꿔 옮김 — 원칙 기록 지우기가 실패하면(자리가 폴더) 경계 표식을 되돌리고
    /// 실패로 끝나 다음 호출이 그 경계를 다시 처리한다.
    #[test]
    fn seen_reset_failure_rolls_back_boundary_marker() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let seen = seen_marker_path(&h, "s-1");
        std::fs::create_dir_all(&seen).unwrap();
        assert!(judge_context(&h, CtxHarness::Claude, "s-1", 0, None, true, Some("b-2")).is_err());
        assert!(!markers(&h).contains_key("s-1.compact-b-2"));
        std::fs::remove_dir(&seen).unwrap();
        assert!(judge(&h, 0, "s-1", Some("b-2")).compaction_new);
    }

    /// 서브에이전트 판정은 고정 값이고 아무 파일도 읽지 않는다(설정 자리가 폴더여도 끝난다).
    #[test]
    fn subagent_reads_and_writes_nothing() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        std::fs::create_dir_all(&h.local_conf).unwrap();
        let before = local_files(&h);
        let decision = judge_context(&h, CtxHarness::Claude, "s-1", 190_000, None, false, Some("b-9")).unwrap();
        assert_eq!(
            pm_pycompat::pyjson::dumps(&decision.to_json(), pm_pycompat::pyjson::JsonLayout::OneLine),
            r#"{"version": 1, "status": "ok", "measured": false, "used_pct": null, "level": null, "notice": null, "guidance": null, "emit": false, "compaction_new": false, "compaction_guidance": null, "compaction_boundary_id": null}"#
        );
        assert_eq!(local_files(&h), before);
    }

    /// 빈 경계는 쓰기 전에 ValueError.
    #[test]
    fn empty_boundary_refused_before_writes() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let before = local_files(&h);
        let error = match judge_context(&h, CtxHarness::Opencode, "s", 150_000, None, true, Some("")) {
            Err(PmError::Engine(error)) => error,
            other => panic!("{other:?}"),
        };
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("값 오류", "boundary 는 빈 문자열일 수 없다"));
        assert_eq!(local_files(&h), before);
    }

    /// 설정 읽기 실패(UTF-8 아닌 local.conf)는 경계 표식을 쓰기 전에 끝나고, 고친 뒤 같은 경계를 처음처럼 처리한다(D4 를 고침).
    #[test]
    fn config_failure_before_boundary_marker() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        std::fs::write(&h.local_conf, b"ctx.checkpoint_at_pct=\xff\n").unwrap();
        let error = match judge_context(&h, CtxHarness::Claude, "ord", 150_000, None, true, Some("b-order")) {
            Err(PmError::Engine(error)) => error,
            other => panic!("{other:?}"),
        };
        assert_eq!(error.kind, "UTF-8 오류");
        assert!(markers(&h).is_empty());
        std::fs::write(&h.local_conf, "").unwrap();
        assert!(judge(&h, 150_000, "ord", Some("b-order")).compaction_new);
    }

    /// 설정 자리가 폴더면 판정과 상태 조회 모두 엔진 오류.
    #[test]
    fn conf_folder_is_error() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        std::fs::create_dir_all(&h.local_conf).unwrap();
        for result in [judge_context(&h, CtxHarness::Opencode, "io", 150_000, None, true, None).map(|_| ()), context_status(&h, CtxHarness::Opencode, 1, None).map(|_| ())] {
            match result {
                Err(PmError::Engine(error)) => assert!(["OS 오류", "OS 오류"].contains(&error.kind.as_str())),
                other => panic!("{other:?}"),
            }
        }
    }

    /// 한도 기록 자리가 폴더면 unavailable 이 아니라 엔진 오류.
    #[test]
    fn budget_place_folder_is_error_not_unavailable() {
        let d = TempDir::new();
        let root = d.path().join("home");
        std::fs::create_dir_all(crate::ctx_budget::ctx_budget_path(&root)).unwrap();
        let h = home_at(&root, None, None).unwrap();
        assert!(context_status(&h, CtxHarness::Claude, 1, None).is_err());
        assert!(judge_context(&h, CtxHarness::Claude, "s", 1, None, true, Some("b")).is_err());
        assert!(markers(&h).is_empty());
    }

    /// 구간 표식 폴더 자리가 파일이면 판정은 엔진 오류다.
    #[test]
    fn level_marker_claim_failure_is_error() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        std::fs::write(h.local_dir.join(CTX_MARKER_DIR), "x").unwrap();
        assert!(judge_context(&h, CtxHarness::Claude, "s", 150_000, None, true, None).is_err());
    }

    /// 하네스마다 제 항목을 읽는다 — 항목이 없는 하네스는 그 이름의 unavailable.
    #[test]
    fn each_harness_reads_its_own_entry() {
        let d = TempDir::new();
        let root = d.path().join("home");
        let opencode = "\"opencode\": {\"C\": 200000, \"E\": 200000,";
        install(&root, &RECORD.replace(opencode, "\"opencode\": {\"C\": 200000, \"E\": 100000,").replace("\"codex\": {", "\"codex-x\": {"));
        let h = home_at(&root, None, None).unwrap();
        let used = |harness| context_status(&h, harness, 150_000, None).unwrap();
        assert_eq!((used(CtxHarness::Claude).used_pct, used(CtxHarness::Opencode).used_pct), (Some(75), Some(100)));
        let codex = used(CtxHarness::Codex);
        assert!(!codex.available && codex.notice.unwrap().starts_with("codex 압축 한도 기록이 없습니다 ("));
    }

    /// 판정 11키·상태 6키의 차례와 emit.
    #[test]
    fn json_key_order() {
        let d = TempDir::new();
        let h = budget_home(&d, "home");
        let decision = judge(&h, 150_000, "s", None).to_json();
        let JValue::Obj(pairs) = &decision else { panic!() };
        let keys: Vec<&str> = pairs.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["version", "status", "measured", "used_pct", "level", "notice", "guidance", "emit", "compaction_new", "compaction_guidance", "compaction_boundary_id"]);
        assert_eq!(decision.get("emit"), Some(&JValue::Bool(true)));
        let status = context_status(&h, CtxHarness::Claude, 0, None).unwrap().to_json();
        let JValue::Obj(pairs) = &status else { panic!() };
        assert_eq!(pairs.len(), 6);
        assert_eq!(status.get("level"), Some(&JValue::Str("ok".into())));
    }

    /// `test_principle_markers_and_errors_are_visible` 의 recall 몫 — 서브에이전트 면제, 처음·다시·지운 뒤, 파손 수, 일치 없음.
    #[test]
    fn principle_markers_are_visible() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        write_registry(&h, &format!("{RULES}- `[shell: (unclosed]` 파손 항목.\n"));
        let text = "git push --force origin main";
        assert_eq!(recall_principles(&h, "ses-1", RecallOn::Shell, text, false).unwrap(), None);
        assert!(!h.local_dir.exists());
        let first = recall_principles(&h, "ses-1", RecallOn::Shell, text, true).unwrap().unwrap();
        assert_eq!((first.count, first.keys.clone(), first.broken), (1, vec!["shell:git\\s+push\\s+--force".to_string()], Some(1)));
        assert!(first.text.contains("강제 push") && first.text.contains("파손 항목 1건"));
        let again = recall_principles(&h, "ses-1", RecallOn::Shell, text, true).unwrap().unwrap();
        assert_eq!((again.count, again.keys.len(), again.broken), (0, 0, Some(1)));
        reset_principles(&h, "ses-1").unwrap();
        assert_eq!(recall_principles(&h, "ses-1", RecallOn::Shell, text, true).unwrap().unwrap().count, 1);
        write_registry(&h, RULES);
        assert_eq!(recall_principles(&h, "ses-2", RecallOn::Shell, "ls", true).unwrap(), None);
        assert!(!seen_marker_path(&h, "ses-2").exists());
    }

    /// recall 의 읽기 실패 — 기록 자리 폴더, 로컬층 폴더, 깨진 기록은 오류(빈 집합·원칙 없음으로 읽지 않는다).
    #[test]
    fn principle_read_failures_are_errors() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        write_registry(&h, RULES);
        std::fs::create_dir_all(seen_marker_path(&h, "ses-3")).unwrap();
        assert!(recall_principles(&h, "ses-3", RecallOn::Shell, "git push --force", true).is_err());
        std::fs::create_dir_all(crate::paths::wiki_dir(&h).join("pm_principles.local.md")).unwrap();
        assert!(recall_principles(&h, "ses-4", RecallOn::Shell, "git push --force", true).is_err());
        std::fs::remove_dir(crate::paths::wiki_dir(&h).join("pm_principles.local.md")).unwrap();
        std::fs::create_dir_all(seen_marker_path(&h, "ses-5").parent().unwrap()).unwrap();
        std::fs::write(seen_marker_path(&h, "ses-5"), "{").unwrap();
        assert!(recall_principles(&h, "ses-5", RecallOn::Shell, "git push --force", true).is_err());
        assert_eq!(std::fs::read(seen_marker_path(&h, "ses-5")).unwrap(), b"{");
    }

    /// `test_claim_session_once_first_claim_then_duplicate`·측정 `notice.json` — 처음만 claimed, 기록은 sha256 앞 16 hex 줄.
    #[test]
    fn claim_notice_first_then_seen() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        assert_eq!(claim_notice(&h, "sess-n", "안내 A"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "sess-n", "안내 A"), NoticeClaim::Seen);
        assert_eq!(claim_notice(&h, "sess-n", "안내 B"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "", "안내 A"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "sess-n/../x", "안내 A"), NoticeClaim::Claimed);
        let files = markers(&h);
        assert_eq!(files.get("sess-n.git-check").unwrap(), b"e6537e480768c0ce\n7525d0b9ccba6315\n");
        assert_eq!(files.get("sess-nx.git-check").unwrap(), b"e6537e480768c0ce\n");
        assert_eq!(files.get("unknown.git-check").unwrap(), b"e6537e480768c0ce\n");
        assert_eq!([NoticeClaim::Claimed.status(), NoticeClaim::Seen.status(), NoticeClaim::Unavailable(String::new()).status()], ["claimed", "seen", "unavailable"]);
    }

    /// `test_claim_session_once_isolates_key_session_and_namespace` 바꿔 옮김(namespace 축 없음) — 글·세션이 다르면 따로 차지한다.
    #[test]
    fn claim_notice_isolates_text_and_session() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        assert_eq!(claim_notice(&h, "sid-1", "key-a"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "sid-1", "key-b"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "sid-2", "key-a"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "sid-2", "key-a"), NoticeClaim::Seen);
        assert_eq!(claim_notice(&h, "sid-1", "key-b"), NoticeClaim::Seen);
    }

    /// `test_claim_session_once_uses_one_membership_file_per_session_namespace` 바꿔 옮김 — 키마다 파일을 만들지 않는다.
    #[test]
    fn claim_notice_uses_one_file_per_session() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        for index in 0..20 {
            assert_eq!(claim_notice(&h, "sid-1", &format!("key-{index}")), NoticeClaim::Claimed);
        }
        assert_eq!(claim_notice(&h, "sid-2", "key-0"), NoticeClaim::Claimed);
        assert_eq!(marker_names(&h), ["sid-1.git-check", "sid-2.git-check"]);
        let lines: Vec<String> = String::from_utf8(markers(&h)["sid-1.git-check"].clone()).unwrap().lines().map(str::to_string).collect();
        let expected: Vec<String> = (0..20).map(|index| sha256_hex(format!("key-{index}").as_bytes())[..16].to_string()).collect();
        assert_eq!(lines, expected);
    }

    /// `test_claim_session_once_returns_none_on_marker_io_failure` 바꿔 옮김 — 표식 폴더 자리가 파일이거나 기록 자리가 폴더면 원인을 담은
    /// unavailable(PM 확인 4).
    #[test]
    fn claim_notice_unavailable_on_io_failure() {
        let d = TempDir::new();
        let blocked = home_at(&d.path().join("blocked"), None, None).unwrap();
        std::fs::create_dir_all(&blocked.local_dir).unwrap();
        std::fs::write(blocked.local_dir.join(CTX_MARKER_DIR), "marker 디렉토리 자리를 파일이 점유\n").unwrap();
        match claim_notice(&blocked, "sid-1", "abc123") {
            NoticeClaim::Unavailable(cause) => assert!(cause.starts_with("OS 오류: ") && cause.contains("ctx-stop"), "{cause}"),
            other => panic!("{other:?}"),
        }
        let folder = home_at(&d.path().join("folder"), None, None).unwrap();
        std::fs::create_dir_all(notice_path(&folder, "ses-9")).unwrap();
        assert!(matches!(claim_notice(&folder, "ses-9", "x"), NoticeClaim::Unavailable(_)));
    }

    /// `test_claim_session_once_sanitizes_session_key` 바꿔 옮김.
    #[test]
    fn claim_notice_sanitizes_session_key() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        assert_eq!(claim_notice(&h, "../../etc/passwd", "k"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "  ", "k"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, "", "k"), NoticeClaim::Seen);
        assert_eq!(claim_notice(&h, &"z".repeat(80), "k"), NoticeClaim::Claimed);
        assert_eq!(claim_notice(&h, &"z".repeat(64), "k"), NoticeClaim::Seen);
        assert_eq!(marker_names(&h), ["etcpasswd.git-check", "unknown.git-check", &format!("{}.git-check", "z".repeat(64))]);
    }

    /// 기록 줄이 CRLF 거나 UTF-8 이 아닌 바이트가 섞여도 키 줄을 읽는다(Python `errors="replace"`·`splitlines`).
    #[test]
    fn claim_notice_reads_crlf_and_lossy_lines() {
        let d = TempDir::new();
        let h = home_at(&d.path().join("home"), None, None).unwrap();
        let key = &sha256_hex("안내 A".as_bytes())[..16];
        let path = notice_path(&h, "s");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("\u{fffd}x\r\n{key}\r\n").into_bytes().into_iter().chain(*b"\xff\n").collect::<Vec<u8>>()).unwrap();
        assert_eq!(claim_notice(&h, "s", "안내 A"), NoticeClaim::Seen);
    }
}

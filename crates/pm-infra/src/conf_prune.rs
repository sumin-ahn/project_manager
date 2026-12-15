//! 모델이 받지 않는 추론 값 정리 (Python `app/conf_apply.prune_unavailable_reasoning` 을 판정·쓰기·줄 셋으로 나눔, R6-06 K7).
//!
//! 판정은 모델별 하네스(opencode) 프로필의 추론 값마다 그 모델의 허용 목록을 조회해 지울 것을 고르고 아무 파일도 쓰지 않는다. 하나라도
//! 판정하지 못하면 오류이고 지울 목록을 돌려주지 않는다. 쓰기는 local.conf 잠금 안에서 다시 읽어 지울 키의 값이 판정 때와 같을 때만 한 번에
//! 지운다. 줄은 Python 출력 글 그대로이고 낼 자리는 부르는 쪽(R6-06)이 정한다.

use crate::conf_store::load;
use crate::fs::local_conf_write_lock;
use crate::harness::contract::{normalize_reasoning, reasoning_allowed, ListingCtx, ListingError};
use crate::install_conf::write_conf_keys_locked;
use crate::process::ChildEnv;
use pm_core::conf_reasoning::{reasoning_values, PER_MODEL_REASONING_HARNESSES};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use std::fmt;
use std::path::Path;

const CHANGED_DURING_JUDGMENT: &str = "[중단] local.conf 가 판정 중에 바뀌었다 — 다시 실행한다";
const NONE_ALLOWED: &str = "없음";

/// 지울 추론 값 하나(허용 목록 포함).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedReasoning {
    pub key: String,
    pub value: String,
    pub harness: String,
    pub model: String,
    pub allowed: Vec<String>,
}

/// 판정 결과 — 지울 것과 지운 뒤 남는 설정 값(R6-06 그리기 입력).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReasoningPrune {
    pub removed: Vec<RemovedReasoning>,
    pub kept: Vec<(String, String)>,
}

/// 판정 실패 — 조회·모델 없음 등 계약 오류(글은 Python 글, 사유 끝 마침표 하나, D14)와 엔진 오류.
#[derive(Debug)]
pub enum ReasoningPruneError {
    Undecidable { key: String, value: String, reason: String },
    Engine(EngineError),
}

impl fmt::Display for ReasoningPruneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReasoningPruneError::Undecidable { key, value, reason } => write!(
                f,
                "conf 이관: {key}={value} 를 판정할 수 없어 지우지 않았다 — {}. opencode 를 이 프로세스의 PATH 에서 실행할 수 있게 한 뒤 다시 \
                 실행하거나 local.conf 의 그 줄을 직접 고친다.",
                reason.trim_end_matches('.')
            ),
            ReasoningPruneError::Engine(error) => write!(f, "{}", error.lines().join("\n")),
        }
    }
}

/// 지울 추론 값을 고른다(쓰지 않음). 대상은 모델별 하네스 프로필의 값 있는 추론 키이고 차례는 local.conf 차례다.
pub fn judge_unavailable_reasoning(
    home_root: &Path,
    conf: &[(String, String)],
    child_env: &ChildEnv,
    ctx: &ListingCtx,
) -> Result<ReasoningPrune, ReasoningPruneError> {
    let mut removed = Vec::new();
    for value in reasoning_values(conf) {
        if !PER_MODEL_REASONING_HARNESSES.contains(&value.harness.as_str()) {
            continue;
        }
        let allowed = match reasoning_allowed(&value.harness, value.model.as_deref(), home_root, child_env, ctx) {
            Ok(allowed) => allowed,
            Err(ListingError::Contract(error)) => {
                return Err(ReasoningPruneError::Undecidable { key: value.key, value: value.value, reason: error.message().to_string() })
            }
            Err(ListingError::Engine(error)) => return Err(ReasoningPruneError::Engine(error)),
        };
        if !normalize_reasoning(Some(&value.value)).is_some_and(|normalized| allowed.iter().any(|item| item == normalized)) {
            removed.push(RemovedReasoning { key: value.key, value: value.value, harness: value.harness, model: value.model.unwrap_or_default(), allowed });
        }
    }
    let kept = conf.iter().filter(|(key, _)| !removed.iter().any(|item| item.key == *key)).cloned().collect();
    Ok(ReasoningPrune { removed, kept })
}

/// 고른 값을 local.conf 에서 지운다(지울 것이 없으면 거짓). 잠금 안에서 다시 읽은 값이 판정 때와 다르면 거절이다.
pub fn write_reasoning_prune(home: &Home, prune: &ReasoningPrune) -> Result<bool, PmError> {
    if prune.removed.is_empty() {
        return Ok(false);
    }
    local_conf_write_lock(&home.local_conf, || {
        let current = load(&home.local_conf).map_err(EngineError::from)?;
        let unchanged = prune.removed.iter().all(|item| {
            current.values.iter().rev().find(|(key, _)| *key == item.key).map(|(_, value)| value.as_str()) == Some(item.value.as_str())
        });
        if !unchanged {
            return Err(PmError::Reject(CHANGED_DURING_JUDGMENT.to_string()));
        }
        let updates: Vec<(&str, Option<&str>)> = prune.removed.iter().map(|item| (item.key.as_str(), None)).collect();
        write_conf_keys_locked(&home.local_conf, &updates)
    })
}

/// 정리 줄 — 쓰기 뒤(`dry_run` 거짓) 또는 미리보기. 지울 것이 없으면 줄 없음.
pub fn reasoning_prune_lines(prune: &ReasoningPrune, dry_run: bool) -> Vec<String> {
    if prune.removed.is_empty() {
        return Vec::new();
    }
    let count = prune.removed.len();
    let lead = if dry_run { format!("[dry-run] local.conf 추론 값 {count}개 지울 예정") } else { format!("  ✓ local.conf 추론 값 {count}개 지움") };
    let mut lines = vec![format!("{lead} — 그 모델이 받지 않는 variant 라 갱신이 지운다(OpenCode 는 이 값을 오류 없이 버린다):")];
    for item in &prune.removed {
        let allowed = if item.allowed.is_empty() { NONE_ALLOWED.to_string() } else { item.allowed.join(", ") };
        lines.push(format!("    {}={} ({} {} · 받는 값: {allowed})", item.key, item.value, item.harness, item.model));
    }
    lines
}

#[cfg(test)]
mod tests {
    //! Python `test_prune_unavailable_reasoning_removes_per_model_misses`, `test_prune_unavailable_reasoning_stops_without_deleting`(옮김:
    //! 판정 뒤 쓰기, 가짜 `opencode` 목록 조회), R6-03 설계 9.5절 일곱 사례.
    use super::*;
    use crate::env::Env;
    use crate::harness::contract::ModelListings;
    use crate::process::SystemClock;
    use crate::tempdir::TempDir;
    use std::cell::RefCell;
    use std::sync::Arc;

    const PRUNE_CONF: &str = "delegate.researcher.harness=opencode\ndelegate.researcher.model=ollama/glm-5.2:cloud\ndelegate.researcher.reasoning=high\n\
delegate.developer.harness=opencode\ndelegate.developer.model=ollama/ornith1.5:35b-a3b\ndelegate.developer.reasoning=high\n\
delegate.architect.harness=claude\ndelegate.architect.model=opus\ndelegate.architect.reasoning=ultra\n\
additional_reviewer.harness=opencode\nadditional_reviewer.model=ollama/glm-5.2:cloud\nadditional_reviewer.reasoning=medium\n";
    const LISTING: &str = r#"{"location": {"directory": "."}, "data": [{"id": "glm-5.2:cloud", "providerID": "ollama", "variants": [], "limit": {"context": 200000, "output": 32000}}, {"id": "ornith1.5:35b-a3b", "providerID": "ollama", "variants": [{"id": "low"}, {"id": "medium"}, {"id": "high"}], "limit": {"context": 200000, "output": 32000}}]}"#;

    struct PruneHome {
        dir: TempDir,
        home: Home,
        child_env: ChildEnv,
        env: Env,
    }

    /// 홈과 local.conf, 가짜 `opencode`(목록 조회만 받고 `rc` 로 끝난다. Unix `sh`, Windows `.cmd`). 자식 PATH 는 Unix 는 가짜 폴더와 시스템
    /// 폴더뿐, Windows 는 이 프로세스 환경(필수 키 포함)에 가짜 폴더를 PATH 앞에 둔다(`tests/render_process.rs` 와 같은 방식). 실제 자식
    /// 프로세스라 시계도 실제 시계다(가짜 시계는 부하에서 기다림 반복만으로 시간 초과에 닿는다).
    fn prune_home(conf: &str, rc: i32) -> PruneHome {
        let dir = TempDir::new();
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        std::fs::write(root.join(".project_manager/local.conf"), conf).unwrap();
        let bin = dir.path().join("fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("listing.txt"), LISTING).unwrap();
        let listing = bin.join("listing.txt");
        let child_env: ChildEnv = if cfg!(windows) {
            let script = format!(
                "@echo off\r\nif not \"{rc}\"==\"0\" (echo boom 1>&2\r\nexit /b {rc})\r\nif \"%*\"==\"api GET /api/model --standalone\" (type \"{}\"\r\nexit /b 0)\r\nexit /b 2\r\n",
                listing.display()
            );
            std::fs::write(bin.join("opencode.cmd"), script).unwrap();
            let mut env = crate::process::child_env_of(&Env::capture());
            let joined = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
            env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
            env.push(("PATH".into(), joined));
            env
        } else {
            let script = format!(
                "#!/bin/sh\nif [ {rc} -ne 0 ]; then echo boom >&2; exit {rc}; fi\nif [ \"$*\" = \"api GET /api/model --standalone\" ]; then cat '{}'; exit 0; fi\nexit 2\n",
                listing.display()
            );
            crate::fake_exec::write_executable(&bin.join("opencode"), &script);
            vec![("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()).into())]
        };
        let home = crate::paths::home_at(&root, None, None).unwrap();
        PruneHome { dir, home, child_env, env: Env::from_pairs(Vec::<(String, String)>::new()) }
    }

    fn values(home: &PruneHome) -> Vec<(String, String)> {
        load(&home.home.local_conf).unwrap().values
    }

    fn judge(home: &PruneHome) -> Result<ReasoningPrune, ReasoningPruneError> {
        let mut listings = ModelListings::new();
        let ctx = ListingCtx { listings: RefCell::new(&mut listings), env: &home.env, base: home.dir.path(), clock: Arc::new(SystemClock), interrupt: None };
        judge_unavailable_reasoning(&home.home.root, &values(home), &home.child_env, &ctx)
    }

    /// 지울 것만 고르고(variants 밖·variants 없는 모델, 정적 하네스 값은 남김), 판정은 쓰지 않으며, 쓰기는 그 키 줄만 지운다. 줄 글은
    /// 미리보기·쓰기 두 꼴이다.
    #[test]
    fn removes_per_model_misses_after_judging() {
        let home = prune_home(PRUNE_CONF, 0);
        let before = std::fs::read(&home.home.local_conf).unwrap();
        let prune = judge(&home).unwrap();
        assert_eq!(std::fs::read(&home.home.local_conf).unwrap(), before, "판정이 local.conf 를 바꿨다");
        let keys: Vec<&str> = prune.removed.iter().map(|item| item.key.as_str()).collect();
        assert_eq!(keys, ["delegate.researcher.reasoning", "additional_reviewer.reasoning"]);
        assert!(prune.kept.iter().all(|(key, _)| !keys.contains(&key.as_str())) && prune.kept.len() == 10);
        assert_eq!(
            reasoning_prune_lines(&prune, true),
            [
                "[dry-run] local.conf 추론 값 2개 지울 예정 — 그 모델이 받지 않는 variant 라 갱신이 지운다(OpenCode 는 이 값을 오류 없이 버린다):",
                "    delegate.researcher.reasoning=high (opencode ollama/glm-5.2:cloud · 받는 값: 없음)",
                "    additional_reviewer.reasoning=medium (opencode ollama/glm-5.2:cloud · 받는 값: 없음)",
            ]
        );
        assert!(reasoning_prune_lines(&prune, false)[0].starts_with("  ✓ local.conf 추론 값 2개 지움 — "));
        assert!(write_reasoning_prune(&home.home, &prune).unwrap());
        let after = std::fs::read_to_string(&home.home.local_conf).unwrap();
        assert_eq!(after, PRUNE_CONF.replace("delegate.researcher.reasoning=high\n", "").replace("additional_reviewer.reasoning=medium\n", ""));
        assert!(reasoning_prune_lines(&ReasoningPrune::default(), false).is_empty());
        assert!(!write_reasoning_prune(&home.home, &ReasoningPrune::default()).unwrap());
    }

    /// 판정하지 못하면(조회 실패·모델 없음·목록에 없는 모델) 지울 목록 없이 오류이고 글의 사유 끝 마침표는 하나다(D14). 판정 중 바뀐 local.conf
    /// 는 쓰지 않는다. 앞뒤 공백 값은 허용 값으로 읽는다.
    #[test]
    fn stops_without_deleting() {
        let cases = [
            (7, PRUNE_CONF.to_string()),
            (0, PRUNE_CONF.replace("delegate.researcher.model=ollama/glm-5.2:cloud\n", "")),
            (0, PRUNE_CONF.replace("delegate.researcher.model=ollama/glm-5.2:cloud", "delegate.researcher.model=ollama/qwen3.8:27b-unc")),
        ];
        for (rc, text) in cases {
            let home = prune_home(&text, rc);
            let error = judge(&home).unwrap_err();
            let message = error.to_string();
            assert!(matches!(error, ReasoningPruneError::Undecidable { .. }), "{message}");
            assert!(message.starts_with("conf 이관: delegate.researcher.reasoning=high 를 판정할 수 없어 지우지 않았다 — "), "{message}");
            assert!(!message.contains("..") && message.ends_with("직접 고친다."), "{message}");
            assert_eq!(std::fs::read_to_string(&home.home.local_conf).unwrap(), text);
        }
        let home = prune_home(PRUNE_CONF, 0);
        let prune = judge(&home).unwrap();
        std::fs::write(&home.home.local_conf, PRUNE_CONF.replace("additional_reviewer.reasoning=medium", "additional_reviewer.reasoning=low")).unwrap();
        let PmError::Reject(text) = write_reasoning_prune(&home.home, &prune).unwrap_err() else { panic!() };
        assert_eq!(text, "[중단] local.conf 가 판정 중에 바뀌었다 — 다시 실행한다");
        let spaced = prune_home(&PRUNE_CONF.replace("delegate.researcher.reasoning=high", "delegate.researcher.reasoning= high ").replace("ollama/glm-5.2:cloud", "ollama/ornith1.5:35b-a3b"), 0);
        assert!(judge(&spaced).unwrap().removed.is_empty());
    }
}

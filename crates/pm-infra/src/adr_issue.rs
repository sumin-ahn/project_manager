//! ADR 발행 (Python `app/adr_issue.py`).
//!
//! 번호 매기기, 개정 대상 ADR 찾기, 발행 계획(쓰기 없음)과 적용(새 ADR → 대상 back-ref → README 색인 → log 항목)을 둔다. Python 판과
//! 다른 곳(R5-02 설계 10장): 계획 단계의 경고 다섯(대상 없음, 머리말 없음, README 없음, 절 없음, 행 없음)이 쓰기 전 엔진 오류다(다른
//! 동작 1). 새 ADR 파일은 있는 파일을 덮어쓰지 않고(다른 동작 24), 대상 ADR·README 는 같은 폴더 임시 파일을 쓴 뒤 이름 바꾸기로
//! 권한을 이어 교체한다(다른 동작 23, 사용자에게 보임). 그 귀결 둘: Unix 에서는 읽기 전용 README·대상 ADR 도 rc 0 으로 바뀌고 권한이
//! 이어진다(Python 은 rc 1 부분 실패). 링크인 대상 ADR 은 링크 자리가 일반 파일로 바뀌고 링크가 가리키던 파일은 그대로다(Python 은
//! 링크 대상 파일을 고친다. 홈 밖 파일을 쓰지 않으려는 것). Windows 는 읽기 전용 대상으로의 이름 바꾸기가 거절되어(읽기 전용 무시
//! 깃발을 주지 않음) Python 과 같은 그 단계의 부분 실패(rc 1)다.

use crate::fs::{is_dir, is_file, read_text, rewrite_keep_mode, FsError};
use crate::fnmatch::glob_names;
use crate::log_store::append_log;
use crate::paths::display;
use crate::ticket_store::sorted_glob;
use pm_core::adr_rules::{
    adr_filename, adr_id, apply_lifecycle_backref, build_adr_file, build_decide_log_entry, insert_accepted_row,
    move_or_append_backref_row, AdrMeta, LifecycleVerb, ReadmeRuleError,
};
use pm_core::exit::{EngineError, PmError};
use pm_pycompat::pyfmt::py_repr_str_list;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 번호가 있는 ADR 파일(`[0-9]*.md`).
const NUMBERED_GLOB: &str = "[0-9]*.md";
/// 적용 단계 이름(차례대로).
const STEP_ADR: &str = "신규 ADR 파일";
const STEP_TARGETS: &str = "대상 back-ref";
const STEP_README: &str = "README 색인";
const STEP_LOG: &str = "log decide entry";
const STEPS: [&str; 4] = [STEP_ADR, STEP_TARGETS, STEP_README, STEP_LOG];
/// 수행 완료 단계가 없을 때 적는 값(Python `done or ['없음']`).
const NONE_DONE: &str = "없음";

/// `pm adr new` 의 입력(인자 검사를 지난 값).
#[derive(Debug, Clone, Default)]
pub struct AdrInput {
    pub title: String,
    pub slug: String,
    pub scope: String,
    pub author: String,
    pub status: String,
    pub amends: Vec<u64>,
    pub supersedes: Vec<u64>,
    pub refines: Vec<u64>,
    pub related: Vec<String>,
    pub tags: Vec<String>,
}

/// 발행 계획 — 쓸 파일 넷의 경로와 바이트.
#[derive(Debug, Clone)]
pub struct AdrPlan {
    pub number: u64,
    pub adr_path: PathBuf,
    pub adr_text: String,
    pub target_edits: Vec<(PathBuf, String)>,
    pub readme_text: String,
    pub log_entry: String,
}

/// 줄 머리의 ASCII 숫자.
fn leading_digits(name: &str) -> &str {
    let end = name.find(|c: char| !c.is_ascii_digit()).unwrap_or(name.len());
    &name[..end]
}

/// `next_adr_number(decisions_dir)` — `[0-9]*.md` 의 앞 숫자 최대 + 1. 폴더가 없으면 1. 번호가 `u64` 를 넘으면 엔진 오류다.
pub fn next_adr_number(decisions_dir: &Path) -> Result<u64, EngineError> {
    if !is_dir(decisions_dir)? {
        return Ok(1);
    }
    let mut highest: Option<u64> = None;
    for name in glob_names(decisions_dir, NUMBERED_GLOB)? {
        let digits = leading_digits(&name);
        let number = digits
            .parse::<u64>()
            .map_err(|_| EngineError::new("ValueError", format!("ADR 파일 번호를 읽을 수 없음: {}", display(&decisions_dir.join(&name)))))?;
        highest = Some(highest.map_or(number, |known| known.max(number)));
    }
    match highest {
        None => Ok(1),
        Some(number) => number
            .checked_add(1)
            .ok_or_else(|| EngineError::new("OverflowError", format!("다음 ADR 번호가 범위를 넘음: {number}"))),
    }
}

/// `_find_target_file(decisions_dir, num)` — `{num:04}-*.md` 가운데 이름 정렬 첫 파일.
pub fn find_target_file(decisions_dir: &Path, num: u64) -> Result<Option<PathBuf>, EngineError> {
    Ok(sorted_glob(decisions_dir, &format!("{num:04}-*.md"))?.into_iter().next())
}

fn verb_name(verb: LifecycleVerb) -> &'static str {
    match verb {
        LifecycleVerb::Amends => "amends",
        LifecycleVerb::Supersedes => "supersedes",
    }
}

fn readme_rule(error: ReadmeRuleError) -> EngineError {
    EngineError::new("ValueError", error.0)
}

/// 개정 동사와 대상 번호(amends 다음 supersedes).
fn lifecycle_targets(input: &AdrInput) -> impl Iterator<Item = (LifecycleVerb, u64)> + '_ {
    input
        .amends
        .iter()
        .map(|n| (LifecycleVerb::Amends, *n))
        .chain(input.supersedes.iter().map(|n| (LifecycleVerb::Supersedes, *n)))
}

/// `AdrIssuer.plan` — 쓰기 없이 계획한다. 대상 파일 없음·머리말 없음·README 없음·README 규칙 위반은 엔진 오류(다른 동작 1).
pub fn plan_adr(decisions_dir: &Path, readme: &Path, date: &str, input: &AdrInput) -> Result<AdrPlan, EngineError> {
    let number = next_adr_number(decisions_dir)?;
    let new_id = adr_id(number);
    let meta = AdrMeta {
        title: &input.title,
        scope: &input.scope,
        author: &input.author,
        date,
        status: &input.status,
        amends: &input.amends,
        supersedes: &input.supersedes,
        refines: &input.refines,
        related: &input.related,
        tags: &input.tags,
    };
    let adr_text = build_adr_file(number, &meta);
    let mut target_edits = Vec::new();
    for (verb, target) in lifecycle_targets(input) {
        let Some(path) = find_target_file(decisions_dir, target)? else {
            return Err(EngineError::new(
                "FileNotFoundError",
                format!("{} 대상 {} 파일을 decisions/ 에서 못 찾음 — 발행 중단", verb_name(verb), adr_id(target)),
            ));
        };
        let original = read_text(&path)?;
        let Some(edited) = apply_lifecycle_backref(&original, &new_id, verb) else {
            return Err(EngineError::new("ValueError", format!("{} frontmatter 파싱 실패 — 발행 중단", adr_id(target))));
        };
        target_edits.push((path, edited));
    }
    if !is_file(readme)? {
        return Err(EngineError::new("FileNotFoundError", format!("README({}) 부재 — 발행 중단", display(readme))));
    }
    let mut readme_text = insert_accepted_row(&read_text(readme)?, number, &input.slug, &input.title, date, &input.tags).map_err(readme_rule)?;
    for (verb, target) in lifecycle_targets(input) {
        readme_text = move_or_append_backref_row(&readme_text, target, &new_id, verb).map_err(readme_rule)?;
    }
    Ok(AdrPlan {
        number,
        adr_path: decisions_dir.join(adr_filename(number, &input.slug)),
        adr_text,
        target_edits,
        readme_text,
        log_entry: build_decide_log_entry(number, &input.title, date),
    })
}

/// 새 파일을 만들어 쓴다(있으면 `File exists`).
fn create_new(path: &Path, text: &str) -> Result<(), FsError> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|error| FsError::io(error, path))?;
    file.write_all(text.as_bytes()).map_err(|error| FsError::io(error, path))
}

/// 단계 하나를 돌린다. 실패 글은 Python `str(OSError)` 꼴이다.
fn run_step(step: &str, plan: &AdrPlan, readme: &Path, log_file: &Path) -> Result<(), String> {
    let fs_text = |error: FsError| error.to_string();
    match step {
        STEP_ADR => create_new(&plan.adr_path, &plan.adr_text).map_err(fs_text),
        STEP_TARGETS => {
            for (path, text) in &plan.target_edits {
                rewrite_keep_mode(path, text.as_bytes()).map_err(fs_text)?;
            }
            Ok(())
        }
        STEP_README => rewrite_keep_mode(readme, plan.readme_text.as_bytes()).map_err(fs_text),
        _ => append_log(log_file, &format!("\n{}", plan.log_entry)).map_err(|error| match error {
            PmError::Engine(engine) => engine.detail,
            PmError::Reject(text) => text,
        }),
    }
}

/// `AdrIssuer.apply` — decisions 폴더를 만들고 네 단계를 차례로. 단계가 실패하면 수행·미수행 단계를 적은 `RuntimeError` 다(앞 단계의
/// 파일은 바뀐 채, 실패 파일은 원래 바이트).
pub fn apply_adr(plan: &AdrPlan, decisions_dir: &Path, readme: &Path, log_file: &Path) -> Result<(), EngineError> {
    std::fs::create_dir_all(decisions_dir).map_err(|error| EngineError::from(FsError::io(error, decisions_dir)))?;
    for (index, step) in STEPS.iter().enumerate() {
        if let Err(cause) = run_step(step, plan, readme, log_file) {
            let done: Vec<&str> = if index == 0 { vec![NONE_DONE] } else { STEPS[..index].to_vec() };
            return Err(EngineError::new(
                "RuntimeError",
                format!(
                    "ADR 발행 부분 실패 — '{step}' 단계에서 중단({cause}). 수행 완료: {} · 미수행: {}. 미수행 단계를 손으로 마저 적용하라 \
(신규 ADR 파일은 가장 먼저 기록되므로 결정 본문은 보존됨).",
                    py_repr_str_list(&done),
                    py_repr_str_list(&STEPS[index..])
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_adr.py` 의 발행 시험(54·397~476행)과 다른 동작 1·24 의 단위 시험.
    use super::*;
    use crate::tempdir::TempDir;

    const README: &str = "# Decisions\n\n## Accepted (live)\n\n| # | Title | Date | Tags |\n|---|---|---|---|\n| [0061](0061-target.md) | 대상 | 2026-07-01 | x |\n\n\
## Amended (유효)\n\n| # | Title | amended_by | 무엇 |\n|---|---|---|---|\n\n## Superseded (대체됨)\n\n| # | Title | superseded_by | 무엇 |\n|---|---|---|---|\n";
    const TARGET: &str = "---\ntitle: 대상\nstatus: accepted\nscope: internal-process\n---\n\n# ADR-0061 — 대상\n";
    const LOG: &str = "# Log\n\n## [2026-07-01] fix | 앞 항목\n";

    struct Wiki {
        _dir: TempDir,
        decisions: PathBuf,
        log: PathBuf,
    }

    impl Wiki {
        fn new() -> Wiki {
            let dir = TempDir::new();
            let decisions = dir.path().join("decisions");
            std::fs::create_dir_all(&decisions).unwrap();
            std::fs::write(decisions.join("README.md"), README).unwrap();
            std::fs::write(decisions.join("0061-target.md"), TARGET).unwrap();
            std::fs::write(decisions.join("0007-old.md"), "---\nstatus: accepted\n---\n").unwrap();
            let log = dir.path().join("log").join("current.md");
            std::fs::create_dir_all(log.parent().unwrap()).unwrap();
            std::fs::write(&log, LOG).unwrap();
            Wiki { _dir: dir, decisions, log }
        }

        fn readme(&self) -> PathBuf {
            self.decisions.join("README.md")
        }

        fn input(&self, slug: &str, amends: &[u64]) -> AdrInput {
            AdrInput {
                title: "원자화 결정".into(),
                slug: slug.into(),
                scope: "internal-process".into(),
                author: "u/pm_1".into(),
                status: "accepted".into(),
                amends: amends.to_vec(),
                tags: vec!["v1.3.0".into(), "adr".into()],
                ..AdrInput::default()
            }
        }

        fn plan(&self, slug: &str, amends: &[u64]) -> Result<AdrPlan, EngineError> {
            plan_adr(&self.decisions, &self.readme(), "2026-07-19", &self.input(slug, amends))
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.decisions).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }

        fn snapshot(&self) -> (Vec<String>, String, String, String) {
            let read = |path: PathBuf| std::fs::read_to_string(path).unwrap();
            (self.names(), read(self.readme()), read(self.decisions.join("0061-target.md")), read(self.log.clone()))
        }
    }

    /// `test_next_adr_number` — 최대 + 1, README·`_template` 은 빠지고 폴더가 없으면 1, 다섯 자리도 읽는다.
    #[test]
    fn next_adr_number_scans_numbered_files() {
        let wiki = Wiki::new();
        std::fs::write(wiki.decisions.join("_template.md"), "").unwrap();
        assert_eq!(next_adr_number(&wiki.decisions).unwrap(), 62);
        assert_eq!(next_adr_number(&wiki.decisions.join("없음")).unwrap(), 1);
        std::fs::write(wiki.decisions.join("12345-big.md"), "").unwrap();
        assert_eq!(next_adr_number(&wiki.decisions).unwrap(), 12346);
        let empty = TempDir::new();
        assert_eq!(next_adr_number(empty.path()).unwrap(), 1);
    }

    /// 파일 이름 번호가 `u64` 를 넘으면 엔진 오류(빈 값·0 으로 넘어가지 않음).
    #[test]
    fn next_adr_number_overflow_is_engine_error() {
        let wiki = Wiki::new();
        std::fs::write(wiki.decisions.join("99999999999999999999999-x.md"), "").unwrap();
        let error = next_adr_number(&wiki.decisions).unwrap_err();
        assert_eq!(error.kind, "ValueError", "{error:?}");
    }

    /// `test_issue_new_adr_amending_target_end_to_end` — 새 파일·대상 back-ref·README 이동·log 덧붙임의 바이트.
    #[test]
    fn issue_new_adr_amending_target_end_to_end() {
        let wiki = Wiki::new();
        let plan = wiki.plan("atomize", &[61]).unwrap();
        assert_eq!(plan.number, 62);
        apply_adr(&plan, &wiki.decisions, &wiki.readme(), &wiki.log).unwrap();
        let new_text = std::fs::read_to_string(wiki.decisions.join("0062-atomize.md")).unwrap();
        assert_eq!(new_text, plan.adr_text);
        assert!(new_text.contains("amends: [ADR-0061]\nrelated: [ADR-0061]\n") && new_text.contains("# ADR-0062 — 원자화 결정"));
        assert_eq!(
            std::fs::read_to_string(wiki.decisions.join("0061-target.md")).unwrap(),
            "---\ntitle: 대상\nstatus: amended\namended_by: [ADR-0062]\nscope: internal-process\n---\n\n# ADR-0061 — 대상\n"
        );
        let readme = std::fs::read_to_string(wiki.readme()).unwrap();
        assert!(readme.contains("|---|---|---|---|\n| [0062](0062-atomize.md) | 원자화 결정 | 2026-07-19 | v1.3.0, adr |\n\n## Amended"), "{readme}");
        assert!(readme.contains("|---|---|---|---|\n| [0061](0061-target.md) | 대상 | [[ADR-0062]] | <개정 요약 — PM 서술> |\n\n## Superseded"), "{readme}");
        assert_eq!(
            std::fs::read_to_string(&wiki.log).unwrap(),
            format!("{LOG}\n## [2026-07-19] decide | [[ADR-0062]] — 원자화 결정\n\n- <!-- PM: 결정 요약·발단·사용자 승인·메타 서술 -->\n")
        );
    }

    /// `test_issue_is_lint_clean_against_board_adr_lifecycle` — 발행 뒤 decisions 의 머리말이 ADR 수명 판정에 걸리지 않는다.
    #[test]
    fn issue_is_lint_clean_against_board_adr_lifecycle() {
        let wiki = Wiki::new();
        let lifecycle = |wiki: &Wiki| {
            let adrs: Vec<(String, pm_pycompat::pyyaml::Value)> = sorted_glob(&wiki.decisions, NUMBERED_GLOB)
                .unwrap()
                .iter()
                .map(|path| {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    (pm_core::wiki_lint::adr_id_from_file_name(&name), crate::ticket_store::load_ticket(path).unwrap().0)
                })
                .collect();
            pm_core::wiki_lint::adr_lifecycle_findings(&adrs)
        };
        assert!(lifecycle(&wiki).is_empty());
        let plan = wiki.plan("amend-it", &[61]).unwrap();
        apply_adr(&plan, &wiki.decisions, &wiki.readme(), &wiki.log).unwrap();
        assert!(lifecycle(&wiki).is_empty(), "{:?}", lifecycle(&wiki));
    }

    /// `test_dry_run_writes_nothing` — 계획만 하면 파일이 그대로다.
    #[test]
    fn plan_writes_nothing() {
        let wiki = Wiki::new();
        let before = wiki.snapshot();
        assert_eq!(wiki.plan("noop", &[61]).unwrap().number, 62);
        assert_eq!(wiki.snapshot(), before);
    }

    /// `test_apply_partial_failure_reports_done_and_remaining` 바꿔 옮김 — README 교체 임시 이름 자리에 폴더를 두어 셋째 단계가 실패한다.
    /// 새 ADR 과 대상은 바뀐 채, README 와 log 는 원래 바이트다.
    #[test]
    fn apply_partial_failure_reports_done_and_remaining() {
        let wiki = Wiki::new();
        let before = wiki.snapshot();
        let plan = wiki.plan("partial", &[61]).unwrap();
        let blocker = wiki.decisions.join(format!(".README.md.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocker).unwrap();
        std::fs::write(blocker.join("x"), "").unwrap();
        let error = apply_adr(&plan, &wiki.decisions, &wiki.readme(), &wiki.log).unwrap_err();
        assert_eq!(error.kind, "RuntimeError");
        assert!(error.detail.starts_with("ADR 발행 부분 실패 — 'README 색인' 단계에서 중단("), "{}", error.detail);
        assert!(
            error.detail.contains(". 수행 완료: ['신규 ADR 파일', '대상 back-ref'] · 미수행: ['README 색인', 'log decide entry']. 미수행 단계를 손으로"),
            "{}",
            error.detail
        );
        assert!(wiki.decisions.join("0062-partial.md").exists());
        let after = wiki.snapshot();
        assert_eq!((after.1, after.3), (before.1, before.3));
        assert_ne!(after.2, before.2);
    }

    /// 다른 동작 1 — 대상 파일 없음·머리말 없음·README 없음·README 행 없음은 계획 단계 오류(쓰기 0).
    #[test]
    fn plan_blocks_before_writes() {
        let wiki = Wiki::new();
        let before = wiki.snapshot();
        let missing = wiki.plan("x", &[99]).unwrap_err();
        assert_eq!((missing.kind.as_str(), missing.detail.as_str()), ("FileNotFoundError", "amends 대상 ADR-0099 파일을 decisions/ 에서 못 찾음 — 발행 중단"));
        std::fs::write(wiki.decisions.join("0050-nofm.md"), "# 머리말 없음\n").unwrap();
        let nofm = wiki.plan("x", &[50]).unwrap_err();
        assert_eq!((nofm.kind.as_str(), nofm.detail.as_str()), ("ValueError", "ADR-0050 frontmatter 파싱 실패 — 발행 중단"));
        let norow = wiki.plan("x", &[7]).unwrap_err();
        assert_eq!(norow.detail, "README Accepted 표에서 ADR-0007 행을 못 찾음 — 발행 중단");
        std::fs::remove_file(wiki.readme()).unwrap();
        let noreadme = wiki.plan("x", &[]).unwrap_err();
        assert_eq!(noreadme.detail, format!("README({}) 부재 — 발행 중단", display(&wiki.readme())));
        let (names, ..) = before;
        let mut now = wiki.names();
        now.retain(|name| name != "0050-nofm.md");
        let mut expected = names;
        expected.retain(|name| name != "README.md");
        assert_eq!(now, expected);
    }

    /// 다른 동작 24 — 같은 이름의 새 ADR 파일이 있으면 첫 단계에서 멈추고 덮어쓰지 않는다.
    #[test]
    fn apply_does_not_overwrite_existing_new_adr() {
        let wiki = Wiki::new();
        let plan = wiki.plan("dup", &[]).unwrap();
        std::fs::write(&plan.adr_path, "남의 것\n").unwrap();
        let error = apply_adr(&plan, &wiki.decisions, &wiki.readme(), &wiki.log).unwrap_err();
        assert!(error.detail.contains("'신규 ADR 파일' 단계에서 중단(") && error.detail.contains("수행 완료: ['없음'] · 미수행: ['신규 ADR 파일', '대상 back-ref', 'README 색인', 'log decide entry']"), "{}", error.detail);
        assert_eq!(std::fs::read_to_string(&plan.adr_path).unwrap(), "남의 것\n");
        assert_eq!(std::fs::read_to_string(wiki.readme()).unwrap(), README);
    }
}

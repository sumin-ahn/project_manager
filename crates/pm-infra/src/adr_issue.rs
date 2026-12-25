//! ADR 발행 (Python `app/adr_issue.py`).
//!
//! 번호 매기기, 개정 대상 ADR 찾기, 발행 편집(새 ADR, 대상의 back-ref, README 색인, log 항목)을 둔다. 파일은 올린 뒤에 바뀐다. 원격이
//! 앞서면 편집을 다시 짜므로 번호도 다시 매긴다. Python 판과 다른 곳(R5-02 설계 10장): 대상 없음, 머리말 없음, README 없음, 절 없음,
//! 행 없음은 쓰기 전 엔진 오류다(다른 동작 1).

use crate::fs::{is_dir, is_file};
use crate::fnmatch::glob_names;
use crate::log_store::append_entry;
use crate::paths::display;
use crate::record_push::Edits;
use crate::ticket_store::sorted_glob;
use pm_core::adr_rules::{
    adr_filename, adr_id, apply_lifecycle_backref, build_adr_file, insert_accepted_row,
    move_or_append_backref_row, AdrMeta, LifecycleVerb, ReadmeRuleError,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::log_entries::build_log_entry;
use std::path::{Path, PathBuf};

/// 번호가 있는 ADR 파일(`[0-9]*.md`).
const NUMBERED_GLOB: &str = "[0-9]*.md";
/// `pm adr new` 의 입력(인자 검사를 지난 값).
#[derive(Debug, Clone, Default)]
pub struct AdrInput {
    pub title: String,
    pub summary: String,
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

/// 편집에 넣은 발행. 번호, 새 ADR, back-ref 를 적은 대상, log 항목.
#[derive(Debug, Clone)]
pub struct AdrPlan {
    pub number: u64,
    pub adr_path: PathBuf,
    pub adr_text: String,
    pub targets: Vec<PathBuf>,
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
            .map_err(|_| EngineError::new("값 오류", format!("ADR 파일 번호를 읽을 수 없음: {}", display(&decisions_dir.join(&name)))))?;
        highest = Some(highest.map_or(number, |known| known.max(number)));
    }
    match highest {
        None => Ok(1),
        Some(number) => number
            .checked_add(1)
            .ok_or_else(|| EngineError::new("범위 초과", format!("다음 ADR 번호가 범위를 넘음: {number}"))),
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
    EngineError::new("값 오류", error.0)
}

/// 개정 동사와 대상 번호(amends 다음 supersedes).
fn lifecycle_targets(input: &AdrInput) -> impl Iterator<Item = (LifecycleVerb, u64)> + '_ {
    input
        .amends
        .iter()
        .map(|n| (LifecycleVerb::Amends, *n))
        .chain(input.supersedes.iter().map(|n| (LifecycleVerb::Supersedes, *n)))
}

/// `AdrIssuer.plan` — 발행을 편집에 넣는다. 대상 파일 없음·머리말 없음·README 없음·README 규칙 위반은 엔진 오류(다른 동작 1).
pub fn plan_adr(
    edits: &mut Edits,
    decisions_dir: &Path,
    readme: &Path,
    log_file: &Path,
    date: &str,
    input: &AdrInput,
) -> Result<AdrPlan, PmError> {
    let number = next_adr_number(decisions_dir)?;
    let new_id = adr_id(number);
    let meta = AdrMeta {
        title: &input.title,
        summary: &input.summary,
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
    let mut targets = Vec::new();
    for (verb, target) in lifecycle_targets(input) {
        let Some(path) = find_target_file(decisions_dir, target)? else {
            return Err(EngineError::new(
                "OS 오류",
                format!("{} 대상 {} 파일을 decisions/ 에서 못 찾음 — 발행 중단", verb_name(verb), adr_id(target)),
            )
            .into());
        };
        let original = edits.read_text(&path)?.unwrap_or_default();
        let Some(edited) = apply_lifecycle_backref(&original, &new_id, verb) else {
            return Err(EngineError::new("값 오류", format!("{} frontmatter 파싱 실패 — 발행 중단", adr_id(target))).into());
        };
        edits.write_text(&path, &edited)?;
        if !targets.contains(&path) {
            targets.push(path);
        }
    }
    if !is_file(readme).map_err(EngineError::from)? {
        return Err(EngineError::new("OS 오류", format!("README({}) 부재 — 발행 중단", display(readme))).into());
    }
    let mut readme_text = insert_accepted_row(&edits.read_text(readme)?.unwrap_or_default(), number, &input.slug, &input.title, date, &input.tags).map_err(readme_rule)?;
    for (verb, target) in lifecycle_targets(input) {
        readme_text = move_or_append_backref_row(&readme_text, target, &new_id, verb, &input.summary).map_err(readme_rule)?;
    }
    edits.write_text(readme, &readme_text)?;
    let adr_path = decisions_dir.join(adr_filename(number, &input.slug));
    edits.write_text(&adr_path, &adr_text)?;
    let log_entry = build_log_entry("decide", None, &format!("[[{new_id}]] — {}", input.title), &input.summary, date);
    append_entry(edits, log_file, &log_entry)?;
    Ok(AdrPlan { number, adr_path, adr_text, targets, log_entry })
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
                summary: "한 번에 쓴다".into(),
                slug: slug.into(),
                scope: "internal-process".into(),
                author: "u/pm_1".into(),
                status: "accepted".into(),
                amends: amends.to_vec(),
                tags: vec!["v1.3.0".into(), "adr".into()],
                ..AdrInput::default()
            }
        }

        fn planned(&self, slug: &str, amends: &[u64]) -> Result<(AdrPlan, Edits), EngineError> {
            let mut edits = Edits::in_repo(self._dir.path());
            match plan_adr(&mut edits, &self.decisions, &self.readme(), &self.log, "2026-07-19", &self.input(slug, amends)) {
                Ok(plan) => Ok((plan, edits)),
                Err(PmError::Engine(error)) => Err(error),
                Err(error) => panic!("{error:?}"),
            }
        }

        fn plan(&self, slug: &str, amends: &[u64]) -> Result<AdrPlan, EngineError> {
            self.planned(slug, amends).map(|(plan, _)| plan)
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
        assert_eq!(error.kind, "값 오류", "{error:?}");
    }

    /// `test_issue_new_adr_amending_target_end_to_end` — 새 파일·대상 back-ref·README 이동·log 덧붙임의 바이트.
    #[test]
    fn issue_new_adr_amending_target_end_to_end() {
        let wiki = Wiki::new();
        let (plan, edits) = wiki.planned("atomize", &[61]).unwrap();
        assert_eq!(plan.number, 62);
        edits.write_files().unwrap();
        let new_text = std::fs::read_to_string(wiki.decisions.join("0062-atomize.md")).unwrap();
        assert_eq!(new_text, plan.adr_text);
        assert!(new_text.contains("amends: [ADR-0061]\nrelated: [ADR-0061]\n") && new_text.contains("# ADR-0062 — 원자화 결정"));
        assert_eq!(
            std::fs::read_to_string(wiki.decisions.join("0061-target.md")).unwrap(),
            "---\ntitle: 대상\nstatus: amended\namended_by: [ADR-0062]\nscope: internal-process\n---\n\n# ADR-0061 — 대상\n"
        );
        let readme = std::fs::read_to_string(wiki.readme()).unwrap();
        assert!(readme.contains("|---|---|---|---|\n| [0062](0062-atomize.md) | 원자화 결정 | 2026-07-19 | v1.3.0, adr |\n\n## Amended"), "{readme}");
        assert!(readme.contains("|---|---|---|---|\n| [0061](0061-target.md) | 대상 | [[ADR-0062]] | 한 번에 쓴다 |\n\n## Superseded"), "{readme}");
        assert_eq!(
            std::fs::read_to_string(&wiki.log).unwrap(),
            format!("{LOG}\n## [2026-07-19] decide | [[ADR-0062]] — 원자화 결정\n\n한 번에 쓴다\n")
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
        let (_, edits) = wiki.planned("amend-it", &[61]).unwrap();
        edits.write_files().unwrap();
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

    /// 다른 동작 1 — 대상 파일 없음·머리말 없음·README 없음·README 행 없음은 계획 단계 오류(쓰기 0).
    #[test]
    fn plan_blocks_before_writes() {
        let wiki = Wiki::new();
        let before = wiki.snapshot();
        let missing = wiki.plan("x", &[99]).unwrap_err();
        assert_eq!((missing.kind.as_str(), missing.detail.as_str()), ("OS 오류", "amends 대상 ADR-0099 파일을 decisions/ 에서 못 찾음 — 발행 중단"));
        std::fs::write(wiki.decisions.join("0050-nofm.md"), "# 머리말 없음\n").unwrap();
        let nofm = wiki.plan("x", &[50]).unwrap_err();
        assert_eq!((nofm.kind.as_str(), nofm.detail.as_str()), ("값 오류", "ADR-0050 frontmatter 파싱 실패 — 발행 중단"));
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
}

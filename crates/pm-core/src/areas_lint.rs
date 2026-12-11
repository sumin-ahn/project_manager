//! repo 등록부(areas.md) lint 의 글 (Python `app/areas_lint.py`): 미등록 안내, repo 중복 행, `merge=union` 선언 누락.

use crate::areas_rules::row_get;
use crate::lint_report::LintFinding;
use crate::ticket_access::AreaRow;
use std::collections::BTreeMap;

pub const KIND_UNREGISTERED: &str = "areas-repo-unregistered";
pub const KIND_DUPLICATE_REPO: &str = "areas-duplicate-repo";
pub const KIND_MERGE_UNION: &str = "areas-merge-union";
/// 미등록 안내의 라벨(파일 이름 고정).
pub const UNREGISTERED_LABEL: &str = "areas.md";

/// 등록 0 구성(옛 clone) 이관 안내.
pub const AREAS_REPO_UNREGISTERED_NOTICE: &str = "areas.md 에 이 clone 의 repo 행이 없다(등록 0 = 옛 구성) — `board.py init` 을 한 번 다시 실행하면 repo 행이 등록된다(`--prefix <카테고리> --area <설명>` 을 주면 그 카테고리로, 안 주면 빈 prefix 칼럼 = 무prefix `T-NNNN` 로). per-clone local.conf 의 `session=`/`prefix=` 는 더 이상 읽지 않는다 — 세션은 슬롯 대여 기록, prefix 는 areas.md 가 단일 진실이다.";

/// 미등록 안내 한 건.
pub fn unregistered_finding() -> LintFinding {
    LintFinding::new(UNREGISTERED_LABEL, KIND_UNREGISTERED, AREAS_REPO_UNREGISTERED_NOTICE)
}

/// `lint_areas_duplicate_repo` — 비지 않은 `repo` 칸 값마다 행 수를 세어 글 정렬 순서로 둘 이상인 것(`areas_rel` 은 areas.md 의
/// 홈 기준 표시).
pub fn duplicate_repo_findings(rows: &[AreaRow], areas_rel: &str) -> Vec<LintFinding> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for row in rows {
        if let Some(repo) = row_get(row, "repo").filter(|repo| !repo.is_empty()) {
            *counts.entry(repo).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(repo, count)| {
            LintFinding::new(
                repo,
                KIND_DUPLICATE_REPO,
                format!(
                    "areas.md 에 repo 행이 {count}개 — first-match 로 조용히 굳는다(어느 행이 이기는지 merge 순서에 달림). 한 행만 남기고 수동 정리하라 ({areas_rel}). 정리 전엔 `pm-config repo protected {repo} …` 같은 셀 변경이 거부된다."
                ),
            )
        })
        .collect()
}

/// 분리 구성(board 자체 git)의 고치는 법 — `attrs_rel` 은 board 뿌리 `.gitattributes` 의 홈 기준 표시.
pub fn separated_fix(attrs_rel: &str) -> String {
    format!("`{attrs_rel}` 에 `areas.md merge=union` 을 추가하라 — 다음 board mutation(claim/new/complete 등)이 자동 보강해 그 commit 으로 함께 push 한다.")
}

/// 인라인 구성의 고치는 법 — `attrs_rel` 은 루트 `.gitattributes` 의 홈 기준 표시.
pub fn inline_fix(attrs_rel: &str) -> String {
    format!("`{attrs_rel}` 에 `.project_manager/areas.md merge=union` 을 추가하라(inline 구성의 선언 위치).")
}

/// `merge=union` 이 유효하지 않다는 한 건.
pub fn merge_union_finding(areas_rel: &str, fix: &str) -> LintFinding {
    LintFinding::new(
        areas_rel,
        KIND_MERGE_UNION,
        format!("areas.md 에 merge=union 이 유효하지 않다 — 동시 등록(다른 clone 의 행 append)이 merge 에서 충돌하거나 한쪽 행을 잃는다. {fix}"),
    )
}

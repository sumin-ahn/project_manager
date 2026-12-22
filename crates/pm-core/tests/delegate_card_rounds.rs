//! 출하 위임 카드(`pm-dev-delegate`)가 엔진의 묶음 라운드 순번표를 싣는가 (Python
//! `tests/test_template_scaffold_parity.py::test_shipped_delegate_card_carries_engine_round_ordinals` 옮김).
//!
//! 출하 원본 카드 둘(뿌리 원본, Codex 판이 따로 갖는 카드)마다 묶음 단계 표 절, 엔진 수열(기본 예산)의 `NN-역할` 표기 전부와 그 처음 나오는 순서, 수열 밖 순번 표기 0,
//! 폐지된 부분 재설계 서술 0 을 본다. 카드는 읽기만 한다.

use pm_core::cluster_rules::new_cluster_fm;
use pm_core::delegate_rounds::cluster_round_sequence;
use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// 출하 카드의 원본(저장소 뿌리 기준). claude·opencode 판의 카드와 명령은 뿌리 카드로 만든다.
const CARDS: [&str; 2] = [".claude/skills/pm-dev-delegate/SKILL.md", "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md"];
const CLUSTER_STAGE_HEADING: &str = "## 클러스터 단계 표";
const RETIRED_REPLAN_PHRASE: &str = "쌍을 뒤에 붙인다";
const ROUND_LABEL_PATTERN: &str = r"\b(\d{2})-(architect|developer|code-reviewer)\b";

/// 엔진이 정한 묶음 라운드 순번표(`01-architect` …).
fn round_ordinal_labels() -> Vec<String> {
    let record = new_cluster_fm("C-round-labels", &[], None, None, None);
    let sequence = cluster_round_sequence(record.get("budget"), "C-round-labels").expect("기본 예산");
    assert!(!sequence.is_empty(), "엔진 라운드 수열이 비었다");
    sequence.iter().enumerate().map(|(index, role)| format!("{:02}-{role}", index + 1)).collect()
}

/// 카드 글의 문제 목록(빈 목록이면 통과).
fn card_problems(text: &str, labels: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if !text.contains(CLUSTER_STAGE_HEADING) {
        problems.push("묶음 단계 표 절이 없음".to_string());
    }
    let missing: Vec<&String> = labels.iter().filter(|label| !text.contains(label.as_str())).collect();
    if !missing.is_empty() {
        problems.push(format!("라운드 순번표가 엔진 값과 어긋남 (누락 {missing:?})"));
    } else {
        let positions: Vec<usize> = labels.iter().map(|label| text.find(label.as_str()).expect("있는 표기")).collect();
        if !positions.windows(2).all(|pair| pair[0] <= pair[1]) {
            problems.push(format!("라운드 순번이 엔진 수열 순서와 다름 {positions:?}"));
        }
    }
    let pattern = Regex::new(ROUND_LABEL_PATTERN).expect("순번 표기 정규식");
    let known: BTreeSet<&str> = labels.iter().map(String::as_str).collect();
    let extra: BTreeSet<String> = pattern
        .captures_iter(text)
        .map(|captures| format!("{}-{}", &captures[1], &captures[2]))
        .filter(|label| !known.contains(label.as_str()))
        .collect();
    if !extra.is_empty() {
        problems.push(format!("엔진 예산 밖 라운드 표기 {extra:?}"));
    }
    if text.contains(RETIRED_REPLAN_PHRASE) {
        problems.push("폐지된 부분 재설계 서술이 남아 있음".to_string());
    }
    problems
}

#[test]
fn shipped_delegate_cards_list_engine_round_ordinals() {
    let labels = round_ordinal_labels();
    assert_eq!(labels, ["01-architect", "02-developer", "03-code-reviewer", "04-developer"]);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for card in CARDS {
        let text = fs::read_to_string(root.join(card)).unwrap_or_else(|error| panic!("{card}: {error}"));
        assert_eq!(card_problems(&text, &labels), Vec::<String>::new(), "{card}");
    }
    // 검사의 민감도: 표기 하나를 지우거나 수열 밖 표기를 더하면 문제가 된다.
    let sample = format!("{CLUSTER_STAGE_HEADING}\n{}\n", labels.join(" "));
    assert!(card_problems(&sample, &labels).is_empty());
    assert!(!card_problems(&sample.replace("03-code-reviewer", ""), &labels).is_empty());
    assert!(!card_problems(&format!("{sample}05-developer\n"), &labels).is_empty());
}

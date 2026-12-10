//! 출하 위임 카드(`pm-dev-delegate`)가 엔진의 묶음 라운드 순번표를 싣는가 (Python
//! `tests/test_template_scaffold_parity.py::test_shipped_delegate_card_carries_engine_round_ordinals` 옮김).
//!
//! 템플릿 셋의 카드마다 묶음 단계 표 절, 엔진 수열(기본 예산)의 `NN-역할` 표기 전부와 그 처음 나오는 순서, 수열 밖 순번 표기 0,
//! 폐지된 부분 재설계 서술 0 을 본다. 카드는 읽기만 한다.

use pm_core::cluster_rules::new_cluster_fm;
use pm_core::delegate_rounds::cluster_round_sequence;
use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// `install_rules.HARNESS_TEMPLATE_DIRS` 의 템플릿 폴더(정렬 순서).
const TEMPLATE_NAMES: [&str; 3] = ["claude_code", "codex", "opencode"];
const CARD_STEM: &str = "pm-dev-delegate";
const CLUSTER_STAGE_HEADING: &str = "## 클러스터 단계 표";
const RETIRED_REPLAN_PHRASE: &str = "쌍을 뒤에 붙인다";
const ROUND_LABEL_PATTERN: &str = r"\b(\d{2})-(architect|developer|code-reviewer)\b";

fn templates_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates")
}

/// 그 템플릿에 깔리는 카드 전부(`*/skills/<stem>/SKILL.md` 와 `*/command/<stem>.md`).
fn shipped_cards(name: &str) -> Vec<PathBuf> {
    let root = templates_root().join(name);
    let mut adapters: Vec<PathBuf> = fs::read_dir(&root).expect("템플릿 폴더").map(|entry| entry.expect("폴더 항목").path()).collect();
    adapters.sort();
    let skills = adapters.iter().map(|dir| dir.join("skills").join(CARD_STEM).join("SKILL.md")).filter(|path| path.is_file());
    let commands = adapters.iter().map(|dir| dir.join("command").join(format!("{CARD_STEM}.md"))).filter(|path| path.is_file());
    skills.chain(commands).collect()
}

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
    for name in TEMPLATE_NAMES {
        let cards = shipped_cards(name);
        assert!(!cards.is_empty(), "{name}: {CARD_STEM} 카드 0 — 출하 누락");
        for card in cards {
            let text = fs::read_to_string(&card).expect("카드 글");
            let problems = card_problems(&text, &labels);
            assert!(problems.is_empty(), "{}: {problems:?}", card.display());
        }
    }
    // 검사의 민감도: 표기 하나를 지우거나 수열 밖 표기를 더하면 문제가 된다.
    let sample = format!("{CLUSTER_STAGE_HEADING}\n{}\n", labels.join(" "));
    assert!(card_problems(&sample, &labels).is_empty());
    assert!(!card_problems(&sample.replace("03-code-reviewer", ""), &labels).is_empty());
    assert!(!card_problems(&format!("{sample}05-developer\n"), &labels).is_empty());
}

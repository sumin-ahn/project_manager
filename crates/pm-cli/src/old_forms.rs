//! 없앴거나 꼴을 바꾼 명령을 옛 꼴로 부른 것. 대신 칠 명령을 그대로 보인다.

use crate::fix_cmd::given as option_text;
use pm_core::prefix_rules::NO_PREFIX_LABEL;
use pm_core::shell_command::skip_root_options;
use pm_core::ticket_rules::{is_valid_ticket_id, DISPOSITION_KINDS, DISPOSITION_MERGED};
use std::ffi::OsString;

/// 대신 칠 명령의 글. 옛 꼴이 아니면 None.
pub(crate) fn instead(argv: &[OsString]) -> Option<String> {
    let words: Vec<String> = argv.iter().map(|word| word.to_string_lossy().into_owned()).collect();
    let (group, rest) = skip_root_options(words.get(1..)?)?.1.split_first()?;
    if group == "adr" && rest.first().is_some_and(|name| name == "contradiction-lint") {
        return Some("`pm adr contradiction-lint` 는 없앴다. 바뀐 결정을 적은 문서는 `pm adr new` 와 `pm adr edit` 가 `--amends`, `--supersedes` 의 결과에 보인다".to_string());
    }
    if group != "board" || rest.iter().any(|word| word == "--help" || word == "-h") {
        return None;
    }
    let (name, given) = rest.split_first()?;
    let plain: Vec<&str> = given.iter().map(String::as_str).filter(|word| !word.starts_with('-')).collect();
    let ticket = plain.first().copied().unwrap_or("<티켓>");
    match name.as_str() {
        "tier" => Some(format!("`pm board tier` 는 없앴다. 난이도 바꾸기: `pm board edit {ticket} --tier {}`", plain.get(1).copied().unwrap_or("<난이도>"))),
        "tier-signals" => Some(format!("`pm board tier-signals` 는 없앴다. 고칠 파일 보기: `pm board show {ticket}`")),
        "discard" => discard(given),
        "prefix" => prefix(given),
        _ => None,
    }
}

/// 1.x 의 `discard <티켓> <merged|dropped> --reason … [--task …]`.
fn discard(given: &[String]) -> Option<String> {
    let (mut ids, mut words, mut reason, mut into, mut has_task) = (Vec::new(), Vec::new(), None, None, false);
    let mut at = given.iter();
    while let Some(word) = at.next() {
        match word.split_once('=').map_or((word.as_str(), None), |(option, value)| (option, Some(value.to_string()))) {
            ("--reason", value) => reason = value.or_else(|| at.next().cloned()),
            ("--into", value) => into = value.or_else(|| at.next().cloned()),
            ("--task", value) => {
                has_task = true;
                value.or_else(|| at.next().cloned());
            }
            (option, _) if option.starts_with('-') => {}
            _ if is_valid_ticket_id(word) => ids.push(word.as_str()),
            _ => words.push(word.as_str()),
        }
    }
    if words.is_empty() && !has_task {
        return None;
    }
    let why = match words.iter().find(|word| !DISPOSITION_KINDS.contains(word)) {
        // 번호를 잘못 적은 것은 해석기가 말한다.
        Some(_) => return None,
        None => match words.first() {
            Some(word) => format!("{word} 는 티켓 번호가 아니다. 합친 것이면 `--into <티켓>`, 아니면 그 낱말을 뺀다"),
            None => "`pm board discard` 는 `--task` 를 받지 않는다".to_string(),
        },
    };
    let into = into.or_else(|| words.contains(&DISPOSITION_MERGED).then(|| "<이어받은 티켓>".to_string()));
    let into = into.map(|into| format!(" --into {into}")).unwrap_or_default();
    let ids = if ids.is_empty() { "<티켓>".to_string() } else { ids.join(" ") };
    let reason = reason.map_or(" --reason '<까닭>'".to_string(), |reason| option_text("--reason", &reason));
    Some(format!("{why}.\n대신: `pm board discard {ids}{into}{reason}`"))
}

/// 1.x 의 `prefix strip`, `merge`, `delete`. `rename` 이 셋을 모두 한다.
fn prefix(given: &[String]) -> Option<String> {
    let (action, given) = given.split_first()?;
    let (mut names, mut into) = (Vec::new(), None);
    let mut at = given.iter();
    while let Some(word) = at.next() {
        match word.split_once('=').map_or((word.as_str(), None), |(option, value)| (option, Some(value.to_string()))) {
            ("--into", value) => into = value.or_else(|| at.next().cloned()),
            ("--user-ack", None) => {
                at.next();
            }
            (option, _) if option.starts_with('-') => {}
            _ => names.push(word.as_str()),
        }
    }
    let into = match action.as_str() {
        "strip" | "delete" => NO_PREFIX_LABEL.to_string(),
        "merge" => into.unwrap_or_else(|| "<받는 프리픽스>".to_string()),
        _ => return None,
    };
    let names = if names.is_empty() { vec!["<프리픽스>"] } else { names };
    let lines: Vec<String> = names.iter().map(|name| format!("`pm board prefix rename {name} {into}`")).collect();
    Some(format!("`pm board prefix {action}` 명령은 없앴다. 대신: {}", lines.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_forms_show_the_line_to_type() {
        let said = |line: &[&str]| instead(&std::iter::once("pm").chain(line.iter().copied()).map(OsString::from).collect::<Vec<_>>());
        for (line, expected) in [
            (&["board", "tier", "T-0001", "hard"][..], "`pm board edit T-0001 --tier hard`"),
            (&["adr", "contradiction-lint", "--new-adr", "3"], "`pm adr edit` 가 `--amends`"),
            (&["--home", "/x", "board", "tier"], "`pm board edit <티켓> --tier <난이도>`"),
            (&["board", "tier-signals", "T-0001"], "`pm board show T-0001`"),
            (&["board", "discard", "T-0001", "dropped", "--reason", "필요 없음", "--task", "main"], "`pm board discard T-0001 --reason '필요 없음'`"),
            (&["board", "discard", "T-0001", "merged", "--reason=x"], "`pm board discard T-0001 --into <이어받은 티켓> --reason x`"),
            (&["board", "discard", "T-0001", "--reason", "x", "--task", "main"], "`pm board discard T-0001 --reason x`"),
            (&["board", "prefix", "strip", "pay", "--dry-run"], "`pm board prefix rename pay none`"),
            (&["board", "prefix", "delete", "pay"], "`pm board prefix rename pay none`"),
            (&["board", "prefix", "merge", "a", "b", "--into", "c", "--user-ack", "c"], "`pm board prefix rename a c`, `pm board prefix rename b c`"),
        ] {
            let shown = said(line).unwrap_or_else(|| panic!("{line:?}"));
            assert!(shown.contains(expected), "{line:?}: {shown}");
        }
        // 까닭의 낱말은 옛 꼴로 읽지 않는다. 도움말과 잘못 적은 번호는 해석기의 몫이다.
        for line in [&["board", "discard", "T-0001", "--reason", "dropped"][..], &["board", "discard", "T1", "--reason", "x"], &["board", "tier", "--help"], &["board", "prefix", "rename", "a", "b"], &["log", "tail"], &[]] {
            assert_eq!(said(line), None, "{line:?}");
        }
    }
}

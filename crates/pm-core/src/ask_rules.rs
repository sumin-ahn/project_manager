//! `areas.md` 의 `ask` 칸 — 사용자의 확인이 필요한 명령과 파일 (ADR-0117).

use crate::platform::Os;

/// 칸의 항목을 나누는 글자.
const SEPARATOR: char = ';';
const NONE: &str = "none";
const FILE_PREFIX: &str = "file:";
/// 아무 글.
const ANY: char = '*';
/// `release` 칸의 명령이 판을 내는 하위 명령과, 내지 않고 보기만 하는 선택지.
const PUBLISH: &str = "publish";
const CHECK: &str = "--check";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskRule {
    Command(String),
    File(String),
}

/// 칸을 읽는다. `none` 과 빈 칸은 빈 목록이다. Err 는 틀린 항목과 까닭이다.
pub fn parse_ask(cell: &str) -> Result<Vec<AskRule>, String> {
    if cell.trim().is_empty() || cell.trim() == NONE {
        return Ok(Vec::new());
    }
    cell.split(SEPARATOR)
        .map(|item| {
            let item = item.trim();
            if item.is_empty() || item == NONE {
                return Err(format!("`{cell}`: 빈 항목이나 {NONE} 을 다른 항목과 함께 적지 않는다"));
            }
            let Some(path) = item.strip_prefix(FILE_PREFIX) else {
                let first = item.split_whitespace().next().unwrap_or_default();
                return if first.chars().all(|letter| letter == ANY) { Err(format!("`{item}`: 명령의 이름으로 시작한다")) } else { Ok(AskRule::Command(item.to_string())) };
            };
            let path = path.trim().replace('\\', "/");
            let path = path.trim_end_matches('/');
            if path.is_empty() || path.starts_with(['/', '~']) || path.contains([':', ANY]) || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(format!("`{item}`: 저장소 뿌리에서의 경로를 `{ANY}` 없이 적는다. 폴더를 적으면 그 아래가 모두 든다(예: {FILE_PREFIX}deploy)"));
            }
            Ok(AskRule::File(path.to_string()))
        })
        .collect()
}

/// 실행 파일의 이름만. 경로와 `.exe` 를 떼고, Windows 에서는 대소문자를 가리지 않는다.
fn program(word: &str, os: Os) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.len().checked_sub(4).filter(|at| name.is_char_boundary(*at) && name[*at..].eq_ignore_ascii_case(".exe")).map_or(name, |at| &name[..at]);
    if os == Os::Windows { name.to_lowercase() } else { name.to_string() }
}

fn matches_glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split(ANY);
    let Some(mut rest) = text.strip_prefix(parts.next().unwrap_or_default()) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for part in parts {
        let Some(at) = rest.find(part) else { return false };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// 도는 명령 하나가 걸리는가. 뒤에 낱말이 더 있어도 걸린다. `release` 는 `release` 칸의 명령이고, 판을 내는 부름이면 칸에 적지 않아도 걸린다.
pub fn command_asks(rules: &[AskRule], release: Option<&str>, argv: &[String], os: Os) -> bool {
    let normal = |mut words: Vec<String>| {
        if let Some(first) = words.first_mut() {
            *first = program(first, os);
        }
        words
    };
    let run = normal(argv.to_vec());
    let of = |text: &str| normal(text.split_whitespace().map(str::to_string).collect());
    let text = run.join(" ");
    let named = rules.iter().any(|rule| {
        let AskRule::Command(command) = rule else { return false };
        let pattern = of(command).join(" ");
        matches_glob(&pattern, &text) || matches_glob(&format!("{pattern} {ANY}"), &text)
    });
    let publishes = release.map(of).is_some_and(|mut words| {
        words.push(PUBLISH.to_string());
        words.len() > 1 && run.starts_with(&words) && !run.iter().any(|word| word == CHECK)
    });
    named || publishes
}

/// 걸리는 파일. 같은 경로이거나 그 아래다. Windows 에서는 대소문자가 다른 이름도 같은 파일이다.
pub fn asked_files(rules: &[AskRule], files: &[String], os: Os) -> Vec<String> {
    let fold = |path: &str| if os == Os::Windows { path.to_lowercase() } else { path.to_string() };
    let asked = |file: &str| {
        rules.iter().any(|rule| match rule {
            AskRule::File(path) => fold(file).strip_prefix(&fold(path)).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
            AskRule::Command(_) => false,
        })
    };
    files.iter().filter(|file| asked(file)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn a_cell_is_read_or_refused_with_the_item() {
        assert_eq!(parse_ask(" none "), Ok(Vec::new()));
        assert_eq!(parse_ask(""), Ok(Vec::new()));
        assert_eq!(parse_ask("gh release *; file:deploy\\prod/"), Ok(vec![AskRule::Command("gh release *".into()), AskRule::File("deploy/prod".into())]));
        for (cell, named) in [("gh a;;b", "gh a;;b"), ("none; gh a", "none"), ("gh a; file:../x", "file:../x"), ("file:/etc", "file:/etc"), ("file:src/core/**", "file:src/core/**"), ("file:*.sql", "file:*.sql"), ("file:C:\\x", "file:C:"), ("file:", "file:"), ("* x", "* x")] {
            let problem = parse_ask(cell).unwrap_err();
            assert!(problem.contains(named), "{cell}: {problem}");
        }
    }

    #[test]
    fn commands_are_matched_by_name_and_words() {
        let rules = parse_ask("gh release delete; terraform apply; npm publish * --tag latest").unwrap();
        let release = Some("cargo run -p rel --");
        for asked in ["gh release delete v1", "/usr/bin/gh release delete", "GH.exe release delete v1", "terraform apply -auto-approve", "npm publish x --tag latest", "cargo run -p rel -- publish v1"] {
            let os = if asked.contains("exe") { Os::Windows } else { Os::Other };
            assert!(command_asks(&rules, release, &words(asked), os), "{asked}");
        }
        for free in ["gh release view v1", "gh release deleted", "terraform plan", "cargo run -p rel -- publish v1 --check", "cargo run -p rel -- plan", "echo gh release delete", "npm publish x"] {
            assert!(!command_asks(&rules, release, &words(free), Os::Other), "{free}");
        }
        assert!(!command_asks(&[], None, &words("publish x"), Os::Other));
    }

    #[test]
    fn files_are_matched_at_or_under_the_path() {
        let rules = parse_ask("file:deploy").unwrap();
        let files = words("deploy deploy/a.yml deployed.txt x/deploy Deploy/b.yml");
        assert_eq!(asked_files(&rules, &files, Os::Other), ["deploy", "deploy/a.yml"]);
        assert_eq!(asked_files(&rules, &files, Os::Windows), ["deploy", "deploy/a.yml", "Deploy/b.yml"]);
    }
}

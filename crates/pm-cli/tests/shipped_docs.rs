//! 출하 글과 문서 면의 명령 표기 시험(T-1175, 9단계 R9-08).
//!
//! 검사 글은 실행 파일에 넣은 출하 파일(`pm_infra::shipped::files()` 의 UTF-8 글)과 저장소 뿌리의 `README.md`, `ADOPT.md`, `docs/*.md`,
//! 템플릿 README 셋(출하하지 않는 설명서)이다. `CHANGELOG.md`(기록)는 뺀다. Python→`pm` 대응은 `pm_core::bridge_rules`(대응표 한 곳)만 읽는다.
//! 시험은 Python 해석기를 실행하지 않는다.
//!
//! 구성: 1 Python 표기 0, 2 문서의 `pm` 명령이 명령 나무에 있음, 3 스킬은 둘·손 git·시험 방법의 자리, 4·6 문구 표(`WORDING`, 넘겨받은 Python 문구 시험을 한 곳으로),
//! 5 구조 시험(카드 머리말·하네스 설정·위키 뼈대 등). 실행 줄은 `pm <명령>` 꼴이다.

use pm_core::bridge_rules::rewrite_line;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 검사 글 하나 — 키(출하 파일은 뿌리 기준 `/` 경로, 뿌리 문서는 뿌리 상대 경로)와 개행을 LF 로 바꾼 글.
struct Doc {
    key: String,
    text: String,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn docs() -> &'static [Doc] {
    static DOCS: OnceLock<Vec<Doc>> = OnceLock::new();
    DOCS.get_or_init(|| {
        let mut docs: Vec<Doc> = pm_infra::shipped::files()
            .filter(|file| file.is_text())
            .map(|file| Doc { key: file.key.to_string(), text: file.text().unwrap() })
            .collect();
        let root = repo_root();
        let mut names: Vec<String> = vec!["README.md".into(), "ADOPT.md".into()];
        let mut doc_files: Vec<String> = std::fs::read_dir(root.join("docs"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".md"))
            .map(|name| format!("docs/{name}"))
            .collect();
        doc_files.sort();
        names.extend(doc_files);
        names.extend(["claude_code", "codex", "opencode", "agy"].map(|name| format!("templates/{name}/README.md")));
        for name in names {
            let text = std::fs::read_to_string(root.join(&name)).unwrap_or_else(|error| panic!("{name}: {error}"));
            docs.push(Doc { key: name, text: text.replace("\r\n", "\n") });
        }
        docs
    })
}

fn doc(key: &str) -> &'static str {
    if let Some(found) = docs().iter().find(|doc| doc.key == key) {
        return &found.text;
    }
    // 출하 목록 밖의 저장소 파일(뿌리 `CLAUDE.md` 등)은 표기 검사 밖이지만 문구 표는 읽는다.
    static READMES: OnceLock<std::sync::Mutex<Vec<(String, &'static str)>>> = OnceLock::new();
    let mut cache = READMES.get_or_init(Default::default).lock().unwrap();
    if let Some((_, text)) = cache.iter().find(|(name, _)| name == key) {
        return text;
    }
    let text = std::fs::read_to_string(repo_root().join(key)).unwrap_or_else(|error| panic!("{key}: {error}")).replace("\r\n", "\n");
    let leaked: &'static str = Box::leak(text.into_boxed_str());
    cache.push((key.to_string(), leaked));
    leaked
}

/// `*` 하나를 허용하는 키 거르개. `*` 는 `/` 를 포함해 무엇이든 받는다.
fn glob_capture(pattern: &str, key: &str) -> Option<String> {
    match pattern.split_once('*') {
        None => (pattern == key).then(String::new),
        Some((head, tail)) => {
            (key.len() >= head.len() + tail.len() && key.starts_with(head) && key.ends_with(tail)).then(|| key[head.len()..key.len() - tail.len()].to_string())
        }
    }
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 1. 출하 글의 Python 표기 0

/// 지운 도구 이름 — 지금 명령은 `pm <하위 명령>` 이다.
const RETIRED_TOOLS: [&str; 9] = ["pm_bootstrap", "pm_config", "pm_delegate", "pm_handoff", "pm_import", "pm_log", "pm_update", "ticket_finish", "worktree_pool"];

/// 출하 문서에만 쓰는 낱말 검사(대응표 `mark` 말고 Python 요구·해석기 안내). 정규식 없이 글자로 본다.
fn doc_only_mark(line: &str) -> Option<&'static str> {
    let lower = line.to_lowercase();
    let words = |text: &str| -> Vec<String> { text.split(|c: char| !c.is_alphanumeric() && c != '_').map(str::to_string).collect() };
    if lower.contains("python") {
        return Some("python");
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0].trim_matches(|c: char| !c.is_alphanumeric()) == "py" && pair[1].starts_with("-3") {
            return Some("py -3");
        }
        let head = pair[0].trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if (head == "pip" || head == "pip3") && pair[1].trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("install") {
            return Some("pip install");
        }
    }
    if line.contains("`py`") || line.contains("py 런처") {
        return Some("py 런처");
    }
    if lower.contains("requirements.txt") || lower.contains("requirements-dev.txt") {
        return Some("requirements");
    }
    if words(&lower).iter().any(|word| word == "pyyaml") {
        return Some("PyYAML");
    }
    if words(line).iter().any(|word| word == "tomllib") {
        return Some("tomllib");
    }
    if ["pm-config", "pm-import", "pm-init"].iter().any(|name| line.contains(name)) || line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| RETIRED_TOOLS.contains(&word)) {
        return Some("지운 명령 이름");
    }
    if line.contains("__pycache__") || line.contains(".py[cod]") {
        return Some("pycache");
    }
    if line.contains("venv/") || line.contains("venv\\") {
        return Some("venv");
    }
    None
}

/// 다른 티켓 몫이라 이 시험이 아직 잡지 않는 키(키 또는 `*` 하나 거르개, 받는 티켓). 받는 티켓은 고칠 때 자기 행을 지운다.
const PENDING: &[(&str, &str)] = &[
    // 1.x 가 남긴 파일을 가리는 줄 — 넘어온 홈의 다른 PC 가 옛 엔진 폴더를 지울 때까지 둔다.
    (".project_manager/.gitignore", "v2.1.0 1.x 넘어오기 지움"),
    ("templates/*/.project_manager/.gitignore", "v2.1.0 1.x 넘어오기 지움"),
    ("templates/claude_code/.claude/.gitignore", "v2.1.0 1.x 넘어오기 지움"),
];

fn pending_row(key: &str) -> Option<usize> {
    PENDING.iter().position(|(pattern, _)| glob_capture(pattern, key).is_some())
}

/// 줄 하나의 Python 표기 갈래. 없으면 None.
fn notation_problem(line: &str) -> Option<String> {
    let rewritten = rewrite_line(line);
    if rewritten.text != line {
        return Some(format!("pm 표기로 바꿀 줄: {}", line.trim()));
    }
    if rewritten.notice {
        return Some(format!("Python 표지가 남은 줄: {}", line.trim()));
    }
    doc_only_mark(line).map(|mark| format!("문서 전용 낱말({mark}): {}", line.trim()))
}

#[test]
fn shipped_text_has_no_python_notation() {
    let mut failures = Vec::new();
    let mut pending_hits = vec![0usize; PENDING.len()];
    for doc in docs() {
        for (index, line) in doc.text.lines().enumerate() {
            let Some(problem) = notation_problem(line) else { continue };
            match pending_row(&doc.key) {
                Some(row) => pending_hits[row] += 1,
                None => failures.push(format!("{}:{}: {problem}", doc.key, index + 1)),
            }
        }
    }
    for (row, hits) in pending_hits.iter().enumerate() {
        if *hits == 0 {
            failures.push(format!("예외 행을 지운다: {} ({})", PENDING[row].0, PENDING[row].1));
        }
    }
    assert!(failures.is_empty(), "{} 곳:\n{}", failures.len(), failures.join("\n"));
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 2. 문서의 pm 명령이 실제 명령 나무에 있다

/// 실행 줄 조각 — (줄 번호, 글).
fn execution_segments(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut segments = Vec::new();
    let mut in_block = false;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim_start().starts_with("```") {
            in_block = !in_block;
            index += 1;
            continue;
        }
        if in_block {
            let start = index;
            let mut joined = line.trim().to_string();
            while joined.ends_with('\\') && index + 1 < lines.len() {
                joined.pop();
                index += 1;
                joined.push(' ');
                joined.push_str(lines[index].trim());
            }
            segments.push((start + 1, joined));
        } else {
            let mut pieces = line.split('`');
            pieces.next();
            for (count, piece) in pieces.enumerate() {
                if count % 2 == 0 && !piece.is_empty() {
                    segments.push((index + 1, piece.to_string()));
                }
            }
        }
        index += 1;
    }
    segments
}

/// 시작 낱말이면 (넘기는 하위 명령 낱말) 을 돌려준다. 맨 `pm` 은 `bare_ok`(줄의 첫 낱말) 일 때만 시작 낱말이다.
fn start_word(token: &str, bare_ok: bool) -> Option<Vec<&'static str>> {
    let token = token.trim_matches(|c| c == '"' || c == '\'' || c == '(' || c == ')');
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    match base {
        "pm" | "pm.exe" if bare_ok && token == base => Some(Vec::new()),
        _ => None,
    }
}

fn is_terminator(token: &str) -> bool {
    matches!(token, "|" | "||" | "&&" | ";" | ">" | ">>" | "2>&1" | "&") || token.starts_with('#') || token.starts_with('>')
}

fn is_placeholder(token: &str) -> bool {
    token.contains('<') || token.contains('{') || token.contains('…') || token.contains("...") || token.contains('$')
}

fn subcommand_shaped(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase()) && word.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 시작 낱말 뒤 낱말들을 명령 나무에서 따라간다. 어긋나면 사유.
fn walk_command(root: &clap::Command, facade: &[&str], tokens: &[&str]) -> Result<(), String> {
    let mut command = root;
    let mut path = vec!["pm".to_string()];
    for name in facade {
        command = command.find_subcommand(name).ok_or_else(|| format!("없는 하위 명령 {name}"))?;
        path.push((*name).to_string());
    }
    let mut index = 0;
    let mut in_placeholder = false;
    while index < tokens.len() {
        let raw = tokens[index];
        if raw == "..." || raw == "…" {
            break;
        }
        // 공백이 든 자리표시(`<작업 worktree 절대경로>`)는 닫는 낱말까지 건너뛴다.
        if in_placeholder || (raw.contains('<') && !raw.contains('>')) {
            in_placeholder = !raw.contains('>');
            index += 1;
            continue;
        }
        let token = tokens[index].trim_matches(|c| c == '[' || c == ']' || c == ',' || c == '.' || c == ':' || c == ')' || c == '"' || c == '\'');
        index += 1;
        if token.is_empty() {
            continue;
        }
        if is_terminator(token) || tokens[index - 1].ends_with(';') {
            break;
        }
        if token == "--home" && path.len() == 1 {
            index += 1;
            continue;
        }
        if let Some(long) = token.strip_prefix("--") {
            let (name, has_value) = match long.split_once('=') {
                Some((name, _)) => (name, true),
                None => (long, false),
            };
            // 한글 조사가 붙은 옵션(`--check의`)은 옵션 글자까지만 읽는다.
            let name = name.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '<' || c == '>' || c == '{' || c == '}' || c == '$')).next().unwrap_or(name);
            if name.is_empty() {
                break;
            }
            if is_placeholder(name) {
                continue;
            }
            if matches!(name, "help" | "version") {
                continue;
            }
            let arg = command.get_arguments().find(|arg| arg.get_long() == Some(name)).or_else(|| root.get_arguments().find(|arg| arg.get_long() == Some(name)));
            let Some(arg) = arg else { return Err(format!("없는 옵션 --{name} ({})", path.join(" "))) };
            let opens_placeholder = tokens.get(index).is_some_and(|next| next.contains('<') && !next.contains('>'));
            if arg.get_action().takes_values() && !has_value && !opens_placeholder {
                index += 1;
            }
            continue;
        }
        if token.starts_with('-') {
            continue;
        }
        if command.get_subcommands().next().is_none() {
            continue;
        }
        if is_placeholder(token) {
            break;
        }
        if token.contains('|') {
            for alternative in token.split('|') {
                if command.find_subcommand(alternative).is_none() {
                    return Err(format!("없는 하위 명령 {alternative} ({})", path.join(" ")));
                }
            }
            break;
        }
        if !subcommand_shaped(token) {
            break;
        }
        command = command.find_subcommand(token).ok_or_else(|| format!("없는 하위 명령 {token} ({})", path.join(" ")))?;
        path.push(token.to_string());
    }
    Ok(())
}

/// 문서 글에서 명령 문제를 모은다(`<키>:<줄 번호>: 사유`).
pub(crate) fn command_problems(key: &str, text: &str, root: &clap::Command) -> Vec<String> {
    let mut problems = Vec::new();
    for (line_no, segment) in execution_segments(text) {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
            for (position, token) in tokens.iter().enumerate() {
            let Some(facade) = start_word(token, position == 0 || (position == 1 && tokens[0] == "$")) else { continue };
            if let Err(reason) = walk_command(root, &facade, &tokens[position + 1..]) {
                problems.push(format!("{key}:{line_no}: {reason}: {segment}"));
            }
            break;
        }
    }
    problems
}

#[test]
fn documented_pm_commands_exist() {
    let root = pm_cli::cli::command();
    let mut problems = Vec::new();
    for doc in docs().iter().filter(|doc| (doc.key.ends_with(".md") || doc.key.ends_with(".toml")) && pending_row(&doc.key).is_none()) {
        problems.extend(command_problems(&doc.key, &doc.text, &root));
    }
    assert!(problems.is_empty(), "{} 곳:\n{}", problems.len(), problems.join("\n"));
}

/// 1.x 이전 코드(`bridge*`) 밖의 제품 소스 — (저장소 상대 경로, 글). `src` 바로 아래에서는 `lib.rs` 가 이름을 적은 파일만 빌드에 든다.
fn product_sources() -> Vec<(String, String)> {
    let root = repo_root();
    let built = |path: &Path| {
        let library = path.with_file_name("lib.rs");
        !library.is_file() || std::fs::read_to_string(library).unwrap().contains(&format!("mod {};", path.file_stem().unwrap().to_string_lossy()))
    };
    let mut folders: Vec<PathBuf> = ["pm-core", "pm-infra", "pm-cli", "pm-pycompat"].iter().map(|name| root.join("crates").join(name).join("src")).collect();
    let mut sources = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") && !path.file_name().unwrap().to_string_lossy().starts_with("bridge") && (path.ends_with("lib.rs") || path.ends_with("main.rs") || built(&path)) {
                sources.push((path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    assert!(sources.len() > 100, "제품 소스를 찾지 못했다: {}", sources.len());
    sources
}

/// 옛 상태 파일의 이름은 1.x 이전 코드(`bridge*`) 밖의 제품 코드와 `engine.manifest` 에 없다.
#[test]
fn the_old_state_file_is_only_known_to_the_1x_bridge() {
    const NAME: &str = "pm_state";
    let mut found: Vec<String> = product_sources().into_iter().filter(|(_, text)| text.contains(NAME)).map(|(path, _)| path).collect();
    found.extend(docs().iter().filter(|doc| doc.key.ends_with("engine.manifest") && doc.text.contains(NAME)).map(|doc| doc.key.clone()));
    assert!(found.is_empty(), "{found:?}");
}

/// 명령 확인 자체가 어긋난 글을 잡는지(없는 하위 명령·없는 옵션) 보이는 자리. 맞는 글은 통과한다.
#[test]
fn command_check_names_missing_subcommands_and_options() {
    let root = pm_cli::cli::command();
    assert!(command_problems("t.md", "`pm board prefix merge|rename --dry-run`\n", &root).is_empty());
    assert!(command_problems("t.md", "`pm --home x hook codex features`\n", &root).is_empty());
    assert_eq!(command_problems("t.md", "`pm board lsit`\n", &root).len(), 1);
    assert_eq!(command_problems("t.md", "```bash\npm finish --cluster C-x --reconcile-integrated\n```\n", &root).len(), 1);
    assert!(command_problems("t.md", "```bash\npm board list\n```\n", &root).is_empty());
    assert_eq!(command_problems("t.md", "`pm import --new x --upstream u`\n", &root).len(), 1);
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 3. 스킬은 둘, 손 git 과 시험 방법의 자리

/// 글 안의 `<머리말><이름>` 참조(머리말은 `/` 나 `$`). 앞 글자가 경로 글자면 경로라서 뺀다.
fn skill_refs(text: &str, sigil: char) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let chars: Vec<char> = text.chars().collect();
    for (at, ch) in chars.iter().enumerate() {
        if *ch != sigil {
            continue;
        }
        let before = at.checked_sub(1).map(|index| chars[index]);
        if before.is_some_and(|c| !(c.is_whitespace() || matches!(c, '`' | '(' | '[' | '"' | '\'' | '*' | '|'))) {
            continue;
        }
        let rest: String = chars[at + 1..].iter().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || **c == '-').collect();
        let rest = rest.trim_end_matches('-').to_string();
        let tail = chars.get(at + 1 + rest.len()).copied();
        if (rest.starts_with("pm-") || rest.starts_with("spike-")) && !tail.is_some_and(|c| c == '.' || c == '_') {
            found.insert(rest);
        }
    }
    found
}

/// 스킬과 명령은 입구 `pm` 과 `pm-qa` 둘이고, 출하 글, 공개 글, 제품 소스가 다른 스킬을 부르라고 하지 않는다.
#[test]
fn only_the_entry_and_qa_skills_are_shipped_or_named() {
    const TREES: [(&str, &str); 6] = [
        (".claude/skills/", "/SKILL.md"),
        ("templates/claude_code/.claude/skills/", "/SKILL.md"),
        ("templates/opencode/.claude/skills/", "/SKILL.md"),
        ("templates/codex/.agents/skills/", "/SKILL.md"),
        ("templates/agy/.agents/skills/", "/SKILL.md"),
        ("templates/opencode/.opencode/command/", ".md"),
    ];
    for (tree, tail) in TREES {
        let files: Vec<&str> = pm_infra::shipped::files().filter_map(|file| file.key.strip_prefix(tree)).collect();
        assert_eq!(files, [format!("pm-qa{tail}"), format!("pm{tail}")], "{tree}");
    }
    let named = |text: &str| skill_refs(text, '/').into_iter().chain(skill_refs(text, '$')).filter(|name| name != "pm-qa").collect::<Vec<_>>();
    assert_eq!(named("`/pm-bootstrap` 과 $spike-new 를 부른다"), ["pm-bootstrap", "spike-new"]);
    assert_eq!(named("`/pm bootstrap --task main`, work/pm-x, pm-desktop, /pm-qa"), Vec::<String>::new());
    let mut problems: Vec<String> = docs().iter().flat_map(|doc| named(&doc.text).into_iter().map(|name| format!("{}: {name}", doc.key))).collect();
    problems.extend(named(doc("CLAUDE.md")).into_iter().map(|name| format!("CLAUDE.md: {name}")));
    for (path, text) in product_sources() {
        problems.extend(named(&text).into_iter().map(|name| format!("{path}: {name}")));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// 글의 코드 조각 가운데 이 세션이 칠 수 없는 git.
fn writing_git(text: &str) -> Vec<String> {
    let writes = |segment: &str| {
        let mut words = segment.split_whitespace().peekable();
        if words.next() != Some("git") {
            return false;
        }
        while words.next_if_eq(&"-C").is_some() {
            words.next();
        }
        let Some(verb) = words.next() else { return false };
        pm_core::git_policy::hand_git(verb, &words.map(str::to_string).collect::<Vec<_>>()).is_some()
    };
    execution_segments(text).into_iter().filter(|(_, segment)| writes(segment)).map(|(line, segment)| format!("{line}: {segment}")).collect()
}

/// 출하 글과 공개 글은 손으로 칠 git 쓰기 명령을 싣지 않는다. 쓰기는 `pm` 명령이 한다.
#[test]
fn no_document_tells_to_type_a_writing_git() {
    assert_eq!(writing_git("`git commit -m x` 뒤에 `git -C a push`\n```bash\ngit add -A\n```\n").len(), 3);
    assert_eq!(writing_git("`git status` 와 `git log -3`, git commit 이라는 말\n"), Vec::<String>::new());
    let problems: Vec<String> = docs().iter().filter(|doc| doc.key.ends_with(".md")).flat_map(|doc| writing_git(&doc.text).into_iter().map(|found| format!("{}:{found}", doc.key))).collect();
    assert!(problems.is_empty(), "{} 곳:\n{}", problems.len(), problems.join("\n"));
}

/// 시험하는 법은 `testing.md` 에만 적는다.
#[test]
fn test_methods_live_only_in_the_testing_document() {
    let methods = |text: &str| ["PM_QA_", "qa.live.cmd", "regression run", "live-test record", "pytest"].into_iter().filter(|word| text.contains(word)).collect::<Vec<_>>();
    assert_eq!(methods("`pm config apply --set \"qa.live.cmd=<명령>\"`"), ["qa.live.cmd"]);
    let laid = docs().iter().filter(|doc| pm_infra::shipped::file(&doc.key).is_some());
    let (testing, others): (Vec<&Doc>, Vec<&Doc>) = laid.partition(|doc| doc.key.ends_with("/wiki/testing.md"));
    assert!(testing.len() == 5 && testing.iter().all(|doc| methods(&doc.text).contains(&"PM_QA_")), "{}", testing.len());
    let problems: Vec<String> = others.iter().flat_map(|doc| methods(&doc.text).into_iter().map(|word| format!("{}: {word}", doc.key))).collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 4. 문구 표

/// 문구 표의 한 행. `files` 는 키(`*` 하나, `+` 로 이은 키는 글을 이어 붙임), `from` 은 옮긴 Python 시험.
struct Row {
    files: &'static [&'static str],
    has: &'static [&'static str],
    lacks: &'static [&'static str],
    from: &'static [&'static str],
}

/// 행의 파일 표기를 (표시 키, 이은 글) 목록으로 푼다. 0개이면 빈 목록.
fn row_texts(pattern: &str) -> Vec<(String, String)> {
    let parts: Vec<&str> = pattern.split('+').collect();
    let first_star = parts.iter().position(|part| part.contains('*'));
    let mut out = Vec::new();
    match first_star {
        None => {
            let joined: Vec<&str> = parts.iter().map(|part| doc(part)).collect();
            out.push((pattern.to_string(), collapse(&joined.join("\n"))));
        }
        Some(which) => {
            for candidate in docs() {
                let Some(capture) = glob_capture(parts[which], &candidate.key) else { continue };
                let keys: Vec<String> = parts.iter().map(|part| part.replace('*', &capture)).collect();
                let joined: Vec<&str> = keys.iter().map(|key| doc(key)).collect();
                out.push((keys.join("+"), collapse(&joined.join("\n"))));
            }
        }
    }
    out
}

fn wording_failures(rows: &[Row]) -> Vec<String> {
    let mut failures = Vec::new();
    for (number, row) in rows.iter().enumerate() {
        for pattern in row.files {
            let texts = row_texts(pattern);
            if texts.is_empty() {
                failures.push(format!("행 {number}({}): 파일이 없다: {pattern}", row.from.join(",")));
            }
            for (key, text) in texts {
                for needle in row.has {
                    if !text.contains(&collapse(needle)) {
                        failures.push(format!("행 {number}({}): {key} 에 없다: {needle}", row.from.join(",")));
                    }
                }
                for needle in row.lacks {
                    if text.contains(&collapse(needle)) {
                        failures.push(format!("행 {number}({}): {key} 에 있다: {needle}", row.from.join(",")));
                    }
                }
            }
        }
    }
    failures
}

#[test]
fn shipped_wording_rows_hold() {
    let failures = wording_failures(WORDING);
    assert!(failures.is_empty(), "{} 곳:\n{}", failures.len(), failures.join("\n"));
}

/// 문구 표가 빈 글·없는 문구·금지 문구를 잡는지 보이는 자리.
#[test]
fn wording_check_reports_missing_and_forbidden_phrases() {
    const PROBE: &[Row] = &[Row { files: &["README.md"], has: &["이 문구는 어느 문서에도 없다 zz-probe"], lacks: &["PM 운영 프레임워크"], from: &[] }];
    assert_eq!(wording_failures(PROBE).len(), 2);
    const MISSING_FILE: &[Row] = &[Row { files: &["docs/no-such-file-*.md"], has: &[], lacks: &[], from: &[] }];
    assert_eq!(wording_failures(MISSING_FILE).len(), 1);
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 5. 구조 시험

use pm_pycompat::pyjson::{loads as json_loads, JValue};
use pm_pycompat::pyyaml::{safe_load as yaml_load, Value as YamlValue};

/// 키가 `prefix` 로 시작하고 `suffix` 로 끝나는 검사 글.
fn docs_with(prefix: &str, suffix: &str) -> Vec<&'static Doc> {
    docs().iter().filter(|doc| doc.key.starts_with(prefix) && doc.key.ends_with(suffix)).collect()
}

/// 머리말(`---` 두 줄 사이)을 YAML 로 읽는다. 없거나 깨지면 panic.
fn yaml_front_matter(key: &str, text: &str) -> YamlValue {
    assert!(text.starts_with("---\n"), "{key}: 머리말이 `---` 로 시작하지 않는다");
    let end = text[4..].find("\n---\n").unwrap_or_else(|| panic!("{key}: 머리말 닫는 줄이 없다")) + 4;
    yaml_load(&text[4..end]).unwrap_or_else(|error| panic!("{key}: 머리말 해석 실패: {error:?}"))
}

fn json_string<'a>(value: &'a JValue, key: &str) -> &'a str {
    value.get(key).and_then(JValue::as_str).unwrap_or_else(|| panic!("{key} 가 글이 아니다"))
}

const AGENT_NAMES: [&str; 5] = ["architect", "code-reviewer", "developer", "developer-hard", "researcher"];

/// 서브에이전트 카드(Claude 두 트리와 OpenCode 한 트리)의 머리말과 researcher 의 도구 경계.
#[test]
fn claude_and_opencode_agent_cards_keep_front_matter_and_researcher_tools() {
    for tree in [".claude/agents/", "templates/claude_code/.claude/agents/", "templates/opencode/.opencode/agents/"] {
        for name in AGENT_NAMES {
            let key = format!("{tree}{name}.md");
            let front = yaml_front_matter(&key, doc(&key));
            // OpenCode 카드는 이름이 파일 이름이고 도구 칸 대신 permission 을 쓴다.
            let fields: &[&str] = if tree.contains("opencode") { &["description"] } else { &["name", "description", "tools"] };
            for field in fields {
                assert!(front.get(field).is_some_and(YamlValue::truthy), "{key}: 머리말 {field} 가 없거나 비었다");
            }
        }
    }
    for tree in [".claude/agents/", "templates/claude_code/.claude/agents/"] {
        let key = format!("{tree}researcher.md");
        let front = yaml_front_matter(&key, doc(&key));
        let tools: BTreeSet<String> = front.get("tools").and_then(YamlValue::as_str).unwrap().split(',').map(|tool| tool.trim().to_string()).collect();
        for forbidden in ["Write", "Bash"] {
            assert!(!tools.contains(forbidden), "{key}: researcher 가 {forbidden} 를 가진다 {tools:?}");
        }
        for required in ["Read", "Glob", "Grep", "Edit"] {
            assert!(tools.contains(required), "{key}: researcher tools 에 {required} 가 없다 {tools:?}");
        }
    }
}

/// Codex 카드: 파일 집합, 필수 칸, 이름 = 파일 이름, 공통 코어 참조, 렌더 토큰 칸, 쓰기 sandbox.
#[test]
fn codex_agent_cards_keep_the_toml_contract() {
    doc("templates/codex/AGENTS.md");
    let keys: Vec<String> = docs_with("templates/codex/.codex/agents/", ".toml").iter().map(|doc| doc.key.clone()).collect();
    let stems: BTreeSet<&str> = keys.iter().map(|key| key.rsplit('/').next().unwrap().trim_end_matches(".toml")).collect();
    assert_eq!(stems, AGENT_NAMES.iter().copied().collect::<BTreeSet<_>>(), "Codex 카드 집합(pm.toml 은 없다): {keys:?}");
    for key in &keys {
        let stem = key.rsplit('/').next().unwrap().trim_end_matches(".toml");
        let data = pm_pycompat::pytomllib::loads(doc(key)).unwrap_or_else(|error| panic!("{key}: TOML 해석 실패: {error:?}"));
        for field in ["name", "description", "developer_instructions"] {
            assert!(data.get(field).and_then(JValue::as_str).is_some_and(|text| !text.trim().is_empty()), "{key}: {field} 가 없거나 비었다");
        }
        assert_eq!(json_string(&data, "name"), stem, "{key}: name 과 파일 이름이 다르다");
        assert!(json_string(&data, "developer_instructions").contains("AGENTS.md"), "{key}: 공통 코어 AGENTS.md 를 참조하지 않는다");
        assert_eq!(json_string(&data, "sandbox_mode"), "workspace-write", "{key}");
        let suffix = stem.to_uppercase().replace('-', "_");
        assert_eq!(json_string(&data, "model"), format!("{{{{DELEGATE_MODEL_{suffix}}}}}"), "{key}: model 이 렌더 토큰이 아니다");
        assert_eq!(json_string(&data, "model_reasoning_effort"), format!("{{{{DELEGATE_REASONING_{suffix}}}}}"), "{key}");
    }
}

/// 보호 영역을 적는 자리는 저장소의 `ask` 칸 하나다. 채택자의 문서 양식에는 자리가 없고, PM 의 기준이 그 칸을 가리킨다.
#[test]
fn protected_files_have_one_place() {
    for template in ["agy", "claude_code", "codex", "opencode"] {
        let text = doc(&format!("templates/{template}/.project_manager/wiki/pm_role.local.md"));
        assert!(!text.contains("보호 영역") && !text.contains("PROTECTED_PATHS"), "{template}");
        assert!(text.contains("{{USER_GATE_ITEMS}}"), "{template}");
    }
    assert!(doc(".project_manager/wiki/pm_role.md").lines().any(|line| line.contains("보호 영역") && line.contains("`pm config verify <저장소>`")));
}

/// 렌더 범위의 어댑터 폴더(에이전트·스킬)는 각각 파일이 있고 자유 서술 렌더 토큰이 없다.
#[test]
fn render_scoped_adapters_carry_no_free_form_tokens() {
    const DIRS: [&str; 8] = [
        ".claude/agents/", ".claude/skills/", "templates/claude_code/.claude/agents/", "templates/claude_code/.claude/skills/",
        "templates/opencode/.opencode/agents/", "templates/opencode/.claude/skills/", "templates/codex/.codex/agents/", "templates/codex/.agents/skills/",
    ];
    for dir in DIRS {
        let files: Vec<&Doc> = docs().iter().filter(|doc| doc.key.starts_with(dir)).collect();
        assert!(!files.is_empty(), "{dir}: 렌더 범위 폴더에 파일이 없다");
        for file in files {
            for token in pm_core::install_rules::FREE_FORM_TOKENS {
                assert!(!file.text.contains(token), "{}: 자유 서술 토큰 {token}", file.key);
            }
        }
    }
}

/// 하네스 설정 파일: Codex config.toml 키와 egress 경계, hooks.json 엄격 JSON, Claude settings.json 의 치환 토큰·절대 경로 0.
#[test]
fn harness_settings_parse_and_stay_portable() {
    let config = pm_pycompat::pytomllib::loads(doc("templates/codex/.codex/config.toml")).unwrap();
    let JValue::Obj(entries) = &config else { panic!("config.toml 이 표가 아니다") };
    let allowed = ["model_context_window", "model_auto_compact_token_limit", "sandbox_mode", "approval_policy", "approvals_reviewer", "features", "sandbox_workspace_write"];
    for (key, _) in entries.iter() {
        assert!(allowed.contains(&key.as_str()), "config.toml 에 예상 밖 최상위 키: {key}");
    }
    assert!(config.get("model_context_window").is_none());
    assert_eq!(config.get("model_auto_compact_token_limit").and_then(JValue::as_int), Some(180_000));
    assert_eq!(config.get("sandbox_workspace_write").and_then(|table| table.get("network_access")), Some(&JValue::Bool(false)));
    for feature in ["multi_agent", "hooks"] {
        assert_eq!(config.get("features").and_then(|table| table.get(feature)), Some(&JValue::Bool(true)), "[features] {feature}");
    }
    let hooks_text = doc("templates/codex/.codex/hooks.json");
    json_loads(hooks_text).expect("hooks.json 은 엄격 JSON 이다");
    for token in ["ctx-warn", "ctx-guidance --level warn", "ctx.checkpoint_at_pct", "rollout", "transcript_path"] {
        assert!(!hooks_text.contains(token), "hooks.json 에 이 경로의 등록이 들었다: {token}");
    }
    let settings_text = doc("templates/claude_code/.claude/settings.json");
    let settings = json_loads(settings_text).expect("settings.json 은 JSON 이다");
    assert!(!settings_text.contains("{{"), "settings.json 에 치환 토큰이 남았다");
    assert_eq!(settings.get("autoCompactEnabled"), Some(&JValue::Bool(true)));
    let mut absolute = Vec::new();
    for section in ["hooks", "statusLine", "env", "permissions"] {
        if let Some(value) = settings.get(section) {
            collect_absolute_paths(value, &mut absolute);
        }
    }
    assert!(absolute.is_empty(), "settings.json 에 기계별 절대 경로: {absolute:?}");
}

/// 글 값마다 POSIX 절대 경로(`/…`)나 드라이브 경로(`C:\…`)로 시작하는 것을 모은다. 훅 명령처럼 앞에 도구 이름이 붙은 글은 첫 낱말로 본다.
fn collect_absolute_paths(value: &JValue, found: &mut Vec<String>) {
    match value {
        JValue::Str(text) => {
            let first = text.split_whitespace().next().unwrap_or("");
            let drive = first.len() > 2 && first.as_bytes()[1] == b':' && first.as_bytes()[0].is_ascii_alphabetic();
            if first.starts_with('/') || drive {
                found.push(text.clone());
            }
        }
        JValue::Arr(items) => items.iter().for_each(|item| collect_absolute_paths(item, found)),
        JValue::Obj(entries) => entries.iter().for_each(|(_, item)| collect_absolute_paths(item, found)),
        _ => {}
    }
}

// --- 출하 타깃 열거와 위키 뼈대 ------------------------------------------------------------------------------------------------------

/// 채택 가이드와 루트 문서는 존재하는 모든 출하 타깃의 하네스를 말한다.
#[test]
fn adopt_and_entry_docs_enumerate_every_template_target() {
    let targets: BTreeSet<String> = docs()
        .iter()
        .filter_map(|doc| doc.key.strip_prefix("templates/").and_then(|rest| rest.split('/').next()).map(str::to_string))
        .collect();
    assert_eq!(targets, ["claude_code", "codex", "opencode", "agy"].map(str::to_string).into_iter().collect::<BTreeSet<_>>());
    // 루트 README 의 `templates/<이름>/` 열거는 존재하는 타깃과 같다.
    let readme = doc("README.md");
    let mut listed = BTreeSet::new();
    for (at, _) in readme.match_indices("`templates/") {
        let rest = &readme[at + "`templates/".len()..];
        if let Some(name) = rest.split_once("/`").map(|(name, _)| name).filter(|name| !name.contains(['/', '`', ' '])) {
            listed.insert(name.to_string());
        }
    }
    assert_eq!(listed, targets, "README.md 의 출하 타깃 열거");
    let adopt = doc("ADOPT.md");
    for (target, harness) in [("claude_code", "claude"), ("codex", "codex"), ("opencode", "opencode"), ("agy", "agy")] {
        assert!(adopt.contains(harness), "ADOPT.md 에 하네스 '{harness}'({target}) 언급이 없다");
    }
}

/// agy 안내의 지우기 규칙은 `pm` 이 띄우는 세션에 주는 규칙 그대로다.
#[test]
fn the_agy_readme_shows_the_engine_deletion_rules() {
    let readme = doc("templates/agy/README.md");
    for os in [pm_core::platform::Os::Other, pm_core::platform::Os::Windows] {
        for rule in pm_core::agy_session_rules::deletion_rules(os) {
            assert!(readme.lines().any(|line| line == rule), "{rule}");
        }
    }
}

/// agy 는 규칙 파일 하나를 24,000바이트에서 자른다. agy 가 함께 읽는 자리의 `AGENTS.md` 판은 모두 그보다 작다.
#[test]
fn agents_md_fits_the_agy_rule_file_limit() {
    const RULE_FILE_LIMIT: usize = 24_000;
    for harness in pm_core::install_rules::shared_path_readers("AGENTS.md") {
        let text = doc(&format!("templates/{harness}/AGENTS.md"));
        assert!(text.len() < RULE_FILE_LIMIT, "{harness}: {}바이트", text.len());
    }
}

/// 출하 위키: domain 뼈대 둘이 있고 `_template.md` 는 머리말로 시작하며, 상대 링크는 그 트리에서 풀린다.
#[test]
fn shipped_wiki_has_domain_skeleton_and_resolvable_links() {
    for name in ["claude_code", "codex", "opencode", "agy"] {
        let wiki = format!("templates/{name}/.project_manager/wiki/");
        for file in ["README.md", "_template.md"] {
            let key = format!("{wiki}domain/{file}");
            doc(&key);
        }
        let template = doc(&format!("{wiki}domain/_template.md"));
        assert!(template.trim_start().starts_with("---"), "{name}: domain _template.md 가 머리말로 시작하지 않는다");
        let body = template.splitn(3, "---").nth(2).unwrap_or("");
        assert!(pm_core::doc_pages::history_leadins(body).is_empty(), "{name}: domain _template.md 안내가 history 도입부로 잡힌다");
        let keys: BTreeSet<&str> = docs().iter().map(|doc| doc.key.as_str()).collect();
        for page in docs_with(&wiki, ".md") {
            let dir = page.key.rsplit_once('/').unwrap().0.to_string();
            for target in relative_links(&page.text) {
                let resolved = join_relative(&dir, &target);
                let exists = keys.contains(resolved.as_str()) || keys.iter().any(|key| key.starts_with(&format!("{resolved}/")));
                assert!(exists, "{}: 링크가 풀리지 않는다 {target}", page.key);
            }
        }
    }
}

/// `[글](상대경로)` 링크의 경로(쪽 이름 `#…` 제외). 주소(`://`)·메일·앵커 전용 링크·자리표시는 뺀다.
fn relative_links(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        // 인라인 코드 안의 글은 링크가 아니다.
        let prose: String = line.split('`').enumerate().filter(|(index, _)| index % 2 == 0).map(|(_, piece)| piece).collect::<Vec<_>>().join(" ");
        let mut rest = prose.as_str();
        while let Some(at) = rest.find("](") {
            let after = &rest[at + 2..];
            let Some(end) = after.find(')') else { break };
            let target = after[..end].split('#').next().unwrap_or("").trim().to_string();
            let skip = target.is_empty() || target.contains("://") || target.starts_with("mailto:") || target.contains('<') || target.contains('{') || target.contains(' ') || target.starts_with('/') || target.contains('*');
            if !skip {
                found.push(target);
            }
            rest = &after[end..];
        }
    }
    found
}

fn join_relative(dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').collect();
    for piece in target.split('/') {
        match piece {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Claude 진입 문서는 틀 기록(`[[ADR-<숫자>]]` 등)을 링크하지 않는다.
#[test]
fn the_entry_documents_do_not_wikilink_framework_records() {
    for key in ["templates/claude_code/CLAUDE.md", "templates/claude_code/CLAUDE.lite.md"] {
        let text = doc(key);
        for head in ["[[ADR-", "[[T-", "[[idea-"] {
            for (at, _) in text.match_indices(head) {
                let after = text[at + head.len()..].chars().next();
                assert!(!after.is_some_and(|c| c.is_ascii_digit()), "{key}: 틀 기록 wikilink {head}<숫자>");
            }
        }
    }
}

/// 옛 신원 플래그(`--session`, `--worktree-slot`, `--session-num`)는 출하 글에 다시 나타나지 않는다. 허용은 `--session-seq`·`--session-id`.
#[test]
fn shipped_surface_has_no_old_identity_flags() {
    let mut offenders = Vec::new();
    for doc in docs().iter().filter(|doc| doc.key.ends_with(".md") || doc.key.ends_with(".toml")) {
        for (index, line) in doc.text.lines().enumerate() {
            for flag in ["--session", "--worktree-slot", "--session-num"] {
                for (at, _) in line.match_indices(flag) {
                    let next = line[at + flag.len()..].chars().next();
                    if next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
                        continue;
                    }
                    offenders.push(format!("{}:{}: {}", doc.key, index + 1, line.trim()));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{} 곳:\n{}", offenders.len(), offenders.join("\n"));
}

/// Claude 카드의 `model:` 줄은 역할·티어별 렌더 토큰이고 리터럴 모델 이름이 없다.
#[test]
fn claude_cards_use_role_model_tokens() {
    for tree in [".claude/agents/", "templates/claude_code/.claude/agents/"] {
        for name in AGENT_NAMES {
            let key = format!("{tree}{name}.md");
            let model = doc(&key).lines().find(|line| line.starts_with("model:")).unwrap_or_else(|| panic!("{key}: model 줄이 없다"));
            let suffix = name.to_uppercase().replace('-', "_");
            assert_eq!(model, format!("model: \"{{{{DELEGATE_MODEL_{suffix}}}}}\""), "{key}");
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 6. 문구 표 (넘겨받은 문구 시험)

/// 설계자 카드 네 면.
const ARCHITECT_CARDS: &[&str] = &[
    ".claude/agents/architect.md",
    "templates/claude_code/.claude/agents/architect.md",
    "templates/opencode/.opencode/agents/architect.md",
    "templates/codex/.codex/agents/architect.toml",
];

/// 시험 문서(뿌리와 네 템플릿).
const TESTING_DOCS: &[&str] = &[
    ".project_manager/wiki/testing.md",
    "templates/claude_code/.project_manager/wiki/testing.md",
    "templates/codex/.project_manager/wiki/testing.md",
    "templates/opencode/.project_manager/wiki/testing.md",
    "templates/agy/.project_manager/wiki/testing.md",
];

const TRANSPORT_RULE: &str = "설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm delegate` cross 다.";

const WORDING: &[Row] = &[
    Row {
        files: &[
            ".project_manager/wiki/README.md",
            "templates/claude_code/.project_manager/wiki/README.md",
            "templates/codex/.project_manager/wiki/README.md",
            "templates/opencode/.project_manager/wiki/README.md",
        ],
        has: &["judgment-only", "pm board regression"],
        lacks: &[],
        from: &["test_wiki_readme_truth_model.py::test_readme_status_is_judgment_only"],
    },
    Row {
        files: &["README.md"],
        has: &["부르면 도는 역할", "채널을 켜고 끄는 스위치도, 이 역할만의 별도 승인 기준도 없다", "`reviewer_cmd` 통짜 커맨드는 더 이상 읽히지 않는다", "additional_reviewer.harness=codex", "additional_reviewer.model=gpt-5.6-sol", "additional_reviewer.reasoning=max"],
        lacks: &["additional_reviewer.enabled"],
        from: &["test_additional_reviewer_onboarding.py::test_readme_documents_the_role_without_a_channel_switch"],
    },
    Row {
        files: &["templates/codex/.codex/agents/code-reviewer.toml"],
        has: &["NN-code-reviewer.md", "코드·board·git 수정 권한이 아니다", "PM은 위임 전후 git 상태를 감사", "지정된 라운드 파일 밖 파일 수정", "spec.md", "rounds/", "workspace-write"],
        lacks: &["pm-ticket-section", "성장 티켓 사본", "자기 절"],
        from: &["test_codex_adapter_delegation.py::test_codex_native_reviewer_can_write_only_its_round_file_by_role_contract"],
    },
    Row {
        files: &["templates/codex/.codex/rules/default.rules"],
        has: &["decision = \"allow\"", "--force", "--force-with-lease", "--delete", "--mirror", "pattern = [\"git\", \"reset\"]", "decision = \"prompt\"", "[\"rm\"]", "[\"git\", \"clean\"]"],
        lacks: &["pytest", "[\"git\", \"add\"]", "[\"git\", \"commit\"]", "pattern = [\"git\", \"push\"]"],
        from: &["test_codex_adapter_delegation.py::test_command_rules_allow_local_checkpoints_and_guard_dangerous_commands"],
    },
    Row {
        files: &["templates/codex/.codex/config.toml"],
        has: &[
            "대화형 PM의 기본값이다. on-request 승인 정책에서 네트워크 명령의 승격을 요청한다.",
            "pm delegate의 승인 없는 CLI 실행은 건별 승격을 요청할 수 없으므로 실행별 override로",
        ],
        lacks: &[],
        from: &["test_codex_adapter_delegation.py::test_default_permissions_allow_routine_work_and_auto_review_escalations"],
    },
    Row {
        files: &["templates/codex/README.md"],
        has: &["첫 turn", "보호하지 못한다", "codex exec", "direct TUI", "미실측"],
        lacks: &["첫 turn도 보호", "첫 turn을 보호한다"],
        from: &["test_codex_ctx_guard.py::test_prose_does_not_claim_first_turn_coverage"],
    },
    Row {
        files: &["templates/codex/README.md"],
        has: &[
            "compaction을 차단하지 않는다", "compaction 횟수를 세는 영속 상태는 두지 않는다", "압축 뒤 글은 다음 도구 호출의 `additionalContext` 로 넣는다", "압축했다는 표시만 남긴다",
            "Codex CLI 0.147.0 로컬 바이너리의 hook event enum에서 `PostCompact` 지원을 확인", "메인테이너 실측(2026-08-06, codex-cli 0.146.0)", "`--oss` 프로브(`reach-probe/`)", "marker 실행을 확인",
            "`turn_aborted` 0건·`context_compacted` 기록", "후속 turn 정상 계속", "stdout JSONL·stderr·rollout·`CODEX_HOME` 전수 grep", "모델 자기보고도 음성이었다",
            "exec 경로에서 `systemMessage` 안내는 모델에 닿지 않는다(관측만 가능)", "`hookSpecificOutput.additionalContext`는 **모델에 닿는다**", "direct TUI 표시는 미검증", "trusted project와 `/hooks` 승인",
        ],
        lacks: &["exec 경로 안내는 모델에 닿지 않는다", "모델에 재주입", "최종 텍스트를 모델에", "codex resume --disable hooks", "features.hooks=false"],
        from: &["test_codex_ctx_guard.py::test_readme_documents_nonblocking_probe_and_confirmed_headless_non_reachability"],
    },
    Row {
        files: &["templates/codex/README.md"],
        has: &[
            "`PreToolUse`의 native matcher는 `^(Bash|apply_patch|.*spawn_agent)$`", "바뀐 항목만 멈추고 나머지 항목은 계속 돈다", "묻지 않고 바뀐 hook을 건너뛴다", "나머지 다섯 이벤트만 `.*`",
            "대기·일반 도구는 PreToolUse 진입점 프로세스를 시작하지 않는다", "진입점 밖에 남은 이벤트는 없다", "**가드 기능 추가는 엔진 코드 변경뿐**", "`/hooks` 재승인도 다시 하지 않는다",
            "hook codex features", "진입점 집합 자체는 릴리즈 간 불변", "adapter-fallback",
        ],
        lacks: &[],
        from: &["test_codex_hook_dispatch.py::test_readme_documents_the_universal_entrypoint_and_feature_registry"],
    },
    Row {
        files: &["templates/codex/README.md"],
        has: &["`PreToolUse` 기능이 판정을 내지 못하면 그 도구 호출은 `[hook-dispatch/판정 실패]` 로 막힌다"],
        lacks: &["도구 호출은 어느 경우에도 막히지 않는다"],
        from: &["test_codex_hook_dispatch.py::test_readme_entrypoint_section_says_a_pretooluse_feature_failure_blocks"],
    },
    Row {
        files: &["templates/codex/README.md"],
        has: &[
            "`.codex/config.toml` | `report`", "`.claude/settings.json` | `report`", "`.opencode/opencode.jsonc` | `report`", "이 세 파일의 이벤트 등록은 수동 1커맨드로 남는다",
            "자동화 대상이 아니라는 것이 결정이며", "편집분(`edited`)은 어느 분류에서도 자동 갱신되지 않고 보존된다",
        ],
        lacks: &[],
        from: &["test_codex_hook_dispatch.py::test_readme_states_that_report_files_stay_a_manual_accept"],
    },
    Row {
        files: &[
            "templates/claude_code/README.md",
            "templates/opencode/README.md",
            "templates/codex/README.md",
        ],
        has: &[TRANSPORT_RULE],
        lacks: &["하네스와 무관하게 엔진이 실행", "리뷰만 엔진", "리뷰는 준비 대상이 아니다", "cluster wait", "--background"],
        from: &["test_delegate_transport_rule.py::test_surface_states_the_transport_rule", "test_delegate_transport_rule.py::test_surface_has_no_engine_only_review_rule"],
    },
    Row {
        files: &[".project_manager/wiki/pm_principles.md"],
        has: &[],
        lacks: &["하네스와 무관하게 엔진이 실행", "리뷰만 엔진", "리뷰는 준비 대상이 아니다", "cluster wait", "--background"],
        from: &["test_delegate_transport_rule.py::test_surface_has_no_engine_only_review_rule"],
    },
    Row {
        files: &["templates/codex/.codex/agents/code-reviewer.toml"],
        has: &["spawn_agent"],
        lacks: &["하네스와 무관하게", "PM 이 세션 안에서 띄우지 않는다"],
        from: &["test_delegate_transport_rule.py::test_codex_reviewer_card_describes_native_and_cross_execution"],
    },
    Row {
        files: &["templates/opencode/.opencode/agents/code-reviewer.md"],
        has: &["PM 이 `subagent` 도구로", "opencode run --agent code-reviewer"],
        lacks: &[],
        from: &["test_delegate_transport_rule.py::test_reviewer_card_states_both_execution_paths"],
    },
    Row {
        files: &[
            "templates/claude_code/.claude/agents/code-reviewer.md",
            "templates/codex/.codex/agents/code-reviewer.toml",
            "templates/opencode/.opencode/agents/code-reviewer.md",
        ],
        has: &[],
        lacks: &[],
        from: &["test_delegate_transport_rule.py::test_native_reviewer_card_remains"],
    },
    Row {
        files: TESTING_DOCS,
        has: &["PM_QA_RESULT_V1=", "PM_QA_PLATFORM", "PM_QA_EXPECTED_HEAD", "\"platform\"", "\"head\"", "\"status\"", "\"collected\"", "qa.live.cmd", "qa.platforms", "test.<이름>.cmd", "testing.local.md", "pm config verify", "pm board regression check", "--after-failure", "다음 실행의 시작에 치운다"],
        lacks: &["/home/", "win11", "ssh -p", "guest@", "cargo ", "crates/"],
        from: &["T-1196 시험 문서"],
    },
    Row {
        files: &[
            ".claude/skills/pm-qa/SKILL.md",
            "templates/claude_code/.claude/skills/pm-qa/SKILL.md",
            "templates/opencode/.claude/skills/pm-qa/SKILL.md",
            "templates/codex/.agents/skills/pm-qa/SKILL.md",
            "templates/agy/.agents/skills/pm-qa/SKILL.md",
            "templates/opencode/.opencode/command/pm-qa.md",
        ],
        has: &["pm session assign qa C-coupon", "--user-ack", ".project_manager/wiki/testing.md", "확인하지 못한 것"],
        lacks: &["pm board regression run", "pm board live-test record", "PM_QA_", "회귀(core)", "묶음에 따로 둔다", "--depends"],
        from: &["T-1196 pm-qa 스킬"],
    },
    Row {
        files: &[
            "README.md",
            "ADOPT.md",
            "templates/claude_code/README.md",
            "templates/codex/README.md",
            "templates/opencode/README.md",
            "templates/agy/README.md",
        ],
        has: &[],
        lacks: &["pm-import.sh", "pm-import.cmd", "pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd", "<manager>", "--all-targets", ".project_manager/bin", "adapter-drift"],
        from: &[],
    },
    Row {
        files: &["README.md", "ADOPT.md"],
        has: &[
            "releases/latest/download/pm-x86_64-unknown-linux-musl", "chmod +x /tmp/pm", "/tmp/pm import",
            "releases/latest/download/pm-x86_64-pc-windows-msvc.exe", "& \"$env:TEMP\\pm.exe\" import",
        ],
        lacks: &["그대로 한 뒤 새 터미널에서"],
        from: &[],
    },
    Row {
        files: &["README.md"],
        has: &["`pm board lint` 가 모르는 키 (`local-conf-unknown-key`)로 알린다", "`pm update` 가 새 키로 옮기거나"],
        lacks: &["실행 시점에 멈추고", "대신 고쳐 쓰지 않으므로"],
        from: &[],
    },
    Row {
        files: &["README.md"],
        has: &["엔진이 깔았고 고치지 않은 파일만 지우고", "등록되지 않은 이름이 있으면"],
        lacks: &["하네스의 파일이 홈에 있어도 건드리지 않고"],
        from: &[],
    },
    Row {
        files: &["README.md"],
        has: &["Linux 는 `export` 를 실행한 그 셸에서, Windows 는 새 터미널에서", "`pm update` 는 PC 마다 한 번이면 된다", "처음 실행할 때"],
        lacks: &["PM 홈마다"],
        from: &[],
    },
    Row {
        files: &["ADOPT.md"],
        has: &["출력의 설치본 전체 경로로 부른다"],
        lacks: &[],
        from: &[],
    },
    Row {
        files: ARCHITECT_CARDS,
        has: &["no_tests_reason", "./이름", "command:", "existing: <경로>", "0 인지 아닌지만"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_architect_card_knows_no_tests_reason_and_the_path_rule", "test_verify_shipped_docs.py::test_t1086_architect_contract_rule_names_existing_targets_and_the_count_rule"],
    },
    Row {
        files: &["templates/opencode/.opencode/agents/code-reviewer.md"],
        has: &["엔진 명령(pm board 등)은 환경 변수 없이"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_opencode_reviewer_encoding_note_names_only_the_engine_cli"],
    },
    Row {
        files: &[".project_manager/wiki/README.md", "templates/claude_code/.project_manager/wiki/README.md", "templates/codex/.project_manager/wiki/README.md", "templates/opencode/.project_manager/wiki/README.md"],
        has: &[],
        lacks: &["{{"],
        from: &["test_manifest_render_token_guard.py::test_readme_has_no_operational_token"],
    },
    Row {
        files: &[".project_manager/wiki/raw/README.md", "templates/claude_code/.project_manager/wiki/raw/README.md", "templates/codex/.project_manager/wiki/raw/README.md", "templates/opencode/.project_manager/wiki/raw/README.md"],
        has: &["## 예외", "status: draft", "sealed", "pm spike seal"],
        lacks: &[],
        from: &["test_spike_lifecycle_parity.py::test_raw_readme_contains_lifecycle_exception"],
    },
];

/// 역할 카드 다섯은 판마다 출하되고 짧으며, 판단의 기준만 있고 명령, 차례, 치환 표시를 싣지 않는다.
#[test]
fn role_cards_ship_with_every_harness_and_stay_short() {
    const FORBIDDEN: [&str; 7] = ["{{", "pm session", "pm board", "git ", "touches", "rc=", "log/"];
    for name in ["claude_code", "codex", "opencode", "agy"] {
        for role in ["architect", "developer", "code-reviewer", "qa", "researcher"] {
            let key = format!("templates/{name}/.project_manager/wiki/roles/{role}.md");
            let card = &docs().iter().find(|doc| doc.key == key).unwrap_or_else(|| panic!("출하 목록에 없다: {key}")).text;
            assert!(card.lines().count() <= 50, "{key}: 50줄을 넘는다");
            let found: Vec<&str> = FORBIDDEN.into_iter().filter(|word| card.contains(word)).collect();
            assert!(found.is_empty(), "{key}: 카드에 둘 수 없는 글 {found:?}");
            assert!(role != "qa" || card.contains("실제로 돌려 확인한다. 코드 리뷰와 진행 관리는 하지 않는다."), "{key}");
        }
    }
}

/// 초안 폴더의 옛 이름은 1.x 이전 코드(`bridge*`) 밖의 제품 코드와 출하 문서에 없다.
#[test]
fn the_old_draft_folder_name_lives_only_in_the_bridge() {
    let old = concat!(".", "drafts");
    let mut found: Vec<String> = docs().iter().filter(|doc| doc.text.contains(old)).map(|doc| doc.key.clone()).collect();
    found.extend(product_sources().into_iter().filter(|(_, text)| text.contains(old)).map(|(path, _)| path));
    assert!(found.is_empty(), "{found:?}");
}

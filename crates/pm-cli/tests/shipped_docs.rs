//! 출하 글과 문서 면의 명령 표기 시험(T-1175, 9단계 R9-08).
//!
//! 검사 글은 실행 파일에 넣은 출하 파일(`pm_infra::shipped::files()` 의 UTF-8 글)과 저장소 뿌리의 `README.md`, `ADOPT.md`, `docs/*.md`,
//! 템플릿 README 셋(출하하지 않는 설명서)이다. `CHANGELOG.md`(기록)는 뺀다. Python→`pm` 대응은 `pm_core::bridge_rules`(대응표 한 곳)만 읽는다.
//! 시험은 Python 해석기를 실행하지 않는다.
//!
//! 구성: 1 Python 표기 0, 2 문서의 `pm` 명령이 명령 나무에 있음, 3 스킬 참조, 4·6 문구 표(`WORDING`, 넘겨받은 Python 문구 시험을 한 곳으로),
//! 5 구조 시험(카드 머리말·하네스 설정·스킬 카드·git 경로 규칙·귀속 줄의 `--task`·위키 뼈대 등). 실행 줄은 `pm <명령>` 꼴이다.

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

/// 옛 상태 파일의 이름은 1.x 이전 코드(`bridge*`) 밖의 제품 코드와 `engine.manifest` 에 없다.
#[test]
fn the_old_state_file_is_only_known_to_the_1x_bridge() {
    const NAME: &str = "pm_state";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    let mut folders: Vec<PathBuf> = ["pm-core", "pm-infra", "pm-cli", "pm-pycompat"].iter().map(|name| root.join("crates").join(name).join("src")).collect();
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                folders.push(path);
            } else if !name.starts_with("bridge") {
                seen += 1;
                if String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains(NAME) {
                    found.push(path);
                }
            }
        }
    }
    assert!(seen > 100, "제품 코드를 찾지 못했다: {seen}");
    let manifest = ".project_manager/engine.manifest";
    let targets = ["claude_code", "codex", "opencode", "agy"].map(|target| root.join("templates").join(target).join(manifest));
    for path in std::iter::once(root.join(manifest)).chain(targets) {
        if std::fs::read_to_string(&path).unwrap().contains(NAME) {
            found.push(path);
        }
    }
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
// 3. 스킬 참조 `/pm-…`, `$pm-…`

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

fn skill_names(prefixes: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for doc in docs() {
        for prefix in prefixes {
            if let Some(rest) = doc.key.strip_prefix(prefix) {
                if let Some(name) = rest.strip_suffix("/SKILL.md").or_else(|| rest.strip_suffix(".md").filter(|name| !name.contains('/'))) {
                    if !name.contains('/') {
                        names.insert(name.to_string());
                    }
                }
            }
        }
    }
    names
}

#[test]
fn documented_skill_references_exist() {
    let claude = skill_names(&[".claude/skills/"]);
    let opencode = {
        let mut names = skill_names(&["templates/opencode/.claude/skills/", "templates/opencode/.opencode/command/"]);
        names.extend(claude.iter().cloned());
        names
    };
    let codex = skill_names(&["templates/codex/.agents/skills/"]);
    assert!(claude.len() >= 16 && codex.len() >= 16, "{claude:?} {codex:?}");
    let mut problems = Vec::new();
    let mut checked = 0;
    for doc in docs().iter().filter(|doc| doc.key.ends_with(".md") || doc.key.ends_with(".toml")) {
        let (sigil, valid) = if doc.key.starts_with("templates/codex/") {
            ('$', &codex)
        } else if doc.key.starts_with("templates/opencode/") {
            ('/', &opencode)
        } else {
            ('/', &claude)
        };
        for name in skill_refs(&doc.text, sigil) {
            checked += 1;
            if !valid.contains(&name) {
                problems.push(format!("{}: {sigil}{name}", doc.key));
            }
        }
    }
    assert!(checked > 50, "스킬 참조를 거의 못 읽었다: {checked}");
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
            for token in ["{{PROJECT_CONSTRAINTS}}", "{{PROTECTED_PATHS}}", "{{USER_GATE_ITEMS}}"] {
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

/// 스킬 카드: 청중 라벨, 상세 문서 링크 하나, 상세 문서 내용, 환경 안내 링크, 닫힌 코드 블록.
#[test]
fn skill_cards_keep_audience_detail_links_and_closed_fences() {
    const VALID: [&str; 2] = ["user-entrypoint", "pm-internal"];
    const LINK: &str = "[references/operational-details.md](references/operational-details.md)";
    let mut cards = 0;
    for tree in [".claude/skills/", "templates/claude_code/.claude/skills/", "templates/opencode/.claude/skills/", "templates/codex/.agents/skills/"] {
        let tree_cards: Vec<&Doc> = docs_with(tree, "/SKILL.md").into_iter().filter(|doc| doc.key[tree.len()..].matches('/').count() == 1).collect();
        for card in tree_cards {
            cards += 1;
            let name = card.key[tree.len()..].trim_end_matches("/SKILL.md");
            let audience = yaml_front_matter(&card.key, &card.text).get("audience").and_then(YamlValue::as_str).map(str::to_string);
            assert!(audience.as_deref().is_some_and(|value| VALID.contains(&value)), "{}: audience 라벨 {audience:?}", card.key);
            if ["pm-env", "pm-bootstrap", "pm-handoff"].contains(&name) {
                assert_eq!(audience.as_deref(), Some("user-entrypoint"), "{}: 진입점은 user-entrypoint 다", card.key);
            }
            assert_eq!(card.text.lines().filter(|line| line.trim_start().starts_with("```")).count() % 2, 0, "{}: 닫히지 않은 코드 블록", card.key);
            let detail_key = format!("{tree}{name}/references/operational-details.md");
            let Some(detail) = docs().iter().find(|doc| doc.key == detail_key) else {
                assert!(!card.text.contains(LINK), "{}: 없는 상세 문서를 링크한다", card.key);
                continue;
            };
            assert_eq!(card.text.matches(LINK).count(), 1, "{}: 상세 문서 링크가 정확히 하나여야 한다", card.key);
            assert!(detail.text.contains("상시 카드에서 분리한 원문"), "{detail_key}");
            assert!(detail.text.lines().any(|line| line.starts_with("## ") || line.starts_with("### ")), "{detail_key}: 제목이 없다");
            assert!(detail.text.len() >= 500, "{detail_key}: 껍데기 상세 문서");
            for text in [&card.text, &detail.text] {
                assert!(!text.contains("**Windows 노트:**") && !text.contains("**Windows 진입**:"), "{}: 환경별 안내가 카드에 남았다", card.key);
            }
            assert_eq!(card.text.matches("../references/environment-windows.md").count(), 1, "{}", card.key);
            assert_eq!(card.text.matches("../references/environment-posix.md").count(), 1, "{}", card.key);
        }
    }
    assert!(cards >= 56, "스킬 카드 수가 줄었다: {cards}");
    // OpenCode 평면 명령은 모델용 스킬의 상세 문서와 같은 글을 쓴다.
    let commands = docs_with("templates/opencode/.opencode/command/", ".md");
    assert_eq!(commands.len(), 16);
    for command in commands {
        let name = command.key.rsplit('/').next().unwrap().trim_end_matches(".md");
        let link = format!("[references/operational-details.md](../../.claude/skills/{name}/references/operational-details.md)");
        assert_eq!(command.text.matches("[references/operational-details.md](").count(), 1, "{name}: 상세 문서 링크 수");
        assert!(command.text.contains(&link), "{name}: 상세 문서 링크 대상");
        assert!(!doc(&format!("templates/opencode/.claude/skills/{name}/references/operational-details.md")).is_empty(), "{name}");
    }
}

// --- git 지시문의 경로 규칙 -----------------------------------------------------------------------------------------------------

/// 머리말을 줄 수를 지킨 채 비우고, 줄 끝 `\` 이음을 한 줄로 합친다.
fn without_front_matter_joined(text: &str) -> String {
    let body = match text.strip_prefix("---\n").and_then(|rest| rest.find("\n---\n").map(|at| (rest, at))) {
        Some((rest, at)) => format!("{}{}", "\n".repeat(rest[..at].matches('\n').count() + 3), &rest[at + 5..]),
        None => text.to_string(),
    };
    let mut joined = String::new();
    let mut lines = body.split('\n').peekable();
    while let Some(line) = lines.next() {
        match line.trim_end().strip_suffix('\\') {
            Some(head) if lines.peek().is_some() => {
                joined.push_str(head);
                joined.push(' ');
                if let Some(next) = lines.next() {
                    joined.push_str(next.trim_start());
                    joined.push('\n');
                }
            }
            _ => {
                joined.push_str(line);
                joined.push('\n');
            }
        }
    }
    joined
}

/// `git <verb>` 로 시작하는 지시 조각: (줄 번호, 백틱·줄 끝까지의 글).
fn git_invocations(text: &str, verbs: &[&str]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find("git ") {
            let after = &rest[at + 4..];
            if let Some(verb) = verbs.iter().find(|verb| after.starts_with(*verb) && after[verb.len()..].chars().next().is_none_or(|c| c.is_whitespace() || c == '`')) {
                let command: String = rest[at..].chars().take_while(|c| *c != '`').collect();
                found.push((index + 1, command));
                let _ = verb;
            }
            rest = after;
        }
    }
    found
}

fn has_pathspec_separator(command: &str) -> bool {
    command.split_whitespace().any(|word| word == "--")
}

fn git_path_offenders(key: &str, text: &str) -> Vec<String> {
    let joined = without_front_matter_joined(text);
    let mut out = Vec::new();
    for (line, command) in git_invocations(&joined, &["commit"]) {
        let after = command["git commit".len()..].trim_start();
        if after.starts_with('-') && !command.contains("--no-verify") && !has_pathspec_separator(&command) {
            out.push(format!("{key}:{line}: 경로 없는 git commit: {}", command.trim()));
        }
        if command.contains('{') && command.contains(',') && command.contains('}') {
            out.push(format!("{key}:{line}: brace expansion: {}", command.trim()));
        }
    }
    for (line, command) in git_invocations(&joined, &["add", "stage"]) {
        let command = command.trim().trim_end_matches([',', ')']).to_string();
        let words: Vec<&str> = command.split_whitespace().skip(2).collect();
        let (flags, targets): (Vec<&str>, Vec<&str>) = match words.iter().position(|word| *word == "--") {
            Some(at) => (words[..at].to_vec(), words[at + 1..].to_vec()),
            None => (words.clone(), words.clone()),
        };
        let everything = |word: &&str| matches!(*word, "." | "./" | "*" | ":/" | ":/*");
        let separated = words.contains(&"--");
        let blanket = if separated {
            targets.is_empty() || targets.iter().any(everything)
        } else {
            !words.is_empty() && (flags.iter().any(|word| matches!(*word, "-A" | "--all" | "-u" | "--update")) || targets.iter().any(everything))
        };
        if blanket {
            out.push(format!("{key}:{line}: 전부 stage 하는 git add: {command}"));
        }
        if command.contains('{') && command.contains(',') && command.contains('}') {
            out.push(format!("{key}:{line}: brace expansion: {command}"));
        }
    }
    // 명령 꼴이 아닌 `git commit` 언급은 그 언급 주변에서 경로 규칙을 말해야 한다.
    const WINDOW: usize = 60;
    const SCOPE_WORDS: [&str; 5] = ["pathspec", "경로를 명시", "경로 명시", "선언한 경로", "선언된 경로"];
    let flat: Vec<char> = joined.chars().collect();
    let needle: Vec<char> = "git commit".chars().collect();
    let mut at = 0;
    while at + needle.len() <= flat.len() {
        if flat[at..at + needle.len()] == needle[..] {
            let after: String = flat[at + needle.len()..].iter().take(3).collect();
            let invoked = after.trim_start().starts_with('-') && after.starts_with(char::is_whitespace);
            let before: String = flat[at.saturating_sub(WINDOW)..at].iter().collect();
            let window: String = before.clone() + &flat[at + needle.len()..(at + needle.len() + WINDOW).min(flat.len())].iter().collect::<String>();
            let prohibition = before.trim_end_matches('`').trim_end().ends_with("bare");
            if !invoked && !prohibition && !SCOPE_WORDS.iter().any(|word| window.contains(word)) && !window.contains("--no-verify") {
                let line = flat[..at].iter().filter(|c| **c == '\n').count() + 1;
                out.push(format!("{key}:{line}: 경로 규칙 없는 git commit 언급"));
            }
            at += needle.len();
        } else {
            at += 1;
        }
    }
    out
}

/// PM 이 읽고 따라 치는 문서(스킬 전 `.md`, 카드, 방법론, 진입 문서)의 git 커밋·stage 지시는 경로 범위를 말한다.
#[test]
fn documented_git_commands_declare_a_pathspec() {
    const SKIP_PREFIXES: [&str; 3] = ["crates/", "tools/", "tests/"];
    let surfaces: Vec<&Doc> = docs()
        .iter()
        .filter(|doc| doc.key.ends_with(".md") && !SKIP_PREFIXES.iter().any(|prefix| doc.key.starts_with(prefix)))
        .filter(|doc| {
            let key = doc.key.as_str();
            key.contains("/skills/") || key.contains("/agents/") || key.ends_with("pm_role.md") || key.ends_with("pm_playbook.md")
                || key.ends_with("CLAUDE.md") || key.ends_with("CLAUDE.lite.md") || key.ends_with("AGENTS.md") || key.ends_with("AGENTS.lite.md")
        })
        .collect();
    assert!(surfaces.len() >= 60, "검사 범위가 너무 좁다: {}", surfaces.len());
    let offenders: Vec<String> = surfaces.iter().flat_map(|doc| git_path_offenders(&doc.key, &doc.text)).collect();
    assert!(offenders.is_empty(), "{} 곳:\n{}", offenders.len(), offenders.join("\n"));
}

/// 경로 규칙 판정이 잡아야 할 꼴을 잡는지 보이는 자리(경로 없는 커밋, 전부 stage, brace expansion, 맞는 꼴).
#[test]
fn git_path_check_names_bare_commit_blanket_add_and_brace_expansion() {
    assert_eq!(git_path_offenders("t.md", "```bash\ngit commit -m x\n```\n").len(), 1);
    assert!(git_path_offenders("t.md", "```bash\ngit commit -m x -- a.rs\n```\n").is_empty());
    assert_eq!(git_path_offenders("t.md", "```bash\ngit add -A\n```\n").len(), 1);
    assert_eq!(git_path_offenders("t.md", "```bash\ngit add -A -- .\n```\n").len(), 1);
    assert_eq!(git_path_offenders("t.md", "```bash\ngit add -u\n```\n").len(), 1);
    assert!(git_path_offenders("t.md", "```bash\ngit add -- a.rs b.rs\n```\n").is_empty());
    assert_eq!(git_path_offenders("t.md", "```bash\ngit add -- {a,b}.rs\n```\n").len(), 1);
    assert_eq!(git_path_offenders("t.md", "그 뒤에 git commit 한다.\n").len(), 1);
    assert!(git_path_offenders("t.md", "git commit 은 선언한 경로 pathspec 만 싣는다.\n").is_empty());
}

// --- 귀속 호출 줄의 --task ---------------------------------------------------------------------------------------------------

/// 귀속 쓰기(`pm board new|claim|cluster new`, `pm finish --cluster|T-…`)를 부르는 줄은 `--task` 를 갖고, 슬롯 세션 정체성 서술은 없다.
#[test]
fn board_attribution_lines_carry_task_and_describe_no_slot_identity() {
    const SLOT_PHRASES: [&str; 6] = ["슬롯 세션", "세션명 canonical", "슬롯 태그", "슬롯별 prefix", "per-slot `pm_state", "claim 플래그 없음"];
    let mut calls = 0;
    let mut offenders = Vec::new();
    for doc in docs().iter().filter(|doc| doc.key.ends_with(".md") && !doc.key.starts_with("crates/")) {
        let text = without_front_matter_joined(&doc.text);
        for line in text.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let attribution = words.windows(3).any(|w| w[0] == "pm" && w[1] == "board" && matches!(w[2], "claim" | "new") && words.len() > 3)
                || words.windows(4).any(|w| w[0] == "pm" && w[1] == "board" && w[2] == "cluster" && w[3] == "new")
                || (words.windows(3).any(|w| w[0] == "pm" && w[1] == "finish" && (w[2] == "--cluster" || w[2].starts_with("T-"))) && !line.contains("--reconcile-integrated"));
            let inline_prose = line.contains("`pm board new`") || line.contains("`pm board claim`");
            if attribution && !inline_prose {
                calls += 1;
                if !line.contains("--task") {
                    offenders.push(format!("{}: --task 없는 귀속 호출: {}", doc.key, line.trim()));
                }
            }
            for phrase in SLOT_PHRASES {
                if line.contains(phrase) {
                    offenders.push(format!("{}: 슬롯 세션 정체성 서술 '{phrase}': {}", doc.key, line.trim()));
                }
            }
        }
    }
    assert!(calls > 20, "귀속 호출 줄을 거의 못 찾았다: {calls}");
    assert!(offenders.is_empty(), "{} 곳:\n{}", offenders.len(), offenders.join("\n"));
}

// --- 긴 엔진 명령의 Bash timeout ---------------------------------------------------------------------------------------------

/// Claude 가 읽는 위임 카드는 Bash 호출층 timeout 을 `settings.json` 의 상한값으로 명시하게 하고 CLI `--timeout` 과 구분한다. pm-env 카드는 두 노브를 출하값으로 광고한다.
#[test]
fn cross_delegate_and_env_cards_state_the_bash_timeouts() {
    let settings = json_loads(doc("templates/claude_code/.claude/settings.json")).unwrap();
    let env = settings.get("env").expect("settings.json 의 env");
    let default_ms = json_string(env, "BASH_DEFAULT_TIMEOUT_MS").to_string();
    let max_ms = json_string(env, "BASH_MAX_TIMEOUT_MS").to_string();
    assert!(default_ms.parse::<u64>().unwrap() < max_ms.parse::<u64>().unwrap());
    assert!(settings.get("env").and_then(|env| env.get("DISABLE_AUTO_COMPACT")).is_none(), "자동 압축 토글은 최상위 `autoCompactEnabled` 하나다");
    let contract = format!("`timeout: {max_ms}`(ms)을 반드시");
    for key in [".claude/skills/pm-dev-delegate/SKILL.md", "templates/claude_code/.claude/skills/pm-dev-delegate/SKILL.md", "templates/opencode/.claude/skills/pm-dev-delegate/SKILL.md"] {
        let text = doc(key);
        assert!(text.contains(&contract), "{key}: cross 위임 실행의 Bash timeout 명시가 없다");
        assert!(text.contains("CLI `--timeout`"), "{key}: Bash 호출층 timeout 과 위임 turn timeout 의 구분이 없다");
    }
    for tree in [".claude/skills/", "templates/claude_code/.claude/skills/", "templates/codex/.agents/skills/", "templates/opencode/.claude/skills/"] {
        let mut text = doc(&format!("{tree}pm-env/SKILL.md")).to_string();
        text.push_str(doc(&format!("{tree}pm-env/references/operational-details.md")));
        assert!(text.contains(&format!("`BASH_DEFAULT_TIMEOUT_MS`(ms·출하 기본 {default_ms}=30분)")), "{tree}pm-env");
        assert!(text.contains(&format!("`BASH_MAX_TIMEOUT_MS`(ms·출하 기본 {max_ms}=8시간 8분 20초)")), "{tree}pm-env");
        assert!(text.contains(&format!("`timeout: {max_ms}`")) && !text.contains("OPENCODE_EXPERIMENTAL"), "{tree}pm-env");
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
    // 없앤 파일. 안내 글(`wiki/README.md`)의 줄은 스킬을 없앨 때 함께 지운다.
    const REMOVED_TARGETS: [&str; 1] = ["pm_state.md"];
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
                assert!(exists || REMOVED_TARGETS.contains(&target.as_str()), "{}: 링크가 풀리지 않는다 {target}", page.key);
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

/// 종결 카드의 단계 표는 엔진의 6단계와 같은 행 수이고 카드는 `6단계` 를 말한다.
#[test]
fn cluster_finish_cards_state_the_engine_close_steps() {
    const STEP_COUNT: usize = 6;
    for tree in [".claude/skills/", "templates/claude_code/.claude/skills/", "templates/opencode/.claude/skills/", "templates/codex/.agents/skills/"] {
        let card = doc(&format!("{tree}pm-cluster-finish/SKILL.md"));
        assert!(card.contains(&format!("{STEP_COUNT}단계")), "{tree}: 종결 단계 수 표기가 없다");
        let details = doc(&format!("{tree}pm-cluster-finish/references/operational-details.md"));
        let rows = details
            .lines()
            .skip_while(|line| !line.starts_with("| # |"))
            .skip(2)
            .take_while(|line| line.starts_with('|'))
            .count();
        assert_eq!(rows, STEP_COUNT, "{tree}: 종결 단계 표 행 수");
    }
}

/// 진입 문서와 방법론 문서는 직접 `pm board complete` 를 해결 방법으로 내지 않고 묶음 종결 진입을 말한다. Claude 진입 문서는 틀 기록(`[[ADR-<숫자>]]` 등)을 링크하지 않는다.
#[test]
fn guidance_uses_cluster_finish_and_does_not_wikilink_framework_records() {
    let guides = ["templates/claude_code/CLAUDE.md", "templates/claude_code/CLAUDE.lite.md", "templates/codex/AGENTS.md", "templates/opencode/AGENTS.md", "templates/opencode/AGENTS.lite.md", "templates/agy/AGENTS.md"];
    let methodology = [".project_manager/wiki/pm_role.md", ".project_manager/wiki/pm_playbook.md", ".project_manager/wiki/tickets/README.md"];
    for key in guides.iter().chain(methodology.iter()) {
        let text = doc(key);
        for (index, line) in text.lines().enumerate() {
            assert!(!line.trim_start().starts_with("pm board complete"), "{key}:{}: 직접 board complete 해결 방법", index + 1);
        }
        assert!(text.contains("pm finish") || text.contains("/pm-cluster-finish"), "{key}: 묶음 종결 진입이 없다");
    }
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

/// 실제로 리뷰를 보내는 `pm additional-reviewer` 예시(`--dry-run`·`--rounds-report`·`--resolve-review` 아님)는 티켓 지정을 고른다.
#[test]
fn additional_reviewer_send_examples_choose_review_ticket_accounting() {
    let mut sends = 0;
    for doc in docs().iter().filter(|doc| doc.key.ends_with(".md") && doc.key.contains("skills/")) {
        for line in without_front_matter_joined(&doc.text).lines() {
            let Some(at) = line.find("pm additional-reviewer ") else { continue };
            let words: Vec<&str> = line[at..].split_whitespace().collect();
            if words.iter().any(|word| matches!(*word, "--dry-run" | "--rounds-report" | "--resolve-review")) {
                continue;
            }
            sends += 1;
            assert!(words.iter().any(|word| matches!(*word, "--ticket" | "--review-ticket" | "--no-review-ticket")), "{}: {line}", doc.key);
        }
    }
    assert!(sends >= 3, "실송 예시를 거의 못 찾았다: {sends}");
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

/// 카드의 `ticket prepare ... --role` 목록(자리표시 목록과 글자 그대로의 역할)은 엔진 선택지와 같다. Codex 카드 머리는 `$<이름>`.
#[test]
fn delegate_cards_list_the_engine_prepare_roles_and_codex_headings_use_dollar() {
    let root = pm_cli::cli::command();
    let prepare = root.find_subcommand("delegate").and_then(|command| command.find_subcommand("ticket")).and_then(|command| command.find_subcommand("prepare")).expect("pm delegate ticket prepare");
    let role = prepare.get_arguments().find(|arg| arg.get_long() == Some("role")).expect("--role");
    let engine: BTreeSet<String> = role.get_possible_values().iter().map(|value| value.get_name().to_string()).collect();
    assert!(engine.len() >= 3, "{engine:?}");
    for key in ["templates/claude_code/.claude/skills/pm-dev-delegate/SKILL.md", "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md", "templates/opencode/.opencode/command/pm-dev-delegate.md"] {
        let text = collapse(doc(key));
        let mut roles = BTreeSet::new();
        for (at, _) in text.match_indices("ticket prepare --cluster C-<ticket-group> --role ") {
            let item = text[at + "ticket prepare --cluster C-<ticket-group> --role ".len()..].split_whitespace().next().unwrap();
            roles.extend(item.trim_matches(|c| c == '<' || c == '>').split('|').map(str::to_string));
        }
        assert_eq!(roles, engine, "{key}: 준비 명령의 역할 목록이 엔진 선택지와 다르다");
    }
    for card in docs_with("templates/codex/.agents/skills/", "/SKILL.md") {
        let name = card.key["templates/codex/.agents/skills/".len()..].trim_end_matches("/SKILL.md");
        if name.contains('/') {
            continue;
        }
        let heading = card.text.lines().find(|line| line.starts_with("# ")).unwrap();
        assert!(heading.starts_with(&format!("# ${name}")), "{}: {heading}", card.key);
    }
}

/// Claude 카드의 `model:` 줄은 역할·티어별 렌더 토큰이고 리터럴 모델 이름이 없다. Codex 위임 스킬의 native spawn 예시는 세 역할 셋이다.
#[test]
fn claude_cards_use_role_model_tokens_and_codex_skill_documents_three_native_spawns() {
    for tree in [".claude/agents/", "templates/claude_code/.claude/agents/"] {
        for name in AGENT_NAMES {
            let key = format!("{tree}{name}.md");
            let model = doc(&key).lines().find(|line| line.starts_with("model:")).unwrap_or_else(|| panic!("{key}: model 줄이 없다"));
            let suffix = name.to_uppercase().replace('-', "_");
            assert_eq!(model, format!("model: \"{{{{DELEGATE_MODEL_{suffix}}}}}\""), "{key}");
        }
    }
    let skill = doc("templates/codex/.agents/skills/pm-dev-delegate/SKILL.md");
    assert_eq!(skill.matches("spawn_agent(").count(), 3, "native spawn_agent 예시는 developer·architect·code-reviewer 셋이다");
    for role in ["developer", "architect", "code-reviewer"] {
        assert!(skill.contains(&format!("agent_type=\"{role}\"")), "{role}");
    }
    assert!(!skill.contains("fork_turns=\"all\"\n)") && !skill.contains("fork_turns=\"all\","), "custom 역할 spawn 예시에 full-history fork 가 있다");
}

// ---------------------------------------------------------------------------------------------------------------------------------
// 6. 문구 표 (넘겨받은 문구 시험)

/// 다섯 출하 면(뿌리 스킬, claude_code·opencode 의 `.claude/skills`, codex 의 `.agents/skills`, opencode 평면 명령)의 스킬 카드 키.
macro_rules! skill_surfaces {
    ($name:literal) => {
        &[
            concat!(".claude/skills/", $name, "/SKILL.md"),
            concat!("templates/claude_code/.claude/skills/", $name, "/SKILL.md"),
            concat!("templates/opencode/.claude/skills/", $name, "/SKILL.md"),
            concat!("templates/codex/.agents/skills/", $name, "/SKILL.md"),
            concat!("templates/opencode/.opencode/command/", $name, ".md"),
        ]
    };
}

/// PC 단일 판 설치(T-1181)가 진입 스크립트·홈 실행 파일 폴더·어댑터 어긋남 lint 를 지운 뒤 그 절차를 안내하던 출하 문서(뿌리 원본과 세 템플릿 사본).
const PC_INSTALL_GUIDES: &[&str] = &[
    ".claude/skills/pm-bootstrap/SKILL.md",
    ".claude/skills/pm-bootstrap/references/operational-details.md",
    ".claude/skills/pm-dev-delegate/SKILL.md",
    ".claude/skills/pm-dev-delegate/references/operational-details.md",
    ".claude/skills/pm-env/SKILL.md",
    ".claude/skills/pm-env/references/operational-details.md",
    ".claude/skills/pm-manager/SKILL.md",
    ".claude/skills/pm-manager/references/operational-details.md",
    ".claude/skills/pm-release/SKILL.md",
    ".claude/skills/pm-release/references/operational-details.md",
    ".claude/skills/pm-update/SKILL.md",
    ".claude/skills/references/environment-posix.md",
    ".claude/skills/references/environment-windows.md",
    ".project_manager/wiki/pm_playbook.md",
    ".project_manager/wiki/pm_role.md",
    "templates/claude_code/.claude/skills/pm-bootstrap/SKILL.md",
    "templates/claude_code/.claude/skills/pm-bootstrap/references/operational-details.md",
    "templates/claude_code/.claude/skills/pm-dev-delegate/SKILL.md",
    "templates/claude_code/.claude/skills/pm-dev-delegate/references/operational-details.md",
    "templates/claude_code/.claude/skills/pm-env/SKILL.md",
    "templates/claude_code/.claude/skills/pm-env/references/operational-details.md",
    "templates/claude_code/.claude/skills/pm-manager/SKILL.md",
    "templates/claude_code/.claude/skills/pm-manager/references/operational-details.md",
    "templates/claude_code/.claude/skills/pm-release/SKILL.md",
    "templates/claude_code/.claude/skills/pm-release/references/operational-details.md",
    "templates/claude_code/.claude/skills/pm-update/SKILL.md",
    "templates/claude_code/.claude/skills/references/environment-posix.md",
    "templates/claude_code/.claude/skills/references/environment-windows.md",
    "templates/claude_code/.project_manager/wiki/pm_playbook.md",
    "templates/claude_code/.project_manager/wiki/pm_role.md",
    "templates/codex/.agents/skills/pm-bootstrap/SKILL.md",
    "templates/codex/.agents/skills/pm-bootstrap/references/operational-details.md",
    "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md",
    "templates/codex/.agents/skills/pm-dev-delegate/references/operational-details.md",
    "templates/codex/.agents/skills/pm-env/SKILL.md",
    "templates/codex/.agents/skills/pm-env/references/operational-details.md",
    "templates/codex/.agents/skills/pm-manager/SKILL.md",
    "templates/codex/.agents/skills/pm-manager/references/operational-details.md",
    "templates/codex/.agents/skills/pm-release/SKILL.md",
    "templates/codex/.agents/skills/pm-release/references/operational-details.md",
    "templates/codex/.agents/skills/pm-update/SKILL.md",
    "templates/codex/.agents/skills/references/environment-posix.md",
    "templates/codex/.agents/skills/references/environment-windows.md",
    "templates/codex/.project_manager/wiki/pm_playbook.md",
    "templates/codex/.project_manager/wiki/pm_role.md",
    "templates/codex/README.md",
    "templates/opencode/.claude/skills/pm-bootstrap/SKILL.md",
    "templates/opencode/.claude/skills/pm-bootstrap/references/operational-details.md",
    "templates/opencode/.claude/skills/pm-dev-delegate/SKILL.md",
    "templates/opencode/.claude/skills/pm-dev-delegate/references/operational-details.md",
    "templates/opencode/.claude/skills/pm-env/SKILL.md",
    "templates/opencode/.claude/skills/pm-env/references/operational-details.md",
    "templates/opencode/.claude/skills/pm-manager/SKILL.md",
    "templates/opencode/.claude/skills/pm-manager/references/operational-details.md",
    "templates/opencode/.claude/skills/pm-release/SKILL.md",
    "templates/opencode/.claude/skills/pm-release/references/operational-details.md",
    "templates/opencode/.claude/skills/pm-update/SKILL.md",
    "templates/opencode/.claude/skills/references/environment-posix.md",
    "templates/opencode/.claude/skills/references/environment-windows.md",
    "templates/opencode/.opencode/command/pm-bootstrap.md",
    "templates/opencode/.opencode/command/pm-dev-delegate.md",
    "templates/opencode/.opencode/command/pm-env.md",
    "templates/opencode/.opencode/command/pm-manager.md",
    "templates/opencode/.opencode/command/pm-release.md",
    "templates/opencode/.opencode/command/pm-update.md",
    "templates/opencode/.opencode/references/environment-posix.md",
    "templates/opencode/.opencode/references/environment-windows.md",
    "templates/opencode/.project_manager/wiki/pm_playbook.md",
    "templates/opencode/.project_manager/wiki/pm_role.md",
    "templates/opencode/README.md",
];

/// 설계자 카드 네 면.
const ARCHITECT_CARDS: &[&str] = &[
    ".claude/agents/architect.md",
    "templates/claude_code/.claude/agents/architect.md",
    "templates/opencode/.opencode/agents/architect.md",
    "templates/codex/.codex/agents/architect.toml",
];

/// 방법론 위키 네 곳(뿌리와 세 템플릿)의 `pm_playbook.md`.
const PLAYBOOKS: &[&str] = &[
    ".project_manager/wiki/pm_playbook.md",
    "templates/claude_code/.project_manager/wiki/pm_playbook.md",
    "templates/codex/.project_manager/wiki/pm_playbook.md",
    "templates/opencode/.project_manager/wiki/pm_playbook.md",
];

const TRANSPORT_RULE: &str = "설계·구현·리뷰·조사는 target 하네스 == PM 하네스면 native, 다르면 `pm delegate` cross 다.";

const WORDING: &[Row] = &[
    Row {
        files: &[
            ".project_manager/wiki/tickets/README.md",
            "templates/claude_code/.project_manager/wiki/tickets/README.md",
            "templates/codex/.project_manager/wiki/tickets/README.md",
            "templates/opencode/.project_manager/wiki/tickets/README.md",
        ],
        has: &["pm board discard", "pm board reopen", "merged", "dropped"],
        lacks: &[],
        from: &["test_doc_constants_guard.py::test_tickets_readme_documents_disposition_and_reopen_commands"],
    },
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
        files: &[
            ".claude/skills/pm-cluster-finish/references/operational-details.md",
            "templates/claude_code/.claude/skills/pm-cluster-finish/references/operational-details.md",
            "templates/codex/.agents/skills/pm-cluster-finish/references/operational-details.md",
            "templates/opencode/.claude/skills/pm-cluster-finish/references/operational-details.md",
        ],
        has: &["판정 가능", "fail-soft", "ticket당 완료 entry 하나"],
        lacks: &["선작성하지 않은 경우에만"],
        from: &["test_doc_constants_guard.py::test_cluster_finish_docs_distinguish_dod_preflight_outcomes_and_single_log_entry"],
    },
    Row {
        files: &["templates/claude_code/CLAUDE.md", "templates/codex/AGENTS.md", "templates/opencode/AGENTS.md"],
        has: &["harness.<name>.ctx_window_tokens", "ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"],
        lacks: &["ctx_window_tokens_", "ctx.window_tokens", "ctx.checkpoint_pct", "ctx.precompact_pct"],
        from: &["test_doc_constants_guard.py::test_ctx_budget_keys_documented_in_full_entry_docs"],
    },
    Row {
        files: &[
            ".claude/skills/references/environment-windows.md",
            "templates/claude_code/.claude/skills/references/environment-windows.md",
            "templates/codex/.agents/skills/references/environment-windows.md",
            "templates/opencode/.claude/skills/references/environment-windows.md",
            "templates/opencode/.opencode/references/environment-windows.md",
        ],
        has: &[
            ".claude/skills/references/",
            ".agents/skills/references/",
            ".opencode/references/",
            ".opencode/command/<skill>.md",
            "../references/environment-*.md",
            ".opencode/references/environment-*.md",
        ],
        lacks: &[],
        from: &["test_skill_windows_notation_parity.py::test_t0681_environment_guides_ship_to_all_model_and_opencode_command_channels"],
    },
    Row {
        files: &[".project_manager/wiki/pm_role.md"],
        has: &["## 스킬 우선 운영 규율 (backbone 직접호출 금지)"],
        lacks: &[],
        from: &["test_pm_ops_skill_discipline.py::test_pm_role_discipline_section_exists"],
    },
    // --- 추가 리뷰어 ---
    Row {
        files: &["templates/codex/.agents/skills/pm-review/SKILL.md+templates/codex/.agents/skills/pm-review/references/operational-details.md"],
        has: &["기계적 anti-loop 정지", "--rounds-report", "--reset-session-budget", "additional_reviewer.rounds_max", "라운드 상한 2회", "must-fix 잔존과 무관하게 차단", "발산 조기 차단", "현재 티켓을 정지", "사용자에게 보고", "새 티켓·분할·재설계로 남은 항목을 넘기지 않는다"],
        lacks: &["additional_reviewer.enabled", "--ack-rounds", "사용자가 계속을 승인한 경우에만"],
        from: &["test_additional_reviewer_onboarding.py::test_codex_pm_review_card_states_the_caps_without_a_consent_step"],
    },
    Row {
        files: &["templates/codex/.agents/skills/pm-review/SKILL.md"],
        has: &["# $pm-review — 추가 리뷰어 교차검증", "additional reviewer", "additional_reviewer.harness=codex", "additional_reviewer.model=gpt-5.6-sol", "additional_reviewer.reasoning=max"],
        lacks: &["/pm-review —"],
        from: &["test_additional_reviewer_onboarding.py::test_codex_pm_review_card_uses_codex_skill_entry_and_active_role_name"],
    },
    Row {
        files: &[
            ".claude/skills/pm-dev-delegate/SKILL.md",
            "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.claude/skills/pm-dev-delegate/SKILL.md",
        ],
        has: &["위임자는 피위임자에게 자신과 같은 권한을 준다", "위임 방향·하네스 조합과 무관하다", "접근 권한·경로·env·볼 수 있는"],
        lacks: &[],
        from: &["test_additional_reviewer_onboarding.py::test_delegate_cards_state_equal_authority"],
    },
    Row {
        files: &["README.md"],
        has: &["부르면 도는 역할", "채널을 켜고 끄는 스위치도, 이 역할만의 별도 승인 기준도 없다", "`reviewer_cmd` 통짜 커맨드는 더 이상 읽히지 않는다", "additional_reviewer.harness=codex", "additional_reviewer.model=gpt-5.6-sol", "additional_reviewer.reasoning=max"],
        lacks: &["additional_reviewer.enabled"],
        from: &["test_additional_reviewer_onboarding.py::test_readme_documents_the_role_without_a_channel_switch"],
    },
    Row {
        files: &[".project_manager/wiki/pm_playbook.md"],
        has: &["additional_reviewer.harness=codex", "additional_reviewer.model=gpt-5.6-sol", "additional_reviewer.reasoning=max", "이 역할만 켜고 끄는 스위치는 없다", "reviewer_cmd"],
        lacks: &["additional_reviewer.enabled"],
        from: &["test_additional_reviewer_onboarding.py::test_playbook_states_the_profile_tuple_and_no_switch"],
    },
    Row {
        files: &[".project_manager/wiki/pm_role.md"],
        has: &["--reset-session-budget", "정상 마무리 ack", "이 역할만의 별도 승인 기준은 없다", "기계적 anti-loop 정지", "리뷰 라운드 상한은 연장 승인이 없고", "현재 티켓을 정지", "사용자에게 보고"],
        lacks: &["--ack-rounds", "--confirm-fix"],
        from: &["test_additional_reviewer_onboarding.py::test_pm_role_makes_cap_ack_autonomous_not_a_cost_check"],
    },
    Row {
        files: &[
            ".claude/skills/pm-review/SKILL.md+.claude/skills/pm-review/references/operational-details.md",
            "templates/claude_code/.claude/skills/pm-review/SKILL.md+templates/claude_code/.claude/skills/pm-review/references/operational-details.md",
            "templates/opencode/.claude/skills/pm-review/SKILL.md+templates/opencode/.claude/skills/pm-review/references/operational-details.md",
        ],
        has: &[
            "# /pm-review — 추가 리뷰어 교차검증", "additional reviewer", "additional_reviewer.harness=codex", "additional_reviewer.model=gpt-5.6-sol", "additional_reviewer.reasoning=max",
            "기계적 anti-loop 정지", "additional_reviewer.rounds_max", "라운드 상한 2회", "must-fix 잔존과 무관하게 차단", "발산 조기 차단", "현재 티켓을 정지", "사용자에게 보고",
            "새 티켓·분할·재설계로 남은 항목을 넘기지 않는다", "--reset-session-budget", "리뷰마다·라운드 상한 재개마다 사용자에게 비용을 다시 묻지 않는다",
        ],
        lacks: &["additional_reviewer.enabled", "--ack-rounds", "사용자가 계속을 승인한 경우에만"],
        from: &["test_additional_reviewer_onboarding.py::test_shared_pm_review_cards_use_active_role_and_the_caps"],
    },
    Row {
        files: &[
            ".claude/skills/pm-review/SKILL.md",
            "templates/claude_code/.claude/skills/pm-review/SKILL.md",
            "templates/opencode/.claude/skills/pm-review/SKILL.md",
            "templates/opencode/.opencode/command/pm-review.md",
            "templates/codex/.agents/skills/pm-review/SKILL.md",
            ".project_manager/wiki/pm_playbook.md",
            "templates/claude_code/.project_manager/wiki/pm_playbook.md",
            "templates/opencode/.project_manager/wiki/pm_playbook.md",
            "templates/codex/.project_manager/wiki/pm_playbook.md",
        ],
        has: &["canonical은 `additional_reviewer`", "개칭 전 이름 `external_review` 는 받지 않는다"],
        lacks: &["`additional_reviewer` 는 엔진 모듈 파일 이름", "read-only 호환 이름"],
        from: &["test_pm_ops_skill_discipline.py::test_review_operation_docs_keep_current_and_legacy_names_in_the_right_direction"],
    },
    // --- 위임 카드와 라운드 ---
    Row {
        files: &[".claude/skills/pm-dev-delegate/SKILL.md"],
        has: &[
            "ticket prepare", "ticket collect", "pm_principles.md", "--cluster C-<ticket-group> --role code-reviewer", "NN-developer.md", "NN-architect.md", "<prepare JSON의 copy>", "<prepare JSON의 prompt>", "spec.md", "rounds/",
            "description:", "run_in_background:", "prompt:",
        ],
        lacks: &["다음 순번의 새 라운드 파일", "pm-ticket-section", "성장 티켓 사본", "capability", "transfer-from"],
        from: &["test_claude_adapter_parity.py::test_claude_native_ticket_rounds_use_agent_contract_for_hand_spawned_roles"],
    },
    Row {
        files: &["templates/codex/.codex/agents/code-reviewer.toml"],
        has: &["NN-code-reviewer.md", "코드·board·git 수정 권한이 아니다", "PM은 위임 전후 git 상태를 감사", "지정된 라운드 파일 밖 파일 수정", "spec.md", "rounds/", "workspace-write"],
        lacks: &["pm-ticket-section", "성장 티켓 사본", "자기 절"],
        from: &["test_codex_adapter_delegation.py::test_codex_native_reviewer_can_write_only_its_round_file_by_role_contract"],
    },
    Row {
        files: &["templates/codex/.agents/skills/pm-dev-delegate/SKILL.md+templates/codex/.agents/skills/pm-dev-delegate/references/operational-details.md"],
        has: &[
            "native 위임은 raw 출력 기록에는 남지 않지만 라운드 파일에는 남는다",
            "`ticket collect --copy ... --cwd ...`로 돌려받은 뒤에만 재위임한다",
            "`ticket copies --uncollected`가 돌려받지 않은 준비를 열거한다",
            "fix 라운드면 엔진이 만든 검증 빈 양식을 accepted ID 전수로 채운다",
            "`additional_reviewer.harness`/`.model`/`.reasoning`",
        ],
        lacks: &["native 위임은 기록에 남지 않는다"],
        from: &["test_codex_adapter_delegation.py::test_codex_override_states_the_same_delegation_facts_as_canonical"],
    },
    Row {
        files: &["templates/codex/.codex/rules/default.rules"],
        has: &["[\"git\", \"add\"]", "[\"git\", \"commit\"]", "pattern = [\"git\", \"push\"]", "decision = \"allow\"", "--force", "--force-with-lease", "--delete", "--mirror", "pattern = [\"git\", \"reset\"]", "decision = \"prompt\"", "[\"rm\"]", "[\"git\", \"clean\"]"],
        lacks: &["pytest"],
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
        files: &["templates/codex/.agents/skills/pm-dev-delegate/SKILL.md"],
        has: &["custom `agent_type`과 full-history\n`fork_turns=\"all\"`은 함께 쓸 수 없다", "양의 정수"],
        lacks: &[],
        from: &["test_codex_adapter_delegation.py::test_pm_dev_delegate_custom_roles_never_use_full_history_fork"],
    },
    Row {
        files: &["templates/codex/.agents/skills/pm-dev-delegate/SKILL.md"],
        has: &[TRANSPORT_RULE, "ticket prepare --cluster C-<ticket-group> --role code-reviewer", "--role code-reviewer --cluster", "비동기로 진행"],
        lacks: &["--background", "cluster wait", "subagent_type", "run_in_background"],
        from: &["test_codex_adapter_delegation.py::test_pm_dev_delegate_documents_only_native_codex_spawn_fields"],
    },
    // --- Codex README ---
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
    // --- Claude 진입 문서 ---
    Row {
        files: &["templates/claude_code/CLAUDE.md"],
        has: &["](.project_manager/wiki/architecture.md)", "domain", "researcher", "PM_SESSION_NAME"],
        lacks: &[],
        from: &[
            "test_claude_adapter_v2_docs.py::test_claude_entry_docs_no_framework_wikilink", "test_claude_adapter_v2_docs.py::test_claude_md_links_architecture",
            "test_claude_adapter_v2_docs.py::test_claude_md_mentions_domain_layer", "test_claude_adapter_v2_docs.py::test_claude_md_mentions_researcher", "test_claude_adapter_v2_docs.py::test_claude_md_uses_pm_session_name",
        ],
    },
    Row {
        files: &["templates/claude_code/CLAUDE.lite.md"],
        has: &["](.project_manager/wiki/architecture.md)", "PM_SESSION_NAME"],
        lacks: &[],
        from: &["test_claude_adapter_v2_docs.py::test_claude_lite_links_architecture", "test_claude_adapter_v2_docs.py::test_claude_lite_uses_pm_session_name"],
    },
    // --- 위임 transport 규칙 ---
    Row {
        files: &[
            ".claude/skills/pm-dev-delegate/SKILL.md",
            "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.opencode/pm-instructions.md",
            ".project_manager/wiki/pm_playbook.md",
            "templates/opencode/.opencode/command/pm-dev-delegate.md",
            "templates/claude_code/CLAUDE.lite.md",
            "templates/opencode/AGENTS.lite.md",
            "templates/claude_code/README.md",
            "templates/opencode/README.md",
            "templates/codex/AGENTS.md",
            "templates/opencode/AGENTS.md",
            "templates/codex/README.md",
            "templates/opencode/.opencode/agents/pm.md",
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
        files: &[".claude/skills/pm-dev-delegate/SKILL.md"],
        has: &["subagent_type: developer", "subagent_type: architect", "subagent_type: code-reviewer"],
        lacks: &[],
        from: &["test_delegate_transport_rule.py::test_native_guidance_covers_design_implementation_and_review"],
    },
    Row {
        files: &["templates/codex/.agents/skills/pm-dev-delegate/SKILL.md"],
        has: &["agent_type=\"developer\"", "agent_type=\"architect\"", "agent_type=\"code-reviewer\""],
        lacks: &[],
        from: &["test_delegate_transport_rule.py::test_native_guidance_covers_design_implementation_and_review"],
    },
    Row {
        files: &["templates/opencode/.opencode/pm-instructions.md"],
        has: &["| developer | `developer` |", "| architect | `architect` |", "| code-reviewer | `code-reviewer` |"],
        lacks: &[],
        from: &["test_delegate_transport_rule.py::test_native_guidance_covers_design_implementation_and_review"],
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
    // --- 위임 설정·종결 정책 ---
    Row {
        files: &[".claude/skills/pm-dev-delegate/SKILL.md+README.md+.project_manager/wiki/pm_playbook.md"],
        has: &["native", "cross transport", "cross 위임은 통상 과금이 발생하는 유료 호출이다", "delegate.enabled"],
        lacks: &["cross-harness 판정과 위임"],
        from: &["test_delegate_channel_guard.py::test_delegation_docs_distinguish_common_mapping_from_cross_transport"],
    },
    Row {
        files: &[
            ".claude/skills/pm-dev-delegate/SKILL.md",
            "templates/claude_code/.claude/skills/pm-dev-delegate/SKILL.md",
            "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.claude/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.opencode/command/pm-dev-delegate.md",
        ],
        has: &["클래스 전수 열거 의무", "역방향 확인 의무", "결함 클래스", "전수 나열", "열거한 인스턴스 목록", "반대 방향 실패"],
        lacks: &[],
        from: &["test_delegate_class_closure_policy.py::test_all_developer_delegate_surfaces_hold_class_closure_policy", "test_delegate_class_closure_policy.py::test_claude_and_codex_delegate_wording_is_concept_equivalent"],
    },
    Row {
        files: PLAYBOOKS,
        has: &["클래스 전수 열거 의무", "역방향 확인 의무", "결함 클래스", "전수 나열", "열거한 인스턴스 목록", "반대 방향 실패", "목록이 없으면", "PM 이 반려"],
        lacks: &[],
        from: &["test_delegate_class_closure_policy.py::test_all_playbook_surfaces_hold_class_closure_policy", "test_delegate_class_closure_policy.py::test_playbook_rejects_report_without_enumerated_instance_treatment"],
    },
    Row {
        files: &[
            ".claude/skills/pm-dev-delegate/SKILL.md",
            "templates/claude_code/.claude/skills/pm-dev-delegate/SKILL.md",
            "templates/codex/.agents/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.claude/skills/pm-dev-delegate/SKILL.md",
            "templates/opencode/.opencode/command/pm-dev-delegate.md",
        ],
        has: &["발췌", "그대로", "전달", "제약 블록"],
        lacks: &[],
        from: &["test_fix_round_prescription_scope.py::test_skill_surfaces_instruct_verbatim_accepted_delivery"],
    },
    Row {
        files: &["templates/opencode/.opencode/pm-instructions.md"],
        has: &["opencode run --agent", "pm delegate", "`/pm-bootstrap", ".opencode/command/*.md", "인자를 그대로 전달한다"],
        lacks: &["대체 동작", "자체 slash command를 뜻하지 않는다"],
        from: &["test_opencode_adapter_delegation.py::test_pm_instructions_routes_cross_opencode_run_through_engine", "test_skill_entry_notation.py::test_opencode_entry_doc_states_both_true_notation_facts"],
    },
    Row {
        files: &["templates/opencode/AGENTS.md"],
        has: &["domain 지식 레이어", "pm domain list", "pm domain affected", "pm domain capture", "pm domain lint"],
        lacks: &[],
        from: &["test_opencode_adapter_v2_docs.py::test_agents_md_documents_domain_cli"],
    },
    Row {
        files: &[".claude/skills/pm-adr/SKILL.md", "templates/claude_code/.claude/skills/pm-adr/SKILL.md"],
        has: &["pm adr", "audience: pm-internal"],
        lacks: &[],
        from: &["test_pm_adr_live.py::test_pm_adr_skill_references_backbone_and_labeled"],
    },
    Row {
        files: &[".claude/skills/pm-ticket/SKILL.md", "templates/claude_code/.claude/skills/pm-ticket/SKILL.md"],
        has: &["pm board", "new", "promote", "lint", "audience: pm-internal"],
        lacks: &[],
        from: &["test_pm_ticket_live.py::test_skill_references_backbone_and_audience"],
    },
    Row {
        files: &[
            ".project_manager/wiki/pm_role.md",
            ".claude/skills/pm-handoff/SKILL.md",
            "templates/opencode/.claude/skills/pm-handoff/SKILL.md",
            "templates/opencode/.opencode/command/pm-handoff.md",
        ],
        has: &[],
        lacks: &["핵심 인계 사항", "핵심\n> 인계 사항"],
        from: &["test_pm_handoff.py::test_shipped_handoff_procedure_docs_have_no_handfill_instruction"],
    },
    Row {
        files: PLAYBOOKS,
        has: &["opencode", "`subagent`", "AGENTS.md"],
        lacks: &[],
        from: &["test_pm_playbook_harness_neutral.py::test_delegation_section_has_opencode_harness_pointer"],
    },
    // --- 검증 방법과 QA 카드 ---
    Row {
        files: skill_surfaces!("pm-qa"),
        has: &["pm board regression run", "platform[<name>]", "회귀(core)", "red/미실행", "후속", "중단", "현재 플랫폼", "wrapper를 호출하지 않는다", "릴리즈 검증 예정", "개발 완료 차단 사유가 아니다", "live-test record", "live-test check", "같은 rev", "현재 선언·명령", "백그라운드", "다른 작업 트리", "완료·통합", "릴리즈", "플랫폼", "pending", "완료된 전체 core green", "새 플랫폼 선택 옵션이나 별도 작업 큐를 만들지 않는다", "regression run --task <task>", "regression check"],
        lacks: &["--platform", "--all-platforms", "regression run --final", "/home/smahn/vm", "win11", "IdentityFile", "ssh -p", "guest@", "QEMU disk"],
        from: &[
            "test_pm_qa_contract.py::test_every_pm_qa_surface_uses_one_unscoped_backbone_call_and_no_selector_flags", "test_pm_qa_contract.py::test_t0936_background_other_tree_and_completion_boundary",
            "test_pm_qa_contract.py::test_t0936_shipped_surfaces_share_phase_contract", "test_pm_qa_contract.py::test_shipped_pm_qa_contract_contains_no_machine_specific_vm_or_ssh_details",
        ],
    },
    Row {
        files: &[
            ".claude/skills/pm-qa/references/operational-details.md",
            "templates/claude_code/.claude/skills/pm-qa/references/operational-details.md",
            "templates/codex/.agents/skills/pm-qa/references/operational-details.md",
            "templates/opencode/.claude/skills/pm-qa/references/operational-details.md",
        ],
        has: &["회귀(core):", "platform[<name>]:", "어느 행이든 red/미실행", "개발 회귀는 core만 실행", "릴리즈 live-test record", "PM_QA_RESULT_V1=", "PM_QA_PLATFORM", "PM_QA_EXPECTED_HEAD", "\"platform\"", "\"head\"", "\"status\"", "\"collected\"", "실행 시작에", "번들", "게스트 클론", "호스트 임시"],
        lacks: &["/home/smahn/vm", "win11", "IdentityFile", "ssh -p", "guest@", "QEMU disk"],
        from: &[
            "test_pm_qa_contract.py::test_every_pm_qa_report_contract_has_core_and_declared_platform_rows", "test_pm_qa_contract.py::test_shipped_notation_and_details_document_the_wrapper_protocol",
            "test_pm_qa_contract.py::test_shipped_pm_qa_contract_contains_no_machine_specific_vm_or_ssh_details",
        ],
    },
    Row {
        files: &["README.md"],
        has: &["PM_QA_RESULT_V1=", "PM_QA_PLATFORM", "PM_QA_EXPECTED_HEAD", "\"platform\"", "\"head\"", "\"status\"", "\"collected\"", "실행 시작에", "번들", "게스트 클론", "호스트 임시"],
        lacks: &[],
        from: &["test_pm_qa_contract.py::test_shipped_notation_and_details_document_the_wrapper_protocol"],
    },
    Row {
        files: &[".claude/skills/pm-release/SKILL.md", "templates/claude_code/.claude/skills/pm-release/SKILL.md"],
        has: &["백그라운드", "다른 작업 트리", "완료·통합", "릴리즈", "플랫폼", "선언 순서대로 실제 실행", "이전 green", "qa.live.cmd", "--cwd", "사용자 승인", "rc"],
        lacks: &["PM_ORCH_LIVE_RELEASE", "수집 N"],
        from: &["test_pm_qa_contract.py::test_t0936_shipped_surfaces_share_phase_contract"],
    },
    Row {
        files: &[".claude/skills/pm-regression/SKILL.md", "templates/claude_code/.claude/skills/pm-regression/SKILL.md"],
        has: &["백그라운드", "다른 작업 트리", "완료·통합", "릴리즈", "플랫폼"],
        lacks: &[],
        from: &["test_pm_qa_contract.py::test_t0936_background_other_tree_and_completion_boundary"],
    },
    // --- pm_role 알림 ---
    Row {
        files: &[".project_manager/wiki/pm_role.md"],
        has: &[
            "검증 명령은 실행하지 않고", "pm config verify <repo> <값>", "gh release create", "태그만으론 릴리즈 아님", "gh release view", "/pm-cluster-finish", "pm finish --cluster C-<ticket-group> --task <task>",
            "같은 6단계", "`none` 이면 \"시험 없음\"", "무티켓 작업 착수 전", "pm board new", "list", "--repo", "--slot",
        ],
        lacks: &["핸드오프 불가", "test_cmd", "test.cmd", "같은 7단계", "--no-pytest"],
        from: &[
            "test_pm_role_discipline_notices.py::test_handoff_and_first_turn_notices_follow_the_verify_method", "test_pm_role_discipline_notices.py::test_list_session_slot_scoping_notice_present",
            "test_pm_role_discipline_notices.py::test_release_procedure_github_release_step_is_required", "test_pm_role_discipline_notices.py::test_test_less_cluster_finish_notice_follows_the_verify_method",
            "test_pm_role_discipline_notices.py::test_unticketed_work_confirmation_notice_present",
        ],
    },
    // --- URL 캐시·검증 카드 ---
    Row {
        files: skill_surfaces!("pm-env"),
        has: &["git ls-remote", "https/ssh/file", "## verify", "verify <repo> none", "verify <repo> \"command: <명령>\"", "verify work/<repo>_<N> inherit", "정하지 않음", "cmd.exe"],
        lacks: &["URL이면 cache clone", "가 URL이면 cache clone, 경로면 pull", "git clone"],
        from: &["test_verify_shipped_docs.py::test_pm_env_card_teaches_the_verify_command_and_three_states"],
    },
    Row {
        files: &[
            ".claude/skills/pm-update/SKILL.md",
            "templates/claude_code/.claude/skills/pm-update/SKILL.md",
            "templates/opencode/.claude/skills/pm-update/SKILL.md",
            "templates/codex/.agents/skills/pm-update/SKILL.md",
            "templates/opencode/.opencode/command/pm-update.md",
        ],
        has: &["pm update --check"],
        lacks: &["./pm-update.sh", "$GIT", "protocol.allow", "credential.helper", "followRedirects", "fetch --all", "rev-parse HEAD"],
        from: &["test_pm_update_url_cache.py::test_skill_card_shell_procedure_retired"],
    },
    Row {
        files: &["templates/opencode/.project_manager/wiki/tickets/README.md"],
        has: &["--repo", "--slot", "harness-무관"],
        lacks: &["1. `CLAUDE_SESSION_NAME` 환경변수"],
        from: &["test_pm_import.py::test_opencode_tickets_readme_no_claude_specific_session_env"],
    },
    // 1.x 진입 스크립트는 없다. 채택과 갱신은 PC 에 설치한 `pm` 으로 한다.
    Row {
        files: &["README.md", "ADOPT.md", "CLAUDE.md", "templates/claude_code/README.md", "templates/codex/README.md", "templates/opencode/README.md", "templates/agy/README.md"],
        has: &[],
        lacks: &["pm-import.sh", "pm-import.cmd", "pm-config.sh", "pm-config.cmd", "pm-update.sh", "pm-update.cmd", "<manager>", "--all-targets"],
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
    // 설치 뒤 PATH 가 닿는 자리(Linux 는 그 셸, Windows 는 새 터미널)와 PC 마다 한 번인 갱신.
    Row {
        files: &["README.md"],
        has: &["`pm board lint` 가 모르는 키 (`local-conf-unknown-key`)로 알린다", "`pm update` 가 새 키로 옮기거나"],
        lacks: &["실행 시점에 멈추고", "대신 고쳐 쓰지 않으므로"],
        from: &[],
    },
    // 기록에서 뺀 하네스의 엔진 파일은 갱신이 지우고, 기록에 모르는 이름이 있으면 갱신이 멈춘다.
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
        files: PC_INSTALL_GUIDES,
        has: &[],
        lacks: &["./pm-config.sh", "./pm-update.sh", "pm-config.cmd", "pm-update.cmd", ".project_manager/bin", "adapter-drift"],
        from: &[],
    },
    Row {
        files: skill_surfaces!("pm-bootstrap"),
        has: &["## 검증 방법을 정하지 않은 저장소", "verify <repo> none", "사용자"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_bootstrap_card_has_the_first_session_procedure"],
    },
    Row {
        files: skill_surfaces!("pm-regression"),
        has: &["regression run --task <task>", "pm --home <PM 홈 절대경로>", "검증 대상 아님", "`--task` 없이 부르면", "슬롯 대여 기록을 읽을 수 없다", "rc 1", "같은 내용과 명령의 통과 기록이 있으면 다시 돌리지 않는다"],
        lacks: &["완료된 같은 HEAD·명령·작업공간의 전체 결과가 있으면 재사용한다", "슬롯 안 엔진 사본"],
        from: &["test_verify_shipped_docs.py::test_regression_cards_name_the_pm_home_engine_and_task", "test_verify_shipped_docs.py::test_regression_card_says_run_always_executes_and_reuse_goes_through_check"],
    },
    Row {
        files: ARCHITECT_CARDS,
        has: &["no_tests_reason", "./이름", "command:", "existing: <경로>", "0 인지 아닌지만"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_architect_card_knows_no_tests_reason_and_the_path_rule", "test_verify_shipped_docs.py::test_t1086_architect_contract_rule_names_existing_targets_and_the_count_rule"],
    },
    Row {
        files: skill_surfaces!("pm-dev-delegate"),
        has: &["existing: <경로>", "0 인지 아닌지만"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_t1086_architect_contract_rule_names_existing_targets_and_the_count_rule"],
    },
    Row {
        files: PLAYBOOKS,
        has: &["existing: <경로>", "0 인지 아닌지만", "글자 그대로", "pm board regression run --cwd ."],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_t1086_playbook_states_how_collect_judges_contracts", "test_verify_shipped_docs.py::test_playbook_update_step_pins_the_target_to_the_pm_home_tree"],
    },
    Row {
        files: &["templates/opencode/.opencode/agents/code-reviewer.md"],
        has: &["엔진 명령(pm board 등)은 환경 변수 없이"],
        lacks: &[],
        from: &["test_verify_shipped_docs.py::test_opencode_reviewer_encoding_note_names_only_the_engine_cli"],
    },
    // --- 위키·스킬 구조 문구 ---
    Row {
        files: &[".project_manager/wiki/README.md", "templates/claude_code/.project_manager/wiki/README.md", "templates/codex/.project_manager/wiki/README.md", "templates/opencode/.project_manager/wiki/README.md"],
        has: &[],
        lacks: &["{{"],
        from: &["test_manifest_render_token_guard.py::test_readme_has_no_operational_token"],
    },
    Row {
        files: &[
            ".claude/skills/pm-cluster-finish/SKILL.md",
            "templates/claude_code/.claude/skills/pm-cluster-finish/SKILL.md",
            "templates/codex/.agents/skills/pm-cluster-finish/SKILL.md",
            "templates/opencode/.claude/skills/pm-cluster-finish/SKILL.md",
            "templates/opencode/.opencode/command/pm-cluster-finish.md",
        ],
        has: &["종결은 슬롯을 반납하지 않는다"],
        lacks: &["슬롯 반납 → board", "머지·반납·board", "슬롯 반납·board", "| 슬롯 반납 |", "slot released"],
        from: &["test_template_scaffold_parity.py::test_finish_surfaces_say_close_keeps_slots"],
    },
    Row {
        files: &[
            ".claude/skills/pm-cluster-finish/references/operational-details.md",
            "templates/claude_code/.claude/skills/pm-cluster-finish/references/operational-details.md",
            "templates/codex/.agents/skills/pm-cluster-finish/references/operational-details.md",
            "templates/opencode/.claude/skills/pm-cluster-finish/references/operational-details.md",
            ".project_manager/wiki/pm_role.md",
            ".project_manager/wiki/pm_playbook.md",
            "templates/claude_code/.project_manager/wiki/pm_role.md",
            "templates/claude_code/.project_manager/wiki/pm_playbook.md",
            "templates/codex/.project_manager/wiki/pm_role.md",
            "templates/codex/.project_manager/wiki/pm_playbook.md",
            "templates/opencode/.project_manager/wiki/pm_role.md",
            "templates/opencode/.project_manager/wiki/pm_playbook.md",
        ],
        has: &[],
        lacks: &["슬롯 반납 → board", "머지·반납·board", "슬롯 반납·board", "| 슬롯 반납 |", "slot released"],
        from: &["test_template_scaffold_parity.py::test_finish_surfaces_say_close_keeps_slots"],
    },
    Row {
        files: &[
            "templates/claude_code/CLAUDE.md",
            "templates/claude_code/CLAUDE.lite.md",
            "templates/codex/AGENTS.md",
            "templates/opencode/AGENTS.md",
            "templates/opencode/AGENTS.lite.md",
            "templates/agy/AGENTS.md",
        ],
        has: &["pm finish"],
        lacks: &[],
        from: &["test_template_scaffold_parity.py::test_completion_guidance_uses_cluster_finish_not_direct_complete"],
    },
    Row {
        files: &[".claude/skills/spike-new/SKILL.md", "templates/claude_code/.claude/skills/spike-new/SKILL.md", "templates/opencode/.opencode/command/spike-new.md"],
        has: &["draft", "sealed", "immutable", "사인오프"],
        lacks: &[],
        from: &["test_spike_lifecycle_parity.py::test_surface_describes_adr0010_lifecycle"],
    },
    Row {
        files: &[".project_manager/wiki/raw/README.md", "templates/claude_code/.project_manager/wiki/raw/README.md", "templates/codex/.project_manager/wiki/raw/README.md", "templates/opencode/.project_manager/wiki/raw/README.md"],
        has: &["## 예외", "status: draft", "sealed", "사인오프"],
        lacks: &[],
        from: &["test_spike_lifecycle_parity.py::test_raw_readme_contains_lifecycle_exception"],
    },
];

/// 역할 카드는 판마다 출하되고 짧으며, 명령의 차례와 치환 표시를 싣지 않는다.
#[test]
fn role_cards_ship_with_every_harness_and_stay_short() {
    for name in ["claude_code", "codex", "opencode", "agy"] {
        for role in ["developer", "code-reviewer"] {
            let key = format!("templates/{name}/.project_manager/wiki/roles/{role}.md");
            let card = &docs().iter().find(|doc| doc.key == key).unwrap_or_else(|| panic!("출하 목록에 없다: {key}")).text;
            assert!(card.lines().count() <= 50 && !card.contains("{{") && !card.contains("pm session"), "{key}");
        }
    }
}

/// 초안 폴더의 옛 이름은 1.x 이전 코드(`bridge_records.rs`) 한 곳에만 있다. 제품 코드와 출하 문서 어디에도 없다.
#[test]
fn the_old_draft_folder_name_lives_only_in_the_bridge() {
    let old = concat!(".", "drafts");
    let mut found: Vec<String> = docs().iter().filter(|doc| doc.text.contains(old)).map(|doc| doc.key.clone()).collect();
    // `src` 바로 아래에서는 `lib.rs` 가 이름을 적은 파일만 빌드에 든다.
    let built = |path: &std::path::Path| {
        let library = path.with_file_name("lib.rs");
        let stem = path.file_stem().unwrap().to_string_lossy();
        !library.is_file() || std::fs::read_to_string(library).unwrap().contains(&format!("mod {stem};"))
    };
    let mut folders: Vec<PathBuf> = ["pm-core", "pm-infra", "pm-cli", "pm-pycompat"].iter().map(|name| repo_root().join("crates").join(name).join("src")).collect();
    let mut sources = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") && built(&path) {
                sources += 1;
                if std::fs::read_to_string(&path).unwrap().contains(old) {
                    found.push(path.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
        }
    }
    assert!(sources > 100 && docs().len() > 50, "{sources} {}", docs().len());
    assert_eq!(found, ["bridge_records.rs"]);
}

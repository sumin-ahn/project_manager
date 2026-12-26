//! 셸 명령 글의 추상 실행. 명령마다 실행 위치를 정하고 git, `pm`, 파일 삭제 호출과 도는 명령들을 모은다.
//!
//! 판독 규칙(낱말·이음 기호·heredoc·리다이렉션·명령 낱말)은 pm-core 함수다. 여기서는 그 결과로 이음 판정과 `cd` 추적, 글자 그대로인 변수 채우기를
//! 한다. 괄호 묶음·명령 치환 속 글은 바깥에 `cd` 가 없을 때 지금 폴더에서 도는 것으로 읽고, 있으면 위치를 정하지 못한 호출로 둔다.

use super::hand_git::{indirect_gits, indirect_lost_git, parse_git_argv, EXPANSION_CHARS};
use super::{expand_user, Guard};
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::shell_command::{
    command_name, command_word_index, cwd_change_kind, engine_invocations, indirect_executor, pm_runs, runs, runs_input, runs_text, shell_git_command, unexpanded_parameters, CwdChange,
};
use pm_core::shell_read::{
    git_bash_drive_path, hidden_target_change, merge_shell_readings, normalize_line_continuations, normalize_path_notation, shell_check, shell_segments, split_groups,
    strip_body_heads, strip_heredoc_bodies, without_redirections, Operator, ShellGitInvocation, ShellName, ShellParseResult, Syntax,
};
use pm_core::shell_removal::{indirect_file_removal_argvs, indirect_words, shell_removal_calls};
use std::path::PathBuf;

/// 판독이 지원하지 않는 제어 구문 머리 낱말(루프·case·묶음).
const UNSUPPORTED_CONTROL: &[&str] = &["while", "until", "for", "select", "case", "do", "done", "{", "}"];
/// 지원하지 않는 제어 구문 가운데 머리 낱말을 떼고 몸 명령을 읽는 것.
const CONTROL_BODY_HEADS: &[&str] = &["while", "until", "do", "{"];
/// 명령 앞에 붙을 수 있는 제어 구문의 낱말.
const CONTROL_HEADS: &[&str] = &["while", "until", "do", "{", "if", "then", "else", "elif", "!", "time"];
/// 상태를 참으로 증명하는 셸 내장 명령.
const SUCCESS_BUILTINS: &[&str] = &["true", "echo", "printf", ":"];
const FAILURE_BUILTIN: &str = "false";
const GIT_WORD: &str = "git";
/// 뒤의 실패에서 멈추게 하는 내장 명령과, 변수의 값을 바꿀 수 있는 낱말들.
const SET_BUILTIN: &str = "set";
const TEXT_BUILTINS: &[&str] = &["eval", "source", "."];
/// 조건이나 반복의 몸을 여는 낱말. 그 뒤의 대입은 돌지 않을 수 있다.
const BODY_WORDS: &[&str] = &["while", "until", "for", "select", "case", "{", "if"];

/// 실행 위치 후보(글 차례로 정렬, 겹침 없음 — Python `sorted(set, key=str)`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepoSet(Vec<PathBuf>);

impl RepoSet {
    fn one(path: PathBuf) -> RepoSet {
        RepoSet(vec![path])
    }

    fn from_paths(paths: impl IntoIterator<Item = PathBuf>) -> RepoSet {
        let mut set = RepoSet(Vec::new());
        for path in paths {
            set.insert(path);
        }
        set
    }

    fn insert(&mut self, path: PathBuf) {
        let key = path.to_string_lossy().into_owned();
        match self.0.binary_search_by(|item| item.to_string_lossy().as_ref().cmp(key.as_str())) {
            Ok(_) => {}
            Err(at) => self.0.insert(at, path),
        }
    }

    fn union(&self, other: &RepoSet) -> RepoSet {
        RepoSet::from_paths(self.0.iter().chain(other.0.iter()).cloned())
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn paths(&self) -> &[PathBuf] {
        &self.0
    }
}

/// 명령의 실행 위치.
#[derive(Clone)]
struct Location {
    repos: RepoSet,
    certain: bool,
}

/// 간단 명령 하나의 결과. `after` 는 이 명령이 끝난 뒤의 위치, `passed` 는 `cd` 가 성공했을 때의 위치다.
struct SimpleOutcome {
    after: Location,
    passed: Option<Location>,
    status: Option<bool>,
    calls: Vec<ShellGitInvocation>,
    engine_calls: Vec<ShellGitInvocation>,
}

/// 묶음 속 글이 바깥에서 받는 것.
struct Outside {
    /// 실행 위치가 지금 폴더다.
    here: bool,
    values: Vec<(String, String)>,
}

/// 한 판독(문법) 안에서 바뀌지 않는 확실성.
#[derive(Clone, Copy)]
struct Certainty {
    /// 셸 펼침·괄호 묶음·지원 밖 제어 구문이 없다.
    globally: bool,
    /// 파서가 좌표에 반영하지 못하는 대상 바꿈과, 루프 속의 `cd` 가 없다.
    structure: bool,
    /// `GIT_DIR`, `GIT_WORK_TREE` 로 대상을 바꾸는 낱말이 있다.
    redirected_git: bool,
}

/// `이름=글` 하나로 된 명령의 (이름, 값). 셸이 펼칠 글자가 든 값은 모르는 값이다.
fn literal_assignment(segment: &[String]) -> Option<(String, String)> {
    let [word] = segment else { return None };
    let (name, value) = word.split_once('=')?;
    let named = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (named && !value.contains(['$', '`', '*', '?', '[', '('])).then(|| (name.to_string(), value.to_string()))
}

/// 그 이름의 값이 글에서 한 번만 정해지는가.
fn assigned_once(name: &str, segments: &[Vec<String>], groups: &[String]) -> bool {
    let sets = |word: &str| word.strip_prefix(name).is_some_and(|rest| rest.starts_with('=') || rest.starts_with("+="));
    let words = || segments.iter().flatten();
    let runs_other_text = segments.iter().filter_map(|segment| segment.first()).any(|head| TEXT_BUILTINS.contains(&head.as_str()));
    !runs_other_text && words().filter(|word| sets(word)).count() == 1 && !words().any(|word| word == name) && !groups.iter().flat_map(|group| indirect_words(group)).any(|word| word == name || sets(&word))
}

/// 낱말 속 `$이름`, `${이름}` 을 아는 값으로 채운다.
fn filled(word: &str, values: &[(String, String)]) -> String {
    let mut text = word.to_string();
    for (name, value) in values {
        text = text.replace(&format!("${{{name}}}"), value);
        let plain = format!("${name}");
        let mut from = 0;
        while let Some(at) = text[from..].find(&plain).map(|at| at + from) {
            let end = at + plain.len();
            if text[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                from = end;
                continue;
            }
            text.replace_range(at..end, value);
            from = at + value.len();
        }
    }
    text
}

/// 실행 폴더를 바꾸는 명령이 있는가.
fn moves(segments: &[Vec<String>]) -> bool {
    let changes = |word: &String| cwd_change_kind(word).is_some();
    segments.iter().any(|segment| {
        let index = segment.iter().position(|word| !CONTROL_HEADS.contains(&word.as_str())).unwrap_or(segment.len());
        segment.get(index).is_some_and(changes)
    })
}

impl Guard<'_> {
    /// `_git_invocations_from_shell(cwd, command, shell)` — 셸 이름의 문법마다 읽어 합친다(셸을 모르면 셋 모두, 가장 엄한 판정).
    pub(crate) fn git_invocations_from_shell(&self, command: &str, shell: ShellName) -> Result<ShellParseResult, EngineError> {
        let mut readings = Vec::new();
        for syntax in shell.readings() {
            readings.push(self.shell_reading(command, *syntax)?);
        }
        let first = readings.remove(0);
        Ok(merge_shell_readings(first, readings))
    }

    /// 문법 하나로 읽은 호출 좌표.
    fn shell_reading(&self, command: &str, syntax: Syntax) -> Result<ShellParseResult, EngineError> {
        let (executable, _) = strip_heredoc_bodies(command);
        let text = normalize_line_continuations(&executable, syntax);
        let mut reading = match split_groups(&text, syntax) {
            Ok(_) => self.text_reading(&text, syntax, &Outside { here: true, values: Vec::new() })?,
            // 겹침이 너무 깊다.
            Err(_) => {
                let shallow = self.segmented_reading(&text, syntax, &[], &Outside { here: true, values: Vec::new() })?.map(|(reading, _)| reading);
                merge_shell_readings(shallow.unwrap_or_default(), vec![self.unparsable_reading(&text)])
            }
        };
        // 셸이 표준 입력으로 받아 실행하는 글이다.
        let has_body = executable.trim_end() != command.trim_end();
        if has_body {
            let segments = shell_segments(&executable, syntax).map(|parsed| parsed.segments);
            if segments.as_ref().is_none_or(|segments| segments.iter().any(|segment| runs_text(segment, self.site.os))) {
                reading.runs.extend(pm_runs(&indirect_words(command), self.site.os));
            }
            if let Some(segments) = segments.filter(|segments| segments.iter().any(|segment| runs_input(&without_redirections(segment).0, self.site.os))) {
                let kept: Vec<&str> = executable.lines().collect();
                let body: Vec<&str> = command.lines().enumerate().filter(|(at, line)| kept.get(*at).is_none_or(|kept| kept != line)).map(|(_, line)| line).collect();
                let ran = self.text_reading(&body.join("\n"), Syntax::Bash, &Outside { here: !moves(&segments), values: Vec::new() })?;
                reading = merge_shell_readings(reading, vec![ran]);
            }
        }
        Ok(reading)
    }

    /// 글 하나와 그 안의 묶음들. 겹침의 깊이는 부르는 쪽이 확인했다.
    fn text_reading(&self, text: &str, syntax: Syntax, outside: &Outside) -> Result<ShellParseResult, EngineError> {
        let Ok((outer, groups)) = split_groups(text, syntax) else { return Ok(self.unparsable_reading(text)) };
        let Some((mut result, inside)) = self.segmented_reading(&outer, syntax, &groups, outside)? else { return Ok(self.unparsable_reading(text)) };
        for group in &groups {
            let reading = self.text_reading(group, syntax, &inside)?;
            result.invocations.extend(reading.invocations);
            result.removal_invocations.extend(reading.removal_invocations);
            result.runs.extend(reading.runs);
            // 묶음이 도는지는 알 수 없다.
            result.engine_invocations.extend(reading.engine_invocations.into_iter().map(|call| ShellGitInvocation { certain: false, target_repo_certain: false, ..call }));
        }
        Ok(result)
    }

    /// 구문을 못 푼 명령 — 그 글 속 git 과 파일 삭제를 위치를 정하지 못한 호출로 올린다(판정 불가를 통과로 두지 않는다).
    fn unparsable_reading(&self, command: &str) -> ShellParseResult {
        let hidden = |argv: Vec<String>| ShellGitInvocation { cwd: self.directory.clone(), argv, certain: false, target_repo_certain: false };
        ShellParseResult {
            invocations: indirect_gits(command).into_iter().map(hidden).collect(),
            engine_invocations: Vec::new(),
            removal_invocations: indirect_file_removal_argvs(command, false, self.site.os).into_iter().map(hidden).collect(),
            runs: pm_runs(&indirect_words(command), self.site.os),
        }
    }

    /// 명령 나누기부터의 판독과, 안의 묶음이 받는 것. 나누지 못하면 None. `command` 는 묶음 속을 비운 글이다.
    fn segmented_reading(&self, command: &str, syntax: Syntax, groups: &[String], outside: &Outside) -> Result<Option<(ShellParseResult, Outside)>, EngineError> {
        let Some(mut parsed) = shell_segments(command, syntax) else { return Ok(None) };
        if syntax == Syntax::Bash && self.site.os == Os::Windows {
            // Windows 의 bash 는 Git Bash 다. 드라이브 꼴 `/c/…` 낱말을 `C:/…` 로 읽는다.
            for segment in &mut parsed.segments {
                for word in segment.iter_mut() {
                    *word = git_bash_drive_path(word);
                }
            }
        }
        let operators = parsed.operators;
        let mut segments = parsed.segments;
        let bodies = strip_body_heads(&mut segments, syntax);
        let unsupported_control = bodies || segments.iter().any(|segment| segment.first().is_some_and(|head| UNSUPPORTED_CONTROL.contains(&head.as_str())));
        let shell_words: Vec<String> = segments.iter().flatten().cloned().collect();
        let has_grouping = shell_words.iter().any(|word| (word.starts_with('(') || word.ends_with(')')) && !word.starts_with(":("));
        let moves = moves(&segments);
        let certainty = Certainty {
            globally: !command.contains(syntax.expansion_chars()) && !has_grouping && !unsupported_control,
            structure: !(unsupported_control && moves) && !hidden_target_change(&shell_words),
            redirected_git: shell_words.iter().any(|word| word.contains("GIT_DIR=") || word.contains("GIT_WORK_TREE=")),
        };

        let mut here = Location { repos: RepoSet::one(self.directory.clone()), certain: outside.here };
        // `&&` 로 이은 앞 명령이 모두 성공했을 때의 위치.
        let mut passed: Option<Location> = None;
        let mut stops_on_error = false;
        let mut values = outside.values.clone();
        // 첫 묶음보다 앞에서 정한 값만 묶음 속에서도 그 값이다.
        let mut before_groups: Option<usize> = None;
        let mut in_body = bodies;
        // 뒤로 돌리는 목록을 읽는 동안, 그 끝의 자리와 밖의 위치.
        let mut background: Option<(usize, Location)> = None;
        let mut result = ShellParseResult::default();
        let mut last_status: Option<bool> = None;
        let mut in_if_condition = false;
        let mut if_status: Option<bool> = None;
        let mut if_body_check: Option<bool> = Some(true);

        let mut i = 0;
        while i < segments.len() {
            // 파이프라인 전체는 같은 바깥 위치의 하위 셸에서 돌고 cd 가 밖으로 퍼지지 않는다.
            let mut end = i;
            while end < operators.len() && operators[end] == Operator::Pipe {
                end += 1;
            }
            let previous = if i > 0 { operators.get(i - 1).copied() } else { None };
            let mut check = shell_check(previous, last_status);
            let pipeline = end > i;
            if previous != Some(Operator::And) {
                if let Some(location) = passed.take().filter(|_| stops_on_error && previous != Some(Operator::Or)) {
                    here = location;
                }
            }
            if !matches!(previous, Some(Operator::And | Operator::Or)) {
                let last = (i..operators.len()).find(|at| !matches!(operators[*at], Operator::And | Operator::Or | Operator::Pipe));
                background = last.filter(|at| operators[*at] == Operator::Background).map(|at| (at, here.clone()));
            }
            let base = passed.clone().unwrap_or_else(|| here.clone());
            let mut group_status: Option<bool> = None;
            // 이어진 명령 가운데 하나가 받은 글을 실행하면 앞 명령의 인자도 도는 글이다.
            if pipeline && segments[i..=end].iter().any(|segment| runs_text(segment, self.site.os)) {
                result.runs.extend(segments[i..=end].iter().flat_map(|segment| pm_runs(segment, self.site.os)));
                // 표준 입력의 글을 셸로 돌리는 명령이 있으면 앞 명령의 인자가 그 글이다.
                if let Some(at) = (i + 1..=end).rev().find(|at| runs_input(&without_redirections(&segments[*at]).0, self.site.os)) {
                    let texts = segments[i..at].iter().map(|segment| segment.join(" "));
                    let hidden = texts.flat_map(|text| indirect_lost_git(&text, self.site.os)).map(|argv| ShellGitInvocation { cwd: self.directory.clone(), argv, certain: false, target_repo_certain: false });
                    result.invocations.extend(hidden);
                }
            }

            for segment in &segments[i..=end] {
                if segment.iter().any(|word| word.contains(['(', '`']) || word.contains("{}")) {
                    before_groups.get_or_insert(values.len());
                }
                in_body |= segment.iter().any(|word| BODY_WORDS.contains(&word.as_str()));
                let segment: Vec<String> = segment.iter().map(|word| filled(word, &values)).collect();
                let mut segment: &[String] = &segment;
                if unsupported_control && segment.first().is_some_and(|head| CONTROL_BODY_HEADS.contains(&head.as_str())) {
                    segment = &segment[1..];
                }
                let head = segment.first().map(String::as_str);
                let starts_if = head == Some("if");
                let starts_then = head == Some("then");
                let starts_else = head == Some("else");
                let starts_fi = head == Some("fi");
                if starts_if {
                    in_if_condition = true;
                    segment = &segment[1..];
                }
                if starts_then {
                    in_if_condition = false;
                    if_body_check = if_status;
                    segment = &segment[1..];
                    check = if_body_check;
                }
                if starts_else {
                    in_if_condition = false;
                    if_body_check = if_status.map(|status| !status);
                    segment = &segment[1..];
                    check = if_body_check;
                }
                if starts_fi {
                    in_if_condition = false;
                    if_body_check = Some(true);
                    segment = &segment[1..];
                }
                if !in_if_condition && !starts_then && !starts_else && if_body_check != Some(true) && check == Some(true) {
                    check = if_body_check;
                }
                let always = !pipeline && !in_body && background.is_none() && matches!(previous, None | Some(Operator::Seq | Operator::Newline | Operator::Background));
                if always && segment.first().is_some_and(|word| word == SET_BUILTIN) {
                    stops_on_error |= segment[1..].iter().any(|word| word == "errexit" || (word.starts_with('-') && !word.starts_with("--") && word.contains('e')));
                }
                if let Some((name, value)) = literal_assignment(segment).filter(|_| always && syntax == Syntax::Bash) {
                    if assigned_once(&name, &segments, groups) {
                        values.push((name, value));
                    }
                }

                let outcome = self.simple_command(&base, segment, check, certainty)?;
                let (without, _redirected) = without_redirections(segment);
                let words: Vec<String> = without.iter().map(|word| normalize_path_notation(word)).collect();
                result.runs.extend(runs(&words, self.site.os));
                if check != Some(false) {
                    let certain = certainty.structure && base.certain && base.repos.len() == 1;
                    if outcome.calls.is_empty() {
                        for (argv, known) in indirect_git(&words, self.site.os) {
                            result.invocations.extend(base.repos.paths().iter().map(|repo| ShellGitInvocation { cwd: repo.clone(), argv: argv.clone(), certain: false, target_repo_certain: known && certain }));
                        }
                    }
                    result.removal_invocations.extend(shell_removal_calls(base.repos.paths(), certain, &without, self.site.os));
                }
                result.invocations.extend(outcome.calls);
                result.engine_invocations.extend(outcome.engine_calls);
                group_status = outcome.status;
                if !pipeline && check != Some(false) {
                    here = outcome.after;
                    passed = outcome.passed.or(passed);
                }
                if in_if_condition {
                    if_status = outcome.status;
                }
            }

            if check != Some(false) {
                last_status = group_status;
            }
            if let Some((_, outside)) = background.take_if(|(at, _)| *at == end) {
                (here, passed) = (outside, None);
            }
            i = end + 1;
        }
        values.truncate(before_groups.unwrap_or(values.len()));
        Ok(Some((result, Outside { here: outside.here && !moves, values })))
    }

    /// 간단 명령 하나의 위치·상태를 추상 실행한다. `execute` 가 None 이면 조건부 실행이다.
    fn simple_command(&self, base: &Location, segment: &[String], execute: Option<bool>, certainty: Certainty) -> Result<SimpleOutcome, EngineError> {
        let repos = &base.repos;
        let unchanged = |status: Option<bool>, engine_calls: Vec<ShellGitInvocation>| SimpleOutcome { after: base.clone(), passed: None, status, calls: Vec::new(), engine_calls };
        if execute == Some(false) || segment.is_empty() {
            return Ok(unchanged(None, Vec::new()));
        }
        let (command, redirected) = without_redirections(segment);
        if command.is_empty() {
            return Ok(unchanged(None, Vec::new()));
        }
        // 셸 문법의 따옴표·escape 뜻을 먼저 정한 뒤 경로 구분자 표지가 든 낱말을 판정용 표기로 바꾼다.
        let command: Vec<String> = command.iter().map(|word| normalize_path_notation(word)).collect();
        if let Some(git) = shell_git_command(&command, self.site.os) {
            let argv = command[git.index..].to_vec();
            // 조건부 실행 여부와 위치 확실성은 별개다. 늘 거짓인 조건은 위에서 호출 자체를 지웠다. 절대 경로로 적은 대상은 실행 위치와 상관없다.
            let placed = certainty.structure && base.certain && repos.len() == 1 && git.certain;
            let absolute = !certainty.redirected_git && self.names_absolute_folder(&argv)?;
            let target_repo_certain = (placed || absolute) && !git.target_repo_env_override;
            let certain = certainty.globally && target_repo_certain;
            let paths = if absolute { &repos.paths()[..1] } else { repos.paths() };
            let calls = paths.iter().map(|repo| ShellGitInvocation { cwd: repo.clone(), argv: argv.clone(), certain, target_repo_certain }).collect();
            return Ok(SimpleOutcome { calls, ..unchanged(None, Vec::new()) });
        }

        let mut engine_calls = Vec::new();
        for details in engine_invocations(&command, self.site.os) {
            let unresolved_program = !unexpanded_parameters(&details.program).is_empty();
            let certain = !details.quoted && (certainty.globally || unresolved_program) && base.certain && repos.len() == 1;
            let runs = certain && command.len() - 1 - details.args.len() == command_word_index(&command, self.site.os);
            let mut argv = vec![details.program.clone()];
            argv.extend(details.args.iter().cloned());
            for repo in repos.paths() {
                engine_calls.push(ShellGitInvocation { cwd: repo.clone(), argv: argv.clone(), certain, target_repo_certain: runs });
            }
        }

        // 성공과 실패를 뒤집거나 시간을 세는 `cd` 도 자리를 옮긴다.
        let name = match command.iter().find(|word| !matches!(word.as_str(), "!" | "time")) {
            Some(word) if cwd_change_kind(word).is_some() && command[0] != *word => {
                let nowhere = Location { repos: repos.clone(), certain: false };
                return Ok(SimpleOutcome { after: nowhere, ..unchanged(None, engine_calls) });
            }
            _ => command[0].as_str(),
        };
        let proven = |value: bool| if execute == Some(true) { Some(value) } else { None };
        if name == FAILURE_BUILTIN {
            return Ok(unchanged(proven(false), engine_calls));
        }
        if SUCCESS_BUILTINS.contains(&name) {
            // 셸 내장 명령의 정상 간단 명령 꼴은 상태 0 이다(`echo … && git …` 의 실행 경로를 불필요하게 낮추지 않는다).
            return Ok(unchanged(proven(true), engine_calls));
        }
        let lost = |engine_calls| {
            let nowhere = Location { repos: repos.clone(), certain: false };
            SimpleOutcome { after: nowhere.clone(), passed: Some(nowhere), status: None, calls: Vec::new(), engine_calls }
        };
        match cwd_change_kind(name) {
            // 폴더 쌓기를 본뜨지 않는다. 실행될 수 있으면 뒤의 위치는 모른다.
            Some(CwdChange::Push | CwdChange::Pop) => return Ok(lost(engine_calls)),
            Some(CwdChange::Change) => {}
            None => return Ok(unchanged(None, engine_calls)),
        }

        let operands: Vec<&String> = command[1..].iter().filter(|value| value.as_str() != "--").collect();
        if redirected || operands.len() != 1 || operands[0].starts_with('-') || operands[0].contains(EXPANSION_CHARS) {
            // cd 가 실행될 수 있으나 지원 문법으로 대상을 하나로 증명하지 못했다.
            return Ok(lost(engine_calls));
        }
        let target_arg = PathBuf::from(expand_user(self.ctx, self.site, operands[0])?);
        let mut targets = RepoSet(Vec::new());
        let mut exist = true;
        for repo in repos.paths() {
            let target = crate::paths::resolve_lenient(&repo.join(&target_arg))?;
            exist &= crate::fs::is_dir(&target)?;
            targets.insert(target);
        }
        let passed = Location { certain: (base.certain || target_arg.is_absolute()) && targets.len() == 1, repos: targets };
        if execute == Some(true) && exist {
            return Ok(SimpleOutcome { after: passed.clone(), passed: Some(passed), status: Some(true), calls: Vec::new(), engine_calls });
        }
        // 앞 명령이 만들 폴더일 수 있다. 성공했을 때의 위치만 안다.
        let after = Location { repos: repos.union(&passed.repos), certain: false };
        Ok(SimpleOutcome { after, passed: Some(passed), status: None, calls: Vec::new(), engine_calls })
    }

    /// 마지막 `-C` 까지 읽은 대상이 절대 경로인가.
    fn names_absolute_folder(&self, argv: &[String]) -> Result<bool, EngineError> {
        let Some(parsed) = parse_git_argv(argv, self.site.os) else { return Ok(false) };
        let mut absolute = false;
        for value in &parsed.targets {
            if value.contains(EXPANSION_CHARS) {
                return Ok(false);
            }
            absolute |= PathBuf::from(expand_user(self.ctx, self.site, value)?).is_absolute();
        }
        Ok(absolute)
    }
}

/// 글을 다시 실행하는 명령(`bash -c`·`eval`·`xargs`)이 돌리는 git 과, 그 실행 위치가 이 명령의 것인지.
fn indirect_git(words: &[String], os: Os) -> Vec<(Vec<String>, bool)> {
    let index = command_word_index(words, os);
    let Some((name, mut texts)) = indirect_executor(words, index, os) else { return Vec::new() };
    if name == "start-process" {
        // PowerShell 은 인자의 목록을 쉼표로 적는다.
        texts.iter_mut().for_each(|text| *text = text.replace(',', " "));
    }
    let stays = !texts.iter().flat_map(|text| indirect_words(text)).any(|word| cwd_change_kind(&word).is_some());
    let mut found: Vec<(Vec<String>, bool)> = runs(&words[index..], os).into_iter().filter(|run| command_name(&run[0], os) == GIT_WORD).map(|run| (run, stays)).collect();
    for argv in indirect_lost_git(&texts.join(" "), os) {
        if !found.iter().any(|(run, _)| *run == argv) {
            found.push((argv, false));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_values_are_filled_in() {
        let values = vec![("S".to_string(), "/tmp/x".to_string())];
        assert_eq!(filled("$S/a", &values), "/tmp/x/a");
        assert_eq!(filled("${S}b", &values), "/tmp/xb");
        assert_eq!(filled("$SS $S", &values), "$SS /tmp/x");
        let words = |text: &str| vec![text.to_string()];
        assert_eq!(literal_assignment(&words("S=/tmp/x")), Some(("S".to_string(), "/tmp/x".to_string())));
        for unknown in ["S=$(pwd)", "S=$HOME/x", "S=a*", "1S=x", "S"] {
            assert_eq!(literal_assignment(&words(unknown)), None, "{unknown}");
        }
    }

    #[test]
    fn repo_set_keeps_text_order_without_repeats() {
        let set = RepoSet::from_paths([PathBuf::from("/a/b"), PathBuf::from("/a-b"), PathBuf::from("/a/b")]);
        assert_eq!(set.paths(), [PathBuf::from("/a-b"), PathBuf::from("/a/b")]);
    }
}

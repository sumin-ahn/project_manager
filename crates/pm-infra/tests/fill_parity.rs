//! 파이썬 대조: `tools/twoway/gen_fill_cases.py` 가 Python 판 자리 표시 치환과 자유서술 채우기(R6-04)를 입력마다 돌린 결과와 Rust 판
//! 결과가 바이트까지 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>Rust 공개 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 결과는 `json.dumps(ensure_ascii=False,
//! separators=(",", ":"))` 꼴이고 예외는 `{"raise": 이름, "text": 글}` 이다. 파일을 쓰는 함수는 시험 폴더에 입력 파일을 두고 불러 끝
//! 바이트(출하 파일은 sha256)를 맞댄다. 출하 파일 입력은 (판, 판 기준 경로)이고 이 실행 파일에 넣은 출하 바이트를 읽는다. 묶음마다
//! 시험 하나가 그 묶음 줄을 모두 대조하고, `every_bundle_has_rows` 가 묶음 목록의 묶음마다 줄이 있는지와 목록 밖 묶음이 없는지 본다.
//! 모르는 이름 줄은 실패다. 하네스는 띄우지 않는다(상한 줄 묶음은 빈 PATH 로 돌려 실행 파일을 찾지 못하게 한다).

use pm_core::exit::EngineError;
use pm_core::fill_rules::{self, FillReport};
use pm_core::install_rules::{Weight, HARNESS_TEMPLATE_DIRS, REGISTERED_HARNESSES};
use pm_core::manifest_rules::parse_manifest_text;
use pm_core::sha256::sha256_hex;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::env::Env;
use pm_infra::harness::contract::{ListingCtx, ModelListings};
use pm_infra::harness::watchdog::{Completed, TimeoutAxis, WatchdogError, WatchdogFailure};
use pm_infra::install_files::DestRoot;
use pm_infra::install_fill::{self, AutoFill, FillOutcome, ModelPath, ModelPrompt, StubStatus};
use pm_infra::install_render::{self, RenderRun};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::{ChildEnv, LaunchError, SystemClock};
use pm_infra::render::RenderCtx;
use pm_infra::shipped;
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use pm_pycompat::pyyaml::py_float_repr;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const FIXTURE: &str = include_str!("fixtures/fill_cases.hex");
const BUNDLES: [&str; 18] = [
    "exclude", "subst_map", "subst", "mark", "scan", "model", "render", "stub", "prompt", "argv", "optin", "fillharness", "choice", "limits",
    "runner", "advisory", "result", "notice",
];
const MANIFEST_REL: &str = ".project_manager/engine.manifest";
const MODEL_MANIFEST: &str = ".project_manager/wiki/pm_role.md\n";
const FILL_DOC: &str = "{{PROJECT_CONSTRAINTS}}\n{{USER_GATE_ITEMS}} x\n";
static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Row {
    bundle: &'static str,
    name: &'static str,
    args: Vec<JValue>,
    expected: String,
    line: usize,
}

fn unhex_bytes(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex")).collect()
}

fn unhex(text: &str) -> String {
    String::from_utf8(unhex_bytes(text)).expect("UTF-8 자료")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn rows() -> Vec<Row> {
    FIXTURE
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let cells: Vec<&'static str> = line.split('\t').collect();
            assert_eq!(cells.len(), 4, "자료 {}번째 줄 칸 수", index + 1);
            let args = match loads(&unhex(cells[2])).expect("입력 JSON") {
                JValue::Arr(items) => items,
                other => panic!("입력이 목록이 아님: {other:?}"),
            };
            Row { bundle: cells[0], name: cells[1], args, expected: unhex(cells[3]), line: index + 1 }
        })
        .collect()
}

/// `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`(자료에 나오는 꼴만).
fn compact(value: &JValue) -> String {
    match value {
        JValue::Null => "null".into(),
        JValue::Bool(flag) => flag.to_string(),
        JValue::Int(number) => number.to_string(),
        JValue::Str(text) => dumps_str(text),
        JValue::Arr(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        JValue::Obj(pairs) => format!("{{{}}}", pairs.iter().map(|(k, v)| format!("{}:{}", dumps_str(k), compact(v))).collect::<Vec<_>>().join(",")),
        JValue::Float(number) => py_float_repr(*number),
        other => panic!("자료에 없는 값 꼴: {other:?}"),
    }
}

/// 묶음 줄을 모두 돌려 다른 줄을 모아 한 번에 실패한다.
fn check_bundle(bundle: &str, run: fn(&Row) -> JValue) {
    let mut count = 0;
    let mut failures = Vec::new();
    for row in rows().iter().filter(|row| row.bundle == bundle) {
        count += 1;
        let actual = compact(&run(row));
        if actual != row.expected {
            failures.push(format!("{}번째 줄 {} {:?}\n  Python {}\n  Rust   {}", row.line, row.name, row.args, row.expected, actual));
        }
    }
    assert!(count > 0, "{bundle} 묶음에 줄이 없다");
    assert!(failures.is_empty(), "{bundle} 묶음 {}/{count} 줄이 다르다:\n{}", failures.len(), failures.join("\n"));
}

// ── 값 꼴 ──

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn opt_s<T: AsRef<str>>(text: Option<T>) -> JValue {
    text.map_or(JValue::Null, |text| s(text.as_ref()))
}

fn strings<S: AsRef<str>>(items: &[S]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item.as_ref())).collect())
}

fn int(number: usize) -> JValue {
    JValue::Int(number as i128)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn raised(error: &EngineError) -> JValue {
    obj(vec![("raise", s(&error.kind)), ("text", s(&error.detail))])
}

fn text(row: &Row, index: usize) -> &str {
    row.args[index].as_str().unwrap_or_else(|| panic!("{}번째 줄 {index}번째 인자가 글이 아님", row.line))
}

fn opt_text(value: &JValue) -> Option<&str> {
    match value {
        JValue::Null => None,
        other => Some(other.as_str().expect("글 또는 null")),
    }
}

fn texts(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| item.as_str().expect("글").to_string()).collect(),
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn items(value: &JValue) -> &[JValue] {
    match value {
        JValue::Arr(items) => items,
        other => panic!("목록이 아님: {other:?}"),
    }
}

fn float_of(value: &JValue) -> f64 {
    match value {
        JValue::Float(number) => *number,
        JValue::Int(number) => *number as f64,
        other => panic!("수가 아님: {other:?}"),
    }
}

/// 등록 하네스 이름을 `'static` 으로(표의 값).
fn harness_static(name: &str) -> &'static str {
    REGISTERED_HARNESSES.iter().copied().find(|known| *known == name).unwrap_or_else(|| panic!("등록 하네스가 아님: {name}"))
}

/// 판 폴더 이름을 `'static` 으로(표의 값).
fn template_dir_static(name: &str) -> &'static str {
    HARNESS_TEMPLATE_DIRS.iter().flat_map(|(_, dirs)| dirs.iter().copied()).find(|dir| *dir == name).unwrap_or_else(|| panic!("판 폴더가 아님: {name}"))
}

/// 출하 바이트(판, 판 기준 경로).
fn shipped_bytes(template_dir: &str, rel: &str) -> &'static [u8] {
    shipped::template_files(template_dir, Weight::Full)
        .unwrap()
        .into_iter()
        .find(|(key, _)| key == rel)
        .unwrap_or_else(|| panic!("출하 파일 없음: {template_dir} {rel}"))
        .1
        .bytes
}

// ── 시험 폴더·출력 ──

/// 시험 폴더(`inst` 가 대상). 끝날 때 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

impl Scratch {
    fn new() -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fill-parity-{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("inst")).unwrap();
        Scratch(dir)
    }
    fn inst(&self) -> PathBuf {
        self.0.join("inst")
    }
    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.inst(), |path, part| path.join(part))
    }
    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    fn read(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.path(rel)).unwrap()
    }
    fn pin(&self) -> DestRoot {
        DestRoot::pin(&self.inst()).unwrap()
    }
    /// `[[rel, hex]…]` 파일을 쓰고 rel 목록을 돌려준다.
    fn write_files(&self, files: &JValue) -> Vec<String> {
        items(files)
            .iter()
            .map(|pair| {
                let rel = items(pair)[0].as_str().unwrap().to_string();
                self.write(&rel, &unhex_bytes(items(pair)[1].as_str().unwrap()));
                rel
            })
            .collect()
    }
    fn files_after(&self, rels: &[String]) -> JValue {
        JValue::Arr(rels.iter().map(|rel| JValue::Arr(vec![s(rel), s(hex(&self.read(rel)))])).collect())
    }
}

#[derive(Clone, Default)]
struct Capture(Rc<RefCell<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

fn memory_out() -> (Out, Capture, Capture) {
    let (stdout, stderr) = (Capture::default(), Capture::default());
    let sink = |capture: Capture| Sink { writer: Box::new(capture), terminal: false, encoding: Encoding::Utf8 };
    (Out::new(sink(stdout.clone()), sink(stderr.clone())), stdout, stderr)
}

/// 줄마다 끝에 줄바꿈(`print` 여러 번).
fn printed<S: AsRef<str>>(lines: &[S]) -> String {
    lines.iter().map(|line| format!("{}\n", line.as_ref())).collect()
}

fn subs_of(value: &JValue) -> Vec<(String, String)> {
    items(value).iter().map(|pair| (items(pair)[0].as_str().unwrap().to_string(), items(pair)[1].as_str().unwrap().to_string())).collect()
}

fn borrowed(subs: &[(String, String)]) -> Vec<(&str, &str)> {
    subs.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect()
}

// ── 묶음 ──

fn exclude_row(row: &Row) -> JValue {
    match row.name {
        "fill_rules::sed_exclude_relpaths" => strings(&fill_rules::sed_exclude_relpaths(&parse_manifest_text(text(row, 0))).into_iter().collect::<Vec<_>>()),
        "fill_rules::should_substitute" => {
            let exclude: BTreeSet<String> = texts(&row.args[1]).into_iter().collect();
            JValue::Bool(fill_rules::should_substitute(text(row, 0), &exclude))
        }
        "fill_rules::consumption_time_tokens" => {
            let mut tokens = fill_rules::consumption_time_tokens(text(row, 0)).to_vec();
            tokens.sort();
            strings(&tokens)
        }
        other => panic!("모르는 이름: {other}"),
    }
}

fn subst_map_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::substitution_map");
    JValue::Arr(fill_rules::substitution_map(text(row, 0), text(row, 1)).iter().map(|(key, value)| strings(&[*key, value.as_str()])).collect())
}

fn subst_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::substitute_placeholders");
    let scratch = Scratch::new();
    let (rel, content, manifest, subs, shipped_case) = match text(row, 0) {
        "shipped" => {
            let dir = text(row, 1);
            (text(row, 2).to_string(), shipped_bytes(dir, text(row, 2)).to_vec(), shipped_bytes(dir, MANIFEST_REL).to_vec(), subs_of(&row.args[3]), true)
        }
        _ => (text(row, 1).to_string(), unhex_bytes(text(row, 2)), text(row, 3).as_bytes().to_vec(), subs_of(&row.args[4]), false),
    };
    scratch.write(MANIFEST_REL, &manifest);
    scratch.write(&rel, &content);
    let changed = int(install_fill::substitute_placeholders(&scratch.pin(), &borrowed(&subs), &[rel.clone()]).unwrap());
    let data = scratch.read(&rel);
    if shipped_case {
        obj(vec![("changed", changed), ("sha256", s(sha256_hex(&data)))])
    } else {
        obj(vec![("changed", changed), ("bytes", s(hex(&data)))])
    }
}

fn mark_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::run_manual_fill");
    let scratch = Scratch::new();
    let shipped_case = text(row, 0) == "shipped";
    let data = if shipped_case { shipped_bytes(text(row, 1), text(row, 2)).to_vec() } else { unhex_bytes(text(row, 1)) };
    scratch.write("doc.md", &data);
    let todos = match install_fill::run_manual_fill(&scratch.pin(), &["doc.md".to_string()]).unwrap() {
        FillReport::Marked { todos } => todos,
        FillReport::NothingToFill => Vec::new(),
        other => panic!("수동 채우기 결과가 아님: {other:?}"),
    };
    let after = scratch.read("doc.md");
    let shown = if shipped_case { ("sha256", s(sha256_hex(&after))) } else { ("bytes", s(hex(&after))) };
    obj(vec![("todos", strings(&todos)), shown])
}

fn scan_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::fill_targets");
    let scratch = Scratch::new();
    let rels = scratch.write_files(&row.args[0]);
    strings(&install_fill::fill_targets(&scratch.pin(), &rels).unwrap())
}

fn model_path_name(path: ModelPath) -> &'static str {
    match path {
        ModelPath::Inactive => "inactive",
        ModelPath::Flag => "flag",
        ModelPath::Conf => "conf",
        ModelPath::Interactive => "interactive",
        ModelPath::Todo => "todo",
    }
}

fn model_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::resolve_opencode_model");
    let scratch = Scratch::new();
    scratch.write(MANIFEST_REL, MODEL_MANIFEST.as_bytes());
    let rels = scratch.write_files(&row.args[0]);
    let listed: Option<Vec<String>> = match &row.args[5] {
        JValue::Null => None,
        other => Some(texts(other)),
    };
    let line = opt_text(&row.args[4]).unwrap_or("").to_string();
    let mut input = std::io::Cursor::new(line.into_bytes());
    let prompt = ModelPrompt { tty: matches!(row.args[3], JValue::Bool(true)), input: &mut input };
    let mut lister = || Ok(listed.clone());
    let (out, stdout, stderr) = memory_out();
    let result = install_fill::resolve_opencode_model(&scratch.pin(), &rels, opt_text(&row.args[1]), opt_text(&row.args[2]), prompt, &mut lister, &out)
        .unwrap();
    obj(vec![
        ("path", s(model_path_name(result.path))),
        ("model", opt_s(result.model)),
        ("changed", int(result.changed)),
        ("available", strings(&result.available)),
        ("note", s(result.note)),
        ("stdout", s(stdout.text())),
        ("stderr", s(stderr.text())),
        ("files", scratch.files_after(&rels)),
    ])
}

fn render_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_render::render_managed_files");
    let scratch = Scratch::new();
    scratch.write(MANIFEST_REL, text(row, 1).as_bytes());
    let rels = scratch.write_files(&row.args[0]);
    let subs = subs_of(&row.args[2]);
    let notation: BTreeMap<String, Vec<String>> =
        items(&row.args[3]).iter().map(|pair| (items(pair)[0].as_str().unwrap().to_string(), texts(&items(pair)[1]))).collect();
    let fallback = texts(&row.args[4]);
    let skill_names = texts(&row.args[5]);
    let mut listings = ModelListings::new();
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let home_root = scratch.0.join("home");
    let listing = ListingCtx { listings: RefCell::new(&mut listings), env: &env, base: &home_root, clock: Arc::new(SystemClock), interrupt: None };
    let child_env: ChildEnv = Vec::new();
    let ctx = RenderCtx { home_root: &home_root, child_env: &child_env, listing: &listing, skill_names: &skill_names };
    let dest = scratch.pin();
    let subs = borrowed(&subs);
    let run = RenderRun { ctx: &ctx, dest: &dest, subs: &subs, copied: &rels, notation: &notation, fallback: &fallback, conf: &[] };
    let (out, stdout, stderr) = memory_out();
    let result = install_render::render_managed_files(&run, &out);
    assert_eq!(stdout.text(), "");
    match result {
        Ok(changed) => obj(vec![("changed", int(changed)), ("stderr", s(stderr.text())), ("files", scratch.files_after(&rels))]),
        Err(error) => raised(&error),
    }
}

fn stub_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::ensure_playbook_local_stub");
    let scratch = Scratch::new();
    if text(row, 0) == "file" {
        scratch.write(fill_rules::PLAYBOOK_LOCAL_RELPATH, b"mine\n");
    }
    let status = match install_fill::ensure_playbook_local_stub(&scratch.pin()).unwrap() {
        StubStatus::Created => "created",
        StubStatus::Preserved => "preserved",
    };
    obj(vec![("status", s(status)), ("bytes", s(hex(&scratch.read(fill_rules::PLAYBOOK_LOCAL_RELPATH))))])
}

fn prompt_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::fill_prompt");
    let tokens = texts(&row.args[1]);
    let tokens: Vec<&str> = tokens.iter().map(String::as_str).collect();
    s(fill_rules::fill_prompt(text(row, 0), &tokens))
}

fn argv_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::fill_argv");
    match install_fill::fill_argv(text(row, 0), text(row, 1), Some(text(row, 2))) {
        Ok(argv) => strings(&argv),
        Err(error) => raised(&error),
    }
}

fn optin_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::live_harness_opted_in");
    JValue::Bool(fill_rules::live_harness_opted_in(opt_text(&row.args[0])))
}

fn fillharness_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::resolve_fill_harness");
    let selected: Vec<&'static str> = texts(&row.args[1]).iter().map(|name| harness_static(name)).collect();
    opt_s(fill_rules::resolve_fill_harness(opt_text(&row.args[0]).map(harness_static), &selected))
}

fn choice_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::parse_model_choice");
    let models = texts(&row.args[0]);
    let (lines, prompt) = fill_rules::model_choice_lines(&models);
    let line = opt_text(&row.args[1]).filter(|line| !line.is_empty());
    obj(vec![("stdout", s(format!("{}{prompt}", printed(&lines)))), ("choice", opt_s(fill_rules::parse_model_choice(&models, line)))])
}

/// 고정 현지 시각(raw 파일 이름).
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: 1_765_430_000, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 상한 줄 — 빈 폴더만 PATH 에 둬 하네스를 찾지 못하게 하고(띄우지 않는다) 표준 오류 첫 줄을 본다.
fn limits_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::run_auto_fill");
    let scratch = Scratch::new();
    scratch.write("doc.md", FILL_DOC.as_bytes());
    if let Some(conf) = opt_text(&row.args[1]) {
        scratch.write(".project_manager/local.conf", conf.as_bytes());
    }
    let empty_bin = scratch.0.join("bin");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let env = Env::from_pairs([("PATH", empty_bin.into_os_string())]);
    let dest = scratch.pin();
    let copied = vec!["doc.md".to_string()];
    let fill = AutoFill {
        dest: &dest,
        harness: harness_static(text(row, 0)),
        copied: &copied,
        env: &env,
        base: &scratch.0,
        clock: Arc::new(SystemClock),
        wall: &FixedClock,
        interrupt: None,
    };
    let (out, _stdout, stderr) = memory_out();
    let report = install_fill::run_auto_fill(&fill, &out).unwrap();
    assert!(matches!(report, FillReport::Failed { .. }), "{report:?}");
    s(stderr.text().lines().next().unwrap())
}

fn runner_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::classify_fill_run");
    let harness = text(row, 0);
    let case = &row.args[1];
    let field = |key: &str| case.get(key).and_then(JValue::as_str).unwrap_or("").to_string();
    let failure = |failure: WatchdogFailure| Err(WatchdogError::new(failure, field("stdout"), field("stderr"), None, vec![harness.to_string()]));
    let silence = || case.get("silence").filter(|value| !matches!(value, JValue::Null)).map(float_of);
    let threshold = || float_of(case.get("threshold").unwrap());
    let run = match field("kind").as_str() {
        "done" => Ok(Completed {
            argv: vec![harness.to_string()],
            returncode: case.get("rc").and_then(JValue::as_int).unwrap() as i32,
            stdout: field("stdout"),
            stderr: field("stderr"),
            silence: None,
        }),
        "idle" => failure(WatchdogFailure::Timeout { axis: TimeoutAxis::Idle, threshold: threshold(), silence: silence() }),
        "wall" => failure(WatchdogFailure::Timeout { axis: TimeoutAxis::Wall, threshold: threshold(), silence: silence() }),
        "stall" => failure(WatchdogFailure::Stall { attempts: 1, threshold: threshold(), silence: None, message: field("message") }),
        "notfound" => failure(WatchdogFailure::Launch(LaunchError::NotFound { name: harness.to_string() })),
        other => panic!("모르는 끝: {other}"),
    };
    match install_fill::classify_fill_run(harness, run).unwrap() {
        FillOutcome::Reply(reply) => obj(vec![("outcome", s("reply")), ("text", s(reply))]),
        FillOutcome::Failed(output) => obj(vec![("outcome", s("failed")), ("text", s(output))]),
    }
}

fn advisory_row(row: &Row) -> JValue {
    assert_eq!(row.name, "install_fill::fill_harness_cap_advisory");
    let scratch = Scratch::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(marker) = opt_text(&row.args[1]) {
        pairs.push((marker.to_string(), "1".to_string()));
    }
    if let Some(cap) = opt_text(&row.args[2]) {
        pairs.push(("BASH_MAX_TIMEOUT_MS".to_string(), cap.to_string()));
    }
    opt_s(install_fill::fill_harness_cap_advisory(text(row, 0), &scratch.inst(), &Env::from_pairs(pairs)).unwrap())
}

fn result_row(row: &Row) -> JValue {
    assert_eq!(row.name, "fill_rules::fill_report_lines");
    let report = match text(row, 0) {
        "nothing" => FillReport::NothingToFill,
        "marked" => FillReport::Marked { todos: texts(&row.args[1]) },
        "suggested" => FillReport::Suggested {
            harness: harness_static(text(row, 1)),
            argv: texts(&row.args[2]),
            tokens: texts(&row.args[3]).iter().map(|token| fill_rules_token(token)).collect(),
            reply: text(row, 4).to_string(),
        },
        "failed" => FillReport::Failed { harness: harness_static(text(row, 1)), argv: texts(&row.args[2]), raw_shown: text(row, 3).to_string() },
        other => panic!("모르는 결과: {other}"),
    };
    s(printed(&fill_rules::fill_report_lines(&report)))
}

/// 자유서술 토큰을 `'static` 으로(표의 값).
fn fill_rules_token(token: &str) -> &'static str {
    pm_core::install_rules::FREE_FORM_TOKENS.iter().copied().find(|known| *known == token).unwrap_or_else(|| panic!("자유서술 토큰이 아님: {token}"))
}

fn notice_row(row: &Row) -> JValue {
    match row.name {
        "fill_rules::codex_trust_lines" => s(printed(fill_rules::codex_trust_lines())),
        "fill_rules::claude_trust_lines" => s(printed(fill_rules::claude_trust_lines())),
        "install_render::kept_notice_line" => {
            let lacking: BTreeMap<String, &'static str> =
                items(&row.args[0]).iter().map(|pair| (items(pair)[0].as_str().unwrap().to_string(), template_dir_static(items(pair)[1].as_str().unwrap()))).collect();
            match install_render::kept_notice_line(&lacking) {
                None => JValue::Null,
                Some(line) => {
                    // 출하본 위치 안내 칸은 PM 판단 2 로 바뀐 글이다 — 그 앞뒤만 맞댄다.
                    let cut = line.find("들어 있지 않다.").and_then(|at| line[at..].find("출하본은 ").map(|found| at + found + "출하본은 ".len())).unwrap();
                    let tail = &line[line.find("필요한 내용을 손으로 옮긴다").unwrap()..];
                    obj(vec![("head", s(&line[..cut])), ("tail", s(tail))])
                }
            }
        }
        "fill_rules::generated_template_sibling" => opt_s(fill_rules::generated_template_sibling(text(row, 0))),
        "install_render::notation_rerender_contexts" => {
            let notation: BTreeMap<String, Vec<String>> =
                items(&row.args[0]).iter().map(|pair| (items(pair)[0].as_str().unwrap().to_string(), texts(&items(pair)[1]))).collect();
            let contexts = install_render::notation_rerender_contexts(&notation, &texts(&row.args[1]), &texts(&row.args[2]));
            JValue::Arr(contexts.iter().map(|(rel, dirs)| JValue::Arr(vec![s(rel), strings(dirs)])).collect())
        }
        other => panic!("모르는 이름: {other}"),
    }
}

#[test]
fn every_bundle_has_rows() {
    let rows = rows();
    for bundle in BUNDLES {
        assert!(rows.iter().any(|row| row.bundle == bundle), "{bundle} 묶음에 줄이 없다");
    }
    let unknown: BTreeSet<&str> = rows.iter().map(|row| row.bundle).filter(|bundle| !BUNDLES.contains(bundle)).collect();
    assert!(unknown.is_empty(), "목록 밖 묶음: {unknown:?}");
}

#[test]
fn exclude() {
    check_bundle("exclude", exclude_row);
}

#[test]
fn subst_map() {
    check_bundle("subst_map", subst_map_row);
}

#[test]
fn subst() {
    check_bundle("subst", subst_row);
}

#[test]
fn mark() {
    check_bundle("mark", mark_row);
}

#[test]
fn scan() {
    check_bundle("scan", scan_row);
}

#[test]
fn model() {
    check_bundle("model", model_row);
}

#[test]
fn render() {
    check_bundle("render", render_row);
}

#[test]
fn stub() {
    check_bundle("stub", stub_row);
}

#[test]
fn prompt() {
    check_bundle("prompt", prompt_row);
}

#[test]
fn argv() {
    check_bundle("argv", argv_row);
}

#[test]
fn optin() {
    check_bundle("optin", optin_row);
}

#[test]
fn fillharness() {
    check_bundle("fillharness", fillharness_row);
}

#[test]
fn choice() {
    check_bundle("choice", choice_row);
}

#[test]
fn limits() {
    check_bundle("limits", limits_row);
}

#[test]
fn runner() {
    check_bundle("runner", runner_row);
}

#[test]
fn advisory() {
    check_bundle("advisory", advisory_row);
}

#[test]
fn result() {
    check_bundle("result", result_row);
}

#[test]
fn notice() {
    check_bundle("notice", notice_row);
}

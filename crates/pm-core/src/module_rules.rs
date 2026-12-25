//! 모듈 문서(`type: module`)의 규칙 — 머리말 읽기, 겹침, 커밋할 때 돌릴 시험, 경계 칸 (ADR-0116).
//!
//! 파일을 읽지 않는다. 문서를 찾아 읽는 일은 `pm-infra` 의 `doc_page_store::module_docs` 가 한다.

use crate::doc_pages::{is_supported_covers_glob, path_matches_covers};
use crate::rename_rules::former_names;
use crate::session_rules::module_name_ok;
use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, BTreeSet};

/// 머리말 `type` 의 값.
pub const MODULE_TYPE: &str = "module";
const QA_ROLE: &str = "qa";
/// 고칠 수 있는 범위와 도는 시험을 정하는 칸.
const BOUND_KEYS: [&str; 6] = ["type", "repo", "role", "covers", "needs", "test"];
/// 겹친 짝 하나에 이름을 적는 파일 수.
const SHOWN_OVERLAPS: usize = 3;

const KIND_NAME: &str = "module-name";
const KIND_FIELD: &str = "module-field";
const KIND_OVERLAP: &str = "module-overlap";

/// 모듈 문서 하나. 이름은 파일 이름에서 `.md` 를 뺀 글이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDoc {
    pub name: String,
    /// PM 홈 기준 상대 경로(`/` 구분).
    pub path: String,
    pub repo: String,
    pub covers: Vec<String>,
    pub needs: Vec<String>,
    /// 없으면 시험이 없는 모듈이다.
    pub test: Option<String>,
    /// QA 의 몫을 적은 문서인가.
    pub qa: bool,
    /// 지난 이름. 새것이 뒤다.
    pub formerly: Vec<String>,
}

/// 문서의 문제 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocProblem {
    pub kind: &'static str,
    pub path: String,
    /// 그 문서의 저장소. 읽지 못했으면 빈 글이다.
    pub repo: String,
    pub text: String,
}

impl DocProblem {
    /// 이 저장소의 일을 막는 문제인가. 저장소를 읽지 못한 문서는 모든 저장소를 막는다.
    pub fn concerns(&self, repo: &str) -> bool {
        self.repo.is_empty() || self.repo == repo
    }
}

impl std::fmt::Display for DocProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.text)
    }
}

/// 비지 않은 글 하나나 그런 글의 목록.
fn texts(value: &Value) -> Option<Vec<String>> {
    let text = |value: &Value| value.as_str().map(py_strip).filter(|text| !text.is_empty()).map(str::to_string);
    match value {
        Value::Seq(items) => items.iter().map(text).collect(),
        value => text(value).map(|text| vec![text]),
    }
}

/// 머리말 하나를 읽는다. 칸의 꼴이 어긋난 것을 모두 모은다.
pub fn read_module_doc(name: &str, path: &str, front: &Value) -> Result<ModuleDoc, Vec<DocProblem>> {
    let mut problems = Vec::new();
    let repo = front.get("repo").and_then(Value::as_str).map(py_strip).unwrap_or_default().to_string();
    let mut problem = |kind, text: String| problems.push(DocProblem { kind, path: path.to_string(), repo: repo.clone(), text });
    if !module_name_ok(name) {
        problem(KIND_NAME, format!("모듈 이름 {name:?} 이 규칙에 맞지 않는다. 소문자, 숫자, `_`, `-` 로 32자까지이고 소문자나 숫자로 시작하며 `hard` 나 `-hard` 로 끝나지 않는다. 문서의 파일 이름을 바꾼다"));
    }
    if repo.is_empty() {
        problem(KIND_FIELD, "repo 에 areas.md 에 등록한 저장소 이름을 적는다".into());
    }
    let covers = front.get("covers").and_then(texts).unwrap_or_default();
    if covers.is_empty() {
        problem(KIND_FIELD, "covers 에 맡은 파일의 글롭을 하나 이상 적는다. 비지 않은 글이나 그 목록이다".into());
    }
    for glob in covers.iter().filter(|glob| !is_supported_covers_glob(glob)) {
        problem(KIND_FIELD, format!("covers 의 {glob:?} 는 받지 않는 꼴이다. 저장소 뿌리에서의 상대 경로에 `*` 와 끝의 `/**` 만 쓴다"));
    }
    let needs = match front.get("needs") {
        None => Vec::new(),
        Some(Value::Seq(items)) if items.is_empty() => Vec::new(),
        Some(value) => texts(value).unwrap_or_else(|| {
            problem(KIND_FIELD, "needs 는 모듈 이름이나 그 목록이다. 기대는 모듈이 없으면 이 줄을 지운다".into());
            Vec::new()
        }),
    };
    let test = match front.get("test") {
        None => None,
        Some(Value::Str(test)) if !py_strip(test).is_empty() && !py_strip(test).contains(['\n', '\r']) => Some(py_strip(test).to_string()),
        Some(_) => {
            problem(KIND_FIELD, "test 는 한 줄의 명령 글이다. 시험이 없는 모듈이면 이 줄을 지운다".into());
            None
        }
    };
    let qa = match front.get("role") {
        None => false,
        Some(Value::Str(role)) if role == QA_ROLE => true,
        Some(_) => {
            problem(KIND_FIELD, format!("role 은 {QA_ROLE} 만 적는다. QA 의 몫을 적은 문서가 아니면 이 줄을 지운다"));
            false
        }
    };
    let formerly = former_names(front).unwrap_or_else(|why| {
        problem(KIND_FIELD, why);
        Vec::new()
    });
    if problems.is_empty() {
        Ok(ModuleDoc { name: name.to_string(), path: path.to_string(), repo, covers, needs, test, qa, formerly })
    } else {
        Err(problems)
    }
}

/// 문서끼리의 문제 — 같은 이름의 문서 둘, 다른 모듈의 지난 이름, 등록하지 않은 저장소, 같은 저장소에 없는 `needs`, 저장소마다 둘 이상인 QA 문서.
pub fn doc_problems(docs: &[ModuleDoc], registered: &BTreeSet<String>) -> Vec<DocProblem> {
    let mut problems = Vec::new();
    for (index, doc) in docs.iter().enumerate() {
        let mut problem = |kind, text: String| problems.push(DocProblem { kind, path: doc.path.clone(), repo: doc.repo.clone(), text });
        if let Some(earlier) = docs[..index].iter().find(|other| other.name == doc.name) {
            problem(KIND_NAME, format!("모듈 {} 의 문서가 둘이다. 다른 하나는 {}", doc.name, earlier.path));
        }
        if let Some(other) = docs.iter().find(|other| other.path != doc.path && other.formerly.contains(&doc.name)) {
            problem(KIND_NAME, format!("{} 는 모듈 {} 의 지난 이름이라 쓸 수 없다. 문서의 파일 이름을 바꾼다", doc.name, other.name));
        }
        if !registered.contains(&doc.repo) {
            let known = if registered.is_empty() { "없음".to_string() } else { registered.iter().cloned().collect::<Vec<_>>().join(", ") };
            problem(KIND_FIELD, format!("repo {} 는 areas.md 에 등록한 저장소가 아니다. 등록한 저장소: {known}", doc.repo));
        }
        for need in doc.needs.iter().filter(|need| !docs.iter().any(|other| other.repo == doc.repo && other.name == **need)) {
            problem(KIND_FIELD, format!("needs 의 {need} 는 저장소 {} 의 모듈이 아니다", doc.repo));
        }
        if let Some(earlier) = docs[..index].iter().find(|other| doc.qa && other.qa && other.repo == doc.repo) {
            problem(KIND_FIELD, format!("저장소 {} 에 role: qa 인 문서가 둘이다. 다른 하나는 {}", doc.repo, earlier.path));
        }
    }
    problems
}

/// 그 파일을 맡은 문서들.
pub fn holders<'a>(docs: &'a [ModuleDoc], repo: &str, file: &str) -> Vec<&'a ModuleDoc> {
    docs.iter().filter(|doc| doc.repo == repo && path_matches_covers(file, &doc.covers)).collect()
}

/// 두 문서 이상에 든 파일. 문서의 짝마다 하나로 모으고 파일은 셋까지와 전체 수를 적는다.
pub fn overlaps(docs: &[ModuleDoc], repo: &str, files: &[String]) -> Vec<DocProblem> {
    let mut pairs: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
    for file in files {
        let holders = holders(docs, repo, file);
        for (index, doc) in holders.iter().enumerate() {
            for other in &holders[index + 1..] {
                pairs.entry((&doc.path, &other.path)).or_default().push(file);
            }
        }
    }
    pairs
        .into_iter()
        .map(|((path, other), files)| {
            let more = if files.len() > SHOWN_OVERLAPS { format!(" 등 {}개", files.len()) } else { String::new() };
            DocProblem {
                kind: KIND_OVERLAP,
                path: path.to_string(),
                repo: repo.to_string(),
                text: format!("{other} 와 같은 파일을 맡는다: {}{more}. 한 문서의 covers 에만 남긴다", files[..files.len().min(SHOWN_OVERLAPS)].join(", ")),
            }
        })
        .collect()
}

/// 커밋할 때 돌릴 시험.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestPlan {
    /// (모듈 이름, 시험 명령). 이름 차례다. 명령이 없으면 시험이 없는 모듈이다.
    Modules(Vec<(String, Option<String>)>),
    /// 저장소의 검증 명령.
    Whole,
}

/// 파일들이 드는 모듈과, `needs` 를 거꾸로 따라간 모듈의 시험. 모듈에 드는 파일이 하나도 없으면 전체다.
pub fn tests_for(docs: &[ModuleDoc], repo: &str, files: &[String]) -> TestPlan {
    let mut picked: BTreeMap<&str, &ModuleDoc> = BTreeMap::new();
    for doc in files.iter().flat_map(|file| holders(docs, repo, file)) {
        picked.insert(&doc.name, doc);
    }
    if picked.is_empty() {
        return TestPlan::Whole;
    }
    loop {
        let more: Vec<&ModuleDoc> =
            docs.iter().filter(|doc| doc.repo == repo && !picked.contains_key(doc.name.as_str()) && doc.needs.iter().any(|need| picked.contains_key(need.as_str()))).collect();
        if more.is_empty() {
            return TestPlan::Modules(picked.into_values().map(|doc| (doc.name.clone(), doc.test.clone())).collect());
        }
        picked.extend(more.into_iter().map(|doc| (doc.name.as_str(), doc)));
    }
}

/// 파일이 모두 한 모듈의 것이면 그 모듈. QA 문서의 것이면 None 이다.
pub fn only_module<'a>(docs: &'a [ModuleDoc], repo: &str, files: &[String]) -> Option<&'a ModuleDoc> {
    let mut found: Option<&ModuleDoc> = None;
    for file in files {
        match (holders(docs, repo, file).as_slice(), found) {
            ([doc], None) => found = Some(doc),
            ([doc], Some(known)) if doc.path == known.path => {}
            _ => return None,
        }
    }
    found.filter(|doc| !doc.qa)
}

/// 두 머리말에서 서로 다른 경계 칸. 어느 쪽도 모듈 문서가 아니면 없다.
pub fn changed_bounds(before: &Value, after: &Value) -> Vec<&'static str> {
    let is_module = |front: &Value| front.get("type").and_then(Value::as_str) == Some(MODULE_TYPE);
    if !is_module(before) && !is_module(after) {
        return Vec::new();
    }
    BOUND_KEYS.into_iter().filter(|key| before.get(key) != after.get(key)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyyaml::safe_load;

    fn front(text: &str) -> Value {
        safe_load(text).unwrap()
    }

    fn doc(name: &str, repo: &str, covers: &[&str], needs: &[&str], test: Option<&str>) -> ModuleDoc {
        let list = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
        ModuleDoc { name: name.into(), path: format!("d/{name}.md"), repo: repo.into(), covers: list(covers), needs: list(needs), test: test.map(str::to_string), qa: false, formerly: Vec::new() }
    }

    fn files(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn a_module_front_matter_is_read_strictly() {
        let read = |name: &str, text: &str| read_module_doc(name, "d/x.md", &front(text));
        let good = read("web-admin", "type: module\nrepo: shop\ncovers: web/**\nneeds: order\ntest: ' npm test '\nrole: qa\n").unwrap();
        assert_eq!((good.covers, good.needs, good.test.as_deref(), good.qa), (files(&["web/**"]), files(&["order"]), Some("npm test"), true));
        assert_eq!(read("a", "repo: shop\ncovers: [a/**, 'b/*.rs']\nneeds: []\n").unwrap().test, None);
        assert_eq!(read("a", "repo: shop\ncovers: a/**\nformerly: [b]\n").unwrap().formerly, files(&["b"]));
        // 어긋난 칸을 모두 모은다. 글이 아닌 `test` 를 시험 없음으로 읽지 않는다.
        let kinds = |found: Result<ModuleDoc, Vec<DocProblem>>| found.unwrap_err().iter().map(|problem| problem.kind).collect::<Vec<_>>();
        assert_eq!(kinds(read("x-hard", "covers: ['../a']\nneeds: 3\ntest: 5\nrole: pm\n")), [KIND_NAME, KIND_FIELD, KIND_FIELD, KIND_FIELD, KIND_FIELD, KIND_FIELD]);
        for bad in ["formerly: b", "test: [a, b]", "test: ''", "test:", "test: \"a\\nb\"", "covers: []", "covers: [3]", "repo: 7", "role:"] {
            let base = [("repo", "repo: shop"), ("covers", "covers: a/**")];
            let text: String = base.iter().filter(|(key, _)| !bad.starts_with(key)).map(|(_, line)| format!("{line}\n")).collect();
            assert_eq!(kinds(read("a", &format!("{text}{bad}\n"))), [KIND_FIELD], "{bad}");
        }
        for name in ["hard", "Order", "a b", "", "-a"] {
            assert_eq!(kinds(read(name, "repo: shop\ncovers: a/**\n")), [KIND_NAME], "{name:?}");
        }
    }

    #[test]
    fn documents_are_checked_against_each_other() {
        let known = BTreeSet::from(["shop".to_string()]);
        let docs = [doc("a", "shop", &["a/**"], &["b"], None), doc("b", "shop", &["b/**"], &["a"], None)];
        assert_eq!(doc_problems(&docs, &known), [], "고리는 받는다");
        let qa = |name: &str| ModuleDoc { qa: true, ..doc(name, "shop", &["t/**"], &[], None) };
        let docs = [doc("a", "shop", &["a/**"], &["pay"], None), doc("a", "web", &["a/**"], &[], None), qa("q1"), qa("q2"), doc("pay", "web", &["p/**"], &[], None)];
        let texts: Vec<String> = doc_problems(&docs, &known).into_iter().map(|problem| problem.text).collect();
        assert_eq!(texts.len(), 5, "{texts:#?}");
        assert!(texts[0].contains("needs 의 pay") && texts[1].contains("문서가 둘이다") && texts[2].contains("repo web") && texts[3].contains("role: qa"));
        // 다른 모듈의 지난 이름은 쓸 수 없고, 자기 지난 이름은 문제가 아니다.
        let moved = |name: &str, former: &[&str]| ModuleDoc { formerly: files(former), ..doc(name, "shop", &["a/**"], &[], None) };
        let found = doc_problems(&[moved("sales", &["order"]), moved("order", &["x"]), moved("pay", &["pay"])], &known);
        assert_eq!(found.len(), 1);
        assert!(found[0].kind == KIND_NAME && found[0].path == "d/order.md" && found[0].text.contains("모듈 sales 의 지난 이름"), "{found:?}");
        // 저장소가 다르면 같은 경로라도 겹치지 않는다.
        assert_eq!(overlaps(&docs[..2], "shop", &files(&["a/1", "a/2"])), []);
        let twice = [doc("a", "shop", &["a/**"], &[], None), doc("b", "shop", &["a/x/**", "b/**"], &[], None)];
        let found = overlaps(&twice, "shop", &files(&["a/1", "a/x/1", "a/x/2", "a/x/3", "a/x/4", "b/1"]));
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("d/b.md 와 같은 파일을 맡는다: a/x/1, a/x/2, a/x/3 등 4개"), "{}", found[0].text);
    }

    #[test]
    fn tests_follow_needs_backwards() {
        let docs = [
            doc("core", "shop", &["core/**"], &["cli"], Some("t core")),
            doc("infra", "shop", &["infra/**"], &["core"], None),
            doc("cli", "shop", &["cli/**"], &["infra"], Some("t cli")),
            doc("web", "shop", &["web/**"], &[], Some("t web")),
            doc("core2", "other", &["core/**"], &["core"], Some("t")),
        ];
        let names = |paths: &[&str]| match tests_for(&docs, "shop", &files(paths)) {
            TestPlan::Whole => vec!["전체".to_string()],
            TestPlan::Modules(found) => found.into_iter().map(|(name, _)| name).collect(),
        };
        assert_eq!(names(&["core/a"]), ["cli", "core", "infra"]);
        assert_eq!(names(&["web/a", "README"]), ["web"]);
        assert_eq!((names(&["README"]), names(&[])), (vec!["전체".to_string()], vec!["전체".to_string()]));
        assert_eq!(tests_for(&docs, "shop", &files(&["web/a"])), TestPlan::Modules(vec![("web".into(), Some("t web".into()))]));

        let only = |paths: &[&str]| only_module(&docs, "shop", &files(paths)).map(|doc| doc.name.as_str());
        assert_eq!((only(&["web/a", "web/b"]), only(&["web/a", "README"]), only(&["web/a", "core/a"]), only(&[])), (Some("web"), None, None, None));
        let qa = [ModuleDoc { qa: true, ..doc("tests", "shop", &["t/**"], &[], None) }];
        assert_eq!(only_module(&qa, "shop", &files(&["t/a"])), None);
    }

    #[test]
    fn bounds_are_compared_only_for_module_documents() {
        let before = front("type: module\nrepo: shop\ncovers: [a/**]\ntitle: 앞\n");
        assert_eq!(changed_bounds(&before, &front("type: module\nrepo: shop\ncovers: [a/**]\ntitle: 뒤\nupdated: 2026-01-01\n")), Vec::<&str>::new());
        assert_eq!(changed_bounds(&before, &front("type: concept\nrepo: shop\ncovers: [a/**, b/**]\ntest: t\n")), ["type", "covers", "test"]);
        assert_eq!(changed_bounds(&Value::Null, &before), ["type", "repo", "covers"], "새 모듈 문서");
        assert_eq!(changed_bounds(&front("type: concept\ncovers: [a/**]\n"), &front("type: concept\ncovers: [b/**]\n")), Vec::<&str>::new());
    }
}

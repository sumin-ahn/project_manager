//! PM 홈의 모듈 문서 읽기와 겹침, 맡은 파일이 고르는 문서(AT-011).

use crate::session_rig::{null_out, write, SessionRig};
use pm_core::module_rules::overlaps;
use pm_infra::doc_affected::{pages_for_work, touched_files, work_touches};
use pm_infra::doc_page_store::{load_pages, module_docs, page_shown};
use pm_infra::freshness_lint::DocCtx;
use pm_infra::repo_files::{list_repo_owned_files, RepoFileMode};

const DOMAIN: &str = ".project_manager/wiki/domain";

fn page(rig: &SessionRig, name: &str, front: &str) {
    write(&rig.home.root.join(format!("{DOMAIN}/{name}.md")), &format!("---\n{front}\n---\n본문\n"));
}

fn module(rig: &SessionRig, name: &str, repo: &str, covers: &str) {
    page(rig, name, &format!("title: {name}\ntype: module\nrepo: {repo}\ncovers: [{covers}]"));
}

/// 문서마다의 문제는 그 문서의 이름으로 나오고, 다른 저장소를 맡기는 데는 들지 않는다.
#[test]
fn documents_are_read_with_their_problems() {
    let rig = SessionRig::new("docs-read");
    assert!(module_docs(&rig.home).unwrap().docs.is_empty(), "문서가 없는 홈");
    module(&rig, "order", "code", "dir/**");
    module(&rig, "far", "elsewhere", "x/**");
    page(&rig, "bad", "title: 나쁨\ntype: module\nrepo: code\ncovers: [y/**]\ntest: 3");
    page(&rig, "concept", "title: 개념\ntype: concept\ncovers: [dir/**]");
    page(&rig, "tests", "title: 시험\ntype: module\nrole: qa\nrepo: code\ncovers: [t/**]");
    let found = module_docs(&rig.home).unwrap();
    assert_eq!(found.docs.iter().map(|doc| doc.name.as_str()).collect::<Vec<_>>(), ["far", "order", "tests"]);
    assert_eq!(found.unread.iter().map(|problem| problem.path.as_str()).collect::<Vec<_>>(), [format!("{DOMAIN}/bad.md")]);
    let of = |repo: &str| found.problems_of(repo).map(ToString::to_string).collect::<Vec<_>>().join("\n");
    assert!(of("code").contains("bad.md") && !of("code").contains("far.md"), "{}", of("code"));
    assert!(of("elsewhere").contains("far.md"), "{}", of("elsewhere"));
    assert_eq!((found.named("code", "order").is_some(), found.named("other", "order").is_some()), (true, false));
    assert_eq!(found.qa("code").map(|doc| doc.name.as_str()), Some("tests"));
}

/// 겹침은 슬롯이 추적하는 실제 파일로 본다. 글롭이 겹쳐도 함께 든 파일이 없으면 겹침이 아니다.
#[test]
fn overlaps_come_from_the_files_of_the_slot() {
    let rig = SessionRig::new("docs-overlap");
    module(&rig, "order", "code", "dir/**");
    module(&rig, "ledger", "code", "dir/none-*");
    let found = |rig: &SessionRig| {
        let files = rig.with_ctx(|ctx| list_repo_owned_files(ctx.git, &rig.slot(), "", RepoFileMode::Owned, ctx.out).unwrap());
        overlaps(&module_docs(&rig.home).unwrap().docs, "code", &files).iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(found(&rig), Vec::<String>::new());
    module(&rig, "ledger", "code", "dir/c.*");
    let shown = found(&rig);
    assert!(shown.len() == 1 && shown[0].contains("dir/c.txt"), "{shown:?}");
}

/// 폴더 touch 는 슬롯에서 펴서 문서를 고른다. 다른 저장소의 모듈 문서는 고르지 않고 `none` 은 파일이 없는 것이다.
#[test]
fn touches_choose_the_documents_of_the_slot() {
    let rig = SessionRig::new("docs-touch");
    module(&rig, "order", "code", "dir/**");
    module(&rig, "far", "elsewhere", "dir/**");
    module(&rig, "web", "code", "web/**");
    page(&rig, "guide", "title: 안내\ntype: guide\ncovers: [dir/c.txt]");
    let chosen = |touches: &[&str]| {
        let touches: Vec<String> = touches.iter().map(|touch| touch.to_string()).collect();
        rig.with_ctx(|ctx| {
            let docs = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
            let pages = load_pages(&pm_infra::paths::domain_dir(&ctx.home), &null_out()).unwrap();
            let found = work_touches(&docs, &touches).unwrap();
            let files = touched_files(&docs, &found.paths, "code", &rig.slot()).unwrap();
            let pages = pages_for_work(&docs, &found.paths, "code", &rig.slot(), &pages).unwrap();
            let names: Vec<String> = pages.into_iter().map(|page| page_shown(&ctx.home, page).rsplit('/').next().unwrap().to_string()).collect();
            (files, names, found.unresolved.len())
        })
    };
    let owned = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
    assert_eq!(chosen(&["dir"]), (owned(&["dir/c.txt"]), owned(&["order.md"]), 0));
    assert_eq!(chosen(&["dir/c.txt"]).1, ["guide.md", "order.md"], "모듈 문서가 아닌 문서는 경로가 맞으면 든다");
    assert_eq!(chosen(&["work/code_1/dir/c.txt"]).0, ["dir/c.txt"]);
    assert_eq!(chosen(&["none", ""]), (vec![], vec![], 0));
    assert_eq!(chosen(&["a.txt"]).1, Vec::<String>::new());
    // 풀지 못한 touch 는 버리지 않고 까닭과 함께 돌려준다.
    let (_, names, unresolved) = chosen(&["work/none_9/x.txt", "dir"]);
    assert_eq!((names, unresolved), (owned(&["order.md"]), 1));
}

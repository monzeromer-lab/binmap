//! What was built, as areas with an owner.

use binmap_core::attribution::Owner;
use binmap_web::CompressionSettings;
use binmap_web::project::discover;
use binmap_web::report::attribute;
use serde_json::json;
use std::path::{Path, PathBuf};

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

#[test]
fn every_byte_of_a_real_build_has_an_owner() {
    for name in ["web", "web-heavy"] {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus").join(name);
        let project = discover(&root).unwrap();
        if project.metafile.is_none() {
            eprintln!("corpus/{name} is not built; run `npm run build` there");
            continue;
        }
        let found = attribute(&project, CompressionSettings::default()).unwrap();
        let shipped: u64 =
            project.assets.iter().map(|asset| std::fs::metadata(&asset.path).unwrap().len()).sum();
        assert_eq!(found.attributed_bytes, shipped, "{name}");
        let sent = found.delivered.unwrap();
        assert!(sent.first > 0 && sent.first + sent.later < shipped, "{name}: {sent:?}");
        for region in found.regions.iter().filter(|region| region.owner == Owner::Dependency) {
            let way = &region.brought_in_by;
            assert!(way[0].starts_with("src/"), "{}: {way:?}", region.name);
            assert!(way[way.len() - 1].contains(&region.name), "{}: {way:?}", region.name);
        }
    }
}

fn a_build(root: &Path) {
    write(root, "package.json", r#"{ "name": "app", "devDependencies": { "esbuild": "1" } }"#);
    write(root, "dist/a.js", "let a = 1;");
    let metafile = json!({
        "inputs": {"src/a.ts": {"bytes": 20, "imports": []}},
        "outputs": {"dist/a.js": {"bytes": 10, "entryPoint": "src/a.ts", "imports": [],
            "inputs": {"src/a.ts": {"bytesInOutput": 9}}}}
    });
    write(root, "dist/meta.json", &metafile.to_string());
}

#[test]
fn a_description_of_another_build_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let read = || attribute(&discover(root.path()).unwrap(), CompressionSettings::default());
    a_build(root.path());
    let found = read().unwrap();
    assert_eq!((found.regions[0].name.as_str(), found.regions[0].bytes), ("src/a.ts", 9));
    assert_eq!(found.regions[1].owner, Owner::Compiler, "what joins the files is nobody's");

    write(root.path(), "dist/a.js", "let a = 1; let b = 2;");
    let error = read().unwrap_err().to_string();
    assert!(error.contains("two different builds"), "{error}");
}

#[test]
fn a_build_that_does_not_say_what_is_in_it_is_refused_with_the_fix() {
    let root = tempfile::tempdir().unwrap();
    let read = || attribute(&discover(root.path()).unwrap(), CompressionSettings::default());
    a_build(root.path());
    std::fs::remove_file(root.path().join("dist/meta.json")).unwrap();
    let error = read().unwrap_err().to_string();
    assert!(error.contains("metafile"), "{error}");
    std::fs::remove_dir_all(root.path().join("dist")).unwrap();
    let error = read().unwrap_err().to_string();
    assert!(error.contains("not been built"), "{error}");
}

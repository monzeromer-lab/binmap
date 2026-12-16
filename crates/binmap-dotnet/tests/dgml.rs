//! The graph the native compiler writes (`TOOLING-DOTNET §2`).
//!
//! `corpus/dotnet/native/Shop.codegen.dgml.xml` is cut from what SDK 10.0.405
//! wrote about the corpus program: the shortest way to everything that came
//! from its two libraries, as it was written. The graphs spelled out here are
//! for what that piece does not have in it.

use binmap_dotnet::dgml::{Graph, read};

fn shop() -> Graph {
    let file = "../../corpus/dotnet/native/Shop.codegen.dgml.xml";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    read(&std::fs::read(path).unwrap()).expect("a real one is read")
}

#[test]
fn something_is_found_by_the_name_it_has_in_the_source() {
    let shop = shop();
    let names = |wanted: &str| -> Vec<String> {
        shop.find(wanted).iter().map(|item| item.label.clone()).collect()
    };
    assert_eq!(names("Shop.Prices.Table.At")[0], "Prices_Shop_Prices_Table__At");
    assert_eq!(names("Reflection"), ["Reflection"], "a whole label is only itself");
    // Part of a word is not the word.
    assert!(names("Prices.Tab").is_empty());
    assert!(names("").is_empty());
    assert!(names("::").is_empty());
}

#[test]
fn why_something_is_there_is_the_way_to_it_from_a_root() {
    let shop = shop();
    let id = &shop.find("Shop.Prices.Table.At")[0].id;
    let said = shop.explain(id);
    assert!(said.starts_with("Reflection\n"), "{said}");
    assert!(said.contains("Reflectable method: [Shop]Program.<Main>(string[])"), "{said}");
    assert!(said.ends_with("──reloc──> Prices_Shop_Prices_Table__At"), "{said}");
    // It is only kept because a type is made and its interface is used. The
    // compiler has an item for the two, and nobody knows what that is.
    assert!(said.contains("──only together with──> VirtualMethodUse [Shop]Till+<Lines>"), "{said}");
    assert!(!said.contains("Primary"), "{said}");
}

#[test]
fn a_root_is_why_other_things_are_here() {
    let shop = shop();
    assert_eq!(shop.roots().len(), 17, "as many as the whole graph has");
    let root = &shop.find("Reflection")[0].id;
    assert!(shop.why(root).unwrap().is_empty());
    assert!(shop.explain(root).contains("is a root"));
    assert!(!shop.kept_by(root).is_empty());
}

#[test]
fn the_shortest_chain_is_the_one_reported() {
    // A reader wants the reason, not every reason.
    let graph = read(
        r#"<DirectedGraph>
             <Nodes>
               <Node Id="root" Label="Root" />
               <Node Id="mid" Label="Middle" />
               <Node Id="leaf" Label="Leaf" />
             </Nodes>
             <Links>
               <Link Source="root" Target="leaf" Label="Direct Call" />
               <Link Source="root" Target="mid" Label="Direct Call" />
               <Link Source="mid" Target="leaf" Label="Direct Call" />
             </Links>
           </DirectedGraph>"#
            .as_bytes(),
    )
    .unwrap();

    assert_eq!(graph.why("leaf").expect("reachable").len(), 1, "the direct route");
}

#[test]
fn a_cycle_does_not_hang_the_explanation() {
    let graph = read(
        r#"<DirectedGraph>
             <Nodes>
               <Node Id="a" Label="A" /><Node Id="b" Label="B" /><Node Id="c" Label="C" />
             </Nodes>
             <Links>
               <Link Source="a" Target="b" /><Link Source="b" Target="c" />
               <Link Source="c" Target="b" />
             </Links>
           </DirectedGraph>"#
            .as_bytes(),
    )
    .unwrap();

    assert!(graph.why("c").is_some());
    assert!(graph.why("nothing-like-this").is_none());
}

#[test]
fn an_edge_to_an_item_the_graph_never_declared_is_named_rather_than_dropped() {
    // Real in a truncated file, and dropping it would silently shorten every
    // chain that runs through it.
    let graph = read(
        r#"<DirectedGraph>
             <Nodes><Node Id="a" Label="A" /></Nodes>
             <Links><Link Source="a" Target="ghost" Label="Direct Call" /></Links>
           </DirectedGraph>"#
            .as_bytes(),
    )
    .unwrap();

    assert_eq!(graph.items.len(), 2);
    assert!(graph.items["ghost"].label.contains("does not name"), "{:?}", graph.items["ghost"]);
}

#[test]
fn an_unknown_attribute_does_not_break_the_read() {
    // §2 warns the schema is not covered by a compatibility guarantee, so a
    // new attribute must not be fatal.
    let graph = read(
        r#"<DirectedGraph>
             <Nodes><Node Id="a" Label="A" SomethingNew="42" Category="Type" /></Nodes>
             <Links><Link Source="a" Target="a" NewThing="x" /></Links>
           </DirectedGraph>"#
            .as_bytes(),
    )
    .expect("unknown attributes are ignored");
    assert_eq!(graph.items["a"].label, "A");
}

#[test]
fn xml_that_is_not_a_dependency_graph_says_how_to_produce_one() {
    let error =
        read(b"<?xml version=\"1.0\"?><project><thing/></project>").expect_err("not a DGML graph");
    assert!(error.to_string().contains("not a DGML"), "{error}");
    assert!(error.to_string().contains("IlcGenerateDgmlFile"), "{error}");
}

#[test]
fn something_that_is_not_xml_at_all_is_refused() {
    assert!(read(b"\x00\x01 binary nonsense <<<").is_err());
}

#[test]
fn a_node_with_no_label_falls_back_to_its_identifier() {
    // Better than an empty row: the id is at least something to search for.
    let graph =
        read(r#"<DirectedGraph><Nodes><Node Id="42" /></Nodes></DirectedGraph>"#.as_bytes())
            .unwrap();
    assert_eq!(graph.items["42"].label, "42");
}

#[test]
fn a_link_with_no_label_says_referenced_rather_than_inventing_a_reason() {
    let graph = read(
        r#"<DirectedGraph>
             <Nodes><Node Id="a" /><Node Id="b" /></Nodes>
             <Links><Link Source="a" Target="b" /></Links>
           </DirectedGraph>"#
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(graph.reasons[0].because, "referenced");
}

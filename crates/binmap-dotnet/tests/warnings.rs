//! Trim and AOT warnings as findings (`TOOLING-DOTNET §5`).
//!
//! The logs are what SDK 10.0.405 printed while it made `corpus/dotnet/odd`
//! into a native program, with the folder it was in called `/odd`.

use binmap_dotnet::warnings::{Kind, Warnings, parse};

const EACH_PLACE: &str = include_str!("../../../corpus/dotnet/native/each-place.log");
const ONE_FOR_A_PACKAGE: &str = include_str!("../../../corpus/dotnet/native/one-for-a-package.log");

fn places(found: &Warnings) -> Vec<(&str, Option<u32>)> {
    found.warnings.iter().map(|one| (one.code.as_str(), one.line)).collect()
}

#[test]
fn what_both_compilers_saw_is_listed_once() {
    // Seven lines: three from the C# compiler, the same three from the native
    // one, and one in a package that only the second looks into.
    assert_eq!(EACH_PLACE.matches("warning IL").count(), 7);
    let found = parse(EACH_PLACE);
    assert_eq!(
        places(&found),
        [("IL3050", None), ("IL3050", Some(8)), ("IL2057", Some(5)), ("IL2026", Some(8))]
    );
    assert!(found.has_aot() && !found.looks_aggregated);
    for warning in &found.warnings {
        assert!(warning.within.is_some(), "{warning:?}");
        assert!(!warning.message.contains(".csproj"), "{warning:?}");
        assert!(!warning.remedy().is_empty());
        assert_eq!(warning.describe().lines().count(), 1);
    }
}

#[test]
fn one_in_a_package_says_which_method_it_is_in() {
    let found = parse(EACH_PLACE);
    let inside = &found.warnings[0];
    assert_eq!(inside.file, None, "ILC is not a file");
    assert_eq!(inside.within.as_deref(), Some("Loader.Plugins.ListOf(Type)"));
    assert_eq!(inside.member.as_deref(), Some("System.Type.MakeGenericType(Type[])"));
    assert!(inside.describe().contains("in Loader.Plugins.ListOf(Type)"));
}

#[test]
fn one_line_for_a_whole_package_is_said_to_be_that() {
    let found = parse(ONE_FOR_A_PACKAGE);
    assert!(found.looks_aggregated);
    assert!(found.describe().contains("TrimmerSingleWarn"), "{}", found.describe());
    let package = found.warnings.iter().find(|one| one.code == "IL3053").unwrap();
    assert!(package.file.as_ref().unwrap().ends_with("Loader.dll"));
    assert!(package.remedy().contains("everything in that package"));
}

#[test]
fn two_on_one_line_are_two() {
    let found = parse(
        "/x/A.cs(9,1): warning IL2026: Using member 'A.B()'. [/x/A.csproj]\n\
         /x/A.cs(9,30): warning IL2026: Using member 'A.C()'. [/x/A.csproj]",
    );
    assert_eq!(found.warnings.len(), 2);
}

#[test]
fn the_two_classes_are_told_apart_by_their_code() {
    assert_eq!(Kind::of("IL2026"), Some(Kind::Trim));
    assert_eq!(Kind::of("IL3050"), Some(Kind::Aot));
    assert_eq!(Kind::of("CS0168"), None, "a C# compiler warning is not one of these");
    assert_eq!(Kind::of("IL"), None);
    assert_eq!(Kind::of("nonsense"), None);
}

#[test]
fn the_remedy_for_a_known_code_names_the_actual_route_out() {
    let warnings = parse(EACH_PLACE);

    let requires_dynamic = warnings.warnings.iter().find(|w| w.code == "IL3050").expect("IL3050");
    assert!(
        requires_dynamic.remedy().contains("JsonSerializerContext"),
        "the common source-generated replacement: {}",
        requires_dynamic.remedy()
    );

    let unrecognized = warnings.warnings.iter().find(|w| w.code == "IL2057").expect("IL2057");
    assert!(
        unrecognized.remedy().contains("DynamicallyAccessedMembers"),
        "{}",
        unrecognized.remedy()
    );
}

#[test]
fn a_code_with_no_specific_remedy_still_gets_its_classs_advice() {
    let warnings =
        parse("/x/A.cs(1,1): warning IL2999: something new in a later SDK. [/x/A.csproj]");
    assert_eq!(warnings.warnings.len(), 1);
    assert!(!warnings.warnings[0].remedy().is_empty());
    assert!(warnings.warnings[0].remedy().contains("source generator"));
}

#[test]
fn a_build_log_full_of_other_things_yields_only_warnings() {
    // A build log contains plenty that is not a warning, and a line that does
    // not match is skipped rather than guessed at.
    let noisy = parse(
        "Determining projects to restore...\n\
         error CS0103: The name 'x' does not exist\n\
         /x/A.cs(3,1): warning CS0168: variable declared but never used\n\
         /x/A.cs(9,1): warning IL2026: Using member 'Foo.Bar()' which has ... [/x/A.csproj]\n\
         Build succeeded.",
    );
    assert_eq!(noisy.warnings.len(), 1, "{:?}", noisy.warnings);
    assert_eq!(noisy.warnings[0].code, "IL2026");
}

#[test]
fn a_warning_with_a_line_but_no_column_is_read() {
    let warnings = parse("/x/A.cs(42): warning IL2026: Using member 'Foo.Bar()'.");
    assert_eq!(warnings.warnings[0].line, Some(42));
    assert_eq!(warnings.warnings[0].column, None);
}

#[test]
fn nothing_in_produces_nothing_out_rather_than_a_false_positive() {
    let empty = parse("");
    assert!(empty.warnings.is_empty());
    assert!(!empty.looks_aggregated, "no warnings is not aggregated warnings");
    assert!(!empty.has_aot());
}

#[test]
fn msbuilds_project_trailer_is_stripped_from_the_message() {
    // `[/path/to/the.csproj]` is appended to every warning in a multi-project
    // build. It is identical on every line, so it is noise in a list and
    // carries nothing the file path does not.
    let warnings = parse("/x/A.cs(9,1): warning IL2026: Using member 'Foo.Bar()'. [/x/App.csproj]");
    assert_eq!(warnings.warnings[0].message, "Using member 'Foo.Bar()'.");
    assert!(!warnings.warnings[0].describe().contains(".csproj"));
}

#[test]
fn a_message_that_legitimately_ends_in_a_bracket_is_not_truncated() {
    // A generic type's message ends in `]`, and stripping blindly would eat
    // part of the type name.
    let warnings = parse("/x/A.cs(9,1): warning IL2026: Using member 'Foo.Bar(System.Int32[])'");
    assert!(
        warnings.warnings[0].message.ends_with("System.Int32[])'"),
        "{}",
        warnings.warnings[0].message
    );
}

//! The ways to publish, from what MSBuild said of real projects.

use binmap_dotnet::configuration::{DeploymentShape, Own, SWITCHES, others};

/// What SDK 10.0.405 answered about `corpus/dotnet/shop`, with the properties
/// it was given added to it.
fn own(properties: &[(&str, &str)]) -> Own {
    let mut all = std::collections::BTreeMap::from([
        ("PublishAot", ""),
        ("PublishTrimmed", ""),
        ("PublishSingleFile", ""),
        ("PublishReadyToRun", ""),
        ("SelfContained", "false"),
        ("RuntimeIdentifier", ""),
        ("NETCoreSdkRuntimeIdentifier", "linux-x64"),
        ("InvariantGlobalization", ""),
    ]);
    all.extend(properties.iter().copied());
    let text = serde_json::json!({ "Properties": all }).to_string();
    Own::read(&format!("a line before it\n{text}")).expect("it is what MSBuild prints")
}

fn commands(own: &Own) -> Vec<String> {
    others(own).iter().map(|one| one.flags(own).join(" ")).collect()
}

#[test]
fn an_ordinary_project_is_published_every_other_way() {
    assert_eq!(
        commands(&own(&[])),
        [
            "-r linux-x64 --self-contained",
            "-r linux-x64 -p:PublishSingleFile=true --self-contained",
            "-r linux-x64 -p:PublishTrimmed=true",
            "-r linux-x64 -p:PublishReadyToRun=true --self-contained",
            "-r linux-x64 -p:PublishAot=true",
            "-r linux-x64 -p:PublishAot=true -p:OptimizationPreference=Size",
            "-r linux-x64 -p:PublishAot=true -p:InvariantGlobalization=true",
            "-r linux-x64 -p:PublishAot=true -p:StackTraceSupport=false",
            "-r linux-x64 -p:PublishAot=true -p:OptimizationPreference=Size \
             -p:InvariantGlobalization=true -p:StackTraceSupport=false",
        ]
    );
}

#[test]
fn what_a_project_says_already_is_turned_off_for_the_others_and_not_said_again() {
    // With PublishAot in the project, the SDK answers the next three itself.
    let native = own(&[
        ("PublishAot", "true"),
        ("PublishTrimmed", "true"),
        ("SelfContained", "true"),
        ("RuntimeIdentifier", "linux-x64"),
        ("InvariantGlobalization", "true"),
    ]);
    assert_eq!(native.configuration().shape, DeploymentShape::NativeAot);
    let commands = commands(&native);
    assert_eq!(commands[0], "-p:PublishAot=false -p:PublishTrimmed=false --no-self-contained");
    assert!(commands.contains(&"-p:OptimizationPreference=Size".to_string()), "{commands:?}");
    assert!(commands.iter().all(|flags| !flags.contains("InvariantGlobalization")));
}

#[test]
fn every_way_says_what_it_gives_up_and_the_project_as_it_is_gives_up_nothing() {
    let own = own(&[]);
    assert!(own.configuration().gives_up(&own).is_empty());
    for one in others(&own) {
        assert!(one.gives_up(&own).iter().any(|cost| !cost.is_empty()), "{}", one.name());
    }
    assert!(DeploymentShape::Trimmed.costs().contains("Reflection"));
    let all = others(&own).pop().unwrap().gives_up(&own);
    assert!(SWITCHES.iter().all(|switch| all.iter().any(|cost| cost == switch.costs)));
}

#[test]
fn no_two_have_one_name() {
    let own = own(&[]);
    let mut all = others(&own);
    all.push(own.configuration());
    let names: std::collections::BTreeSet<String> = all.iter().map(|one| one.name()).collect();
    assert_eq!(names.len(), all.len());
}

#[test]
fn an_answer_that_is_not_one_is_not_taken_for_a_project_that_says_nothing() {
    assert_eq!(Own::read("MSBUILD : error MSB1009: Project file does not exist."), None);
    assert_eq!(Own::read("{}"), None);
}

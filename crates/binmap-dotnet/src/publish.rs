//! The command that publishes a program some way, into a folder of ours.

use crate::configuration::{Configuration, Own};
use std::path::Path;

/// For every run of `dotnet`: in words that can be read here, saying nothing
/// to Microsoft, and leaving nothing running behind it.
pub const ENVIRONMENT: [(&str, &str); 6] = [
    ("DOTNET_CLI_UI_LANGUAGE", "en"),
    ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
    ("DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE", "1"),
    ("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false"),
    ("DOTNET_NOLOGO", "1"),
    ("MSBUILDDISABLENODEREUSE", "1"),
];

/// Ask MSBuild what a project says about itself. Builds nothing.
pub fn question(manifest: &Path) -> Vec<String> {
    let mut arguments = vec!["msbuild".to_string(), manifest.display().to_string()];
    arguments
        .extend(["-nologo", "-p:Configuration=Release", "-p:_IsPublishing=true"].map(String::from));
    arguments.extend(Own::asked());
    arguments
}

/// Where the result of `arguments` is, under the folder given to it.
pub const RESULT: &str = "out";

/// Publish it, with everything that is written on the way in one folder, and
/// with the packages that are on this computer.
pub fn arguments(manifest: &Path, folder: &Path, flags: &[String]) -> Vec<String> {
    let folder = folder.display();
    let mut arguments = vec!["publish".to_string(), manifest.display().to_string()];
    arguments.extend(["-c", "Release"].map(String::from));
    arguments.extend(flags.iter().cloned());
    arguments.extend([
        "--artifacts-path".into(),
        folder.to_string(),
        // A project can say where it is published to. Not here.
        "-o".into(),
        format!("{folder}/{RESULT}"),
        // A folder with nothing in it, so nothing is downloaded.
        format!("-p:RestoreSources={folder}"),
        // This one is the project's, and another platform changes it.
        "-p:RestorePackagesWithLockFile=false".into(),
        format!("-p:NuGetLockFilePath={folder}/packages.lock.json"),
        // Each place that may go wrong, and not one line for a whole package.
        "-p:TrimmerSingleWarn=false".into(),
        "-p:UseSharedCompilation=false".into(),
        "-tl:off".into(),
    ]);
    arguments
}

/// The same for somebody to run themselves, in the project's folder.
pub fn by_hand(manifest: &Path, root: &Path, configuration: &Configuration, own: &Own) -> String {
    let manifest = manifest.strip_prefix(root).unwrap_or(manifest).display().to_string();
    let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
    let manifest = match manifest.chars().all(plain) {
        true => manifest,
        false => format!("'{}'", manifest.replace('\'', r"'\''")),
    };
    format!("dotnet publish {manifest} -c Release {}", configuration.flags(own).join(" "))
}

/// Why a publish failed, in a sentence.
pub fn failure(said: &str) -> String {
    let errors: Vec<&str> = said.lines().filter(|line| line.contains("error ")).collect();
    let mut missing: Vec<&str> = errors
        .iter()
        .filter_map(|line| {
            let rest = line
                .split_once("Unable to resolve '")
                .or_else(|| line.split_once("Unable to find package "))?
                .1;
            rest.split([' ', '\'']).next().map(|name| name.trim_end_matches('.'))
        })
        .collect();
    missing.sort_unstable();
    missing.dedup();
    if !missing.is_empty() {
        return format!(
            "it needs packages that are not on this computer: {}. Binmap downloads nothing, and \
             dotnet publish does, so run that yourself once",
            missing.join(", ")
        );
    }
    let Some(first) = errors.first() else {
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        return last.unwrap_or("dotnet publish failed and said nothing").trim().to_string();
    };
    // Where it is comes first, and the project it is about last.
    let message = first.split_once("error ").map_or(*first, |(_, message)| message);
    message.rsplit_once(" [").map_or(message, |(message, _)| message).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_that_is_missing_is_named_once() {
        let line = "/a/App.csproj : error NU1100: Unable to resolve \
                    'Microsoft.DotNet.ILCompiler (>= 10.0.16)' for 'net10.0'. [/a/App.csproj]";
        let said = failure(&format!("{line}\n{line}\n"));
        assert!(said.contains("on this computer: Microsoft.DotNet.ILCompiler. Binmap"), "{said}");
    }

    #[test]
    fn an_error_is_said_without_where_it_is_twice() {
        let said = failure("x\n/a/P.cs(5,1): error CS1002: ; expected [/a/App.csproj]\ny");
        assert_eq!(said, "CS1002: ; expected");
        assert_eq!(failure(""), "dotnet publish failed and said nothing");
    }
}

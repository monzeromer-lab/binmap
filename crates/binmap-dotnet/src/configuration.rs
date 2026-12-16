//! The ways a C# program can be published, and what each gives up
//! (`TOOLING-DOTNET §3`).
//!
//! `§3.5` names the question: **"What would going AOT actually cost and save
//! us?"** So the shape it ships in is the first axis. On top of the native one,
//! the few settings that a real program got smaller by are tried as well.
//!
//! Nothing is written into a project. Each is a command, and only says what is
//! different from what the project says already.
//!
//! The property names and the effects were checked with SDK 10.0.405. The
//! design has `IlcOptimizationPreference`, which that compiler ignores:
//! `OptimizationPreference` is the one it reads.

use serde::{Deserialize, Serialize};

/// The form the program ships in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DeploymentShape {
    /// .NET is expected to be installed already.
    FrameworkDependent,
    /// .NET ships with the program.
    SelfContained,
    /// The same, as one file.
    SingleFile,
    /// Self-contained, without the code that nothing seems to use.
    Trimmed,
    /// Self-contained, with machine code beside the IL.
    ReadyToRun,
    /// Compiled to machine code. No runtime and no JIT.
    NativeAot,
}

use DeploymentShape::*;

impl DeploymentShape {
    pub const ALL: [Self; 6] =
        [FrameworkDependent, SelfContained, SingleFile, Trimmed, ReadyToRun, NativeAot];

    pub fn label(self) -> &'static str {
        match self {
            FrameworkDependent => "framework-dependent",
            SelfContained => "self-contained",
            SingleFile => "single-file",
            Trimmed => "trimmed",
            ReadyToRun => "ReadyToRun",
            NativeAot => "NativeAOT",
        }
    }

    /// The properties that make it this shape and not another. `None` where
    /// the SDK decides by itself.
    fn wants(self) -> [(Property, Option<bool>); 5] {
        let [aot, trimmed, single, ready, carries] = match self {
            FrameworkDependent => [false; 5].map(Some),
            SelfContained => [false, false, false, false, true].map(Some),
            SingleFile => [false, false, true, false, true].map(Some),
            Trimmed => [Some(false), Some(true), Some(false), Some(false), None],
            ReadyToRun => [false, false, false, true, true].map(Some),
            NativeAot => [Some(true), None, Some(false), Some(false), None],
        };
        [
            (Property::Aot, aot),
            (Property::Trimmed, trimmed),
            (Property::SingleFile, single),
            (Property::ReadyToRun, ready),
            (Property::SelfContained, carries),
        ]
    }

    /// What it gives up that is not bytes.
    pub fn costs(self) -> &'static str {
        match self {
            FrameworkDependent => "It needs .NET installed on the machine that runs it.",
            SelfContained => "It carries all of .NET.",
            SingleFile => "Code that looks for a file beside its assembly does not find it.",
            Trimmed => {
                "Code that nothing seems to use is left out. Reflection is where that goes wrong, \
                 and only when the program runs."
            }
            ReadyToRun => {
                "Your assemblies have machine code as well as their own, for a faster start and \
                 not for size."
            }
            NativeAot => {
                "It cannot make or load code while it runs, and reflection finds only what was \
                 kept. Some libraries do not work like this."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Property {
    Aot,
    Trimmed,
    SingleFile,
    ReadyToRun,
    SelfContained,
}

impl Property {
    const fn name(self) -> &'static str {
        match self {
            Self::Aot => "PublishAot",
            Self::Trimmed => "PublishTrimmed",
            Self::SingleFile => "PublishSingleFile",
            Self::ReadyToRun => "PublishReadyToRun",
            Self::SelfContained => "SelfContained",
        }
    }
}

/// A part of .NET that can be left out of a native program, or another way to
/// compile it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Switch {
    pub property: &'static str,
    pub value: &'static str,
    /// What stops working. Never empty, because a switch shown with only its
    /// saving is one someone will flip and regret.
    pub costs: &'static str,
}

/// `§3.2` lists more. On a native program the others are off already, or made
/// no difference to a real one.
pub const SWITCHES: &[Switch] = &[
    Switch {
        property: "OptimizationPreference",
        value: "Size",
        costs: "It is compiled to be small, so some of it runs slower.",
    },
    Switch {
        property: "InvariantGlobalization",
        value: "true",
        costs: "Sorting, casing, dates and numbers are the same for every language, so a Turkish \
                dotted i is wrong.",
    },
    Switch {
        property: "StackTraceSupport",
        value: "false",
        costs: "Errors no longer say which methods they came through.",
    },
];

/// What a project says about how it is published, as MSBuild works it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    said: std::collections::BTreeMap<String, String>,
}

impl Own {
    /// What to ask MSBuild for.
    pub fn asked() -> Vec<String> {
        let shapes = NativeAot.wants().map(|(property, _)| property.name());
        let switches = SWITCHES.iter().map(|switch| switch.property);
        let rest = ["RuntimeIdentifier", "NETCoreSdkRuntimeIdentifier"];
        let all = shapes.into_iter().chain(switches).chain(rest);
        all.map(|property| format!("-getProperty:{property}")).collect()
    }

    /// What it answered.
    pub fn read(answer: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(rename = "Properties")]
            said: std::collections::BTreeMap<String, String>,
        }
        // Something else may be printed before it.
        let from = answer.find('{')?;
        let Answer { said } = serde_json::from_str(&answer[from..]).ok()?;
        said.contains_key("NETCoreSdkRuntimeIdentifier").then_some(Self { said })
    }

    fn says(&self, property: &str) -> &str {
        self.said.get(property).map_or("", String::as_str)
    }

    fn has(&self, property: Property) -> bool {
        self.says(property.name()).eq_ignore_ascii_case("true")
    }

    fn shape(&self) -> DeploymentShape {
        match () {
            () if self.has(Property::Aot) => NativeAot,
            () if self.has(Property::Trimmed) => Trimmed,
            () if self.has(Property::SingleFile) => SingleFile,
            () if self.has(Property::ReadyToRun) => ReadyToRun,
            () if self.has(Property::SelfContained) => SelfContained,
            () => FrameworkDependent,
        }
    }

    /// The project as it is.
    pub fn configuration(&self) -> Configuration {
        let set = |switch: &&Switch| self.says(switch.property).eq_ignore_ascii_case(switch.value);
        Configuration { shape: self.shape(), switches: SWITCHES.iter().filter(set).collect() }
    }
}

/// One way to publish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Configuration {
    pub shape: DeploymentShape,
    pub switches: Vec<&'static Switch>,
}

impl Configuration {
    /// What `dotnet publish` has to be told, beyond what the project says.
    pub fn flags(&self, own: &Own) -> Vec<String> {
        let mut flags: Vec<String> = self
            .shape
            .wants()
            .into_iter()
            .filter_map(|(property, wanted)| Some((property, wanted?)))
            .filter(|(property, wanted)| own.has(*property) != *wanted)
            .map(|(property, wanted)| match (property, wanted) {
                (Property::SelfContained, true) => "--self-contained".into(),
                (Property::SelfContained, false) => "--no-self-contained".into(),
                _ => format!("-p:{}={wanted}", property.name()),
            })
            .collect();
        // Every shape but the first is for one platform. It may be another
        // setting being changed that said which, so it is said again.
        if !flags.is_empty() && self.shape != FrameworkDependent {
            let platform = match own.says("RuntimeIdentifier") {
                "" => own.says("NETCoreSdkRuntimeIdentifier"),
                platform => platform,
            };
            flags.splice(0..0, ["-r".into(), platform.into()]);
        }
        let new = |switch: &&&Switch| !own.says(switch.property).eq_ignore_ascii_case(switch.value);
        flags.extend(
            self.switches
                .iter()
                .filter(new)
                .map(|switch| format!("-p:{}={}", switch.property, switch.value)),
        );
        flags
    }

    /// A stable name, used as a directory and a session key.
    pub fn name(&self) -> String {
        let switches = self.switches.iter().map(|switch| switch.property);
        let parts: Vec<&str> = std::iter::once(self.shape.label()).chain(switches).collect();
        parts.join("-").to_lowercase()
    }

    /// As the list of builds reads them.
    pub fn settings(&self) -> Vec<(String, String)> {
        std::iter::once(("publish", self.shape.label()))
            .chain(self.switches.iter().map(|switch| (switch.property, switch.value)))
            .map(|(axis, value)| (axis.into(), value.into()))
            .collect()
    }

    /// Everything it gives up that the project as it is does not.
    pub fn gives_up(&self, own: &Own) -> Vec<String> {
        let today = own.configuration();
        let mut costs = Vec::new();
        if self.shape != today.shape {
            costs.push(self.shape.costs().to_string());
            if today.shape == FrameworkDependent && own.says("RuntimeIdentifier").is_empty() {
                costs.push("Each platform needs a publish of its own.".into());
            }
            if today.shape == FrameworkDependent {
                costs.push("A security update of .NET needs a new publish.".into());
            }
        }
        let new = self.switches.iter().filter(|switch| !today.switches.contains(switch));
        costs.extend(new.map(|switch| switch.costs.to_string()));
        costs
    }
}

/// What to try: every shape, and then the native one with each switch and with
/// all of them. What the project does already is not in it.
pub fn others(own: &Own) -> Vec<Configuration> {
    let native = |switches: Vec<&'static Switch>| Configuration { shape: NativeAot, switches };
    let has = own.configuration().switches;
    let left: Vec<&Switch> = SWITCHES.iter().filter(|switch| !has.contains(switch)).collect();
    let mut all: Vec<Configuration> = DeploymentShape::ALL
        .map(|shape| Configuration { shape, switches: has.clone() })
        .into_iter()
        .chain(left.iter().map(|switch| native([&has[..], &[*switch]].concat())))
        .collect();
    if left.len() > 1 {
        all.push(native(SWITCHES.iter().collect()));
    }
    all.retain(|one| !one.flags(own).is_empty());
    all
}

//! Trim and AOT warnings as findings (`TOOLING-DOTNET §5`).
//!
//! `§5` calls this "the differentiated, deterministic finding type that
//! justifies the backend", and the reason is that it has no analogue
//! elsewhere: when trimming or compiling AOT, the toolchain identifies code it
//! **cannot statically analyse** — reflection over types that might be
//! trimmed, dynamic code generation AOT cannot support. Each such warning has
//! a source location, a deterministic origin and a known class of remedy.
//!
//! "You cannot trim this because of reflection at `Foo.cs:42`, and here is the
//! annotation or the source-generator alternative" is well-grounded and
//! actionable, and needs no model to produce.
//!
//! One setting matters enough to name: by default the ones inside a package
//! are **one line for the whole package**, which says nothing about where.
//! `-p:TrimmerSingleWarn=false` turns that off, and a log without it says so.
//!
//! Two tools write these. The C# compiler warns about your source, and then
//! the trimmer or the native compiler warns about the whole program, in its
//! own words: `path(5): Trim analysis warning IL2057: Where: message`. What
//! both saw is listed once.

use serde::{Deserialize, Serialize};

/// The codes that stand for everything found in one package.
const ONE_FOR_ALL_TRIM: &str = "IL2104";
const ONE_FOR_ALL_AOT: &str = "IL3053";

/// What kind of problem a warning describes.
/// Ordered so `Aot > Trim`: one breaks the build's output and the other makes
/// it bigger, and a list is sorted by which matters more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    /// `IL2xxx`: trimming cannot prove this is safe.
    Trim,
    /// `IL3xxx`: this may need code that a native program cannot make while
    /// it runs. It is built all the same, and fails there if it does.
    Aot,
}

impl Kind {
    /// Which class a warning code belongs to.
    pub fn of(code: &str) -> Option<Self> {
        let number = code.strip_prefix("IL")?;
        match number.chars().next()? {
            '2' => Some(Kind::Trim),
            '3' => Some(Kind::Aot),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Trim => "trim",
            Kind::Aot => "AOT",
        }
    }

    /// What this class of warning costs if ignored.
    pub fn costs(self) -> &'static str {
        match self {
            Kind::Trim => {
                "Trimming cannot prove this is safe, so it either keeps more than it needs to or \
                 removes something reflection will look for at runtime. The second failure \
                 happens in production, not at build time."
            }
            Kind::Aot => {
                "This can need code that a native program cannot make while it runs. The build \
                 succeeds, and the program fails at this point if it does need it."
            }
        }
    }
}

/// One warning, as a finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub kind: Kind,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// The compiler's own message, verbatim.
    pub message: String,
    /// The member it is about, where the message names one.
    pub member: Option<String>,
    /// The method it is in, which is all there is for one in a package.
    pub within: Option<String>,
}

impl Warning {
    /// The class of remedy, from the code.
    ///
    /// Named classes rather than a generated fix: the remedies here are a
    /// small, well-known set, and a reader who recognises the class knows what
    /// to do far faster than they can read a paragraph.
    pub fn remedy(&self) -> &'static str {
        match self.code.as_str() {
            "IL2026" => {
                "The member is annotated `RequiresUnreferencedCode`. Either annotate the caller \
                 the same way and push the decision up, or replace the reflection with a source \
                 generator, which is the route that actually removes the problem."
            }
            "IL2057" | "IL2072" | "IL2075" => {
                "A type is being looked up or reflected over in a way trimming cannot follow. \
                 `DynamicallyAccessedMembers` on the parameter tells the trimmer what to keep."
            }
            "IL3050" => {
                "The member is annotated `RequiresDynamicCode`, which AOT cannot provide. There \
                 is usually a source-generated alternative — `JsonSerializerContext` for \
                 System.Text.Json is the common one."
            }
            ONE_FOR_ALL_TRIM | ONE_FOR_ALL_AOT => {
                "This is one line for everything in that package. Publish with \
                 -p:TrimmerSingleWarn=false to see each place, and look for a newer version of \
                 the package that supports trimming."
            }
            _ => match self.kind {
                Kind::Trim => {
                    "Trimming cannot follow this statically. `DynamicallyAccessedMembers` or a \
                     source generator are the two routes."
                }
                Kind::Aot => "A source-generated alternative is the usual replacement.",
            },
        }
    }

    /// The line a findings list shows.
    pub fn describe(&self) -> String {
        let location = match (&self.file, self.line) {
            (Some(file), Some(line)) => {
                let short = file.rsplit(['/', '\\']).next().unwrap_or(file);
                format!("at {short}:{line}")
            }
            (Some(file), None) => format!("at {file}"),
            // One in a package has no line of anybody's source.
            _ => format!("in {}", self.within.as_deref().unwrap_or("a package")),
        };
        format!("{} [{}] {location}: {}", self.code, self.kind.label(), self.message)
    }
}

/// Everything the build said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warnings {
    /// AOT warnings first, then trim: one breaks the build's output and the
    /// other makes it bigger.
    pub warnings: Vec<Warning>,
    /// Whether some are one line for a whole package (`§5`).
    pub looks_aggregated: bool,
}

impl Warnings {
    pub fn by_kind(&self, kind: Kind) -> Vec<&Warning> {
        self.warnings.iter().filter(|warning| warning.kind == kind).collect()
    }

    /// Whether a native build can fail where one of these runs.
    pub fn has_aot(&self) -> bool {
        self.warnings.iter().any(|warning| warning.kind == Kind::Aot)
    }

    pub fn describe(&self) -> String {
        let aot = self.by_kind(Kind::Aot).len();
        let trim = self.by_kind(Kind::Trim).len();
        let mut line = format!("{aot} AOT warnings and {trim} trim warnings");
        if self.looks_aggregated {
            line.push_str(
                ". Some are one line for a whole package. Publish with \
                 -p:TrimmerSingleWarn=false to see each place.",
            );
        }
        line
    }
}

/// Read warnings out of MSBuild's output. A line that is not one is skipped:
/// a build log has plenty of those.
pub fn parse(output: &str) -> Warnings {
    let mut warnings: Vec<Warning> = Vec::new();

    for line in output.lines() {
        let Some((before, rest)) = line.split_once("warning IL") else { continue };
        // The trimmer and the native compiler say which of them it was.
        let whole =
            ["Trim analysis ", "AOT analysis "].iter().find_map(|said| before.strip_suffix(said));
        let Some(location) = whole.unwrap_or(before).trim_end().strip_suffix(':') else { continue };
        let Some((number, message)) = rest.split_once(':') else { continue };
        let code = format!("IL{}", number.trim());
        let Some(kind) = Kind::of(&code) else { continue };

        let (file, line, column) = place(location.trim());
        // `[/path/to/the.csproj]` ends those that go through MSBuild.
        let message = message.trim();
        let message = match message.rfind(" [") {
            Some(at) if message.ends_with(']') => message[..at].trim(),
            _ => message,
        };
        let (within, message) = match message.split_once(": ") {
            Some((within, message)) if whole.is_some() => (Some(within.to_string()), message),
            _ => (None, message),
        };
        let found = Warning {
            member: member_in(message),
            message: message.to_string(),
            code,
            kind,
            file,
            line,
            column,
            within,
        };

        let same = warnings.iter_mut().find(|known| match found.line {
            // The second to see one gives another column, or none.
            Some(_) => {
                (&known.code, &known.file, known.line) == (&found.code, &found.file, found.line)
                    && (found.within.is_some() || known.column == found.column)
            }
            None => {
                (&known.code, &known.file, &known.within, &known.message)
                    == (&found.code, &found.file, &found.within, &found.message)
            }
        });
        match same {
            Some(known) => known.within = known.within.take().or(found.within),
            None => warnings.push(found),
        }
    }

    let looks_aggregated = warnings
        .iter()
        .any(|warning| [ONE_FOR_ALL_TRIM, ONE_FOR_ALL_AOT].contains(&warning.code.as_str()));

    // AOT first: one can stop the program, the other mostly makes it bigger.
    warnings.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .reverse()
            .then(left.file.cmp(&right.file))
            .then(left.line.cmp(&right.line))
    });

    Warnings { warnings, looks_aggregated }
}

/// `path(line,column)`, of which everything but the path may be missing. A
/// tool gives its own name where it knows no file.
fn place(location: &str) -> (Option<String>, Option<u32>, Option<u32>) {
    if ["", "ILC", "ILLink"].contains(&location) {
        return (None, None, None);
    }
    let position = location.strip_suffix(')').and_then(|rest| rest.rsplit_once('('));
    let Some((path, position)) = position else { return (Some(location.into()), None, None) };
    let mut numbers = position.split(',').map(|number| number.trim().parse().ok());
    let (line, column) = (numbers.next().flatten(), numbers.next().flatten());
    (Some(path.trim().to_string()), line, column)
}

/// The member a warning is about, where the message names one.
///
/// ILC quotes it, which is the only reliable marker — the messages themselves
/// are prose and change between versions.
fn member_in(message: &str) -> Option<String> {
    let start = message.find('\'')?;
    let rest = &message[start + 1..];
    let end = rest.find('\'')?;
    let member = &rest[..end];
    (!member.is_empty()).then(|| member.to_string())
}

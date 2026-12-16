//! The program as areas, and what each analysis says about every one of them.
//!
//! One drawing answers four questions: what is big, what is slow, what was on
//! the stack when it crashed, and what changed. The areas and their order stay
//! put, so switching between the questions changes only the colour and a
//! reader keeps their place.
//!
//! Like [`crate::worklist`], this measures nothing and lives outside the
//! interface so the harness can print it.

use crate::attribution::{Owner, Region, crate_of, package_of, script_of};
use crate::capability::Capabilities;
use crate::worklist::{
    Case, Readings, Subject, Worklist, bytes, region_changes, short_path, signed_bytes,
};

/// Which question the map is answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lens {
    #[default]
    Size,
    Time,
    Crash,
    Change,
}

impl Lens {
    pub const ALL: [Lens; 4] = [Lens::Size, Lens::Time, Lens::Crash, Lens::Change];

    pub fn label(self) -> &'static str {
        match self {
            Lens::Size => "Size",
            Lens::Time => "Time",
            Lens::Crash => "Crash",
            Lens::Change => "Change",
        }
    }

    /// How to read the drawing.
    pub fn key(self) -> &'static str {
        match self {
            Lens::Size => "Area is bytes",
            Lens::Time => "Area is bytes, brightness is CPU time",
            Lens::Crash => "Bright areas were on the stack when it stopped",
            Lens::Change => "Area is bytes, colour is growth since the baseline",
        }
    }

    /// Why this lens has nothing to show, if it has nothing.
    pub fn missing(self, readings: &Readings) -> Option<&'static str> {
        match self {
            Lens::Size => None,
            Lens::Time if readings.profile.is_none() => Some("Speed has not been checked yet"),
            Lens::Crash if readings.crash.is_none() => Some("No crash has been opened"),
            Lens::Change if readings.earlier.is_none() => {
                Some("There is no earlier measurement to compare with")
            }
            _ => None,
        }
    }
}

/// One area, as one lens sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub name: String,
    pub owner: Owner,
    pub bytes: u64,
    /// The lens's own number for this area. Empty when it has none.
    pub figure: String,
    /// How strongly to colour it, from 0 to 1. Zero is "nothing to say".
    pub heat: f64,
    /// For [`Lens::Change`]: whether it grew.
    pub worse: Option<bool>,
}

/// The area a function belongs to.
///
/// By the same rules the size attribution files symbols under, so a function's
/// time lands on the tile that holds its bytes.
pub fn area_of(function: &str) -> String {
    if function.contains("core::ptr::drop_in_place") || function.contains("core::ptr::drop_glue") {
        return "drop code".into();
    }
    // A package is one area, and each file of your own is one.
    if let Some(file) = script_of(function) {
        return package_of(file).unwrap_or_else(|| file.into());
    }
    // `memcpy [libc.so.6]` ran, and not from this file.
    if let Some((_, library)) = function.strip_suffix(']').and_then(|name| name.rsplit_once(" ["))
        && crate_of(function).is_none()
    {
        return library.into();
    }
    crate_of(function).unwrap_or("C and assembly").into()
}

/// Every area, coloured by `lens`, in the order the map draws them.
pub fn cells(lens: Lens, readings: &Readings) -> Vec<Cell> {
    let Some(attribution) = readings.attribution else { return Vec::new() };
    let time = time(readings);
    let hottest = time.iter().map(|(_, samples)| *samples).max().unwrap_or(0).max(1) as f64;
    let trail = trail(readings);
    let changes = match readings.earlier {
        Some(before) => region_changes(before, attribution),
        None => Vec::new(),
    };
    let biggest = changes.iter().map(|(_, c)| c.unsigned_abs()).max().unwrap_or(0).max(1) as f64;

    attribution
        .regions
        .iter()
        .map(|region| {
            let (figure, heat, worse) = match lens {
                Lens::Size => (bytes(region.bytes), 0.0, None),
                Lens::Time => {
                    let samples = find(&time, &region.name).unwrap_or(0);
                    match readings.profile {
                        Some(profile) if samples > 0 => {
                            (percent(profile.share(samples)), samples as f64 / hottest, None)
                        }
                        _ => (String::new(), 0.0, None),
                    }
                }
                Lens::Crash => match trail.iter().position(|(area, _)| area == &region.name) {
                    // The nearer the crash, the brighter.
                    Some(at) => (
                        format!("{} on the stack", counted(trail[at].1, "call")),
                        1.0 - at as f64 * 0.7 / trail.len() as f64,
                        None,
                    ),
                    None => (String::new(), 0.0, None),
                },
                Lens::Change => match find(&changes, &region.name) {
                    Some(change) => (
                        signed_bytes(change),
                        change.unsigned_abs() as f64 / biggest,
                        Some(change > 0),
                    ),
                    None => (String::new(), 0.0, None),
                },
            };
            let (name, owner) = (region.name.clone(), region.owner);
            Cell { name, owner, bytes: region.bytes, figure, heat, worse }
        })
        .collect()
}

/// What to know before reading the map, where there is something.
pub fn caveat(lens: Lens, readings: &Readings) -> Option<String> {
    if let Some(missing) = lens.missing(readings) {
        return Some(missing.into());
    }
    let profile = readings.profile.filter(|_| lens == Lens::Time)?;
    if !profile.has_enough_samples() {
        return Some(format!("Only {}, too few to trust", counted(profile.samples, "sample")));
    }
    let regions = &readings.attribution?.regions;
    let outside: u64 = time(readings)
        .iter()
        .filter(|(area, _)| !regions.iter().any(|region| &region.name == area))
        .map(|(_, samples)| samples)
        .sum();
    (profile.share(outside) >= 0.005).then(|| {
        format!(
            "{} of the time was outside this file, in system libraries",
            percent(profile.share(outside))
        )
    })
}

/// One line about an area: what, how much, and whether it is bad news.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub label: &'static str,
    pub value: String,
    pub bad: bool,
}

/// Everything known about one area, or about the whole program. What cannot be
/// asked of this target is left out, and not called unchecked.
pub fn details(area: Option<&str>, readings: &Readings, can: &Capabilities) -> Vec<Detail> {
    let Some(area) = area else {
        return Worklist::read(readings, can)
            .scores
            .into_iter()
            .map(|score| Detail {
                label: score.label,
                value: score.value,
                bad: score.better == Some(false),
            })
            .collect();
    };
    let mut details = Vec::new();
    let mut add = |label, value: String, bad| details.push(Detail { label, value, bad });
    if let Some(attribution) = readings.attribution
        && let Some(region) = attribution.regions.iter().find(|region| region.name == area)
    {
        let whole = attribution.attributed_bytes.max(1) as f64;
        add(
            "Size",
            format!("{}, {}", bytes(region.bytes), percent(region.bytes as f64 / whole)),
            false,
        );
        if let Some(before) = readings.earlier {
            let change = find(&region_changes(before, attribution), area).unwrap_or(0);
            let value = if change == 0 { "No change".into() } else { signed_bytes(change) };
            add("Since the baseline", value, change > 0);
        }
    }
    if let Some(profile) = readings.profile.filter(|profile| profile.samples > 0) {
        let samples = find(&time(readings), area).unwrap_or(0);
        let value = match samples {
            0 => "None seen".into(),
            _ => format!(
                "{} ±{:.1}",
                percent(profile.share(samples)),
                profile.margin(samples) * 100.0
            ),
        };
        add("CPU time", value, false);
    }
    if readings.crash.is_some() {
        match find(&trail(readings), area) {
            Some(calls) => add("In the crash", counted(calls, "call"), true),
            None => add("In the crash", "No".into(), false),
        }
    }
    details
}

/// The largest things in an area, with the rest of it as one last entry.
pub fn inside(region: &Region, most: usize) -> Vec<(String, u64)> {
    let mut parts: Vec<(String, u64)> = region.largest.iter().take(most).cloned().collect();
    let rest = region.bytes.saturating_sub(parts.iter().map(|(_, bytes)| bytes).sum());
    if rest > 0 {
        parts.push(("everything else".into(), rest));
    }
    parts
}

/// The area to light up for an entry on the list. `None` is the whole program.
pub fn area_of_case(case: &Case, readings: &Readings) -> Option<String> {
    match &case.subject {
        Subject::Settings { .. } | Subject::Load => None,
        Subject::Copies { generic } => Some(area_of(generic)),
        Subject::Weight { area } => area.clone(),
        Subject::Slowdown { function } => Some(area_of(function)),
        Subject::Crash => {
            let crash = readings.crash?;
            let entry = &crash.entries[crash.first_of_yours(readings.own)?];
            entry.function.as_deref().map(area_of)
        }
    }
}

/// A question an area raises that the list already answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub question: String,
    pub answer: String,
    /// The entry that says more.
    pub case: String,
}

/// What is worth asking about an area, or about the whole program.
pub fn questions(area: Option<&str>, list: &Worklist, readings: &Readings) -> Vec<Asked> {
    list.cases
        .iter()
        .filter(|case| match area {
            None => true,
            Some(area) => area_of_case(case, readings).as_deref() == Some(area),
        })
        .map(|case| Asked {
            question: match &case.subject {
                Subject::Crash => "Why did it crash?".into(),
                Subject::Load => "Why does the page take this long?".into(),
                Subject::Slowdown { function } => {
                    format!("Why is {} slower?", short_path(function))
                }
                Subject::Settings { .. } => match case.group {
                    crate::worklist::Group::Done => "What did the new settings do?".into(),
                    crate::worklist::Group::DidNotHold => "Why not go smaller still?".into(),
                    _ => "Can the whole thing be smaller?".into(),
                },
                Subject::Weight { area: Some(area) } => {
                    format!("Does all of {} have to be here?", short_path(area))
                }
                Subject::Weight { area: None } => "Does all of this have to be here?".into(),
                Subject::Copies { generic } => {
                    format!("Why is {} in here so many times?", short_path(generic))
                }
            },
            answer: case.facts.first().map(|fact| fact.statement.clone()).unwrap_or_default(),
            case: case.id.clone(),
        })
        .collect()
}

/// CPU samples per area, hottest first.
fn time(readings: &Readings) -> Vec<(String, u64)> {
    let mut areas: Vec<(String, u64)> = Vec::new();
    for (function, samples) in readings.profile.iter().flat_map(|profile| &profile.owners) {
        tally(&mut areas, area_of(function), *samples);
    }
    areas.sort_by_key(|(_, samples)| std::cmp::Reverse(*samples));
    areas
}

/// The areas on the stack when it stopped, nearest the crash first, with how
/// many of its calls each one had.
fn trail(readings: &Readings) -> Vec<(String, u64)> {
    let mut areas = Vec::new();
    for entry in readings.crash.iter().flat_map(|crash| &crash.entries) {
        if let Some(function) = &entry.function {
            tally(&mut areas, area_of(function), 1);
        }
    }
    areas
}

fn tally(areas: &mut Vec<(String, u64)>, area: String, amount: u64) {
    match areas.iter_mut().find(|(name, _)| *name == area) {
        Some((_, total)) => *total += amount,
        None => areas.push((area, amount)),
    }
}

fn find<T: Copy>(areas: &[(String, T)], name: &str) -> Option<T> {
    areas.iter().find(|(area, _)| area == name).map(|(_, value)| *value)
}

pub(crate) fn counted(count: u64, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

fn percent(share: f64) -> String {
    match share * 100.0 {
        p if p > 0.0 && p < 0.1 => "under 0.1%".into(),
        p if p < 10.0 => format!("{p:.1}%"),
        p => format!("{p:.0}%"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_functions_time_lands_on_the_tile_that_holds_its_bytes() {
        for (function, area) in [
            ("app::router::dispatch", "app"),
            ("<app::Thing as core::fmt::Debug>::fmt", "app"),
            ("<&mut app::Thing as Iterator>::next", "app"),
            ("<&str as core::fmt::Debug>::fmt", "core"),
            ("<[u8] as core::cmp::PartialEq>::eq", "core"),
            ("core::ptr::drop_glue::<app::Session>", "drop code"),
            ("mi_free", "C and assembly"),
            ("memcpy [libc.so.6]", "libc.so.6"),
            ("alloc::vec::Vec<app::Thing>::push", "alloc"),
        ] {
            assert_eq!(area_of(function), area, "{function}");
        }
    }

    #[test]
    fn a_lens_with_nothing_behind_it_says_so_and_colours_nothing() {
        let readings = Readings::default();
        assert!(Lens::Size.missing(&readings).is_none());
        for lens in [Lens::Time, Lens::Crash, Lens::Change] {
            assert!(caveat(lens, &readings).is_some(), "{lens:?}");
        }
    }

    #[test]
    fn the_rest_of_an_area_is_shown_rather_than_lost() {
        let region = Region {
            name: "app".into(),
            owner: Owner::Yours,
            bytes: 100,
            largest: vec![("app::a".into(), 60), ("app::b".into(), 25)],
            brought_in_by: Vec::new(),
        };
        let parts = inside(&region, 1);
        assert_eq!(parts, [("app::a".to_string(), 60), ("everything else".to_string(), 40)]);
    }
}

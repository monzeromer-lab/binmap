//! The ILC dependency graph (`TOOLING-DOTNET §2`).
//!
//! **This is the differentiator.** The symbols say what is in a binary. The
//! graph the native compiler writes says *why the compiler kept it*: the chain
//! of references from a root that stopped trimming from removing an item.
//!
//! The design expects full C# names in it. Real ones have the names of the
//! symbols, where `Shop.Prices.Table.At` in `Prices.dll` is
//! `Prices_Shop_Prices_Table__At`. They are not taken apart here. `find` puts
//! both into one form and compares, which is enough to ask about something by
//! the name it has in the source.
//!
//! DGML is XML with `<Nodes>` and `<Links>`, read as a stream. The format "has
//! changed across .NET versions and is not covered by a compatibility
//! guarantee" (`§2`), so an unknown attribute is ignored, and a shape that is
//! not recognised is a refusal and not a graph with holes in it.

use binmap_core::error::{Error, Result};
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// One item the compiler kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    /// What the compiler calls it, which is usually the name of its symbol.
    pub label: String,
}

/// Anything that is not a letter or a digit, however many, is one `_`.
fn plain(name: &str) -> String {
    let parts = name.split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty());
    format!("_{}_", parts.collect::<Vec<_>>().join("_"))
}

/// Why one item kept another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub from: String,
    pub to: String,
    /// ILC's own words for the relationship, kept verbatim rather than mapped
    /// onto a vocabulary of ours: it is what the compiler said, and a reader
    /// who knows ILC will recognise it.
    pub because: String,
}

/// The whole graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub items: BTreeMap<String, Item>,
    pub reasons: Vec<Reason>,
}

impl Graph {
    /// Items nothing points at — the roots trimming starts from.
    pub fn roots(&self) -> Vec<&Item> {
        let reached: BTreeSet<&str> = self.reasons.iter().map(|r| r.to.as_str()).collect();
        self.items.values().filter(|item| !reached.contains(item.id.as_str())).collect()
    }

    /// Why an item is in the binary.
    ///
    /// The shortest chain from a root, because the shortest one is the most
    /// useful: a reader wants the reason, not every reason. Returns `None` for
    /// an item nothing reaches, which for a non-root means the graph
    /// contradicts itself and is worth knowing rather than papering over.
    pub fn why(&self, id: &str) -> Option<Vec<&Reason>> {
        if !self.items.contains_key(id) {
            return None;
        }
        let roots: BTreeSet<&str> = self.roots().iter().map(|item| item.id.as_str()).collect();
        if roots.contains(id) {
            // It is a root. Nothing kept it; it is why other things are here.
            return Some(Vec::new());
        }

        let mut onward: BTreeMap<&str, Vec<&Reason>> = BTreeMap::new();
        for reason in &self.reasons {
            onward.entry(&reason.from).or_default().push(reason);
        }

        // Breadth-first from every root, so the first way found is the
        // shortest. Each item remembers what it was first reached by.
        let mut reached_by: BTreeMap<&str, &Reason> = BTreeMap::new();
        let mut queue: VecDeque<&str> = roots.iter().copied().collect();
        while let Some(current) = queue.pop_front() {
            for reason in onward.get(current).into_iter().flatten() {
                let to = reason.to.as_str();
                if roots.contains(to) || reached_by.contains_key(to) {
                    continue;
                }
                reached_by.insert(to, reason);
                if to == id {
                    let back = |reason: &&Reason| reached_by.get(reason.from.as_str()).copied();
                    let mut chain: Vec<&Reason> =
                        std::iter::successors(Some(*reason), back).collect();
                    chain.reverse();
                    return Some(chain);
                }
                queue.push_back(to);
            }
        }
        None
    }

    /// The items a name may mean, the likeliest first. An id or a whole label
    /// means itself. Anything else is matched as part of a C# name.
    pub fn find(&self, name: &str) -> Vec<&Item> {
        let exactly = self.items.values().find(|item| item.id == name || item.label == name);
        if let Some(item) = exactly {
            return vec![item];
        }
        let wanted = plain(name);
        let mut found: Vec<(bool, usize, &Item)> = self
            .items
            .values()
            .filter_map(|item| {
                let label = plain(item.label.trim_end_matches(" constructed"));
                (wanted.len() > 2 && label.contains(&wanted)).then_some((
                    !label.ends_with(&wanted),
                    label.len(),
                    item,
                ))
            })
            .collect();
        found.sort_by_key(|(inside, length, _)| (*inside, *length));
        found.into_iter().map(|(_, _, item)| item).collect()
    }

    /// What else it took, where an item is only kept by two things together.
    /// The compiler writes those as an item of their own, with a `Primary`
    /// and a `Secondary` reason.
    fn together_with(&self, reason: &Reason) -> Option<&str> {
        let other = match reason.because.as_str() {
            "Primary" => "Secondary",
            "Secondary" => "Primary",
            _ => return None,
        };
        let partner = |one: &&Reason| one.to == reason.to && one.because == other;
        self.reasons.iter().find(partner).map(|one| self.label_of(&one.from))
    }

    /// Why an item is here, as a sentence a reader can act on.
    pub fn explain(&self, id: &str) -> String {
        let Some(item) = self.items.get(id) else {
            return format!("`{id}` is not in this graph.");
        };
        match self.why(id) {
            Some(chain) if chain.is_empty() => format!(
                "{} is a root — it is why other things are here, not the other way round.",
                item.label
            ),
            Some(chain) => {
                let mut line = String::new();
                for (index, reason) in chain.iter().enumerate() {
                    if index == 0 {
                        line.push_str(self.label_of(&reason.from));
                    }
                    line.push_str(&match self.together_with(reason) {
                        Some(other) => format!("\n  ──only together with──> {other}"),
                        None => {
                            format!("\n  ──{}──> {}", reason.because, self.label_of(&reason.to))
                        }
                    });
                }
                line
            }
            None => format!(
                "{} is in the binary, but no chain from a root reaches it. That is the graph \
                 disagreeing with itself.",
                item.label
            ),
        }
    }

    fn label_of<'a>(&'a self, id: &'a str) -> &'a str {
        self.items.get(id).map(|item| item.label.as_str()).unwrap_or(id)
    }

    /// Everything one item is directly responsible for keeping.
    ///
    /// The other direction, and the one that answers "what would removing this
    /// save" — though only as an upper bound, because something else may keep
    /// the same item.
    pub fn kept_by(&self, id: &str) -> Vec<&Item> {
        self.reasons
            .iter()
            .filter(|reason| reason.from == id)
            .filter_map(|reason| self.items.get(&reason.to))
            .collect()
    }

    pub fn describe(&self) -> String {
        format!(
            "{} items and {} references, from {} roots",
            self.items.len(),
            self.reasons.len(),
            self.roots().len()
        )
    }
}

/// Read a `.dgml` file.
pub fn read(dgml: &[u8]) -> Result<Graph> {
    let mut reader = quick_xml::Reader::from_reader(dgml);
    reader.config_mut().trim_text(true);

    let mut items: BTreeMap<String, Item> = BTreeMap::new();
    let mut reasons = Vec::new();
    let mut buffer = Vec::new();
    let mut saw_a_known_element = false;

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                let name = element.name();
                let name = String::from_utf8_lossy(name.as_ref()).to_string();

                // Attributes are read by name and unknown ones ignored: §2
                // warns the schema is not covered by a compatibility
                // guarantee, so a new attribute must not break the read.
                let attribute = |wanted: &str| -> Option<String> {
                    let mut all = element.attributes().flatten();
                    let found = all.find(|one| one.key.as_ref() == wanted.as_bytes())?;
                    Some(match found.normalized_value(XmlVersion::Implicit1_0) {
                        Ok(value) => value.into_owned(),
                        Err(_) => String::from_utf8_lossy(&found.value).into_owned(),
                    })
                };

                match name.as_str() {
                    "Node" => {
                        saw_a_known_element = true;
                        if let Some(id) = attribute("Id") {
                            let label = attribute("Label").unwrap_or_else(|| id.clone());
                            items.insert(id.clone(), Item { id, label });
                        }
                    }
                    "Link" => {
                        saw_a_known_element = true;
                        if let (Some(from), Some(to)) = (attribute("Source"), attribute("Target")) {
                            reasons.push(Reason {
                                from,
                                to,
                                // DGML itself has `Label` for this, and the
                                // compiler writes `Reason`, sometimes empty.
                                because: attribute("Reason")
                                    .or_else(|| attribute("Label"))
                                    .filter(|because| !because.is_empty())
                                    .unwrap_or_else(|| "referenced".to_string()),
                            });
                        }
                    }
                    _ => {}
                }
            }
            Err(error) => {
                return Err(Error::Other(format!(
                    "this dependency graph could not be read: {error}. ILC writes it with \
                     `<IlcGenerateDgmlFile>true</IlcGenerateDgmlFile>`."
                )));
            }
            _ => {}
        }
        buffer.clear();
    }

    if !saw_a_known_element {
        return Err(Error::Other(
            "this is XML but not a DGML dependency graph: it has no <Node> or <Link> elements. \
             ILC writes one with `<IlcGenerateDgmlFile>true</IlcGenerateDgmlFile>`."
                .into(),
        ));
    }

    // An edge to an item the graph never declared is a real thing in a
    // truncated file. Kept rather than dropped, and named as unknown, because
    // dropping it would silently shorten every chain through it.
    let mut declared: Vec<Item> = Vec::new();
    for reason in &reasons {
        for id in [&reason.from, &reason.to] {
            if !items.contains_key(id) {
                declared.push(Item {
                    id: id.clone(),
                    label: format!("<{id}, which this graph does not name>"),
                });
            }
        }
    }
    for item in declared {
        items.entry(item.id.clone()).or_insert(item);
    }

    Ok(Graph { items, reasons })
}

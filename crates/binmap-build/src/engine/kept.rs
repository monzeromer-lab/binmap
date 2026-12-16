//! What the engine keeps about a project between one run and the next.

use binmap_core::attribution::Attribution;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The kinds these are filed under in a session artifact.
pub(super) const SIZE_BASELINE: &str = "size-baseline";
pub(super) const CRASH: &str = "crash";
pub(super) const LOAD: &str = "load";
pub(super) const PAGE_SWEEP: &str = "page-sweep";
pub(super) const PUBLISH_SWEEP: &str = "publish-sweep";
pub(super) const WRITTEN: &str = "written";

/// A target's size: what it is, and what it is compared with.
///
/// The baseline is the *first* reading and stays put until the user moves it,
/// for the reason a profile's does: compared with the one just before, reading
/// twice after a change reports no change.
#[derive(Debug, Clone, Default)]
pub(super) struct Sizes {
    pub current: Option<Attribution>,
    pub baseline: Option<Attribution>,
}

impl Sizes {
    pub fn record(&mut self, attribution: Attribution) {
        let previous = self.current.replace(attribution);
        if self.baseline.is_none() {
            self.baseline = previous;
        }
    }

    pub fn rebase(&mut self) -> bool {
        self.baseline = None;
        self.current.is_some()
    }
}

/// The last change we wrote into a manifest, kept whole so it can be undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Written {
    pub manifest: PathBuf,
    pub configuration: String,
    pub before: String,
    pub after: String,
}

impl Written {
    /// Whether the file still holds exactly what we wrote.
    ///
    /// Undoing is putting the old text back, so anything the user has typed
    /// since would go with it.
    pub fn is_untouched(&self) -> bool {
        std::fs::read_to_string(&self.manifest).is_ok_and(|now| now == self.after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(bytes: u64) -> Attribution {
        Attribution {
            crates: Vec::new(),
            drivers: Vec::new(),
            regions: Vec::new(),
            monomorphizations: Vec::new(),
            remarks: Vec::new(),
            delivered: None,
            files: None,
            attributed_bytes: bytes,
            inferred_fraction: 0.0,
            generic_arguments_available: true,
        }
    }

    #[test]
    fn reading_twice_after_a_change_still_reports_the_change() {
        let mut sizes = Sizes::default();
        sizes.record(reading(100));
        assert!(sizes.baseline.is_none(), "one reading is not a comparison");
        sizes.record(reading(80));
        sizes.record(reading(80));
        assert_eq!(sizes.baseline.as_ref().map(|a| a.attributed_bytes), Some(100));

        assert!(sizes.rebase());
        sizes.record(reading(70));
        assert_eq!(sizes.baseline.as_ref().map(|a| a.attributed_bytes), Some(80));
    }
}

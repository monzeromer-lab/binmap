//! Where each bar of a flamegraph goes.
//!
//! A pure function from frames to bars, so it can be tested without a window.
//! Two things are left out and counted rather than silently dropped: bars too
//! thin to see, and calls that do nothing but make the next call. A Rust
//! program has a dozen of the second kind between the start of a thread and
//! the first line anyone wrote.

use binmap_core::profile::FlameFrame;

/// Positions are shares of the drawing's width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    /// Which frame it is.
    pub index: usize,
    pub row: usize,
    pub left: f32,
    pub width: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Flame {
    pub bars: Vec<Bar>,
    pub rows: usize,
    /// Bars narrower than the smallest worth drawing.
    pub thin: usize,
    /// Calls that only lead to the next one.
    pub passing: usize,
}

/// Lay out `frames`, which come in the order a walk of the tree meets them.
///
/// `zoom` is stretched to the full width, under the calls that lead to it.
/// `keep` is drawn even if it only leads to the next call.
pub fn layout(
    frames: &[FlameFrame],
    zoom: Option<usize>,
    keep: Option<usize>,
    thinnest: f32,
) -> Flame {
    let mut flame = Flame::default();
    let Some(view) = zoom.and_then(|index| frames.get(index)).or_else(|| frames.first()) else {
        return flame;
    };
    let (from, to) = (view.start, view.start + view.samples.max(1));
    let whole = (to - from) as f32;

    // For each depth, how many of the calls down to it were left out.
    let mut skipped: Vec<usize> = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        skipped.truncate(frame.depth);
        let above = skipped.last().copied().unwrap_or(0);
        let only_call = frames
            .get(index + 1)
            .is_some_and(|next| next.depth == frame.depth + 1 && next.samples == frame.samples);
        let passes = only_call
            && frame.depth > 0
            && !frame.yours
            && keep != Some(index)
            && zoom != Some(index);
        skipped.push(above + usize::from(passes));

        let (start, end) = (frame.start.max(from), (frame.start + frame.samples).min(to));
        if start >= end {
            continue;
        }
        let width = (end - start) as f32 / whole;
        if width < thinnest {
            flame.thin += 1;
        } else if passes {
            flame.passing += 1;
        } else {
            let row = frame.depth - above;
            flame.rows = flame.rows.max(row + 1);
            flame.bars.push(Bar { index, row, left: (start - from) as f32 / whole, width });
        }
    }
    flame
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(depth: usize, start: u64, samples: u64) -> FlameFrame {
        FlameFrame {
            depth,
            start,
            samples,
            self_samples: 0,
            function: String::new(),
            inlined: false,
            yours: false,
            change: None,
        }
    }

    /// all → start → run → (work 60, rest 40 → deep 40), thin 0.
    fn frames() -> Vec<FlameFrame> {
        vec![
            frame(0, 0, 1000),
            frame(1, 0, 1000),
            frame(2, 0, 1000),
            frame(3, 0, 600),
            frame(3, 600, 399),
            frame(4, 600, 399),
            frame(3, 999, 1),
        ]
    }

    fn rows(flame: &Flame) -> Vec<(usize, usize)> {
        flame.bars.iter().map(|bar| (bar.index, bar.row)).collect()
    }

    #[test]
    fn calls_that_only_lead_to_the_next_are_left_out_and_counted() {
        let flame = layout(&frames(), None, None, 0.003);
        // 1 only leads to 2, and 4 to 5; what is under them moves up.
        assert_eq!(rows(&flame), [(0, 0), (2, 1), (3, 2), (5, 2)]);
        assert_eq!((flame.passing, flame.thin, flame.rows), (2, 1, 3));
    }

    #[test]
    fn your_own_call_is_drawn_even_if_it_only_leads_to_the_next() {
        let mut frames = frames();
        frames[1].yours = true;
        let flame = layout(&frames, None, Some(4), 0.003);
        assert_eq!(rows(&flame), [(0, 0), (1, 1), (2, 2), (3, 3), (4, 3), (5, 4)]);
    }

    #[test]
    fn zooming_fills_the_width_and_hides_what_is_beside_it() {
        let flame = layout(&frames(), Some(4), None, 0.003);
        assert!(flame.bars.iter().all(|bar| bar.left == 0.0 && bar.width == 1.0));
        assert_eq!(rows(&flame), [(0, 0), (2, 1), (4, 2), (5, 3)]);
    }

    #[test]
    fn no_frames_is_no_drawing() {
        assert_eq!(layout(&[], None, None, 0.003), Flame::default());
    }
}

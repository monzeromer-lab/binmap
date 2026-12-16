use super::*;
use gpui_kit::Rgba;

fn luminance(colour: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = colour.into();
    let part = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
}

fn contrast(one: Hsla, other: Hsla) -> f32 {
    let (a, b) = (luminance(one), luminance(other));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn every_text_colour_is_readable_on_every_surface_it_is_put_on() {
    let c = Colours::default();
    for surface in [c.ground, c.sheet, c.raised, c.well] {
        for text in [c.ink, c.text, c.quiet, c.act_text, c.good, c.bad, c.warn, c.kind] {
            let ratio = contrast(text, surface);
            assert!(ratio >= 4.5, "{ratio:.2} for {text:?} on {surface:?}");
        }
    }
}

#[test]
fn text_on_a_painted_area_is_readable_at_every_heat() {
    let c = Colours::default();
    for heat in [0.0, 0.1, 0.3, 0.6, 1.0] {
        let (fill, ink) = c.heat(heat);
        assert!(contrast(fill, ink) >= 4.5, "heat {heat}");
    }
    assert!(contrast(c.slower, c.act_ink) >= 4.5);
    assert!(contrast(c.act, c.act_ink) >= 4.5);
    for fill in [c.dependency, c.std, c.made] {
        assert!(contrast(fill, c.ink) >= 4.5);
    }
}

#[test]
fn each_surface_is_a_step_above_the_one_below_it() {
    let c = Colours::default();
    let steps = [c.ground, c.well, c.sheet, c.raised, c.hover, c.press];
    assert!(steps.windows(2).all(|pair| luminance(pair[0]) < luminance(pair[1])));
}

#[test]
fn the_three_ways_of_knowing_something_never_share_a_colour() {
    let c = Colours::default();
    let measured = c.provenance(&Provenance::Measured);
    let derived = c.provenance(&Provenance::Derived { rule: "r".into() });
    let inferred = c.provenance(&Provenance::InferredNatively { model: "m".into() });
    assert!(measured != derived && derived != inferred && measured != inferred);
}

#[test]
fn the_faces_are_in_the_binary() {
    for face in fonts() {
        assert!(face.len() > 10_000 && face[..4] == [0, 1, 0, 0]);
    }
}

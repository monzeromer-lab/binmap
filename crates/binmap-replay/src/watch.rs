//! Every change to one variable, latest first (`F4.3`).
//!
//! Following a bad value back answers one question. This answers the other
//! one a recording is good for: what happened to this, over the whole run.

use crate::trace::{NO_PLACE, Place, STEPS, Search};
use binmap_core::error::{Error, Result};
use binmap_core::replay::{MomentKind, Origin};

/// How a value is written for the reader.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Signed,
    Unsigned,
    Float,
    Bool,
    Char,
    Address,
}

impl Shape {
    fn of(name: &str) -> Self {
        match name {
            "i8" | "i16" | "i32" | "i64" | "isize" => Shape::Signed,
            "u8" | "u16" | "u32" | "u64" | "usize" => Shape::Unsigned,
            "f32" | "f64" => Shape::Float,
            "bool" => Shape::Bool,
            "char" => Shape::Char,
            _ => Shape::Address,
        }
    }

    fn show(self, value: u64, size: u8) -> String {
        let spare = 64 - 8 * u32::from(size.clamp(1, 8));
        match self {
            Shape::Signed => (((value << spare) as i64) >> spare).to_string(),
            Shape::Unsigned => value.to_string(),
            Shape::Float if size == 4 => f32::from_bits(value as u32).to_string(),
            Shape::Float => f64::from_bits(value).to_string(),
            Shape::Bool => (value != 0).to_string(),
            Shape::Char => match char::from_u32(value as u32) {
                Some(letter) => format!("{letter:?}"),
                None => format!("{value:#x}"),
            },
            Shape::Address if value == 0 => "null".into(),
            Shape::Address => format!("{value:#x}"),
        }
    }
}

/// What one call has by a name.
enum Found {
    /// With where that call began, when it is in that call's stack.
    At(Place, Shape, Option<(u64, u64)>),
    /// A variable with no address in this build.
    Elsewhere,
    Nowhere,
}

/// Whether this names a variable, or a part of one, and does nothing else.
///
/// gdb works out whatever it is given, and that includes assigning to the
/// program and calling into it.
pub fn names_a_variable(text: &str) -> bool {
    let letters = text.chars().all(|c| c.is_alphanumeric() || "_.[]*()->".contains(c));
    // Grouping opens on a dereference and closes on a field. A call does not.
    let mut before = None;
    let grouped = text.char_indices().all(|(at, c)| {
        let after = text[at + c.len_utf8()..].chars().next();
        let fine = match c {
            '(' => before.is_none_or(|b| b == '*' || b == '(') && after == Some('*'),
            ')' => matches!(after, None | Some('.' | '[' | ')')),
            '-' => after == Some('>'),
            '>' => before == Some('-'),
            _ => true,
        };
        before = Some(c);
        fine
    });
    letters && grouped && text.chars().any(|c| c.is_alphabetic() || c == '_')
}

impl Search<'_> {
    /// From where it stopped, back through every change to a variable of the
    /// reader's own code.
    pub(crate) fn changes(&mut self, variable: &str) -> Result<Origin> {
        if !names_a_variable(variable) {
            return Err(Error::Other(format!(
                "`{variable}` is not the name of a variable. Give one, or a field of one, such as \
                 `total` or `account.balance`"
            )));
        }
        let (place, shape) = self.find(variable)?;
        let Place::Memory { address, size } = place else {
            return Err(Error::Other(format!("`{variable}` {NO_PLACE}")));
        };
        let mut holds = self.value(&place)?;
        self.note_as(MomentKind::Crashed, shape.show(holds, size))?;
        while self.steps.len() < STEPS {
            if !self.back_to_write(address, size)? {
                return Ok(match self.fence {
                    Some(_) => Origin::CallBegan,
                    None => Origin::BeforeRecording,
                });
            }
            // It is about to be written, so this is what it was.
            let was = self.value(&place)?;
            self.note_as(MomentKind::Changed, shape.show(holds, size))?;
            let at = self.session.position()?;
            let (text, _) = self.session.instruction()?;
            self.steps.push(format!(
                "instruction {at}: `{text}` changed it from {} to {}",
                shape.show(was, size),
                shape.show(holds, size)
            ));
            holds = was;
        }
        Ok(Origin::OutOfSteps)
    }

    /// Where a variable is, in the innermost of the reader's calls to have it.
    fn find(&mut self, variable: &str) -> Result<(Place, Shape)> {
        let frames = self.session.frames(200)?;
        let mut kept_elsewhere = false;
        for (index, ..) in self.own(&frames) {
            match self.in_call(index, |search, index| search.find_in(index, variable))? {
                Found::At(place, shape, fence) => {
                    self.fence = fence;
                    return Ok((place, shape));
                }
                Found::Elsewhere => kept_elsewhere = true,
                Found::Nowhere => {}
            }
        }
        Err(Error::Other(match kept_elsewhere {
            true => format!("`{variable}` {NO_PLACE}"),
            false => format!("there is no `{variable}` in your code where it crashed"),
        }))
    }

    /// The same, in one call.
    fn find_in(&mut self, index: usize, variable: &str) -> Result<Found> {
        self.session.ask(&format!("-stack-select-frame {index}"))?;
        let address = match self.session.number(&format!("&({variable})")) {
            Ok(address) => address,
            Err(Error::Other(said))
                if ["No symbol", "no member named", "not a structure"]
                    .iter()
                    .any(|reason| said.contains(reason)) =>
            {
                return Ok(Found::Nowhere);
            }
            // It knows the name, and there is no address to it.
            Err(Error::Other(_)) => return Ok(Found::Elsewhere),
            Err(error) => return Err(error),
        };
        let size = self.session.number(&format!("sizeof({variable})"))?;
        let said = self.session.say(&format!("whatis {variable}"))?;
        let kind = said.trim().strip_prefix("type = ").unwrap_or_default().to_string();
        let Some(size) = u8::try_from(size).ok().filter(|size| [1, 2, 4, 8].contains(size)) else {
            return Err(Error::Other(format!(
                "`{variable}` is a {kind} of {size} bytes, and one number at a time can be \
                 watched. Name a field of it"
            )));
        };
        let fence = self.fence_around(address)?;
        self.session.ask("-stack-select-frame 0")?;
        Ok(Found::At(Place::Memory { address, size }, Shape::of(&kind), fence))
    }

    /// Where the selected call began, if that is whose stack the address is in.
    fn fence_around(&mut self, address: u64) -> Result<Option<(u64, u64)>> {
        let said = self.session.say("info frame")?;
        let base = said
            .split_once("frame at 0x")
            .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_hexdigit()).next())
            .and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let Some(base) = base else { return Ok(None) };
        let stack = self.session.number("$rsp")?;
        if !(stack.saturating_sub(128)..base).contains(&address) {
            return Ok(None);
        }
        let start = self.session.function_start(false)?;
        // On entry the return address has been pushed and nothing else.
        Ok(Some((start, base - 8)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_taken_and_anything_that_acts_is_not() {
        for fine in ["total", "account.balance", "*self", "(*self).count", "slots[2]", "a->b", "ağ"]
        {
            assert!(names_a_variable(fine), "{fine}");
        }
        for not in [
            "total = 1",
            "total--",
            "abort()",
            "system(x)",
            "(*f)(*x)",
            "$rip",
            "x\"; shell ls",
            "x y",
            "a\nb",
            "12",
            "",
        ] {
            assert!(!names_a_variable(not), "{not}");
        }
    }

    #[test]
    fn a_value_is_written_as_its_type_is() {
        assert_eq!(Shape::of("i32").show(0xffff_fffe, 4), "-2");
        assert_eq!(Shape::of("u32").show(0xffff_fffe, 4), "4294967294");
        assert_eq!(Shape::of("f64").show(1.5f64.to_bits(), 8), "1.5");
        assert_eq!(Shape::of("bool").show(1, 1), "true");
        assert_eq!(Shape::of("char").show(0x20ac, 4), "'€'");
        assert_eq!(Shape::of("*mut u8").show(0, 8), "null");
        assert_eq!(Shape::of("*mut u8").show(0x40, 8), "0x40");
    }
}

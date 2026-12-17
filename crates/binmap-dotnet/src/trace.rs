//! Where the code .NET compiled while a program ran is, and what it is.
//!
//! Code compiled on the way is in no file. .NET writes down where it put each
//! method if it is asked to (`DOTNET_EnableEventPipe`), in a format of its own
//! that starts with `Nettrace`. Nothing has to be installed for that.
//!
//! It has a sampler too, which is not used. That one only looks where the
//! program can be paused, and cannot tell a thread that waits from one that is
//! busy in a library.

use std::collections::BTreeMap;

/// What to set so that a program writes one as it runs: that each method was
/// compiled or loaded, and which instruction came from which line.
pub fn environment(output: &std::path::Path) -> Vec<(String, String)> {
    // 0x8 is assemblies, 0x10 and 0x20 code compiled now and earlier, and
    // 0x20000 where the instructions came from.
    const ASKED: &str = "Microsoft-Windows-DotNETRuntime:0x20038:5";
    [
        ("DOTNET_EnableEventPipe", "1".to_string()),
        ("DOTNET_EventPipeConfig", ASKED.to_string()),
        ("DOTNET_EventPipeOutputPath", output.display().to_string()),
        // As it goes: a program that is ended while it runs writes no end.
        ("DOTNET_EventPipeOutputStreaming", "1".to_string()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

/// One version of one method. .NET compiles a busy one again, better.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    pub start: u64,
    pub size: u32,
    /// What its assembly calls it, or 0 for one made while running.
    pub token: u32,
    module: u64,
    id: u64,
    time: u64,
    space: String,
    method: String,
    /// Offsets into the code and into what it was compiled from, in order.
    places: Vec<(u32, i32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trace {
    /// By address.
    pub methods: Vec<Method>,
    /// The file of each assembly.
    modules: BTreeMap<u64, String>,
}

impl Method {
    /// As somebody reading the source would say it.
    pub fn name(&self) -> String {
        readable(&self.space, &self.method)
    }

    /// The offset in what it was compiled from, for an offset in the code.
    pub fn origin(&self, offset: u32) -> Option<u32> {
        origin(&self.places, offset)
    }
}

pub(crate) fn origin(places: &[(u32, i32)], offset: u32) -> Option<u32> {
    /// Setting up, which is done once for what comes after it.
    const SETUP: i32 = -2;
    let (before, after) = places.split_at(places.partition_point(|(code, _)| *code <= offset));
    let known = |(_, from): &(u32, i32)| u32::try_from(*from).ok();
    let nearest = before.iter().rposition(|(_, from)| *from == SETUP || *from >= 0)?;
    // Cleaning up, or a check the compiler put in, belongs to what is before
    // it. Where that is only the setup, it is a part of that. One with nothing
    // but setup is all on its first line.
    known(&before[nearest]).or_else(|| after.iter().find_map(known)).or(Some(0))
}

impl Trace {
    pub fn at(&self, address: u64) -> Option<&Method> {
        let after = self.methods.partition_point(|method| method.start <= address);
        let method = self.methods[..after].last()?;
        (address - method.start < u64::from(method.size)).then_some(method)
    }

    /// The file of the assembly a method is in.
    pub fn file(&self, method: &Method) -> Option<&str> {
        self.modules.get(&method.module).map(String::as_str)
    }
}

/// Read what one program wrote, in as many parts as there are. One that was
/// ended while it ran stops anywhere, and what is before that counts.
pub fn read(parts: &[&[u8]]) -> Result<Trace, String> {
    let mut trace = Trace::default();
    let mut places = Vec::new();
    let mut wrong = None;
    for part in parts {
        wrong = wrong.or(trace.read_part(part, &mut places).err());
    }
    if trace.methods.is_empty() {
        return Err(wrong.unwrap_or_else(|| "it names no methods".into()));
    }
    trace.settle(places);
    Ok(trace)
}

impl Trace {
    fn read_part(&mut self, data: &[u8], places: &mut Vec<Places>) -> Result<(), String> {
        let mut input = Input { data, at: 0 };
        if input.take(8) != Some(b"Nettrace") {
            return Err("it does not start the way a .NET trace does".into());
        }
        let length = input.u32().unwrap_or(0) as usize;
        if input.take(length) != Some(b"!FastSerialization.1") {
            return Err("it is in a newer form than Binmap reads".into());
        }
        let mut kinds = BTreeMap::new();
        let mut before = None;
        while let Some((name, block)) = input.block() {
            match name {
                b"MetadataBlock" => events(block, |event| {
                    let mut input = Input { data: event.payload, at: 0 };
                    let kind = (|| Some((input.u32()?, input.text()?, input.u32()?)))();
                    let Some((number, provider, id)) = kind else { return };
                    // One says what happens, and the other what there was at the
                    // end. They number the same things differently.
                    let kind = match (provider.as_str(), id) {
                        ("Microsoft-Windows-DotNETRuntime", 143) => Kind::Method,
                        ("Microsoft-Windows-DotNETRuntime", 152) => Kind::Assembly,
                        ("Microsoft-Windows-DotNETRuntime", 190) => Kind::Places,
                        ("Microsoft-Windows-DotNETRuntimeRundown", 144) => Kind::Method,
                        ("Microsoft-Windows-DotNETRuntimeRundown", 150) => Kind::PlacesBefore,
                        ("Microsoft-Windows-DotNETRuntimeRundown", 154) => Kind::Assembly,
                        _ => return,
                    };
                    kinds.insert(number, kind);
                }),
                b"EventBlock" => events(block, |event| {
                    let Some(kind) = kinds.get(&event.kind) else { return };
                    // What does not read is left out: a method with no name is
                    // shown as that, and the others still are.
                    let _ = self.note(*kind, &event, places, &mut before);
                }),
                _ => {}
            }
        }
        Ok(())
    }

    fn settle(&mut self, places: Vec<Places>) {
        // Said when it was compiled, and again at the end.
        self.methods.sort_by_key(|method| (method.start, method.time));
        self.methods.dedup_by(|again, first| {
            let same = again.start == first.start;
            if same && first.places.is_empty() {
                first.places = std::mem::take(&mut again.places);
            }
            same
        });
        let mut by_id: BTreeMap<u64, Vec<(u64, usize)>> = BTreeMap::new();
        for (index, method) in self.methods.iter().enumerate() {
            by_id.entry(method.id).or_default().push((method.time, index));
        }
        for (id, time, places) in places {
            // Said right after the version it is about, and not which that is.
            let version = by_id
                .get(&id)
                .and_then(|versions| versions.iter().filter(|(said, _)| *said <= time).max());
            if let Some((_, index)) = version {
                self.methods[*index].places = places;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Method,
    Assembly,
    Places,
    /// The same, said at the end.
    PlacesBefore,
}

type Places = (u64, u64, Vec<(u32, i32)>);

impl Trace {
    /// `before` is the places just said, and the method they are about.
    fn note(
        &mut self,
        kind: Kind,
        event: &Event,
        places: &mut Vec<Places>,
        before: &mut Option<(u64, Vec<(u32, i32)>)>,
    ) -> Option<()> {
        let mut input = Input { data: event.payload, at: 0 };
        match kind {
            Kind::Method => {
                let (id, module, start) = (input.u64()?, input.u64()?, input.u64()?);
                let (size, token, _) = (input.u32()?, input.u32()?, input.u32()?);
                let (space, method) = (input.text()?, input.text()?);
                self.methods.push(Method {
                    start,
                    size,
                    token,
                    module,
                    id,
                    time: event.time,
                    space,
                    method,
                    places: before
                        .take()
                        .filter(|(about, _)| *about == id)
                        .map(|(_, places)| places)
                        .unwrap_or_default(),
                });
            }
            Kind::Places | Kind::PlacesBefore => {
                let (id, _) = (input.u64()?, input.u64()?);
                input.take(1)?;
                let count = input.u16()?;
                let from: Vec<u32> = (0..count).map(|_| input.u32()).collect::<Option<_>>()?;
                let code: Vec<u32> = (0..count).map(|_| input.u32()).collect::<Option<_>>()?;
                let mut pairs: Vec<(u32, i32)> =
                    code.into_iter().zip(from.into_iter().map(|from| from as i32)).collect();
                pairs.sort_by_key(|(code, _)| *code);
                match kind {
                    Kind::PlacesBefore => *before = Some((id, pairs)),
                    _ => places.push((id, event.time, pairs)),
                }
            }
            Kind::Assembly => {
                let (module, _) = (input.u64()?, input.u64()?);
                input.take(8)?;
                let file = input.text()?;
                self.modules.insert(module, file);
            }
        }
        Some(())
    }
}

struct Event<'a> {
    kind: u32,
    time: u64,
    payload: &'a [u8],
}

/// Go through the events of a block. Each says only what is different from the
/// one before it.
fn events(block: &[u8], mut visit: impl FnMut(Event)) {
    let mut input = Input { data: block, at: 0 };
    let (Some(header), Some(flags)) = (input.u16(), input.u16()) else { return };
    // The other way of writing them is for a trace nobody writes to a file.
    if flags & 1 == 0 {
        return;
    }
    input.at = header as usize;
    let (mut kind, mut time, mut size) = (0, 0u64, 0);
    let mut next = || {
        let differs = input.take(1)?[0];
        if differs & 1 != 0 {
            kind = input.number()? as u32;
        }
        if differs & 2 != 0 {
            for _ in 0..3 {
                input.number()?;
            }
        }
        for flag in [4, 8] {
            if differs & flag != 0 {
                input.number()?;
            }
        }
        time = time.wrapping_add(input.number()?);
        for flag in [16, 32] {
            if differs & flag != 0 {
                input.take(16)?;
            }
        }
        if differs & 128 != 0 {
            size = input.number()? as usize;
        }
        Some(Event { kind: kind & 0x7fff_ffff, time, payload: input.take(size)? })
    };
    while let Some(event) = next() {
        visit(event);
    }
}

struct Input<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let taken = self.data.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    /// Seven bits at a time, the lowest first.
    fn number(&mut self) -> Option<u64> {
        let mut number = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            number |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    }

    /// UTF-16 up to a zero.
    fn text(&mut self) -> Option<String> {
        let mut units = Vec::new();
        loop {
            match self.u16()? {
                0 => return Some(String::from_utf16_lossy(&units)),
                unit => units.push(unit),
            }
        }
    }

    /// The next object, and what is in it.
    fn block(&mut self) -> Option<(&'a [u8], &'a [u8])> {
        // It begins, its type begins, and that has no type of its own.
        if self.take(3)? != [5, 5, 1] {
            return None;
        }
        self.take(8)?;
        let length = self.u32()? as usize;
        let name = self.take(length)?;
        self.take(1)?;
        let inside = if name == b"Trace" {
            self.take(48)?
        } else {
            let size = self.u32()? as usize;
            self.at = self.at.next_multiple_of(4);
            // Cut short is still worth reading up to there.
            let left = self.data.len().checked_sub(self.at)?;
            self.take(size.min(left))?
        };
        let _ = self.take(1);
        Some((name, inside))
    }
}

/// `Shop.Work+<>c__DisplayClass3_0` and `<Sorted>b__0` as `Shop.Work.Sorted
/// (lambda)`. What the compiler made is named after what it was made from.
pub(crate) fn readable(space: &str, method: &str) -> String {
    // What a generic one was made for is left out: it is one function to
    // whoever wrote it.
    let space = space.split('[').next().unwrap_or(space);
    let mut parts = Vec::new();
    let mut made_from = None;
    for part in space.split('+') {
        match part.strip_prefix('<').and_then(|rest| rest.split_once('>')) {
            // `<Run>d__5`: an async method or one with `yield`.
            Some((from, _)) if !from.is_empty() => made_from = Some(from),
            Some(_) => {}
            None => parts.push(part.split('`').next().unwrap_or(part)),
        }
    }
    let within = parts.join(".");
    // `<Sorted>b__0` is a lambda, and `<Main>g__Add|0_0` a function inside.
    let inner = |name: &'_ str| -> Option<(String, String)> {
        let (from, rest) = name.strip_prefix('<')?.rsplit_once('>')?;
        // `<<Main>$>g__Add`: in a file that is a program by itself, the
        // method it is in has such a name too.
        let from = from.strip_prefix('<').and_then(|from| from.split('>').next()).unwrap_or(from);
        Some((from.to_string(), rest.to_string()))
    };
    let made = inner(method);
    let made = made.as_ref().map(|(from, rest)| (from.as_str(), rest.as_str()));
    let (method, note) = match made {
        // `<Main>` is what .NET starts, where `Main` is async.
        Some((from, "$" | "")) => (from, String::new()),
        Some((from, rest)) => {
            match rest.strip_prefix("g__").and_then(|rest| rest.split('|').next()) {
                Some(name) => (from, format!(".{name}")),
                None => (from, " (lambda)".into()),
            }
        }
        None => match (made_from, method) {
            (Some(from), "MoveNext") => (from, String::new()),
            (Some(from), other) => (from, format!(" ({other})")),
            (None, ".ctor") => ("constructor", String::new()),
            (None, ".cctor") => ("static constructor", String::new()),
            (None, method) => (method, String::new()),
        },
    };
    match within.is_empty() {
        true => format!("{method}{note}"),
        false => format!("{within}.{method}{note}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_up_is_on_the_line_of_what_comes_after() {
        // A version of `Main` in `corpus/dotnet/busy` that took over in a loop.
        let places = [(0, -2), (80, -1), (91, 364), (101, 387), (169, -1), (1523, -3)];
        let on = |offset| origin(&places, offset);
        assert_eq!([on(0), on(90), on(95)], [Some(364); 3]);
        assert_eq!([on(101), on(170), on(2000)], [Some(387); 3]);
        // A `catch` has a setup of its own.
        assert_eq!(origin(&[(0, 0), (20, -3), (24, -2), (30, 12)], 25), Some(12));
        assert_eq!(origin(&[(0, -2), (137, -3)], 140), Some(0));
        assert_eq!(origin(&[], 4), None);
    }

    #[test]
    fn what_the_compiler_made_is_named_after_what_somebody_wrote() {
        for (space, method, wanted) in [
            ("Hot.Work", "Mix", "Hot.Work.Mix"),
            ("Hot.Work+<>c", "<Sorted>b__3_0", "Hot.Work.Sorted (lambda)"),
            ("Hot.Work+<>c__DisplayClass3_0", "<Sorted>b__0", "Hot.Work.Sorted (lambda)"),
            ("Hot.Work+<Run>d__5", "MoveNext", "Hot.Work.Run"),
            ("Program", "<Main>$", "Program.Main"),
            ("Program", "<<Main>$>g__Add|0_0", "Program.Main.Add"),
            ("Hot.Work", ".ctor", "Hot.Work.constructor"),
            (
                "System.Linq.Enumerable+OrderedIterator`2[System.Int32,System.Int32]",
                "TryGetFirst",
                "System.Linq.Enumerable.OrderedIterator.TryGetFirst",
            ),
        ] {
            assert_eq!(readable(space, method), wanted);
        }
    }
}

//! What a .NET assembly's bytes are spent on.
//!
//! An assembly carries its own list of types and methods (ECMA-335 II.22), so
//! nothing has to be guessed from names the way it is for a native program.
//! Each method says where its code is, and the code says how long it is.
//! Every byte of the file ends up in exactly one part of [`Assembly`].

use std::collections::{BTreeMap, BTreeSet};

/// One assembly, divided up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assembly {
    pub name: String,
    /// Code by type, the largest first. What the compiler made for a type,
    /// such as the class behind an `async` method, is counted with it.
    pub types: Vec<(String, u64)>,
    /// The values fields start with, such as the contents of an array.
    pub constants: u64,
    pub resources: u64,
    /// Names, signatures and the tables of what there is.
    pub metadata: u64,
    /// Headers and padding, and machine code where there is any.
    pub rest: u64,
    /// Whether it also holds machine code compiled ahead of time.
    pub precompiled: bool,
}

impl Assembly {
    pub fn bytes(&self) -> u64 {
        let code: u64 = self.types.iter().map(|(_, bytes)| bytes).sum();
        code + self.constants + self.resources + self.metadata + self.rest
    }
}

/// Read one. `None` is a file that is not an assembly: a native library has
/// the same ending. An error is an assembly that does not hold together.
pub fn read(data: &[u8]) -> Result<Option<Assembly>, String> {
    let Some(image) = Image::read(data) else { return Ok(None) };
    let assembly = image.assembly().ok_or("it is cut short, or damaged")?;
    match assembly.bytes() == data.len() as u64 {
        true => Ok(Some(assembly)),
        false => Err("its parts add up to more than the file".into()),
    }
}

/// What the members of an assembly are called, and which build it is.
pub struct Names<'a> {
    tables: Tables<'a>,
    /// Where in the file the 16 bytes are that no other build has.
    pub build: usize,
}

impl<'a> Names<'a> {
    pub fn read(file: &'a [u8]) -> Option<Self> {
        let tables = Image::read(file)?.tables()?;
        // The only row of the first table: its third cell is a number in a
        // list of such 16 bytes, counted from one.
        let index = tables.cell(0, 0, 2)?.checked_sub(1)? as usize;
        let id = tables.ids.get(index * 16..index * 16 + 16)?;
        let build = id.as_ptr() as usize - file.as_ptr() as usize;
        Some(Self { tables, build })
    }

    /// The readable name of a method or a type.
    pub fn of(&self, token: u32) -> Option<String> {
        let row = (token & 0xff_ffff).checked_sub(1)?;
        match (token >> 24) as usize {
            TYPE => Some(self.tables.path(row)?.replace('+', ".")),
            METHOD => {
                let method = self.tables.string(self.tables.cell(METHOD, row, 3)?)?;
                // The last type whose methods begin at this one or before.
                let (mut low, mut high) = (0, self.tables.rows[TYPE]);
                while high - low > 1 {
                    let middle = low + (high - low) / 2;
                    match self.tables.cell(TYPE, middle, 5)? <= row + 1 {
                        true => low = middle,
                        false => high = middle,
                    }
                }
                Some(crate::trace::readable(&self.tables.path(low)?, &method))
            }
            _ => None,
        }
    }
}

/// The file, and how addresses in it map to places.
pub(crate) struct Image<'a> {
    data: &'a [u8],
    /// Address, length and place in the file of each section.
    sections: Vec<(u32, u32, u32)>,
    metadata: (u32, u32),
    resources: (u32, u32),
    /// Where code that was compiled already is described, or 0.
    pub(crate) native: u32,
}

pub(crate) fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

impl<'a> Image<'a> {
    pub(crate) fn read(data: &'a [u8]) -> Option<Self> {
        if !data.starts_with(b"MZ") {
            return None;
        }
        let header = u32_at(data, 0x3c)? as usize;
        if data.get(header..header.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let count = u16_at(data, header + 6)? as usize;
        let optional = header + 24;
        let length = u16_at(data, header + 20)? as usize;
        let directories = match u16_at(data, optional)? {
            0x10b => optional + 96,
            0x20b => optional + 112,
            _ => return None,
        };
        let sections = (0..count)
            .map(|index| {
                let at = optional + length + index * 40;
                Some((u32_at(data, at + 12)?, u32_at(data, at + 16)?, u32_at(data, at + 20)?))
            })
            .collect::<Option<Vec<_>>>()?;

        // The fifteenth directory is what makes it an assembly.
        if u32_at(data, directories - 4)? < 15 {
            return None;
        }
        let pair = |at: usize| Some((u32_at(data, at)?, u32_at(data, at + 4)?));
        let (runtime, size) = pair(directories + 14 * 8)?;
        if size == 0 {
            return None;
        }
        let mut image = Self { data, sections, metadata: (0, 0), resources: (0, 0), native: 0 };
        let at = image.place(runtime)?;
        image.metadata = pair(at + 8)?;
        image.resources = pair(at + 24)?;
        image.native = match pair(at + 64)? {
            (_, 0) => 0,
            (native, _) => native,
        };
        Some(image)
    }

    pub(crate) fn place(&self, address: u32) -> Option<usize> {
        self.sections.iter().find_map(|(start, length, place)| {
            let inside = address.checked_sub(*start).filter(|offset| offset < length)?;
            Some(*place as usize + inside as usize)
        })
    }

    pub(crate) fn tables(&self) -> Option<Tables<'a>> {
        let start = self.place(self.metadata.0)?;
        Tables::read(self.data.get(start..start.checked_add(self.metadata.1 as usize)?)?)
    }

    /// The instructions of the method of this name, where there is only one.
    pub(crate) fn instructions(&self, tables: &Tables, name: &str) -> Option<&'a [u8]> {
        let method = (0..tables.rows[METHOD]).find(|row| {
            let text = tables.cell(METHOD, *row, 3).and_then(|at| tables.string(at));
            text.as_deref() == Some(name)
        })?;
        let at = self.place(tables.cell(METHOD, method, 0)?)?;
        let first = *self.data.get(at)?;
        let (start, length) = match first & 3 {
            2 => (at + 1, (first >> 2) as usize),
            3 => {
                let header = (u16_at(self.data, at)? >> 12) as usize * 4;
                (at + header, u32_at(self.data, at + 4)? as usize)
            }
            _ => return None,
        };
        self.data.get(start..start.checked_add(length)?)
    }

    fn assembly(&self) -> Option<Assembly> {
        let tables = self.tables()?;

        // A method's code may be shared, and is there once.
        let mut counted = BTreeSet::new();
        let mut types: BTreeMap<String, u64> = BTreeMap::new();
        for index in 0..tables.rows[TYPE] {
            let (first, end) = tables.methods(index)?;
            let mut bytes = 0;
            for method in first..end {
                let address = tables.cell(METHOD, method, 0)?;
                // The low bits say what it is written in. Zero is IL.
                let native = tables.cell(METHOD, method, 1)? & 3 != 0;
                if address != 0 && !native && counted.insert(address) {
                    bytes += self.code(address)?;
                }
            }
            if bytes > 0 {
                *types.entry(tables.outermost(index)?).or_default() += bytes;
            }
        }
        let mut types: Vec<_> = types.into_iter().collect();
        types.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));

        let mut constants = 0;
        for index in 0..tables.rows[FIELD_PLACE] {
            if counted.insert(tables.cell(FIELD_PLACE, index, 0)?) {
                let field = tables.cell(FIELD_PLACE, index, 1)?.checked_sub(1)?;
                constants += tables.size_of(field).unwrap_or(0);
            }
        }

        let code: u64 = types.iter().map(|(_, bytes)| bytes).sum();
        let (resources, metadata) = (self.resources.1 as u64, self.metadata.1 as u64);
        let known = code + constants + resources + metadata;
        Some(Assembly {
            name: tables.string(tables.cell(ASSEMBLY, 0, 7)?)?,
            types,
            constants,
            resources,
            metadata,
            rest: (self.data.len() as u64).saturating_sub(known),
            precompiled: self.native != 0,
        })
    }

    /// How long the code at an address is, with its header and the list of
    /// what it catches (II.25.4).
    fn code(&self, address: u32) -> Option<u64> {
        let at = self.place(address)?;
        let first = *self.data.get(at)?;
        if first & 3 == 2 {
            return Some(1 + (first >> 2) as u64);
        }
        if first & 3 != 3 {
            return None;
        }
        let flags = u16_at(self.data, at)?;
        let mut end = at + (flags >> 12) as usize * 4 + u32_at(self.data, at + 4)? as usize;
        let mut more = flags & 8 != 0;
        while more {
            end = end.next_multiple_of(4);
            let head = u32_at(self.data, end)?;
            let kind = head as u8;
            // Some compilers leave the four bytes of the head out of the size.
            let (size, each) = match kind & 0x40 != 0 {
                true => (head as usize >> 8, 24),
                false => (head as usize >> 8 & 0xff, 12),
            };
            end += 4 + size / each * each;
            more = kind & 0x80 != 0;
        }
        (end <= self.data.len()).then_some((end - at) as u64)
    }
}

const TYPE_ELSEWHERE: usize = 1;
const TYPE: usize = 2;
const FIELD: usize = 4;
const METHOD: usize = 6;
const MEMBER_ELSEWHERE: usize = 10;
const LAYOUT: usize = 15;
const TYPE_MADE: usize = 27;
const FIELD_PLACE: usize = 29;
const ASSEMBLY: usize = 32;
const ASSEMBLY_ELSEWHERE: usize = 35;
const NESTED: usize = 41;
const METHOD_MADE: usize = 43;

/// A number written in as few bytes as it needs (II.23.2).
pub(crate) fn compressed(data: &[u8]) -> Option<u32> {
    Some(match data {
        [a, ..] if a & 0x80 == 0 => *a as u32,
        [a, b, ..] if a & 0xc0 == 0x80 => u32::from_be_bytes([0, 0, a & 0x3f, *b]),
        [a, b, c, d, ..] => u32::from_be_bytes([a & 0x1f, *b, *c, *d]),
        _ => return None,
    })
}

/// What a column of a table holds, which decides how wide it is.
#[derive(Clone, Copy)]
enum Column {
    Two,
    Four,
    Text,
    Guid,
    Blob,
    /// A row of one table.
    Row(usize),
    /// A row of one of several, with this many bits to say which.
    Any(u32, &'static [usize]),
}

use Column::{Any, Blob, Four, Guid, Row, Text, Two};

const A_TYPE: Column = Any(2, &[2, 1, 27]);
const A_METHOD: Column = Any(1, &[6, 10]);
const ANY_WITH_ATTRIBUTES: Column =
    Any(5, &[6, 4, 1, 2, 8, 9, 10, 0, 14, 23, 20, 17, 26, 27, 32, 35, 38, 39, 40, 42, 44, 43]);
const ELSEWHERE: Column = Any(2, &[38, 35, 39]);

/// The tables up to the last one that is read, in order (II.22).
const COLUMNS: [&[Column]; 44] = [
    &[Two, Text, Guid, Guid, Guid],
    &[Any(2, &[0, 26, 35, 1]), Text, Text],
    &[Four, Text, Text, A_TYPE, Row(4), Row(6)],
    &[Row(4)],
    &[Two, Text, Blob],
    &[Row(6)],
    &[Four, Two, Two, Text, Blob, Row(8)],
    &[Row(8)],
    &[Two, Two, Text],
    &[Row(2), A_TYPE],
    &[Any(3, &[2, 1, 26, 6, 27]), Text, Blob],
    &[Two, Any(2, &[4, 8, 23]), Blob],
    &[ANY_WITH_ATTRIBUTES, Any(3, &[6, 10]), Blob],
    &[Any(1, &[4, 8]), Blob],
    &[Two, Any(2, &[2, 6, 32]), Blob],
    &[Two, Four, Row(2)],
    &[Four, Row(4)],
    &[Blob],
    &[Row(2), Row(20)],
    &[Row(20)],
    &[Two, Text, A_TYPE],
    &[Row(2), Row(23)],
    &[Row(23)],
    &[Two, Text, Blob],
    &[Two, Row(6), Any(1, &[20, 23])],
    &[Row(2), A_METHOD, A_METHOD],
    &[Text],
    &[Blob],
    &[Two, Any(1, &[4, 6]), Text, Row(26)],
    &[Four, Row(4)],
    &[Four, Four],
    &[Four],
    &[Four, Two, Two, Two, Two, Four, Blob, Text, Text],
    &[Four],
    &[Four, Four, Four],
    &[Two, Two, Two, Two, Four, Blob, Text, Text, Blob],
    &[Four, Row(35)],
    &[Four, Four, Four, Row(35)],
    &[Four, Text, Blob],
    &[Four, Four, Text, Text, ELSEWHERE],
    &[Four, Four, Text, ELSEWHERE],
    &[Row(2), Row(2)],
    &[Two, Two, Any(1, &[2, 6]), Text],
    &[A_METHOD, Blob],
];

/// The tables, and the heaps their columns point into.
pub(crate) struct Tables<'a> {
    data: &'a [u8],
    strings: &'a [u8],
    blobs: &'a [u8],
    ids: &'a [u8],
    /// Which of the three heaps need four bytes to point into.
    wide: u8,
    rows: [u32; 64],
    starts: [usize; 44],
    /// The type each nested type is in, both counted from zero.
    inside: BTreeMap<u32, u32>,
}

impl<'a> Tables<'a> {
    fn read(metadata: &'a [u8]) -> Option<Self> {
        if u32_at(metadata, 0)? != 0x424A_5342 {
            return None;
        }
        let mut at = 16 + u32_at(metadata, 12)? as usize;
        let count = u16_at(metadata, at.checked_add(2)?)?;
        at += 4;
        let (mut data, mut strings, mut blobs, mut ids) = (None, &[][..], &[][..], &[][..]);
        for _ in 0..count {
            let (start, size) =
                (u32_at(metadata, at)? as usize, u32_at(metadata, at + 4)? as usize);
            let name = metadata.get(at + 8..)?;
            let name = &name[..name.iter().take(32).position(|byte| *byte == 0)?];
            let stream = metadata.get(start..start.checked_add(size)?)?;
            match name {
                b"#~" | b"#-" => data = Some(stream),
                b"#Strings" => strings = stream,
                b"#Blob" => blobs = stream,
                b"#GUID" => ids = stream,
                _ => {}
            }
            at += 8 + (name.len() + 1).next_multiple_of(4);
        }

        let data = data?;
        let wide = *data.get(6)?;
        let valid = u32_at(data, 8)? as u64 | (u32_at(data, 12)? as u64) << 32;
        let mut rows = [0; 64];
        let mut at = 24;
        for (table, count) in rows.iter_mut().enumerate() {
            if valid >> table & 1 == 1 {
                *count = u32_at(data, at)?;
                at += 4;
            }
        }
        if wide & 0x40 != 0 {
            at += 4;
        }
        let mut tables = Self {
            data,
            strings,
            blobs,
            ids,
            wide,
            rows,
            starts: [0; 44],
            inside: BTreeMap::new(),
        };
        for table in 0..COLUMNS.len() {
            tables.starts[table] = at;
            at = at.checked_add(tables.width(table).checked_mul(rows[table] as usize)?)?;
        }
        // A count nobody has room for would be a very long loop.
        if at > data.len() {
            return None;
        }
        for index in 0..tables.rows[NESTED] {
            let inner = tables.cell(NESTED, index, 0)?.checked_sub(1)?;
            let outer = tables.cell(NESTED, index, 1)?.checked_sub(1)?;
            tables.inside.insert(inner, outer);
        }
        Some(tables)
    }

    fn column(&self, column: Column) -> usize {
        let wide = match column {
            Two => false,
            Four => true,
            Text => self.wide & 1 != 0,
            Guid => self.wide & 2 != 0,
            Blob => self.wide & 4 != 0,
            Row(table) => self.rows[table] >= 1 << 16,
            Any(bits, tables) => tables.iter().any(|table| self.rows[*table] >= 1 << (16 - bits)),
        };
        if wide { 4 } else { 2 }
    }

    fn width(&self, table: usize) -> usize {
        COLUMNS[table].iter().map(|column| self.column(*column)).sum()
    }

    /// One cell, with the row counted from zero.
    fn cell(&self, table: usize, row: u32, column: usize) -> Option<u32> {
        if row >= self.rows[table] {
            return None;
        }
        let before: usize = COLUMNS[table][..column].iter().map(|one| self.column(*one)).sum();
        let at = self.starts[table] + row as usize * self.width(table) + before;
        match self.column(COLUMNS[table][column]) {
            2 => u16_at(self.data, at).map(u32::from),
            _ => u32_at(self.data, at),
        }
    }

    fn string(&self, at: u32) -> Option<String> {
        let text = self.strings.get(at as usize..)?;
        let end = text.iter().position(|byte| *byte == 0)?;
        Some(String::from_utf8_lossy(&text[..end]).into_owned())
    }

    /// A type with every one it is inside of, as .NET writes it: `A.B+C`.
    fn path(&self, mut index: u32) -> Option<String> {
        let mut path = String::new();
        for _ in 0..64 {
            let name = self.string(self.cell(TYPE, index, 1)?)?;
            path = if path.is_empty() { name } else { format!("{name}+{path}") };
            let Some(outer) = self.inside.get(&index) else {
                let space = self.string(self.cell(TYPE, index, 2)?)?;
                return Some(if space.is_empty() { path } else { format!("{space}.{path}") });
            };
            index = *outer;
        }
        None
    }

    /// The methods of a type: from its first to the first of the next.
    fn methods(&self, index: u32) -> Option<(u32, u32)> {
        let first = self.cell(TYPE, index, 5)?.checked_sub(1)?;
        let end = match index + 1 < self.rows[TYPE] {
            true => self.cell(TYPE, index + 1, 5)?.checked_sub(1)?,
            false => self.rows[METHOD],
        };
        Some((first, end))
    }

    /// Which assembly a method is in, and the outermost type there, given the
    /// token an instruction names it by.
    pub(crate) fn method_home(&self, token: u32) -> Option<(String, String)> {
        let row = (token & 0xff_ffff).checked_sub(1)?;
        match (token >> 24) as usize {
            // One made from a generic method: what it was made from.
            METHOD_MADE => {
                let from = self.cell(METHOD_MADE, row, 0)?;
                let table = if from & 1 == 0 { METHOD } else { MEMBER_ELSEWHERE };
                self.method_home((table as u32) << 24 | from >> 1)
            }
            MEMBER_ELSEWHERE => {
                let of = self.cell(MEMBER_ELSEWHERE, row, 0)?;
                let table = *[TYPE, TYPE_ELSEWHERE, 26, METHOD, TYPE_MADE].get(of as usize & 7)?;
                self.type_home((table as u32) << 24 | of >> 3)
            }
            _ => None,
        }
    }

    fn type_home(&self, token: u32) -> Option<(String, String)> {
        let mut row = (token & 0xff_ffff).checked_sub(1)?;
        match (token >> 24) as usize {
            TYPE_ELSEWHERE => {}
            TYPE_MADE => {
                let blob = self.blobs.get(self.cell(TYPE_MADE, row, 0)? as usize..)?;
                let skip = match *blob.first()? {
                    byte if byte & 0x80 == 0 => 1,
                    byte if byte & 0xc0 == 0x80 => 2,
                    _ => 4,
                };
                // A type made from a generic one: what it was made from.
                let [0x15, 0x11 | 0x12, rest @ ..] = blob.get(skip..)? else { return None };
                let from = compressed(rest)?;
                let table = *[TYPE, TYPE_ELSEWHERE, TYPE_MADE].get(from as usize & 3)?;
                return (table != TYPE_MADE)
                    .then(|| self.type_home((table as u32) << 24 | from >> 2))?;
            }
            _ => return None,
        }
        for _ in 0..64 {
            let scope = self.cell(TYPE_ELSEWHERE, row, 0)?;
            let inside = (scope >> 2).checked_sub(1)?;
            match scope & 3 {
                3 => row = inside,
                2 => {
                    let name = self.string(self.cell(TYPE_ELSEWHERE, row, 1)?)?;
                    let space = self.string(self.cell(TYPE_ELSEWHERE, row, 2)?)?;
                    let name = if space.is_empty() { name } else { format!("{space}.{name}") };
                    let assembly = self.string(self.cell(ASSEMBLY_ELSEWHERE, inside, 6)?)?;
                    return Some((assembly, name));
                }
                _ => return None,
            }
        }
        None
    }

    fn outermost(&self, index: u32) -> Option<String> {
        let mut index = index;
        // Nobody nests this deep. A damaged file may go round in a circle.
        for _ in 0..64 {
            let Some(outer) = self.inside.get(&index) else {
                let name = self.string(self.cell(TYPE, index, 1)?)?;
                let space = self.string(self.cell(TYPE, index, 2)?)?;
                return Some(if space.is_empty() { name } else { format!("{space}.{name}") });
            };
            index = *outer;
        }
        None
    }

    /// How many bytes a field's starting value takes, from its type.
    fn size_of(&self, field: u32) -> Option<u64> {
        let blob = self.blobs.get(self.cell(FIELD, field, 2)? as usize..)?;
        // How long the signature is, which is always one byte for these, then
        // what it is the signature of.
        let [_, 6, kind, rest @ ..] = blob else { return None };
        Some(match kind {
            0x02 | 0x04 | 0x05 => 1,
            0x03 | 0x06 | 0x07 => 2,
            0x08 | 0x09 | 0x0c => 4,
            0x0a | 0x0b | 0x0d => 8,
            0x11 => {
                let token = compressed(rest)?;
                // Only a type that is in here says how big it is.
                if token & 3 != 0 {
                    return None;
                }
                let layout = (0..self.rows[LAYOUT])
                    .find(|row| self.cell(LAYOUT, *row, 2) == Some(token >> 2))?;
                self.cell(LAYOUT, layout, 1)? as u64
            }
            _ => return None,
        })
    }
}

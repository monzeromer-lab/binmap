//! Reading one instruction, as far as following a value through it needs.
//!
//! The text is gdb's own, in Intel order: what is written comes first.

/// Where one operand is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Register(Register),
    Memory(Memory),
    Constant(i64),
}

/// Part of a full-width register: `al` is one byte of `rax`, at 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Register {
    /// The whole register's name.
    pub whole: String,
    pub offset: u8,
    pub size: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory {
    /// 0 where the text does not say, as for `lea`.
    pub size: u8,
    /// Thread-local data is addressed from here.
    pub segment: Option<String>,
    pub base: Option<String>,
    pub index: Option<(String, u8)>,
    pub displacement: i64,
    /// Already worked out, for an address relative to the instruction.
    pub absolute: Option<u64>,
}

impl Memory {
    pub fn registers(&self) -> impl Iterator<Item = &str> {
        self.base.as_deref().into_iter().chain(self.index.as_ref().map(|(name, _)| name.as_str()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    /// Without `rep` or `lock`.
    pub name: String,
    pub repeated: bool,
    pub operands: Vec<Operand>,
    /// The text between `<` and `>`: what a call or a jump goes to.
    pub symbol: Option<String>,
}

impl Instruction {
    pub fn parse(text: &str) -> Option<Self> {
        let (text, note) = match text.split_once('#') {
            Some((text, note)) => (text, Some(note)),
            None => (text, None),
        };
        let symbol = text
            .split_once('<')
            .and_then(|(_, rest)| rest.rsplit_once('>'))
            .map(|(symbol, _)| symbol.to_string());
        let text = text.split('<').next()?.trim();
        let mut words = text.splitn(2, char::is_whitespace);
        let mut name = words.next()?;
        let mut rest = words.next().unwrap_or("").trim();
        let mut repeated = false;
        while ["rep", "repz", "repnz", "lock", "bnd", "notrack", "data16", "cs"].contains(&name) {
            repeated |= name.starts_with("rep");
            let mut words = rest.splitn(2, char::is_whitespace);
            name = words.next()?;
            rest = words.next().unwrap_or("").trim();
        }
        let absolute =
            note.and_then(|note| number(note.split_whitespace().next()?)).map(|n| n as u64);
        let operands = split_operands(rest)
            .into_iter()
            .filter_map(|operand| parse_operand(operand, absolute))
            .collect();
        Some(Self { name: name.to_string(), repeated, operands, symbol })
    }

    pub fn is_conditional_jump(&self) -> bool {
        self.name.starts_with('j') && self.name != "jmp"
    }

    pub fn is_call(&self) -> bool {
        self.name == "call"
    }

    /// Copies its second operand into its first unchanged, apart from width.
    pub fn is_copy(&self) -> bool {
        let name = self.name.strip_prefix('v').unwrap_or(&self.name);
        // These take one half of a register to the other half, or to both.
        let halves = ["movhps", "movhpd", "movlhps", "movhlps", "movddup", "movshdup", "movsldup"];
        name.starts_with("mov")
            && !name.starts_with("movmsk")
            && !halves.contains(&name)
            && self.operands.len() == 2
    }

    /// Reads its operands and writes none of them.
    fn only_reads(&self) -> bool {
        matches!(
            self.name.as_str(),
            "cmp" | "test" | "jmp" | "call" | "ret" | "push" | "nop" | "bt" | "endbr64" | "leave"
        ) || self.name.starts_with('j')
            || self.name.contains("comis")
            || self.name.starts_with("prefetch")
            || self.name.starts_with("cmps")
            || self.name.starts_with("scas")
            || self.name.starts_with("ptest")
            || self.name.starts_with("vptest")
    }

    /// Whether running this may change `register`.
    pub fn writes(&self, register: &Register) -> bool {
        let whole = register.whole.as_str();
        let implied: &[&str] = match self.name.as_str() {
            "mul" | "div" | "idiv" => &["rax", "rdx"],
            "imul" if self.operands.len() == 1 => &["rax", "rdx"],
            "cdqe" | "cwde" | "cbw" | "lahf" => &["rax"],
            "cdq" | "cqo" | "cwd" => &["rdx"],
            "syscall" => &["rax", "rcx", "r11"],
            "rdtsc" | "rdtscp" | "xgetbv" => &["rax", "rdx", "rcx"],
            "cpuid" => &["rax", "rbx", "rcx", "rdx"],
            "cmpxchg" | "cmpxchg8b" | "cmpxchg16b" => &["rax", "rdx"],
            "leave" => &["rbp", "rsp"],
            name if name.starts_with("movs") && self.has_string_operands() => {
                &["rsi", "rdi", "rcx"]
            }
            name if name.starts_with("stos") => &["rdi", "rcx"],
            _ => &[],
        };
        if implied.contains(&whole) {
            return true;
        }
        let covers = |operand: Option<&Operand>| match operand {
            Some(Operand::Register(written)) if written.whole == whole => {
                // Writing four bytes of a register clears the other four.
                let end = if written.size >= 4 { u8::MAX } else { written.offset + written.size };
                register.offset < end && written.offset < register.offset + register.size
            }
            _ => false,
        };
        match self.name.as_str() {
            "xchg" | "xadd" => covers(self.operands.first()) || covers(self.operands.get(1)),
            _ => !self.only_reads() && covers(self.operands.first()),
        }
    }

    /// `movs` the string copy, not `movsd` the register move.
    pub fn has_string_operands(&self) -> bool {
        matches!(
            self.operands.as_slice(),
            [Operand::Memory(to), Operand::Memory(from)]
                if to.base.as_deref() == Some("rdi") && from.base.as_deref() == Some("rsi")
        )
    }
}

/// Kept from one side of a call to the other, by agreement.
pub fn survives_a_call(whole: &str) -> bool {
    matches!(whole, "rbx" | "rbp" | "r12" | "r13" | "r14" | "r15" | "rsp")
}

fn split_operands(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

fn parse_operand(text: &str, absolute: Option<u64>) -> Option<Operand> {
    if let Some(constant) = number(text) {
        return Some(Operand::Constant(constant));
    }
    if let Some(register) = register(text) {
        return Some(Operand::Register(register));
    }
    let size = [
        ("BYTE PTR", 1),
        ("XMMWORD PTR", 16),
        ("YMMWORD PTR", 32),
        ("ZMMWORD PTR", 64),
        ("QWORD PTR", 8),
        ("DWORD PTR", 4),
        ("WORD PTR", 2),
    ]
    .into_iter()
    .find(|(name, _)| text.starts_with(name))
    .map_or(0, |(_, size)| size);
    let segment = text
        .split_once(':')
        .and_then(|(before, _)| before.split_whitespace().last())
        .filter(|segment| matches!(*segment, "fs" | "gs"))
        .map(str::to_string);
    let mut memory = Memory { size, segment, ..Memory::default() };
    let Some((_, inside)) = text.split_once('[') else {
        // `fs:0x28` or `ds:0x8`, with no brackets at all.
        memory.displacement = number(text.split_once(':')?.1)?;
        return Some(Operand::Memory(memory));
    };
    let inside = inside.split(']').next()?;
    let mut start = 0;
    let ends = inside.char_indices().skip(1).filter(|(_, c)| matches!(c, '+' | '-'));
    let ends: Vec<usize> = ends.map(|(at, _)| at).chain([inside.len()]).collect();
    for end in ends {
        let term = &inside[start..end];
        start = end;
        let bare = term.trim_start_matches('+');
        if let Some(value) = number(bare) {
            memory.displacement = memory.displacement.wrapping_add(value);
        } else if let Some((name, scale)) = bare.split_once('*') {
            memory.index = Some((register(name)?.whole, scale.parse().ok()?));
        } else if bare == "rip" {
            memory.absolute = absolute;
        } else {
            memory.base = Some(register(bare)?.whole);
        }
    }
    Some(Operand::Memory(memory))
}

fn number(text: &str) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let value = match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok()? as i64,
        None => digits.parse().ok()?,
    };
    Some(if negative { value.wrapping_neg() } else { value })
}

fn register(name: &str) -> Option<Register> {
    let part =
        |whole: &str, offset, size| Some(Register { whole: whole.to_string(), offset, size });
    for (prefix, size) in [("xmm", 16), ("ymm", 32), ("zmm", 64)] {
        if let Some(number) = name.strip_prefix(prefix) {
            number.parse::<u8>().ok()?;
            return part(&format!("xmm{number}"), 0, size);
        }
    }
    const NAMED: [[&str; 4]; 8] = [
        ["rax", "eax", "ax", "al"],
        ["rbx", "ebx", "bx", "bl"],
        ["rcx", "ecx", "cx", "cl"],
        ["rdx", "edx", "dx", "dl"],
        ["rsi", "esi", "si", "sil"],
        ["rdi", "edi", "di", "dil"],
        ["rbp", "ebp", "bp", "bpl"],
        ["rsp", "esp", "sp", "spl"],
    ];
    for names in NAMED {
        if let Some(at) = names.iter().position(|known| *known == name) {
            return part(names[0], 0, 8 >> at);
        }
    }
    if let Some(at) = ["ah", "bh", "ch", "dh"].iter().position(|known| *known == name) {
        return part(["rax", "rbx", "rcx", "rdx"][at], 1, 1);
    }
    let digits = name.strip_prefix('r')?;
    let (digits, size) = match digits.as_bytes().last()? {
        b'd' => (&digits[..digits.len() - 1], 4),
        b'w' => (&digits[..digits.len() - 1], 2),
        b'b' | b'l' => (&digits[..digits.len() - 1], 1),
        _ => (digits, 8),
    };
    let number: u8 = digits.parse().ok()?;
    (8..16).contains(&number).then_some(())?;
    part(&format!("r{number}"), 0, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Instruction {
        Instruction::parse(text).expect("it reads")
    }

    fn whole(name: &str) -> Register {
        register(name).expect("a register")
    }

    #[test]
    fn a_load_names_its_register_and_its_address() {
        let load = parse("mov    rax,QWORD PTR [rbx+rcx*8-0x10]");
        assert!(load.is_copy());
        assert_eq!(load.operands[0], Operand::Register(whole("rax")));
        assert_eq!(
            load.operands[1],
            Operand::Memory(Memory {
                size: 8,
                base: Some("rbx".into()),
                index: Some(("rcx".into(), 8)),
                displacement: -0x10,
                ..Memory::default()
            })
        );
    }

    #[test]
    fn an_address_relative_to_the_instruction_is_the_one_gdb_worked_out() {
        let load = parse("mov    rax,QWORD PTR [rip+0x3e25c]        # 0x5555555a73f8");
        let Operand::Memory(memory) = &load.operands[1] else { panic!("{load:?}") };
        assert_eq!(memory.absolute, Some(0x5555_555a_73f8));
        let guard = parse("sub    rax,QWORD PTR fs:0x28");
        let Operand::Memory(memory) = &guard.operands[1] else { panic!("{guard:?}") };
        assert_eq!((memory.segment.as_deref(), memory.displacement), (Some("fs"), 0x28));
        let fixed = parse("mov    QWORD PTR ds:0x8,0x1");
        let Operand::Memory(memory) = &fixed.operands[0] else { panic!("{fixed:?}") };
        assert_eq!((memory.registers().count(), memory.displacement), (0, 8));
    }

    #[test]
    fn a_call_keeps_the_name_it_goes_to_and_has_no_operand_made_of_it() {
        let call = parse("call   0x555555568f10 <_RNvCs1_7culprit4busy>");
        assert!(call.is_call());
        assert_eq!(call.symbol.as_deref(), Some("_RNvCs1_7culprit4busy"));
        assert_eq!(call.operands, [Operand::Constant(0x5555_5556_8f10)]);
    }

    #[test]
    fn writing_half_a_register_changes_all_of_it_and_a_byte_does_not() {
        let upper = Register { whole: "rax".into(), offset: 4, size: 4 };
        assert!(parse("mov eax,0x1").writes(&upper));
        assert!(!parse("mov al,0x1").writes(&upper));
        assert!(parse("mov al,0x1").writes(&whole("rax")));
        assert!(!parse("cmp rax,rbx").writes(&whole("rax")));
        assert!(!parse("mov QWORD PTR [rax],rbx").writes(&whole("rax")));
        assert!(parse("cqo").writes(&whole("rdx")));
        assert!(parse("syscall").writes(&whole("rax")));
    }

    #[test]
    fn a_string_copy_is_not_a_register_move_of_the_same_name() {
        let copy = parse("rep movs QWORD PTR es:[rdi],QWORD PTR ds:[rsi]");
        assert!(copy.repeated && copy.has_string_operands());
        assert!(copy.writes(&whole("rdi")));
        assert!(!parse("movsd  xmm0,QWORD PTR [rsi]").has_string_operands());
    }

    #[test]
    fn every_register_belongs_to_the_one_that_holds_it() {
        for (name, whole, offset, size) in [
            ("r8d", "r8", 0, 4),
            ("r15b", "r15", 0, 1),
            ("ah", "rax", 1, 1),
            ("sil", "rsi", 0, 1),
            ("ymm3", "xmm3", 0, 32),
        ] {
            let found = register(name).unwrap();
            assert_eq!((found.whole.as_str(), found.offset, found.size), (whole, offset, size));
        }
        assert_eq!(register("r16"), None);
        assert_eq!(register("fs"), None);
    }
}

//! SEP-W2 native ISA slice (OWNER addendum 2026-12-13): typed x86-64
//! instructions with operand, feature and policy validation before encoding.
//!
//! This is the "explicit target-specific" level, separate from portable SemCode:
//! it only produces bytes. Nothing here executes machine code. Instructions that
//! are privileged, nondeterministic or environment-dependent are modeled and
//! refused unless the caller's `EncodePolicy` explicitly admits them, and even
//! then only bytes are returned. Every non-baseline feature named here must
//! appear in the generated catalog `docs/isa/catalog/x86_64_intrinsic_mnemonics.tsv`
//! (checked by the tests), so the encoder cannot drift from the catalog.

/// The sixteen 64-bit general-purpose registers in hardware number order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reg64 {
    Rax = 0,
    Rcx,
    Rdx,
    Rbx,
    Rsp,
    Rbp,
    Rsi,
    Rdi,
    R8,
    R9,
    R10,
    R11,
    R12,
    R13,
    R14,
    R15,
}

impl Reg64 {
    pub const ALL: [Reg64; 16] = [
        Reg64::Rax,
        Reg64::Rcx,
        Reg64::Rdx,
        Reg64::Rbx,
        Reg64::Rsp,
        Reg64::Rbp,
        Reg64::Rsi,
        Reg64::Rdi,
        Reg64::R8,
        Reg64::R9,
        Reg64::R10,
        Reg64::R11,
        Reg64::R12,
        Reg64::R13,
        Reg64::R14,
        Reg64::R15,
    ];

    pub const fn name(self) -> &'static str {
        const NAMES: [&str; 16] = [
            "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11",
            "r12", "r13", "r14", "r15",
        ];
        NAMES[self as usize]
    }

    fn low3(self) -> u8 {
        self as u8 & 7
    }
    fn ext(self) -> bool {
        self as u8 >= 8
    }
}

/// SEP-W3 R2: a 64-bit memory operand. `Mem` is `[base + index*scale + disp]`
/// (each part optional; `scale` is 1, 2, 4 or 8, and `rsp` cannot be an index).
/// `Rip(disp)` is relative to the end of the instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addr {
    Mem {
        base: Option<Reg64>,
        index: Option<(Reg64, u8)>,
        disp: i32,
    },
    Rip(i32),
}

impl core::fmt::Display for Addr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (base, index, disp) = match *self {
            Addr::Rip(disp) => (Some("rip"), None, disp),
            Addr::Mem { base, index, disp } => (base.map(Reg64::name), index, disp),
        };
        f.write_str("[")?;
        let mut first = true;
        if let Some(base) = base {
            f.write_str(base)?;
            first = false;
        }
        if let Some((reg, scale)) = index {
            if !first {
                f.write_str(" + ")?;
            }
            write!(f, "{}*{scale}", reg.name())?;
            first = false;
        }
        if first {
            write!(f, "{disp}")?;
        } else if disp != 0 {
            let sign = if disp < 0 { '-' } else { '+' };
            write!(f, " {sign} {}", disp.unsigned_abs())?;
        }
        f.write_str("]")
    }
}

/// Group-1 ALU operations; the value is the ModRM `/digit` extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AluOp {
    Add = 0,
    Or = 1,
    And = 4,
    Sub = 5,
    Xor = 6,
    Cmp = 7,
}

impl AluOp {
    pub const ALL: [AluOp; 6] = [
        AluOp::Add,
        AluOp::Or,
        AluOp::And,
        AluOp::Sub,
        AluOp::Xor,
        AluOp::Cmp,
    ];
    const fn mnemonic(self) -> &'static str {
        match self {
            AluOp::Add => "add",
            AluOp::Or => "or",
            AluOp::And => "and",
            AluOp::Sub => "sub",
            AluOp::Xor => "xor",
            AluOp::Cmp => "cmp",
        }
    }
}

/// Condition codes in hardware `cc` order (`Jcc` = `0F 80+cc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Cond {
    O = 0,
    No,
    B,
    Ae,
    E,
    Ne,
    Be,
    A,
    S,
    Ns,
    P,
    Np,
    L,
    Ge,
    Le,
    G,
}

impl Cond {
    pub const ALL: [Cond; 16] = [
        Cond::O,
        Cond::No,
        Cond::B,
        Cond::Ae,
        Cond::E,
        Cond::Ne,
        Cond::Be,
        Cond::A,
        Cond::S,
        Cond::Ns,
        Cond::P,
        Cond::Np,
        Cond::L,
        Cond::Ge,
        Cond::Le,
        Cond::G,
    ];
    const fn jcc(self) -> &'static str {
        const NAMES: [&str; 16] = [
            "jo", "jno", "jb", "jae", "je", "jne", "jbe", "ja", "js", "jns", "jp", "jnp", "jl",
            "jge", "jle", "jg",
        ];
        NAMES[self as usize]
    }
}

/// CPU feature an instruction requires (rustc/LLVM feature names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X86Feature {
    /// x86-64 baseline (x86-64-v1).
    Base,
    Popcnt,
    Lzcnt,
    Bmi1,
}

impl X86Feature {
    pub const fn rustc_name(self) -> &'static str {
        match self {
            X86Feature::Base => "x86-64",
            X86Feature::Popcnt => "popcnt",
            X86Feature::Lzcnt => "lzcnt",
            X86Feature::Bmi1 => "bmi1",
        }
    }
}

/// The features a concrete target guarantees. No silent fallback: encoding an
/// instruction whose feature is absent is an error, never a substitute sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct X86Target {
    pub popcnt: bool,
    pub lzcnt: bool,
    pub bmi1: bool,
}

impl X86Target {
    /// x86-64-v1: no optional feature.
    pub const BASELINE: Self = Self {
        popcnt: false,
        lzcnt: false,
        bmi1: false,
    };

    /// From rustc feature names (unknown names are ignored, not guessed).
    pub fn from_features(names: &[&str]) -> Self {
        Self {
            popcnt: names.contains(&"popcnt"),
            lzcnt: names.contains(&"lzcnt"),
            bmi1: names.contains(&"bmi1"),
        }
    }

    /// The development host's features (CPUID via std), for validation only.
    #[cfg(all(feature = "std", target_arch = "x86_64"))]
    pub fn detect_host() -> Self {
        Self {
            popcnt: std::arch::is_x86_feature_detected!("popcnt"),
            lzcnt: std::arch::is_x86_feature_detected!("lzcnt"),
            bmi1: std::arch::is_x86_feature_detected!("bmi1"),
        }
    }

    pub fn has(&self, feature: X86Feature) -> bool {
        match feature {
            X86Feature::Base => true,
            X86Feature::Popcnt => self.popcnt,
            X86Feature::Lzcnt => self.lzcnt,
            X86Feature::Bmi1 => self.bmi1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privilege {
    /// Executable at CPL 3.
    User,
    /// Requires CPL 0 (faults with #GP in user mode).
    Kernel,
}

/// Which RFLAGS the instruction writes (architectural, not "undefined" detail).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagEffect {
    None,
    /// CF, PF, AF, ZF, SF, OF written.
    Arithmetic,
    /// CF and OF cleared, SF/ZF/PF from the result, AF undefined.
    Logic,
    /// Shift semantics: flags unchanged for a zero count.
    Shift,
    /// POPCNT: ZF from the source, other flags cleared.
    Popcnt,
    /// LZCNT/TZCNT: CF = source is zero, ZF = result is zero.
    CountZeros,
    /// ANDN: SF/ZF from result, CF/OF cleared.
    Andn,
}

/// Static facts per instruction form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstInfo {
    pub mnemonic: &'static str,
    pub feature: X86Feature,
    pub privilege: Privilege,
    pub flags: FlagEffect,
    /// Same inputs give the same architectural result on every conforming CPU.
    pub deterministic: bool,
    pub reads_memory: bool,
    /// SEP-W3 R2: stores and `call` (pushes the return address).
    pub writes_memory: bool,
}

/// Typed instruction forms. W2: register-register and register-immediate.
/// W3 R2: memory operands (`Load`/`Store`/`Lea`), group-1 ALU immediates,
/// and rel32 control transfer (relative to the end of the instruction; always
/// the rel32 form, never relaxed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X86Inst {
    Add(Reg64, Reg64),
    Sub(Reg64, Reg64),
    And(Reg64, Reg64),
    Or(Reg64, Reg64),
    Xor(Reg64, Reg64),
    Cmp(Reg64, Reg64),
    Mov(Reg64, Reg64),
    MovImm64(Reg64, u64),
    Shl(Reg64, u8),
    Shr(Reg64, u8),
    Sar(Reg64, u8),
    Popcnt(Reg64, Reg64),
    Lzcnt(Reg64, Reg64),
    Tzcnt(Reg64, Reg64),
    /// `dst = !src1 & src2`.
    Andn(Reg64, Reg64, Reg64),
    /// `mov r64, qword ptr [addr]`.
    Load(Reg64, Addr),
    /// `mov qword ptr [addr], r64`.
    Store(Addr, Reg64),
    /// `lea r64, [addr]`: address arithmetic, no memory access.
    Lea(Reg64, Addr),
    /// `op r64, imm` (imm8 sign-extended when it fits, else imm32).
    AluImm(AluOp, Reg64, i32),
    Jcc(Cond, i32),
    Jmp(i32),
    Call(i32),
    Nop,
    Ret,
    /// Modeled, refused by default: time-stamp counter is nondeterministic.
    Rdtsc,
    /// Modeled, refused by default: results depend on the executing CPU.
    Cpuid,
    /// Modeled, refused by default: CPL 0 only.
    Hlt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsaError {
    MissingFeature(X86Feature),
    Privileged(&'static str),
    Nondeterministic(&'static str),
    /// Shift count must be in `0..64`: hardware would mask it silently.
    ShiftCountOutOfRange(u8),
    /// SIB scale must be 1, 2, 4 or 8.
    InvalidScale(u8),
    /// `rsp` is not encodable as a SIB index (index 100 means "none").
    IndexIsRsp,
}

/// Admission policy for instructions outside the deterministic user subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EncodePolicy {
    pub allow_nondeterministic: bool,
    pub allow_privileged: bool,
}

/// At most 15 bytes, the architectural instruction length limit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Encoded {
    bytes: [u8; 15],
    len: u8,
}

impl Encoded {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
    fn push(&mut self, byte: u8) {
        self.bytes[usize::from(self.len)] = byte;
        self.len += 1;
    }
}

impl core::fmt::Debug for Encoded {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:02x?}", self.as_bytes())
    }
}

impl X86Inst {
    pub const fn info(&self) -> InstInfo {
        use FlagEffect as F;
        use X86Feature as X;
        let (mnemonic, feature, flags) = match self {
            X86Inst::Add(..) => ("add", X::Base, F::Arithmetic),
            X86Inst::Sub(..) => ("sub", X::Base, F::Arithmetic),
            X86Inst::Cmp(..) => ("cmp", X::Base, F::Arithmetic),
            X86Inst::And(..) => ("and", X::Base, F::Logic),
            X86Inst::Or(..) => ("or", X::Base, F::Logic),
            X86Inst::Xor(..) => ("xor", X::Base, F::Logic),
            X86Inst::Mov(..) => ("mov", X::Base, F::None),
            X86Inst::MovImm64(..) => ("mov", X::Base, F::None),
            X86Inst::Shl(..) => ("shl", X::Base, F::Shift),
            X86Inst::Shr(..) => ("shr", X::Base, F::Shift),
            X86Inst::Sar(..) => ("sar", X::Base, F::Shift),
            X86Inst::Popcnt(..) => ("popcnt", X::Popcnt, F::Popcnt),
            X86Inst::Lzcnt(..) => ("lzcnt", X::Lzcnt, F::CountZeros),
            X86Inst::Tzcnt(..) => ("tzcnt", X::Bmi1, F::CountZeros),
            X86Inst::Andn(..) => ("andn", X::Bmi1, F::Andn),
            X86Inst::Load(..) | X86Inst::Store(..) => ("mov", X::Base, F::None),
            X86Inst::Lea(..) => ("lea", X::Base, F::None),
            X86Inst::AluImm(op, ..) => (
                op.mnemonic(),
                X::Base,
                match op {
                    AluOp::And | AluOp::Or | AluOp::Xor => F::Logic,
                    _ => F::Arithmetic,
                },
            ),
            X86Inst::Jcc(cond, _) => (cond.jcc(), X::Base, F::None),
            X86Inst::Jmp(_) => ("jmp", X::Base, F::None),
            X86Inst::Call(_) => ("call", X::Base, F::None),
            X86Inst::Nop => ("nop", X::Base, F::None),
            X86Inst::Ret => ("ret", X::Base, F::None),
            X86Inst::Rdtsc => ("rdtsc", X::Base, F::None),
            X86Inst::Cpuid => ("cpuid", X::Base, F::None),
            X86Inst::Hlt => ("hlt", X::Base, F::None),
        };
        InstInfo {
            mnemonic,
            feature,
            privilege: match self {
                X86Inst::Hlt => Privilege::Kernel,
                _ => Privilege::User,
            },
            flags,
            deterministic: !matches!(self, X86Inst::Rdtsc | X86Inst::Cpuid),
            reads_memory: matches!(self, X86Inst::Ret | X86Inst::Load(..)),
            writes_memory: matches!(self, X86Inst::Store(..) | X86Inst::Call(_)),
        }
    }

    /// Validates operands, target features and policy, then encodes.
    pub fn encode(&self, target: &X86Target, policy: &EncodePolicy) -> Result<Encoded, IsaError> {
        let info = self.info();
        if !target.has(info.feature) {
            return Err(IsaError::MissingFeature(info.feature));
        }
        if info.privilege == Privilege::Kernel && !policy.allow_privileged {
            return Err(IsaError::Privileged(info.mnemonic));
        }
        if !info.deterministic && !policy.allow_nondeterministic {
            return Err(IsaError::Nondeterministic(info.mnemonic));
        }
        let mut out = Encoded {
            bytes: [0; 15],
            len: 0,
        };
        // REX.W + MR form: `op r/m64, r64` with ModRM.mod = 11.
        let mr = |out: &mut Encoded, op: u8, rm: Reg64, reg: Reg64| {
            out.push(0x48 | (u8::from(reg.ext()) << 2) | u8::from(rm.ext()));
            out.push(op);
            out.push(0xC0 | (reg.low3() << 3) | rm.low3());
        };
        // F3 REX.W 0F op /r (RM form): `op r64, r/m64`.
        let f3_rm = |out: &mut Encoded, op: u8, reg: Reg64, rm: Reg64| {
            out.push(0xF3);
            out.push(0x48 | (u8::from(reg.ext()) << 2) | u8::from(rm.ext()));
            out.push(0x0F);
            out.push(op);
            out.push(0xC0 | (reg.low3() << 3) | rm.low3());
        };
        let shift = |out: &mut Encoded, ext: u8, reg: Reg64, count: u8| {
            if count >= 64 {
                return Err(IsaError::ShiftCountOutOfRange(count));
            }
            out.push(0x48 | u8::from(reg.ext()));
            // Count 1 uses the shorter `D1 /ext` form, as assemblers do.
            out.push(if count == 1 { 0xD1 } else { 0xC1 });
            out.push(0xC0 | (ext << 3) | reg.low3());
            if count != 1 {
                out.push(count);
            }
            Ok(())
        };
        match *self {
            X86Inst::Add(d, s) => mr(&mut out, 0x01, d, s),
            X86Inst::Or(d, s) => mr(&mut out, 0x09, d, s),
            X86Inst::And(d, s) => mr(&mut out, 0x21, d, s),
            X86Inst::Sub(d, s) => mr(&mut out, 0x29, d, s),
            X86Inst::Xor(d, s) => mr(&mut out, 0x31, d, s),
            X86Inst::Cmp(d, s) => mr(&mut out, 0x39, d, s),
            X86Inst::Mov(d, s) => mr(&mut out, 0x89, d, s),
            X86Inst::MovImm64(d, imm) => {
                out.push(0x48 | u8::from(d.ext()));
                out.push(0xB8 + d.low3());
                for byte in imm.to_le_bytes() {
                    out.push(byte);
                }
            }
            X86Inst::Shl(r, n) => shift(&mut out, 4, r, n)?,
            X86Inst::Shr(r, n) => shift(&mut out, 5, r, n)?,
            X86Inst::Sar(r, n) => shift(&mut out, 7, r, n)?,
            X86Inst::Popcnt(d, s) => f3_rm(&mut out, 0xB8, d, s),
            X86Inst::Tzcnt(d, s) => f3_rm(&mut out, 0xBC, d, s),
            X86Inst::Lzcnt(d, s) => f3_rm(&mut out, 0xBD, d, s),
            X86Inst::Andn(d, s1, s2) => {
                // VEX.LZ.0F38.W1 F2 /r: reg = dst, vvvv = src1, r/m = src2.
                out.push(0xC4);
                out.push(
                    (u8::from(!d.ext()) << 7) | (1 << 6) | (u8::from(!s2.ext()) << 5) | 0b00010,
                );
                out.push(0x80 | ((!(s1 as u8) & 0x0F) << 3));
                out.push(0xF2);
                out.push(0xC0 | (d.low3() << 3) | s2.low3());
            }
            X86Inst::Load(r, addr) => mem_form(&mut out, 0x8B, r as u8, addr)?,
            X86Inst::Store(addr, r) => mem_form(&mut out, 0x89, r as u8, addr)?,
            X86Inst::Lea(r, addr) => mem_form(&mut out, 0x8D, r as u8, addr)?,
            X86Inst::AluImm(op, r, imm) => {
                out.push(0x48 | u8::from(r.ext()));
                if let Ok(imm8) = i8::try_from(imm) {
                    out.push(0x83);
                    out.push(0xC0 | ((op as u8) << 3) | r.low3());
                    out.push(imm8 as u8);
                } else {
                    if r == Reg64::Rax {
                        // Accumulator short form `op rax, imm32`.
                        out.push(((op as u8) << 3) | 0x05);
                    } else {
                        out.push(0x81);
                        out.push(0xC0 | ((op as u8) << 3) | r.low3());
                    }
                    push_i32(&mut out, imm);
                }
            }
            X86Inst::Jcc(cond, rel) => {
                out.push(0x0F);
                out.push(0x80 | cond as u8);
                push_i32(&mut out, rel);
            }
            X86Inst::Jmp(rel) => {
                out.push(0xE9);
                push_i32(&mut out, rel);
            }
            X86Inst::Call(rel) => {
                out.push(0xE8);
                push_i32(&mut out, rel);
            }
            X86Inst::Nop => out.push(0x90),
            X86Inst::Ret => out.push(0xC3),
            X86Inst::Rdtsc => {
                out.push(0x0F);
                out.push(0x31);
            }
            X86Inst::Cpuid => {
                out.push(0x0F);
                out.push(0xA2);
            }
            X86Inst::Hlt => out.push(0xF4),
        }
        Ok(out)
    }
}

fn push_i32(out: &mut Encoded, value: i32) {
    for byte in value.to_le_bytes() {
        out.push(byte);
    }
}

/// `REX.W op /r` with a memory r/m: ModRM, optional SIB, and disp0/8/32 as
/// the shortest valid form (`rbp`/`r13` bases need a displacement byte,
/// `rsp`/`r12` bases need a SIB). Operands are validated before any byte is
/// emitted.
fn mem_form(out: &mut Encoded, op: u8, reg: u8, addr: Addr) -> Result<(), IsaError> {
    let (base, index, disp) = match addr {
        Addr::Rip(disp) => (None, None, disp),
        Addr::Mem { base, index, disp } => (base, index, disp),
    };
    let sib_index = match index {
        None => None,
        Some((Reg64::Rsp, _)) => return Err(IsaError::IndexIsRsp),
        Some((r, scale)) => {
            let ss = match scale {
                1 => 0,
                2 => 1,
                4 => 2,
                8 => 3,
                _ => return Err(IsaError::InvalidScale(scale)),
            };
            Some((ss << 6) | (r.low3() << 3))
        }
    };
    let x = index.is_some_and(|(r, _)| r.ext());
    let b = base.is_some_and(Reg64::ext);
    out.push(0x48 | (((reg >> 3) & 1) << 2) | (u8::from(x) << 1) | u8::from(b));
    out.push(op);
    let reg3 = (reg & 7) << 3;
    const NO_INDEX: u8 = 0b100 << 3;
    match (addr, base) {
        (Addr::Rip(_), _) => {
            out.push(reg3 | 0b101);
            push_i32(out, disp);
        }
        (_, None) => {
            // mod 00, r/m 100, SIB base 101: `[index*scale + disp32]` or `[disp32]`.
            out.push(reg3 | 0b100);
            out.push(sib_index.unwrap_or(NO_INDEX) | 0b101);
            push_i32(out, disp);
        }
        (_, Some(base)) => {
            let md: u8 = if disp == 0 && base.low3() != 0b101 {
                0
            } else if i8::try_from(disp).is_ok() {
                1
            } else {
                2
            };
            if sib_index.is_some() || base.low3() == 0b100 {
                out.push((md << 6) | reg3 | 0b100);
                out.push(sib_index.unwrap_or(NO_INDEX) | base.low3());
            } else {
                out.push((md << 6) | reg3 | base.low3());
            }
            match md {
                1 => out.push(disp as i8 as u8),
                2 => push_i32(out, disp),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Intel syntax, as LLVM's assembler accepts it (rel32 targets are printed as
/// `.+N`, N measured from the start of the instruction; LLVM accepts that
/// form only in AT&T mode, so the oracle emitter switches syntax around it).
impl core::fmt::Display for X86Inst {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let m = self.info().mnemonic;
        match *self {
            X86Inst::Add(d, s)
            | X86Inst::Sub(d, s)
            | X86Inst::And(d, s)
            | X86Inst::Or(d, s)
            | X86Inst::Xor(d, s)
            | X86Inst::Cmp(d, s)
            | X86Inst::Mov(d, s)
            | X86Inst::Popcnt(d, s)
            | X86Inst::Lzcnt(d, s)
            | X86Inst::Tzcnt(d, s) => write!(f, "{m} {}, {}", d.name(), s.name()),
            X86Inst::MovImm64(d, imm) => write!(f, "movabs {}, {imm:#x}", d.name()),
            X86Inst::Shl(r, n) | X86Inst::Shr(r, n) | X86Inst::Sar(r, n) => {
                write!(f, "{m} {}, {n}", r.name())
            }
            X86Inst::Andn(d, a, b) => write!(f, "andn {}, {}, {}", d.name(), a.name(), b.name()),
            X86Inst::Load(r, a) => write!(f, "mov {}, qword ptr {a}", r.name()),
            X86Inst::Store(a, r) => write!(f, "mov qword ptr {a}, {}", r.name()),
            X86Inst::Lea(r, a) => write!(f, "lea {}, {a}", r.name()),
            X86Inst::AluImm(_, r, imm) => write!(f, "{m} {}, {imm}", r.name()),
            X86Inst::Jcc(_, rel) => write!(f, "{m} .{:+}", i64::from(rel) + 6),
            X86Inst::Jmp(rel) | X86Inst::Call(rel) => write!(f, "{m} .{:+}", i64::from(rel) + 5),
            X86Inst::Nop | X86Inst::Ret | X86Inst::Rdtsc | X86Inst::Cpuid | X86Inst::Hlt => {
                f.write_str(m)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Reg64::*;
    use super::*;

    const ALL: X86Target = X86Target {
        popcnt: true,
        lzcnt: true,
        bmi1: true,
    };

    fn enc(inst: X86Inst) -> Vec<u8> {
        inst.encode(&ALL, &EncodePolicy::default())
            .expect("encodes")
            .as_bytes()
            .to_vec()
    }

    /// Reference encodings from the Intel SDM opcode tables (Vol. 2):
    /// ADD r/m64,r64 = REX.W 01 /r; MOV r64,imm64 = REX.W B8+rd io;
    /// SHL/SHR/SAR r/m64,imm8 = REX.W C1 /4 /5 /7 ib; POPCNT/TZCNT/LZCNT =
    /// F3 REX.W 0F B8/BC/BD /r; ANDN = VEX.LZ.0F38.W1 F2 /r.
    #[test]
    fn reference_encodings() {
        assert_eq!(enc(X86Inst::Add(Rax, Rbx)), [0x48, 0x01, 0xD8]);
        assert_eq!(enc(X86Inst::Add(R8, R9)), [0x4D, 0x01, 0xC8]);
        assert_eq!(enc(X86Inst::Sub(Rax, Rbx)), [0x48, 0x29, 0xD8]);
        assert_eq!(enc(X86Inst::And(Rax, Rbx)), [0x48, 0x21, 0xD8]);
        assert_eq!(enc(X86Inst::Or(Rax, Rbx)), [0x48, 0x09, 0xD8]);
        assert_eq!(enc(X86Inst::Xor(Rcx, R15)), [0x4C, 0x31, 0xF9]);
        assert_eq!(enc(X86Inst::Cmp(Rax, Rbx)), [0x48, 0x39, 0xD8]);
        assert_eq!(enc(X86Inst::Mov(Rax, Rbx)), [0x48, 0x89, 0xD8]);
        assert_eq!(
            enc(X86Inst::MovImm64(R10, 0x1122_3344_5566_7788)),
            [0x49, 0xBA, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]
        );
        assert_eq!(enc(X86Inst::Shl(Rax, 5)), [0x48, 0xC1, 0xE0, 0x05]);
        assert_eq!(enc(X86Inst::Shr(Rax, 5)), [0x48, 0xC1, 0xE8, 0x05]);
        assert_eq!(enc(X86Inst::Sar(R11, 63)), [0x49, 0xC1, 0xFB, 0x3F]);
        assert_eq!(
            enc(X86Inst::Popcnt(Rax, Rbx)),
            [0xF3, 0x48, 0x0F, 0xB8, 0xC3]
        );
        assert_eq!(
            enc(X86Inst::Lzcnt(Rax, Rbx)),
            [0xF3, 0x48, 0x0F, 0xBD, 0xC3]
        );
        assert_eq!(enc(X86Inst::Tzcnt(R9, Rdx)), [0xF3, 0x4C, 0x0F, 0xBC, 0xCA]);
        assert_eq!(
            enc(X86Inst::Andn(Rax, Rbx, Rcx)),
            [0xC4, 0xE2, 0xE0, 0xF2, 0xC1]
        );
        assert_eq!(
            enc(X86Inst::Andn(R8, R9, R10)),
            [0xC4, 0x42, 0xB0, 0xF2, 0xC2]
        );
        assert_eq!(enc(X86Inst::Nop), [0x90]);
        assert_eq!(enc(X86Inst::Ret), [0xC3]);
    }

    /// SEP-W3 R2: the oracle case list. Each case's Intel text is assembled by
    /// LLVM (`clang -c`, x86_64-unknown-linux-gnu) and the resulting bytes are
    /// committed in `docs/isa/oracle/x86_64_llvm_oracle.tsv`; regenerate it with
    /// `docs/isa/oracle/regenerate.mjs` (offline: Visual Studio's bundled LLVM).
    fn oracle_cases() -> Vec<X86Inst> {
        let mut cases = Vec::new();
        let pairs = [(Rax, Rbx), (R8, Rdx), (Rsp, R15), (R13, R12), (Rdi, Rsi)];
        for (d, s) in pairs {
            cases.extend([
                X86Inst::Add(d, s),
                X86Inst::Sub(d, s),
                X86Inst::And(d, s),
                X86Inst::Or(d, s),
                X86Inst::Xor(d, s),
                X86Inst::Cmp(d, s),
                X86Inst::Mov(d, s),
                X86Inst::Popcnt(d, s),
                X86Inst::Lzcnt(d, s),
                X86Inst::Tzcnt(d, s),
                X86Inst::Andn(d, s, R10),
                X86Inst::Andn(s, R9, d),
            ]);
        }
        for r in [Rax, R11, Rsp] {
            for n in [0, 1, 7, 63] {
                cases.extend([X86Inst::Shl(r, n), X86Inst::Shr(r, n), X86Inst::Sar(r, n)]);
            }
            for imm in [0, 0x7f, 0x8000_0000, u64::MAX] {
                cases.push(X86Inst::MovImm64(r, imm));
            }
        }
        let mem = |base, index, disp| Addr::Mem { base, index, disp };
        let addrs = [
            mem(Some(Rax), None, 0),
            mem(Some(Rsp), None, 0),
            mem(Some(Rbp), None, 0),
            mem(Some(R12), None, 0),
            mem(Some(R13), None, 0),
            mem(Some(Rbx), None, 8),
            mem(Some(Rbx), None, -128),
            mem(Some(Rbx), None, 127),
            mem(Some(Rbx), None, 128),
            mem(Some(Rbx), None, -129),
            mem(Some(R15), None, 0x1234_5678),
            mem(Some(Rbx), Some((Rcx, 1)), 0),
            mem(Some(R12), Some((R13, 2)), 16),
            mem(Some(Rbp), Some((Rax, 4)), 0),
            mem(Some(R13), Some((R14, 8)), -1000),
            mem(Some(Rsp), Some((Rbp, 8)), 1),
            mem(None, Some((Rcx, 8)), 16),
            mem(None, Some((R9, 2)), -4),
            mem(None, None, 0x1000),
            Addr::Rip(16),
            Addr::Rip(-4096),
        ];
        for r in [Rax, Rcx, R9, R15] {
            for a in addrs {
                cases.extend([
                    X86Inst::Load(r, a),
                    X86Inst::Store(a, r),
                    X86Inst::Lea(r, a),
                ]);
            }
        }
        for op in AluOp::ALL {
            for r in [Rax, Rcx, R11] {
                for imm in [1, -1, 127, -128, 128, -129, i32::MAX, i32::MIN] {
                    cases.push(X86Inst::AluImm(op, r, imm));
                }
            }
        }
        for rel in [300, -1000, 0x1234_5678] {
            for cond in Cond::ALL {
                cases.push(X86Inst::Jcc(cond, rel));
            }
            cases.extend([X86Inst::Jmp(rel), X86Inst::Call(rel)]);
        }
        cases.extend([
            X86Inst::Nop,
            X86Inst::Ret,
            X86Inst::Rdtsc,
            X86Inst::Cpuid,
            X86Inst::Hlt,
        ]);
        cases
    }

    fn admit_all(inst: X86Inst) -> Vec<u8> {
        let admit = EncodePolicy {
            allow_nondeterministic: true,
            allow_privileged: true,
        };
        inst.encode(&ALL, &admit)
            .expect("oracle case encodes")
            .as_bytes()
            .to_vec()
    }

    /// Writes the oracle assembly for `regenerate.mjs` (not a check).
    #[cfg(feature = "std")]
    #[test]
    #[ignore]
    fn emit_llvm_oracle_assembly() {
        let path = std::env::var("SM_ISA_ORACLE_ASM").expect("SM_ISA_ORACLE_ASM");
        let mut asm = String::from(".intel_syntax noprefix\n");
        for inst in oracle_cases() {
            if matches!(inst, X86Inst::Jcc(..) | X86Inst::Jmp(_) | X86Inst::Call(_)) {
                asm.push_str(&format!(".att_syntax\n{inst}\n.intel_syntax noprefix\n"));
            } else {
                asm.push_str(&format!("{inst}\n"));
            }
        }
        std::fs::write(path, asm).expect("write oracle asm");
    }

    /// Every oracle case encodes to exactly the bytes LLVM produced for its
    /// Intel text, and the committed fixture covers exactly this case list.
    #[cfg(feature = "std")]
    #[test]
    fn encodings_match_the_llvm_oracle() {
        let fixture = include_str!("../../../docs/isa/oracle/x86_64_llvm_oracle.tsv");
        let rows: Vec<(&str, &str)> = fixture
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|l| l.split_once('\t').expect("asm<TAB>hex"))
            .collect();
        let cases = oracle_cases();
        assert_eq!(rows.len(), cases.len(), "fixture is stale: regenerate it");
        for (inst, (asm, hex)) in cases.into_iter().zip(rows) {
            assert_eq!(format!("{inst}"), asm, "case list and fixture diverged");
            let ours: String = admit_all(inst).iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(ours, hex, "{asm}");
        }
    }

    #[test]
    fn memory_operand_validation_refuses_unencodable_forms() {
        let policy = EncodePolicy::default();
        let rsp_index = Addr::Mem {
            base: Some(Rax),
            index: Some((Rsp, 1)),
            disp: 0,
        };
        assert_eq!(
            X86Inst::Load(Rax, rsp_index).encode(&ALL, &policy),
            Err(IsaError::IndexIsRsp)
        );
        let bad_scale = Addr::Mem {
            base: Some(Rax),
            index: Some((Rcx, 3)),
            disp: 0,
        };
        assert_eq!(
            X86Inst::Lea(Rax, bad_scale).encode(&ALL, &policy),
            Err(IsaError::InvalidScale(3))
        );
        let info = X86Inst::Store(Addr::Rip(0), Rax).info();
        assert!(info.writes_memory && !info.reads_memory);
        assert!(X86Inst::Call(0).info().writes_memory);
        assert!(!X86Inst::Lea(Rax, Addr::Rip(0)).info().reads_memory);
    }

    #[test]
    fn unsupported_features_privilege_and_nondeterminism_are_refused() {
        let policy = EncodePolicy::default();
        assert_eq!(
            X86Inst::Popcnt(Rax, Rbx).encode(&X86Target::BASELINE, &policy),
            Err(IsaError::MissingFeature(X86Feature::Popcnt))
        );
        assert_eq!(
            X86Inst::Andn(Rax, Rbx, Rcx).encode(&X86Target::from_features(&["lzcnt"]), &policy),
            Err(IsaError::MissingFeature(X86Feature::Bmi1))
        );
        assert_eq!(
            X86Inst::Hlt.encode(&ALL, &policy),
            Err(IsaError::Privileged("hlt"))
        );
        assert_eq!(
            X86Inst::Rdtsc.encode(&ALL, &policy),
            Err(IsaError::Nondeterministic("rdtsc"))
        );
        assert_eq!(
            X86Inst::Cpuid.encode(&ALL, &policy),
            Err(IsaError::Nondeterministic("cpuid"))
        );
        assert_eq!(
            X86Inst::Shl(Rax, 64).encode(&ALL, &policy),
            Err(IsaError::ShiftCountOutOfRange(64))
        );
        // Explicit policy admits the bytes (never execution).
        let admit = EncodePolicy {
            allow_nondeterministic: true,
            allow_privileged: true,
        };
        assert_eq!(
            X86Inst::Rdtsc.encode(&ALL, &admit).unwrap().as_bytes(),
            [0x0F, 0x31]
        );
        assert_eq!(
            X86Inst::Hlt.encode(&ALL, &admit).unwrap().as_bytes(),
            [0xF4]
        );
    }

    /// Coverage check against the generated catalog: every optional feature this
    /// slice requires is the one the catalog records for that mnemonic.
    #[test]
    fn optional_features_match_the_generated_catalog() {
        let catalog = include_str!("../../../docs/isa/catalog/x86_64_intrinsic_mnemonics.tsv");
        let features_of = |mnemonic: &str| {
            catalog
                .lines()
                .filter(|l| !l.starts_with('#'))
                .find_map(|l| {
                    let mut cols = l.split('\t');
                    (cols.next() == Some(mnemonic)).then(|| cols.next().unwrap_or("").to_string())
                })
        };
        for inst in [
            X86Inst::Popcnt(Rax, Rax),
            X86Inst::Lzcnt(Rax, Rax),
            X86Inst::Tzcnt(Rax, Rax),
            X86Inst::Andn(Rax, Rax, Rax),
        ] {
            let info = inst.info();
            let recorded = features_of(info.mnemonic)
                .unwrap_or_else(|| panic!("{} missing from catalog", info.mnemonic));
            assert!(
                recorded.split(',').any(|f| f == info.feature.rustc_name()),
                "{}: catalog {recorded}, encoder {:?}",
                info.mnemonic,
                info.feature
            );
        }
    }

    /// SEP-W4: every modeled form names an Intel XED iclass (imported, pinned table
    /// `docs/isa/catalog/x86_64_xed_iclasses.tsv`), and the encoder's privilege
    /// agrees with XED's CPL. Reports coverage of the full XED iclass universe.
    #[test]
    fn forms_exist_in_the_xed_iclass_table() {
        let xed = include_str!("../../../docs/isa/catalog/x86_64_xed_iclasses.tsv");
        let rows: Vec<Vec<&str>> = xed
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('\t').collect())
            .collect();
        // XED names conditional jumps by the "not" spelling and near forms explicitly.
        let alias = |m: &str| -> String {
            match m {
                "jae" => "JNB",
                "je" => "JZ",
                "jne" => "JNZ",
                "ja" => "JNBE",
                "jge" => "JNL",
                "jg" => "JNLE",
                "call" => "CALL_NEAR",
                "ret" => "RET_NEAR",
                other => return other.to_ascii_uppercase(),
            }
            .to_string()
        };
        let mut modeled = std::collections::BTreeSet::new();
        for inst in oracle_cases() {
            let info = inst.info();
            let name = alias(info.mnemonic);
            let base: Vec<&Vec<&str>> = rows
                .iter()
                .filter(|r| r[0] == name && !r[2].starts_with("APX"))
                .collect();
            assert!(
                !base.is_empty(),
                "{} ({name}) not an XED iclass",
                info.mnemonic
            );
            let kernel = base.iter().all(|r| r[4] == "0");
            assert_eq!(
                kernel,
                info.privilege == Privilege::Kernel,
                "{name}: XED CPL vs encoder"
            );
            modeled.insert(name);
        }
        let universe: std::collections::BTreeSet<&str> = rows.iter().map(|r| r[0]).collect();
        assert!(
            universe.len() > 1900,
            "XED table truncated: {}",
            universe.len()
        );
        assert!(
            modeled.len() >= 30,
            "modeled {} of {} XED iclasses",
            modeled.len(),
            universe.len()
        );
    }

    #[cfg(all(feature = "std", target_arch = "x86_64"))]
    #[test]
    fn host_detection_only_reports_and_never_executes() {
        let host = X86Target::detect_host();
        let result = X86Inst::Popcnt(Rax, Rbx).encode(&host, &EncodePolicy::default());
        assert_eq!(result.is_ok(), host.popcnt);
    }
}

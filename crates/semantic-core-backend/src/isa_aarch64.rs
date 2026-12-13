//! SEP-W4 native ISA R3 slice: typed A64 (AArch64) instructions with feature,
//! register-profile, range and policy validation before encoding.
//!
//! Bytes only: nothing here executes machine code. Base opcodes are written from
//! the Arm ARM encoding index; the tests compare every form byte-for-byte with an
//! LLVM oracle (`docs/isa/oracle/aarch64_llvm_oracle.tsv`, regenerated offline by
//! `regenerate_aarch64.mjs` with Visual Studio's bundled clang) and, where the text
//! coincides, with LLVM's own MC test vectors (`aarch64_llvm_mc_vectors.tsv`).
//!
//! The Apple profile (`Aarch64Target::APPLE_M1`) is a distinct target: x18 is
//! platform-reserved there, so any use of it is refused rather than silently
//! clobbering the platform register.

pub use crate::isa_x86_64::EncodePolicy;

/// Register number 0..=31. Number 31 means SP or XZR depending on the operand
/// slot (the A64 rule); each instruction documents which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XReg(u8);

impl XReg {
    pub const SP_OR_ZR: XReg = XReg(31);
    pub const LR: XReg = XReg(30);
    pub const fn new(n: u8) -> Option<XReg> {
        if n < 32 {
            Some(XReg(n))
        } else {
            None
        }
    }
    const fn n(self) -> u32 {
        self.0 as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum A64Feature {
    Base,
    /// FEAT_LSE atomics (`lse`).
    Lse,
    /// FEAT_CSSC scalar ctz/cnt/abs (`cssc`).
    Cssc,
}

impl A64Feature {
    pub const fn rustc_name(self) -> &'static str {
        match self {
            A64Feature::Base => "v8a",
            A64Feature::Lse => "lse",
            A64Feature::Cssc => "cssc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Aarch64Target {
    pub lse: bool,
    pub cssc: bool,
    /// Apple platforms (and Windows) reserve x18.
    pub x18_reserved: bool,
}

impl Aarch64Target {
    pub const BASELINE: Self = Self {
        lse: false,
        cssc: false,
        x18_reserved: false,
    };
    /// aarch64-apple-darwin: apple-m1 guarantees LSE; x18 is reserved; no CSSC.
    pub const APPLE_M1: Self = Self {
        lse: true,
        cssc: false,
        x18_reserved: true,
    };
    pub fn from_features(names: &[&str], x18_reserved: bool) -> Self {
        Self {
            lse: names.contains(&"lse"),
            cssc: names.contains(&"cssc"),
            x18_reserved,
        }
    }
    pub const fn has(&self, f: A64Feature) -> bool {
        match f {
            A64Feature::Base => true,
            A64Feature::Lse => self.lse,
            A64Feature::Cssc => self.cssc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Shift {
    Lsl = 0,
    Lsr = 1,
    Asr = 2,
    Ror = 3,
}

/// Condition codes in hardware order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Cond {
    Eq = 0,
    Ne,
    Hs,
    Lo,
    Mi,
    Pl,
    Vs,
    Vc,
    Hi,
    Ls,
    Ge,
    Lt,
    Gt,
    Le,
}

impl Cond {
    pub const ALL: [Cond; 14] = [
        Cond::Eq,
        Cond::Ne,
        Cond::Hs,
        Cond::Lo,
        Cond::Mi,
        Cond::Pl,
        Cond::Vs,
        Cond::Vc,
        Cond::Hi,
        Cond::Ls,
        Cond::Ge,
        Cond::Lt,
        Cond::Gt,
        Cond::Le,
    ];
    const fn name(self) -> &'static str {
        const N: [&str; 14] = [
            "eq", "ne", "hs", "lo", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le",
        ];
        N[self as usize]
    }
}

macro_rules! ops {
    ($name:ident { $($v:ident => ($mn:literal, $bits:expr)),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($v),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            pub const fn spec(self) -> (&'static str, u32) {
                match self { $($name::$v => ($mn, $bits)),* }
            }
        }
    };
}

ops!(AddSub { Add => ("add", 0x8b00_0000), Adds => ("adds", 0xab00_0000), Sub => ("sub", 0xcb00_0000), Subs => ("subs", 0xeb00_0000) });
ops!(Logic {
    And => ("and", 0x8a00_0000), Bic => ("bic", 0x8a20_0000), Orr => ("orr", 0xaa00_0000),
    Orn => ("orn", 0xaa20_0000), Eor => ("eor", 0xca00_0000), Eon => ("eon", 0xca20_0000),
    Ands => ("ands", 0xea00_0000), Bics => ("bics", 0xea20_0000),
});
ops!(MovWide { Movn => ("movn", 0x9280_0000), Movz => ("movz", 0xd280_0000), Movk => ("movk", 0xf280_0000) });
ops!(Dp2 {
    Udiv => ("udiv", 0x9ac0_0800), Sdiv => ("sdiv", 0x9ac0_0c00), Lslv => ("lslv", 0x9ac0_2000),
    Lsrv => ("lsrv", 0x9ac0_2400), Asrv => ("asrv", 0x9ac0_2800), Rorv => ("rorv", 0x9ac0_2c00),
    Smulh => ("smulh", 0x9b40_7c00), Umulh => ("umulh", 0x9bc0_7c00),
});
ops!(Dp1 {
    Rbit => ("rbit", 0xdac0_0000), Rev16 => ("rev16", 0xdac0_0400), Rev32 => ("rev32", 0xdac0_0800),
    Rev => ("rev", 0xdac0_0c00), Clz => ("clz", 0xdac0_1000), Cls => ("cls", 0xdac0_1400),
    Ctz => ("ctz", 0xdac0_1800), Cnt => ("cnt", 0xdac0_1c00), Abs => ("abs", 0xdac0_2000),
});
ops!(Dp3 { Madd => ("madd", 0x9b00_0000), Msub => ("msub", 0x9b00_8000) });
ops!(CondSel { Csel => ("csel", 0x9a80_0000), Csinc => ("csinc", 0x9a80_0400), Csinv => ("csinv", 0xda80_0000), Csneg => ("csneg", 0xda80_0400) });
ops!(Mem {
    Ldrb => ("ldrb", 0x3940_0000), Strb => ("strb", 0x3900_0000), Ldrh => ("ldrh", 0x7940_0000),
    Strh => ("strh", 0x7900_0000), LdrW => ("ldr", 0xb940_0000), StrW => ("str", 0xb900_0000),
    Ldr => ("ldr", 0xf940_0000), Str => ("str", 0xf900_0000),
});
ops!(Atomic { Ldadd => ("ldadd", 0xf820_0000), Ldclr => ("ldclr", 0xf820_1000), Ldeor => ("ldeor", 0xf820_2000), Ldset => ("ldset", 0xf820_3000), Swp => ("swp", 0xf820_8000) });
ops!(Sys {
    Nop => ("nop", 0xd503_201f), Wfi => ("wfi", 0xd503_207f), Eret => ("eret", 0xd69f_03e0),
    Svc => ("svc", 0xd400_0001), Brk => ("brk", 0xd420_0000), MrsCntvct => ("mrs", 0xd53b_e040),
});

impl Dp1 {
    const fn feature(self) -> A64Feature {
        match self {
            Dp1::Ctz | Dp1::Cnt | Dp1::Abs => A64Feature::Cssc,
            _ => A64Feature::Base,
        }
    }
}

impl Mem {
    /// log2 of the access size (the unsigned offset is scaled by it).
    const fn scale(self) -> u32 {
        match self {
            Mem::Ldrb | Mem::Strb => 0,
            Mem::Ldrh | Mem::Strh => 1,
            Mem::LdrW | Mem::StrW => 2,
            Mem::Ldr | Mem::Str => 3,
        }
    }
    const fn is_load(self) -> bool {
        matches!(self, Mem::Ldrb | Mem::Ldrh | Mem::LdrW | Mem::Ldr)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum A64Inst {
    /// `rd, rn, rm, shift #amount` (31 = XZR everywhere; ROR is not allowed).
    AddSubReg(AddSub, XReg, XReg, XReg, Shift, u8),
    /// `rd, rn, #imm12 {, lsl #12}` (rn 31 = SP; rd 31 = SP for add/sub, XZR for adds/subs).
    AddSubImm(AddSub, XReg, XReg, u16, bool),
    Logic(Logic, XReg, XReg, XReg, Shift, u8),
    /// `rd, #imm16, lsl #(16*hw)`.
    MovWide(MovWide, XReg, u16, u8),
    Dp2(Dp2, XReg, XReg, XReg),
    Dp1(Dp1, XReg, XReg),
    /// `rd, rn, rm, ra`.
    Dp3(Dp3, XReg, XReg, XReg, XReg),
    CondSel(CondSel, XReg, XReg, XReg, Cond),
    /// `rt, [rn, #offset]` unsigned scaled offset (rn 31 = SP).
    Mem(Mem, XReg, XReg, u32),
    /// LSE `rs, rt, [rn]`.
    Atomic(Atomic, XReg, XReg, XReg),
    B(i32),
    Bl(i32),
    BCond(Cond, i32),
    Cbz(XReg, i32),
    Cbnz(XReg, i32),
    Br(XReg),
    Blr(XReg),
    Ret(XReg),
    /// `svc`/`brk` take the imm16; `mrs` (CNTVCT_EL0) takes the register.
    Sys(Sys, XReg, u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum A64Error {
    MissingFeature(A64Feature),
    /// The target reserves this register (x18 on Apple platforms).
    ReservedRegister(u8),
    Privileged(&'static str),
    Nondeterministic(&'static str),
    ImmediateOutOfRange {
        what: &'static str,
        value: i64,
    },
    Misaligned {
        what: &'static str,
        value: i64,
    },
    /// ROR is not a valid shift for add/sub.
    InvalidShift,
}

impl A64Inst {
    pub const fn mnemonic(&self) -> &'static str {
        match *self {
            A64Inst::AddSubReg(o, ..) | A64Inst::AddSubImm(o, ..) => o.spec().0,
            A64Inst::Logic(o, ..) => o.spec().0,
            A64Inst::MovWide(o, ..) => o.spec().0,
            A64Inst::Dp2(o, ..) => o.spec().0,
            A64Inst::Dp1(o, ..) => o.spec().0,
            A64Inst::Dp3(o, ..) => o.spec().0,
            A64Inst::CondSel(o, ..) => o.spec().0,
            A64Inst::Mem(o, ..) => o.spec().0,
            A64Inst::Atomic(o, ..) => o.spec().0,
            A64Inst::B(_) => "b",
            A64Inst::Bl(_) => "bl",
            A64Inst::BCond(..) => "b.cond",
            A64Inst::Cbz(..) => "cbz",
            A64Inst::Cbnz(..) => "cbnz",
            A64Inst::Br(_) => "br",
            A64Inst::Blr(_) => "blr",
            A64Inst::Ret(_) => "ret",
            A64Inst::Sys(o, ..) => o.spec().0,
        }
    }

    pub const fn feature(&self) -> A64Feature {
        match *self {
            A64Inst::Dp1(o, ..) => o.feature(),
            A64Inst::Atomic(..) => A64Feature::Lse,
            _ => A64Feature::Base,
        }
    }

    pub const fn reads_memory(&self) -> bool {
        matches!(self, A64Inst::Mem(m, ..) if m.is_load()) || matches!(self, A64Inst::Atomic(..))
    }
    pub const fn writes_memory(&self) -> bool {
        matches!(self, A64Inst::Mem(m, ..) if !m.is_load()) || matches!(self, A64Inst::Atomic(..))
    }

    fn regs(&self) -> [Option<XReg>; 4] {
        use A64Inst::*;
        match *self {
            AddSubReg(_, a, b, c, ..)
            | Logic(_, a, b, c, ..)
            | Dp2(_, a, b, c)
            | CondSel(_, a, b, c, _)
            | Atomic(_, a, b, c) => [Some(a), Some(b), Some(c), None],
            Dp3(_, a, b, c, d) => [Some(a), Some(b), Some(c), Some(d)],
            AddSubImm(_, a, b, ..) | Dp1(_, a, b) | Mem(_, a, b, _) => {
                [Some(a), Some(b), None, None]
            }
            MovWide(_, a, ..) | Cbz(a, _) | Cbnz(a, _) | Br(a) | Blr(a) | Ret(a) => {
                [Some(a), None, None, None]
            }
            Sys(crate::isa_aarch64::Sys::MrsCntvct, a, _) => [Some(a), None, None, None],
            _ => [None; 4],
        }
    }

    /// Validates feature, register profile, policy and ranges; returns the word.
    pub fn encode(&self, target: &Aarch64Target, policy: &EncodePolicy) -> Result<u32, A64Error> {
        let f = self.feature();
        if !target.has(f) {
            return Err(A64Error::MissingFeature(f));
        }
        if target.x18_reserved && self.regs().iter().flatten().any(|r| r.0 == 18) {
            return Err(A64Error::ReservedRegister(18));
        }
        let range = |what, v: i64, lo: i64, hi: i64| {
            if (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(A64Error::ImmediateOutOfRange { what, value: v })
            }
        };
        let pcrel = |off: i32, bits: u32| -> Result<u32, A64Error> {
            if off % 4 != 0 {
                return Err(A64Error::Misaligned {
                    what: "branch offset",
                    value: off.into(),
                });
            }
            let lim = 1i64 << (bits + 1);
            range("branch offset", off.into(), -lim, lim - 4)?;
            Ok(((off >> 2) as u32) & ((1 << bits) - 1))
        };
        let rrr = |b: u32, d: XReg, n: XReg, m: XReg| b | (m.n() << 16) | (n.n() << 5) | d.n();
        Ok(match *self {
            A64Inst::AddSubReg(op, d, n, m, sh, amt) => {
                if sh == Shift::Ror {
                    return Err(A64Error::InvalidShift);
                }
                range("shift amount", amt.into(), 0, 63)?;
                rrr(op.spec().1, d, n, m) | ((sh as u32) << 22) | (u32::from(amt) << 10)
            }
            A64Inst::Logic(op, d, n, m, sh, amt) => {
                range("shift amount", amt.into(), 0, 63)?;
                rrr(op.spec().1, d, n, m) | ((sh as u32) << 22) | (u32::from(amt) << 10)
            }
            A64Inst::AddSubImm(op, d, n, imm, lsl12) => {
                range("imm12", imm.into(), 0, 4095)?;
                // Immediate class: the shifted-register opcode + 0x0600_0000
                // (add 0x8b -> 0x91, adds 0xab -> 0xb1, sub 0xcb -> 0xd1, subs 0xeb -> 0xf1).
                (op.spec().1 + 0x0600_0000)
                    | (u32::from(lsl12) << 22)
                    | (u32::from(imm) << 10)
                    | (n.n() << 5)
                    | d.n()
            }
            A64Inst::MovWide(op, d, imm, hw) => {
                range("hw", hw.into(), 0, 3)?;
                op.spec().1 | (u32::from(hw) << 21) | (u32::from(imm) << 5) | d.n()
            }
            A64Inst::Dp2(op, d, n, m) => rrr(op.spec().1, d, n, m),
            A64Inst::Dp1(op, d, n) => op.spec().1 | (n.n() << 5) | d.n(),
            A64Inst::Dp3(op, d, n, m, a) => rrr(op.spec().1, d, n, m) | (a.n() << 10),
            A64Inst::CondSel(op, d, n, m, c) => rrr(op.spec().1, d, n, m) | ((c as u32) << 12),
            A64Inst::Mem(op, t, n, off) => {
                let s = op.scale();
                if off & ((1 << s) - 1) != 0 {
                    return Err(A64Error::Misaligned {
                        what: "offset",
                        value: off.into(),
                    });
                }
                range("offset", (off >> s).into(), 0, 4095)?;
                op.spec().1 | ((off >> s) << 10) | (n.n() << 5) | t.n()
            }
            A64Inst::Atomic(op, s, t, n) => op.spec().1 | (s.n() << 16) | (n.n() << 5) | t.n(),
            A64Inst::B(off) => 0x1400_0000 | pcrel(off, 26)?,
            A64Inst::Bl(off) => 0x9400_0000 | pcrel(off, 26)?,
            A64Inst::BCond(c, off) => 0x5400_0000 | (pcrel(off, 19)? << 5) | c as u32,
            A64Inst::Cbz(t, off) => 0xb400_0000 | (pcrel(off, 19)? << 5) | t.n(),
            A64Inst::Cbnz(t, off) => 0xb500_0000 | (pcrel(off, 19)? << 5) | t.n(),
            A64Inst::Br(n) => 0xd61f_0000 | (n.n() << 5),
            A64Inst::Blr(n) => 0xd63f_0000 | (n.n() << 5),
            A64Inst::Ret(n) => 0xd65f_0000 | (n.n() << 5),
            A64Inst::Sys(op, t, imm) => {
                let (name, bits) = op.spec();
                match op {
                    Sys::Nop => bits,
                    Sys::Wfi | Sys::Eret | Sys::Svc | Sys::Brk if !policy.allow_privileged => {
                        return Err(A64Error::Privileged(name))
                    }
                    Sys::Svc | Sys::Brk => bits | (u32::from(imm) << 5),
                    Sys::MrsCntvct if !policy.allow_nondeterministic => {
                        return Err(A64Error::Nondeterministic("mrs cntvct_el0"))
                    }
                    Sys::MrsCntvct => bits | t.n(),
                    _ => bits,
                }
            }
        })
    }
}

impl core::fmt::Display for A64Inst {
    /// LLVM/GNU assembler syntax (branch targets as `.+N`).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let zr = |r: XReg| Name(r, false);
        let sp = |r: XReg| Name(r, true);
        let shifts = ["lsl", "lsr", "asr", "ror"];
        let rel = Rel;
        let mn = self.mnemonic();
        match *self {
            A64Inst::AddSubReg(_, d, n, m, s, a) | A64Inst::Logic(_, d, n, m, s, a) => {
                write!(
                    f,
                    "{mn} {}, {}, {}, {} #{a}",
                    zr(d),
                    zr(n),
                    zr(m),
                    shifts[s as usize]
                )
            }
            A64Inst::AddSubImm(op, d, n, imm, l) => {
                let dn = if matches!(op, AddSub::Adds | AddSub::Subs) {
                    zr(d)
                } else {
                    sp(d)
                };
                write!(
                    f,
                    "{mn} {dn}, {}, #{imm}{}",
                    sp(n),
                    if l { ", lsl #12" } else { "" }
                )
            }
            A64Inst::MovWide(_, d, imm, hw) => {
                write!(f, "{mn} {}, #{imm}, lsl #{}", zr(d), 16 * hw)
            }
            A64Inst::Dp2(_, d, n, m) => write!(f, "{mn} {}, {}, {}", zr(d), zr(n), zr(m)),
            A64Inst::Dp1(_, d, n) => write!(f, "{mn} {}, {}", zr(d), zr(n)),
            A64Inst::Dp3(_, d, n, m, a) => {
                write!(f, "{mn} {}, {}, {}, {}", zr(d), zr(n), zr(m), zr(a))
            }
            A64Inst::CondSel(_, d, n, m, c) => {
                write!(f, "{mn} {}, {}, {}, {}", zr(d), zr(n), zr(m), c.name())
            }
            A64Inst::Mem(op, t, n, off) => {
                if op.scale() == 3 {
                    write!(f, "{mn} {}, [{}, #{off}]", zr(t), sp(n))
                } else {
                    write!(f, "{mn} {}, [{}, #{off}]", WName(t), sp(n))
                }
            }
            A64Inst::Atomic(_, s, t, n) => write!(f, "{mn} {}, {}, [{}]", zr(s), zr(t), sp(n)),
            A64Inst::B(o) | A64Inst::Bl(o) => write!(f, "{mn} {}", rel(o)),
            A64Inst::BCond(c, o) => write!(f, "b.{} {}", c.name(), rel(o)),
            A64Inst::Cbz(t, o) | A64Inst::Cbnz(t, o) => write!(f, "{mn} {}, {}", zr(t), rel(o)),
            A64Inst::Br(n) | A64Inst::Blr(n) | A64Inst::Ret(n) => write!(f, "{mn} {}", zr(n)),
            A64Inst::Sys(Sys::Svc | Sys::Brk, _, imm) => write!(f, "{mn} #{imm}"),
            A64Inst::Sys(Sys::MrsCntvct, t, _) => write!(f, "mrs {}, cntvct_el0", zr(t)),
            A64Inst::Sys(..) => f.write_str(mn),
        }
    }
}

struct Name(XReg, bool);
impl core::fmt::Display for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match (self.0 .0, self.1) {
            (31, true) => f.write_str("sp"),
            (31, false) => f.write_str("xzr"),
            (n, _) => write!(f, "x{n}"),
        }
    }
}
struct Rel(i32);
impl core::fmt::Display for Rel {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.0 < 0 {
            write!(f, ".-{}", self.0.unsigned_abs())
        } else {
            write!(f, ".+{}", self.0)
        }
    }
}
struct WName(XReg);
impl core::fmt::Display for WName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 .0 {
            31 => f.write_str("wzr"),
            n => write!(f, "w{n}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const ALL: Aarch64Target = Aarch64Target {
        lse: true,
        cssc: true,
        x18_reserved: false,
    };
    const OPEN: EncodePolicy = EncodePolicy {
        allow_nondeterministic: true,
        allow_privileged: true,
    };
    fn x(n: u8) -> XReg {
        XReg::new(n).unwrap()
    }
    fn enc(i: A64Inst) -> u32 {
        i.encode(&ALL, &OPEN).expect("encodes")
    }

    /// Hand vectors (Arm ARM encoding index).
    #[test]
    fn reference_encodings() {
        assert_eq!(
            enc(A64Inst::AddSubReg(
                AddSub::Add,
                x(0),
                x(1),
                x(2),
                Shift::Lsl,
                0
            )),
            0x8b02_0020
        );
        assert_eq!(
            enc(A64Inst::MovWide(MovWide::Movz, x(3), 5, 1)),
            0xd2a0_00a3
        );
        assert_eq!(enc(A64Inst::Ret(XReg::LR)), 0xd65f_03c0);
        assert_eq!(enc(A64Inst::Sys(Sys::Nop, x(0), 0)), 0xd503_201f);
        assert_eq!(
            enc(A64Inst::AddSubImm(
                AddSub::Add,
                XReg::SP_OR_ZR,
                XReg::SP_OR_ZR,
                16,
                false
            )),
            0x9100_43ff
        );
        assert_eq!(
            enc(A64Inst::Mem(Mem::Ldr, x(0), XReg::SP_OR_ZR, 8)),
            0xf940_07e0
        );
        assert_eq!(enc(A64Inst::B(0)), 0x1400_0000);
    }

    fn cases() -> Vec<A64Inst> {
        let mut v = Vec::new();
        let trip = [(0, 1, 2), (30, 29, 3), (31, 31, 31), (7, 0, 15)];
        for &(d, n, m) in &trip {
            for &op in AddSub::ALL {
                for (s, a) in [(Shift::Lsl, 0), (Shift::Lsr, 7), (Shift::Asr, 63)] {
                    v.push(A64Inst::AddSubReg(op, x(d), x(n), x(m), s, a));
                }
                for (imm, l) in [(0, false), (4095, false), (1, true), (0x555, true)] {
                    v.push(A64Inst::AddSubImm(op, x(d), x(n), imm, l));
                }
            }
            for &op in Logic::ALL {
                for (s, a) in [(Shift::Lsl, 0), (Shift::Ror, 63), (Shift::Asr, 9)] {
                    v.push(A64Inst::Logic(op, x(d), x(n), x(m), s, a));
                }
            }
            for &op in MovWide::ALL {
                for (imm, hw) in [(0, 0), (0xffff, 3), (0x1234, 1), (7, 2)] {
                    v.push(A64Inst::MovWide(op, x(d), imm, hw));
                }
            }
            v.extend(
                Dp2::ALL
                    .iter()
                    .map(|&op| A64Inst::Dp2(op, x(d), x(n), x(m))),
            );
            v.extend(Dp1::ALL.iter().map(|&op| A64Inst::Dp1(op, x(d), x(n))));
            v.extend(
                Dp3::ALL
                    .iter()
                    .map(|&op| A64Inst::Dp3(op, x(d), x(n), x(m), x(5))),
            );
            for &op in CondSel::ALL {
                v.extend(
                    Cond::ALL
                        .iter()
                        .map(|&c| A64Inst::CondSel(op, x(d), x(n), x(m), c)),
                );
            }
            for &op in Mem::ALL {
                for k in [0, 1, 4095] {
                    v.push(A64Inst::Mem(op, x(d), x(n), k << op.scale()));
                }
            }
            v.extend(
                Atomic::ALL
                    .iter()
                    .map(|&op| A64Inst::Atomic(op, x(m), x(d), x(n))),
            );
            v.extend([A64Inst::Br(x(n)), A64Inst::Blr(x(n)), A64Inst::Ret(x(n))]);
        }
        for off in [0, 4, -4, (1 << 27) - 4, -(1 << 27)] {
            v.extend([A64Inst::B(off), A64Inst::Bl(off)]);
        }
        for off in [0, 8, -8, (1 << 20) - 4, -(1 << 20)] {
            v.extend(Cond::ALL.iter().map(|&c| A64Inst::BCond(c, off)));
            v.extend([A64Inst::Cbz(x(3), off), A64Inst::Cbnz(x(31), off)]);
        }
        v.extend(Sys::ALL.iter().map(|&op| A64Inst::Sys(op, x(9), 0x1234)));
        v
    }

    fn hex_word(w: u32) -> String {
        w.to_le_bytes().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Writes the oracle assembly when SM_ISA_ORACLE_ASM_A64 is set
    /// (consumed by docs/isa/oracle/regenerate_aarch64.mjs).
    #[test]
    #[ignore]
    fn emit_llvm_oracle_assembly() {
        let path = std::env::var("SM_ISA_ORACLE_ASM_A64").expect("SM_ISA_ORACLE_ASM_A64");
        let mut s = String::from(".arch armv8.9-a\n.arch_extension lse\n.arch_extension cssc\n");
        for c in cases() {
            s.push_str(&format!("{c}\n"));
        }
        std::fs::write(path, s).unwrap();
    }

    #[test]
    fn llvm_oracle_byte_identical() {
        let oracle: Vec<(&str, &str)> =
            include_str!("../../../docs/isa/oracle/aarch64_llvm_oracle.tsv")
                .lines()
                .filter(|l| !l.starts_with('#'))
                .map(|l| l.split_once('\t').unwrap())
                .collect();
        let cases = cases();
        assert_eq!(
            oracle.len(),
            cases.len(),
            "regenerate the oracle (case list changed)"
        );
        for (c, (text, bytes)) in cases.iter().zip(&oracle) {
            assert_eq!(&c.to_string(), text, "case order drifted");
            assert_eq!(&hex_word(enc(*c)), bytes, "{c}");
        }
    }

    /// Opportunistic cross-check with LLVM's upstream MC test expectations.
    #[test]
    fn llvm_mc_vectors_agree_where_text_coincides() {
        let norm = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace(", lsl #0", "")
                .replace(", #0]", "]")
        };
        let mc: HashMap<String, &str> =
            include_str!("../../../docs/isa/oracle/aarch64_llvm_mc_vectors.tsv")
                .lines()
                .filter(|l| !l.starts_with('#'))
                .filter_map(|l| l.split_once('\t'))
                .map(|(a, b)| (norm(a), b))
                .collect();
        let mut hits = 0;
        for c in cases() {
            if let Some(bytes) = mc.get(&norm(&c.to_string())) {
                assert_eq!(&hex_word(enc(c)), bytes, "{c} vs LLVM MC test");
                hits += 1;
            }
        }
        // Forms chosen to coincide textually with upstream MC CHECK lines; each must
        // be present there and agree byte-for-byte.
        let sp = XReg::SP_OR_ZR;
        let pinned = [
            A64Inst::Dp1(Dp1::Rbit, x(18), x(3)),
            A64Inst::Dp1(Dp1::Rev, x(22), x(2)),
            A64Inst::Dp1(Dp1::Rev, x(18), sp),
            A64Inst::Dp1(Dp1::Clz, x(26), x(4)),
            A64Inst::Dp2(Dp2::Udiv, x(9), x(22), x(4)),
            A64Inst::Dp2(Dp2::Sdiv, x(13), x(2), x(1)),
            A64Inst::Dp2(Dp2::Smulh, x(30), x(29), x(28)),
            A64Inst::Dp2(Dp2::Smulh, sp, x(27), x(26)),
            A64Inst::Dp2(Dp2::Smulh, x(25), sp, x(24)),
            A64Inst::Mem(Mem::Ldr, x(0), x(0), 0),
            A64Inst::Mem(Mem::Ldrb, x(26), x(3), 121),
            A64Inst::Mem(Mem::Str, x(30), sp, 0),
            A64Inst::Mem(Mem::StrW, x(20), x(4), 16380),
            A64Inst::Mem(Mem::Strh, x(20), x(10), 14),
            A64Inst::Mem(Mem::Strh, x(17), sp, 8190),
            A64Inst::Logic(Logic::Bic, x(13), x(20), x(14), Shift::Lsl, 47),
            A64Inst::Logic(Logic::Orn, x(3), x(5), x(7), Shift::Asr, 0),
            A64Inst::Br(x(20)),
            A64Inst::Blr(sp),
            A64Inst::Ret(x(10)),
            A64Inst::Sys(Sys::Nop, x(0), 0),
            A64Inst::Sys(Sys::Eret, x(0), 0),
            A64Inst::Sys(Sys::Svc, x(0), 0),
        ];
        for c in pinned {
            let bytes = mc
                .get(&norm(&c.to_string()))
                .unwrap_or_else(|| panic!("{c} not among LLVM MC vectors"));
            assert_eq!(&hex_word(enc(c)), bytes, "{c} vs LLVM MC test");
        }
        assert!(
            hits + pinned.len() >= 25,
            "only {hits} incidental MC matches"
        );
    }

    #[test]
    fn validation_and_apple_profile() {
        let p = EncodePolicy::default();
        let base = Aarch64Target::BASELINE;
        assert_eq!(
            A64Inst::Dp1(Dp1::Cnt, x(0), x(1)).encode(&base, &p),
            Err(A64Error::MissingFeature(A64Feature::Cssc))
        );
        assert_eq!(
            A64Inst::Atomic(Atomic::Ldadd, x(0), x(1), x(2)).encode(&base, &p),
            Err(A64Error::MissingFeature(A64Feature::Lse))
        );
        // Apple: LSE yes, CSSC no, x18 refused.
        let apple = Aarch64Target::APPLE_M1;
        assert!(A64Inst::Atomic(Atomic::Ldadd, x(0), x(1), x(2))
            .encode(&apple, &p)
            .is_ok());
        assert_eq!(
            A64Inst::Dp1(Dp1::Ctz, x(0), x(1)).encode(&apple, &p),
            Err(A64Error::MissingFeature(A64Feature::Cssc))
        );
        assert_eq!(
            A64Inst::Dp2(Dp2::Udiv, x(18), x(1), x(2)).encode(&apple, &p),
            Err(A64Error::ReservedRegister(18))
        );
        assert!(A64Inst::Dp2(Dp2::Udiv, x(18), x(1), x(2))
            .encode(&base, &p)
            .is_ok());
        assert_eq!(
            A64Inst::Sys(Sys::Svc, x(0), 0).encode(&ALL, &p),
            Err(A64Error::Privileged("svc"))
        );
        assert_eq!(
            A64Inst::Sys(Sys::MrsCntvct, x(0), 0).encode(&ALL, &p),
            Err(A64Error::Nondeterministic("mrs cntvct_el0"))
        );
        assert_eq!(
            A64Inst::AddSubReg(AddSub::Add, x(0), x(1), x(2), Shift::Ror, 1).encode(&ALL, &p),
            Err(A64Error::InvalidShift)
        );
        assert!(matches!(
            A64Inst::Mem(Mem::Ldr, x(0), x(1), 4).encode(&ALL, &p),
            Err(A64Error::Misaligned { .. })
        ));
        assert!(matches!(
            A64Inst::Mem(Mem::Ldr, x(0), x(1), 8 * 4096).encode(&ALL, &p),
            Err(A64Error::ImmediateOutOfRange { .. })
        ));
        assert!(matches!(
            A64Inst::B(1 << 27).encode(&ALL, &p),
            Err(A64Error::ImmediateOutOfRange { .. })
        ));
        assert!(matches!(
            A64Inst::BCond(Cond::Eq, 2).encode(&ALL, &p),
            Err(A64Error::Misaligned { .. })
        ));
        assert!(A64Inst::Mem(Mem::Str, x(0), x(1), 8).writes_memory());
        assert!(A64Inst::Atomic(Atomic::Swp, x(0), x(1), x(2)).reads_memory());
        // Every non-base feature exists in the generated Apple and Linux feature catalogs.
        for cat in [
            include_str!("../../../docs/isa/catalog/aarch64-apple-darwin_features.tsv"),
            include_str!("../../../docs/isa/catalog/aarch64-unknown-linux-gnu_features.tsv"),
        ] {
            for f in [A64Feature::Lse, A64Feature::Cssc] {
                assert!(
                    cat.lines()
                        .any(|l| l.split('\t').next() == Some(f.rustc_name())),
                    "{:?}",
                    f
                );
            }
        }
    }
}

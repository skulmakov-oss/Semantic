//! SEP-W4 native ISA R4 slice: typed RV64 instructions (RV64I, M, Zba, Zbb, Zbs,
//! Zicntr counters) with extension, range and policy validation before encoding.
//!
//! Bytes only: nothing here executes machine code. Field layouts are written from
//! the RISC-V unprivileged ISA manual (funct7/funct3/opcode); the tests check every
//! encoded form against the independent `riscv-opcodes` match/mask table imported
//! into `docs/isa/catalog/riscv64_opcodes.tsv` and decode every operand field back.

pub use crate::isa_x86_64::EncodePolicy;

/// An integer register `x0..x31` (validated at construction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XReg(u8);

impl XReg {
    pub const ZERO: XReg = XReg(0);
    pub const RA: XReg = XReg(1);
    pub const SP: XReg = XReg(2);
    pub const fn new(n: u8) -> Option<XReg> {
        if n < 32 {
            Some(XReg(n))
        } else {
            None
        }
    }
    pub const fn num(self) -> u32 {
        self.0 as u32
    }
}

/// Standard extensions this slice models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RvExt {
    I,
    M,
    Zba,
    Zbb,
    Zbs,
    Zicntr,
}

impl RvExt {
    /// The rustc/LLVM target-feature name (`I` is the base ISA).
    pub const fn rustc_name(self) -> &'static str {
        match self {
            RvExt::I => "rv64i",
            RvExt::M => "m",
            RvExt::Zba => "zba",
            RvExt::Zbb => "zbb",
            RvExt::Zbs => "zbs",
            RvExt::Zicntr => "zicntr",
        }
    }
}

/// Extensions a concrete RV64 target guarantees; no silent fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rv64Target {
    pub m: bool,
    pub zba: bool,
    pub zbb: bool,
    pub zbs: bool,
    pub zicntr: bool,
}

impl Rv64Target {
    pub const BASELINE: Self = Self {
        m: false,
        zba: false,
        zbb: false,
        zbs: false,
        zicntr: false,
    };
    /// From rustc feature names (unknown names are ignored, not guessed).
    pub fn from_features(names: &[&str]) -> Self {
        Self {
            m: names.contains(&"m"),
            zba: names.contains(&"zba"),
            zbb: names.contains(&"zbb"),
            zbs: names.contains(&"zbs"),
            zicntr: names.contains(&"zicntr"),
        }
    }
    pub const fn has(&self, ext: RvExt) -> bool {
        match ext {
            RvExt::I => true,
            RvExt::M => self.m,
            RvExt::Zba => self.zba,
            RvExt::Zbb => self.zbb,
            RvExt::Zbs => self.zbs,
            RvExt::Zicntr => self.zicntr,
        }
    }
}

const OP: u32 = 0x33;
const OP_32: u32 = 0x3b;
const OP_IMM: u32 = 0x13;
const OP_IMM_32: u32 = 0x1b;

const fn r(f7: u32, f3: u32, opcode: u32) -> u32 {
    (f7 << 25) | (f3 << 12) | opcode
}

macro_rules! op_table {
    ($(#[$m:meta])* $name:ident { $($v:ident => ($mn:literal, $bits:expr, $ext:ident)),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($v),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            /// (mnemonic, fixed bits, extension)
            pub const fn spec(self) -> (&'static str, u32, RvExt) {
                match self { $($name::$v => ($mn, $bits, RvExt::$ext)),* }
            }
        }
    };
}

op_table!(
    /// Register-register operations (R-type).
    ROp {
        Add => ("add", r(0x00, 0, OP), I), Sub => ("sub", r(0x20, 0, OP), I),
        Sll => ("sll", r(0x00, 1, OP), I), Slt => ("slt", r(0x00, 2, OP), I),
        Sltu => ("sltu", r(0x00, 3, OP), I), Xor => ("xor", r(0x00, 4, OP), I),
        Srl => ("srl", r(0x00, 5, OP), I), Sra => ("sra", r(0x20, 5, OP), I),
        Or => ("or", r(0x00, 6, OP), I), And => ("and", r(0x00, 7, OP), I),
        Addw => ("addw", r(0x00, 0, OP_32), I), Subw => ("subw", r(0x20, 0, OP_32), I),
        Sllw => ("sllw", r(0x00, 1, OP_32), I), Srlw => ("srlw", r(0x00, 5, OP_32), I),
        Sraw => ("sraw", r(0x20, 5, OP_32), I),
        Mul => ("mul", r(0x01, 0, OP), M), Mulh => ("mulh", r(0x01, 1, OP), M),
        Mulhsu => ("mulhsu", r(0x01, 2, OP), M), Mulhu => ("mulhu", r(0x01, 3, OP), M),
        Div => ("div", r(0x01, 4, OP), M), Divu => ("divu", r(0x01, 5, OP), M),
        Rem => ("rem", r(0x01, 6, OP), M), Remu => ("remu", r(0x01, 7, OP), M),
        Mulw => ("mulw", r(0x01, 0, OP_32), M), Divw => ("divw", r(0x01, 4, OP_32), M),
        Divuw => ("divuw", r(0x01, 5, OP_32), M), Remw => ("remw", r(0x01, 6, OP_32), M),
        Remuw => ("remuw", r(0x01, 7, OP_32), M),
        Sh1add => ("sh1add", r(0x10, 2, OP), Zba), Sh2add => ("sh2add", r(0x10, 4, OP), Zba),
        Sh3add => ("sh3add", r(0x10, 6, OP), Zba), AddUw => ("add.uw", r(0x04, 0, OP_32), Zba),
        Sh1addUw => ("sh1add.uw", r(0x10, 2, OP_32), Zba),
        Sh2addUw => ("sh2add.uw", r(0x10, 4, OP_32), Zba),
        Sh3addUw => ("sh3add.uw", r(0x10, 6, OP_32), Zba),
        Andn => ("andn", r(0x20, 7, OP), Zbb), Orn => ("orn", r(0x20, 6, OP), Zbb),
        Xnor => ("xnor", r(0x20, 4, OP), Zbb), Max => ("max", r(0x05, 6, OP), Zbb),
        Maxu => ("maxu", r(0x05, 7, OP), Zbb), Min => ("min", r(0x05, 4, OP), Zbb),
        Minu => ("minu", r(0x05, 5, OP), Zbb), Rol => ("rol", r(0x30, 1, OP), Zbb),
        Ror => ("ror", r(0x30, 5, OP), Zbb), Rolw => ("rolw", r(0x30, 1, OP_32), Zbb),
        Rorw => ("rorw", r(0x30, 5, OP_32), Zbb),
        Bclr => ("bclr", r(0x24, 1, OP), Zbs), Bext => ("bext", r(0x24, 5, OP), Zbs),
        Binv => ("binv", r(0x34, 1, OP), Zbs), Bset => ("bset", r(0x14, 1, OP), Zbs),
    }
);

op_table!(
    /// Register-immediate operations with a signed 12-bit immediate (I-type).
    IOp {
        Addi => ("addi", r(0, 0, OP_IMM), I), Slti => ("slti", r(0, 2, OP_IMM), I),
        Sltiu => ("sltiu", r(0, 3, OP_IMM), I), Xori => ("xori", r(0, 4, OP_IMM), I),
        Ori => ("ori", r(0, 6, OP_IMM), I), Andi => ("andi", r(0, 7, OP_IMM), I),
        Addiw => ("addiw", r(0, 0, OP_IMM_32), I), Jalr => ("jalr", r(0, 0, 0x67), I),
    }
);

/// Shift-immediate ops: (mnemonic, fixed bits, shamt bits (5 or 6), extension).
macro_rules! sh {
    ($f6:expr, $f3:expr, $op:expr) => {
        ($f6 << 26) | ($f3 << 12) | $op
    };
}
op_table!(
    /// Shift/bit-immediate operations (6-bit shamt on RV64, 5-bit for `*w`).
    ShOp {
        Slli => ("slli", sh!(0x00, 1, OP_IMM), I), Srli => ("srli", sh!(0x00, 5, OP_IMM), I),
        Srai => ("srai", sh!(0x10, 5, OP_IMM), I),
        Slliw => ("slliw", r(0x00, 1, OP_IMM_32), I), Srliw => ("srliw", r(0x00, 5, OP_IMM_32), I),
        Sraiw => ("sraiw", r(0x20, 5, OP_IMM_32), I),
        SlliUw => ("slli.uw", sh!(0x02, 1, OP_IMM_32), Zba),
        Rori => ("rori", sh!(0x18, 5, OP_IMM), Zbb), Roriw => ("roriw", r(0x30, 5, OP_IMM_32), Zbb),
        Bclri => ("bclri", sh!(0x12, 1, OP_IMM), Zbs), Bexti => ("bexti", sh!(0x12, 5, OP_IMM), Zbs),
        Binvi => ("binvi", sh!(0x1a, 1, OP_IMM), Zbs), Bseti => ("bseti", sh!(0x0a, 1, OP_IMM), Zbs),
    }
);

impl ShOp {
    const fn shamt_bits(self) -> u32 {
        match self {
            ShOp::Slliw | ShOp::Srliw | ShOp::Sraiw | ShOp::Roriw => 5,
            _ => 6,
        }
    }
}

op_table!(
    /// One-source operations (`rd, rs1`; the rs2/imm field is fixed).
    UOp {
        Clz => ("clz", (0x600 << 20) | r(0, 1, OP_IMM), Zbb),
        Ctz => ("ctz", (0x601 << 20) | r(0, 1, OP_IMM), Zbb),
        Cpop => ("cpop", (0x602 << 20) | r(0, 1, OP_IMM), Zbb),
        Clzw => ("clzw", (0x600 << 20) | r(0, 1, OP_IMM_32), Zbb),
        Ctzw => ("ctzw", (0x601 << 20) | r(0, 1, OP_IMM_32), Zbb),
        Cpopw => ("cpopw", (0x602 << 20) | r(0, 1, OP_IMM_32), Zbb),
        SextB => ("sext.b", (0x604 << 20) | r(0, 1, OP_IMM), Zbb),
        SextH => ("sext.h", (0x605 << 20) | r(0, 1, OP_IMM), Zbb),
        ZextH => ("zext.h", r(0x04, 4, OP_32), Zbb),
        Rev8 => ("rev8", (0x6b8 << 20) | r(0, 5, OP_IMM), Zbb),
        OrcB => ("orc.b", (0x287 << 20) | r(0, 5, OP_IMM), Zbb),
    }
);

op_table!(
    /// Loads `rd, imm(rs1)`.
    LoadOp {
        Lb => ("lb", r(0, 0, 0x03), I), Lh => ("lh", r(0, 1, 0x03), I),
        Lw => ("lw", r(0, 2, 0x03), I), Ld => ("ld", r(0, 3, 0x03), I),
        Lbu => ("lbu", r(0, 4, 0x03), I), Lhu => ("lhu", r(0, 5, 0x03), I),
        Lwu => ("lwu", r(0, 6, 0x03), I),
    }
);

op_table!(
    /// Stores `rs2, imm(rs1)`.
    StoreOp {
        Sb => ("sb", r(0, 0, 0x23), I), Sh => ("sh", r(0, 1, 0x23), I),
        Sw => ("sw", r(0, 2, 0x23), I), Sd => ("sd", r(0, 3, 0x23), I),
    }
);

op_table!(
    /// Conditional branches `rs1, rs2, offset`.
    BranchOp {
        Beq => ("beq", r(0, 0, 0x63), I), Bne => ("bne", r(0, 1, 0x63), I),
        Blt => ("blt", r(0, 4, 0x63), I), Bge => ("bge", r(0, 5, 0x63), I),
        Bltu => ("bltu", r(0, 6, 0x63), I), Bgeu => ("bgeu", r(0, 7, 0x63), I),
    }
);

op_table!(
    /// Fixed system encodings and counter reads (`rd` only for counters).
    SysOp {
        Ecall => ("ecall", 0x0000_0073, I), Ebreak => ("ebreak", 0x0010_0073, I),
        Wfi => ("wfi", 0x1050_0073, I), Mret => ("mret", 0x3020_0073, I),
        Rdcycle => ("rdcycle", (0xc00 << 20) | r(0, 2, 0x73), Zicntr),
        Rdtime => ("rdtime", (0xc01 << 20) | r(0, 2, 0x73), Zicntr),
        Rdinstret => ("rdinstret", (0xc02 << 20) | r(0, 2, 0x73), Zicntr),
    }
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RvInst {
    R(ROp, XReg, XReg, XReg),
    I(IOp, XReg, XReg, i32),
    Shift(ShOp, XReg, XReg, u32),
    Unary(UOp, XReg, XReg),
    Load(LoadOp, XReg, XReg, i32),
    Store(StoreOp, XReg, XReg, i32),
    Branch(BranchOp, XReg, XReg, i32),
    Lui(XReg, u32),
    Auipc(XReg, u32),
    Jal(XReg, i32),
    /// Counter reads carry `rd`; the other system ops ignore it.
    Sys(SysOp, XReg),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RvError {
    MissingExtension(RvExt),
    Privileged(&'static str),
    Nondeterministic(&'static str),
    /// The immediate does not fit the field (the hardware would truncate it).
    ImmediateOutOfRange {
        what: &'static str,
        value: i64,
    },
    /// Branch/jump offsets must be multiples of two.
    Misaligned(i32),
}

impl RvInst {
    pub const fn mnemonic(&self) -> &'static str {
        self.spec().0
    }

    const fn spec(&self) -> (&'static str, u32, RvExt) {
        match *self {
            RvInst::R(op, ..) => op.spec(),
            RvInst::I(op, ..) => op.spec(),
            RvInst::Shift(op, ..) => op.spec(),
            RvInst::Unary(op, ..) => op.spec(),
            RvInst::Load(op, ..) => op.spec(),
            RvInst::Store(op, ..) => op.spec(),
            RvInst::Branch(op, ..) => op.spec(),
            RvInst::Lui(..) => ("lui", 0x37, RvExt::I),
            RvInst::Auipc(..) => ("auipc", 0x17, RvExt::I),
            RvInst::Jal(..) => ("jal", 0x6f, RvExt::I),
            RvInst::Sys(op, _) => op.spec(),
        }
    }

    pub const fn reads_memory(&self) -> bool {
        matches!(self, RvInst::Load(..))
    }
    pub const fn writes_memory(&self) -> bool {
        matches!(self, RvInst::Store(..))
    }

    /// Validates extension, policy and ranges, then returns the 32-bit word.
    pub fn encode(&self, target: &Rv64Target, policy: &EncodePolicy) -> Result<u32, RvError> {
        let (_, bits, ext) = self.spec();
        if !target.has(ext) {
            return Err(RvError::MissingExtension(ext));
        }
        let rd = |x: XReg| x.num() << 7;
        let rs1 = |x: XReg| x.num() << 15;
        let rs2 = |x: XReg| x.num() << 20;
        let imm12 = |v: i32, what| {
            if (-2048..=2047).contains(&v) {
                Ok((v as u32) & 0xfff)
            } else {
                Err(RvError::ImmediateOutOfRange {
                    what,
                    value: v.into(),
                })
            }
        };
        Ok(match *self {
            RvInst::R(_, d, a, b) => bits | rd(d) | rs1(a) | rs2(b),
            RvInst::I(_, d, a, v) => bits | rd(d) | rs1(a) | (imm12(v, "imm12")? << 20),
            RvInst::Shift(op, d, a, n) => {
                if n >= 1 << op.shamt_bits() {
                    return Err(RvError::ImmediateOutOfRange {
                        what: "shamt",
                        value: n.into(),
                    });
                }
                bits | rd(d) | rs1(a) | (n << 20)
            }
            RvInst::Unary(_, d, a) => bits | rd(d) | rs1(a),
            RvInst::Load(_, d, a, v) => bits | rd(d) | rs1(a) | (imm12(v, "offset")? << 20),
            RvInst::Store(_, src, a, v) => {
                let i = imm12(v, "offset")?;
                bits | rs1(a) | rs2(src) | ((i >> 5) << 25) | ((i & 0x1f) << 7)
            }
            RvInst::Branch(_, a, b, off) => {
                if off % 2 != 0 {
                    return Err(RvError::Misaligned(off));
                }
                if !(-4096..=4094).contains(&off) {
                    return Err(RvError::ImmediateOutOfRange {
                        what: "branch offset",
                        value: off.into(),
                    });
                }
                let i = off as u32;
                bits | rs1(a)
                    | rs2(b)
                    | (((i >> 12) & 1) << 31)
                    | (((i >> 5) & 0x3f) << 25)
                    | (((i >> 1) & 0xf) << 8)
                    | (((i >> 11) & 1) << 7)
            }
            RvInst::Lui(d, v) | RvInst::Auipc(d, v) => {
                if v > 0xf_ffff {
                    return Err(RvError::ImmediateOutOfRange {
                        what: "imm20",
                        value: v.into(),
                    });
                }
                bits | rd(d) | (v << 12)
            }
            RvInst::Jal(d, off) => {
                if off % 2 != 0 {
                    return Err(RvError::Misaligned(off));
                }
                if !(-(1 << 20)..(1 << 20)).contains(&off) {
                    return Err(RvError::ImmediateOutOfRange {
                        what: "jump offset",
                        value: off.into(),
                    });
                }
                let i = off as u32;
                bits | rd(d)
                    | (((i >> 20) & 1) << 31)
                    | (((i >> 1) & 0x3ff) << 21)
                    | (((i >> 11) & 1) << 20)
                    | (((i >> 12) & 0xff) << 12)
            }
            RvInst::Sys(op, d) => match op {
                SysOp::Wfi | SysOp::Mret if !policy.allow_privileged => {
                    return Err(RvError::Privileged(op.spec().0))
                }
                SysOp::Ecall | SysOp::Ebreak if !policy.allow_privileged => {
                    return Err(RvError::Privileged(op.spec().0))
                }
                SysOp::Rdcycle | SysOp::Rdtime | SysOp::Rdinstret => {
                    if !policy.allow_nondeterministic {
                        return Err(RvError::Nondeterministic(op.spec().0));
                    }
                    bits | rd(d)
                }
                _ => bits,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const ALL: Rv64Target = Rv64Target {
        m: true,
        zba: true,
        zbb: true,
        zbs: true,
        zicntr: true,
    };
    const OPEN: EncodePolicy = EncodePolicy {
        allow_nondeterministic: true,
        allow_privileged: true,
    };
    fn x(n: u8) -> XReg {
        XReg::new(n).unwrap()
    }
    fn enc(i: RvInst) -> u32 {
        i.encode(&ALL, &OPEN).expect("encodes")
    }

    /// Hand vectors from the ISA manual's encoding tables.
    #[test]
    fn reference_encodings() {
        assert_eq!(enc(RvInst::R(ROp::Add, x(10), x(11), x(12))), 0x00c5_8533);
        assert_eq!(enc(RvInst::I(IOp::Addi, x(1), x(0), 1)), 0x0010_0093);
        assert_eq!(enc(RvInst::I(IOp::Jalr, x(0), x(1), 0)), 0x0000_8067); // ret
        assert_eq!(enc(RvInst::Load(LoadOp::Ld, x(10), x(2), 8)), 0x0081_3503);
        assert_eq!(enc(RvInst::Store(StoreOp::Sd, x(1), x(2), 8)), 0x0011_3423);
        assert_eq!(
            enc(RvInst::Branch(BranchOp::Beq, x(10), x(11), 8)),
            0x00b5_0463
        );
        assert_eq!(enc(RvInst::Lui(x(10), 0x12345)), 0x1234_5537);
        assert_eq!(enc(RvInst::Jal(x(0), 0)), 0x0000_006f);
        assert_eq!(enc(RvInst::Unary(UOp::Clz, x(10), x(11))), 0x6005_9513);
        assert_eq!(enc(RvInst::Sys(SysOp::Ecall, x(0))), 0x0000_0073);
    }

    fn cases() -> Vec<RvInst> {
        let mut v = Vec::new();
        let regs = [(1, 2, 3), (31, 0, 17), (10, 11, 12)];
        for &(d, a, b) in &regs {
            v.extend(ROp::ALL.iter().map(|&op| RvInst::R(op, x(d), x(a), x(b))));
            v.extend(UOp::ALL.iter().map(|&op| RvInst::Unary(op, x(d), x(a))));
            for imm in [0, 1, -1, 2047, -2048, 0x555] {
                v.extend(IOp::ALL.iter().map(|&op| RvInst::I(op, x(d), x(a), imm)));
                v.extend(
                    LoadOp::ALL
                        .iter()
                        .map(|&op| RvInst::Load(op, x(d), x(a), imm)),
                );
                v.extend(
                    StoreOp::ALL
                        .iter()
                        .map(|&op| RvInst::Store(op, x(b), x(a), imm)),
                );
            }
            for &op in ShOp::ALL {
                for n in [0, 1, 17, (1 << op.shamt_bits()) - 1] {
                    v.push(RvInst::Shift(op, x(d), x(a), n));
                }
            }
            for off in [0, 2, -2, 4094, -4096, 0x7fe, 0x800] {
                v.extend(
                    BranchOp::ALL
                        .iter()
                        .map(|&op| RvInst::Branch(op, x(a), x(b), off)),
                );
            }
            for imm in [0, 1, 0xfffff, 0x80000] {
                v.extend([RvInst::Lui(x(d), imm), RvInst::Auipc(x(d), imm)]);
            }
            for off in [0, 2, -2, (1 << 20) - 2, -(1 << 20), 0x800, 0x1000] {
                v.push(RvInst::Jal(x(d), off));
            }
            v.extend(SysOp::ALL.iter().map(|&op| RvInst::Sys(op, x(d))));
        }
        v
    }

    /// Field positions from riscv-opcodes `arg_lut.csv`.
    fn field(w: u32, hi: u32, lo: u32) -> u32 {
        (w >> lo) & ((1u64 << (hi - lo + 1)) - 1) as u32
    }
    fn sext(v: u32, bits: u32) -> i64 {
        ((v as i64) << (64 - bits)) >> (64 - bits)
    }

    /// Independent oracle: every encoded word matches the riscv-opcodes
    /// match/mask row of its mnemonic, and every operand field decodes back.
    #[test]
    fn riscv_opcodes_oracle() {
        let table: HashMap<&str, (Vec<&str>, u32, u32)> =
            include_str!("../../../docs/isa/catalog/riscv64_opcodes.tsv")
                .lines()
                .filter(|l| !l.starts_with('#'))
                .map(|l| {
                    let c: Vec<&str> = l.split('\t').collect();
                    let h = |s: &str| u32::from_str_radix(&s[2..], 16).unwrap();
                    (
                        c[1],
                        (
                            c[2].split(' ').filter(|s| !s.is_empty()).collect(),
                            h(c[3]),
                            h(c[4]),
                        ),
                    )
                })
                .collect();
        let mut checked = 0;
        for inst in cases() {
            let w = enc(inst);
            let mn = inst.mnemonic();
            let (ops, mat, mask) = table
                .get(mn)
                .unwrap_or_else(|| panic!("{mn} not in riscv-opcodes"));
            assert_eq!(w & mask, *mat, "{inst:?} = {w:#010x} vs riscv-opcodes {mn}");
            let mut got: HashMap<&str, i64> = HashMap::new();
            for &o in ops {
                let v = match o {
                    "rd" => field(w, 11, 7) as i64,
                    "rs1" => field(w, 19, 15) as i64,
                    "rs2" => field(w, 24, 20) as i64,
                    "imm12" => sext(field(w, 31, 20), 12),
                    "imm20" => field(w, 31, 12) as i64,
                    "shamtd" => field(w, 25, 20) as i64,
                    "shamtw" => field(w, 24, 20) as i64,
                    "imm12hi" | "imm12lo" => sext((field(w, 31, 25) << 5) | field(w, 11, 7), 12),
                    "bimm12hi" | "bimm12lo" => sext(
                        (field(w, 31, 31) << 12)
                            | (field(w, 7, 7) << 11)
                            | (field(w, 30, 25) << 5)
                            | (field(w, 11, 8) << 1),
                        13,
                    ),
                    "jimm20" => sext(
                        (field(w, 31, 31) << 20)
                            | (field(w, 19, 12) << 12)
                            | (field(w, 20, 20) << 11)
                            | (field(w, 30, 21) << 1),
                        21,
                    ),
                    other => panic!("{mn}: unhandled operand field {other}"),
                };
                got.insert(o, v);
            }
            let want: Vec<(&str, i64)> = match inst {
                RvInst::R(_, d, a, b) => vec![
                    ("rd", d.num().into()),
                    ("rs1", a.num().into()),
                    ("rs2", b.num().into()),
                ],
                RvInst::I(_, d, a, i) | RvInst::Load(_, d, a, i) => {
                    vec![
                        ("rd", d.num().into()),
                        ("rs1", a.num().into()),
                        ("imm12", i.into()),
                    ]
                }
                RvInst::Shift(op, d, a, n) => vec![
                    ("rd", d.num().into()),
                    ("rs1", a.num().into()),
                    (
                        if op.shamt_bits() == 6 {
                            "shamtd"
                        } else {
                            "shamtw"
                        },
                        n.into(),
                    ),
                ],
                RvInst::Unary(_, d, a) => vec![("rd", d.num().into()), ("rs1", a.num().into())],
                RvInst::Store(_, s, a, i) => vec![
                    ("rs2", s.num().into()),
                    ("rs1", a.num().into()),
                    ("imm12hi", i.into()),
                ],
                RvInst::Branch(_, a, b, o) => vec![
                    ("rs1", a.num().into()),
                    ("rs2", b.num().into()),
                    ("bimm12hi", o.into()),
                ],
                RvInst::Lui(d, i) | RvInst::Auipc(d, i) => {
                    vec![("rd", d.num().into()), ("imm20", i.into())]
                }
                RvInst::Jal(d, o) => vec![("rd", d.num().into()), ("jimm20", o.into())],
                RvInst::Sys(SysOp::Rdcycle | SysOp::Rdtime | SysOp::Rdinstret, d) => {
                    vec![("rd", d.num().into())]
                }
                RvInst::Sys(..) => vec![],
            };
            for (k, v) in want {
                assert_eq!(got.get(k), Some(&v), "{inst:?}: field {k} of {w:#010x}");
            }
            checked += 1;
        }
        assert!(checked > 600, "only {checked} cases");
    }

    #[test]
    fn validation_refuses_instead_of_truncating() {
        let base = Rv64Target::BASELINE;
        let p = EncodePolicy::default();
        assert_eq!(
            RvInst::R(ROp::Mul, x(1), x(2), x(3)).encode(&base, &p),
            Err(RvError::MissingExtension(RvExt::M))
        );
        assert_eq!(
            RvInst::Unary(UOp::Cpop, x(1), x(2)).encode(&base, &p),
            Err(RvError::MissingExtension(RvExt::Zbb))
        );
        assert_eq!(
            RvInst::Sys(SysOp::Wfi, x(0)).encode(&ALL, &p),
            Err(RvError::Privileged("wfi"))
        );
        assert_eq!(
            RvInst::Sys(SysOp::Ecall, x(0)).encode(&ALL, &p),
            Err(RvError::Privileged("ecall"))
        );
        assert_eq!(
            RvInst::Sys(SysOp::Rdcycle, x(5)).encode(&ALL, &p),
            Err(RvError::Nondeterministic("rdcycle"))
        );
        assert!(matches!(
            RvInst::I(IOp::Addi, x(1), x(1), 2048).encode(&ALL, &p),
            Err(RvError::ImmediateOutOfRange { .. })
        ));
        assert!(matches!(
            RvInst::Shift(ShOp::Slliw, x(1), x(1), 32).encode(&ALL, &p),
            Err(RvError::ImmediateOutOfRange { .. })
        ));
        assert!(RvInst::Shift(ShOp::Slli, x(1), x(1), 63)
            .encode(&ALL, &p)
            .is_ok());
        assert_eq!(
            RvInst::Branch(BranchOp::Beq, x(1), x(2), 3).encode(&ALL, &p),
            Err(RvError::Misaligned(3))
        );
        assert!(matches!(
            RvInst::Jal(x(1), 1 << 20).encode(&ALL, &p),
            Err(RvError::ImmediateOutOfRange { .. })
        ));
        assert!(XReg::new(32).is_none());
        let t = Rv64Target::from_features(&["m", "zbb", "bogus"]);
        assert!(t.m && t.zbb && !t.zba && !t.zbs);
        assert!(RvInst::Load(LoadOp::Ld, x(1), x(2), 0).reads_memory());
        assert!(RvInst::Store(StoreOp::Sd, x(1), x(2), 0).writes_memory());
    }

    /// Coverage against the imported table for the modeled extensions.
    #[test]
    fn coverage_of_modeled_extensions() {
        let modeled: std::collections::BTreeSet<&str> =
            cases().iter().map(|i| i.mnemonic()).collect();
        let exts = [
            "rv_i", "rv64_i", "rv_m", "rv64_m", "rv_zba", "rv64_zba", "rv_zbb", "rv64_zbb",
            "rv_zbs", "rv64_zbs",
        ];
        let missing: Vec<&str> = include_str!("../../../docs/isa/catalog/riscv64_opcodes.tsv")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c[5] == "base" && exts.contains(&c[0]) && !modeled.contains(c[1])).then_some(c[1])
            })
            .collect();
        // Only FENCE/FENCE.TSO/PAUSE (memory-ordering, not yet modeled) may remain.
        assert!(
            missing.iter().all(|m| ["fence", "fence.tso"].contains(m)),
            "unmodeled: {missing:?}"
        );
    }
}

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
    fn low3(self) -> u8 {
        self as u8 & 7
    }
    fn ext(self) -> bool {
        self as u8 >= 8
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
}

/// Typed instruction forms of this slice. Register-register and
/// register-immediate only (no memory operands yet).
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
            reads_memory: matches!(self, X86Inst::Ret),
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
            out.push(0xC1);
            out.push(0xC0 | (ext << 3) | reg.low3());
            out.push(count);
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

    #[cfg(all(feature = "std", target_arch = "x86_64"))]
    #[test]
    fn host_detection_only_reports_and_never_executes() {
        let host = X86Target::detect_host();
        let result = X86Inst::Popcnt(Rax, Rbx).encode(&host, &EncodePolicy::default());
        assert_eq!(result.is_ok(), host.popcnt);
    }
}

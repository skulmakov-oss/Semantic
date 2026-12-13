//! SPQ-1H H7 (WP-P1-01 / OD-02 Design A): 64-bit `CapabilityBits(u64)` registry
//! qualification without wire-format changes or speculative capability allocation.

use sm_emit::{compile_program_to_semcode_with_options, CompileProfile, OptLevel};
use sm_format::semcode_format::{
    header_spec_from_magic, supported_headers, CapabilityBits, CAP_ARGS_READ, CAP_BYTES_ENDIAN,
    CAP_BYTES_VALUES, CAP_CLOCK_READ, CAP_CLOSURE_VALUES, CAP_DEBUG_SYMBOLS, CAP_EVENT_POST,
    CAP_F64_MATH, CAP_FS_READ, CAP_FS_WRITE, CAP_FX_MATH, CAP_FX_VALUES, CAP_GATE_SURFACE,
    CAP_MAP_OBSERVATION, CAP_MAP_VALUES, CAP_OWNERSHIP_ADT_BORROW_PATHS, CAP_OWNERSHIP_FIELD_PATHS,
    CAP_OWNERSHIP_PATHS, CAP_OWNERSHIP_SEQUENCE_PATHS, CAP_PATH_INSPECT, CAP_PRNG,
    CAP_SEQUENCE_ITERATION, CAP_SEQUENCE_VALUES, CAP_STATE_QUERY, CAP_STATE_UPDATE,
    CAP_STDERR_WRITE, CAP_STDIN_READ_TEXT, CAP_STDOUT, CAP_STDOUT_WRITE, CAP_STRUCTURAL_MAP_KEYS,
    CAP_TEXT_VALUES, CAP_TIME_DURATION, HEADER_V0, HEADER_V28, HEADER_V29, HEADER_V30, HEADER_V31,
};
use sm_verify::verify_semcode_token;
use sm_vm::run_verified_entry_semcode_collecting_hello_observations;

#[test]
fn all_32_frozen_capability_bits_preserve_exact_positions_and_header_v0_to_v28() {
    let frozen: &[(u32, u64)] = &[
        (0, CAP_DEBUG_SYMBOLS),
        (1, CAP_F64_MATH),
        (2, CAP_GATE_SURFACE),
        (3, CAP_FX_VALUES),
        (4, CAP_FX_MATH),
        (5, CAP_STATE_QUERY),
        (6, CAP_STATE_UPDATE),
        (7, CAP_EVENT_POST),
        (8, CAP_CLOCK_READ),
        (9, CAP_TEXT_VALUES),
        (10, CAP_SEQUENCE_VALUES),
        (11, CAP_CLOSURE_VALUES),
        (12, CAP_OWNERSHIP_PATHS),
        (13, CAP_OWNERSHIP_FIELD_PATHS),
        (14, CAP_SEQUENCE_ITERATION),
        (15, CAP_MAP_VALUES),
        (16, CAP_PRNG),
        (17, CAP_STDOUT),
        (18, CAP_ARGS_READ),
        (19, CAP_STDIN_READ_TEXT),
        (20, CAP_STDOUT_WRITE),
        (21, CAP_STDERR_WRITE),
        (22, CAP_PATH_INSPECT),
        (23, CAP_FS_READ),
        (24, CAP_FS_WRITE),
        (25, CAP_TIME_DURATION),
        (26, CAP_OWNERSHIP_SEQUENCE_PATHS),
        (27, CAP_OWNERSHIP_ADT_BORROW_PATHS),
        (28, CAP_BYTES_VALUES),
        (29, CAP_BYTES_ENDIAN),
        (30, CAP_MAP_OBSERVATION),
        (31, CAP_STRUCTURAL_MAP_KEYS),
    ];

    let mut all_32 = CapabilityBits::EMPTY;
    for &(bit, raw_cap) in frozen {
        let cap = CapabilityBits::from_bits(raw_cap);
        assert_eq!(raw_cap, 1u64 << bit, "bit {bit} shifted unexpectedly");
        assert_eq!(cap.bits(), 1u64 << bit);
        assert_eq!(CapabilityBits::from_bit(bit), Some(cap));
        assert!(!all_32.intersects(cap), "duplicate capability bit {bit}");
        all_32 |= cap;
    }
    assert_eq!(all_32.bits(), u64::from(u32::MAX));

    // SEMCODE0..SEMCOD28 keep exactly the low 32 bits. SEP-W2 appends
    // SEMCOD29 (rev30: bits 32, 33) and SEMCOD30 (rev31: bits 34, 35); those
    // are the only headers allowed to claim bits in 32..=63. SEP-W4 appends
    // SEMCOD31 (rev32: bit 36).
    let headers = supported_headers();
    assert_eq!(headers.len(), 32);
    assert_eq!(headers[31], HEADER_V31);
    assert_eq!(HEADER_V31.capabilities >> 32, 0b11111);
    assert_eq!(HEADER_V31.capabilities & u64::from(u32::MAX), all_32.bits());
    assert_eq!(headers[0], HEADER_V0);
    assert_eq!(headers[28], HEADER_V28);
    assert_eq!(headers[29], HEADER_V29);
    assert_eq!(headers[30], HEADER_V30);
    assert_eq!(HEADER_V28.capability_bits(), all_32);
    assert_eq!(HEADER_V28.capabilities, all_32.bits());
    assert_eq!(HEADER_V29.capabilities >> 32, 0b11);
    assert_eq!(HEADER_V30.capabilities >> 32, 0b1111);
    assert_eq!(HEADER_V29.capabilities & u64::from(u32::MAX), all_32.bits());
    assert_eq!(HEADER_V30.capabilities & u64::from(u32::MAX), all_32.bits());
    for h in &headers[..29] {
        assert_eq!(
            h.capability_bits().bits() >> 32,
            0,
            "no existing header may allocate speculative high capability bits: {:?}",
            h.magic
        );
    }
}

#[test]
fn synthetic_high_bits_32_through_63_work_without_narrowing_or_truncation() {
    let bit32 = CapabilityBits::from_bit(32).expect("bit 32 valid");
    let bit48 = CapabilityBits::from_bit(48).expect("bit 48 valid");
    let bit63 = CapabilityBits::from_bit(63).expect("bit 63 valid");
    assert_eq!(CapabilityBits::from_bit(64), None);
    assert_eq!(CapabilityBits::from_bit(127), None);

    assert_eq!(bit32.bits(), 1u64 << 32);
    assert_eq!(bit63.bits(), 1u64 << 63);
    assert_ne!(bit32, CapabilityBits::EMPTY);
    assert_ne!(bit63, CapabilityBits::EMPTY);

    let combined = CapabilityBits::from_bits(CAP_DEBUG_SYMBOLS)
        | CapabilityBits::from_bits(CAP_STRUCTURAL_MAP_KEYS)
        | bit32
        | bit63;
    assert!(combined.contains(CapabilityBits::from_bits(CAP_DEBUG_SYMBOLS)));
    assert!(combined.contains(CapabilityBits::from_bits(CAP_STRUCTURAL_MAP_KEYS)));
    assert!(combined.contains(bit32));
    assert!(combined.contains(bit63));
    assert!(!combined.contains(bit48));
    assert!(combined.intersects(bit32 | bit48));
    assert!(!combined.intersects(bit48));

    let missing = (bit32 | bit48).difference(combined);
    assert_eq!(missing, bit48);
    assert!(!missing.is_empty());

    // Roundtrip conversions preserve full 64-bit precision without u32 narrowing.
    let raw: u64 = combined.into();
    assert_eq!(CapabilityBits::from(raw), combined);
    assert_eq!(raw >> 32, (1u64 << 0) | (1u64 << 31));

    // Formatting preserves all 64 bits without u32 truncation.
    assert_eq!(format!("{bit32:08x}"), "100000000");
    assert_eq!(format!("{bit63:016x}"), "8000000000000000");
    assert_eq!(format!("{bit63}"), "0x8000000000000000");
}

#[test]
fn unknown_header_magic_is_rejected_and_o0_o1_parity_preserved() {
    assert_eq!(header_spec_from_magic(b"SEMCOD29"), Some(HEADER_V29));
    assert_eq!(header_spec_from_magic(b"SEMCOD30"), Some(HEADER_V30));
    assert_eq!(header_spec_from_magic(b"SEMCOD31"), Some(HEADER_V31));
    assert_eq!(header_spec_from_magic(b"SEMCOD32"), None);
    assert_eq!(header_spec_from_magic(b"SEMCOD99"), None);
    assert_eq!(header_spec_from_magic(b"NOTSEMC!"), None);

    let src = r#"
record Key { id: text, tag: i32 }
fn main() {
    let mut m: Map(Key, i32) = map_empty();
    let k = Key { id: "alpha", tag: 7 };
    m = map_set(m, k, 42);
    print(to_text(map_len(m)));
    print(to_text(map_get(m, Key { id: "alpha", tag: 7 }, 0)));
}
"#;
    let o0 = compile_program_to_semcode_with_options(src, CompileProfile::Auto, OptLevel::O0)
        .expect("O0 compile");
    let o1 = compile_program_to_semcode_with_options(src, CompileProfile::Auto, OptLevel::O1)
        .expect("O1 compile");
    assert_eq!(&o0[..8], b"SEMCOD28");
    assert_eq!(&o1[..8], b"SEMCOD28");

    let tok0 = verify_semcode_token(&o0).expect("verify O0");
    let t0 = tok0.require_entry("main").expect("entry O0");
    let tok1 = verify_semcode_token(&o1).expect("verify O1");
    let t1 = tok1.require_entry("main").expect("entry O1");

    let obs0 = run_verified_entry_semcode_collecting_hello_observations(&t0).expect("run O0");
    let obs1 = run_verified_entry_semcode_collecting_hello_observations(&t1).expect("run O1");
    assert_eq!(obs0, obs1);
    assert_eq!(obs0.len(), 2);

    // Mutating magic to an unknown header fails verification closed.
    let mut malformed = o0.clone();
    // (SEMCOD29/30 are valid supersets since SEP-W2, SEMCOD31 since SEP-W4;
    // SEMCOD32 is unknown.)
    malformed[..8].copy_from_slice(b"SEMCOD32");
    assert!(verify_semcode_token(&malformed).is_err());
}

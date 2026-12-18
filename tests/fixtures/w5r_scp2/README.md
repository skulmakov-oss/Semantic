Fixtures for tests/w5r_scp2.rs. A01_* and P06* are unmodified copies of the SAPA-DAIX original witnesses (results/probes/A01, results/probes/inventory).
w5s_abs_adversarial.sm (SEP-W5S, RO-07-1) is new: soundness fixtures for the sym-abs abstraction (every bad_* function can fail; ok_* cannot).
w5s_enum_elision.sm (SEP-W5S, RO-07-5) is new: eval-enum elision is authorized only for code free of hidden state (noisy_pick reads the PRNG).
w5s_nonlinear.sm (SEP-W5S, RO-07-3) is new: non-linear 32-bit laws (law_* hold, bad_* are false); law_safe_div is the S8 stage-A witness.
w5s_wide.sm (SEP-W5S, RO-07-4) is new: wide integers, fx, f64 and closure parameters.

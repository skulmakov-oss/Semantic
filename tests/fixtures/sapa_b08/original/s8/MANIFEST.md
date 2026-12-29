# S8 manifest — SEP_W5_RESIDUAL_20261213_EVIDENCE

- Workspace: D:/Semantic_Research/SEP_EVOLUTION_W1_20261212, branch evo-w5r/residual, final HEAD 1f47c91b91fe43cacad7f1f0540e491c00899248.
- Base: S7 (SEP_COLD_SHOWER_W5_20261213_EVIDENCE, HEAD 5ea469c1), unmodified.
- Directories: audit/ (S7 residual audit), gap07/, gap09/, gap04/ (meas, micro, micro2, calibration, differential, witnesses), probes/, harness/ (remeasure copy + archive), runs/ (all step logs, final q_final and failed attempts).
- Release smc sha256: 25156a82af2c2d9cccb0e6069aeb4108005ba4f24c08e76e01de6c2b17657025.
- Seal: SHA256SUMS covers every file in this root except itself.

## Commits (12)
- 1f47c91 SEP-W5R: public API snapshot for the staged evaluator hook; rename to StagedValue
- 1dcc1ec SEP-W5R: fix regressions found by the integrated Q matrix
- 7519618 Cargo.lock: record sm-ir's sm-vm/sm-runtime-core dependencies (GAP-09 R9.4)
- 3a1e36f GAP-04: O1 available-value elimination, calibrated-v3 scalar Map charge, qualified witnesses
- 88cdf99 GAP-09 R9.6: runtime reflection over admitted types (derive(Reflect))
- c16519f GAP-09 R9.7: record-shaped schemas are nominal record types
- a0a94cc GAP-09 R9.3: macro_rules! with ordered arms, fragments, repetitions, hygiene and item macros
- 02d30a1 GAP-09 R9.1/R9.2: user-defined derives as typed, pure, bounded transformers
- d64a933 GAP-09 R9.4/R9.5: staged consts (text, aggregates) evaluated in the VM at compile time; consts in contracts
- 87a8405 GAP-07 stage C: proof-authorized assert elision (semantic.assert-elision/1); generic carriers in sym-sat
- ab835f4 GAP-07 stage B: sym-sat method for scp-2 (bit-precise symbolic execution with RUP-checked proofs)
- e369fe8 GAP-07 stage A: artifact-bound contract calculus scp-2

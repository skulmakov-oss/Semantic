# Issue #2120 regression fixtures

* `sec02q_qg04.sm`, `sec02q_qg12.sm`: the original, unchunked generated Semantic programs for SEC-02Q stress graphs QG04 and QG12 (SEC-02 frozen solver template plus literal graph data), byte-for-byte as archived in the SEC-02Q CLAUDE handoff. Before #2120 they passed `smc check` and `smc compile`, but `smc verify` rejected the artifact (`InvalidRegisterReference`: r4678 > 4096 in the generated `graph_279`/`graph_287` literal function).
  * sha256 `5e8bc9283f196d8895ab12efd593549db84a3798b11739f83d97c96e6bb19e4a` / `acb5cb8f1c224a3f0ddd4257bfcae3b03f02f1194bdb322c731bc74bd432fec2`.
* `sec02q_qg04.expected.txt`, `sec02q_qg12.expected.txt`: the stdout of the same frozen solver for the same graphs, produced through a different, independently versioned route. That route split the literal data across several generated functions, so it never exceeded the register budget. Its outputs matched the frozen Rust candidate on all 304 SEC-02Q records.
  * sha256 `0e19131c037f2b38cf18454f407c3eaf8474784c9827e1143975b66291e40ad0` / `d84f994b23555ebcb80a0cf049765795e2dc0499a612cfcb1242bc00bac5563c`.
* The program takes one application argument, the batch label (`Q04` / `Q12`), which it echoes first.

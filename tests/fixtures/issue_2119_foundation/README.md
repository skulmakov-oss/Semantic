# #2119 Foundation Library candidate

The source modules implement the `semantic.foundation.collections/0.1` candidate. `programs/foundation_demo.sm` is a normal executable import consumer. It demonstrates exact typed identity, native quad state, two-plane provenance, immutable Sequence replacement, scalar and text-key Maps, and canonical output. The integrated Rust tests exercise the stored-artifact route. The qualification driver freezes the larger vectors and compares guest output with independent references.

[Candidate API specification](LIBRARY_API_SPEC.md)

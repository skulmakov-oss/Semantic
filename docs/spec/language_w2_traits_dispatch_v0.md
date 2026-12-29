# SEP-W2 static trait-method dispatch (candidate)

`method(receiver, args...)` where no function or builtin named `method` exists and some
impl defines it:

- concrete receiver (record or enum): `sm_front::resolve_trait_method` picks the single
  impl for the receiver's nominal type and the call lowers to a direct `CALL` of
  `__impl::Trait::Type::method` (the impl method functions were already emitted). No
  impl for the receiver type, or several (two traits defining the same method name
  for one type), is a compile error;
- receiver typed by a type parameter `T` with bound `T: Trait`: checked against the
  trait signature (`Self` = `T`); generic instances are monomorphized, so lowering sees a
  concrete receiver and takes the direct path;
- user functions and builtins keep priority (no previously accepted program changes
  meaning); arguments are positional, receiver first.

Not yet: default method bodies, trait objects/dynamic dispatch, associated types, generic
impls. No SemCode change. Method-call syntax `x.m(..)` is admitted since SEP-W3 and reaches
these impl methods; see "Method calls" in `language_w3_control_v0.md`.

//! Every registered function pays for work that grows with its input
//! (SEC-1, SEC-15, review C3). One case per row of `FUNCS` and
//! `PIPE_FUNCS`, with a probe for each argument position: a call with `@`
//! in that argument, made once per element of
//! `[$p, $p, …]`, with `@` a large shared parameter (one allocation, read
//! a thousand times, never a foldable constant), under a small step
//! budget. Each probe must stop at a typed limit. A function registered
//! without a case for every argument position fails
//! `every_function_has_a_cost_case_for_every_argument`: give it a
//! probe, or a `Constant` saying why its work does not grow.

mod elem;
mod probes;
mod table;

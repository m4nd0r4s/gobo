//! The Gobo debugger: the Debug Adapter Protocol over the VM's hooks (L4b).
//!
//! * [`session`]: the protocol, transport-free (`Session::handle` turns a request into
//!   responses and events over a `Vm`): breakpoints (line, conditional, hit counts, log points),
//!   stepping, pause, **every coroutine task as a thread with its own stack**, scopes and
//!   variables, exception breakpoints on traps, `evaluate` for watch, hover and the REPL;
//! * [`eval`]: evaluation of Gobo in the context of a frame, under fuel, with a capability
//!   [`eval::Tier`]; the host plugs its world in through [`eval::Evaluator`];
//! * [`bridge`]: the VM side (the `DebugHook` that freezes the game thread and serves requests
//!   while stopped, the poll that serves them between frames) and the TCP transport.
//!
//! Nothing here depends on Bevy: `bevy_gobo` supplies the `Evaluator` and opens the port.
#![forbid(unsafe_code)]

pub mod bridge;
pub mod eval;
pub mod session;
pub mod standalone;

pub use bridge::{Bridge, DapLogSink, Shared, Transport, attach, channel_pair, listen, poll};
pub use eval::{Ctx, EvalScope, Evaluator, ProgramEvaluator, Tier};
pub use session::Session;

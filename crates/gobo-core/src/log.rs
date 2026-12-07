//! Logging (L4c): `print(message)` and `log::trace|debug|info|warn|error(message)`.
//!
//! The builtins are declared by [`BUILTIN_INTERFACE`], a `.goboi` text every compile sees (so the
//! checker, the type checker's hover text and the language server get them like any host module,
//! docs included). The compiler does **not** emit a host call for them: it emits two ops,
//! `LogGate` and `Log`, so the VM owns the sink and a script that runs without any host (`gobo
//! run`, `gobo test`, the debugger) logs just the same.
//!
//! ```text
//!   LogGate level, +skip    jump over the next instructions when `level` is below the VM's minimum
//!   <evaluate the message>  the interpolation: skipped, so a filtered `log::debug("x={x}")` formats nothing
//!   Log     msg, kind       build a [`LogRecord`] and hand it to the sink
//! ```
//!
//! A filtered call costs one compare and one jump; the message expression (including any call
//! inside the interpolation) is not run. `print` has no gate: it is not filtered.
//!
//! The embedder chooses where records go with [`crate::vm::Vm::set_log_sink`] and what level gets
//! through with [`crate::vm::Vm::set_log_level`]. [`TerminalSink`] is the default.
use std::io::Write;
use std::sync::{Arc, Mutex};

/// The severity of a record. `Off` is only a filter value (nothing is logged at it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum LogLevel {
    Trace = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
    /// As a minimum: let nothing through (`print` still prints).
    Off = 5,
}

impl LogLevel {
    pub fn name(self) -> &'static str {
        match self {
            LogLevel::Trace => "trace",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
            LogLevel::Off => "off",
        }
    }
    pub fn parse(s: &str) -> Option<LogLevel> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "trace" => LogLevel::Trace,
            "debug" => LogLevel::Debug,
            "info" => LogLevel::Info,
            "warn" | "warning" => LogLevel::Warn,
            "error" => LogLevel::Error,
            "off" | "none" => LogLevel::Off,
            _ => return None,
        })
    }
    pub fn from_u8(b: u8) -> LogLevel {
        match b {
            0 => LogLevel::Trace,
            1 => LogLevel::Debug,
            2 => LogLevel::Info,
            3 => LogLevel::Warn,
            4 => LogLevel::Error,
            _ => LogLevel::Off,
        }
    }
    /// `warn` and `error` are the ones that belong on a standard-error stream.
    pub fn is_severe(self) -> bool {
        matches!(self, LogLevel::Warn | LogLevel::Error)
    }
}

/// The `Log` op's `b` operand for `print` (the levels are 0 to 4).
pub const KIND_PRINT: u8 = 5;

/// One call of `print` or `log::*`.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRecord {
    /// `Info` for `print`, which is told apart by [`LogRecord::print`].
    pub level: LogLevel,
    /// The record is a `print`: not filtered, shown as plain text.
    pub print: bool,
    /// The message the script built.
    pub message: String,
    /// The script file the call is in (the name the embedder gave with `Vm::set_source`; empty if
    /// it gave none).
    pub file: Arc<str>,
    /// 1-based line and column of the call in `file` (0 when the VM has no source text).
    pub line: u32,
    pub column: u32,
    /// The function that ran: `brain_think`, `Shade.run` (a behaviour's hook), `Door::open`.
    pub function: String,
    /// The coroutine task that ran the call (its slot), when it ran in one.
    pub task: Option<u32>,
}

impl LogRecord {
    /// `[info brain.gobo:17] message`; a `print` is the bare message.
    pub fn format(&self) -> String {
        if self.print {
            return self.message.clone();
        }
        format!(
            "[{} {}] {}",
            self.level.name(),
            self.location(),
            self.message
        )
    }
    /// `brain.gobo:17`, or `line 17` without a file name, or the empty string.
    pub fn location(&self) -> String {
        match (self.file.is_empty(), self.line) {
            (false, 0) => self.file.to_string(),
            (false, l) => format!("{}:{l}", self.file),
            (true, 0) => String::new(),
            (true, l) => format!("line {l}"),
        }
    }
}

/// Where records go. Called on the thread that runs the script, inside the call: keep it short
/// (push to a buffer, write a line); it must not call back into the VM.
pub trait LogSink: Send {
    fn record(&mut self, rec: &LogRecord);
}

/// The terminal: `print` goes to **stdout** as the bare message, `log::*` goes to **stderr** as
/// `[level file:line] message`, so a script's own output stays clean in a pipe.
#[derive(Default)]
pub struct TerminalSink;

impl LogSink for TerminalSink {
    fn record(&mut self, rec: &LogRecord) {
        if rec.print {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{}", rec.message);
        } else {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "{}", rec.format());
        }
    }
}

/// A sink that drops everything.
pub struct NullSink;
impl LogSink for NullSink {
    fn record(&mut self, _: &LogRecord) {}
}

/// A sink that appends to a shared buffer: keep a clone, give the other to the VM, `take()` what
/// the scripts logged (tests, `gobo test`'s capture, an editor's console).
#[derive(Clone, Default)]
pub struct LogBuffer(Arc<Mutex<Vec<LogRecord>>>);

impl LogBuffer {
    pub fn new() -> LogBuffer {
        LogBuffer::default()
    }
    /// Everything logged since the last `take`.
    pub fn take(&self) -> Vec<LogRecord> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
    pub fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
impl LogSink for LogBuffer {
    fn record(&mut self, rec: &LogRecord) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(rec.clone());
    }
}

/// A closure as a sink.
pub struct FnSink<F: FnMut(&LogRecord) + Send>(pub F);
impl<F: FnMut(&LogRecord) + Send> LogSink for FnSink<F> {
    fn record(&mut self, rec: &LogRecord) {
        (self.0)(rec)
    }
}

/// Whether a host function is a builtin the compiler turns into ops (logging or `math`/`rand`): no host binds it.
pub fn is_builtin(host_name: &str) -> bool {
    builtin_kind(host_name).is_some() || crate::stdlib::builtin(host_name).is_some()
}

/// The names the compiler turns into `LogGate`/`Log`, and the kind byte of each.
pub fn builtin_kind(host_name: &str) -> Option<u8> {
    Some(match host_name {
        "print" => KIND_PRINT,
        "log::trace" => LogLevel::Trace as u8,
        "log::debug" => LogLevel::Debug as u8,
        "log::info" => LogLevel::Info as u8,
        "log::warn" => LogLevel::Warn as u8,
        "log::error" => LogLevel::Error as u8,
        _ => return None,
    })
}

/// The `.goboi` text of the builtins. Every compile sees it before the host's own interface.
pub const BUILTIN_INTERFACE: &str = r#"
/// Print a line of text to the host's standard output. Not filtered by level: use it for a
/// script's own output and `log::*` for diagnostics. Format with interpolation: `print("hp={hp}")`.
fn print(message: string)
module log
/// Log at the finest level (`trace`), for step-by-step detail. Hidden unless the host asks for it. The message is not even built when the level is filtered out, so a costly interpolation is free in a release run: `log::trace("path={path}")`.
fn trace(message: string)
/// Log at `debug` level, for what a developer wants while working on a script. Hidden by default.
fn debug(message: string)
/// Log at `info` level, the default level: what happened. The record carries the file and line of the call: `log::info("picked up {n} coins")`.
fn info(message: string)
/// Log at `warn` level: something is off but the script goes on.
fn warn(message: string)
/// Log at `error` level: something failed. (It does not stop the script: `fail(message)` does.)
fn error(message: string)
"#;

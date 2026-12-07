//! Where a script's `print` and `log::*` go in a Bevy app (L4c).
//!
//! Every VM the runtime builds gets a [`RouterSink`] over one shared [`LogRouter`]; the router does
//! up to three things with a record:
//!
//! * **forward to `tracing`** (on by default): the record becomes a Bevy log event with the target
//!   `gobo` (`gobo::print` for `print`), the level of the call, the message as the event's message
//!   and the place as fields: `INFO gobo: picked up 3 script=scripts.gobo:17 function=Coin.on_touch`.
//!   `RUST_LOG=gobo=debug` turns debug on, `RUST_LOG=gobo=off` silences scripts, and a Bevy
//!   `LogPlugin` filter applies like for any other target;
//! * **capture** into a buffer, if asked (`GoboRuntime::capture_log`): tests and tools read it with
//!   `take_log` / `take_log_records`;
//! * **tap**: one more sink, which the debugger uses to send the records to the editor's Debug
//!   Console while it is attached.
//!
//! The VM's level gate follows what the `tracing` subscriber enables for the target `gobo` (asked
//! when a script is loaded), so a `log::debug("..")` that no subscriber wants does not even build
//! its message.
use bevy::log::{debug, error, info, trace, warn};
use gobo_core::log::{LogLevel, LogRecord, LogSink};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The shared destination of the records of every VM of a [`crate::GoboRuntime`].
#[derive(Default)]
pub struct LogRouter {
    /// Forward to `tracing` (default on).
    pub(crate) tracing: AtomicBool,
    pub(crate) capture: AtomicBool,
    buffer: Mutex<Vec<LogRecord>>,
    tap: Mutex<Option<Box<dyn LogSink>>>,
}

impl LogRouter {
    pub(crate) fn new() -> Arc<LogRouter> {
        let r = LogRouter::default();
        r.tracing.store(true, Ordering::Relaxed);
        Arc::new(r)
    }
    /// What was captured since the last call.
    pub(crate) fn take(&self) -> Vec<LogRecord> {
        std::mem::take(&mut *self.buffer.lock().unwrap_or_else(|e| e.into_inner()))
    }
    /// Send every record to `sink` too (the debugger's console); `None` removes it.
    pub(crate) fn set_tap(&self, sink: Option<Box<dyn LogSink>>) {
        *self.tap.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }
    pub(crate) fn has_tap(&self) -> bool {
        self.tap.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
}

/// The sink every VM of the runtime logs to.
pub(crate) struct RouterSink(pub Arc<LogRouter>);

impl LogSink for RouterSink {
    fn record(&mut self, rec: &LogRecord) {
        let r = &self.0;
        if r.tracing.load(Ordering::Relaxed) {
            emit(rec);
        }
        if r.capture.load(Ordering::Relaxed) {
            r.buffer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(rec.clone());
        }
        if let Some(t) = r.tap.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            t.record(rec);
        }
    }
}

/// One `tracing` event for the record.
fn emit(rec: &LogRecord) {
    let script = rec.location();
    let function = rec.function.as_str();
    let message = rec.message.as_str();
    if rec.print {
        info!(target: "gobo::print", script = %script, function = %function, "{message}");
        return;
    }
    match rec.level {
        LogLevel::Trace => {
            trace!(target: "gobo", script = %script, function = %function, "{message}")
        }
        LogLevel::Debug => {
            debug!(target: "gobo", script = %script, function = %function, "{message}")
        }
        LogLevel::Info | LogLevel::Off => {
            info!(target: "gobo", script = %script, function = %function, "{message}")
        }
        LogLevel::Warn => {
            warn!(target: "gobo", script = %script, function = %function, "{message}")
        }
        LogLevel::Error => {
            error!(target: "gobo", script = %script, function = %function, "{message}")
        }
    }
}

/// The least severe level the current `tracing` subscriber wants for the target `gobo` (what
/// `RUST_LOG`, a `LogPlugin` filter or any other subscriber decide). With no subscriber, `Off`.
pub(crate) fn tracing_level() -> LogLevel {
    use bevy::log::tracing::{Level, enabled};
    if enabled!(target: "gobo", Level::TRACE) {
        LogLevel::Trace
    } else if enabled!(target: "gobo", Level::DEBUG) {
        LogLevel::Debug
    } else if enabled!(target: "gobo", Level::INFO) {
        LogLevel::Info
    } else if enabled!(target: "gobo", Level::WARN) {
        LogLevel::Warn
    } else if enabled!(target: "gobo", Level::ERROR) {
        LogLevel::Error
    } else {
        LogLevel::Off
    }
}

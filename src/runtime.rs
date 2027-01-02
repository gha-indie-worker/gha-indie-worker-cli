#![forbid(unsafe_code)]

use std::io;
use std::sync::OnceLock;

use ores_clis_core::{
    paint, top_level_io, CliPolicy, ColorRole, EmitDisposition, EnvironmentHints, LogLevel,
    ProtocolEmitter, RuntimePolicy, StreamRole, TerminalState,
};

use crate::error::CliError;

static RUNTIME: OnceLock<RuntimePolicy> = OnceLock::new();

pub fn install(runtime: RuntimePolicy) {
    let _ = RUNTIME.set(runtime);
}

#[must_use]
pub fn current() -> RuntimePolicy {
    RUNTIME.get().copied().unwrap_or_else(|| {
        CliPolicy::default().resolve(TerminalState::detect(), EnvironmentHints::detect())
    })
}

pub fn emit_human(value: &str) -> Result<(), CliError> {
    let runtime = current();
    let stdout = io::stdout();
    let line = paint(
        runtime.color_stdout(),
        ColorRole::Info,
        value.trim_end_matches('\n'),
    );
    finish_primary(
        ProtocolEmitter::new(stdout.lock(), StreamRole::Primary).emit_primary_human_line(&line),
    )
}

pub fn emit(json: bool, human: impl std::fmt::Display, machine: &str) -> Result<(), CliError> {
    if json {
        return emit_machine(machine);
    }
    let line = paint(current().color_stdout(), ColorRole::Success, human);
    finish_primary(
        ProtocolEmitter::new(io::stdout().lock(), StreamRole::Primary)
            .emit_primary_human_line(&line),
    )
}

pub(crate) fn emit_machine(machine: &str) -> Result<(), CliError> {
    finish_primary(
        ProtocolEmitter::new(io::stdout().lock(), StreamRole::Primary)
            .emit_primary_machine_record(machine),
    )
}

fn finish_primary(write: io::Result<()>) -> Result<(), CliError> {
    match top_level_io(write)
        .map_err(|error| CliError::Command(format!("output failed: {error}")))?
    {
        EmitDisposition::Written | EmitDisposition::ConsumerClosed => Ok(()),
    }
}

pub fn emit_error(message: impl std::fmt::Display) {
    let runtime = current();
    if !runtime.allows_log(LogLevel::Error) {
        return;
    }
    emit_note(&paint(runtime.color_stderr(), ColorRole::Error, message));
}

pub(crate) fn emit_note(line: &str) {
    let stderr = io::stderr();
    let _ = top_level_io(
        ProtocolEmitter::new(stderr.lock(), StreamRole::Diagnostics).emit_diagnostic_line(line),
    );
}

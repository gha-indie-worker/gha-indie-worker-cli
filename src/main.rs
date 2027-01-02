#![forbid(unsafe_code)]

use std::path::Path;

use gha_indie_worker_cli::{args, commands, config, error::CliError, flags, runtime};
use ores_clis_core::{parse_shared_argv, EnvironmentHints, TerminalState};

fn main() {
    if ores_clis_core::self_update::self_update_requested() {
        ores_clis_core::self_update::run_self_update_cli(
            ores_clis_core::self_update::SelfUpdateConfig::new(
                "gha-indie-worker",
                "gha-indie-worker-cli",
                "ghaiw",
                env!("CARGO_PKG_VERSION"),
            ),
        );
    }

    if std::env::args()
        .nth(1)
        .is_some_and(|argument| matches!(argument.as_str(), "--version" | "-V"))
    {
        println!("ghaiw {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if let Err(err) = run() {
        runtime::emit_error(&err);
        std::process::exit(err.exit_code());
    }
}

fn run() -> Result<(), CliError> {
    let argv = std::env::args().collect::<Vec<_>>();
    let shared = parse_shared_argv(argv.iter().skip(1).cloned())
        .map_err(|error| CliError::Usage(error.to_string()))?;
    let resolved = shared
        .policy
        .resolve(TerminalState::detect(), EnvironmentHints::detect());
    runtime::install(resolved);

    let legacy_output_explicit = std::env::var_os("GHA_INDIE_WORKER_JSON").is_some()
        || shared
            .passthrough
            .iter()
            .any(|argument| argument.starts_with("--json="));

    if shared
        .passthrough
        .iter()
        .any(|argument| matches!(argument.as_str(), "-h" | "--help" | "help"))
    {
        return runtime::emit_human(args::help_text());
    }

    // Read this before `shared.passthrough` is moved out below.
    let output_was_explicit = shared.output_was_explicit();
    let program = argv.first().cloned().unwrap_or_else(|| "giw".into());
    let consumer_argv = std::iter::once(program).chain(shared.passthrough).collect();
    let (command, env) = flags::apply_cli_flags_from(
        consumer_argv,
        std::env::vars().collect(),
        Path::new(".cli-flags.toml"),
    )?;
    let cfg = config::Config::from_env_map(&env)?;
    let cfg = if output_was_explicit || !legacy_output_explicit {
        config::Config {
            json: resolved.json(),
            ..cfg
        }
    } else {
        cfg
    };
    commands::dispatch(&cfg, command)
}

//! Command-line entry point for `ds-skills`.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand};

use ds_skills::CONTRACT;
use ds_skills::evals;
use ds_skills::pyjson::{self, DumpOpts};
use ds_skills::review_task::{self, ReviewTaskArgs};

#[derive(Debug, Parser)]
#[command(
    name = "ds-skills",
    version,
    about = "Rust ports of the ds-* skill helpers"
)]
struct Cli {
    /// Print the implementation contract version and exit.
    #[arg(long)]
    contract: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Behaviour eval set of the ds-dev-protocol review and plan gates.
    Evals(EvalsArgs),
    /// routing.json reader, validator and syncer (port of routing_lib.py).
    Routing(RoutingArgs),
    /// gate.sh evidence helper (port of gate_lib.py).
    Gate(LibArgs),
    /// implement.sh helper (port of implement_lib.py).
    Implement(LibArgs),
    /// premerge-and-merge.sh helper (port of premerge_lib.py).
    Premerge(LibArgs),
    /// Fresh-context plan/review task helper (port of review_task.py).
    ReviewTask(ReviewTaskArgs),
    /// Deterministic dependency-upgrade helpers (port of depup.py).
    ///
    /// The arguments are parsed by the `argparse` emulation, not clap, so they
    /// arrive raw and keep Python's usage text, errors and exit codes.
    #[command(disable_help_flag = true, disable_version_flag = true)]
    Depup {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            num_args = 0..,
            value_name = "ARGS"
        )]
        args: Vec<String>,
    },
    /// Development-only helpers; not part of the supported surface.
    #[command(hide = true)]
    Dev {
        #[command(subcommand)]
        command: DevCommands,
    },
}

#[derive(Debug, Args)]
struct EvalsArgs {
    /// Directory holding rubric.json, keys.txt and fixtures/.
    #[arg(long, value_name = "DIR")]
    evals_dir: PathBuf,
    #[command(subcommand)]
    command: EvalsCommands,
}

#[derive(Debug, Subcommand)]
enum EvalsCommands {
    /// Validate and score recorded gate output (port of score.py).
    #[command(disable_help_flag = true)]
    Score(EvalsScoreArgs),
    /// Regenerate or check every derived fixture file (port of build_fixtures.py).
    BuildFixtures {
        /// Recompute in memory and refuse on drift; write nothing.
        #[arg(long)]
        check: bool,
    },
    /// Print `kind tier key` for one fixture, as run.sh needs them.
    Meta {
        /// Fixture id, for example `F1` or `plan-root-cause`.
        id: String,
    },
}

#[derive(Debug, Args)]
struct EvalsScoreArgs {
    /// score.py flags, parsed exactly like its argparse setup.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        num_args = 0..,
        value_name = "ARGS"
    )]
    args: Vec<String>,
}

#[derive(Debug, Args)]
struct LibArgs {
    /// Skill directory that holds routing.json and the gate schemas.
    #[arg(long, value_name = "DIR")]
    skill_dir: std::path::PathBuf,
    /// Command and its positional arguments, forwarded to the port.
    #[arg(value_name = "CMD", allow_hyphen_values = true, num_args = 0..)]
    args: Vec<String>,
}

#[derive(Debug, Args)]
struct RoutingArgs {
    /// Skill directory that holds routing.json.
    #[arg(long, value_name = "DIR")]
    skill_dir: std::path::PathBuf,
    /// Python-compatible command and its positional arguments.
    #[arg(value_name = "CMD", allow_hyphen_values = true, num_args = 0..)]
    args: Vec<String>,
}

#[derive(Debug, Subcommand)]
enum DevCommands {
    /// Read one JSON document on stdin and print Python `json.dumps` output.
    JsonDumps(JsonDumpsArgs),
    /// Print Python's `os.path.realpath` of PATH.
    Realpath {
        /// Path to resolve; need not exist.
        path: String,
    },
}

#[derive(Debug, Args)]
struct JsonDumpsArgs {
    /// Spaces per nesting level; omit for a single line.
    #[arg(long, value_name = "N")]
    indent: Option<usize>,
    /// Sort object keys, like Python's `sort_keys`.
    #[arg(long)]
    sort_keys: bool,
    /// Emit non-ASCII text raw, like Python's `ensure_ascii=False`.
    #[arg(long)]
    no_ensure_ascii: bool,
    /// Item separator; requires `--key-sep`.
    #[arg(long, value_name = "S", requires = "key_sep")]
    item_sep: Option<String>,
    /// Key separator; requires `--item-sep`.
    #[arg(long, value_name = "S", requires = "item_sep")]
    key_sep: Option<String>,
}

/// Recover the raw `score` arguments from argv.
///
/// clap consumes a bare `--`, but argparse reports it as an unrecognized
/// argument, so the port reads its own tail after the `score` token.
fn score_argv(parsed: &[String]) -> Vec<String> {
    let raw: Vec<String> = std::env::args_os()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == "evals" {
            let mut cursor = index + 1;
            if cursor < raw.len() && raw[cursor].starts_with("--evals-dir=") {
                cursor += 1;
            } else if cursor + 1 < raw.len() && raw[cursor] == "--evals-dir" {
                cursor += 2;
            }
            if cursor < raw.len() && raw[cursor] == "score" {
                return raw[cursor + 1..].to_vec();
            }
        }
        index += 1;
    }
    parsed.to_vec()
}

/// Recover the raw arguments that followed `depup`.
///
/// clap consumes separators such as a bare `--` and can normalise values, but
/// the argparse emulation must see the exact argv Python would, including a
/// stray `--`, so the tail is read from the process arguments.
fn depup_argv(fallback: &[String]) -> Vec<String> {
    let raw: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    if let Some(position) = raw.iter().position(|argument| argument == "depup") {
        return raw[position + 1..].to_vec();
    }
    fallback.to_vec()
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.contract {
        println!("{CONTRACT}");
        return ExitCode::SUCCESS;
    }
    match cli.command {
        Some(Commands::Evals(args)) => match args.command {
            EvalsCommands::Score(score) => {
                let argv = score_argv(&score.args);
                ExitCode::from(evals::evals_score(&args.evals_dir, &argv) as u8)
            }
            EvalsCommands::BuildFixtures { check } => {
                ExitCode::from(evals::evals_build_fixtures(&args.evals_dir, check) as u8)
            }
            EvalsCommands::Meta { id } => {
                ExitCode::from(evals::evals_meta(&args.evals_dir, &id) as u8)
            }
        },
        Some(Commands::Routing(args)) => {
            ExitCode::from(ds_skills::routing::cli(&args.skill_dir, &args.args))
        }
        Some(Commands::Gate(args)) => {
            ExitCode::from(ds_skills::gate::cli(&args.skill_dir, &args.args))
        }
        Some(Commands::Implement(args)) => {
            ExitCode::from(ds_skills::implement::cli(&args.skill_dir, &args.args))
        }
        Some(Commands::Premerge(args)) => {
            ExitCode::from(ds_skills::premerge::cli(&args.skill_dir, &args.args))
        }
        Some(Commands::ReviewTask(args)) => {
            if args.command.is_none() {
                let mut command = Cli::command();
                if let Some(subcommand) = command.find_subcommand_mut("review-task") {
                    let _ = subcommand.print_help();
                    println!();
                }
                return ExitCode::from(2);
            }
            ExitCode::from(review_task::run(args) as u8)
        }
        Some(Commands::Depup { args }) => ds_skills::depup::run_argv(&depup_argv(&args)),
        Some(Commands::Dev { command }) => match command {
            DevCommands::JsonDumps(args) => json_dumps(&args),
            DevCommands::Realpath { path } => ExitCode::from(evals::realpath_command(&path) as u8),
        },
        None => {
            let mut command = Cli::command();
            let _ = command.print_help();
            println!();
            ExitCode::from(2)
        }
    }
}

fn json_dumps(args: &JsonDumpsArgs) -> ExitCode {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) {
        eprintln!("ds-skills: reading stdin: {error}");
        return ExitCode::FAILURE;
    }
    let value = match pyjson::loads(&input) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("ds-skills: invalid JSON: {error}");
            return ExitCode::FAILURE;
        }
    };
    let opts = DumpOpts {
        indent: args.indent,
        sort_keys: args.sort_keys,
        ensure_ascii: !args.no_ensure_ascii,
        separators: match (&args.item_sep, &args.key_sep) {
            (Some(item), Some(key)) => Some((item.clone(), key.clone())),
            _ => None,
        },
        ..DumpOpts::default()
    };
    let rendered = pyjson::dumps(&value, &opts);
    let mut stdout = io::stdout().lock();
    if let Err(error) = stdout
        .write_all(rendered.as_bytes())
        .and_then(|()| stdout.flush())
    {
        eprintln!("ds-skills: writing stdout: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

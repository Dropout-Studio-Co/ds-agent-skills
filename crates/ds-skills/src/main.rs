//! Command-line entry point for `ds-skills`.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand};

use ds_skills::CONTRACT;
use ds_skills::pyjson::{self, DumpOpts};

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
    /// Development-only helpers; not part of the supported surface.
    #[command(hide = true)]
    Dev {
        #[command(subcommand)]
        command: DevCommands,
    },
}

#[derive(Debug, Subcommand)]
enum DevCommands {
    /// Read one JSON document on stdin and print Python `json.dumps` output.
    JsonDumps(JsonDumpsArgs),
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.contract {
        println!("{CONTRACT}");
        return ExitCode::SUCCESS;
    }
    match cli.command {
        Some(Commands::Dev { command }) => match command {
            DevCommands::JsonDumps(args) => json_dumps(&args),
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

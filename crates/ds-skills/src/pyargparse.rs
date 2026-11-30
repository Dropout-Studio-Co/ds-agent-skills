//! A byte-exact emulation of the `argparse` setup `depup.py` builds.
//!
//! `depup depup ...` has to print exactly what `python3 depup.py ...` prints,
//! including `usage:` wrapping, the `error:` messages and the help body, and
//! has to exit 2 on every usage error. clap cannot do that, so this module
//! reproduces the parts of `argparse` the helper uses:
//!
//! * `ArgumentParser`/`add_subparsers` with a `dest` and no `required`,
//! * `store_true`, `store` and `append` actions, `choices`, `type=int`,
//! * one optional positional (`nargs='?'`) per parser,
//! * `HelpFormatter` and `RawDescriptionHelpFormatter` layout, including the
//!   `textwrap` chunking `argparse` relies on.
//!
//! The program name is printed as `depup.py`, which is what Python prints.

use std::collections::HashMap;
use std::io::{self, Write};

/// Python `repr(str)`, as used by the `%r` formatting in `depup.py`.
///
/// This deliberately differs from [`crate::routing::py_repr_str`], which escapes
/// the `U+F0000..=U+F07FF` placeholders: argument text is real input, so every
/// character must be printed literally the way CPython's `repr` does.
pub fn py_repr_str(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for letter in value.chars() {
        match letter {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            letter if letter == quote => {
                out.push('\\');
                out.push(letter);
            }
            letter if (letter as u32) < 0x20 || letter as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", letter as u32));
            }
            letter => out.push(letter),
        }
    }
    out.push(quote);
    out
}

/// How an option consumes its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptKind {
    /// `action='store_true'`.
    Flag,
    /// A single value.
    Value,
    /// `action='append'`.
    Append,
    /// A single value converted with `int`.
    Integer,
}

/// One `add_argument('--name')`.
pub struct Opt {
    pub name: &'static str,
    pub dest: &'static str,
    pub kind: OptKind,
    pub choices: Option<&'static [&'static str]>,
    pub required: bool,
    pub help: Option<&'static str>,
}

impl Opt {
    const fn flag(name: &'static str, dest: &'static str) -> Opt {
        Opt {
            name,
            dest,
            kind: OptKind::Flag,
            choices: None,
            required: false,
            help: None,
        }
    }

    const fn value(name: &'static str, dest: &'static str) -> Opt {
        Opt {
            name,
            dest,
            kind: OptKind::Value,
            choices: None,
            required: false,
            help: None,
        }
    }
}

/// One positional argument. `optional` is `nargs='?'`.
pub struct Pos {
    pub name: &'static str,
    pub optional: bool,
}

/// One subparser, with the `help=` text `add_parser` was given.
pub struct Sub {
    pub dest: &'static str,
    pub items: &'static [(&'static str, Option<&'static str>, usize)],
}

/// One parser in the tree, `0` being the root.
pub struct Spec {
    pub prog: &'static str,
    pub description: Option<&'static str>,
    pub positionals: &'static [Pos],
    pub options: &'static [Opt],
    pub sub: Option<Sub>,
}

impl Spec {
    /// `-h/--help`, which `argparse` adds first to every parser.
    const HELP: Opt = Opt {
        name: "--help",
        dest: "help",
        kind: OptKind::Flag,
        choices: None,
        required: false,
        help: Some("show this help message and exit"),
    };
}

const RUN: &[Pos] = &[Pos {
    name: "run",
    optional: false,
}];

const RUN_OPTIONAL: &[Pos] = &[Pos {
    name: "run",
    optional: true,
}];

const NO_POSITIONALS: &[Pos] = &[];

const P_REPO: Opt = Opt::value("--repo", "repo");

const RUN_SUBCOMMANDS: &[(&str, Option<&str>, usize)] = &[
    ("start", None, 7),
    ("step", None, 8),
    ("status", None, 9),
    ("list", None, 10),
    ("worktree", None, 11),
    ("worker", None, 12),
    ("finish", None, 13),
];

const REVIEW_SUBCOMMANDS: &[(&str, Option<&str>, usize)] = &[
    (
        "prepare",
        Some("prepare a fresh-context, read-only review task"),
        14,
    ),
    (
        "record",
        Some("validate and bind a fresh-context review output"),
        15,
    ),
    (
        "unavailable",
        Some("mark a pending review unavailable (never satisfies PASS)"),
        16,
    ),
];

const PLANNING_SUBCOMMANDS: &[(&str, Option<&str>, usize)] = &[
    (
        "prepare",
        Some("prepare a fresh-context, read-only architecture/planning task"),
        17,
    ),
    (
        "record",
        Some("validate and bind a fresh-context planning output"),
        18,
    ),
    (
        "unavailable",
        Some("mark a pending planning task unavailable"),
        19,
    ),
];

const ROOT_SUBCOMMANDS: &[(&str, Option<&str>, usize)] = &[
    ("preflight", None, 1),
    ("inventory", None, 2),
    ("outdated", None, 3),
    ("classify", None, 4),
    ("capabilities", None, 5),
    ("run", None, 6),
    ("rollback", None, 20),
    ("report", None, 21),
    ("review", None, 22),
    ("planning", None, 23),
];

/// `depup.py`'s module docstring, printed verbatim by the root help.
const DOCSTRING: &str = "\
Deterministic helpers for the ds-deps-upgrade skill.

Standard library only (Python 3.9+). Every command prints JSON on stdout.
Read-only commands never write inside the target repository. Mutating
commands (``run worktree``, ``rollback --apply``) only touch skill-owned Git
state recorded in the run journal, which lives outside the repository;
``run worktree`` also runs a plain ``git fetch`` of the upstream default branch
(remote-tracking refs only; never the user's branches, index or files).

Commands:
  preflight  [--repo P] [--check-network]   repo/Git/tool state, dirty files
  inventory  [--repo P]                     manifests, lockfiles, package managers
  outdated   [--repo P] [--timeout S]       native read-only outdated queries
  classify   --input FILE|-                 bump/risk classification of records
  run start  --repo P --mode plan|upgrade   create a run journal (+ repo lock)
  run step   RUN --id ID --status S [...]   record a checkpoint
  run status RUN | --repo P                 journal summary and next step
  run list   --repo P                       runs for a repository
  run worktree RUN [--base-source upstream|head] owned worktree from the fetched upstream default
  run worker RUN --domain D                 owned worktree for one parallel migration domain
  run finish RUN                            release the repository mutation lock
  rollback   RUN [--apply]                  remove only clean, owned Git state
  report     RUN [--input FILE] [--copy-to DIR]  write report.json + summary.md (+ evidence copy)
  review prepare RUN --kind K [--subject S] [--required] [--context F]  prepare a fresh-context review
  review record RUN --review-id ID --output F --reviewer R              bind a fresh-context review
  review unavailable RUN --review-id ID --reason WHY                    record an unavailable review
  planning prepare RUN --context F [--kind plan|architecture] [--subject S]
                                            prepare a fresh-context plan/architecture task
  planning record RUN --plan-id ID --output F --planner P               bind a fresh-context plan
  planning unavailable RUN --plan-id ID --reason WHY                    record an unavailable plan
  capabilities                              local toolchain availability

Exit codes: 0 ok, 1 command failed / refused, 2 usage error.";

/// The parser tree, in the order the subparser ids refer to.
static SPECS: &[Spec] = &[
    // 0: root
    Spec {
        prog: "depup.py",
        description: Some(DOCSTRING),
        positionals: NO_POSITIONALS,
        options: &[],
        sub: Some(Sub {
            dest: "command",
            items: ROOT_SUBCOMMANDS,
        }),
    },
    // 1: preflight
    Spec {
        prog: "depup.py preflight",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[P_REPO, Opt::flag("--check-network", "check_network")],
        sub: None,
    },
    // 2: inventory
    Spec {
        prog: "depup.py inventory",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[P_REPO],
        sub: None,
    },
    // 3: outdated
    Spec {
        prog: "depup.py outdated",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[
            P_REPO,
            Opt {
                name: "--timeout",
                dest: "timeout",
                kind: OptKind::Integer,
                choices: None,
                required: false,
                help: None,
            },
            Opt {
                name: "--classify",
                dest: "classify",
                kind: OptKind::Flag,
                choices: None,
                required: false,
                help: Some("also classify the records"),
            },
        ],
        sub: None,
    },
    // 4: classify
    Spec {
        prog: "depup.py classify",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[Opt {
            name: "--input",
            dest: "input",
            kind: OptKind::Value,
            choices: None,
            required: true,
            help: Some("JSON file with a list of records or {\"records\": [...]}; - for stdin"),
        }],
        sub: None,
    },
    // 5: capabilities
    Spec {
        prog: "depup.py capabilities",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[],
        sub: None,
    },
    // 6: run
    Spec {
        prog: "depup.py run",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[],
        sub: Some(Sub {
            dest: "run_command",
            items: RUN_SUBCOMMANDS,
        }),
    },
    // 7: run start
    Spec {
        prog: "depup.py run start",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[
            P_REPO,
            Opt {
                name: "--mode",
                dest: "mode",
                kind: OptKind::Value,
                choices: Some(&["plan", "upgrade"]),
                required: false,
                help: None,
            },
            Opt::value("--run-id", "run_id"),
        ],
        sub: None,
    },
    // 8: run step
    Spec {
        prog: "depup.py run step",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--id",
                dest: "id",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--status",
                dest: "status",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt::value("--title", "title"),
            Opt::flag("--dangerous", "dangerous"),
            Opt {
                name: "--evidence",
                dest: "evidence",
                kind: OptKind::Append,
                choices: None,
                required: false,
                help: None,
            },
            Opt::value("--note", "note"),
            Opt::flag("--force", "force"),
        ],
        sub: None,
    },
    // 9: run status
    Spec {
        prog: "depup.py run status",
        description: None,
        positionals: RUN_OPTIONAL,
        options: &[P_REPO],
        sub: None,
    },
    // 10: run list
    Spec {
        prog: "depup.py run list",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[P_REPO],
        sub: None,
    },
    // 11: run worktree
    Spec {
        prog: "depup.py run worktree",
        description: None,
        positionals: RUN,
        options: &[
            Opt::value("--base", "base"),
            Opt {
                name: "--isolation",
                dest: "isolation",
                kind: OptKind::Value,
                choices: Some(&["worktree", "clone"]),
                required: false,
                help: None,
            },
            Opt {
                name: "--base-source",
                dest: "base_source",
                kind: OptKind::Value,
                choices: Some(&["upstream", "head"]),
                required: false,
                help: Some(
                    "start from the freshly fetched upstream default branch (default) or the checkout HEAD",
                ),
            },
        ],
        sub: None,
    },
    // 12: run worker
    Spec {
        prog: "depup.py run worker",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--domain",
                dest: "domain",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt::value("--base", "base"),
        ],
        sub: None,
    },
    // 13: run finish
    Spec {
        prog: "depup.py run finish",
        description: None,
        positionals: RUN,
        options: &[Opt {
            name: "--status",
            dest: "status",
            kind: OptKind::Value,
            choices: Some(&["finished", "blocked", "abandoned"]),
            required: false,
            help: None,
        }],
        sub: None,
    },
    // 14: review prepare
    Spec {
        prog: "depup.py review prepare",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--kind",
                dest: "kind",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: Some("critical | independent | security"),
            },
            Opt {
                name: "--subject",
                dest: "subject",
                kind: OptKind::Value,
                choices: None,
                required: false,
                help: Some("risk name (independent/security); critical defaults to full-diff"),
            },
            Opt {
                name: "--required",
                dest: "required",
                kind: OptKind::Flag,
                choices: None,
                required: false,
                help: Some("PASS is impossible unless this review completes and passes"),
            },
            Opt {
                name: "--context",
                dest: "context",
                kind: OptKind::Value,
                choices: None,
                required: false,
                help: Some("plan or risk dossier file given to the reviewer as data"),
            },
            Opt {
                name: "--rerun",
                dest: "rerun",
                kind: OptKind::Flag,
                choices: None,
                required: false,
                help: Some("prepare again even when a completed review exists"),
            },
        ],
        sub: None,
    },
    // 15: review record
    Spec {
        prog: "depup.py review record",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--review-id",
                dest: "review_id",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--output",
                dest: "output",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--reviewer",
                dest: "reviewer",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: Some("fresh-context reviewer identifier"),
            },
        ],
        sub: None,
    },
    // 16: review unavailable
    Spec {
        prog: "depup.py review unavailable",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--review-id",
                dest: "review_id",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--reason",
                dest: "reason",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
        ],
        sub: None,
    },
    // 17: planning prepare
    Spec {
        prog: "depup.py planning prepare",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--kind",
                dest: "kind",
                kind: OptKind::Value,
                choices: None,
                required: false,
                help: Some("plan (whole upgrade, default) | architecture (one high-risk item)"),
            },
            Opt {
                name: "--subject",
                dest: "subject",
                kind: OptKind::Value,
                choices: None,
                required: false,
                help: Some("risk name (architecture); plan defaults to upgrade"),
            },
            Opt {
                name: "--context",
                dest: "context",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: Some("handoff file: requirements, scope, constraints, findings"),
            },
            Opt {
                name: "--rerun",
                dest: "rerun",
                kind: OptKind::Flag,
                choices: None,
                required: false,
                help: Some("prepare again even when a completed plan exists"),
            },
        ],
        sub: None,
    },
    // 18: planning record
    Spec {
        prog: "depup.py planning record",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--plan-id",
                dest: "plan_id",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--output",
                dest: "output",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--planner",
                dest: "planner",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: Some("fresh-context planner identifier"),
            },
        ],
        sub: None,
    },
    // 19: planning unavailable
    Spec {
        prog: "depup.py planning unavailable",
        description: None,
        positionals: RUN,
        options: &[
            Opt {
                name: "--plan-id",
                dest: "plan_id",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
            Opt {
                name: "--reason",
                dest: "reason",
                kind: OptKind::Value,
                choices: None,
                required: true,
                help: None,
            },
        ],
        sub: None,
    },
    // 20: rollback
    Spec {
        prog: "depup.py rollback",
        description: None,
        positionals: RUN,
        options: &[Opt::flag("--apply", "apply")],
        sub: None,
    },
    // 21: report
    Spec {
        prog: "depup.py report",
        description: None,
        positionals: RUN,
        options: &[
            Opt::value("--input", "input"),
            Opt {
                name: "--copy-to",
                dest: "copy_to",
                kind: OptKind::Value,
                choices: None,
                required: false,
                help: Some("also copy report, summary and logs to this evidence directory"),
            },
        ],
        sub: None,
    },
    // 22: review
    Spec {
        prog: "depup.py review",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[],
        sub: Some(Sub {
            dest: "review_command",
            items: REVIEW_SUBCOMMANDS,
        }),
    },
    // 23: planning
    Spec {
        prog: "depup.py planning",
        description: None,
        positionals: NO_POSITIONALS,
        options: &[],
        sub: Some(Sub {
            dest: "planning_command",
            items: PLANNING_SUBCOMMANDS,
        }),
    },
];

/// What `parse` decided.
pub enum Outcome {
    /// `-h`/`--help`: print the help body on stdout and exit 0.
    Help(usize),
    /// No subcommand: print the help body on stdout and exit 2.
    NoCommand(usize),
    /// No subcommand where `dispatch` raises `SystemExit(2)` silently.
    Silent,
    /// A usage error: print the usage and message on stderr and exit 2.
    Error { parser: usize, message: String },
    /// A parsed command.
    Parsed(Matches),
}

/// The accepted arguments, keyed by `dest`.
#[derive(Debug, Default)]
pub struct Matches {
    /// Index into [`SPECS`] of the deepest parser reached.
    pub parser: usize,
    pub values: HashMap<&'static str, Vec<String>>,
    pub positionals: HashMap<&'static str, String>,
}

impl Matches {
    pub fn get(&self, dest: &str) -> Option<&str> {
        self.values
            .get(dest)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    pub fn all(&self, dest: &str) -> Vec<String> {
        self.values.get(dest).cloned().unwrap_or_default()
    }

    pub fn flag(&self, dest: &str) -> bool {
        self.values.contains_key(dest)
    }

    pub fn positional(&self, name: &str) -> Option<&str> {
        self.positionals.get(name).map(String::as_str)
    }
}

/// `parser.parse_args(argv)` for the whole tree.
pub fn parse(argv: &[String]) -> Outcome {
    let mut matches = Matches::default();
    match parse_parser(0, argv, &mut matches) {
        // `parse_args` reports every leftover token before `main()` runs.
        Ok(parsed) if !parsed.extras.is_empty() => Outcome::Error {
            parser: 0,
            message: format!("unrecognized arguments: {}", parsed.extras.join(" ")),
        },
        Ok(parsed) => match parsed.missing {
            // `main()` prints the help body and returns 2 when no command ran.
            Some(0) => Outcome::NoCommand(0),
            // `dispatch` raises `SystemExit(2)` with nothing on stdout or stderr.
            Some(_) => Outcome::Silent,
            None => Outcome::Parsed(matches),
        },
        Err(Stop::Outcome(outcome)) => outcome,
    }
}

enum Stop {
    Outcome(Outcome),
}

impl From<Outcome> for Stop {
    fn from(value: Outcome) -> Self {
        Stop::Outcome(value)
    }
}

fn error(parser: usize, message: String) -> Stop {
    Stop::Outcome(Outcome::Error { parser, message })
}

/// `parse_known_args` for one parser, appending to `matches`.
///
/// Unrecognized tokens are returned to the caller, which is how `argparse`
/// reports them from the root parser.
fn parse_parser(parser: usize, argv: &[String], matches: &mut Matches) -> Result<Parsed, Stop> {
    parse_parser_after(parser, argv, matches, false)
}

/// One parser's outcome: the tokens it could not place, and which parser ran
/// out of tokens before a required subcommand.
struct Parsed {
    extras: Vec<String>,
    missing: Option<usize>,
}

/// `parse_parser`, with `all_positional` set once a `--` was consumed: every
/// remaining token is an argument, as argparse's pattern records it.
fn parse_parser_after(
    parser: usize,
    argv: &[String],
    matches: &mut Matches,
    all_positional: bool,
) -> Result<Parsed, Stop> {
    let spec = &SPECS[parser];
    // Both lists keep the token's position so the final "unrecognized
    // arguments" list stays in command-line order, as argparse prints it.
    let mut extras: Vec<(usize, String)> = Vec::new();
    let mut seen: Vec<&'static str> = Vec::new();
    let mut positionals: Vec<(usize, String)> = Vec::new();
    let mut dashdash: Option<usize> = None;
    let mut index = 0;
    let mut terminated = all_positional;
    while index < argv.len() {
        let token = &argv[index];
        index += 1;
        if terminated {
            positionals.push((index - 1, token.clone()));
            continue;
        }
        if token == "--" {
            terminated = true;
            dashdash = Some(index - 1);
            continue;
        }
        let classified = classify(parser, token)?;
        if matches!(classified, Token::Positional) {
            // The first bare token reaches a subparser, which then owns every
            // remaining token; otherwise it fills the positional slot.
            if let Some(sub) = &spec.sub
                && spec.positionals.is_empty()
                && positionals.is_empty()
            {
                let Some((_, _, child)) = sub.items.iter().find(|(choice, _, _)| *choice == token)
                else {
                    let choices: Vec<&'static str> =
                        sub.items.iter().map(|(choice, _, _)| *choice).collect();
                    return Err(error(parser, invalid_choice(sub.dest, token, &choices)));
                };
                matches.parser = *child;
                let child = parse_parser_after(*child, &argv[index..], matches, terminated)?;
                let mut out: Vec<String> = extras.into_iter().map(|(_, text)| text).collect();
                out.extend(child.extras);
                return Ok(Parsed {
                    extras: out,
                    missing: child.missing,
                });
            }
            positionals.push((index - 1, token.clone()));
            continue;
        }
        let Token::Option { option, explicit } = classified else {
            // argparse marks a no-match option-looking token as an extra.
            extras.push((index - 1, token.clone()));
            continue;
        };
        if option.dest == "help" {
            match &explicit {
                // `-h=x`: argparse reports the explicit argument as ignored.
                Some(Explicit::Equals(value)) => {
                    return Err(error(
                        parser,
                        format!(
                            "argument -h/--help: ignored explicit argument {}",
                            py_repr_str(value)
                        ),
                    ));
                }
                // `-hfoo`: the first character is consumed as a combined short
                // flag, and `_HelpAction` still exits 0. A `-` there is
                // reported as an ignored explicit argument instead.
                Some(Explicit::Short(value)) if value.starts_with('-') => {
                    return Err(error(
                        parser,
                        format!(
                            "argument -h/--help: ignored explicit argument {}",
                            py_repr_str(value)
                        ),
                    ));
                }
                _ => {}
            }
            // `_HelpAction` prints the help body and exits 0 immediately, so a
            // later token never reaches the parser.
            return Err(Outcome::Help(parser).into());
        }
        if option.kind == OptKind::Flag {
            if let Some(Explicit::Equals(value)) = &explicit {
                return Err(error(
                    parser,
                    format!(
                        "argument {}: ignored explicit argument {}",
                        option.name,
                        py_repr_str(value)
                    ),
                ));
            }
            matches.values.insert(option.dest, vec![String::new()]);
            seen.push(option.dest);
            continue;
        }
        let value = match explicit {
            Some(Explicit::Equals(value) | Explicit::Short(value)) => value,
            None => {
                if index >= argv.len() || is_option_like(parser, &argv[index]) {
                    return Err(error(
                        parser,
                        format!("argument {}: expected one argument", option.name),
                    ));
                }
                let value = argv[index].clone();
                index += 1;
                value
            }
        };
        if let Some(choices) = option.choices
            && !choices.contains(&value.as_str())
        {
            let choices: Vec<&'static str> = choices.to_vec();
            return Err(error(parser, invalid_choice(option.name, &value, &choices)));
        }
        // `type=int`: Python's `int()` accepts surrounding whitespace, a sign
        // and single underscores between digits.
        if option.kind == OptKind::Integer && crate::task_protocol::py_int_i64(&value).is_none() {
            return Err(error(
                parser,
                format!(
                    "argument {}: invalid int value: {}",
                    option.name,
                    py_repr_str(&value)
                ),
            ));
        }
        let entry = matches.values.entry(option.dest).or_default();
        if option.kind == OptKind::Append {
            entry.push(value);
        } else {
            *entry = vec![value];
        }
        seen.push(option.dest);
    }
    // One positional slot per parser, filled from the first bare token.
    for positional in spec.positionals {
        if positionals.is_empty() {
            break;
        }
        let (_, value) = positionals.remove(0);
        matches.positionals.insert(positional.name, value);
    }
    // Required actions, reported in `self._actions` order.
    let mut missing: Vec<String> = Vec::new();
    for positional in spec.positionals {
        if !positional.optional && !matches.positionals.contains_key(positional.name) {
            missing.push(positional.name.to_string());
        }
    }
    for option in spec.options {
        if option.required && !seen.contains(&option.dest) {
            missing.push(option.name.to_string());
        }
    }
    if !missing.is_empty() {
        return Err(error(
            parser,
            format!(
                "the following arguments are required: {}",
                missing.join(", ")
            ),
        ));
    }
    if let Some(sub) = &spec.sub
        && spec.positionals.is_empty()
        && !positionals.is_empty()
    {
        // A subcommand token after `--` arrives as a positional.
        let (_, name) = positionals.remove(0);
        let Some((_, _, child)) = sub.items.iter().find(|(choice, _, _)| *choice == name) else {
            let choices: Vec<&'static str> =
                sub.items.iter().map(|(choice, _, _)| *choice).collect();
            return Err(error(parser, invalid_choice(sub.dest, &name, &choices)));
        };
        // `--` only stopped this parser looking for options; the subparser gets
        // the remaining raw tokens and parses them normally.
        let rest: Vec<String> = positionals.into_iter().map(|(_, text)| text).collect();
        matches.parser = *child;
        let child = parse_parser_after(*child, &rest, matches, false)?;
        let mut out: Vec<String> = extras.into_iter().map(|(_, text)| text).collect();
        out.extend(child.extras);
        return Ok(Parsed {
            extras: out,
            missing: child.missing,
        });
    }
    // argparse drops the `--` when a positional action matched a range
    // containing it, and keeps it in the unrecognized list otherwise.
    if let Some(position) = dashdash
        && spec.positionals.is_empty()
    {
        extras.push((position, "--".to_string()));
    }
    extras.extend(positionals);
    extras.sort_by_key(|(position, _)| *position);
    Ok(Parsed {
        extras: extras.into_iter().map(|(_, text)| text).collect(),
        // A subcommand token returns early, so reaching here means none came.
        missing: (spec.sub.is_some() && spec.positionals.is_empty()).then_some(parser),
    })
}

/// What `_parse_optional` decided for one token.
enum Token<'a> {
    /// A positional argument.
    Positional,
    /// A matched option. `explicit` is the value attached in the same token.
    Option {
        option: &'a Opt,
        explicit: Option<Explicit>,
    },
    /// Starts with `-` but matches no option: argparse records it as an
    /// unrecognized argument.
    Unknown,
}

/// The argument attached to an option inside one token.
enum Explicit {
    /// `--opt=value` (argparse's `sep='='`).
    Equals(String),
    /// `-hvalue` (argparse's combined short option, `sep=''`).
    Short(String),
}

/// The exact option string, including the auto-added `-h/--help`.
fn exact_option(parser: usize, name: &str) -> Option<&'static Opt> {
    let spec = &SPECS[parser];
    if name == "-h" || name == "--help" {
        return Some(&Spec::HELP);
    }
    spec.options.iter().find(|option| option.name == name)
}

/// `self._option_string_actions` insertion order: `-h/--help` first, then the
/// declared options, so ambiguity messages and matches use Python's order.
fn option_actions(parser: usize) -> impl Iterator<Item = &'static Opt> {
    std::iter::once(&Spec::HELP).chain(SPECS[parser].options.iter())
}

/// `re.compile(r'-\.?\d').match(token)`.
///
/// CPython compiles this as a `str` pattern, so `\d` is any Unicode decimal
/// digit (`Nd`), not only ASCII: `-١` (U+0661) is a value.
fn is_negative_number(token: &str) -> bool {
    let mut letters = token.chars();
    if letters.next() != Some('-') {
        return false;
    }
    match letters.next() {
        Some('.') => letters
            .next()
            .is_some_and(|letter| crate::task_protocol::py_decimal_value(letter).is_some()),
        Some(letter) => crate::task_protocol::py_decimal_value(letter).is_some(),
        None => false,
    }
}

/// argparse's `_parse_optional`: how one token is interpreted.
fn classify(parser: usize, token: &str) -> Result<Token<'static>, Stop> {
    // An empty string is a positional.
    if token.is_empty() {
        return Ok(Token::Positional);
    }
    // Without a prefix character it is a positional.
    if !token.starts_with('-') {
        return Ok(Token::Positional);
    }
    // The exact option string wins first (`-h` lands here).
    if let Some(option) = exact_option(parser, token) {
        return Ok(Token::Option {
            option,
            explicit: None,
        });
    }
    // A single prefix character (`-`) is a positional.
    if token.chars().count() == 1 {
        return Ok(Token::Positional);
    }
    // `--opt=value` with a known option.
    if let Some((name, value)) = token.split_once('=')
        && let Some(option) = exact_option(parser, name)
    {
        return Ok(Token::Option {
            option,
            explicit: Some(Explicit::Equals(value.to_string())),
        });
    }
    let (prefix, sep_value) = match token.split_once('=') {
        Some((name, value)) => (name, Some(value.to_string())),
        None => (token, None),
    };
    if prefix.starts_with("--") {
        let candidates: Vec<&'static Opt> = option_actions(parser)
            .filter(|option| option.name.starts_with(prefix))
            .collect();
        return match candidates.as_slice() {
            [] => finish_optional(token),
            [option] => Ok(Token::Option {
                option,
                explicit: sep_value.map(Explicit::Equals),
            }),
            _ => Err(error(
                parser,
                format!(
                    "ambiguous option: {token} could match {}",
                    candidates
                        .iter()
                        .map(|option| option.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        };
    }
    // One-dash options: `-h` can be followed directly by its argument, and a
    // single-dash prefix can still abbreviate a long option.
    let short_prefix: String = token.chars().take(2).collect();
    let short_explicit: String = token.chars().skip(2).collect();
    struct ShortMatch {
        option: &'static Opt,
        name: &'static str,
        short: bool,
    }
    // `_option_string_actions` insertion order, and `-h/--help` is one action
    // registered under both strings, so `-h` and `--help` are separate keys.
    let help_names = ["-h", "--help"];
    let mut candidates: Vec<ShortMatch> = Vec::new();
    for name in help_names {
        if name == short_prefix {
            candidates.push(ShortMatch {
                option: &Spec::HELP,
                name,
                short: true,
            });
        } else if name.starts_with(prefix) {
            candidates.push(ShortMatch {
                option: &Spec::HELP,
                name,
                short: false,
            });
        }
    }
    for option in SPECS[parser].options.iter() {
        if option.name == short_prefix {
            candidates.push(ShortMatch {
                option,
                name: option.name,
                short: true,
            });
        } else if option.name.starts_with(prefix) {
            candidates.push(ShortMatch {
                option,
                name: option.name,
                short: false,
            });
        }
    }
    match candidates.as_slice() {
        [] => finish_optional(token),
        [single] if single.short => Ok(Token::Option {
            option: single.option,
            explicit: Some(Explicit::Short(short_explicit)),
        }),
        [single] => Ok(Token::Option {
            option: single.option,
            explicit: sep_value.map(Explicit::Equals),
        }),
        _ => Err(error(
            parser,
            format!(
                "ambiguous option: {token} could match {}",
                candidates
                    .iter()
                    .map(|candidate| candidate.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// The tail of `_parse_optional`: negative numbers and spaces are positional,
/// everything else is an unrecognized option.
fn finish_optional(token: &str) -> Result<Token<'static>, Stop> {
    if is_negative_number(token) {
        return Ok(Token::Positional);
    }
    if token.contains(' ') {
        return Ok(Token::Positional);
    }
    Ok(Token::Unknown)
}

/// Whether argparse's pattern marks this token as an option (used when an
/// option consumes the next token). An ambiguous token still counts as one.
fn is_option_like(parser: usize, token: &str) -> bool {
    match classify(parser, token) {
        Ok(Token::Positional) => false,
        Ok(Token::Option { .. } | Token::Unknown) => true,
        Err(_) => true,
    }
}

/// argparse's `invalid choice` text, with the `difflib` suggestion 3.14 added.
fn invalid_choice(name: &str, value: &str, choices: &[&'static str]) -> String {
    let list = choices
        .iter()
        .map(|choice| py_repr_str(choice))
        .collect::<Vec<_>>()
        .join(", ");
    match closest_match(value, choices) {
        Some(closest) => format!(
            "argument {name}: invalid choice: {}, maybe you meant {}? (choose from {list})",
            py_repr_str(value),
            py_repr_str(closest)
        ),
        None => format!(
            "argument {name}: invalid choice: {} (choose from {list})",
            py_repr_str(value)
        ),
    }
}

/// `difflib.get_close_matches(value, choices, 1)`: the best match scoring at
/// least 0.6, or `None`.
fn closest_match<'a>(value: &str, choices: &[&'a str]) -> Option<&'a str> {
    let needle: Vec<char> = value.chars().collect();
    let mut best: Option<(f64, &'a str)> = None;
    for choice in choices {
        let candidate: Vec<char> = choice.chars().collect();
        let ratio = sequence_ratio(&candidate, &needle);
        if ratio < 0.6 {
            continue;
        }
        // `get_close_matches` sorts `(score, x)` in reverse, so a tie goes to
        // the lexicographically greater choice.
        let better = match best {
            Some((score, existing)) => (ratio, *choice) > (score, existing),
            None => true,
        };
        if better {
            best = Some((ratio, choice));
        }
    }
    best.map(|(_, choice)| choice)
}

/// `difflib.SequenceMatcher(None, a, b).ratio()`.
fn sequence_ratio(a: &[char], b: &[char]) -> f64 {
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let matched: usize = matching_blocks(a, b).iter().map(|(_, _, size)| *size).sum();
    2.0 * matched as f64 / total as f64
}

/// `SequenceMatcher.get_matching_blocks` for `isjunk=None`.
fn matching_blocks(a: &[char], b: &[char]) -> Vec<(usize, usize, usize)> {
    // `b2j`, minus the elements `autojunk` calls popular.
    let mut index: std::collections::BTreeMap<char, Vec<usize>> = std::collections::BTreeMap::new();
    for (position, letter) in b.iter().enumerate() {
        index.entry(*letter).or_default().push(position);
    }
    if b.len() >= 200 {
        let limit = b.len() / 100 + 1;
        index.retain(|_, positions| positions.len() <= limit);
    }
    let mut queue: Vec<(usize, usize, usize, usize)> = vec![(0, a.len(), 0, b.len())];
    let mut blocks: Vec<(usize, usize, usize)> = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, size) = longest_match(a, b, &index, alo, ahi, blo, bhi);
        if size == 0 {
            continue;
        }
        blocks.push((i, j, size));
        if alo < i && blo < j {
            queue.push((alo, i, blo, j));
        }
        if i + size < ahi && j + size < bhi {
            queue.push((i + size, ahi, j + size, bhi));
        }
    }
    blocks.sort();
    let mut merged: Vec<(usize, usize, usize)> = Vec::new();
    let mut current: Option<(usize, usize, usize)> = None;
    for (i, j, size) in blocks {
        match current {
            Some((ci, cj, csize)) if ci + csize == i && cj + csize == j => {
                current = Some((ci, cj, csize + size));
            }
            Some(done) => {
                merged.push(done);
                current = Some((i, j, size));
            }
            None => current = Some((i, j, size)),
        }
    }
    if let Some(done) = current {
        merged.push(done);
    }
    merged
}

/// `SequenceMatcher.find_longest_match` over one range.
fn longest_match(
    a: &[char],
    b: &[char],
    index: &std::collections::BTreeMap<char, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let nothing: [usize; 0] = [];
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
    let mut previous: Vec<usize> = Vec::new();
    for (position, letter) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut current: Vec<usize> = vec![0; bhi];
        let positions = index.get(letter).map(Vec::as_slice).unwrap_or(&nothing);
        for &candidate in positions {
            if candidate < blo {
                continue;
            }
            if candidate >= bhi {
                break;
            }
            let run = if candidate == 0 {
                1
            } else {
                previous.get(candidate - 1).copied().unwrap_or(0) + 1
            };
            current[candidate] = run;
            if run > bestsize {
                besti = position + 1 - run;
                bestj = candidate + 1 - run;
                bestsize = run;
            }
        }
        previous = current;
    }
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

// ------------------------------------------------------------------ formatting

/// The wrap width argparse derives: `shutil.get_terminal_size().columns - 2`.
fn width() -> usize {
    let columns = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(80);
    columns.saturating_sub(2)
}

/// The `usage:` block argparse prints, without the `usage: ` prefix.
fn usage_body(parser: usize, width: usize) -> String {
    let spec = &SPECS[parser];
    let mut option_parts: Vec<String> = Vec::new();
    let mut positional_parts: Vec<String> = Vec::new();
    for option in spec.options {
        let mut part = if option.kind == OptKind::Flag {
            option.name.to_string()
        } else {
            format!("{} {}", option.name, metavar(option))
        };
        if !option.required {
            part = format!("[{part}]");
        }
        option_parts.push(part);
    }
    option_parts.insert(0, "[-h]".to_string());
    for positional in spec.positionals {
        positional_parts.push(if positional.optional {
            format!("[{}]", positional.name)
        } else {
            positional.name.to_string()
        });
    }
    if let Some(sub) = &spec.sub {
        positional_parts.push(format!(
            "{{{}}} ...",
            sub.items
                .iter()
                .map(|(name, _, _)| *name)
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    let prog = spec.prog;
    let mut parts: Vec<String> = option_parts.clone();
    parts.extend(positional_parts.iter().cloned());
    let one_line = format!("{prog} {}", parts.join(" "));
    if "usage: ".len() + one_line.len() <= width {
        return one_line;
    }
    // `_format_usage`: the program keeps the first line while
    // `len("usage: ") + len(prog)` fits in 75% of the width; optionals and
    // positionals wrap in separate groups so a positional never shares a
    // continuation line with an option.
    let prefix = "usage: ";
    let indent =
        if (prefix.len() + prog.len()) as f64 <= 0.75 * width as f64 && !option_parts.is_empty() {
            " ".repeat(prefix.len() + prog.len() + 1)
        } else {
            " ".repeat(prefix.len())
        };
    let indent_width = indent.len();
    let short_prog = indent_width > prefix.len();
    let mut lines: Vec<String> = Vec::new();
    if short_prog {
        let mut pool: Vec<String> = vec![prog.to_string()];
        pool.extend(option_parts.iter().cloned());
        lines.extend(wrap_usage(&pool, &indent, Some(prefix), width));
        lines.extend(wrap_usage(&positional_parts, &indent, None, width));
    } else {
        let mut pool: Vec<String> = option_parts.clone();
        pool.extend(positional_parts.iter().cloned());
        let mut wrapped = wrap_usage(&pool, &indent, None, width);
        if wrapped.len() > 1 {
            wrapped = wrap_usage(&option_parts, &indent, None, width);
            wrapped.extend(wrap_usage(&positional_parts, &indent, None, width));
        }
        lines.push(prog.to_string());
        lines.extend(wrapped);
    }
    lines.join("\n")
}

/// `_format_usage`'s inner `get_lines` helper.
fn wrap_usage(parts: &[String], indent: &str, prefix: Option<&str>, width: usize) -> Vec<String> {
    if parts.is_empty() {
        return Vec::new();
    }
    let indent_width = indent.len();
    let mut lines: Vec<String> = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let mut line_len = match prefix {
        Some(prefix) => prefix.len() - 1,
        None => indent_width - 1,
    };
    for part in parts {
        if line_len + 1 + part.len() > width && !line.is_empty() {
            lines.push(format!("{indent}{}", line.join(" ")));
            line.clear();
            line_len = indent_width - 1;
        }
        line.push(part);
        line_len += part.len() + 1;
    }
    if !line.is_empty() {
        lines.push(format!("{indent}{}", line.join(" ")));
    }
    if prefix.is_some()
        && let Some(first) = lines.first_mut()
    {
        *first = first.chars().skip(indent_width).collect();
    }
    lines
}

fn metavar(option: &Opt) -> String {
    match option.choices {
        Some(choices) => format!("{{{}}}", choices.join(",")),
        None if option.name == "--help" => String::new(),
        None => option.dest.to_uppercase(),
    }
}

fn action_invocation(option: &Opt) -> String {
    let name = if option.name == "--help" {
        "-h, --help".to_string()
    } else {
        option.name.to_string()
    };
    if option.kind == OptKind::Flag {
        name
    } else {
        format!("{name} {}", metavar(option))
    }
}

/// The full help body argparse prints, ending with exactly one newline.
pub fn help_text(parser: usize) -> String {
    let width = width();
    let spec = &SPECS[parser];
    let mut out: String = format!("usage: {}\n\n", usage_body(parser, width));
    if let Some(description) = spec.description {
        out.push_str(description);
        out.push_str("\n\n");
    }
    // `_action_max_length`: every invocation, subcommands indented by two.
    let mut invocations: Vec<(usize, String, Option<&'static str>)> = Vec::new();
    let mut max_length = 0usize;
    if let Some(sub) = &spec.sub {
        let metavar = format!(
            "{{{}}}",
            sub.items
                .iter()
                .map(|(name, _, _)| *name)
                .collect::<Vec<_>>()
                .join(",")
        );
        max_length = max_length.max(metavar.len() + 2);
        invocations.push((2, metavar, None));
        // argparse only lists a subcommand when `add_parser` was given `help=`,
        // and adds it one indent level deeper.
        for (name, help, _) in sub.items.iter().filter(|(_, help, _)| help.is_some()) {
            max_length = max_length.max(name.len() + 4);
            invocations.push((4, (*name).to_string(), *help));
        }
    }
    for positional in spec.positionals {
        max_length = max_length.max(positional.name.len() + 2);
        invocations.push((2, positional.name.to_string(), None));
    }
    for option in spec.options.iter().chain(std::iter::once(&Spec::HELP)) {
        max_length = max_length.max(action_invocation(option).len() + 2);
    }
    let max_help_position = 24usize.min(width.saturating_sub(20).max(4));
    let help_position = (max_length + 2).min(max_help_position);

    if !invocations.is_empty() {
        out.push_str("\npositional arguments:\n");
        out.push_str(&render_items(&invocations, width, help_position));
        out.push('\n');
    }
    let mut options: Vec<(usize, String, Option<&'static str>)> = Vec::new();
    // `argparse` adds `-h/--help` before every declared option.
    for option in std::iter::once(&Spec::HELP).chain(spec.options.iter()) {
        options.push((2, action_invocation(option), option.help));
    }
    out.push_str("\noptions:\n");
    out.push_str(&render_items(&options, width, help_position));
    out.push('\n');
    let collapsed = collapse_newlines(&out);
    format!("{}\n", collapsed.trim_matches('\n'))
}

fn render_items(
    items: &[(usize, String, Option<&'static str>)],
    width: usize,
    help_position: usize,
) -> String {
    let mut out = String::new();
    for (indent, invocation, help) in items {
        let indent = *indent;
        let help_width = width.saturating_sub(help_position).max(11);
        let action_width = help_position.saturating_sub(indent + 2);
        match help {
            None => {
                out.push_str(&format!("{}{}\n", " ".repeat(indent), invocation));
            }
            Some(help) if invocation.chars().count() <= action_width => {
                let pad = action_width - invocation.chars().count() + 2;
                out.push_str(&format!(
                    "{}{}{}{}",
                    " ".repeat(indent),
                    invocation,
                    " ".repeat(pad),
                    ""
                ));
                let lines = wrap(help, help_width);
                out.push_str(&lines[0]);
                out.push('\n');
                for line in &lines[1..] {
                    out.push_str(&format!("{}{}\n", " ".repeat(help_position), line));
                }
            }
            Some(help) => {
                out.push_str(&format!("{}{}\n", " ".repeat(indent), invocation));
                let lines = wrap(help, help_width);
                out.push_str(&format!("{}{}\n", " ".repeat(help_position), lines[0]));
                for line in &lines[1..] {
                    out.push_str(&format!("{}{}\n", " ".repeat(help_position), line));
                }
            }
        }
    }
    out
}

fn collapse_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    for letter in text.chars() {
        if letter == '\n' {
            run += 1;
            if run > 2 {
                continue;
            }
        } else {
            run = 0;
        }
        out.push(letter);
    }
    out
}

// ------------------------------------------------------------------ textwrap

/// Python's `textwrap.wrap(text, width)` with `argparse`'s defaults.
fn wrap(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut chunks = split_chunks(text);
    chunks.reverse();
    let mut lines: Vec<String> = Vec::new();
    while !chunks.is_empty() {
        let mut current: Vec<String> = Vec::new();
        let mut length = 0usize;
        if chunks.last().is_some_and(|chunk| chunk.trim().is_empty()) && !lines.is_empty() {
            chunks.pop();
        }
        while let Some(chunk) = chunks.last() {
            let size = chunk.chars().count();
            if length + size <= width {
                length += size;
                current.push(chunks.pop().unwrap_or_default());
            } else {
                break;
            }
        }
        if let Some(chunk) = chunks.last()
            && chunk.chars().count() > width
        {
            handle_long_word(&mut chunks, &mut current, length, width);
            length = current.iter().map(|item| item.chars().count()).sum();
        }
        if current.last().is_some_and(|chunk| chunk.trim().is_empty()) {
            length -= current
                .last()
                .map(|chunk| chunk.chars().count())
                .unwrap_or(0);
            current.pop();
        }
        let _ = length;
        if !current.is_empty() {
            lines.push(current.concat());
        }
    }
    lines
}

fn handle_long_word(chunks: &mut [String], current: &mut Vec<String>, length: usize, width: usize) {
    let space_left = if width < 1 { 1 } else { width - length };
    if space_left == 0 {
        return;
    }
    let Some(chunk) = chunks.last().cloned() else {
        return;
    };
    let letters: Vec<char> = chunk.chars().collect();
    let mut end = space_left;
    if letters.len() > space_left {
        let limit = space_left.min(letters.len());
        if let Some(position) = letters[..limit].iter().rposition(|letter| *letter == '-')
            && position > 0
            && letters[..position].iter().any(|letter| *letter != '-')
        {
            end = position + 1;
        }
    }
    if end == 0 {
        return;
    }
    current.push(letters[..end].iter().collect());
    let rest: String = letters[end..].iter().collect();
    if let Some(slot) = chunks.last_mut() {
        *slot = rest;
    }
}

/// `TextWrapper._split`: whitespace runs, hyphen break points, everything else.
fn split_chunks(text: &str) -> Vec<String> {
    let letters: Vec<char> = text.chars().collect();
    let mut chunks: Vec<String> = Vec::new();
    let mut index = 0;
    while index < letters.len() {
        if is_space(letters[index]) {
            let start = index;
            while index < letters.len() && is_space(letters[index]) {
                index += 1;
            }
            chunks.push(letters[start..index].iter().collect());
            continue;
        }
        let start = index;
        while index < letters.len() && !is_space(letters[index]) {
            index += 1;
        }
        // Split the word at every hyphen `_wordsep_re` accepts.
        let mut piece_start = start;
        let mut cursor = start;
        while cursor < index {
            if letters[cursor] == '-' {
                let mut run = 0;
                while cursor + run < index && letters[cursor + run] == '-' {
                    run += 1;
                }
                let before = cursor.checked_sub(1).map(|slot| letters[slot]);
                let after = letters.get(cursor + run).copied();
                let em_dash = run >= 2
                    && before.is_some_and(is_word_punct)
                    && after.is_some_and(|letter| letter.is_alphanumeric() || letter == '_');
                let hyphenated = run == 1
                    && before.is_some_and(is_letter)
                    && after.is_some_and(is_letter)
                    && letters.get(cursor + 1).map(|_| {
                        let next = letters.get(cursor + 2).copied();
                        next.is_some_and(is_letter) || next == Some('-')
                    }) != Some(false);
                if em_dash || hyphenated {
                    chunks.push(letters[piece_start..cursor + run].iter().collect());
                    piece_start = cursor + run;
                }
                cursor += run;
                continue;
            }
            cursor += 1;
        }
        if piece_start < index {
            chunks.push(letters[piece_start..index].iter().collect());
        }
    }
    chunks
}

fn is_space(letter: char) -> bool {
    matches!(letter, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ')
}

fn is_letter(letter: char) -> bool {
    letter.is_alphabetic() && !letter.is_numeric()
}

fn is_word_punct(letter: char) -> bool {
    letter.is_alphanumeric() || matches!(letter, '_' | '!' | '"' | '\'' | '&' | '.' | ',' | '?')
}

// ------------------------------------------------------------------ entry point

/// Print the usage and message argparse would print for a failure.
pub fn emit_failure(outcome: &Outcome) -> i32 {
    let width = width();
    match outcome {
        Outcome::Error { parser, message } => {
            let usage = usage_body(*parser, width);
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "usage: {usage}");
            let _ = writeln!(stderr, "{}: error: {message}", SPECS[*parser].prog);
            2
        }
        Outcome::NoCommand(parser) => {
            let text = help_text(*parser);
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(text.as_bytes());
            let _ = stdout.flush();
            2
        }
        Outcome::Help(parser) => {
            let text = help_text(*parser);
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(text.as_bytes());
            let _ = stdout.flush();
            0
        }
        Outcome::Silent => 2,
        Outcome::Parsed(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn dispatches_subcommands_to_the_deepest_parser() {
        match parse(&argv(&["inventory"])) {
            Outcome::Parsed(matches) => assert_eq!(matches.parser, 2),
            _ => panic!("inventory must parse"),
        }
        match parse(&argv(&["run", "status"])) {
            Outcome::Parsed(matches) => assert_eq!(matches.parser, 9),
            _ => panic!("run status must parse"),
        }
        assert!(matches!(parse(&argv(&[])), Outcome::NoCommand(0)));
        assert!(matches!(parse(&argv(&["run"])), Outcome::Silent));
    }

    #[test]
    fn stores_flags_values_and_appends() {
        match parse(&argv(&["preflight", "--check-network"])) {
            Outcome::Parsed(matches) => assert!(matches.flag("check_network")),
            _ => panic!("preflight must parse"),
        }
        match parse(&argv(&["preflight", "--repo", "/tmp/demo"])) {
            Outcome::Parsed(matches) => assert_eq!(matches.get("repo"), Some("/tmp/demo")),
            _ => panic!("preflight must parse"),
        }
        match parse(&argv(&[
            "run",
            "step",
            "RUN1",
            "--id",
            "s1",
            "--status",
            "done",
            "--evidence",
            "a",
            "--evidence",
            "b",
        ])) {
            Outcome::Parsed(matches) => {
                assert_eq!(matches.positional("run"), Some("RUN1"));
                assert_eq!(matches.get("id"), Some("s1"));
                assert_eq!(matches.all("evidence"), ["a", "b"]);
            }
            _ => panic!("run step must parse"),
        }
    }

    #[test]
    fn validates_integer_options_with_python_int_rules() {
        match parse(&argv(&["outdated", "--timeout", "42"])) {
            Outcome::Parsed(matches) => assert_eq!(matches.get("timeout"), Some("42")),
            _ => panic!("outdated must parse"),
        }
        match parse(&argv(&["outdated", "--timeout", "1_000"])) {
            Outcome::Parsed(matches) => assert_eq!(matches.get("timeout"), Some("1_000")),
            _ => panic!("underscored integer must parse"),
        }
        match parse(&argv(&["outdated", "--timeout", "abc"])) {
            Outcome::Error { message, .. } => {
                assert!(message.contains("invalid int value"), "{message}");
            }
            _ => panic!("non-integer timeout must fail"),
        }
    }

    #[test]
    fn suggests_the_closest_choice() {
        match parse(&argv(&["run", "start", "--mode", "planx"])) {
            Outcome::Error { message, .. } => {
                assert!(message.contains("invalid choice"), "{message}");
                assert!(message.contains("maybe you meant 'plan'"), "{message}");
            }
            _ => panic!("invalid mode must fail"),
        }
    }

    #[test]
    fn reports_missing_and_unknown_arguments_as_usage_errors() {
        match parse(&argv(&["classify"])) {
            Outcome::Error { message, .. } => {
                assert!(message.contains("required: --input"), "{message}");
            }
            _ => panic!("missing --input must fail"),
        }
        match parse(&argv(&["inventory", "--bogus"])) {
            Outcome::Error { message, .. } => {
                assert_eq!(message, "unrecognized arguments: --bogus");
            }
            _ => panic!("unknown flag must fail"),
        }
    }

    #[test]
    fn help_requests_exit_zero_and_render_the_usage() {
        assert!(matches!(parse(&argv(&["-h"])), Outcome::Help(0)));
        assert!(matches!(
            parse(&argv(&["inventory", "--help"])),
            Outcome::Help(2)
        ));
        let text = help_text(0);
        assert!(text.starts_with("usage: depup.py"), "{text}");
        assert!(text.contains("inventory"), "{text}");
        assert_eq!(emit_failure(&Outcome::Help(0)), 0);
        assert_eq!(emit_failure(&Outcome::NoCommand(0)), 2);
        assert_eq!(
            emit_failure(&Outcome::Error {
                parser: 0,
                message: "boom".to_string()
            }),
            2
        );
    }

    #[test]
    fn py_repr_str_quotes_and_escapes_like_python() {
        assert_eq!(py_repr_str("plain"), "'plain'");
        assert_eq!(py_repr_str("a'b"), "\"a'b\"");
        assert_eq!(py_repr_str("a\"b'c"), "'a\"b\\'c'");
        assert_eq!(py_repr_str("line\n\ttab"), "'line\\n\\ttab'");
        assert_eq!(py_repr_str("\u{1}"), "'\\x01'");
    }
}

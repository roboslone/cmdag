//! Command-line interface: parsing, help text, and validation of flags.

use std::path::PathBuf;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
cmdag - run tasks from a graph defined in tasks.toml

Usage: cmdag [OPTIONS] [PATTERN]...

Arguments:
  <PATTERN>...        Glob pattern(s) selecting tasks by name or alias.
                      Without patterns, lists all tasks.

Options:
  --spec <PATH>        Spec file (relative paths resolve against --dir; .toml inferred)
  --ui <ui>            Output mode: tui or json (default: auto; json when not a TTY)
  --show-tree <bool>   Show the task tree in the summary (tui)
  --show-output <bool> Show output blocks in the TUI
  --progress <bool>    Gradient progress bar under the TUI header (default: false)
  --alternate-screen  Use the full-screen alternate screen instead of the
                      default inline block on the normal screen
  --concurrency <N>    Max concurrent tasks, 0 = unlimited (default: 0)
  --log-dir <PATH>     Directory for execution logs
  --tail-lines <N>     Number of output lines kept per command/condition
  --dir <PATH>         Base directory for spec discovery/resolution and default
                      task working directory (default: current dir)
  -h, --help           Print this help and exit
  -V, --version        Print version and exit

Exit codes:
  0   success (or listing)
  1   a task failed, or a single interrupt
  2   no tasks selected for execution
  3   spec not found
  4   invalid CLI usage or invalid spec
  130 interrupted twice

Priority: CLI flags > spec options > defaults.
";

pub struct Cli {
    pub spec: Option<PathBuf>,
    pub ui: Option<String>,
    pub show_tree: Option<bool>,
    pub show_output: Option<bool>,
    pub progress: Option<bool>,
    pub alternate_screen: bool,
    pub concurrency: Option<usize>,
    pub log_dir: Option<PathBuf>,
    pub tail_lines: Option<usize>,
    pub dir: Option<PathBuf>,
    pub patterns: Vec<String>,
}

pub enum Parsed {
    Run(Cli),
    Help,
    Version,
}

pub struct CliError(pub String);

impl CliError {
    fn new(msg: impl Into<String>) -> Self {
        CliError(msg.into())
    }
}

fn take_value<I: Iterator<Item = String>>(
    name: &str,
    inline: Option<String>,
    args: &mut I,
) -> Result<String, CliError> {
    if let Some(value) = inline {
        return Ok(value);
    }
    match args.next() {
        Some(value) => Ok(value),
        None => Err(CliError::new(format!("option {name} requires a value"))),
    }
}

pub fn parse<I>(args: I) -> Result<Parsed, CliError>
where
    I: IntoIterator<Item = String>,
{
    let mut cli = Cli {
        spec: None,
        ui: None,
        show_tree: None,
        show_output: None,
        progress: None,
        alternate_screen: false,
        concurrency: None,
        log_dir: None,
        tail_lines: None,
        dir: None,
        patterns: Vec::new(),
    };

    let mut args = args.into_iter().peekable();
    let mut end_of_options = false;

    while let Some(arg) = args.next() {
        if end_of_options {
            cli.patterns.push(arg);
            continue;
        }

        match arg.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            "--" => {
                end_of_options = true;
                continue;
            }
            flag if flag.starts_with("--") => {
                let (name, inline) = match flag.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_string())),
                    None => (flag, None),
                };

                match name {
                    "--spec" => {
                        cli.spec = Some(PathBuf::from(take_value(name, inline, &mut args)?))
                    }
                    "--ui" => {
                        let value = take_value(name, inline, &mut args)?;
                        if value != "tui" && value != "json" {
                            let hint = if value == "plain" {
                                " (plain was removed; use json)"
                            } else {
                                ""
                            };
                            return Err(CliError::new(format!(
                                "invalid --ui value '{value}': expected 'tui' or 'json'{hint}"
                            )));
                        }
                        cli.ui = Some(value);
                    }
                    "--show-tree" | "--show-output" | "--progress" => {
                        let value = take_value(name, inline, &mut args)?;
                        let parsed = match value.as_str() {
                            "true" => true,
                            "false" => false,
                            _ => {
                                return Err(CliError::new(format!(
                                    "invalid {name} value '{value}': expected 'true' or 'false'"
                                )))
                            }
                        };
                        if name == "--show-tree" {
                            cli.show_tree = Some(parsed);
                        } else if name == "--show-output" {
                            cli.show_output = Some(parsed);
                        } else {
                            cli.progress = Some(parsed);
                        }
                    }
                    "--alternate-screen" => {
                        cli.alternate_screen = match inline {
                            Some(value) if value == "true" => true,
                            Some(value) if value == "false" => false,
                            Some(value) => {
                                return Err(CliError::new(format!(
                                    "invalid {name} value '{value}': expected 'true' or 'false'"
                                )))
                            }
                            None => true,
                        };
                    }
                    "--concurrency" | "--tail-lines" => {
                        let value = take_value(name, inline, &mut args)?;
                        let parsed = value.parse::<usize>().map_err(|_| {
                            CliError::new(format!(
                                "invalid {name} value '{value}': expected a non-negative integer"
                            ))
                        })?;
                        if name == "--concurrency" {
                            cli.concurrency = Some(parsed);
                        } else {
                            cli.tail_lines = Some(parsed);
                        }
                    }
                    "--log-dir" => {
                        cli.log_dir = Some(PathBuf::from(take_value(name, inline, &mut args)?))
                    }
                    "--dir" => cli.dir = Some(PathBuf::from(take_value(name, inline, &mut args)?)),
                    _ => {
                        return Err(CliError::new(format!(
                            "unknown option '{name}' (see --help)"
                        )))
                    }
                }
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(CliError::new(format!(
                    "unknown option '{flag}' (see --help)"
                )))
            }
            pattern => cli.patterns.push(pattern.to_string()),
        }
    }

    Ok(Parsed::Run(cli))
}

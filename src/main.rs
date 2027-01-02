mod cli;
mod env;
mod exec;
mod list;
mod options;
mod select;
mod spec;
mod summary;
mod tui;

use std::fs;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use cli::{Parsed, VERSION};
use spec::{ResolveError, Spec};

struct AppError {
    message: String,
    code: i32,
}

impl AppError {
    fn invalid(message: impl Into<String>) -> Self {
        AppError {
            message: message.into(),
            code: 4,
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        AppError {
            message: message.into(),
            code: 3,
        }
    }
}

type AppResult<T> = Result<T, AppError>;

fn run() -> AppResult<i32> {
    let parsed = cli::parse(std::env::args().skip(1)).map_err(|err| AppError::invalid(err.0))?;

    let cli = match parsed {
        Parsed::Help => {
            print!("{}", cli::HELP);
            return Ok(0);
        }
        Parsed::Version => {
            println!("cmdag {VERSION}");
            return Ok(0);
        }
        Parsed::Run(cli) => cli,
    };

    let cwd = std::env::current_dir().map_err(|err| {
        AppError::invalid(format!("failed to determine current directory: {err}"))
    })?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let base_dir = match &cli.dir {
        Some(dir) => {
            if dir.is_absolute() {
                dir.clone()
            } else {
                cwd.join(dir)
            }
        }
        None => cwd.clone(),
    };

    let spec_path = match spec::resolve(cli.spec.as_deref(), &base_dir, &cwd) {
        Ok(path) => path,
        Err(ResolveError::NotFound(reason)) => {
            return Err(AppError::not_found(format!("spec not found: {reason}")))
        }
        Err(ResolveError::NotAFile(path)) => {
            return Err(AppError::invalid(format!(
                "spec path is not a file: {path}"
            )))
        }
    };

    let contents = fs::read_to_string(&spec_path).map_err(|err| {
        AppError::invalid(format!(
            "failed to read spec {}: {err}",
            spec_path.display()
        ))
    })?;

    let spec: Spec = spec::parse_spec(&spec_path, &contents).map_err(AppError::invalid)?;

    if let Err(errors) = spec::validate(&spec) {
        for error in &errors {
            eprintln!("cmdag: error: {error}");
        }
        return Ok(4);
    }

    if cli.patterns.is_empty() {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        list::print_listing(&spec, &mut handle)
            .map_err(|err| AppError::invalid(format!("failed to write output: {err}")))?;
        return Ok(0);
    }

    match select::select(&spec, &cli.patterns) {
        Ok(order) => {
            let options = options::effective_options(&spec, &cli);
            let ui = options::ui_mode(&options.ui, std::io::stdout().is_terminal());
            let execution = exec::ExecutionOptions {
                log_dir: options.log_dir.clone(),
                run_id: uuid::Uuid::now_v7().to_string(),
                tail_lines: options.tail_lines,
                concurrency: options.concurrency,
                stdin_null: false,
                default_dir: cli.dir.as_ref().map(|dir| {
                    if dir.is_absolute() {
                        dir.clone()
                    } else {
                        cwd.join(dir)
                    }
                }),
            };
            if ui == options::UiMode::Tui {
                return Ok(tui::run_tui(
                    &spec,
                    &order,
                    execution,
                    options.show_tree,
                    options.show_output,
                    cli.alternate_screen,
                    &spec::display_path(&spec.path, home.as_deref())
                        .display()
                        .to_string(),
                    options.progress,
                ));
            }

            exec::set_plain(true);
            let engine = exec::Engine::new(&spec, &order, execution);
            let code = engine.run();

            Ok(code)
        }
        Err(select::SelectError::NoMatches) => Ok(2),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("cmdag: error: {}", err.message);
            ExitCode::from(err.code as u8)
        }
    }
}

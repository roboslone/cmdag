//! Spec discovery and TOML parsing.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Deserialize;

pub const SPEC_FILE_NAME: &str = "tasks.toml";
pub const CONFIG_DIR: &str = ".config/cmdag";
pub const DOTFILES_CONFIG_DIR: &str = ".config/dotfiles/cmdag";

#[derive(Debug, Clone)]
pub enum ResolveError {
    NotFound(String),
    NotAFile(String),
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // consumed by spec validation/execution in later chunks
pub struct Options {
    /// None means "auto" (tui when attached to a TTY, plain otherwise).
    pub ui: Option<String>,
    pub show_tree: bool,
    pub show_output: bool,
    pub progress: bool,
    /// 0 means no limit.
    pub concurrency: usize,
    pub log_dir: PathBuf,
    pub tail_lines: usize,
    /// None means the spec file's directory.
    pub dir: Option<String>,
    pub env: IndexMap<String, String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            ui: None,
            show_tree: false,
            show_output: false,
            progress: false,
            concurrency: 0,
            log_dir: PathBuf::from("/tmp/cmdag"),
            tail_lines: 5,
            dir: None,
            env: IndexMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // consumed by spec validation/execution in later chunks
pub struct Task {
    pub name: String,
    pub desc: Option<String>,
    pub cmds: Vec<String>,
    pub conditions: Vec<String>,
    pub aliases: Vec<String>,
    pub deps: Vec<String>,
    pub dir: Option<String>,
    pub env: IndexMap<String, String>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // consumed by selection/execution in later chunks
pub struct Spec {
    pub path: PathBuf,
    pub options: Options,
    pub tasks: IndexMap<String, Task>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawOptions {
    #[serde(default)]
    ui: Option<String>,
    #[serde(default, alias = "show-tree")]
    show_tree: Option<bool>,
    #[serde(default, alias = "show-output")]
    show_output: Option<bool>,
    #[serde(default, alias = "progress")]
    progress: Option<bool>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default, alias = "log-dir")]
    log_dir: Option<String>,
    #[serde(default, alias = "tail-lines")]
    tail_lines: Option<usize>,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    env: Option<IndexMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpec {
    #[serde(default)]
    options: RawOptions,
    #[serde(default)]
    tasks: IndexMap<String, RawTask>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTask {
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    cmd: Option<OneOrMany<String>>,
    #[serde(default)]
    alias: Option<OneOrMany<String>>,
    #[serde(default)]
    condition: Option<OneOrMany<String>>,
    #[serde(default)]
    dependencies: Option<OneOrMany<String>>,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    env: Option<IndexMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            OneOrMany::One(value) => vec![value],
            OneOrMany::Many(values) => values,
        }
    }
}

/// Resolve the spec path: explicit `--spec`, else discovery.
pub fn resolve(
    explicit: Option<&Path>,
    cwd: &Path,
    home: Option<&Path>,
) -> Result<PathBuf, ResolveError> {
    if let Some(path) = explicit {
        let meta =
            fs::metadata(path).map_err(|_| ResolveError::NotFound(path.display().to_string()))?;
        if meta.is_dir() {
            return Err(ResolveError::NotAFile(path.display().to_string()));
        }
        return Ok(path.to_path_buf());
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(cwd.join(SPEC_FILE_NAME));

    if let Some(home) = home {
        candidates.push(home.join(CONFIG_DIR).join(SPEC_FILE_NAME));
        candidates.push(home.join(DOTFILES_CONFIG_DIR).join(SPEC_FILE_NAME));
    }

    // Upward search from the current dir, max 10 hops (cwd itself is hop 0, already checked).
    for hop in 1..=10 {
        let ancestor = cwd.ancestors().nth(hop);
        match ancestor {
            Some(dir) => candidates.push(dir.join(SPEC_FILE_NAME)),
            None => break,
        }
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(ResolveError::NotFound(
        "searched current dir, $HOME/.config/cmdag, $HOME/.config/dotfiles/cmdag, and up to 10 parent dirs for tasks.toml"
            .to_string(),
    ))
}

/// Render a spec path for display, replacing a leading home directory with `~`.
pub fn display_path(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => PathBuf::from("~"),
        Ok(rest) => {
            let mut displayed = PathBuf::from("~");
            displayed.push(rest);
            displayed
        }
        Err(_) => path.to_path_buf(),
    }
}

/// Validate the whole spec: names/aliases, uniqueness, shadowing, unknown
/// dependencies and cycles. Returns all human-readable problems.
pub fn validate(spec: &Spec) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();

    for task in spec.tasks.values() {
        check_name(&task.name, "task name", &mut errors);
        for alias in &task.aliases {
            check_name(alias, "alias", &mut errors);
        }
    }

    // key -> (owner task, kind); detects duplicate aliases and shadowing.
    let mut owners: HashMap<String, (String, &'static str)> = HashMap::new();
    for task in spec.tasks.values() {
        owners
            .entry(task.name.clone())
            .or_insert_with(|| (task.name.clone(), "name"));
        for alias in &task.aliases {
            match owners.get(alias) {
                Some((_, "name")) => errors.push(format!(
                    "alias '{alias}' of task '{}' shadows task name '{alias}'",
                    task.name
                )),
                Some((owner, _)) if *owner == task.name => {
                    errors.push(format!("duplicate alias '{alias}' in task '{}'", task.name))
                }
                Some((owner, _)) => errors.push(format!(
                    "duplicate alias '{alias}' of task '{}' (already used by task '{owner}')",
                    task.name
                )),
                None => {
                    owners.insert(alias.clone(), (task.name.clone(), "alias"));
                }
            }
        }
    }

    // Resolve every task key/alias to its canonical task name.
    let mut index: HashMap<String, String> = HashMap::new();
    for task in spec.tasks.values() {
        index.insert(task.name.clone(), task.name.clone());
        for alias in &task.aliases {
            index.insert(alias.clone(), task.name.clone());
        }
    }

    let mut resolved: HashMap<String, Vec<String>> = HashMap::new();
    for task in spec.tasks.values() {
        let mut deps = Vec::new();
        for dep in &task.deps {
            match index.get(dep) {
                Some(target) => deps.push(target.clone()),
                None => errors.push(format!(
                    "task '{}' depends on unknown task or alias '{dep}'",
                    task.name
                )),
            }
        }
        resolved.insert(task.name.clone(), deps);
    }

    // Cycle detection (only meaningful once dependencies resolve).
    let mut color: HashMap<String, u8> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cycles: Vec<String> = Vec::new();
    for name in spec.tasks.keys() {
        if color.get(name).copied().unwrap_or(0) == 0 {
            visit_cycle(name, &resolved, &mut color, &mut stack, &mut cycles);
        }
    }
    for cycle in cycles {
        errors.push(format!("circular dependency: {cycle}"));
    }

    if let Some(ui) = &spec.options.ui {
        if ui != "tui" && ui != "plain" {
            errors.push(format!(
                "invalid ui value '{ui}' in [options]: expected 'tui' or 'plain'"
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn check_name(value: &str, kind: &str, errors: &mut Vec<String>) {
    if value.is_empty() {
        errors.push(format!("invalid {kind} '': must not be empty"));
        return;
    }
    let len = value.chars().count();
    if len > 128 {
        errors.push(format!(
            "invalid {kind} '{value}': length {len} exceeds 128 symbols"
        ));
        return;
    }
    for c in value.chars() {
        if c.is_control() {
            errors.push(format!(
                "invalid {kind} '{value}': contains control character"
            ));
            return;
        }
        if "*?[]{}".contains(c) {
            errors.push(format!(
                "invalid {kind} '{value}': contains glob metacharacter '{c}'"
            ));
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_cycle(
    name: &str,
    resolved: &HashMap<String, Vec<String>>,
    color: &mut HashMap<String, u8>,
    stack: &mut Vec<String>,
    cycles: &mut Vec<String>,
) {
    color.insert(name.to_string(), 1);
    stack.push(name.to_string());

    if let Some(deps) = resolved.get(name) {
        for dep in deps {
            match color.get(dep).copied().unwrap_or(0) {
                0 => visit_cycle(dep, resolved, color, stack, cycles),
                1 => {
                    let pos = stack.iter().position(|node| node == dep).unwrap_or(0);
                    let mut cycle: Vec<String> = stack[pos..].to_vec();
                    cycle.push(dep.clone());
                    let key = cycle.join(" -> ");
                    if !cycles.contains(&key) {
                        cycles.push(key);
                    }
                }
                _ => {}
            }
        }
    }

    stack.pop();
    color.insert(name.to_string(), 2);
}

pub fn parse_spec(path: &Path, contents: &str) -> Result<Spec, String> {
    let raw: RawSpec = toml::from_str(contents)
        .map_err(|err| format!("failed to parse {}: {err}", path.display()))?;

    let options = Options {
        ui: raw.options.ui,
        show_tree: raw.options.show_tree.unwrap_or(false),
        show_output: raw.options.show_output.unwrap_or(false),
        progress: raw.options.progress.unwrap_or(false),
        concurrency: raw.options.concurrency.unwrap_or(0),
        log_dir: raw
            .options
            .log_dir
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp/cmdag")),
        tail_lines: raw.options.tail_lines.unwrap_or(5),
        dir: raw.options.dir,
        env: raw.options.env.unwrap_or_default(),
    };

    let mut tasks = IndexMap::new();
    for (name, raw_task) in raw.tasks {
        tasks.insert(
            name.clone(),
            Task {
                name: name.clone(),
                desc: raw_task.desc,
                cmds: raw_task.cmd.map_or_else(Vec::new, |c| c.into_vec()),
                conditions: raw_task.condition.map_or_else(Vec::new, |c| c.into_vec()),
                aliases: raw_task.alias.map_or_else(Vec::new, |a| a.into_vec()),
                deps: raw_task
                    .dependencies
                    .map_or_else(Vec::new, |d| d.into_vec()),
                dir: raw_task.dir,
                env: raw_task.env.unwrap_or_default(),
            },
        );
    }

    Ok(Spec {
        path: path.to_path_buf(),
        options,
        tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_replaces_home_prefix_with_tilde() {
        let home = Path::new("/home/alice");
        assert_eq!(
            display_path(
                Path::new("/home/alice/.config/cmdag/tasks.toml"),
                Some(home)
            ),
            PathBuf::from("~/.config/cmdag/tasks.toml")
        );
        assert_eq!(
            display_path(Path::new("/home/alice"), Some(home)),
            PathBuf::from("~")
        );
        assert_eq!(
            display_path(Path::new("/tmp/tasks.toml"), Some(home)),
            PathBuf::from("/tmp/tasks.toml")
        );
        assert_eq!(
            display_path(Path::new("tasks.toml"), Some(home)),
            PathBuf::from("tasks.toml")
        );
    }
}

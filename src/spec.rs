//! Spec discovery and TOML parsing.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Deserialize;

pub const SPEC_FILE_NAME: &str = "tasks.toml";

#[derive(Debug, Clone)]
pub enum ResolveError {
    NotFound(String),
    NotAFile(String),
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // consumed by spec validation/execution in later chunks
pub struct Options {
    /// None means "auto" (tui when attached to a TTY, json otherwise).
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

/// Resolve the spec path: explicit `--spec` (relative to `base`, `.toml`
/// inferred), else `<base>/tasks.toml`. `base` is absolute; the returned path
/// is made relative to `cwd` when possible so display stays short. Fixed
/// per-user locations and upward searches are intentionally gone: `--dir`
/// (default cwd) is the only discovery root.
pub fn resolve(explicit: Option<&Path>, base: &Path, cwd: &Path) -> Result<PathBuf, ResolveError> {
    let resolved = match explicit {
        Some(path) => resolve_explicit(path, base)?,
        None => {
            let path = base.join(SPEC_FILE_NAME);
            match fs::metadata(&path) {
                Ok(meta) if meta.is_file() => path,
                Ok(meta) if meta.is_dir() => {
                    return Err(ResolveError::NotAFile(path.display().to_string()));
                }
                Ok(_) => return Err(ResolveError::NotFound(path.display().to_string())),
                Err(_) => {
                    return Err(ResolveError::NotFound(format!(
                        "searched {} for {SPEC_FILE_NAME}",
                        base.display()
                    )));
                }
            }
        }
    };
    match explicit {
        Some(path) if path.is_absolute() => Ok(resolved),
        _ => Ok(strip_prefix_cwd(&resolved, cwd)),
    }
}

fn resolve_explicit(explicit: &Path, base: &Path) -> Result<PathBuf, ResolveError> {
    let path = if explicit.is_absolute() {
        explicit.to_path_buf()
    } else {
        base.join(explicit)
    };
    // An explicit directory is invalid even when a sibling .toml exists; the
    // .toml inference only applies to non-directory paths.
    if fs::metadata(&path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Err(ResolveError::NotAFile(path.display().to_string()));
    }
    let candidates: Vec<PathBuf> = if path.extension().is_some() {
        vec![path.clone()]
    } else {
        // Prefer the conventional .toml name, then an extension-less file.
        vec![path.with_extension("toml"), path]
    };
    let mut directory = None;
    for candidate in &candidates {
        match fs::metadata(candidate) {
            Ok(meta) if meta.is_file() => return Ok(candidate.clone()),
            Ok(meta) if meta.is_dir() => directory = Some(candidate.clone()),
            Ok(_) => {}
            Err(_) => {}
        }
    }
    if let Some(directory) = directory {
        return Err(ResolveError::NotAFile(directory.display().to_string()));
    }
    Err(ResolveError::NotFound(format!(
        "spec '{}' not found (tried {})",
        explicit.display(),
        candidates
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

fn strip_prefix_cwd(path: &Path, cwd: &Path) -> PathBuf {
    match path.strip_prefix(cwd) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.to_path_buf(),
        Ok(_) => PathBuf::from("."),
        Err(_) => path.to_path_buf(),
    }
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
        if ui != "tui" && ui != "json" {
            let hint = if ui == "plain" {
                " (plain was removed; use json)"
            } else {
                ""
            };
            errors.push(format!(
                "invalid ui value '{ui}' in [options]: expected 'tui' or 'json'{hint}"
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

    #[test]
    fn resolve_relative_spec_uses_dir_and_infers_toml() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("dev.toml"), "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let resolved = resolve(Some(Path::new("dev")), &base, dir.path()).unwrap();
        assert_eq!(resolved, PathBuf::from("base/dev.toml"));
    }

    #[test]
    fn resolve_explicit_toml_extension_uses_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("dev.toml"), "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let resolved = resolve(Some(Path::new("dev.toml")), &base, dir.path()).unwrap();
        assert_eq!(resolved, PathBuf::from("base/dev.toml"));
    }

    #[test]
    fn resolve_absolute_spec_outside_cwd_stays_absolute() {
        let dir = tempfile::TempDir::new().unwrap();
        let cwd = dir.path().join("cwd");
        let base = dir.path().join("base");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&base).unwrap();
        let spec = dir.path().join("outside.toml");
        fs::write(&spec, "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let resolved = resolve(Some(&spec), &base, &cwd).unwrap();
        assert_eq!(resolved, spec);
    }

    #[test]
    fn resolve_no_spec_uses_base_tasks_toml() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("tasks.toml"), "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let resolved = resolve(None, &base, dir.path()).unwrap();
        assert_eq!(resolved, PathBuf::from("base/tasks.toml"));
    }

    #[test]
    fn resolve_missing_spec_reports_tried_paths() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();

        let error = resolve(Some(Path::new("nope")), &base, dir.path()).unwrap_err();
        match error {
            ResolveError::NotFound(message) => {
                assert!(message.contains("nope.toml"), "{message}");
                assert!(message.contains("nope"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn resolve_directory_is_not_a_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(base.join("dev")).unwrap();

        let error = resolve(Some(Path::new("dev")), &base, dir.path()).unwrap_err();
        assert!(
            matches!(error, ResolveError::NotAFile(_)),
            "expected NotAFile, got {error:?}"
        );
    }

    #[test]
    fn resolve_directory_with_toml_sibling_is_not_a_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(base.join("dev")).unwrap();
        fs::write(base.join("dev.toml"), "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let error = resolve(Some(Path::new("dev")), &base, dir.path()).unwrap_err();
        assert!(
            matches!(error, ResolveError::NotAFile(_)),
            "an explicit directory is invalid even with a .toml sibling, got {error:?}"
        );
    }

    #[test]
    fn resolve_prefers_toml_over_extensionless_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("dev"), "extensionless").unwrap();
        fs::write(base.join("dev.toml"), "[tasks.a]\ncmd = \"true\"\n").unwrap();

        let resolved = resolve(Some(Path::new("dev")), &base, dir.path()).unwrap();
        assert_eq!(resolved, PathBuf::from("base/dev.toml"));
    }

    #[test]
    fn resolve_extensionless_file_fallback() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().join("base");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("dev"), "extensionless").unwrap();

        let resolved = resolve(Some(Path::new("dev")), &base, dir.path()).unwrap();
        assert_eq!(resolved, PathBuf::from("base/dev"));
    }

    #[test]
    fn resolve_no_spec_does_not_search_parent() {
        let dir = tempfile::TempDir::new().unwrap();
        let cwd = dir.path().join("project");
        let base = cwd.join("base");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&base).unwrap();
        fs::write(
            cwd.parent().unwrap().join("tasks.toml"),
            "[tasks.a]\ncmd = \"true\"\n",
        )
        .unwrap();

        let error = resolve(None, &base, &cwd).unwrap_err();
        assert!(
            matches!(error, ResolveError::NotFound(_)),
            "parent spec should not be discovered, got {error:?}"
        );
    }
}

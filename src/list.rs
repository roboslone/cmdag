//! Plain listing of all tasks in the spec (alphabetical by name).

use std::io::{self, Write};

use crate::spec::Spec;

pub fn print_listing(spec: &Spec, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "Spec: {}", spec.path.display())?;
    writeln!(out, "Available tasks:")?;

    let mut names: Vec<&str> = spec.tasks.keys().map(String::as_str).collect();
    names.sort_unstable();

    for name in names {
        match spec.tasks.get(name).and_then(|task| task.desc.as_deref()) {
            Some(desc) => writeln!(out, "    {name}: {desc}")?,
            None => writeln!(out, "    {name}")?,
        }
    }

    Ok(())
}

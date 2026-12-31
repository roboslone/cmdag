//! Interactive TUI: live task graph, O/T toggles, scrolling, and a colored
//! summary after execution. The engine runs silently in a worker thread; this
//! module polls its snapshot and renders with crossterm.

use std::io::{self, IsTerminal, Write};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size, EnterAlternateScreen, LeaveAlternateScreen,
};
use indexmap::IndexMap;
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

use crate::exec::{
    self, format_duration, Engine, ExecutionOptions, LiveCommand, TaskResult, TaskStatus,
};
use crate::spec::Spec;
use crate::summary;

/// 10 fps loop for input/timer changes. The running marker animates at
/// ~2.5 fps, and rows are written full-width with trailing spaces (no
/// per-row clear) so slow/SSH terminals don't flash blank rows or flood the
/// link.
const FRAME_INTERVAL: Duration = Duration::from_millis(100);

const GREEN: &str = "32";
const YELLOW: &str = "33";
const RED: &str = "31";
const BLUE: &str = "34";
const WHITE: &str = "37";
const DIM: &str = "90";

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Reserved width for the right-aligned timer column. The timer is the only
/// element that changes width while running; keeping it in a fixed column means
/// its width changes cannot shift the task/command text or truncation.
const TIMER_WIDTH: usize = 16;

fn marker(status: TaskStatus, spinner: Option<usize>) -> String {
    match status {
        TaskStatus::Succeeded => "✔".to_string(),
        TaskStatus::Skipped => "\u{2013}".to_string(),
        TaskStatus::Failed => "✗".to_string(),
        TaskStatus::Running => match spinner {
            Some(frame) => SPINNER[frame % SPINNER.len()].to_string(),
            None => "⣟".to_string(),
        },
        TaskStatus::Pending => "·".to_string(),
    }
}

fn marker_color(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Succeeded => GREEN,
        TaskStatus::Skipped => YELLOW,
        TaskStatus::Failed => RED,
        TaskStatus::Running => BLUE,
        TaskStatus::Pending => WHITE,
    }
}

fn paint(color: &str, text: &str) -> String {
    format!("\x1b[{color}m{text}\x1b[0m")
}

fn command_label(raw: &str) -> String {
    const LIMIT: usize = 60;
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(LIMIT).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

/// Number of successfully completed commands. The running command and a failed
/// command are not completed; pending/skipped tasks have no completed commands.
fn completed_command_count(result: &TaskResult) -> usize {
    let total = result.all_commands.len();
    let completed = match result.status {
        TaskStatus::Pending | TaskStatus::Skipped => 0,
        TaskStatus::Running | TaskStatus::Succeeded => result.commands.len(),
        TaskStatus::Failed => result
            .commands
            .iter()
            .filter(|command| command.code == 0)
            .count(),
    };
    completed.min(total)
}

/// Counters are only shown for running/failed tasks; pending, skipped, and
/// succeeded tasks omit them.
fn task_counter(result: &TaskResult, completed: usize) -> Option<String> {
    let total = result.all_commands.len();
    if total == 0 || !matches!(result.status, TaskStatus::Running | TaskStatus::Failed) {
        return None;
    }
    Some(format!("[{}/{}]", completed.min(total), total))
}

fn task_line(
    result: &TaskResult,
    spinner: Option<usize>,
    width: usize,
    completed: usize,
) -> String {
    let timer = match result.status {
        TaskStatus::Pending => format_duration(Duration::ZERO),
        _ => format_duration(result.duration()),
    };
    let icon = paint(marker_color(result.status), &marker(result.status, spinner));
    let base = match task_counter(result, completed) {
        Some(counter) => format!("{icon} {counter} {}", result.name),
        None => format!("{icon} {}", result.name),
    };
    with_timer(&base, &timer, width)
}

fn command_line(command: &crate::exec::CommandResult, width: usize) -> String {
    let (marker, color) = if command.code == 0 {
        ("✔", GREEN)
    } else {
        ("✗", RED)
    };
    let label = command_label(&command.raw);
    let base = format!("    {} {}", paint(color, marker), label);
    with_timer(&base, &format_duration(command.duration), width)
}

fn pending_command_line(raw: &str, width: usize) -> String {
    let label = command_label(raw);
    let base = format!("    {} {}", paint(DIM, "·"), label);
    with_timer(&base, "", width)
}

fn output_lines(command: &crate::exec::CommandResult, indent: usize) -> Vec<String> {
    command
        .tail
        .iter()
        .map(|line| format!("{}{}", " ".repeat(indent), paint(DIM, line)))
        .collect()
}

/// Build the full screen (without scrolling) for the current state.
#[cfg(test)]
pub fn build_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    show_output: bool,
    width: usize,
) -> Vec<String> {
    render_lines(order, results, None, show_tree, show_output, None, width)
}

/// Build the screen including the command currently running for each task.
pub fn build_lines_with_current(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: &IndexMap<String, LiveCommand>,
    show_tree: bool,
    show_output: bool,
    spinner_frame: usize,
    width: usize,
) -> Vec<String> {
    render_lines(
        order,
        results,
        Some(current),
        show_tree,
        show_output,
        Some(spinner_frame),
        width,
    )
}

/// Visible width of a line, ignoring ANSI escape sequences.
fn visible_width(text: &str) -> usize {
    let mut width = 0;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if let Some(&next) = chars.peek() {
                if next == '[' {
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        chars.next();
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                } else {
                    chars.next();
                }
            }
        } else {
            width += 1;
        }
    }
    width
}

/// Append a right-aligned timer in a fixed terminal-width column. The command
/// head is truncated/padded to the remaining width, so a timer changing from
/// "0.0s" to "10.0s" cannot move or re-truncate the text before it.
fn with_timer(base: &str, timer: &str, width: usize) -> String {
    if width <= TIMER_WIDTH {
        return fit_line(base, width);
    }
    let head_width = width - TIMER_WIDTH;
    let head = fit_line(base, head_width);
    let pad = " ".repeat(head_width - visible_width(&head));
    let timer_col = format!("{timer:>TIMER_WIDTH$}");
    format!("{head}{pad}{timer_col}")
}

fn render_lines(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    current: Option<&IndexMap<String, LiveCommand>>,
    show_tree: bool,
    show_output: bool,
    spinner: Option<usize>,
    width: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    for name in order {
        let Some(result) = results.get(name) else {
            continue;
        };
        let live = current
            .and_then(|map| map.get(name))
            .filter(|_| result.status == TaskStatus::Running);
        let completed = completed_command_count(result);
        match result.status {
            TaskStatus::Skipped => {
                lines.push(task_line(result, spinner, width, completed));
            }
            _ => {
                lines.push(task_line(result, spinner, width, completed));
                if show_tree {
                    let total = result.all_commands.len();
                    let executed = result.commands.len().min(total);
                    let live_index = live.as_ref().filter(|_| executed < total).map(|_| executed);
                    for (index, raw) in result.all_commands.iter().enumerate() {
                        if index < executed {
                            let command = &result.commands[index];
                            lines.push(command_line(command, width));
                            let is_last_executed = index + 1 == executed;
                            let show_output = command.code != 0
                                || (result.status == TaskStatus::Running
                                    && show_output
                                    && is_last_executed);
                            if show_output {
                                lines.extend(output_lines(command, 4));
                            }
                        } else if Some(index) == live_index {
                            let live = live.as_ref().expect("live command");
                            lines.push(live_command_line(live, spinner, width));
                            if show_output {
                                let tail = live.tail_snapshot();
                                if !tail.is_empty() {
                                    lines.extend(live_output_lines(&tail, 4));
                                }
                            }
                        } else {
                            lines.push(pending_command_line(raw, width));
                        }
                    }
                } else if let Some(live) = live {
                    lines.push(live_command_line(live, spinner, width));
                    if show_output {
                        let tail = live.tail_snapshot();
                        if !tail.is_empty() {
                            lines.extend(live_output_lines(&tail, 4));
                        }
                    }
                } else if let Some(failed) =
                    result.commands.iter().find(|command| command.code != 0)
                {
                    lines.extend(output_lines(failed, 4));
                } else if result.status == TaskStatus::Running && show_output {
                    if let Some(last) = result.commands.last() {
                        if !last.tail.is_empty() {
                            lines.extend(output_lines(last, 4));
                        }
                    }
                }
            }
        }
    }
    lines
}

fn live_command_line(live: &LiveCommand, spinner: Option<usize>, width: usize) -> String {
    let label = command_label(&live.raw);
    let glyph = match spinner {
        Some(frame) => SPINNER[frame % SPINNER.len()],
        None => "⣟",
    };
    let base = format!("    {} {}", paint(BLUE, glyph), label);
    with_timer(&base, &format_duration(live.start.elapsed()), width)
}

fn live_output_lines(tail: &[String], indent: usize) -> Vec<String> {
    tail.iter()
        .map(|line| format!("{}{}", " ".repeat(indent), paint(DIM, line)))
        .collect()
}

/// Trim a pre-colored line to `width` visible cells, preserving ANSI escapes.
fn fit_line(line: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut visible = 0usize;
    let mut truncated = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if let Some(&next) = chars.peek() {
                if next == '[' {
                    out.push(next);
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        out.push(c);
                        chars.next();
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                } else if let Some(c) = chars.next() {
                    out.push(c);
                }
            }
            continue;
        }
        if visible >= width {
            truncated = true;
            break;
        }
        out.push(ch);
        visible += 1;
    }
    if truncated {
        out.push_str("\x1b[0m");
    }
    out
}

/// Convert SGR-colored text into ratatui spans, keeping the foreground colors
/// the current renderer emits. Other escape sequences are dropped: ratatui
/// draws cells, not escape sequences, so command output must be plain text or
/// SGR color for parity.
fn parse_ansi(line: &str) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::default();
    let mut text = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '[' {
            if !text.is_empty() {
                spans.push(Span::styled(text.clone(), style));
                text.clear();
            }
            let mut j = i + 2;
            let mut params = String::new();
            while j < chars.len() && !('\u{40}'..='\u{7e}').contains(&chars[j]) {
                params.push(chars[j]);
                j += 1;
            }
            if j < chars.len() {
                if chars[j] == 'm' {
                    if params.is_empty() || params == "0" {
                        style = Style::default();
                    } else {
                        for part in params.split(';') {
                            let code: u32 = part.parse().unwrap_or(0);
                            style = match code {
                                0 => Style::default(),
                                1 => style.add_modifier(Modifier::BOLD),
                                2 => style.add_modifier(Modifier::DIM),
                                3 => style.add_modifier(Modifier::ITALIC),
                                4 => style.add_modifier(Modifier::UNDERLINED),
                                30..=37 => style.fg(ansi_color(code - 30)),
                                39 => style.fg(Color::Reset),
                                90..=97 => style.fg(ansi_bright(code - 90)),
                                _ => style,
                            };
                        }
                    }
                }
                i = j + 1;
                continue;
            }
        }
        text.push(chars[i]);
        i += 1;
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    spans
}

fn ansi_color(index: u32) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        _ => Color::White,
    }
}

fn ansi_bright(index: u32) -> Color {
    match index {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

/// Index of the live command line, used to keep it in view.
fn live_line_index(lines: &[String], current: &IndexMap<String, LiveCommand>) -> Option<usize> {
    let live = current.values().last()?;
    let label = command_label(&live.raw);
    lines.iter().rposition(|line| line.contains(&label))
}

/// Poll for a second Ctrl+C while the engine is shutting down.
///
/// `run_tui` exits as soon as the engine reports its code, which can be
/// milliseconds after the first Ctrl+C. A second press in that window must
/// still be counted, so re-raise SIGINT and report success while the window
/// is open. Returns false when the window closes first.
fn drain_second_interrupt(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        if event::poll(remaining.min(Duration::from_millis(50))).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(key))
                    if key.kind == KeyEventKind::Press
                        && key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::SHIFT) =>
                {
                    // Re-raise so the engine's handler records the double
                    // interrupt; the caller exits 130 regardless.
                    unsafe {
                        libc::kill(std::process::id() as i32, libc::SIGINT);
                    }
                    return true;
                }
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }
}

/// Run the TUI until the engine finishes, then print the colored summary.
/// Returns the process exit code (4 if not attached to a TTY).
pub fn run_tui(
    spec: &Spec,
    order: &[String],
    execution: ExecutionOptions,
    initial_show_tree: bool,
    initial_show_output: bool,
) -> i32 {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!("cmdag: error: TUI requires an interactive terminal");
        return 4;
    }

    exec::set_plain(false);

    let engine = Arc::new(Engine::new(
        spec,
        order,
        exec::ExecutionOptions {
            stdin_null: true,
            ..execution
        },
    ));
    let (code_tx, code_rx) = mpsc::channel::<i32>();
    let engine_handle = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let code = engine.run();
            let _ = code_tx.send(code);
        })
    };

    let mut stdout = io::stdout();
    if enable_raw_mode().is_err() || execute!(stdout, EnterAlternateScreen, Hide).is_err() {
        let _ = disable_raw_mode();
        let _ = execute!(stdout, LeaveAlternateScreen, Show);
        return 4;
    }
    let mut terminal = match Terminal::new(CrosstermBackend::new(&mut stdout)) {
        Ok(terminal) => terminal,
        Err(_) => {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
            return 4;
        }
    };

    let mut show_tree = initial_show_tree;
    let mut show_output = initial_show_output;
    let mut offset = 0usize;
    let mut follow = true;
    let mut spinner_frame = 0usize;
    let mut have_frame = false;
    let mut interrupt_requested = false;
    let exit_code: i32 = loop {
        let (results, current) = engine.snapshot_live();
        let (cols, rows) = size().unwrap_or((80, 24));
        let width = usize::from(cols.max(1));
        let height = usize::from(rows.max(1));
        let lines = build_lines_with_current(
            order,
            &results,
            &current,
            show_tree,
            show_output,
            spinner_frame,
            width,
        );
        if follow {
            if let Some(index) = live_line_index(&lines, &current) {
                if index < offset || index + 1 > offset + height {
                    offset = index.saturating_sub(height / 2);
                }
            }
        }
        let max_offset = lines.len().saturating_sub(height);
        if offset > max_offset {
            offset = max_offset;
        }
        let end = (offset + height).min(lines.len());

        let visible: Vec<String> = lines[offset..end]
            .iter()
            .map(|line| fit_line(line, width))
            .collect();
        if !visible.is_empty() || !have_frame {
            let text: Text = visible
                .iter()
                .map(|line| Line::from(parse_ansi(line)))
                .collect();
            if terminal
                .draw(|frame| {
                    frame.render_widget(Paragraph::new(text), frame.area());
                })
                .is_err()
            {
                break 1;
            }
            have_frame = true;
        }

        if let Ok(code) = code_rx.try_recv() {
            if engine.double_interrupt() {
                break 130;
            }
            // The engine can finish between the two presses. Keep the loop
            // alive briefly so a second Ctrl+C that arrives during shutdown is
            // counted instead of landing after the process has exited.
            if interrupt_requested && drain_second_interrupt(Duration::from_millis(100)) {
                break 130;
            }
            break code;
        }

        if spinner_frame % 4 == 3 {
            spinner_frame = spinner_frame.wrapping_add(1);
        }

        if event::poll(FRAME_INTERVAL).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => match key.code {
                    KeyCode::Char('c')
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::SHIFT) =>
                    {
                        // Raw mode delivers Ctrl+C as a key, not SIGINT.
                        // Re-raise it so the existing interrupt handler and
                        // exit codes (1, then 130 on a second press) apply.
                        interrupt_requested = true;
                        unsafe {
                            libc::kill(std::process::id() as i32, libc::SIGINT);
                        }
                    }
                    KeyCode::Char('o') | KeyCode::Char('O') => show_output = !show_output,
                    KeyCode::Char('t') | KeyCode::Char('T') => show_tree = !show_tree,
                    KeyCode::Char('g') => follow = true,
                    KeyCode::Up | KeyCode::Char('k') => {
                        offset = offset.saturating_sub(1);
                        follow = false;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        offset += 1;
                        follow = false;
                    }
                    KeyCode::PageUp => {
                        offset = offset.saturating_sub(height / 2);
                        follow = false;
                    }
                    KeyCode::PageDown => {
                        offset += height / 2;
                        follow = false;
                    }
                    KeyCode::Home => {
                        offset = 0;
                        follow = false;
                    }
                    KeyCode::End => {
                        offset = usize::MAX;
                        follow = false;
                    }
                    _ => {}
                },
                Ok(Event::Resize(_, _)) => {}
                _ => {}
            }
        }
    };

    drop(terminal);
    let _ = execute!(stdout, LeaveAlternateScreen, Show);
    let _ = disable_raw_mode();

    let results = engine.snapshot();
    let mut out = io::stdout();
    let _ = summary::print_summary_colored(order, &results, show_tree, &mut out);
    let _ = out.flush();

    let _ = engine_handle.join();
    if engine.double_interrupt() {
        130
    } else {
        exit_code
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    fn command(code: i32, raw: &str, tail: &[&str]) -> crate::exec::CommandResult {
        crate::exec::CommandResult {
            index: 1,
            raw: raw.to_string(),
            code,
            duration: Duration::from_millis(10),
            log: PathBuf::from("/tmp/log"),
            tail: tail.iter().map(|line| line.to_string()).collect(),
            truncated: false,
        }
    }

    fn command_timed(
        code: i32,
        raw: &str,
        tail: &[&str],
        duration: Duration,
    ) -> crate::exec::CommandResult {
        let mut command = command(code, raw, tail);
        command.duration = duration;
        command
    }

    fn task(
        name: &str,
        status: TaskStatus,
        commands: Vec<crate::exec::CommandResult>,
    ) -> TaskResult {
        TaskResult {
            name: name.to_string(),
            status,
            start: Instant::now() - Duration::from_secs(2),
            end: Some(Instant::now()),
            conditions: Vec::new(),
            all_commands: commands.iter().map(|command| command.raw.clone()).collect(),
            commands,
        }
    }

    fn task_full(
        name: &str,
        status: TaskStatus,
        all_commands: &[&str],
        commands: Vec<crate::exec::CommandResult>,
    ) -> TaskResult {
        TaskResult {
            name: name.to_string(),
            status,
            start: Instant::now() - Duration::from_secs(2),
            end: Some(Instant::now()),
            conditions: Vec::new(),
            all_commands: all_commands.iter().map(|raw| (*raw).to_string()).collect(),
            commands,
        }
    }

    #[test]
    fn tree_shows_commands_and_failed_output_but_not_successful_output() {
        let mut results = IndexMap::new();
        results.insert(
            "ok".to_string(),
            task(
                "ok",
                TaskStatus::Succeeded,
                vec![command(0, "echo ok", &["ok-output"])],
            ),
        );
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![
                    command(0, "echo good", &["good-output"]),
                    command(1, "echo bad", &["bad-output"]),
                ],
            ),
        );

        let lines = build_lines(
            &["ok".to_string(), "bad".to_string()],
            &results,
            true,
            false,
            80,
        );
        let tree = |needle: &str| lines.iter().any(|line| line.contains(needle));

        assert!(tree("echo good"), "tree: {lines:#?}");
        assert!(tree("echo bad"), "tree: {lines:#?}");
        assert!(tree("bad-output"), "tree: {lines:#?}");
        assert!(
            !tree("ok-output"),
            "succeeded output should not render: {lines:#?}"
        );
        assert!(lines
            .iter()
            .any(|line| line.contains("echo good") && line.starts_with("    ")));
    }

    #[test]
    fn plain_view_hides_commands_and_shows_failed_output() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![command(1, "echo bad", &["bad-output"])],
            ),
        );

        let lines = build_lines(&["bad".to_string()], &results, false, false, 80);
        assert!(!lines.iter().any(|line| line.contains("echo bad")));
        assert!(lines.iter().any(|line| line.contains("bad-output")));
        assert!(lines
            .iter()
            .any(|line| line.starts_with("    ") && line.contains("bad-output")));
    }

    #[test]
    fn pending_and_skipped_commands_follow_status() {
        let mut results = IndexMap::new();
        results.insert(
            "pending".to_string(),
            task_full(
                "pending",
                TaskStatus::Pending,
                &["echo pending one", "echo pending two"],
                vec![],
            ),
        );
        results.insert(
            "skipped".to_string(),
            task_full(
                "skipped",
                TaskStatus::Skipped,
                &["echo skipped one", "echo skipped two"],
                vec![],
            ),
        );

        let lines = build_lines(
            &["pending".to_string(), "skipped".to_string()],
            &results,
            true,
            false,
            80,
        );
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

        let pending_task = stripped
            .iter()
            .find(|line| line.contains("pending"))
            .expect("pending task");
        assert!(
            !pending_task.contains('['),
            "pending task should not have a counter: {pending_task:?}"
        );
        assert!(stripped
            .iter()
            .any(|line| line.contains("    · echo pending one")));
        assert!(stripped
            .iter()
            .any(|line| line.contains("    · echo pending two")));

        let skipped_task = stripped
            .iter()
            .find(|line| line.contains("skipped"))
            .expect("skipped task");
        assert!(
            !skipped_task.contains('['),
            "skipped task should not have a counter: {skipped_task:?}"
        );
        assert!(!stripped
            .iter()
            .any(|line| line.contains("echo skipped one")));
        assert!(!stripped
            .iter()
            .any(|line| line.contains("echo skipped two")));
    }

    #[test]
    fn tree_shows_pending_commands_and_completed_counter() {
        let mut results = IndexMap::new();
        results.insert(
            "run".to_string(),
            task_full(
                "run",
                TaskStatus::Running,
                &["echo one", "echo two", "echo three"],
                vec![command(0, "echo one", &[])],
            ),
        );
        let mut current = IndexMap::new();
        current.insert(
            "run".to_string(),
            crate::exec::LiveCommand::test_new("run", "echo two"),
        );

        let lines =
            build_lines_with_current(&["run".to_string()], &results, &current, true, false, 0, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

        let task = stripped
            .iter()
            .find(|line| line.contains("run"))
            .expect("task");
        assert!(task.contains("[1/3] run"), "task: {task:?}");

        let one = stripped
            .iter()
            .find(|line| line.contains("echo one"))
            .expect("one");
        assert!(one.starts_with("    ✔ echo one"), "one: {one:?}");

        let two = stripped
            .iter()
            .find(|line| line.contains("echo two"))
            .expect("two");
        assert!(two.starts_with("    ⠋ echo two"), "two: {two:?}");

        let three = stripped
            .iter()
            .find(|line| line.contains("echo three"))
            .expect("three");
        assert!(three.starts_with("    · echo three"), "three: {three:?}");
        assert!(
            !three.contains("0.0s"),
            "pending timer should be blank: {three:?}"
        );

        let raw_three = lines
            .iter()
            .find(|line| line.contains("echo three"))
            .expect("raw three");
        assert!(
            raw_three.contains("\u{1b}[90m·"),
            "pending marker should be dim: {raw_three:?}"
        );
    }

    #[test]
    fn tree_shows_remaining_commands_pending_after_failure() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task_full(
                "bad",
                TaskStatus::Failed,
                &["echo one", "echo two", "echo three"],
                vec![
                    command(0, "echo one", &[]),
                    command(1, "echo two", &["bad-output"]),
                ],
            ),
        );

        let lines = build_lines(&["bad".to_string()], &results, true, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

        let task = stripped
            .iter()
            .find(|line| line.contains("bad"))
            .expect("task");
        assert!(task.contains("[1/3] bad"), "task: {task:?}");
        assert!(stripped
            .iter()
            .any(|line| line.starts_with("    ✔ echo one")));
        assert!(stripped
            .iter()
            .any(|line| line.starts_with("    ✗ echo two")));

        let three = stripped
            .iter()
            .find(|line| line.contains("echo three"))
            .expect("three");
        assert!(three.starts_with("    · echo three"), "three: {three:?}");
        assert!(
            !three.contains("0.0s"),
            "pending timer should be blank: {three:?}"
        );
    }

    #[test]
    fn counters_reflect_completed_commands_and_zero_command_tasks() {
        let cases: Vec<(TaskStatus, &[&str], Vec<crate::exec::CommandResult>, &str)> = vec![
            (
                TaskStatus::Running,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
                "[2/2]",
            ),
            (
                TaskStatus::Failed,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
                "[1/2]",
            ),
            (
                TaskStatus::Failed,
                &["echo one", "echo two"],
                vec![command(1, "echo one", &[])],
                "[0/2]",
            ),
        ];

        for (status, all_commands, commands, expected) in cases {
            let mut results = IndexMap::new();
            results.insert(
                "t".to_string(),
                task_full("t", status, all_commands, commands),
            );
            let lines = build_lines(&["t".to_string()], &results, true, false, 80);
            let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
            let task = stripped
                .iter()
                .find(|line| line.contains("t"))
                .expect("task");
            assert!(task.contains(expected), "{status:?}: {task:?}");
        }

        let mut results = IndexMap::new();
        results.insert(
            "zero".to_string(),
            task("zero", TaskStatus::Running, vec![]),
        );
        let lines = build_lines(&["zero".to_string()], &results, true, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
        let task = stripped
            .iter()
            .find(|line| line.contains("zero"))
            .expect("task");
        assert!(
            !task.contains('['),
            "zero-command task should not have a counter: {task:?}"
        );
        assert!(task.contains("zero"), "task: {task:?}");
    }

    #[test]
    fn counters_only_for_running_and_failed() {
        let mut results = IndexMap::new();
        results.insert(
            "ok".to_string(),
            task_full(
                "ok",
                TaskStatus::Succeeded,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            ),
        );
        results.insert(
            "pending".to_string(),
            task_full(
                "pending",
                TaskStatus::Pending,
                &["echo one", "echo two"],
                vec![],
            ),
        );
        results.insert(
            "skipped".to_string(),
            task_full(
                "skipped",
                TaskStatus::Skipped,
                &["echo one", "echo two"],
                vec![],
            ),
        );
        results.insert(
            "run".to_string(),
            task_full(
                "run",
                TaskStatus::Running,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            ),
        );
        results.insert(
            "bad".to_string(),
            task_full(
                "bad",
                TaskStatus::Failed,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(1, "echo two", &[])],
            ),
        );

        let order: Vec<String> = ["ok", "pending", "skipped", "run", "bad"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let lines = build_lines(&order, &results, true, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

        for name in ["ok", "pending", "skipped"] {
            let task = stripped
                .iter()
                .find(|line| line.contains(name))
                .expect("task");
            assert!(
                !task.contains('['),
                "{name} should not have a counter: {task:?}"
            );
        }

        let run = stripped
            .iter()
            .find(|line| line.contains("run"))
            .expect("run task");
        assert!(run.contains("[2/2] run"), "run: {run:?}");

        let bad = stripped
            .iter()
            .find(|line| line.contains("bad"))
            .expect("bad task");
        assert!(bad.contains("[1/2] bad"), "bad: {bad:?}");
    }

    #[test]
    fn counters_count_commands_not_conditions() {
        let mut result = task_full(
            "t",
            TaskStatus::Running,
            &["echo one", "echo two"],
            vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
        );
        result.conditions.push(command(0, "check", &[]));

        let mut results = IndexMap::new();
        results.insert("t".to_string(), result);
        let lines = build_lines(&["t".to_string()], &results, true, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
        let task = stripped
            .iter()
            .find(|line| line.contains("t"))
            .expect("task");
        assert!(task.contains("[2/2] t"), "task: {task:?}");
        assert!(
            !task.contains("[3/2]"),
            "conditions should not be counted: {task:?}"
        );
    }

    #[test]
    fn counters_appear_in_minimal_view_without_pending_commands() {
        let mut results = IndexMap::new();
        results.insert(
            "t".to_string(),
            task_full(
                "t",
                TaskStatus::Running,
                &["echo one", "echo two"],
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            ),
        );

        let lines = build_lines(&["t".to_string()], &results, false, false, 80);
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();
        let task = stripped
            .iter()
            .find(|line| line.contains("t"))
            .expect("task");
        assert!(task.contains("[2/2] t"), "task: {task:?}");
        assert!(!lines.iter().any(|line| line.contains("echo one")));
        assert!(!lines.iter().any(|line| line.contains("echo two")));
    }

    #[test]
    fn running_task_output_follows_show_output() {
        let mut results = IndexMap::new();
        results.insert(
            "run".to_string(),
            task(
                "run",
                TaskStatus::Running,
                vec![command(0, "echo running", &["running-output"])],
            ),
        );

        let hidden = build_lines(&["run".to_string()], &results, false, false, 80);
        assert!(!hidden.iter().any(|line| line.contains("running-output")));

        let shown = build_lines(&["run".to_string()], &results, false, true, 80);
        assert!(shown.iter().any(|line| line.contains("running-output")));
    }

    #[test]
    fn running_marker_animates_across_frames() {
        let mut results = IndexMap::new();
        results.insert("run".to_string(), task("run", TaskStatus::Running, vec![]));
        let order = ["run".to_string()];
        let empty: IndexMap<String, LiveCommand> = IndexMap::new();

        let frames: Vec<String> = (0..12)
            .map(|frame| {
                build_lines_with_current(&order, &results, &empty, true, false, frame, 80)
                    .join("\n")
            })
            .collect();

        assert!(frames[0].contains("⠋"), "frame 0: {}", frames[0]);
        assert!(frames[1].contains("⠙"), "frame 1: {}", frames[1]);
        assert_ne!(frames[0], frames[1]);
    }

    #[test]
    fn pending_tasks_always_show_a_timer() {
        let mut results = IndexMap::new();
        results.insert("p".to_string(), task("p", TaskStatus::Pending, vec![]));

        let lines = build_lines(&["p".to_string()], &results, true, false, 80);
        let line = lines
            .iter()
            .find(|line| line.contains("p"))
            .expect("pending");
        assert!(line.contains("0.0s"), "{line:?}");
    }

    #[test]
    fn tree_output_indent_is_four_spaces() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![command(1, "echo bad", &["bad-output"])],
            ),
        );

        let lines = build_lines(&["bad".to_string()], &results, true, false, 80);
        let output = lines
            .iter()
            .find(|line| line.contains("bad-output"))
            .expect("failed output");

        assert!(output.starts_with("    "), "{output:?}");
        assert!(!output.starts_with("        "), "{output:?}");
    }

    #[test]
    fn tree_layout_uses_four_spaces_and_no_padded_columns() {
        let mut results = IndexMap::new();
        results.insert(
            "a".to_string(),
            task(
                "a",
                TaskStatus::Succeeded,
                vec![command(0, "echo one", &[]), command(0, "echo two", &[])],
            ),
        );
        results.insert(
            "c".to_string(),
            task(
                "c",
                TaskStatus::Failed,
                vec![command(1, "echo bad", &["bad-output"])],
            ),
        );

        let lines = build_lines(
            &["a".to_string(), "c".to_string()],
            &results,
            true,
            false,
            80,
        );
        let stripped: Vec<String> = lines.iter().map(|line| strip_ansi(line)).collect();

        let one = stripped
            .iter()
            .find(|line| line.contains("echo one"))
            .expect("echo one");
        assert!(one.starts_with("    ✔ echo one"), "echo one: {one:?}");
        assert_eq!(visible_width(one), 80);
        assert!(
            one.ends_with(&format!("{:>16}", "0.0s")),
            "timer not right-aligned: {one:?}"
        );

        let bad = stripped
            .iter()
            .find(|line| line.contains("bad-output"))
            .expect("bad output");
        assert_eq!(bad, "    bad-output");

        let a = stripped
            .iter()
            .find(|line| line.starts_with("✔ a"))
            .expect("task a");
        assert!(a.starts_with("✔ a"), "task line: {a:?}");
        assert_eq!(visible_width(a), 80);
        assert!(
            a.ends_with(&format!("{:>16}", "2.0s")),
            "task timer not right-aligned: {a:?}"
        );
    }

    #[test]
    fn timers_are_right_aligned_and_do_not_shift_content() {
        let build = |duration: Duration| {
            let mut results = IndexMap::new();
            results.insert(
                "t".to_string(),
                task(
                    "t",
                    TaskStatus::Succeeded,
                    vec![command_timed(0, "echo work", &[], duration)],
                ),
            );
            let lines = build_lines(&["t".to_string()], &results, true, false, 80);
            lines
                .into_iter()
                .find(|line| line.contains("echo work"))
                .expect("command line")
        };

        let short = strip_ansi(&build(Duration::from_millis(10)));
        let long = strip_ansi(&build(Duration::from_millis(12_300)));

        assert_eq!(visible_width(&short), 80);
        assert_eq!(visible_width(&long), 80);
        assert_eq!(
            &short[..short.len() - TIMER_WIDTH],
            &long[..long.len() - TIMER_WIDTH],
            "timer width changed the head/content before it"
        );
        assert!(short.ends_with(&format!("{:>16}", "0.0s")));
        assert!(long.ends_with(&format!("{:>16}", "12.3s")));
        assert!(short.starts_with("    ✔ echo work"));
        assert!(long.starts_with("    ✔ echo work"));
    }

    fn strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                if let Some(&next) = chars.peek() {
                    if next == '[' {
                        chars.next();
                        while let Some(&c) = chars.peek() {
                            chars.next();
                            if ('\u{40}'..='\u{7e}').contains(&c) {
                                break;
                            }
                        }
                    } else {
                        chars.next();
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn fit_line_truncates_visible_width_and_keeps_ansi() {
        let line = "\x1b[32mabcdef\x1b[0m";
        let fitted = fit_line(line, 4);

        assert_eq!(visible_width(&fitted), 4);
        assert!(fitted.starts_with("\x1b[32m"));
        assert!(fitted.contains("abcd"));
        assert!(!fitted.contains("ef"));
        assert!(fitted.ends_with("\x1b[0m"));
    }

    fn visible_width(text: &str) -> usize {
        let mut width = 0;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                if let Some(&next) = chars.peek() {
                    if next == '[' {
                        chars.next();
                        while let Some(&c) = chars.peek() {
                            chars.next();
                            if ('\u{40}'..='\u{7e}').contains(&c) {
                                break;
                            }
                        }
                    } else {
                        chars.next();
                    }
                }
            } else {
                width += 1;
            }
        }
        width
    }

    fn render_ratatui(lines: &[String], width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let text: ratatui::text::Text = lines
            .iter()
            .map(|line| ratatui::text::Line::from(parse_ansi(line)))
            .collect();
        terminal
            .draw(|frame| {
                frame.render_widget(ratatui::widgets::Paragraph::new(text), frame.area());
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..height {
            for x in 0..width {
                out.push_str(buffer[(x, y)].symbol());
            }
            if y + 1 < height {
                out.push('\n');
            }
        }
        out
    }

    fn assert_frame_matches(lines: &[String], width: usize) {
        let height = 24u16;
        let mut expected: Vec<String> = lines
            .iter()
            .take(height as usize)
            .map(|line| {
                let fitted = fit_line(&strip_ansi(line), width);
                let pad = width - visible_width(&fitted);
                format!("{fitted}{}", " ".repeat(pad))
            })
            .collect();
        expected.resize(height as usize, " ".repeat(width));
        let actual = render_ratatui(lines, width as u16, height);
        assert_eq!(
            actual,
            expected.join("\n"),
            "frame mismatch at width {width}"
        );
    }

    #[test]
    fn spike_ratatui_matches_current_frame_text() {
        let mut results = IndexMap::new();
        results.insert(
            "done".to_string(),
            task(
                "done",
                TaskStatus::Succeeded,
                vec![command(0, "echo done", &["done-output"])],
            ),
        );
        results.insert(
            "work".to_string(),
            task_full(
                "work",
                TaskStatus::Running,
                &["echo first", "sleep 5"],
                vec![command(0, "echo first", &["first-output"])],
            ),
        );
        let mut current = IndexMap::new();
        current.insert(
            "work".to_string(),
            crate::exec::LiveCommand::test_new("sleep 5", "sleep 5"),
        );
        let order = vec!["done".to_string(), "work".to_string()];

        for &width in &[40usize, 80, 120] {
            let lines = build_lines_with_current(&order, &results, &current, true, true, 0, width);
            assert_frame_matches(&lines, width);
        }
    }

    #[test]
    fn spike_ratatui_matches_plain_failed_view() {
        let mut results = IndexMap::new();
        results.insert(
            "bad".to_string(),
            task(
                "bad",
                TaskStatus::Failed,
                vec![
                    command(0, "echo good", &["good-output"]),
                    command(1, "echo bad", &["bad-output"]),
                ],
            ),
        );
        let current = IndexMap::new();
        let order = vec!["bad".to_string()];

        for &width in &[40usize, 80, 120] {
            let lines = build_lines_with_current(&order, &results, &current, false, true, 0, width);
            assert_frame_matches(&lines, width);
        }
    }

    #[test]
    fn spike_ratatui_preserves_sgr_colors() {
        use ratatui::backend::TestBackend;

        let line = "\x1b[32mgreen\x1b[0m \x1b[91mbright\x1b[0m";
        let backend = TestBackend::new(20, 1);
        let mut terminal = Terminal::new(backend).unwrap();
        let text: Text = Text::from(Line::from(parse_ansi(line)));
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new(text), frame.area());
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        assert_eq!(buffer[(0, 0)].fg, Color::Green);
        assert_eq!(buffer[(6, 0)].fg, Color::LightRed);
    }
}

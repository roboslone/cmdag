//! Terminal setup, the event loop, input handling, and exit codes.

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
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

use super::model::{build_header, build_lines_with_current, fit_line, live_line_index};
use super::render::to_text;
use crate::exec::{self, Engine, ExecutionOptions};
use crate::spec::Spec;
use crate::summary;

const FRAME_INTERVAL: Duration = Duration::from_millis(100);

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

    let run_id = execution.run_id.clone();
    let spec_path = spec.path.display().to_string();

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
        let header = build_header(&results, &run_id, &spec_path, width);
        let list_height = height.saturating_sub(1);
        if follow {
            if let Some(index) = live_line_index(&lines, &current) {
                if index < offset || index + 1 > offset + list_height {
                    offset = index.saturating_sub(list_height / 2);
                }
            }
        }
        let max_offset = lines.len().saturating_sub(list_height);
        if offset > max_offset {
            offset = max_offset;
        }
        let end = (offset + list_height).min(lines.len());

        let visible: Vec<String> = lines[offset..end]
            .iter()
            .map(|line| fit_line(line, width))
            .collect();
        let text = to_text(&visible);
        if terminal
            .draw(|frame| {
                let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)])
                    .split(frame.area());
                let header_line = Line::from(Span::styled(
                    header.as_str(),
                    Style::default().fg(Color::DarkGray),
                ));
                frame.render_widget(Paragraph::new(header_line), chunks[0]);
                frame.render_widget(Paragraph::new(text), chunks[1]);
            })
            .is_err()
        {
            break 1;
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

        spinner_frame = spinner_frame.wrapping_add(1);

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
    let (cols, _) = size().unwrap_or((80, 24));
    let width = usize::from(cols.max(1));
    let header = build_header(&results, &run_id, &spec_path, width);
    let mut out = io::stdout();
    let _ = summary::print_summary(order, &results, show_tree, &header, &mut out);
    let _ = out.flush();

    let _ = engine_handle.join();
    if engine.double_interrupt() {
        130
    } else {
        exit_code
    }
}

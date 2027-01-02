//! Terminal setup, the event loop, input handling, and exit codes.
//!
//! The default is the normal screen: a fixed-height inline block anchored below
//! the cursor, with the alternate screen available only through
//! `--alternate-screen`.

use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crossterm::cursor::{position as cursor_position, Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size, Clear, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::graph::{
    self, live_line_index, FailedOutputPolicy, GraphOptions, TreeCommands, OUTPUT_TAIL_LINES,
};
use super::model::{build_header, structural_max};
use super::state::TuiState;
use crate::event::Event as EngineEvent;
use crate::exec::{self, Engine, ExecutionOptions, TaskResult, TaskStatus};
use crate::spec::Spec;
use crate::summary;

const FRAME_INTERVAL: Duration = Duration::from_millis(100);

static SIGTERM_RECEIVED: AtomicBool = AtomicBool::new(false);
static SIGHUP_RECEIVED: AtomicBool = AtomicBool::new(false);

/// Async-signal-safe handler: only sets a flag. The loop notices it and runs
/// the normal cleanup path (no summary, exit 128+n).
unsafe extern "C" fn note_signal(sig: libc::c_int) {
    match sig {
        libc::SIGTERM => {
            SIGTERM_RECEIVED.store(true, Ordering::SeqCst);
        }
        libc::SIGHUP => {
            SIGHUP_RECEIVED.store(true, Ordering::SeqCst);
        }
        _ => {}
    }
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            note_signal as *const () as libc::sighandler_t,
        );
        libc::signal(libc::SIGHUP, note_signal as *const () as libc::sighandler_t);
    }
}

fn restore_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        libc::signal(libc::SIGHUP, libc::SIG_DFL);
    }
}

type TuiTerminal = Terminal<CrosstermBackend<io::Stdout>>;

/// Which terminal UI the process is using.
enum Screen {
    /// Opt-in full-screen alternate screen (the pre-refactor behavior).
    Alternate,
    /// Default inline block, top-anchored below the cursor.
    Inline { start_y: u16 },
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

/// Target inline viewport, scrolling the terminal up when the block would
/// otherwise be capped by the bottom row.
///
/// The block starts below the cursor (`start_y`). If the header plus the
/// structural height does not fit in the rows below it, scroll up by the
/// deficit (never past row 0) so the block can grow upward; the prior content
/// moves into scrollback and the block gets the rows it needs. Returns the
/// new start row and rect. When the block cannot fit even at row 0 it uses
/// the full terminal height.
pub(crate) fn resolve_inline_viewport(
    start_y: u16,
    cols: u16,
    rows: u16,
    structural: usize,
) -> (u16, Rect) {
    let wanted = u16::try_from(structural)
        .map(|lines| lines.saturating_add(1))
        .unwrap_or(u16::MAX);
    let available = rows.saturating_sub(start_y);
    if wanted <= available {
        return (start_y, Rect::new(0, start_y, cols, wanted));
    }
    let scroll = wanted.saturating_sub(available).min(start_y);
    let new_start = start_y - scroll;
    let height = wanted.min(rows.saturating_sub(new_start));
    (new_start, Rect::new(0, new_start, cols, height))
}

/// Fallback viewport when the terminal cannot be scrolled (e.g. stdout error):
/// cap the block to the rows below `start_y` without moving content.
fn capped_inline_rect(cols: u16, rows: u16, start_y: u16, structural: usize) -> Rect {
    let start_y = start_y.min(rows.saturating_sub(1));
    let available = rows.saturating_sub(start_y);
    let wanted = u16::try_from(structural)
        .map(|lines| lines.saturating_add(1))
        .unwrap_or(u16::MAX);
    Rect::new(0, start_y, cols, wanted.min(available).max(1))
}

/// Scroll the terminal up by `lines` rows and put the cursor on the last
/// prior-content row (`cursor_row`).
///
/// Printing newlines on the bottom row scrolls the viewport up and keeps the
/// cursor on the last row; moving it back leaves the prior content above the
/// new block origin. The scrolled-off rows land in scrollback.
fn scroll_inline_up(rows: u16, lines: u16, cursor_row: u16) -> io::Result<()> {
    if lines == 0 {
        return Ok(());
    }
    let mut stdout = io::stdout();
    execute!(stdout, MoveTo(0, rows - 1))?;
    for _ in 0..lines {
        stdout.write_all(b"\n")?;
    }
    execute!(stdout, MoveTo(0, cursor_row))?;
    stdout.flush()
}

/// Structural height plus the live output tail reserved when output is on and
/// a task is running. The model renders up to `OUTPUT_TAIL_LINES` lines for the
/// running command; without this reserve the fixed block is too short and
/// pushes the live output out of view. Failed/older output still scrolls.
fn reserved_structural(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    show_output: bool,
) -> usize {
    let mut lines = structural_max(order, results, show_tree);
    if show_output
        && results
            .values()
            .any(|result| result.status == TaskStatus::Running)
    {
        lines += OUTPUT_TAIL_LINES;
    }
    lines
}

fn structural_with_progress(
    order: &[String],
    results: &IndexMap<String, TaskResult>,
    show_tree: bool,
    show_output: bool,
    progress: bool,
) -> usize {
    reserved_structural(order, results, show_tree, show_output) + usize::from(progress)
}

/// Clear the physical rows of `rect`, scoped to the inline block. Used when
/// shrinking the viewport so rows outside the new viewport do not retain stale
/// cells from the old block. Content above/below the block is untouched.
fn clear_rect(rect: Rect) -> io::Result<()> {
    let mut stdout = io::stdout();
    for y in rect.top()..rect.bottom() {
        execute!(
            stdout,
            MoveTo(rect.left(), y),
            Clear(ClearType::CurrentLine)
        )?;
    }
    stdout.flush()
}

/// Apply a resize, rebuilding the terminal when the width shrinks.
///
/// `Terminal::resize` clears the whole screen when the width shrinks (to avoid
/// wrapping artifacts), which would discard the content above the inline block.
/// Rebuilding keeps the clear scoped to the old block instead. The alternate
/// screen is full-screen, so ratatui's own resize is fine there.
fn apply_resize(
    terminal: &mut TuiTerminal,
    screen: &mut Screen,
    viewport: &mut Rect,
    cols: u16,
    rows: u16,
    structural: usize,
) -> io::Result<()> {
    let Screen::Inline { start_y } = screen else {
        terminal.autoresize()?;
        *viewport = Rect::new(0, 0, cols, rows);
        return Ok(());
    };
    let (new_start, desired) = resolve_inline_viewport(*start_y, cols, rows, structural);
    if new_start < *start_y {
        // The block would be capped by the bottom row: scroll the terminal up
        // and rebuild at the new origin so the taller block is drawn above
        // the prior content (which moved into scrollback). Clear the new
        // viewport so no stale block cells remain below the new one.
        let scroll = *start_y - new_start;
        scroll_inline_up(rows, scroll, new_start.saturating_sub(1))?;
        let mut rebuilt = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(desired),
            },
        )?;
        // Clear the new viewport so no stale block cells survive where the
        // new lines are shorter than the old ones.
        rebuilt.clear()?;
        // If the old block was clipped by the resize and the scroll is large,
        // the terminal may have shifted the old block up a row; clear the row
        // above the new viewport so no stale block header remains.
        if viewport.bottom() > rows
            && new_start.saturating_add(desired.height) == rows
            && scroll > 2
        {
            execute!(
                io::stdout(),
                MoveTo(0, new_start.saturating_sub(1)),
                Clear(ClearType::CurrentLine)
            )?;
            io::stdout().flush()?;
        }
        *terminal = rebuilt;
        *start_y = new_start;
        *viewport = desired;
        return Ok(());
    }
    if desired == *viewport {
        return Ok(());
    }
    if desired.width < viewport.width {
        let _ = terminal.clear();
        let rebuilt = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(desired),
            },
        )?;
        *terminal = rebuilt;
    } else {
        if desired.height < viewport.height {
            // Ratatui's resize clears only the new viewport. When the block
            // shrinks, the old rows below it are outside the new viewport and
            // would keep stale cells from the old block, so clear the old
            // block first (scoped to the block, not the whole screen).
            clear_rect(*viewport)?;
        }
        terminal.resize(desired)?;
    }
    *viewport = desired;
    Ok(())
}

/// Progress bar with a failure color: the filled portion is solid red when
/// `failed`, unfilled cells stay dark gray. The fill percentage is unchanged.
pub(crate) fn progress_line_with_status(
    done: usize,
    total: usize,
    width: usize,
    failed: bool,
) -> Line<'static> {
    let width = width.max(1);
    let fraction = if total == 0 {
        0.0
    } else {
        done as f64 / total as f64
    };
    let filled = (fraction * width as f64).round().clamp(0.0, width as f64) as usize;
    // Fixed gradient across the whole bar: position `i` always uses the same
    // filled color, independent of how much of the bar is filled. On failure
    // the filled prefix is red instead of the gradient.
    let filled_colors: Vec<Color> = (0..width)
        .map(|index| {
            if failed {
                Color::Rgb(255, 0, 0)
            } else {
                let t = if width > 1 {
                    index as f64 / (width - 1) as f64
                } else {
                    0.0
                };
                gradient_color(t)
            }
        })
        .collect();
    let mut spans = Vec::with_capacity(width);
    for (index, color) in filled_colors.into_iter().enumerate() {
        let color = if index < filled {
            color
        } else {
            Color::DarkGray
        };
        spans.push(Span::styled("―", Style::default().fg(color)));
    }
    Line::from(spans)
}

fn gradient_color(t: f64) -> Color {
    let t = t.clamp(0.0, 1.0);
    let (r, g, b) = if t < 0.5 {
        lerp_rgb((0, 120, 255), (0, 220, 255), t * 2.0)
    } else {
        lerp_rgb((0, 220, 255), (0, 220, 80), (t - 0.5) * 2.0)
    };
    Color::Rgb(r, g, b)
}

fn lerp_rgb(from: (u8, u8, u8), to: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let channel = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
    (
        channel(from.0, to.0),
        channel(from.1, to.1),
        channel(from.2, to.2),
    )
}

fn draw_frame(
    terminal: &mut TuiTerminal,
    lines: &[Line<'static>],
    header: &str,
    progress: Option<(usize, usize)>,
    progress_width: usize,
    progress_failed: bool,
) -> io::Result<()> {
    terminal.draw(|frame| {
        let chunks = if progress.is_some() {
            Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(frame.area())
        } else {
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(frame.area())
        };
        let header_line = Line::from(Span::styled(
            header.to_string(),
            Style::default().fg(Color::DarkGray),
        ));
        frame.render_widget(Paragraph::new(header_line), chunks[0]);
        if let Some((done, total)) = progress {
            let bar = progress_line_with_status(done, total, progress_width, progress_failed);
            frame.render_widget(Paragraph::new(bar), chunks[1]);
        }
        let graph_chunk = if progress.is_some() {
            chunks[2]
        } else {
            chunks[1]
        };
        frame.render_widget(Paragraph::new(Text::from(lines.to_vec())), graph_chunk);
    })?;
    Ok(())
}

/// Run the TUI until the engine finishes, then print the colored summary.
/// Returns the process exit code (4 if not attached to a TTY or the cursor
/// position cannot be determined for the inline UI).
#[allow(clippy::too_many_arguments)]
pub fn run_tui(
    spec: &Spec,
    order: &[String],
    execution: ExecutionOptions,
    initial_show_tree: bool,
    initial_show_output: bool,
    alternate_screen: bool,
    spec_display: &str,
    progress: bool,
) -> i32 {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!("cmdag: error: TUI requires an interactive terminal");
        return 4;
    }

    install_signal_handlers();

    let run_id = execution.run_id.clone();
    let spec_path = spec_display;

    let engine = Arc::new(Engine::new(
        spec,
        order,
        exec::ExecutionOptions {
            stdin_null: true,
            ..execution
        },
    ));

    // The inline block starts at the cursor row (immediately after the prior
    // output), so there is no blank separator. The summary is printed at the
    // same row on exit, so its header has no blank line above it. The
    // alternate screen is full-screen and does not need this.
    let start_y = if alternate_screen {
        0
    } else {
        match cursor_position() {
            Ok((_, row)) => row,
            Err(err) => {
                eprintln!("cmdag: error: cannot determine the cursor position: {err}");
                eprintln!("cmdag: error: use --alternate-screen for a full-screen TUI");
                return 4;
            }
        }
    };

    let (tx, rx) = mpsc::channel::<EngineEvent>();
    let engine_handle = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let _ = engine.run(tx);
        })
    };

    let mut state = TuiState::new(execution.tail_lines);
    loop {
        match rx.recv() {
            Ok(event) => {
                let started = matches!(event, EngineEvent::RunStarted(_));
                state.apply(event);
                if started || state.finished() {
                    break;
                }
            }
            Err(_) => {
                engine.interrupt_for_signal(libc::SIGINT);
                let _ = engine_handle.join();
                return 1;
            }
        }
    }
    let mut structural = structural_with_progress(
        state.order(),
        state.results(),
        initial_show_tree,
        initial_show_output,
        progress,
    );

    let (cols, rows) = size().unwrap_or((80, 24));
    let cols = cols.max(1);
    let rows = rows.max(1);

    let mut stdout = io::stdout();
    let mut screen = if alternate_screen {
        if enable_raw_mode().is_err() || execute!(stdout, EnterAlternateScreen, Hide).is_err() {
            let _ = disable_raw_mode();
            let _ = execute!(stdout, LeaveAlternateScreen, Show);
            return 4;
        }
        Screen::Alternate
    } else {
        if enable_raw_mode().is_err() {
            return 4;
        }
        Screen::Inline {
            start_y: start_y.min(rows.saturating_sub(1)),
        }
    };
    let mut viewport = match &mut screen {
        Screen::Alternate => Rect::new(0, 0, cols, rows),
        Screen::Inline { start_y } => {
            let (new_start, rect) = resolve_inline_viewport(*start_y, cols, rows, structural);
            if new_start < *start_y {
                match scroll_inline_up(rows, *start_y - new_start, new_start.saturating_sub(1)) {
                    Ok(()) => {
                        *start_y = new_start;
                        rect
                    }
                    Err(_) => capped_inline_rect(cols, rows, *start_y, structural),
                }
            } else {
                rect
            }
        }
    };

    let built = if alternate_screen {
        Terminal::new(CrosstermBackend::new(io::stdout()))
    } else {
        Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(viewport),
            },
        )
    };
    let mut terminal = match built {
        Ok(terminal) => terminal,
        Err(_) => {
            if alternate_screen {
                let _ = execute!(stdout, LeaveAlternateScreen, Show);
            }
            let _ = disable_raw_mode();
            return 4;
        }
    };

    let mut show_tree = initial_show_tree;
    let mut show_output = initial_show_output;
    let mut show_progress = progress;
    let mut offset = 0usize;
    let mut follow = true;
    let mut spinner_frame = 0usize;
    let mut interrupt_requested = false;
    let mut signal_exit: Option<i32> = None;
    let mut dirty = true;
    let mut next_draw = Instant::now();

    let exit_code: i32 = loop {
        while let Ok(event) = rx.try_recv() {
            state.apply(event);
            dirty = true;
            if state.finished() {
                break;
            }
        }
        if state.finished() {
            let code = state.exit_code().unwrap_or(1);
            if interrupt_requested && drain_second_interrupt(Duration::from_millis(100)) {
                break 130;
            }
            break code;
        }

        let new_structural = structural_with_progress(
            state.order(),
            state.results(),
            show_tree,
            show_output,
            show_progress,
        );
        if new_structural > structural {
            structural = new_structural;
            if apply_resize(
                &mut terminal,
                &mut screen,
                &mut viewport,
                size().unwrap_or((80, 24)).0.max(1),
                size().unwrap_or((80, 24)).1.max(1),
                structural,
            )
            .is_err()
            {
                break 1;
            }
        }

        if SIGTERM_RECEIVED.load(Ordering::SeqCst) || SIGHUP_RECEIVED.load(Ordering::SeqCst) {
            let signal = if SIGTERM_RECEIVED.load(Ordering::SeqCst) {
                libc::SIGTERM
            } else {
                libc::SIGHUP
            };
            // Stop the run and its child process groups, then clean up without
            // a summary. The engine thread is not joined: the process exits.
            engine.interrupt_for_signal(signal);
            signal_exit = Some(128 + signal);
            break 128 + signal;
        }
        let (results, current) = (state.results(), state.current());
        let (cols, rows) = size().unwrap_or((80, 24));
        let cols = cols.max(1);
        let rows = rows.max(1);
        let width = usize::from(cols);
        let header = build_header(results, &run_id, spec_path, width);
        let progress_counts = if show_progress {
            Some(exec::command_progress(results))
        } else {
            None
        };
        let live_raws: Vec<String> = current.values().map(|live| live.raw.clone()).collect();
        // Use the summary width (header or content plus the timer slot), clamped
        // to the terminal, so live timers line up with the summary.
        let layout = graph::graph_layout(
            order,
            results,
            &header,
            show_tree,
            &live_raws,
            Some(current),
        );
        let layout = graph::graph_layout_fixed(
            order,
            results,
            show_tree,
            &live_raws,
            layout.width.min(width),
            Some(current),
        );
        let graph_lines = graph::render_graph(
            order,
            results,
            Some(current),
            &layout,
            GraphOptions {
                show_tree,
                show_output,
                include_failed: true,
                spinner: Some(spinner_frame),
                failed_output: FailedOutputPolicy::Always,
                tree_commands: TreeCommands::All,
            },
        );

        let viewport_height = match screen {
            Screen::Alternate => rows,
            Screen::Inline { .. } => viewport.height,
        };
        let list_height = viewport_height.saturating_sub(1 + u16::from(show_progress));

        let due = dirty || Instant::now() >= next_draw;
        if due {
            if follow && list_height > 0 {
                if let Some(index) = live_line_index(&graph_lines, current) {
                    if index < offset || index + 1 > offset + usize::from(list_height) {
                        offset = index.saturating_sub(usize::from(list_height / 2));
                    }
                }
            }
            let max_offset = graph_lines
                .lines
                .len()
                .saturating_sub(usize::from(list_height));
            if offset > max_offset {
                offset = max_offset;
            }
            let end = (offset + usize::from(list_height)).min(graph_lines.lines.len());
            let visible: Vec<Line<'static>> = if end > offset {
                graph_lines.lines[offset..end].to_vec()
            } else {
                Vec::new()
            };

            let bar_width = layout.width;
            let any_failed = results
                .values()
                .any(|result| result.status == TaskStatus::Failed);
            if draw_frame(
                &mut terminal,
                &visible,
                &header,
                progress_counts,
                bar_width,
                any_failed,
            )
            .is_err()
            {
                break 1;
            }
            dirty = false;
            next_draw = Instant::now() + FRAME_INTERVAL;
        }

        spinner_frame = spinner_frame.wrapping_add(1);

        let timeout = next_draw.saturating_duration_since(Instant::now());
        if event::poll(timeout).unwrap_or(false) {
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
                    KeyCode::Char('o') | KeyCode::Char('O') => {
                        show_output = !show_output;
                        // Grow/scroll (or shrink) the block so the live output
                        // tail has its reserved rows instead of being clipped.
                        let structural = structural_with_progress(
                            order,
                            results,
                            show_tree,
                            show_output,
                            show_progress,
                        );
                        if apply_resize(
                            &mut terminal,
                            &mut screen,
                            &mut viewport,
                            cols,
                            rows,
                            structural,
                        )
                        .is_err()
                        {
                            break 1;
                        }
                    }
                    KeyCode::Char('t') | KeyCode::Char('T') => {
                        show_tree = !show_tree;
                        let structural = structural_with_progress(
                            order,
                            results,
                            show_tree,
                            show_output,
                            show_progress,
                        );
                        if apply_resize(
                            &mut terminal,
                            &mut screen,
                            &mut viewport,
                            cols,
                            rows,
                            structural,
                        )
                        .is_err()
                        {
                            break 1;
                        }
                    }
                    KeyCode::Char('p') | KeyCode::Char('P') => {
                        show_progress = !show_progress;
                        let structural = structural_with_progress(
                            order,
                            results,
                            show_tree,
                            show_output,
                            show_progress,
                        );
                        if apply_resize(
                            &mut terminal,
                            &mut screen,
                            &mut viewport,
                            cols,
                            rows,
                            structural,
                        )
                        .is_err()
                        {
                            break 1;
                        }
                    }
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
                        offset = offset.saturating_sub(usize::from(list_height / 2));
                        follow = false;
                    }
                    KeyCode::PageDown => {
                        offset += usize::from(list_height / 2);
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
                Ok(Event::Resize(_, _)) => {
                    let (cols, rows) = size().unwrap_or((80, 24));
                    let structural = structural_with_progress(
                        state.order(),
                        state.results(),
                        show_tree,
                        show_output,
                        show_progress,
                    );
                    if apply_resize(
                        &mut terminal,
                        &mut screen,
                        &mut viewport,
                        cols.max(1),
                        rows.max(1),
                        structural,
                    )
                    .is_err()
                    {
                        break 1;
                    }
                }
                _ => {}
            }
            dirty = true;
        }
    };

    // Cleanup: clear the block (inline) or leave the alternate screen, then
    // print the summary in place. The normal path has no prior-screen restore.
    let summary_row = match &screen {
        Screen::Alternate => None,
        // The block starts at the cursor row, so the summary replaces it in
        // place at that row (no blank line above the header).
        Screen::Inline { start_y } => Some(*start_y),
    };
    match screen {
        Screen::Alternate => {
            drop(terminal);
            let _ = execute!(stdout, LeaveAlternateScreen, Show);
        }
        Screen::Inline { .. } => {
            let _ = terminal.clear();
            drop(terminal);
            let row = summary_row.unwrap_or(0);
            let _ = execute!(stdout, MoveTo(0, row), Show);
        }
    }
    let _ = disable_raw_mode();

    if let Some(code) = signal_exit {
        restore_signal_handlers();
        return code;
    }

    if !state.finished() {
        // Draw/terminal failure or an unexpected early exit: stop the run
        // before joining so we cannot block on a still-running task.
        engine.interrupt_for_signal(libc::SIGINT);
    }
    let results = state
        .final_results()
        .cloned()
        .unwrap_or_else(|| state.results().clone());
    let order = state.order().to_vec();
    let (cols, _) = size().unwrap_or((80, 24));
    let width = usize::from(cols.max(1));
    let header = build_header(&results, &run_id, spec_path, width);
    let mut out = io::stdout();
    let _ = summary::print_summary(
        &order,
        &results,
        show_tree,
        &header,
        show_progress,
        &mut out,
    );
    let _ = out.flush();

    restore_signal_handlers();
    let _ = engine_handle.join();
    if engine.double_interrupt() || exit_code == 130 {
        130
    } else {
        exit_code
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn gradient_is_fixed_across_full_bar() {
        let line = progress_line_with_status(5, 10, 10, false);
        assert_eq!(line.spans.len(), 10);
        for (index, span) in line.spans.iter().take(5).enumerate() {
            assert_eq!(span.content.as_ref(), "―");
            assert_eq!(span.style.fg, Some(gradient_color(index as f64 / 9.0)));
        }
        for span in line.spans.iter().skip(5) {
            assert_eq!(span.content.as_ref(), "―");
            assert_eq!(span.style.fg, Some(Color::DarkGray));
        }
        // The last filled dash is position 4/9, not the gradient's end.
        assert_ne!(line.spans[4].style.fg, Some(gradient_color(1.0)));
    }

    #[test]
    fn failure_colors_filled_portion_red_and_keeps_fill() {
        let line = progress_line_with_status(5, 10, 10, true);
        assert_eq!(line.spans.len(), 10);
        for (index, span) in line.spans.iter().take(5).enumerate() {
            assert_eq!(span.content.as_ref(), "―");
            assert_eq!(
                span.style.fg,
                Some(Color::Rgb(255, 0, 0)),
                "filled cell {index} should be red"
            );
        }
        for span in line.spans.iter().skip(5) {
            assert_eq!(span.content.as_ref(), "―");
            assert_eq!(span.style.fg, Some(Color::DarkGray));
        }
    }
}

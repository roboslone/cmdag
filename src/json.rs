//! JSON UI: raw engine events as JSON Lines on stdout.

use std::io::{self, LineWriter, Write};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use crate::event::Event;
use crate::exec::{Engine, ExecutionOptions};
use crate::spec::Spec;

pub fn run_json(spec: &Spec, order: &[String], mut execution: ExecutionOptions) -> i32 {
    // JSON is the non-interactive UI: commands must not consume the terminal.
    execution.stdin_null = false;

    let (tx, rx) = mpsc::channel::<Event>();
    let engine = Arc::new(Engine::new(spec, order, execution));
    let handle = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let _ = engine.run(tx);
        })
    };

    let stdout = io::stdout();
    let mut out = LineWriter::new(stdout);
    let mut exit_code = 1;
    let mut finished = false;

    while let Ok(event) = rx.recv() {
        if let Event::RunFinished(payload) = &event {
            exit_code = payload.exit_code;
            finished = true;
        }
        if write_event(&mut out, &event).is_err() {
            // stdout is gone (e.g. closed pipe). Stop the engine and exit.
            engine.interrupt_for_signal(libc::SIGINT);
            let _ = handle.join();
            let _ = out.flush();
            return 1;
        }
        if finished {
            break;
        }
    }

    let _ = out.flush();
    if !finished {
        // The engine thread ended without a final event (panic or early exit).
        engine.interrupt_for_signal(libc::SIGINT);
    }
    let _ = handle.join();
    exit_code
}

fn write_event<W: Write>(out: &mut W, event: &Event) -> io::Result<()> {
    let line = serde_json::to_string(event).map_err(io::Error::other)?;
    writeln!(out, "{line}")
}

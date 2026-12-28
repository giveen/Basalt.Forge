//! Basalt Forge for the terminal. Core logic is shared with the desktop app.
mod app;
#[allow(dead_code)]
#[path = "../../src/artifacts.rs"]
mod artifacts;
#[path = "../../src/benchmarks.rs"]
mod benchmarks;
#[allow(dead_code)]
#[path = "../../src/builtin_optimizer.rs"]
mod builtin_optimizer;
#[allow(dead_code)]
#[path = "../../src/checks.rs"]
mod checks;
#[allow(dead_code)]
#[path = "../../src/install.rs"]
mod install;
#[allow(dead_code)]
#[path = "../../src/models.rs"]
mod models;
#[allow(dead_code)]
#[path = "../../src/optimizer.rs"]
mod optimizer;
mod pages;
#[allow(dead_code)]
#[path = "../../src/paths.rs"]
mod paths;
#[allow(dead_code)]
#[path = "../../src/picker.rs"]
mod picker;
#[allow(dead_code)]
#[path = "../../src/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "../../src/settings.rs"]
mod settings;
mod shell;
#[cfg(test)]
mod tests;
mod ui;
#[allow(dead_code)]
#[path = "../../src/verify.rs"]
mod verify;

use std::fs::{self, File};
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{Terminal, backend::CrosstermBackend};

const HELP: &str = "Basalt Forge (terminal)

Usage: basalt-forge-tui [--help | --version]

Tune Basalt model packs from a terminal. Settings, run history and run folders
are shared with the desktop app. Press ? inside the program for the keys.
Use tmux or screen over SSH so a dropped connection does not stop a run.";

/// The same lock the desktop app takes, so only one of the two writes history.
fn claim_instance() -> io::Result<File> {
    let dir = settings::data_dir();
    fs::create_dir_all(&dir)?;
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("forge.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::other(
            "Basalt Forge is already running (window or terminal). Close it first.",
        )),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Child processes inherit stderr. Point it at a log while the interface is up
/// so a stray traceback or desktop-tool warning cannot scribble over the screen.
#[cfg(unix)]
static REAL_STDERR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
fn divert_stderr() {
    use std::os::fd::IntoRawFd;
    let Ok(log) = File::create(settings::data_dir().join("tui.log")) else {
        return;
    };
    // SAFETY: duplicating descriptors this process owns.
    unsafe {
        REAL_STDERR.store(libc::dup(libc::STDERR_FILENO), Ordering::Relaxed);
        libc::dup2(log.into_raw_fd(), libc::STDERR_FILENO);
    }
}

fn restore_stderr() {
    #[cfg(unix)]
    {
        let saved = REAL_STDERR.swap(-1, Ordering::Relaxed);
        if saved >= 0 {
            // SAFETY: `saved` came from dup above and is closed exactly once.
            unsafe {
                libc::dup2(saved, libc::STDERR_FILENO);
                libc::close(saved);
            }
        }
    }
}

fn restore() {
    restore_stderr();
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}

/// OSC 52 reaches the local clipboard even over SSH; a local tool is a fallback.
fn copy_to_clipboard(text: &str) {
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = io::stdout();
    let _ = write!(out, "\x1b]52;c;{data}\x07");
    let _ = out.flush();
    let tool: &[&str] = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        &["wl-copy"]
    } else if std::env::var_os("DISPLAY").is_some() {
        &["xclip", "-selection", "clipboard"]
    } else {
        return;
    };
    use std::process::{Command, Stdio};
    if let Ok(mut child) = Command::new(tool[0])
        .args(&tool[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(text.as_bytes());
        }
        std::thread::spawn(move || child.wait());
    }
}

/// When the terminal goes away (window closed, SSH dropped) stdin returns
/// end-of-file forever, and crossterm's reader spins on that without returning.
/// Watch for the hangup and swap stdin for an idle pipe so the reader gets
/// "would block", returns, and the main loop can shut down cleanly.
#[cfg(unix)]
fn watch_hangup(terminated: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let mut fd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd and a zero timeout.
            let ready = unsafe { libc::poll(&mut fd, 1, 0) };
            if ready > 0 && fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                break;
            }
        }
        terminated.store(true, Ordering::Relaxed);
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for both descriptors; the write end stays
        // open for the life of the process so reads never see end-of-file.
        unsafe {
            if libc::pipe(ends.as_mut_ptr()) == 0 {
                libc::fcntl(ends[0], libc::F_SETFL, libc::O_NONBLOCK);
                libc::dup2(ends[0], libc::STDIN_FILENO);
            }
        }
    });
}

fn run(terminated: Arc<AtomicBool>) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let mut app = app::App::new(tx);
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut screen = shell::Screen::default();
    let stop = || terminated.load(Ordering::Relaxed);
    // A terminal error must not skip the cleanup below, so break instead of `?`.
    let mut failed = None;
    while !app.quit && !stop() {
        while let Ok(msg) = rx.try_recv() {
            app.handle(msg);
        }
        app.expire_notice();
        if let Err(e) = terminal.draw(|frame| screen.draw(&mut app, frame)) {
            failed = Some(e);
            break;
        }
        if event::poll(Duration::from_millis(150)).unwrap_or(false) {
            // Drain the queue so a paste or wheel burst costs one redraw.
            loop {
                let next = match event::read() {
                    Ok(next) => next,
                    Err(e) => {
                        failed = Some(e);
                        app.quit = true;
                        break;
                    }
                };
                match next {
                    Event::Key(key) => screen.key(&mut app, key),
                    Event::Mouse(mouse) => screen.mouse(&mut app, mouse),
                    Event::Paste(text) => screen.paste(&mut app, &text),
                    _ => {}
                }
                if app.quit
                    || stop()
                    || screen.take_layout_dirty()
                    || !event::poll(Duration::ZERO).unwrap_or(false)
                {
                    break;
                }
            }
        }
        if let Some(text) = app.clipboard.take() {
            copy_to_clipboard(&text);
        }
    }
    // Never leave an optimizer running without its supervisor.
    let busy = app.active_run.is_some() || app.verify.is_some();
    app.stop_run();
    app.stop_verify();
    if busy {
        std::thread::sleep(Duration::from_millis(1200));
        while let Ok(msg) = rx.try_recv() {
            app.handle(msg);
        }
    }
    failed.map_or(Ok(()), Err)
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--help" | "-h") => return println!("{HELP}"),
        Some("--version" | "-V") => {
            return println!("basalt-forge-tui {}", env!("CARGO_PKG_VERSION"));
        }
        Some(other) => {
            eprintln!("Unknown argument: {other}\n\n{HELP}");
            std::process::exit(2);
        }
        None => {}
    }
    let _lock = match claim_instance() {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let colorterm = std::env::var("COLORTERM").unwrap_or_default();
    ui::TRUECOLOR.store(
        colorterm.contains("truecolor") || colorterm.contains("24bit"),
        Ordering::Relaxed,
    );
    let terminated = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        let _ = signal_hook::flag::register(signal, terminated.clone());
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        hook(info);
    }));
    #[cfg(unix)]
    watch_hangup(terminated.clone());
    #[cfg(unix)]
    divert_stderr();
    let result = run(terminated);
    restore();
    if let Err(e) = result {
        eprintln!("basalt-forge-tui: {e}");
        std::process::exit(1);
    }
}

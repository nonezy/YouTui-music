mod app;
mod backend;
mod catalog;
mod graphics;
mod icons;
mod model;
mod session;
mod spectrum;
mod ui;
mod updates;
use anyhow::{Context, Result};
use app::App;
use backend::*;
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event as Input, KeyEventKind, MouseButton,
        MouseEventKind,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen, SetTitle},
};
use model::*;
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    fs, io,
    io::{IsTerminal, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
const APP_NAME: &str = "YouTui-music";

struct Screen {
    title_pushed: bool,
}
impl Drop for Screen {
    fn drop(&mut self) {
        restore();
        if self.title_pushed {
            let mut out = io::stdout().lock();
            let _ = out.write_all(b"\x1b[23;0t").and_then(|_| out.flush());
        }
    }
}
fn restore() {
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = terminal::disable_raw_mode();
}
fn main() -> Result<()> {
    if std::env::args_os().skip(1).eq(["--version"]) {
        println!("{APP_NAME} {}", updates::VERSION);
        return Ok(());
    }
    let cfg: Config = match fs::read(config_file()) {
        Ok(b) => serde_json::from_slice(&b).context("Settings / Чтение настроек")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(e.into()),
    };
    let db = Store::open(xdg("XDG_DATA_HOME", ".local/share"), cfg.language)
        .context(cfg.language.text("Открытие медиатеки", "Opening library"))?;
    let mut library = db.load()?;
    for j in &mut library.jobs {
        if j.status == "Готово"
            && !j
                .path
                .as_ref()
                .is_some_and(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
        {
            j.status = "Файл отсутствует".into();
            j.path = None;
        }
        if j.status == "Загружается" {
            j.status = "Ожидает".into()
        }
    }
    db.save(&library)?;
    configure_proxy(&cfg.proxy);
    let (tx, rx) = mpsc::channel();
    let playback_serial = Arc::new(AtomicU64::new(0));
    let (ipc, player) = player(tx.clone(), playback_serial.clone());
    let (store, writer) = writer(db, tx.clone());
    let mut a = App::new(library, cfg, tx, ipc, store, playback_serial);
    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        signal_hook::flag::register(signal, interrupted.clone())?;
    }
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        restore();
        original(p)
    }));
    // RGB half-block covers rely on color even when the shell sets NO_COLOR.
    crossterm::style::force_color_output(true);
    terminal::enable_raw_mode()?;
    let mut screen = Screen {
        title_pushed: false,
    };
    let mut graphics = graphics::Graphics::detect();
    if graphics.enabled && io::stdout().is_terminal() {
        let mut out = io::stdout().lock();
        out.write_all(b"\x1b[22;0t")?;
        screen.title_pushed = true;
        execute!(out, SetTitle(APP_NAME))?;
    }
    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    let mut term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    // A terminal hangup can leave Crossterm blocked inside its input reader.
    // Keep shutdown and the library writer independent of that reader.
    let (input_tx, input_rx) = mpsc::sync_channel(32);
    let ui_thread = std::thread::current();
    std::thread::spawn(move || {
        loop {
            let event = event::read();
            let failed = event.is_err();
            if input_tx.send(event).is_err() {
                break;
            }
            ui_thread.unpark();
            if failed {
                break;
            }
        }
    });
    a.native_art = graphics.enabled;
    a.cell_size = graphics::CellSize::detect();
    a.load_home();
    a.refresh_account_playlists();
    a.pump();
    a.check_updates();
    let mut spectrum = spectrum::Spectrum::new();
    let mut static_scene = None;
    let outcome = (|| -> Result<()> {
        let mut dirty = true;
        while !a.quit && !interrupted.load(Ordering::Relaxed) && io::stdout().is_terminal() {
            for e in rx.try_iter().take(64) {
                dirty |= a.event(e)
            }
            let now = Instant::now();
            a.run_playback_retry(now);
            dirty |= a.tick_sliders(now);
            dirty |= a.art_retry_due(now);
            let source = a.spectrum_source();
            spectrum.update(source);
            let levels = if source.is_some() {
                spectrum.levels()
            } else {
                Some([0; spectrum::BARS])
            };
            let motion = levels.is_some_and(|levels| {
                let changed = a.spectrum != levels;
                a.spectrum = levels;
                changed
            });
            if dirty || motion {
                term.draw(|f| ui::render(f, &mut a, &mut static_scene, dirty))?;
                if dirty {
                    graphics.sync(io::stdout().lock(), &a.art_placements, &a.arts, a.cell_size)?;
                }
                dirty = false
            }
            match input_rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    // Audio frames and terminal input wake this thread as soon as they're ready.
                    // The timeout services mpv events, artwork and retry timers when idle.
                    std::thread::park_timeout(
                        Duration::from_millis(35).saturating_sub(now.elapsed()),
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
                Ok(event) => {
                    match event? {
                        Input::Key(k) if k.kind != KeyEventKind::Release => a.key(k),
                        Input::Mouse(m) => match m.kind {
                            MouseEventKind::Down(MouseButton::Left) => a.click(m.column, m.row),
                            MouseEventKind::Drag(MouseButton::Left) => {
                                a.drag_slider(m.column, false)
                            }
                            MouseEventKind::Up(MouseButton::Left) => a.drag_slider(m.column, true),
                            MouseEventKind::ScrollDown => a.scroll(m.column, m.row, true),
                            MouseEventKind::ScrollUp => a.scroll(m.column, m.row, false),
                            _ => continue,
                        },
                        Input::Resize(..) => {
                            a.end_slider_drag();
                            a.cell_size = graphics::CellSize::detect();
                            graphics.clear(io::stdout().lock())?;
                        }
                        _ => continue,
                    }
                    dirty = true
                }
            }
        }
        Ok(())
    })();
    a.end_slider_drag();
    drop(spectrum);
    // Ratatui 0.29 writes to stderr on cursor-restore failure. After a
    // hangup stderr may be the same dead PTY, so skip that destructor at exit.
    let disconnected = !io::stdout().is_terminal();
    if disconnected {
        std::mem::forget(term);
    } else {
        let _ = graphics.clear(io::stdout().lock());
        drop(term);
    }
    drop(screen);
    if let Some((_, stop, h)) = a.worker.take() {
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
        for e in rx.try_iter() {
            if let Event::Job(i, result) = e {
                let j = &mut a.lib.jobs[i];
                if let Ok(p) = result {
                    j.status = "Готово".into();
                    j.path = Some(p)
                } else {
                    j.status = "Отменено".into()
                }
            }
        }
        a.save()
    }
    drop(a);
    let _ = writer.join();
    let _ = player.join();
    if disconnected { Ok(()) } else { outcome }
}

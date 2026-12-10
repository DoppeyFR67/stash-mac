//! Stash for macOS: clipboard history, region capture with annotations, GIF/MP4 recording.
//! Behaviour spec: docs/SPEC.md.

mod logging;
mod paths;
mod settings;

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod clip;
#[cfg(target_os = "macos")]
mod hotkeys;
#[cfg(target_os = "macos")]
mod img;
#[cfg(target_os = "macos")]
mod toast;
#[cfg(target_os = "macos")]
mod ui;
#[cfg(target_os = "macos")]
mod menubar;
#[cfg(target_os = "macos")]
mod perms;
#[cfg(target_os = "macos")]
mod prefs;
#[cfg(target_os = "macos")]
mod record;
#[cfg(all(target_os = "macos", feature = "snapshot"))]
mod snapshot;
#[cfg(target_os = "macos")]
mod startup;
#[cfg(target_os = "macos")]
mod util;

fn main() {
    #[cfg(target_os = "macos")]
    if let Err(e) = mac::run() {
        tracing::error!("{e:#}");
        eprintln!("stash: {e:#}");
        std::process::exit(1);
    }
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("Stash for macOS only runs on macOS.");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    use crate::{app, logging, menubar, paths, settings::Settings, startup};

    /// Exclusive lock for the life of the process; `None` when another copy still holds it after
    /// `wait` (a restart's old copy needs a moment to exit).
    fn single_instance(wait: Duration) -> Result<Option<File>> {
        let f = File::options().create(true).truncate(false).write(true).open(paths::lock())?;
        let start = Instant::now();
        loop {
            // SAFETY: flock on a descriptor we own.
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Some(f));
            }
            if start.elapsed() >= wait {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn run() -> Result<()> {
        #[cfg(feature = "snapshot")]
        {
            let args: Vec<String> = std::env::args().collect();
            if let Some(i) = args.iter().position(|a| a == "--snapshot") {
                let dir = args.get(i + 1).context("--snapshot DIR")?;
                return crate::snapshot::run(std::path::Path::new(dir));
            }
        }
        paths::ensure().context("create the data folder")?;
        logging::init(&paths::log());
        let mtm = MainThreadMarker::new().context("Stash must start on the main thread")?;
        // Like the Windows app: a normal launch (Finder, Spotlight, macOS reopening it after a
        // permission grant) hands off to the login agent, so exactly one launchd-managed copy
        // runs and is restarted after a crash.
        let by_agent = std::env::var("XPC_SERVICE_NAME").as_deref() == Ok(startup::LABEL);
        if !by_agent && startup::enabled() {
            if single_instance(Duration::ZERO)?.is_none() {
                tracing::info!("already running: asking it to show the history");
                let _ = NSApplication::sharedApplication(mtm);
                menubar::signal_running_copy();
                return Ok(());
            }
            match startup::kickstart() {
                Ok(()) => {
                    tracing::info!("handed off to the login agent");
                    return Ok(());
                }
                Err(e) => tracing::warn!("login agent unavailable, running directly: {e}"),
            }
        }
        let Some(_lock) = single_instance(Duration::from_secs(3))? else {
            tracing::info!("already running: asking it to show the history");
            let _ = NSApplication::sharedApplication(mtm);
            menubar::signal_running_copy();
            return Ok(());
        };
        tracing::info!(
            "Stash {} starting (pid {}, data {})",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            paths::data().display()
        );
        let ns_app = NSApplication::sharedApplication(mtm);
        ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app::init(Settings::load(&paths::settings()))?;
        let tooltip = app::with(|a| a.tooltip());
        menubar::install(mtm, &tooltip)?;
        ns_app.run();
        Ok(())
    }
}

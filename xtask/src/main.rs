//! Build, package and deploy Stash for macOS: `cargo xtask <command>`.
//!
//! On the PC (the sources' home), `cargo xtask mac …` streams `B:\stashapp\mac` to the Mac over
//! SSH (alias `mac`) and runs the Mac-side commands there:
//!
//!   cargo xtask mac sync          copy the sources to ~/src/stash-mac
//!   cargo xtask mac check         sync, then tests + clippy on the Mac
//!   cargo xtask mac build         sync, then a release build
//!   cargo xtask mac deploy        sync, build, bundle + sign, (re)start the LaunchAgent
//!   cargo xtask mac logs [lines]  tail stash.log
//!   cargo xtask mac stop | start  stop / start the LaunchAgent
//!
//! On the Mac:
//!
//!   cargo xtask bundle            ~/Applications/Stash.app from target/release, signed
//!   cargo xtask install           install or refresh the LaunchAgent and (re)start Stash
//!   cargo xtask deploy            release build + bundle + install
//!   cargo xtask signing-identity  create the stable local code-signing identity
//!   cargo xtask icon              regenerate target/AppIcon.icns

mod icon;
mod macos;
mod remote;

use std::path::PathBuf;

use anyhow::{Result, bail};

pub const LABEL: &str = "local.stash.mac";

/// The workspace root (`mac/`), whatever the current directory.
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives in the workspace").to_path_buf()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("mac") => remote::run(rest),
        Some("icon") => icon::write(&root().join("target").join("AppIcon.icns")).map(|_| ()),
        Some(cmd @ ("bundle" | "install" | "deploy" | "signing-identity")) => macos::command(cmd),
        Some("logs") => macos::logs(rest.first().and_then(|n| n.parse().ok()).unwrap_or(60)),
        Some(other) => bail!("unknown command {other:?} (see the list at the top of xtask/src/main.rs)"),
        None => {
            println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim_start_matches(' ')).collect::<Vec<_>>().join("\n"));
            Ok(())
        }
    }
}

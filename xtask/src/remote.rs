//! PC side: copy the sources to the Mac and run the Mac-side commands there over SSH.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::write::GzEncoder;

const HOST: &str = "mac";
const DIR: &str = "~/src/stash-mac";
const PATH: &str = "export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin:$PATH;";

pub fn run(args: &[String]) -> Result<()> {
    let cmd = args.first().map(String::as_str).unwrap_or("");
    match cmd {
        "sync" => sync(),
        "check" => {
            sync()?;
            ssh(&format!(
                "cd {DIR} && cargo test --workspace --release --quiet && cargo clippy --workspace --release --all-targets --quiet"
            ))
        }
        "build" => {
            sync()?;
            ssh(&format!("cd {DIR} && cargo build --release --quiet -p stash-mac"))
        }
        "deploy" => {
            sync()?;
            ssh(&format!("cd {DIR} && cargo xtask deploy"))
        }
        "logs" => {
            let n: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(60);
            ssh(&format!("tail -n {n} ~/Library/Application\\ Support/Stash/stash.log"))
        }
        "stop" => ssh(&format!("launchctl bootout gui/$(id -u)/{} 2>/dev/null; echo stopped", crate::LABEL)),
        "start" => ssh(&format!("cd {DIR} && cargo xtask install")),
        other => bail!("unknown `mac` command {other:?}: sync, check, build, deploy, logs, stop, start"),
    }
}

fn ssh(command: &str) -> Result<()> {
    let st = Command::new("ssh")
        .args(["-o", "BatchMode=yes", HOST, &format!("{PATH} {command}")])
        .status()
        .context("run ssh")?;
    if !st.success() {
        bail!("mac command failed ({st}): {command}");
    }
    Ok(())
}

/// Stream the workspace (without `target/`) as a gzipped tar straight into `tar -x` on the Mac.
fn sync() -> Result<()> {
    let root = crate::root();
    let mut child = Command::new("ssh")
        .args(["-o", "BatchMode=yes", HOST, &format!("mkdir -p {DIR} && tar -xzm -C {DIR} -f -")])
        .stdin(Stdio::piped())
        .spawn()
        .context("run ssh")?;
    let stdin = child.stdin.take().context("ssh stdin")?;
    let mut tar = tar::Builder::new(GzEncoder::new(stdin, Compression::fast()));
    tar.mode(tar::HeaderMode::Deterministic);
    add_dir(&mut tar, &root, Path::new(""))?;
    tar.into_inner()?.finish()?.flush()?;
    let st = child.wait()?;
    if !st.success() {
        bail!("sync failed ({st})");
    }
    println!("synced to {HOST}:{DIR}");
    Ok(())
}

fn add_dir<W: Write>(tar: &mut tar::Builder<W>, root: &Path, rel: &Path) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(root.join(rel))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        let rel = rel.join(&name);
        if rel == Path::new("target") || name == ".git" {
            continue;
        }
        let ty = e.file_type()?;
        if ty.is_dir() {
            add_dir(tar, root, &rel)?;
        } else if ty.is_file() {
            // Unix paths inside the archive, whatever the host.
            let unix: String = rel.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/");
            let mut f = std::fs::File::open(e.path())?;
            let mut header = tar::Header::new_gnu();
            header.set_size(f.metadata()?.len());
            header.set_mode(if unix.ends_with(".sh") { 0o755 } else { 0o644 });
            header.set_mtime(
                f.metadata()?.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            );
            header.set_cksum();
            tar.append_data(&mut header, &unix, &mut f).with_context(|| format!("archive {unix}"))?;
        }
    }
    Ok(())
}

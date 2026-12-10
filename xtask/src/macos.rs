//! Mac side: bundle and sign `Stash.app`, manage the LaunchAgent, create the signing identity.

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::LABEL;

const IDENTITY: &str = "Stash Local Signing";

const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>local.stash.mac</string>
    <key>CFBundleName</key>
    <string>Stash</string>
    <key>CFBundleDisplayName</key>
    <string>Stash</string>
    <key>CFBundleExecutable</key>
    <string>stash</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>15.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSMicrophoneUsageDescription</key>
    <string>Stash records your microphone into MP4 recordings when you turn the microphone on in the recording bar.</string>
</dict>
</plist>
"#;

/// The LaunchAgent: restarted after a crash, while "Quit Stash" (exit 0) stays quit.
/// `OS_ACTIVITY_MODE=disable` keeps Apple's frameworks out of the system log.
fn agent_plist(home: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{home}/Applications/Stash.app/Contents/MacOS/stash</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>5</integer>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>EnvironmentVariables</key>
    <dict>
        <key>OS_ACTIVITY_MODE</key>
        <string>disable</string>
    </dict>
</dict>
</plist>
"#
    )
}

fn home() -> Result<String> {
    std::env::var("HOME").context("HOME is not set")
}

fn keychain() -> Result<PathBuf> {
    Ok(PathBuf::from(home()?).join("Library/Keychains/stash-signing.keychain-db"))
}

fn pass_file() -> Result<PathBuf> {
    Ok(PathBuf::from(home()?).join(".config/stash/signing-keychain.pass"))
}

/// Run a tool; its output goes to the terminal.
fn tool(program: &str, args: &[&str]) -> Result<()> {
    let st = Command::new(program).args(args).status().with_context(|| format!("run {program}"))?;
    if !st.success() {
        bail!("{program} {} failed ({st})", args.first().copied().unwrap_or(""));
    }
    Ok(())
}

/// Run a tool quietly; `Ok(true)` when it succeeded.
fn quiet(program: &str, args: &[&str]) -> Result<bool> {
    let out = Command::new(program).args(args).output().with_context(|| format!("run {program}"))?;
    Ok(out.status.success())
}

fn domain() -> Result<String> {
    let out = Command::new("/usr/bin/id").arg("-u").output()?;
    Ok(format!("gui/{}", String::from_utf8_lossy(&out.stdout).trim()))
}

pub fn command(cmd: &str) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`cargo xtask {cmd}` runs on the Mac; from the PC use `cargo xtask mac {cmd}`");
    }
    match cmd {
        "bundle" => bundle(),
        "install" => install(),
        "deploy" => {
            tool("cargo", &["build", "--release", "--quiet", "-p", "stash-mac"])?;
            bundle()?;
            install()
        }
        "signing-identity" => signing_identity(),
        _ => unreachable!(),
    }
}

pub fn logs(lines: usize) -> Result<()> {
    let log = PathBuf::from(home()?).join("Library/Application Support/Stash/stash.log");
    let text = std::fs::read_to_string(&log).with_context(|| format!("read {}", log.display()))?;
    let all: Vec<&str> = text.lines().collect();
    for l in &all[all.len().saturating_sub(lines)..] {
        println!("{l}");
    }
    Ok(())
}

/// `~/Applications/Stash.app` from `target/release/stash`, with resources, signed.
fn bundle() -> Result<()> {
    let root = crate::root();
    let bin = root.join("target/release/stash");
    if !bin.exists() {
        bail!("{} is missing: build first", bin.display());
    }
    if !keychain()?.exists() || std::fs::metadata(pass_file()?).map(|m| m.len() == 0).unwrap_or(true) {
        signing_identity()?;
    }
    let app = PathBuf::from(home()?).join("Applications/Stash.app");
    let contents = app.join("Contents");
    let res = contents.join("Resources");
    std::fs::create_dir_all(contents.join("MacOS"))?;
    std::fs::create_dir_all(&res)?;
    std::fs::write(contents.join("Info.plist"), INFO_PLIST)?;
    let icns = root.join("target/AppIcon.icns");
    if !icns.exists() {
        crate::icon::write(&icns)?;
    }
    std::fs::copy(&icns, res.join("AppIcon.icns"))?;
    let assets = root.join("app/assets");
    for name in ["pointer-stick.png", "pointer-stick-shadow.png", "tap1.wav", "tap2.wav", "tap3.wav", "tap4.wav", "tap5.wav"]
    {
        std::fs::copy(assets.join(name), res.join(name)).with_context(|| format!("copy {name}"))?;
    }
    // Replace the executable via rename so a running copy keeps its (still valid) old inode.
    let tmp = contents.join("MacOS/.stash.new");
    std::fs::copy(&bin, &tmp)?;
    std::fs::rename(&tmp, contents.join("MacOS/stash"))?;

    let kc = keychain()?;
    let kc = kc.to_str().context("keychain path")?;
    let pass = std::fs::read_to_string(pass_file()?)?.trim().to_string();
    tool("/usr/bin/security", &["unlock-keychain", "-p", &pass, kc])?;
    let app_s = app.to_str().context("app path")?;
    tool(
        "/usr/bin/codesign",
        &["--force", "--keychain", kc, "--sign", IDENTITY, "--identifier", LABEL, "--timestamp=none", app_s],
    )?;
    tool("/usr/bin/codesign", &["--verify", app_s])?;
    // Refresh LaunchServices (icon, name) for system UI such as permission prompts.
    let _ = quiet(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        &["-f", app_s],
    );
    println!("bundled and signed: {}", app.display());
    Ok(())
}

/// Install or refresh the LaunchAgent and (re)start Stash. A user who turned "Start at Login"
/// off keeps it off: the plist is updated but nothing is started.
fn install() -> Result<()> {
    let home = home()?;
    let dir = PathBuf::from(&home).join("Library/LaunchAgents");
    std::fs::create_dir_all(&dir)?;
    let plist = dir.join(format!("{LABEL}.plist"));
    let new = agent_plist(&home);
    let domain = domain()?;
    let target = format!("{domain}/{LABEL}");

    let disabled = Command::new("/bin/launchctl").args(["print-disabled", &domain]).output()?;
    let listing = String::from_utf8_lossy(&disabled.stdout);
    let key = format!("\"{LABEL}\" =>");
    if listing.lines().map(str::trim).filter_map(|l| l.strip_prefix(&key)).any(|v| matches!(v.trim(), "disabled" | "true"))
    {
        std::fs::write(&plist, &new)?;
        println!("{LABEL} is disabled (Start at Login is off); not starting it");
        return Ok(());
    }
    let loaded = quiet("/bin/launchctl", &["print", &target])?;
    if loaded && std::fs::read_to_string(&plist).ok().as_deref() == Some(new.as_str()) {
        tool("/bin/launchctl", &["kickstart", "-k", &target])?;
        println!("restarted {LABEL}");
        return Ok(());
    }
    if loaded {
        let _ = quiet("/bin/launchctl", &["bootout", &target]);
        for _ in 0..50 {
            if !quiet("/bin/launchctl", &["print", &target])? {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    std::fs::write(&plist, &new)?;
    tool("/bin/launchctl", &["bootstrap", &domain, plist.to_str().context("plist path")?])?;
    println!("started {LABEL}");
    Ok(())
}

/// A stable self-signed code-signing identity in a dedicated keychain, so Stash's macOS
/// permissions survive rebuilds (TCC keys grants to "identifier + certificate leaf hash").
/// Non-interactive: the keychain password is random and kept in `~/.config/stash` (mode 600).
fn signing_identity() -> Result<()> {
    let passf = pass_file()?;
    let conf = passf.parent().context("config dir")?;
    std::fs::create_dir_all(conf)?;
    set_mode(conf, 0o700)?;
    if std::fs::metadata(&passf).map(|m| m.len() == 0).unwrap_or(true) {
        let mut bytes = [0u8; 24];
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(&passf, format!("{hex}\n"))?;
        set_mode(&passf, 0o600)?;
    }
    let pass = std::fs::read_to_string(&passf)?.trim().to_string();
    let kc = keychain()?;
    let kc_s = kc.to_str().context("keychain path")?;
    if !kc.exists() {
        tool("/usr/bin/security", &["create-keychain", "-p", &pass, kc_s])?;
    }
    tool("/usr/bin/security", &["unlock-keychain", "-p", &pass, kc_s])?;
    tool("/usr/bin/security", &["set-keychain-settings", kc_s])?; // no auto-lock timeout
    if quiet("/usr/bin/security", &["find-certificate", "-c", IDENTITY, kc_s])? {
        println!("signing identity already exists");
        return Ok(());
    }
    let tmp = std::env::temp_dir().join(format!("stash-identity-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    set_mode(&tmp, 0o700)?;
    let result = (|| -> Result<()> {
        let cnf = tmp.join("cert.cnf");
        std::fs::write(
            &cnf,
            format!(
                "[req]\ndistinguished_name = dn\nx509_extensions = ext\nprompt = no\n[dn]\nCN = {IDENTITY}\n[ext]\n\
                 basicConstraints = critical,CA:false\nkeyUsage = critical,digitalSignature\n\
                 extendedKeyUsage = critical,codeSigning\nsubjectKeyIdentifier = hash\n"
            ),
        )?;
        let (key, cert, p12) = (tmp.join("key.pem"), tmp.join("cert.pem"), tmp.join("id.p12"));
        let s = |p: &PathBuf| p.to_str().map(str::to_string).context("temp path");
        tool(
            "/usr/bin/openssl",
            &["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "7300", "-keyout", &s(&key)?, "-out", &s(&cert)?,
              "-config", &s(&cnf)?],
        )?;
        tool(
            "/usr/bin/openssl",
            &["pkcs12", "-export", "-inkey", &s(&key)?, "-in", &s(&cert)?, "-out", &s(&p12)?, "-passout",
              &format!("pass:{pass}"), "-name", IDENTITY],
        )?;
        tool("/usr/bin/security", &["import", &s(&p12)?, "-k", kc_s, "-P", &pass, "-T", "/usr/bin/codesign"])?;
        tool("/usr/bin/security", &["set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", &pass, kc_s])?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result?;
    println!("created signing identity '{IDENTITY}'");
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &std::path::Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &std::path::Path, _mode: u32) -> Result<()> {
    Ok(())
}

//! Start at login: the LaunchAgent `local.stash.mac` (installed by packaging/install-agent.sh) is
//! the only startup mechanism. The menu toggle flips launchd's persistent enable/disable flag,
//! which never stops the running copy.

use std::path::PathBuf;
use std::process::Command;

pub const LABEL: &str = "local.stash.mac";

fn domain() -> String {
    // SAFETY: getuid cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

pub fn plist() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library").join("LaunchAgents").join(format!("{LABEL}.plist"))
}

/// The agent is installed and not disabled.
pub fn enabled() -> bool {
    if !plist().exists() {
        return false;
    }
    let Ok(out) = Command::new("/bin/launchctl").args(["print-disabled", &domain()]).output() else { return true };
    !is_disabled(&String::from_utf8_lossy(&out.stdout))
}

fn is_disabled(listing: &str) -> bool {
    let key = format!("\"{LABEL}\" =>");
    listing.lines().map(str::trim).filter_map(|l| l.strip_prefix(&key)).any(|v| matches!(v.trim(), "disabled" | "true"))
}

/// Start the agent's copy if it is not running (it then takes the single-instance lock).
pub fn kickstart() -> Result<(), String> {
    let target = format!("{}/{LABEL}", domain());
    let st = Command::new("/bin/launchctl").args(["kickstart", &target]).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("launchctl kickstart failed ({st})")) }
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    if on && !plist().exists() {
        return Err("the LaunchAgent is not installed (run `cargo xtask install`)".into());
    }
    let verb = if on { "enable" } else { "disable" };
    let target = format!("{}/{LABEL}", domain());
    let st = Command::new("/bin/launchctl").args([verb, &target]).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("launchctl {verb} failed ({st})")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_print_disabled() {
        let on = "\tdisabled services = {\n\t\t\"local.stash.mac\" => enabled\n\t}\n";
        let off = "\tdisabled services = {\n\t\t\"local.stash.mac\" => disabled\n\t}\n";
        let old = "\t\t\"local.stash.mac\" => true\n";
        let other = "\t\t\"local.stash.mac.x\" => disabled\n";
        assert!(!is_disabled(on));
        assert!(is_disabled(off));
        assert!(is_disabled(old));
        assert!(!is_disabled(other));
    }
}

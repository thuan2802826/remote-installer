//! Manual repair install of a bundled exe to its canonical path.
//!
//! Field failure (Korea machine, v1.3.0 upgrade over v1.2.2): the
//! machine had RustDesk installed before, but `rustdesk.exe` was no
//! longer at `C:\Program Files\RustDesk\rustdesk.exe`. Running the
//! bundled payload with `--silent-install` exited 0 in ~2s and produced
//! no exe at all (RustDesk's installer apparently considers itself
//! already installed and no-ops), so the setup could only wait and then
//! fail with a bogus "installation timed out" — deterministically, on
//! every retry. The bundled payload itself is a complete, pinned
//! RustDesk exe, so the repair is simply to place it at the canonical
//! path ourselves and let the normal `--install-service` / auto-start /
//! start steps continue from there.
//!
//! This module is deliberately platform-independent (plain file ops) so
//! the copy/replace logic is unit-testable on Linux; stopping the
//! Windows service first is the caller's job.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Size of a regular file, `None` if absent / not a file / unreadable.
pub fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

/// An installed exe counts as present only above a sanity floor, so a
/// truncated stub left by an interrupted install is not trusted.
pub fn exe_ready(path: &Path, min_size: u64) -> bool {
    file_size(path).map(|s| s > min_size).unwrap_or(false)
}

#[derive(Debug)]
pub struct RepairOutcome {
    pub bundled_size: u64,
    pub dest_size: u64,
    /// A file already existed at the destination and was replaced.
    pub replaced_existing: bool,
    /// The replaced file could not be deleted (still locked by a
    /// running process) and was renamed aside instead. Harmless: the
    /// canonical path now holds the new exe; a later run cleans it up.
    pub leftover_old: Option<PathBuf>,
}

fn sibling(dest: &Path, suffix: &str) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rustdesk.exe".to_string());
    dest.with_file_name(format!("{name}{suffix}"))
}

fn clear_readonly(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

fn remove_best_effort(path: &Path) {
    clear_readonly(path);
    let _ = fs::remove_file(path);
}

/// Place `bundled` at `dest`, replacing whatever is there (missing,
/// truncated/corrupt, or locked by a running process).
///
/// The copy is staged next to the destination and size-verified before
/// the destination is touched, so a bad payload never destroys an
/// existing install. A locked destination (running service/tray) is
/// renamed aside — Windows allows renaming a running exe even though
/// overwriting/deleting it is denied — and deleted best-effort.
pub fn install_bundled_exe(
    bundled: &Path,
    dest: &Path,
    min_size: u64,
) -> Result<RepairOutcome, String> {
    let bundled_size = file_size(bundled).ok_or_else(|| {
        format!(
            "bundled RustDesk payload missing or unreadable: {}",
            bundled.display()
        )
    })?;
    if bundled_size <= min_size {
        return Err(format!(
            "bundled RustDesk payload too small ({bundled_size} bytes): {}",
            bundled.display()
        ));
    }
    if dest.is_dir() {
        return Err(format!(
            "RustDesk destination is a directory, not a file: {}",
            dest.display()
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!("create RustDesk directory {}: {e}", parent.display())
        })?;
    }

    let staging = sibling(dest, ".remote-new");
    let old = sibling(dest, ".remote-old");
    // Leftovers from an earlier interrupted repair; the old file may
    // still be locked, in which case it is simply left for next time.
    remove_best_effort(&staging);
    remove_best_effort(&old);

    let copied = fs::copy(bundled, &staging)
        .map_err(|e| format!("copy bundled RustDesk to staging {}: {e}", staging.display()))?;
    if copied != bundled_size || file_size(&staging) != Some(bundled_size) {
        remove_best_effort(&staging);
        return Err(format!(
            "bundled RustDesk staging copy size mismatch (bundled={bundled_size} copied={copied})"
        ));
    }

    let mut replaced_existing = false;
    let mut renamed_aside = false;
    if dest.exists() {
        replaced_existing = true;
        clear_readonly(dest);
        if fs::remove_file(dest).is_err() {
            // Locked (running service/tray) or otherwise undeletable:
            // rename it aside, which Windows permits for a running exe.
            if old.exists() {
                remove_best_effort(&old);
            }
            fs::rename(dest, &old).map_err(|e| {
                remove_best_effort(&staging);
                format!(
                    "replace existing {}: cannot delete or rename it aside: {e}",
                    dest.display()
                )
            })?;
            renamed_aside = true;
        }
    }

    if let Err(rename_err) = fs::rename(&staging, dest) {
        // Same-directory rename should not fail; fall back to a copy,
        // and if even that fails, try to put the old exe back so the
        // machine is not left with no exe at all.
        if let Err(copy_err) = fs::copy(&staging, dest) {
            if renamed_aside && !dest.exists() {
                let _ = fs::rename(&old, dest);
            }
            return Err(format!(
                "place repaired RustDesk at {}: rename failed ({rename_err}), copy failed ({copy_err}); staged copy kept at {}",
                dest.display(),
                staging.display()
            ));
        }
        remove_best_effort(&staging);
    }

    let dest_size = file_size(dest).unwrap_or(0);
    if dest_size != bundled_size || dest_size <= min_size {
        return Err(format!(
            "repaired RustDesk exe failed verification at {} (size={dest_size}, expected {bundled_size})",
            dest.display()
        ));
    }

    let leftover_old = if renamed_aside {
        remove_best_effort(&old);
        old.exists().then_some(old)
    } else {
        None
    };

    Ok(RepairOutcome {
        bundled_size,
        dest_size,
        replaced_existing,
        leftover_old,
    })
}

/// Split a Windows service ImagePath into (exe, args). Handles the
/// quoted form RustDesk registers (`"C:\Program Files\RustDesk\
/// rustdesk.exe" --service`) and the unquoted form, where the exe ends
/// at the first `.exe` (the path itself contains spaces).
pub fn parse_image_path(image_path: &str) -> (String, String) {
    let s = image_path.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (
                rest[..end].to_string(),
                rest[end + 1..].trim().to_string(),
            );
        }
    }
    let lower = s.to_ascii_lowercase();
    if let Some(pos) = lower.find(".exe") {
        let end = pos + 4;
        return (s[..end].to_string(), s[end..].trim().to_string());
    }
    match s.split_once(char::is_whitespace) {
        Some((exe, args)) => (exe.to_string(), args.trim().to_string()),
        None => (s.to_string(), String::new()),
    }
}

/// True when a service ImagePath points at exactly `exe`
/// (case-insensitive, `/` tolerated) and carries `required_arg` as a
/// whole argument. A stale registration pointing at a payload copy, an
/// x86 path, or missing `--service` must not be trusted: starting it
/// either fails or runs the wrong thing while looking "installed".
pub fn image_path_matches(image_path: &str, exe: &str, required_arg: &str) -> bool {
    let (path, args) = parse_image_path(image_path);
    let norm = |p: &str| p.replace('/', "\\").to_ascii_lowercase();
    norm(&path) == norm(exe)
        && args
            .split_whitespace()
            .any(|a| a.eq_ignore_ascii_case(required_arg))
}

/// Human name for an SCM `dwCurrentState` value, for setup.log.
pub fn service_state_name(state: u32) -> &'static str {
    match state {
        1 => "stopped",
        2 => "start-pending",
        3 => "stop-pending",
        4 => "running",
        5 => "continue-pending",
        6 => "pause-pending",
        7 => "paused",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "remote-repair-test-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    const MIN: u64 = 16;
    const PAYLOAD: &[u8] = b"bundled-rustdesk-exe-payload-0123456789";

    #[test]
    fn installs_to_missing_dest_and_parent() {
        // The Korea-machine case: exe (and possibly its directory) gone
        // even though RustDesk was installed before.
        let root = temp_dir("missing");
        let bundled = root.join("payload/rustdesk.exe");
        write(&bundled, PAYLOAD);
        let dest = root.join("Program Files/RustDesk/rustdesk.exe");

        let out = install_bundled_exe(&bundled, &dest, MIN).unwrap();
        assert_eq!(out.bundled_size, PAYLOAD.len() as u64);
        assert_eq!(out.dest_size, PAYLOAD.len() as u64);
        assert!(!out.replaced_existing);
        assert!(out.leftover_old.is_none());
        assert_eq!(fs::read(&dest).unwrap(), PAYLOAD);
        assert!(exe_ready(&dest, MIN));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn replaces_corrupt_small_dest() {
        let root = temp_dir("corrupt");
        let bundled = root.join("payload/rustdesk.exe");
        write(&bundled, PAYLOAD);
        let dest = root.join("RustDesk/rustdesk.exe");
        write(&dest, b"stub");
        assert!(!exe_ready(&dest, MIN));

        let out = install_bundled_exe(&bundled, &dest, MIN).unwrap();
        assert!(out.replaced_existing);
        assert_eq!(fs::read(&dest).unwrap(), PAYLOAD);
        // No staging/old litter left behind.
        assert!(!sibling(&dest, ".remote-new").exists());
        assert!(!sibling(&dest, ".remote-old").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn replaces_existing_large_dest_and_stale_leftovers() {
        let root = temp_dir("replace");
        let bundled = root.join("payload/rustdesk.exe");
        write(&bundled, PAYLOAD);
        let dest = root.join("RustDesk/rustdesk.exe");
        write(&dest, b"previous-version-exe-that-is-long-enough");
        write(&sibling(&dest, ".remote-new"), b"stale staging");
        write(&sibling(&dest, ".remote-old"), b"stale old");

        let out = install_bundled_exe(&bundled, &dest, MIN).unwrap();
        assert!(out.replaced_existing);
        assert_eq!(fs::read(&dest).unwrap(), PAYLOAD);
        assert!(!sibling(&dest, ".remote-new").exists());
        assert!(!sibling(&dest, ".remote-old").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_bundled_fails_without_touching_dest() {
        let root = temp_dir("nobundled");
        let dest = root.join("RustDesk/rustdesk.exe");
        write(&dest, b"previous-version-exe-that-is-long-enough");

        let err = install_bundled_exe(&root.join("payload/rustdesk.exe"), &dest, MIN)
            .unwrap_err();
        assert!(err.contains("bundled"), "{err}");
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"previous-version-exe-that-is-long-enough"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn too_small_bundled_fails() {
        let root = temp_dir("smallbundled");
        let bundled = root.join("payload/rustdesk.exe");
        write(&bundled, b"tiny");
        let dest = root.join("RustDesk/rustdesk.exe");

        let err = install_bundled_exe(&bundled, &dest, MIN).unwrap_err();
        assert!(err.contains("too small"), "{err}");
        assert!(!dest.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn image_path_quoted_with_service_arg_matches() {
        let exe = r"C:\Program Files\RustDesk\rustdesk.exe";
        assert!(image_path_matches(
            r#""C:\Program Files\RustDesk\rustdesk.exe" --service"#,
            exe,
            "--service"
        ));
        // Unquoted + case/slash differences still match.
        assert!(image_path_matches(
            r"c:/program files/rustdesk/RUSTDESK.EXE --service",
            exe,
            "--service"
        ));
    }

    #[test]
    fn image_path_stale_or_missing_arg_rejected() {
        let exe = r"C:\Program Files\RustDesk\rustdesk.exe";
        // Stale payload/x86 registration, missing --service, and an arg
        // that merely contains the flag as a substring must all fail:
        // trusting any of these is how a service "exists" but never
        // starts (Korea machine, v1.3.1).
        for bad in [
            r#""C:\Program Files\Remote\rustdesk.exe" --service"#,
            r#""C:\Program Files (x86)\RustDesk\rustdesk.exe" --service"#,
            r#""C:\Program Files\RustDesk\rustdesk.exe""#,
            r#""C:\Program Files\RustDesk\rustdesk.exe" --service-mode"#,
            "",
        ] {
            assert!(!image_path_matches(bad, exe, "--service"), "{bad}");
        }
    }

    #[test]
    fn service_state_names() {
        assert_eq!(service_state_name(1), "stopped");
        assert_eq!(service_state_name(4), "running");
        assert_eq!(service_state_name(99), "unknown");
    }

    #[test]
    fn dest_is_directory_fails_clearly() {
        let root = temp_dir("destdir");
        let bundled = root.join("payload/rustdesk.exe");
        write(&bundled, PAYLOAD);
        let dest = root.join("RustDesk/rustdesk.exe");
        fs::create_dir_all(&dest).unwrap();

        let err = install_bundled_exe(&bundled, &dest, MIN).unwrap_err();
        assert!(err.contains("directory"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }
}

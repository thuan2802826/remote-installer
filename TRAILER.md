# Filename setup code (replaces the old trailer)

The web flow "Add computer" downloads `Remote-Setup-<code>.exe`. The exe
bytes are the identical template for every account (same hash, so Windows
reputation can accumulate); the one-time code lives only in the filename
and as a SHA-256 hash in the backend DB. Nothing account-specific is
appended to or embedded in the exe.

- Code: 26 chars, Crockford-style alphabet (no I/L/O/U), grouped in
  the filename, 130 bits. One-time, 45-minute TTL, bound to account +
  device name/note/language. Creating a new code cancels older unused ones.
- Installer parses the code from its own filename (tolerates ` (1)`,
  ` - Copy` suffixes), validates via `POST /api/installer/code-info`
  (does not consume), shows account + device name, then enrolls.
- If the file was renamed, the GUI code field accepts the fallback code
  shown on the web after download. Account login remains a last fallback.
- Enroll/heartbeat are native Rust HTTPS JSON. No PowerShell, no
  ExecutionPolicy Bypass. Heartbeat is a SYSTEM scheduled task running the
  signed-metadata native agent once a minute (not resident).
- Installer is unsigned until a code-signing certificate exists; metadata
  carries publisher/domain (ServerLab - remote.serverlab.cv),
  InternalName and OriginalFilename.

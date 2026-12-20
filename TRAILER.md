# Personalized installer trailer

The web flow "Add computer" downloads a per-account `Remote-Setup.exe`: the
base installer built by GitHub Actions with a small trailer appended after the
PE/NSIS data. The token never appears in the filename, URL or logs.

## Format

```
[payload JSON bytes][footer 18 bytes]
payload: {"token":"<one-time enrollment token>","username":"<account>","expiresAt":<unix secs>}
footer:  magic 8 bytes ASCII "RMTTRL01"
         version u16 LE = 1
         payload_len u32 LE (1..=8192)
         crc32 u32 LE (IEEE) of payload
```

## Rules

- Token is one-time, short TTL, bound to the account server-side. Reuse must
  be rejected by `/api/enroll` (401/403/410); the installer then falls back to
  username/password login.
- No password or long-term key is ever embedded.
- The setup GUI reads the trailer from the outer installer exe path passed by
  NSIS (`--installer-exe`), shows "added to account: <username>" before
  installing, and enrolls with the token. Missing/expired trailer shows the
  login form instead.
- Backend appends with the `remote-pack` tool from this repo:
  `echo <token> | remote-pack append Remote-Setup.exe out.exe <username> <expiresAtUnix>`
  (token via stdin only). `remote-pack verify <exe>` prints username/expiry
  and token length, never the token.

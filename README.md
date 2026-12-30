# Darwaza

A local-first SSH and SFTP client for Linux, Windows and macOS: host manager, tabbed terminal with
split panes, snippets, port forwarding, a two-pane SFTP screen, and an optional
AI-assistant channel: **the assistant proposes changes and you approve them**.

Everything works **on your computer, with no account and no network**. An account
and sync between devices are optional, and the server cannot read what you store:
it is encrypted on the device with a key derived from your account password.
That is a principle, not a missing feature: the password cannot be reset by email, and
only your recovery key brings the access back.

Built with Tauri 2 (Rust), Vue 3, xterm.js and [russh](https://github.com/Eugeny/russh).
Languages: Uzbek, Russian, English, Kazakh, Kyrgyz, Turkish.

## Download

Ready-made packages (`.deb`, `.rpm`, AppImage) are on the
[Releases](https://github.com/ikhasanmusaev/darwaza/releases) page.
Arch / Manjaro: `cd packaging/arch && makepkg -si`.

### Windows

Download the `Darwaza_<version>_x64-setup.exe` installer from the same page. It is
**not code-signed**, so Windows SmartScreen will say "Windows protected your PC":
click **More info → Run anyway**. Compare the file with `SHA256SUMS` from the
release if you want to be sure it is the one we published.

Your data (hosts, settings, session recordings) lives in
`%APPDATA%\darwaza\darwaza\data`; the AI-assistant access token is in
`%LOCALAPPDATA%\darwaza\darwaza\data`. Uninstalling the app **does not delete
them**, so a reinstall finds your hosts again. For a complete removal, delete both
folders by hand after uninstalling. Passwords and key passphrases are kept in Windows
Credential Manager (entries named `darwaza`); remove them there if you want them gone.

### macOS

Download `Darwaza_<version>_universal.dmg` from the same page. One file runs on both
Apple Silicon and Intel Macs. It is signed with a Developer ID and notarized by Apple,
so it opens without warnings: open the `.dmg` and drag Darwaza into Applications.
Passwords and key passphrases are kept in the macOS Keychain.

## What it does

- **Terminal**: tabs, up to four panes side by side, search in the output, session
  recording with a built-in player, snippets.
- **Files**: two panes over SFTP. Copying between servers, resuming interrupted transfers,
  drag and drop with your file manager, preview, editing a server file in your own editor,
  permissions, deleting folders after a confirmation, bookmarks, root files through sudo.
- **Port forwarding**: local, remote and SOCKS5; jump hosts; `ssh-agent`.
- **AI assistant** (Claude Code, Codex, Cursor and other MCP clients): it proposes, you see
  every command and every changed line, and decide. It gets no connection passwords or keys.
- **A page for every server**: charts, an audit of security settings, who tries to log in,
  what has changed since the last snapshot, and “Protection”, which shows what it will
  change and how to undo it before it runs. GitHub Actions builds are there too.
- **Sync** between your devices, optional and encrypted on the device.

### Know before you rely on it

- The assistant reads without asking whatever your login can read. Files known to hold
  secrets are refused, but this stops accidents, not a determined agent. Give access only
  to servers where you accept that.
- What the assistant reads on a server goes to the company that runs the assistant, under
  its terms. Darwaza does not control that.
- “Trust for a while” lets the assistant change one server without asking. It is off until
  you turn it on, and it ends by itself.
- The audit and the login checks look at settings and logs. They do not prove that a server
  is clean and do not replace updates.

If something gets in your way, open an issue: it helps us choose what to do first.

## Build from source

You need Rust (stable), Node.js 22, [pnpm](https://pnpm.io) and the system
libraries for Tauri 2 on Linux (WebKitGTK 4.1, libsoup 3, `librsvg`, `patchelf`;
see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)).

```bash
pnpm install
pnpm tauri dev        # run in development mode (UI on http://localhost:1420)
pnpm tauri build      # the real, installable build: .deb, .rpm, AppImage
```

Build what you ship **only** with `pnpm tauri build` (`--no-bundle` is fine for a
bare binary). A plain `cargo build --release` produces the same app but pointed at
the dev server on `localhost:1420`, so it shows a white screen when no dev server
runs.

### Checks

```bash
pnpm lint
pnpm exec vue-tsc --noEmit
python3 scripts/check-locales.py            # all six languages carry the same keys
pnpm exec playwright test                   # UI tests; needs the dev server on :1420
cd src-tauri && cargo test --lib            # Rust unit tests
```

Tests that need a real SSH server are marked `#[ignore]`; `scripts/live-sshd.sh`
starts a throwaway `sshd` on `127.0.0.1:2222` without root.

## What the client sends over the network

There is no telemetry. The client opens a network connection only in these cases:

| When | Where to | Code |
|---|---|---|
| You, or an assistant you allowed, connect to a host, open SFTP or use port forwarding | the SSH servers you configured (and their jump hosts) | `src-tauri/src/commands/ssh.rs`, `sftp.rs`, `forwarding/` |
| The host list probes reachability (off until you turn it on) | the hosts you saved, TCP port only | `src-tauri/src/commands/probe.rs` |
| You connect to a host and the comparison with its snapshot is on (it is by default; at most once in 10 minutes) | that server, read-only, over the same SSH connection | `src-tauri/src/commands/traces.rs` |
| You open charts, run an audit, “Protection” or a login check | that server, over SSH | `src-tauri/src/commands/metrics.rs`, `audit.rs`, `protect.rs`, `traces.rs` |
| You linked a GitHub repository to a server | `https://api.github.com`, with the token you entered; repeated while builds run | `src-tauri/src/ci/github.rs` |
| You press Ctrl+V in a terminal with only an image in the clipboard | that server, over the same SSH connection; saved as a file only you can read, and its path is pasted | `src-tauri/src/commands/sftp.rs` |
| Once a day, unless you turn it off in *About*; and when you press **Check for updates** there | `https://darwaza.uz/updates/…` with your system, architecture and the app version. If there is no answer, it tries again in an hour. The server does not record your IP address. The daily check only tells you about a new version; downloading starts when you press the button, and the file is verified by an Ed25519 signature. For deb, rpm and msi packages the button opens the download page instead | `src/lib/updateCheck.ts`, `tauri-plugin-updater`, `src-tauri/tauri.conf.json` |
| You sign in to an account (optional); after that, sync runs by itself unless you turn it off | `https://api.darwaza.uz` or the server address you set | `src-tauri/src/sync/api.rs` |
| You press **Send** on a crash report and set an endpoint | the endpoint you typed; collection is off by default | `src-tauri/src/commands/crash.rs` |

Without an account, a linked repository, the update check and a crash endpoint, the only
traffic **from Darwaza** is to your own servers; an assistant you connect talks to its own
company by itself. To see it yourself, run the app under a connection monitor, for
example `strace -f -e trace=connect ./darwaza`, or search the sources for the
HTTP client: `grep -rn "reqwest" src-tauri/src`.

The AI-assistant channel (`darwaza-mcp`) is a local Unix socket (a named pipe on
Windows) guarded by a random token; it is not a network listener.

## License

Darwaza is free software: you can redistribute it and modify it under the terms of
the GNU General Public License, version 3 or (at your option) any later version.
See [LICENSE](LICENSE). The bundled fonts (IBM Plex Sans, JetBrains Mono) are under
the SIL Open Font License; their texts are in `public/fonts/`.
Licenses of all included libraries: [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt),
also in the app under Settings → About → Licenses. After changing dependencies, run
`scripts/third-party-licenses.py`.

## Name and logo

The **Darwaza** name and the logo are not part of the GPL grant: the license covers
the code, not the brand. If you distribute a modified version, please give it a
different name and your own logo so that people can tell it from the original.

## Contributing and security

See [CONTRIBUTING.md](CONTRIBUTING.md). To report a vulnerability, follow
[SECURITY.md](SECURITY.md) — please do not open a public issue for it.

*A short Russian version is in [README_ru.md](README_ru.md).*

# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
versioning: [Semantic Versioning](https://semver.org/).

"Unreleased" collects finished work between releases. A release is renaming that
section to `## [X.Y.Z] — DATE` and tagging `vX.Y.Z`: the release notes are
built **from these files**, not written again (`scripts/release-notes.sh`).

The changelog is kept in three languages: `CHANGELOG.md` (English, the main one),
`CHANGELOG_ru.md` and `CHANGELOG_uz.md`. Every change edits all three in one
commit; the version section headings are identical.

The version is declared in four places — `package.json`,
`src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and here;
`scripts/check-versions.sh` compares them.

## [Unreleased]

## [0.2.0] — 2026-12-10

### Highlights

- **Drag files in and out.** Drag files from a server out to your file manager or desktop, and drop files and folders from the file manager straight onto the SFTP screen.
- **Preview a file without downloading it.** Double-click a file on a server to see its text or picture right in the app.
- **The SFTP file list is now a table.** Date, size, owner and group each have their own column, and the list sorts by a click on a heading.
- **Switch the theme from the sidebar.** Dark or light, without opening Settings.
- **Trust the agent for a while.** For up to 24 hours — 15 minutes, 1 hour, 4 hours or a term of your own — the agent can work on one server without a confirmation window. Only you turn it on; a strip on every screen shows the countdown and a one-click “Stop”. This saves you clicks while you watch the work, it is not a safeguard: during the term the agent can do whatever the SSH user is allowed to.
- **Downloaded files are marked as coming from the internet on Windows and macOS,** so the system asks before running them.
- **Security fixes — please update.** In 0.1.2 the check that lets the agent run read-only commands without asking let some commands that change the server through. It is now stricter, and so are several other checks around agent plans; details are under “Security” below.

The full list follows.

### Added

- **“Trust for a while” for the agent.** You can let the agent work on one server without a confirmation window for 15 minutes, 1 hour, 4 hours or a term of your own, up to 24 hours; the window says until what time it will last and marks a term longer than 4 hours with a warning. It is turned on from the server’s menu (“⋯” or a right-click on its row) or from the sidebar, in a window that names the server and the duration before anything starts. Only you can turn it on, from the app window — the agent has no way to start or extend it. It covers plans, uploads, downloads, file writes and patches, copies, new folders, renames, service actions and tunnels on that server only. Deleting with the delete tool always asks. Darwaza also tries to ask about risky actions (removing files or packages, disks, power, accounts, firewall and network, SSH access files, the SSH service, piping a download into a shell, any step with a warning), but that check reads the text of commands and does not catch everything: the agent can do whatever the SSH user is allowed to, so turn the mode on only while you watch the work. Files also pass without a window: uploads from this computer and new files downloaded to it. Darwaza asks about known places with keys, passwords, startup files, shell, project and assistant settings, and about a new name in ~/.local/bin or ~/bin. An existing file on this computer is replaced without asking only if it or its folder is named in Settings → Security (empty by default) or the agent downloaded it during the term. Darwaza’s own program file is replaced this way only if it is named there by its exact path; Darwaza then says at once, and once more at the next start, that the agent replaced the build. “Stop” also halts a plan that is already running before its next step; transfers already started finish. Tunnels to anything other than the server itself still ask. The mode also ends if the server’s address, port, user or agent access changes. Putting the computer to sleep does not pause the term: if it wakes before the term ends, the agent goes on without a window. While it runs, a strip at the top of every screen shows the server, a countdown and a one-click “Stop”, and the sidebar shows the same countdown. The mode ends by itself at the timer, on quitting the app, on locking the key storage and on signing out or changing the account. Everything that passes without a window is written to the journal marked “trust for a while”, and the agent’s reply says that no window was shown.
- **The theme can be switched right from the sidebar.** A Dark / Light switch now sits at the bottom of the sidebar; it and the choice in Settings always show the same thing. The status line below it (“Local mode · sync…”) now opens the Account section of Settings, where sync is turned on.
- **Drag files from a server out to your file manager.** On the SFTP screen select files on a server and press “Drag out”: the app prepares copies and shows the progress, then gives you a handle — press it and drag to a file manager or the desktop. Regular files only, up to 100 files and 2 GB at a time; for more, use an ordinary transfer.
- **Drop files from your file manager onto the SFTP screen.** Drag files or folders from the system file manager onto a server pane — left or right — and they upload into the folder open there, through the usual transfer bar. The pane under the cursor is highlighted. Until now this worked only in the file panel beside the terminal.
- **Preview a file without downloading it.** Double-click a file on the SFTP screen, or select it and press “Preview”: the window shows the text or the image, and for a file it cannot show — offers to copy it to the other pane. Text shows its first 256 KiB, PNG, JPEG, GIF, WebP and BMP pictures up to 4 MiB show whole, anything else is reported as binary. The kind is decided by the file's bytes, not its name; SVG is shown as source text.
- **Copying folders with many small files is several times faster on distant servers.** Files used to go strictly one by one, and each small file costs a few round trips. Now up to four small files are copied at the same time; large ones still go one at a time. Progress, cancelling, conflicts and the rule that a half-copied file is removed work as before, and an error still names the file where it stopped.
- **An interrupted download continues where it stopped.** A failed or cancelled download used to be deleted, so a retry started from zero. Now the unfinished file is kept in Darwaza's private folder (not in Downloads, where anyone who can drop a file there could have swapped its beginning), and a retry continues from there — but only if the file on the server has not changed (same server, path, size and modification time); otherwise it downloads again from scratch, so an old piece is never glued to a new tail. The file gets its final name only when it is complete. Pieces not retried for a week are removed.
- **Transfers wait in a queue, show speed and time left, and can be retried.** The bar at the bottom of the window shows waiting transfers below the running ones, the speed and time left next to each running one, and a “Retry” button on a failed or stopped one. At most three transfers run at once; the rest wait and start by themselves as places free up, and a waiting one can be cancelled. Speed is smoothed so it does not jump, with an estimate of the time left. A failed or cancelled transfer can be started again with the same settings.
- **File properties and permissions.** Select a file or folder on the SFTP screen and press “Properties”: the window shows the path, size, dates, owner and group, and where a link points. Permissions are changed with read/write/execute checkboxes for owner, group and others, with setuid/setgid/sticky, or by typing the octal value — both stay in step, and nothing is sent until you press “Apply”. For a file or folder, on a server or on this computer, the app can now report size, dates, owner and permissions (`rwxr-xr-x`, with setuid/setgid/sticky) and change the permissions; the owner and dates are never touched. A symbolic link is shown as a link with its target.
- **Root-owned files on a server can be opened through sudo.** A server panel on the SFTP screen has a `root` switch: it first tries without a password, and asks for the sudo password only if the server wants one — the password is sent once and saved nowhere. While root is on, the panel says so in red, and one click returns to the regular user. The panel talks to `sftp-server` started under `sudo` in a separate channel, so everything it already does — listing, copying, editing — works with root rights. The sudo password, if the server asks for one, is sent once and never stored.
- **A file on a server can be edited in your own editor.** Select a file in a server panel and press “Edit in your editor”: the file is downloaded to a temporary copy and opened in the program you normally use for it; when you save, the change goes back to the server by itself. If the file changed on the server while you were editing, nothing is overwritten until you decide. The previous version stays next to it as `.darwaza-bak`, the file's permissions are kept, and the temporary copy is deleted when you finish and on the next launch. Each file being edited has a line at the bottom of the window — open, sending, saved — and if the server copy changed, that line asks whether to overwrite it or not to send; declining leaves the server untouched and shows where your copy is. A file that the system would run instead of open (`.bat`, `.js`, `.vbs`, `.command`, `.desktop` and the like) gets a `.txt` suffix on the copy, so it opens in an editor rather than running on your computer. Editing a symbolic link edits the file it points to, and the link stays a link.
- **Folder paths are breadcrumb trails.** Click a parent segment to go there, or click the current segment to edit the whole path; Enter navigates and Escape cancels.
- **File lists sort by name, size or date.** Click a column heading to sort and click it again to reverse; folders stay at the top and `..` remains first.
- **File panels can be used from the keyboard.** Arrow keys move the selection and Shift+arrows extend it; Enter opens, Backspace goes up, F2 renames, Delete asks for confirmation, and F5 refreshes.
- **The `..` row opens the parent folder in either file panel.** Double-click it or press Enter; the row disappears at the filesystem root.
- **A folder with files inside can be deleted from the file panels.** Before, only an empty folder could be deleted. Now the app first counts what is inside and asks once, naming how many files and folders will go and how much they weigh, and says plainly that it is permanent. Links are deleted themselves: what they point to stays untouched. A long deletion can be stopped; if it stops on an error, the panel names the file it could not delete and how much is already gone. This works on servers and on your computer.

### Changed

- **The file list on the SFTP screen is now a table.** Columns: name with the permissions under it (`drwxr-xr-x`), modified, size, owner and group, type. Nothing is left blank — where there is no value there is a dash. On a narrow pane the type column hides first, then the owner; headers stay above their columns while you scroll.
- **The strip with arrows between the two panes is gone**, so the panes get its width. Copying to the other side is now a button in each pane's own row of buttons; dragging between panes works as before.
- **File properties show the owner and group by name**, not only by number — both on a server and on this computer. Where the name is unknown, the number is shown.
- **The terminal's file panel and the Files screen now use the same browser pane.** Parent navigation, keyboard controls, sorting and editable breadcrumbs behave consistently in both places.

### Fixed

- **Forwarding a port on `localhost`, `::1` or a `127.x.x.x` address no longer shows the “port will be exposed to the network” warning.** Only your own computer listens on these addresses; the warning stays for every other one.
- **The “⋯” menu of the lowest servers in the list is no longer cut off.** It opened inside the table, so for the last rows the bottom edge of the list hid it and the items only showed after scrolling. The menu is now drawn above the window, opens upwards near the bottom edge, closes on Esc, a click elsewhere or scrolling, and works from the keyboard.
- **A plan that stopped on a failed step is no longer titled “stopped at a blocked step”.** The result window names the real cause — an error or a blocked step — and says how many steps were done. And when a plan expires or the agent disconnects while its card is open, keyboard focus moves to the button that closes the card instead of staying on a disabled one.
- **Signing in to sync survives a restart.** The saved login was never read back: after restarting the app you looked signed out. Now it is restored at launch, or right after you unlock the vault if you use a master password.
- **The confirmation window no longer misses a plan that arrives right after it opens, and a slow notification daemon can no longer hold it back.** The agent's plan used to be sent to the window only after the system notification returned, and on Linux that call blocks; if the notification service answered slowly or not at all, the plan appeared too late or not at all and expired unseen. The plan now goes to the window first, the notification runs on the side, and the window subscribes to plans before it asks for the waiting ones.
- **A minimized or hidden window is shown when the agent asks for confirmation.** The confirmation used to wait up to five minutes, only blinking in the taskbar, and a plan nobody saw expired. Now the window is restored (without taking focus), and the log says what state it was in.
- **The agent's confirmation window names the session that is asking.** It used to say "unknown client" (in Russian, in the middle of any language). Now it shows the agent session name, for example `darwaza-cyber (claude-code)`, taken from the session itself; if nothing is known, the window writes "unknown" in your language.
- **Darwaza no longer opens a second copy of itself.** Switching windows or starting it again from the launcher used to spawn a new process each time. Now a second start just brings the already open window to the front.
- **New files are easy to spot after a refresh.** They are selected and highlighted for two seconds; if the first one is off screen, the list scrolls to it. Ordinary refreshes keep the scroll position.
- **Downloading files over SFTP is several times faster on slow or distant servers.** The app used to ask for the next 32 KiB only after the previous answer arrived, so on a link with a long delay a 40 MB file took minutes while plain `ssh` was quick. Now many requests are in flight at once (like OpenSSH's `sftp`), in the file panels, in folder copies, between servers and for the agent. Uploads got a deeper request window too.
- **The file list no longer jumps after a copy, upload or edit.** The list used to be reloaded from scratch: the selection was lost and the scroll position could reset. Now it refreshes in place, the selection stays on the same files, and the app knows which entries are new (the panel highlights them in the next change).
- **The agent can write systemd unit files again.** After writing a `.service` or `.timer` the app checks it before any restart, but the check was run without the file name, always failed, and every unit was rolled back. Now the written file itself is checked; drop-in `.conf` files are not checked by this command and are written as they are.
- **On a Mac, the “Darwaza is waiting for your decision” notification goes through the macOS Notification Center.** It used a mechanism Apple retired in macOS 11, so the notification could silently fail to appear. Now macOS asks for permission the first time a notification is actually needed, not at launch, and clicking the notification brings the Darwaza window forward. If notifications are turned off in System Settings, the Dock icon still bounces, and the refusal is written to the app log instead of being lost.

### Security

- **On Windows and macOS, every file downloaded from a server is now marked as coming from the internet** (Zone.Identifier on Windows, quarantine on macOS), so the system asks before running it. Before, only copies prepared for drag-out were marked, and only on Windows. If the mark cannot be set (a FAT drive, for example), the file still downloads and the reason goes to the log. Linux is unchanged.
- **Turning on AGENT access in the server list now spells out what the assistant gets.** The confirmation window says it plainly: every file the server login can access is read without asking, including passwords and keys in them; saved sudo commands are listed; the assistant may pass what it reads on to its AI service; changes run only after you approve them. It also says that when access is turned off, what is already approved still finishes.
- **Server key fingerprints are shown in full in the `known_hosts` import too.** A long fingerprint in the import list used to be cut off with an ellipsis — including in the conflict row, where the saved key has to be compared with the new one. And in the server key confirmation window the focus now always sits on “Disconnect”, also when prompts come one after another: a stray Enter never means “trust”. The trust button also stays inactive for the first moments after each prompt appears, so a double click cannot trust the next server’s key.
- **The agent's file changes are shown place by place.** Two edits far apart used to look like the whole middle being rewritten. Changed line endings and a missing final newline are now visible too.
- **Restarting the app no longer resets the master-password attempt limit.** The count of wrong attempts and the pause are kept between launches, parallel attempts share one limit, and a wrong two-factor code now leads to the same pause.
- **The agent's plan window shows hidden characters.** Characters that are invisible or reverse the text (U+202E, zero-width, unusual spaces) are now spelled out, like `⟨U+202E⟩`, so you approve what will actually run.
- **A plan whose agent has gone can no longer be approved.** If the agent disconnects while you decide, its plan is withdrawn. A plan you already approved still runs to the end.
- **The agent no longer writes to a file it could not read.** Any read error used to count as "no such file": no backup was made, and a rollback deleted the file. Now only a genuinely missing file is created; a file that is not UTF-8, or that changed while you were deciding, is left alone. The backup copy gets the file's own permissions, and the previous backup is kept as `.darwaza-bak.1`.
- **A plan step killed by a signal counts as failed** and stops the plan.
- **Protected files are recognised however the path is written** (`/etc//shadow`, `/etc/./sudoers`), and the agent cannot move or delete `.ssh`, `/etc/ssh`, `/etc`, `/root` or `/home` as a whole. A download into `~/.ssh`, a login script or Darwaza's own data is called out in the plan.
- **A command in an agent's plan reads in the order it will run.** Hebrew or Arabic letters inside a command or a diff line used to reorder the characters next to them on screen, so the command you approved could look different from the one that ran. Commands and diff lines are now always laid out left to right, character by character.
- **A replaced file on a server is no longer readable by others while it uploads.** Uploading over an existing file (by the agent, or when saving an edit) used to create the new file with default permissions (`0644`) and restore the old ones only afterwards: for the length of the upload a `.env` or key with `0600` could be opened by any user of the server. The new file is now created with the old permissions from the start, and if they cannot be restored exactly, the upload is rolled back. The new file is also created exclusively, so a symbolic link slipped in at that path during the upload is not followed. When you work as root, the file also keeps its owner and group, so a service that read it before can still read it.
- **The agent can no longer run code without confirmation by quoting a flag.** The "reading" check compared words literally, so `find / '-exec' sh '-c' …` (or `"-delete"`, `\-exec`) was taken for a harmless search and ran without asking. Now quotes and backslashes are removed first, exactly as the shell does, and anything that cannot be read unambiguously (`$`, unclosed quotes, braces) goes to confirmation. Plain quotes around harmless words still pass.
- **The "never, even with confirmation" ban now sees through wrappers.** `sudo mkfs`, `env reboot`, `nice`/`timeout`/`nohup …`, `bash -c "mkfs …"`, `eval`, `su -c`, `xargs` and `find -exec` were let through because only the first word was checked.
- **"Reading" commands that could write are tightened:** `journalctl --vacuum-size`/`--rotate`, `ss -tK`/`-D`, `date -s` or a bare date, `hostname NAME` and `file -C` now need confirmation.
- **A command the agent "types for you" cannot run itself.** Ctrl-O (`\x0f`) in bash or zsh executes the typed line, and Tab or Esc drive the shell; any control character is now refused, so the line is only typed and Enter stays yours.
- **A server that suddenly shows a key of another type now gets the “key changed” warning.** Known keys were looked up by host and key type together, so if a server known by its ed25519 key answered with an ECDSA key, you saw the calm “new host” question. An attacker in the middle chooses the key type, so that was the easy way past the warning. Now any accepted key of the host counts, and the warning shows the previous key with its type.
- **With a master password, the sync account key is now locked behind it too.** The key that decrypts your synced hosts and snippets, and the sign-in token, were always kept in the system keyring, even with a master password on, so any program able to read the keyring could get them. Now they are stored the same way as server passwords: in the encrypted vault while the master password is on, in the keyring otherwise, and they move along when you turn the master password on or off.

## [0.1.2] — 2026-11-14

### Added

- **Darwaza for macOS.** One download works on both Apple Silicon and Intel Macs. The app is signed with a Developer ID and notarized by Apple, so it opens without the “unidentified developer” warning: open the `.dmg` and drag Darwaza into Applications. Updates on a Mac arrive the same way as on Linux.
- **When a name is already taken, the app asks what to do: replace, keep both or skip.** For a folder, replace means merge: files with the same names are replaced, everything else in it stays. “Keep both” is the default, so Enter never overwrites anything, and with several clashes you can answer once for all of them. A replaced file is written next to the old one first and swapped in only when it has arrived whole: a broken connection or Cancel leaves the old file as it was.
- **Several files at once in both file panels:** Ctrl+click (⌘ on Mac) adds an item, Shift+click selects a range. The selected items are transferred, dragged and deleted together; deleting asks once for all of them.
- **The file panel in a terminal tab transfers folders, shows progress and can be stopped.** The arrow buttons used to copy one file at a time behind a spinner, could not take a folder, and overwrote a file of the same name. Now buttons, dragging between the sides and dropping from your file manager all go through the transfer bar at the bottom: a folder goes whole, and a name that is already taken is asked about. Both sides refresh when a transfer finishes.
- **File panels: hidden files, dates, permissions, filter and copy path.** A button hides or shows names starting with a dot, in both file panels. Rows show when the file was changed, and the side panel also shows `rwxr-xr-x` on a wide window; hover a row to see both. The server side has a name filter and a button that copies the selected item's path, or the open folder's.
- **A link to a folder opens with a double click,** for instance `/var/www` when it is a link. A link to a file is left alone.
- **Ctrl+V with an image in the clipboard works in programs on a server, Claude Code included.** The image goes to the server over SFTP as a file only you can read, and its path is pasted. Such a program only sees the server's clipboard, so a picture from your computer never reached it. Without an image Ctrl+V still sends `^V`; files stay in the server's `/tmp` until it clears them.

### Changed

- **The label next to the tabs shows when the network is bad, not just that you are connected.** It stays green while the server answers quickly, turns orange when replies take 300 ms or more or one check gets no answer, and red at 1.5 s or when the server stops answering — then it reads “Server not responding…”. Before, it said “Connected” in green even with the network gone, until the connection finally dropped. A bad link is rechecked every two seconds, so you see it come back sooner.

### Fixed

- **Deleting a non-empty folder explains why it did not work,** and in the Files screen an error after creating, renaming or deleting no longer vanishes the moment the list refreshes.
- **Uploading a file whose name already exists on the server no longer destroys the old one.** A file dropped onto the server replaced the one with the same name, and cancelling or a broken connection then deleted the half-uploaded copy — so the original was gone entirely. Now the upload gets the next free name, `report (2).txt`, as downloads already did.
- **On macOS the app's shortcuts use Cmd, as in every Mac app:** ⌘T, ⌘W, ⌘K, ⌘F, ⌘1…9, ⇧⌘D/⇧⌘E, ⇧⌘B, and tabs also switch with ⇧⌘[ and ⇧⌘]. Ctrl is left to the shell, so Ctrl+W, Ctrl+K and Ctrl+F do what they do in a terminal. Option+arrows move by words again, in the terminal and in input fields; tabs and panes switch with ⌥⌘+arrows instead. ⌘W closes the tab, not the whole window with every session in it. Hints in menus show the Mac symbols.
- **Copying from Claude Code in fullscreen, tmux and vim with the mouse now reaches your clipboard.** These programs send the text with OSC 52, which the terminal ignored. Only writing is accepted, and only while that terminal has focus: a server cannot read your clipboard.
- **Ctrl+Shift+C on Linux writes to the system clipboard directly,** and a failed copy goes to the log instead of vanishing.
- **On a slow network, closing a tab, typing and server output no longer wait for the latency check.** The `ms` next to the tab was measured inside the same queue that handles everything else, so on a lossy link each check paused the session for up to three seconds. Checks, SFTP, agent commands and port forwards now run beside the terminal, and saying goodbye to a server that does not answer takes at most a second.
- **Option works as Meta in the terminal on macOS.** `Option+b` and `Option+f` — word back and word forward in the shell — sent a special character instead of an escape sequence, so moving by words did nothing. In exchange, typing special characters with Option (`Option+e` for “é”, say) no longer works inside the terminal.
- **Cmd+C copies the terminal selection on macOS.** Only Ctrl+Shift+C and Ctrl+Insert did, and the system shortcut did nothing: the terminal keeps its selection apart from the page, so there was nothing for the system to copy. With nothing selected the keystroke is left alone, so copying in input fields is unchanged. Cmd+V already pasted and is untouched.
- **The clipboard works in the terminal on macOS, and asks for nothing.** Reading and writing now go through the system clipboard (NSPasteboard) instead of the page: on the app's own scheme `navigator.clipboard` either wants permission or is missing, and it never hands over an image at all — so Ctrl+V with a screenshot in the clipboard could not reach a server. An image copied as TIFF is converted to PNG. Text lying next to an image still counts as text: only a picture goes to a server.

### Security

- **On Linux, other users of the computer can no longer read the app's log or crash reports.** The folders were open for reading (`0755`) and the log files too (`0644`), and the log holds host names, addresses and paths. Now the folders are `0700` and the files `0600`, including those already written.

## [0.1.1] — 2026-11-05

### Added

- **Logs are visible in Settings** (Reports): the path and an “Open folder” button for the app log, and a list of the AI assistant's actions across all hosts, refusals included.
- **The client is now open source** under the GPL-3.0-or-later license. The source, build instructions and the list of everything the app sends over the network are in the repository; the Darwaza name and logo are not part of the license.
- **Whole folders can be transferred in the SFTP screen — in both directions and straight between two servers.** Progress is by the total size of the folder, it can be cancelled, and on an error the message names the file where it stopped. Nothing is overwritten (a copy gets a free name such as `proj (2)`), symbolic links are not followed or copied, and a half-copied file is removed. Copying between servers streams through the app without touching your disk.
- **SFTP is a permanent sidebar item with its own screen.** Two panes, each showing this computer or any server from your list; open two servers side by side, browse, create folders, rename, delete (with confirmation) and copy files between this computer and a server by button or drag and drop. If the host already has an open terminal tab, its connection is used; otherwise a separate files-only connection is made (no shell on the server).
- **The sidebar header shows the real app version** instead of a fixed "v0.1".
- **The assistant (agent access) works on Windows.** The app and `darwaza-mcp` talk over a named pipe whose name is derived from the token, so nobody can take the name before the app and get the token. The token is still checked in every request.
- **Space on a focused host row opens editing** (the pencil), Enter still connects; the row hint says so.

### Changed

- **A bare Ctrl+V in the terminal pastes nothing:** only `^V` is sent to the shell; paste with Ctrl+Shift+V or Shift+Insert.
- **The names the app stores your passwords under have changed** (the system keyring entry and the master-password check string now say Darwaza, not the old working name). Existing entries are carried over on their own the first time they are read or the master password is entered; nothing needs to be re-typed.
- **Larger text in the SFTP file lists and path bar,** and the right pane no longer runs past the window edge when a path or file name is long.
- **"Open previous tabs on start" is now off by default.** The app starts clean, without tabs; with the setting on it behaves as before. Tabs saved earlier are not erased — they come back if you turn it on.
- **The AI assistant settings in the host form are one collapsible section at the bottom, "For the AI assistant", collapsed by default.** Access, the risk warnings, read-only sudo commands and the assistant's notes live there; the notes block appears only when the assistant has written something. A collapsed section keeps its values, and a mark in its header shows when access is on or notes exist.

### Fixed

- **Windows build:** login through ssh-agent and agent forwarding no longer depend on a unix socket; the OpenSSH agent (`\\.\pipe\openssh-ssh-agent` or `SSH_AUTH_SOCK` if it holds a pipe path) is used.
- **The "ssh-agent not reachable" message no longer names a Unix-only variable.** On Windows the agent lives in the OpenSSH named pipe, not in `SSH_AUTH_SOCK`; the hint now just says to check that your system's ssh agent is running.
- **Saved passwords of unused accounts are moved to the new keyring name too.** After the rename, a password was moved only when something read it; an account with no hosts kept its entry under the old name for good. Now one pass at the first launch moves them all, and repeats on the next launch if the keyring was unavailable.
- **The agent plan confirmation window is fully in your language.** The reason a step is blocked, the step kind labels (check, edit, service…) and the "blocked / skipped" counters used to be in Russian or English whatever the interface language.
- **The caption at the bottom of the sidebar is no longer cut off.** "Local mode · sync off" ran past the edge in the Russian interface and now wraps.
- **Agent forwarding no longer hangs `ssh` and `git` on the server.** If your computer has no agent (or `SSH_AUTH_SOCK` points to nothing), Darwaza does not ask for forwarding and closes an already opened channel at once — before, the remote command waited for an answer that never came, until a timeout.
- **Ctrl+Shift+V and Shift+Insert paste text copied in other apps on Linux (Wayland).** Before, only text copied inside Darwaza itself was pasted and a foreign one was silently ignored; the clipboard is now read by the app itself, and a read error goes to the log instead of vanishing.
- **Spaces around a host address, user name and title no longer break the connection.** A host saved as ` 1.1.1.1` tried to connect to `root@ 1.1.1.1` and failed. Spaces at the edges are now trimmed on save and on connect, for hosts already saved or imported too; an empty value or a space inside the address is reported as an error.
- **Editing an existing host no longer asks for the password again.** Changing the group or the title meant typing the password anew; an empty field now means "keep the saved one", and the password is required only when creating a host.

### Security

- **On Windows the agent pipe is closed to other users and the token stays on the machine.** The pipe is created for the current user only, `darwaza-mcp` sends the token only after checking that the pipe was created by your own process, and the token file lives in `%LOCALAPPDATA%` (not the roaming profile) with access for you alone.

## [0.1.0] — 2026-11-01

The first public release of Darwaza — an SSH client that runs entirely on your
computer. An account and sync between devices are optional; the server cannot
read your data, it is encrypted on the device.

### Highlights

- **Works without an account and without a network.** Not a "free tier" but a
  principle: hosts, keys, terminal, SFTP and port forwarding work locally, and a
  sync error blocks nothing.
- **Hosts and groups.** A table with group, key and probe status, search and
  filters. A host connects with a double click or Enter. Import of
  `~/.ssh/config` and `known_hosts`; conflicting keys are shown separately.
- **Terminal with tabs and panes.** Up to four panes in any layout:
  Ctrl+Shift+D splits to the right, Ctrl+Shift+E downwards, dividers are dragged
  with the mouse, and a tab can be dropped on the edge of the terminal. Tab
  context menu: duplicate, rename, split, reconnect, close others.
  Alt+arrows switch tabs and panes; buffer search, output bookmarks, session
  recording in asciinema format, command palette (Ctrl+K), six terminal themes.
- **Copy and paste without surprises.** Ctrl+Shift+V and Shift+Insert paste the
  text whole and exactly once — a multi-line chunk is not executed line by line
  before you have read it. Ctrl+Shift+C and Ctrl+Insert copy the selection.
  Hotkeys work with a Cyrillic keyboard layout too.
- **Tabs come back after a restart** — one by one, so that password prompts do
  not pour in all at once. Can be turned off in settings.
- **Connecting: password, key, SSH agent, ProxyJump, agent forwarding,
  interactive authentication.** The host key is checked on the first connection;
  a mismatch gets a separate warning.
- **If it did not connect, you are told why:** the server refused the connection,
  did not accept the credentials, the host name was not found — in the interface
  language, without raw engine strings.
- **SFTP** — two panes, navigation, streamed file transfer. The "Files" button in
  the terminal sidebar opens the files of the current session.
- **Port forwarding** — local, remote and dynamic (SOCKS5), with autostart on
  connect.
- **Snippets** with substitution of `{{host}}`, `{{user}}`, `{{port}}`, `{{name}}`.
- **Secrets in the system keyring** (KWallet, GNOME Keyring); no passwords in the
  database. A new settings section shows where exactly they are kept. If there
  is no keyring, the app warns you before you type a password and offers a
  master password or entering it on connect.
- **Master password** (Argon2id + AES-256-GCM) and a second factor (TOTP) on top
  of it.
- **Account and sync between devices** — optional. A forgotten password can be
  recovered with a key on paper: 32 characters issued at registration. There is
  no reset by e-mail and never will be — the server cannot read your copy; that
  is how the system is built, not a shortcoming.
- **Update check** — only on your button in "About"; the app never goes to the
  network on its own. A downloaded update is verified by signature.
- **Six interface languages:** uz, ru, en, kk, ky, tr. Light and dark themes,
  the Darwaza palette, fonts bundled with the app.
- **Crash reports to disk.** Collection is off by default; the app sends nothing
  anywhere.

### AI assistant (agent access)

The assistant works only with hosts where you have enabled access for it, and
does nothing without your confirmation except reading.

- **A plan with confirmation.** You see how the assistant introduced itself,
  which session it comes from, the server address, the user and the time left
  before the automatic refusal. Steps are labelled by nature (check, service,
  file edit, command), file edits are shown as a line-by-line diff. The safe
  action — reject — has the focus.
- **A forbidden step is shown but never executed.** It is struck through with the
  reason, and execution stops before it.
- **The plan result without false success:** how many steps were done, where the
  error was, what is forbidden, what did not run. There is no command output in
  the result — it may contain passwords. An expired plan is marked and cannot be
  confirmed.
- **The app calls you when your decision is needed:** the taskbar icon lights up
  and a notification arrives. It contains neither commands nor host names. On KDE
  Plasma (Wayland) the notification is critical and does not close by itself.
  Can be turned off in settings.
- **What the assistant can do:** a server summary in one call, file search,
  reading logs while they run, editing large configs by describing the change,
  safe service restarts (configuration check before and state check after), work
  with files on the server, copying between servers directly, access to internal
  services through a tunnel that closes by itself, your snippets (behind a
  separate switch that is off by default), a note about the server and a journal
  of earlier actions.
- **Individual sudo commands** can be allowed to the assistant as a list on a
  specific host. Without the list nothing is allowed.
- **A tab with a typed command.** For what the assistant may not do itself, it
  types the command into the terminal, and you press Enter.

### Security

- **A master password shorter than 12 characters is not accepted** — the check is
  in the core, not only in the window.
- **Session recordings and the database are closed to other users of the
  computer.** A recording holds the whole terminal output — configs, tokens,
  echoed passwords. The data and recordings directories are `0700`, files are
  `0600`.
- **Changing the account password does not risk synced data.** Records are
  encrypted with a separate key that the password only unlocks.
- **A step of a confirmed plan is not cut off midway** (up to 15 minutes), so the
  server is not left half-changed; a read-only command is cut off after 30
  seconds.
- **Enabling the assistant's access to a host needs a separate confirmation;**
  disabling happens at once.

### Foundation

Where it all started (the first working version, May 2026):

- Hosts and groups: create, edit, delete, search, import of `~/.ssh/config`.
- SSH connection with a password or a private key, a server PTY, several
  simultaneous sessions, keep-alive.
- Terminal on xterm.js: tabs, buffer search, copying, links, font settings.
- Known hosts by TOFU: confirmation on the first connection, a separate warning
  on a key mismatch, a management page.
- Secrets in the system keyring — no passwords in the database.
- Interface languages: uz, ru, en.

<!-- Comparison and release links will appear here once the project address is
     known. Inventing one beforehand is wrong: a wrong link in release notes is
     worse than none — people follow it and do not come back. -->

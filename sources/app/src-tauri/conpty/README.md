# ConPTY

`conpty.dll` and `OpenConsole.exe` are shipped next to the app executable on Windows (see `tauri.windows.conf.json`).
`portable-pty` prefers a `conpty.dll` found there over the ConPTY that is built into Windows.

The ConPTY built into Windows keeps its own copy of the screen and gets out of sync with xterm.js when the
column count changes, which duplicates or drops lines. The version shipped here passes the shell output through
unchanged and asks the terminal for the cursor position after a resize, so the columns can follow the window size.
WezTerm and Zed ship the same files for the same reason.

- Source: NuGet package `Microsoft.Windows.Console.ConPTY` (https://github.com/microsoft/terminal)
- Version: 1.25.261109001, x64 and arm64
- License: MIT, © Microsoft Corporation

The files are not committed. `build.rs` downloads the package when building for Windows, checks the SHA-256 of
both files and places them in this directory. Files that are already here with the right checksum are reused.

If the files are missing at runtime, `conpty.dll` either fails to load or silently falls back to the console host
built into Windows. The app logs a warning and keeps the column count fixed in that case.

## Updating

1. Change `VERSION` and `URL` in `build.rs` to the new package (attached to the releases of microsoft/terminal).
2. Update the SHA-256 of `conpty.dll` and `OpenConsole.exe` for x64 and arm64 in `build.rs`.
3. Delete the files in this directory and build once.

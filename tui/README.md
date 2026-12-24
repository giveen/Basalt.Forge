# Basalt Forge: terminal edition

The Basalt Forge desktop app as a full-screen terminal program, for servers,
SSH sessions and machines without a desktop.

## Build and run

From the Basalt.Forge folder (needs the Rust toolchain):

```sh
cd tui
cargo build --release
./target/release/basalt-forge-tui
```

The engine side is the same as the desktop app: a Basalt install, its Python
environment with NumPy, and `bin/basalt-bench` for live runs.

Over SSH, run it inside `tmux` or `screen`. Closing the terminal stops the
running optimizer, but a multiplexer keeps both alive.

## Keys

| Key | Action |
| --- | --- |
| Tab, arrows, h j k l | Move between controls |
| Enter, Space, mouse | Activate |
| F1 | Guide & info |
| F2 F3 F4 F5 F6 | Optimize, Current run, Profiles & runs, Hardware, Settings |
| F8 | Open result |
| Ctrl+R / Ctrl+P / Ctrl+S | Run / Preview plan / Save settings |
| PgUp, PgDn, wheel | Scroll the page, or the open dialog |
| ? | Key help |
| q, Ctrl+Q, F10 | Quit (asks first if work is running) |

## How it relates to the desktop app

- The optimizer, install checks, settings, run history and process control are
  the same source files from `../src`, compiled into this program.
- Data is shared: settings and runs live in the same folder. Only one of the two
  apps can be open at a time.
- Desktop-only items are not included: the applications menu launcher for the
  AppImage, window placement, display/GPU retry and the bundled fonts.
- "Copy" uses the terminal clipboard (OSC 52) plus `wl-copy` or `xclip` if
  present. Without a desktop, "Open folder/report" copies the path instead.
- Child process errors go to `tui.log` in the data folder.
- `COLORTERM=truecolor` gives the exact colors; otherwise 256 colors are used.
- A terminal of 104 columns or more shows the sidebar. The minimum is 60×16.

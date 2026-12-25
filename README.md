# Wi-Fi Switcheroo

A small Windows 11 tray app that joins the right Wi-Fi network for the app you are using.

Pair an app with a saved Wi-Fi network. When that app has been in front for two
seconds and the device is on another network, it switches. Apps without a rule
change nothing.

## Use

Run `wifi-switcheroo.exe`. It lives in the tray:

- **Left-click** opens the settings, where you add apps and pick their network.
- **Right-click** shows the current network, pause, the periodic check, start
  with Windows, and quit.

Good to know:

- Networks must already be saved in Windows. Passwords are never read or stored.
- Wi-Fi is shared by the whole device, so a switch briefly interrupts every app.
- It never leaves the current network for one that is not in range.
- With "Check periodically" off, it switches once when a paired app comes to the
  front and then leaves the network alone.
- Windows only shows Wi-Fi details to apps with location access. If that is off,
  a notification links to the right settings page.

Settings are kept in `%APPDATA%\wifi-switcheroo\config.toml`.

## Build

Needs Rust, the Visual Studio C++ build tools and the Windows SDK.

```powershell
cargo build --release
cargo test
```

If the source is kept in WSL but built by Windows, point the build output to a
Windows folder, which is much faster. Create `.cargo/config.toml` (not in git):

```toml
[build]
target-dir = "C:\\path\\to\\a\\build\\folder"
```

## Branches and releases

| Branch | Purpose | What runs |
|---|---|---|
| `feature/*` | Development | Format, lint and tests, on the pull request into `release` |
| `release` | Next version | The same checks, a build, and a pre-release such as `v0.1.0-rc.3` |
| `main` | Stable versions only | The same checks, a build, and the final release such as `v0.1.0` |

1. Branch from `release`: `git switch release; git pull; git switch -c feature/my-change`.
2. Open a pull request into `release`. Merging it publishes a pre-release to try.
3. When it is ready, open a pull request from `release` into `main`. Use a merge
   commit, not squash, so the two branches keep the same history.
4. Raise `version` in `Cargo.toml` on a feature branch to start the next version.
   `main` publishes each version once.

## Layout

- `crates/core`: rules, settings file and switching decisions. No OS calls.
- `crates/platform`: everything that talks to Windows. A macOS version adds a
  module here with the same functions.
- `crates/app`: the program. The tray mode uses plain Win32. The settings window
  uses GPUI and runs as a separate process that exits when closed.

`cargo run -p switcheroo-platform --example probe` prints what the app can see:
the front app, the current network and the saved networks in range.

The settings window uses the [Inter](https://github.com/rsms/inter) font, under
the SIL Open Font License in `crates/app/assets/fonts/inter`.

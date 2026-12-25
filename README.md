# Wi-Fi Switcheroo

Wi-Fi Switcheroo is a lightweight Windows 11 tray app that automatically switches your Wi-Fi network based on the app—or browser website—you're actively using.

If you juggle multiple networks (for example, an internal dev/staging Wi-Fi for database tools or internal browser dashboards, and your regular Wi-Fi for everything else), Wi-Fi Switcheroo handles the switching quietly in the background. When a paired app or matching browser tab stays in front for two seconds, it connects to that rule's saved Windows Wi-Fi profile. Apps without a rule leave your connection untouched.

## Install

Download the latest release from [GitHub Releases](https://github.com/jateez/wifi-switcheroo/releases):

- **Installer (recommended):** run `wifi-switcheroo-x64-setup.exe`. It installs per-user into `%LOCALAPPDATA%\Programs\WifiSwitcheroo` (no admin rights required), adds a Start Menu shortcut so Windows Search finds **Wi-Fi Switcheroo**, registers it in Windows Installed Apps, and optionally enables startup at sign-in.
- **Portable:** download `wifi-switcheroo.exe` and run it directly. You can also run `wifi-switcheroo.exe --install` (or toggle **Start with Windows** in Settings) to copy it to `%LOCALAPPDATA%\Programs\WifiSwitcheroo` and create the Start Menu shortcut automatically. `wifi-switcheroo.exe --uninstall` removes those entries cleanly.

## How It Works

Launch **Wi-Fi Switcheroo** from the Start Menu (or run `wifi-switcheroo.exe`). It sits quietly in the system tray:

- **Left-click** the tray icon (or launch the app again from Start Menu) to open **Settings**.
- **Right-click** the tray icon to see the active network, pause switching, toggle periodic checks, toggle Start with Windows, or quit.

### Adding App & Browser URL Rules

1. Click **+ Add app** in Settings. A searchable picker opens immediately, grouping suggestions into:
   - **Open now** — currently open windows (including Microsoft Store apps).
   - **Frequent & recent** — your most-used apps from Windows launch history (`UserAssist`) and apps Wi-Fi Switcheroo has seen you focus.
   - **Installed apps** — Microsoft Store / MSIX apps (like **WhatsApp** and **Windows Terminal**) plus common desktop and developer tools (**VS Code**, **DBeaver**, **Postman**, **Bruno**, **Apidog**, **DBX**, **Zed**, **Cursor**, **Discord**, **Slack**, browsers, and more).
   - Or click **Browse for any `.exe`…** at the bottom for portable tools.
2. Pick a saved Windows Wi-Fi network for the app. Rules normalize version numbers in paths (such as `app-1.0.9243\Discord.exe` or versioned `WindowsApps` folders), so app updates don't break your rules.
3. **Browser URL / website rules:** for supported browsers (Chrome, Edge, Brave, Firefox, Opera, Vivaldi, Arc, Zen, etc.), you can pair different websites with different Wi-Fi networks—without installing any browser extension:
   - Click the **Any URL (click to filter)** chip on a browser rule and enter a hostname, prefix, wildcard (`*.internal.example`), or `host/path` filter (e.g. `staging-portal.example.com`).
   - Click **+ URL rule** to add another rule for the same browser—for example, route `staging-portal` to SSID X while keeping an **Any URL** fallback rule on SSID Y for all other tabs.
   - URL-specific rules always beat fallback rules, longer/more specific patterns win, and host-only filters never accidentally trigger when you search for that hostname on a search engine.

### Periodic Check & Appearance

- **Check periodically:** when enabled, Wi-Fi Switcheroo re-verifies the network if it changes while you stay in a paired app. Pick a preset (`15 s`, `30 s`, `1 min`, `5 min`) or click the custom seconds box next to them to type any interval from `5` to `86400` seconds. When turned off, it switches once when the app comes to the front and leaves the network alone afterward.
- **Appearance:** choose **System**, **Light**, or **Dark** theme right in General settings.

## Good to Know

- **No stored passwords:** Wi-Fi Switcheroo only connects to profiles already saved in Windows. It never reads or stores Wi-Fi passwords.
- **Safe switching:** it checks whether a target network is actually in range before switching, so it won't drop your current connection for an out-of-range SSID.
- **Device-wide Wi-Fi:** because Windows shares one Wi-Fi adapter across the whole PC, switching networks briefly interrupts all apps.
- **Windows Location permission:** Windows requires Location access to expose Wi-Fi SSID details to desktop apps. If Location access is off, Wi-Fi Switcheroo shows a banner and notification with a direct link to the Windows Location settings page.
- **Zero-idle overhead:** the background tray agent uses plain Win32 hooks and sleeps inside `GetMessageW` when idle; the GPUI settings window runs as a separate process that exits completely when closed.

Settings live in `%APPDATA%\wifi-switcheroo\config.toml`, and recently focused apps for picker suggestions are stored in `%APPDATA%\wifi-switcheroo\recent_apps.toml`.

## Building from Source

Requires Rust (MSVC toolchain), the Visual Studio C++ build tools, and the Windows SDK.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --locked -p wifi-switcheroo
```

If you edit the repository inside WSL and build with Windows `cargo.exe`, put a local (gitignored) `.cargo/config.toml` pointing `target-dir` to a Windows drive folder for fast builds:

```toml
[build]
target-dir = "C:\\path\\to\\a\\local\\build\\folder"
```

You can also inspect what Wi-Fi Switcheroo sees on your machine with:

```powershell
cargo run -p switcheroo-platform --example probe
```

## Branching & CI/CD

| Branch | Purpose | What Runs |
|---|---|---|
| `feature/*` | Development | Format, `clippy -D warnings`, and tests on pull requests into `release` |
| `release` | Next release candidate | Checks, standalone release build, Inno Setup installer, and a `v<version>-rc.N` GitHub pre-release |
| `main` | Stable releases only | Checks, build, installer, and final `v<version>` GitHub Release (PR guard ensures only `release` merges into `main`) |

1. Branch from `release`: `git switch release && git pull && git switch -c feature/my-change`.
2. Open a pull request into `release`. Merging publishes an RC pre-release (portable `.exe` + `wifi-switcheroo-x64-setup.exe` + `.sha256`).
3. When ready to ship, merge `release` into `main` with a merge commit (not squash) so history stays aligned. Bump `version` in `Cargo.toml` on a feature branch to start the next release cycle.

## Project Layout

| Path | Role |
|---|---|
| `crates/core` | Rule matching (version-tolerant paths + browser URL specificity), config/recents persistence, and switching state machine (pure Rust, no OS calls) |
| `crates/platform` | Windows Native Wifi API, WinEvent hooks, UI Automation browser URL reader, app discovery (`UserAssist`, Store `AppxManifest`, Uninstall, `MuiCache`), tray shell, and self-install |
| `crates/app` | Tray agent (plain Win32) and standalone GPUI settings window |
| `installer/wifi-switcheroo.iss` | Per-user Inno Setup 6 Windows installer script |

The settings UI bundles the [Inter](https://rsms.inter) font under the SIL Open Font License in `crates/app/assets/fonts/inter`.

## License

Licensed under the [MIT License](LICENSE).

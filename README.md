# Wi-Fi Switcheroo

A small Windows 11 & macOS tray/menu bar app for working with more than one Wi-Fi network.

- **One Wi-Fi adapter:** switches your computer to the right saved Wi-Fi based on which app or browser tab is in front.
- **Two or more Wi-Fi adapters (built-in + USB dongle):** keeps every network connected at once, routes each site or port over the right adapter, and shares everything over Mobile Hotspot / Internet Sharing.

## Install

Grab the latest release from [GitHub Releases](https://github.com/jateez/wifi-switcheroo/releases):

**Windows:**
- **Installer (recommended):** run `wifi-switcheroo-x64-setup.exe`. Installs per-user under `%LOCALAPPDATA%\Programs\WifiSwitcheroo` (no admin rights needed), adds a Start Menu shortcut, and optionally starts at sign-in.
- **Portable:** run `wifi-switcheroo.exe` directly. Pass `--install` to copy it into `%LOCALAPPDATA%\Programs\WifiSwitcheroo` and create the Start Menu shortcut, or `--uninstall` to remove those entries.

**macOS (Apple Silicon & Intel Universal, macOS 13+):**
- Open `wifi-switcheroo-macos-universal.dmg` (or unzip `wifi-switcheroo-macos-universal.zip`) and drag **Wi-Fi Switcheroo.app** into **Applications**.
- Because the app is unsigned (ad-hoc signed), macOS Gatekeeper will warn on the first launch: **Right-click → Open** (or run `xattr -cr "/Applications/Wi-Fi Switcheroo.app"` once in Terminal).
- Click the Wi-Fi icon in the top menu bar → **Settings...** to open the window. If macOS hides Wi-Fi names, allow Location Services for Wi-Fi Switcheroo in System Settings.

## Quick Start: Dual-Wi-Fi Hotspot

For a full walkthrough, see [docs/HOTSPOT_TUTORIAL.md](docs/HOTSPOT_TUTORIAL.md).

**Host PC (the laptop with a USB Wi-Fi dongle):**
1. Open **Settings → Multi-Wi-Fi Proxy** and turn **Routing proxy** on.
2. Under **Wi-Fi adapters**, put your main internet Wi-Fi on `Wi-Fi` and your internal/dev Wi-Fi on `Wi-Fi 2`.
3. Set **Default network** to your main internet Wi-Fi. Under **Routes**, add the domains or IP ranges that belong on the dev Wi-Fi (or click **Paste TOML** if you already have a snippet).
4. Turn **Share with other devices** on, switch Windows **Mobile hotspot** on, and click **Allow in Windows Firewall** if it shows as missing.

**Connecting Windows or macOS laptop (no config files to edit):**
1. Join the host PC's hotspot Wi-Fi.
2. Open **Wi-Fi Switcheroo → Hotspot Client**, flip it on, and click **Pair "<hotspot name>"**.
3. If you use terminal tools, turn **Also manage CLI environment variables** on and open a new terminal. Leaving the hotspot restores direct internet on its own.

**Phone or tablet (no app needed):**
1. Join the hotspot Wi-Fi and scan the QR code in the host's Settings (or open `http://192.168.137.1:8899`).
2. In that Wi-Fi network's proxy settings, set Manual proxy to `192.168.137.1` port `8899`. Since phones and macOS store proxies per SSID, your other Wi-Fi networks stay untouched.

## App & Website Switching (Single Adapter)

Left-click the tray icon (or open the app again from Start Menu) to open Settings. Right-click it to see the current network, pause switching, toggle periodic checks, toggle Start with Windows, or quit.

1. Click **+ Add app** and pick from open windows, frequent/recent apps, installed apps, or browse for any `.exe`. Version numbers in paths (like `app-1.0.9243\Discord.exe`) are normalized so app updates don't break rules.
2. Pick a saved Windows Wi-Fi network for that app.
3. For browsers (Chrome, Edge, Brave, Firefox, Opera, Vivaldi, Arc, Zen, etc.), click **Any URL (click to filter)** to add a hostname, wildcard (`*.internal.example`), or `host/path` rule without installing a browser extension. More specific URL rules beat generic fallback rules, and searching for a hostname on Google won't trigger a switch.
4. **Check periodically** re-checks the active network while a paired app stays in front (`5` to `86400` seconds). Turning it off switches once when the app comes to focus.

## Multi-Wi-Fi Routing Proxy

When you have two or more Wi-Fi adapters, the routing proxy keeps all of them connected and sends each connection out the right adapter.

- **Wi-Fi adapters:** lists every Wi-Fi adapter (`Wi-Fi`, `Wi-Fi 2`, `Wi-Fi 3`, ...) with its IPv4 address and a picker to switch each one to any saved network.
- **Routes & tester:** add domains, wildcards, IP addresses, CIDR ranges, or ports (`:5432`). **Test a destination** shows which adapter or block rule matches before you open a browser.
- **Dedicated network ports (`[[proxy.port]]`):** open an extra HTTP/SOCKS5 port pinned to one Wi-Fi network for API clients or tools that should always use that network.
- **Port forwards (`[[proxy.forward]]`):** expose a raw TCP port (for database clients that ignore HTTP proxies) on this PC or on `192.168.137.1` when sharing is enabled.
- **Location profiles:** save a named copy of your proxy setup for each office or site, and remap disconnected SSIDs in one click when you move.
- **Hotspot Client:** on a connecting Windows PC, automatically toggles Windows proxy and optional `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` + `WSLENV` variables only while joined to a paired hotspot SSID.
- **Transparent hotspot routing (optional):** applies volatile Windows `ActiveStore` static routes, adapter forwarding, and NRPT Split-DNS from your routes (requires UAC, reversible with **Rollback / Remove**). Note: on some Windows dual-Wi-Fi setups, enabling forwarding on a secondary adapter can interfere with proxy sockets on that adapter, so leave it off if you use the proxy.
- **Security, audit log & device tracking:** optional JSONL access log (`proxy-audit.jsonl`) capped at 2-20 MB via a single `.1` backup so it won't fill your disk, plus a lightweight **Live log** viewer in Settings (updates every 2s only while open, with All / Remote only / Blocked & Failed filters). Tracks device fingerprints (stable ID, IP, MAC via ARP, LAN hostname, User-Agent) in a separate file (`proxy-audit-devices.jsonl`), so **Clear log** wipes visit history without erasing tracked devices unless you click **Clear devices**. You can also list restricted domains or IP ranges in **Block restricted sites** (`HTTP 403` / SOCKS deny).
- **Copy / Paste TOML:** import or export `[proxy]` and `[client]` blocks from the clipboard.

### Example `config.toml`

Settings live in `%APPDATA%\wifi-switcheroo\config.toml`:

```toml
[proxy]
enabled = true
listen = "0.0.0.0:8899"
clients = ["192.168.137.0/24"]     # loopback is always allowed; 0.0.0.0/0 is rejected
default_network = "Office"
audit_log = true
audit_max_mb = 5
# blocked_hosts = ["*.restricted.example"]

[[proxy.route]]
hosts = ["whatsapp"]               # shortcut for whatsapp.com, whatsapp.net, wa.me
network = "Office"

[[proxy.route]]
hosts = ["*.dev.example.com", "10.20.0.0/16"]
network = "Office-Dev"

[[proxy.port]]
listen = "0.0.0.0:8900"
network = "Office-Dev"

[[proxy.forward]]
listen = "0.0.0.0:15432"
to = "db.dev.example.com:5432"
network = "Office-Dev"
```

Routing details:
- Precedence is routes first, then local app/URL rules (for programs on this PC), then `default_network`.
- If a route's network isn't connected, the proxy tries to connect it on a free adapter. If it can't, the connection fails rather than leaking onto the wrong network.
- Foreground app switching pauses while the proxy is on so adapters aren't moved out from under active routes.
- IPv4 only. SOCKS5 supports both TCP and UDP; HTTP proxies and `/proxy.pac` carry TCP only. With SOCKS5, use remote DNS (`socks5h`) so domain rules match.
- Run `wifi-switcheroo.exe --proxy [config file]` to test rules in a console with live per-connection logs.

## Good to Know

- **No stored passwords:** only uses Wi-Fi profiles already saved in Windows.
- **Location permission:** Windows hides Wi-Fi SSID names unless Location access is enabled for desktop apps. If it's off, Wi-Fi Switcheroo shows a link straight to Windows Location settings.
- **Light on resources:** the tray agent uses native Win32 hooks and sleeps when idle; the GPUI settings window runs in its own process and exits completely when closed.
- **Data files:** `%APPDATA%\wifi-switcheroo\` on Windows, `~/Library/Application Support/wifi-switcheroo/` on macOS (`config.toml`, `recent_apps.toml`, and when audit logging is on, `proxy-audit.jsonl` + `proxy-audit-devices.jsonl`).

## Building from Source

Requires Rust (MSVC toolchain), Visual Studio C++ build tools, and the Windows SDK.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --locked -p wifi-switcheroo
```

If you edit in WSL and compile with Windows `cargo.exe`, add a local (gitignored) `.cargo/config.toml` pointing `target-dir` to a Windows folder for faster builds:

```toml
[build]
target-dir = "C:\\path\\to\\a\\local\\build\\folder"
```

To check what adapters and networks Windows reports:

```powershell
cargo run -p switcheroo-platform --example probe
```

## Branching & CI/CD

| Branch | Purpose | What runs |
|---|---|---|
| `feature/*` | Development | `fmt`, `clippy -D warnings`, and tests on PRs into `release` |
| `release` | Release candidate | Checks, release build, Inno Setup installer, and `v<version>-rc` pre-release |
| `main` | Stable releases | Checks, build, installer, and final `v<version>` GitHub Release (only `release` merges into `main`) |

1. Branch from `release`: `git switch release && git pull && git switch -c feature/my-change`.
2. Open a PR into `release`. Merging builds an RC pre-release.
3. Promote `release` to `main` with a merge commit (not squash), then tag `v<version>` matching `Cargo.toml`.

## Project Layout

| Path | Role |
|---|---|
| `crates/core` | Pure-Rust config, rule matching, PAC/HTML generation, QR code, and rotating audit log |
| `crates/platform` | Windows Wi-Fi, WinEvent hooks, UI Automation URL reader, app discovery, ARP/hostname lookup, firewall, and tray shell |
| `crates/app` | Background tray agent, HTTP/SOCKS5/UDP proxy, and GPUI settings window |
| `installer/wifi-switcheroo.iss` | Per-user Inno Setup 6 installer script |

The UI bundles the [Inter](https://rsms.inter) font under the SIL Open Font License in `crates/app/assets/fonts/inter`.

## License

[MIT License](LICENSE)

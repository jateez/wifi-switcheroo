# Wi-Fi Switcheroo

Wi-Fi Switcheroo is a lightweight Windows 11 tray app for juggling multiple Wi-Fi networks effortlessly:

- **Single Wi-Fi adapter:** automatically switches your PC's Wi-Fi network based on the app—or browser website—you're actively using.
- **Multiple Wi-Fi adapters (built-in + USB dongle):** keeps all Wi-Fi networks connected at the same time, routes each website/app/port over the right adapter, and shares everything over Windows Mobile Hotspot with built-in **Hotspot Client** auto-setup, **device fingerprinting**, and a **disk-capped security audit log**.

## Install

Download the latest release from [GitHub Releases](https://github.com/jateez/wifi-switcheroo/releases):

- **Installer (recommended):** run `wifi-switcheroo-x64-setup.exe`. It installs per-user into `%LOCALAPPDATA%\Programs\WifiSwitcheroo` (no admin rights required), adds a Start Menu shortcut so Windows Search finds **Wi-Fi Switcheroo**, registers it in Windows Installed Apps, and optionally enables startup at sign-in.
- **Portable:** download `wifi-switcheroo.exe` and run it directly. You can also run `wifi-switcheroo.exe --install` (or toggle **Start with Windows** in Settings) to copy it to `%LOCALAPPDATA%\Programs\WifiSwitcheroo` and create the Start Menu shortcut automatically. `wifi-switcheroo.exe --uninstall` removes those entries cleanly.

## Quick Start: Sharing Two Wi-Fi Networks Over a Hotspot

Need the full walkthrough? See [docs/HOTSPOT_TUTORIAL.md](docs/HOTSPOT_TUTORIAL.md).

### On the Host Laptop (the PC with the USB Wi-Fi stick)
1. Open **Wi-Fi Switcheroo → Multi-Wi-Fi Proxy** and turn **Routing proxy** **ON**.
2. Under **Wi-Fi adapters**, pick your **main internet Wi-Fi** on `Wi-Fi` and your **internal / dev Wi-Fi** on `Wi-Fi 2`.
3. Set **Default network** to your main internet Wi-Fi, then add your internal/dev sites or IP ranges under **Routes** (or click **Paste TOML** to import a preset).
4. Turn **Share with other devices** **ON**, turn Windows **Mobile hotspot** **ON**, and click **Allow in Windows Firewall** if prompted.

### On a Connecting Windows Laptop (No Config Files Needed)
1. Join the Host Laptop's hotspot Wi-Fi.
2. Open **Wi-Fi Switcheroo → Hotspot Client**, turn **Auto-configure Windows proxy on hotspot** **ON**, and click **`Pair "<Hotspot Name>"`**.
3. *(Optional)* Turn **Also manage CLI environment variables** **ON** for terminal tools in Windows & WSL2 (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, and `WSLENV` are managed automatically and cleaned up on disconnect).

### On an iPhone, Android, or Mac (No App Needed)
1. Join the Host Laptop's hotspot Wi-Fi and scan the QR code in the Host's Settings (or visit `http://192.168.137.1:8899`).
2. In that hotspot Wi-Fi's proxy settings (saved per-SSID), set **Manual proxy** to `192.168.137.1` port `8899`.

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

### Routing Proxy (Multiple Wi-Fi Adapters at Once)

With two or more Wi-Fi adapters (built-in plus any number of USB Wi-Fi dongles — no adapter limit), every network can stay connected simultaneously and each connection uses the right adapter. Open the **Multi-Wi-Fi Proxy** tab in Settings and turn on **Routing proxy**. Everything can be added, changed and removed there:

- **Wi-Fi adapters:** lists every detected Wi-Fi adapter dynamically (`Wi-Fi`, `Wi-Fi 2`, `Wi-Fi 3`, …) with its IPv4 address and a 1-click saved-network selector so you can assign each adapter to a different network directly inside the app.

- **Routes & live tester:** click **+ Add route** and type or paste sites, web addresses, IP addresses, ranges or ports, separated by commas. Then pick a network. **+ WhatsApp** and **+ Databases** add ready-made routes, and **Test a destination** shows immediately which Wi-Fi network any URL, IP, or `host:port` will use.
- **Dedicated network ports:** click **+ Pin network** to open an extra HTTP/SOCKS5 port pinned to one Wi-Fi network — ideal for API clients (like Bruno or Postman), CLI tools, or individual apps on other devices that need every request to use one network without maintaining a domain list.
- **Port forwards:** click **+ Add port** and enter a server such as `db.dev.example.com:5432` (automatically shared with hotspot devices when **Share with other devices** is on).
- **Share with other devices & QR code:** allows phones and laptops (iOS, Android, macOS, Windows) on this PC's Mobile hotspot to use the proxy, pinned ports, and forwards, checks Mobile hotspot (`192.168.137.1`) and Windows Defender Firewall (`Private` & `Public`) readiness with a 1-click **Allow in Windows Firewall** button, displays a scannable QR code in Settings, and serves a built-in offline **Device setup page** at `http://192.168.137.1:8899` (plus `/proxy.pac` and `/wpad.dat`).
- **Location profiles & 1-click SSID remap:** save named proxy profiles (e.g., *Office A*, *Home + 5G*) and switch or remap disconnected SSIDs across all routes, pinned ports, and forwards in one click when moving to a different area.
- **Hotspot Client (Consumer tab):** on another Windows PC connecting to your hotspot, open the **Hotspot Client** tab, pair your hotspot SSID(s) in 1 click (no TOML editing needed), and Wi-Fi Switcheroo automatically enables Windows proxy (and optional CLI `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` + `WSLENV` forwarding for Windows terminals and WSL2) *only* while joined to that hotspot — cleanly restoring direct internet the instant you disconnect or quit.
- **Transparent Hotspot Routing (optional L3 + Split-DNS):** apply volatile Windows `ActiveStore` IPv4 static routes, secondary-adapter forwarding, and tagged NRPT Split-DNS rules directly from your configured `[[proxy.route]]` entries (1-click UAC apply + 1-click full rollback) so unproxied apps (database tools, WSL2, mobile apps) route across Wi-Fi adapters automatically without proxy configuration.
- **Security, audit log & device tracking:** enable a strictly size-capped JSONL access audit log (`2`–`20 MB` total across active + 1 rotated `.1` backup, stored at `%APPDATA%\wifi-switcheroo\proxy-audit.jsonl`) with separately persisted connected-device fingerprints (`proxy-audit-devices.jsonl`, so **Clear log** cleans history without wiping tracked devices unless you click **Clear devices**) and `blocked_hosts` enforcement (`HTTP 403` / SOCKS5 deny).
- **Step-by-step guide:** see [docs/HOTSPOT_TUTORIAL.md](docs/HOTSPOT_TUTORIAL.md) for a full Host + Client + Transparent Routing + Security Audit walkthrough.
- **Paste / Copy / Clear TOML:** click **Paste TOML** to import a `[proxy]` or `[client]` configuration straight from your clipboard, **Copy TOML** to export and share it, or **Clear & disable** to reset all rules and turn it off in one click.
- **App rules** from the **App & Website Rules** tab also apply to programs on this PC that use the proxy.

The same settings in `%APPDATA%\wifi-switcheroo\config.toml`:

```toml
[proxy]
enabled = true
listen = "127.0.0.1:8899"
# default_network = "Office"      # for everything without a route; Windows chooses when omitted

[[proxy.route]]
hosts = ["whatsapp"]              # built-in name for all WhatsApp domains
network = "Office"

[[proxy.route]]
hosts = ["dev.example.com"]       # includes subdomains; the most specific route wins
network = "Office-Dev"
```

Then set `127.0.0.1:8899` as the HTTP or SOCKS5 proxy of the app or of Windows, or use `http://127.0.0.1:8899/proxy.pac` as the setup script. With SOCKS5, let the proxy look up names (`socks5h`), because routes match on names.

- **Order:** routes first, then the app and website rules above (only for programs on this PC), then `default_network`.
- **Never the wrong network:** if the network of a route is not connected, the proxy joins it on an adapter that no other rule needs. If that is not possible, the connection fails.
- **App switching pauses** while the proxy is on, because it would move an adapter away from its network. Apps that do not use the proxy follow the normal Windows route.
- **Addresses and ports:** `hosts` also takes addresses and ranges (`10.20.0.0/16`), which match when the client asks for an address instead of a name. `ports = [5432, 3306]` limits a route to those ports, and can be used without `hosts`.
- **IPv4 only.** SOCKS5 clients can also send UDP. HTTP proxies and `proxy.pac` only carry TCP.
- **Trying it out:** `cargo run -p wifi-switcheroo -- --proxy [settings file]` runs only the proxy and prints where each connection goes.

**Dedicated network ports.** Give a specific Wi-Fi network its own HTTP/SOCKS5 port so API clients or CLI tools on other laptops can point their built-in proxy setting at it:

```toml
[[proxy.port]]
listen = "0.0.0.0:8900"
network = "Office-Dev"
```

**Databases.** Most database tools cannot use a proxy. Give the database a port on this PC instead, and connect the tool to `127.0.0.1:15432` (or `192.168.137.1:15432` from another device when shared):

```toml
[[proxy.forward]]
listen = "127.0.0.1:15432"
to = "db.dev.example.com:5432"
network = "Office-Dev"            # optional, the routes decide when omitted
```

**Phones and other computers.** Turn on Mobile hotspot in Windows, and allow its devices:

```toml
[proxy]
enabled = true
listen = "0.0.0.0:8899"
clients = ["192.168.137.0/24"]    # everyone else is refused
```

On the other device, either open `http://192.168.137.1:8899` in a browser for the built-in setup page with 1-tap copy and iOS/Android/macOS/Windows steps, or set the automatic proxy URL of the hotspot Wi-Fi directly to `http://192.168.137.1:8899/proxy.pac`. Destinations with a route then use the proxy, and everything else uses the hotspot as usual.

- The proxy cannot see which app runs on another device, so only routes apply to them.
- Some apps ignore the proxy of the device. Their traffic, including WhatsApp calls, follows the normal Windows route of this PC. To send UDP through a route, the device needs an app that tunnels everything to a SOCKS5 proxy.
- Windows Firewall asks for permission the first time.
- Traffic from those devices reaches both networks as if it came from this PC, so check that your network allows that.
## Good to Know

- **No stored passwords:** Wi-Fi Switcheroo only connects to profiles already saved in Windows. It never reads or stores Wi-Fi passwords.
- **Safe switching:** it checks whether a target network is actually in range before switching, so it won't drop your current connection for an out-of-range SSID.
- **Device-wide Wi-Fi:** because Windows shares one Wi-Fi adapter across the whole PC, switching networks briefly interrupts all apps. The routing proxy avoids this if you have two adapters.
- **Windows Location permission:** Windows requires Location access to expose Wi-Fi SSID details to desktop apps. If Location access is off, Wi-Fi Switcheroo shows a banner and notification with a direct link to the Windows Location settings page.
- **Zero-idle overhead:** the background tray agent uses plain Win32 hooks and sleeps inside `GetMessageW` when idle; the GPUI settings window runs as a separate process that exits completely when closed.

Settings live in `%APPDATA%\wifi-switcheroo\config.toml`, recently focused apps are stored in `%APPDATA%\wifi-switcheroo\recent_apps.toml`, and optional size-capped audit logs / tracked device fingerprints live in `proxy-audit.jsonl` and `proxy-audit-devices.jsonl`.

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

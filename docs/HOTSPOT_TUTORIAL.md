# Multi-Wi-Fi Hotspot Proxy & Audit Tutorial

This guide walks through turning a Windows PC with two (or more) Wi-Fi adapters into a shared multi-network routing hotspot using **Wi-Fi Switcheroo**, connecting phones/laptops with zero manual config files, and auditing connected devices safely.

---

## Architecture Overview

```
[Phone / Laptop / Tablet]
   └─ Joins Windows Mobile Hotspot (192.168.137.0/24)
        └─ Sends traffic to Host Proxy (192.168.137.1:8899)
             ├─ Matches blocked_hosts?  ──► HTTP 403 / SOCKS deny (+ logged as "block")
             ├─ Matches dev route?      ──► Wi-Fi 2 (e.g. Internal-Dev-WiFi)
             └─ Everything else         ──► Wi-Fi 1 (e.g. Office-Main-WiFi)
```

- **All routing rules live ONLY on the Host PC.** Connecting devices never need to paste TOML files or maintain domain lists.
- **No adapter limit:** Plug in 1, 2, or more USB Wi-Fi adapters and assign each to a different SSID directly inside Wi-Fi Switcheroo.

---

## Part 1 — Host PC Setup (5 Minutes)

### 1. Connect Each Wi-Fi Adapter
1. Open **Wi-Fi Switcheroo → Multi-Wi-Fi Proxy**.
2. Turn **Routing proxy** **ON**.
3. Under **Wi-Fi adapters**, assign each adapter to its saved Windows Wi-Fi profile:
   - **`Wi-Fi`** (built-in) → main internet SSID (e.g. `Office-Main`)
   - **`Wi-Fi 2`** (USB adapter) → secondary / internal dev SSID (e.g. `Office-Dev`)

### 2. Configure Default Network & Routes
1. Set **Default network** to your main internet SSID (`Office-Main`).
2. Under **Routes**, click **+ Add route** and add the internal domains, wildcards, or IP/CIDR ranges that should go through `Office-Dev`, for example:
   - `*.dev.example.com, *.internal.example, 10.20.0.0/16` → `Office-Dev`
3. *(Optional)* Add a **Dedicated network port** (`+ Pin network`, e.g. `:8900` → `Office-Dev`) for API clients or CLI tools that should send *all* requests over one specific network.
4. *(Optional)* Add **Port forwards** (`+ Add port`, e.g. `db.dev.example.com:5432`) for TCP/database tools that don't support HTTP/SOCKS5 proxies.
5. Use **Test a destination** inline to verify which Wi-Fi adapter (or block rule) matches any URL, domain, or IP.

### 3. Share Over Windows Mobile Hotspot
1. Under **4. Connect this PC & other devices**, turn **Share with other devices** **ON**.
   - Listen address switches to `0.0.0.0:8899`.
   - **Allowed devices** defaults to `192.168.137.0/24` (Windows Mobile Hotspot subnet only — wildcard `0.0.0.0/0` is rejected).
2. Click **Open Mobile hotspot settings** and turn **Mobile hotspot** **ON** (verify `192.168.137.1` turns green in readiness status).
3. If Windows Firewall shows **Missing**, click **Allow in Windows Firewall** (creates an inbound allow rule scoped strictly to `wifi-switcheroo.exe` and `127.0.0.1,192.168.137.0/24`).
4. *(Optional — Zero-Proxy Mode)* Click **Apply L3 routing (UAC)** under **Transparent hotspot routing (no-proxy L3 + Split-DNS)** to apply volatile Windows `ActiveStore` static routes, secondary-adapter IPv4 forwarding, and tagged NRPT Split-DNS rules directly from your configured `[[proxy.route]]` entries.
   - This lets raw TCP apps (database tools, WSL2, mobile apps) route through your secondary Wi-Fi adapter transparently without manual proxy config or duplicate port forwards.
   - Click **Rollback / Remove (UAC)** anytime to cleanly remove all routes & NRPT rules and restore forwarding (volatile routes also clear automatically on reboot).
5. *(Optional)* Save your setup under **Location profiles** (e.g. `Office HQ`) so moving between locations takes 1 click.

---

## Part 2 — Connecting Other Devices (No Config Files Needed)

Connecting users only join your hotspot Wi-Fi and point to `192.168.137.1:8899` once.

### Windows Laptop (Recommended: Hotspot Client Tab)
1. Install and launch **Wi-Fi Switcheroo** on the client laptop.
2. Join the host's Mobile Hotspot Wi-Fi.
3. Open **Hotspot Client** tab → turn **Auto-configure Windows proxy on hotspot** **ON**.
4. Click **`Pair "<Hotspot SSID>"`** (1 click — defaults to `192.168.137.1:8899` in **Manual** mode, which works for browsers, desktop apps, and Store apps).
5. *(Optional)* Turn **Also manage CLI environment variables** **ON** so new terminals automatically get `HTTP_PROXY`, `HTTPS_PROXY`, and safe `NO_PROXY`.
   - For terminals already open before joining, use **Current terminal quick-copy** (Bash/WSL or PowerShell).
6. **Automatic cleanup:** Leaving the hotspot, toggling off, quitting, or rebooting automatically restores Direct internet.

### iOS (iPhone / iPad)
1. Join the hotspot Wi-Fi.
2. Scan the QR code shown in the Host PC's Settings (or visit `http://192.168.137.1:8899/`).
3. Open **Settings → Wi-Fi → (i)** next to the hotspot → **Configure Proxy**:
   - **Manual** *(recommended)*: Server `192.168.137.1`, Port `8899` → **Save**.
   - Or **Automatic**: `http://192.168.137.1:8899/proxy.pac`.
4. Settings are saved per-SSID and do not affect other Wi-Fi networks.

### Android
1. Join the hotspot Wi-Fi.
2. Open **Settings → Network & internet → Internet** → gear icon next to the hotspot → **Edit (pencil) → Advanced → Proxy**:
   - **Manual** *(recommended)*: Hostname `192.168.137.1`, Port `8899` → **Save**.
   - Or **Proxy Auto-Config**: `http://192.168.137.1:8899/proxy.pac`.

### macOS
1. Join the hotspot Wi-Fi.
2. Open **System Settings → Wi-Fi → Details… → Proxies** (saved per-SSID).
3. Enable **Web Proxy (HTTP)** and **Secure Web Proxy (HTTPS)** with Server `192.168.137.1` and Port `8899` → **OK**.
4. For CLI tools, export `HTTP_PROXY=http://192.168.137.1:8899` and `HTTPS_PROXY=http://192.168.137.1:8899`.

---

## Part 3 — Security, Device Fingerprinting & Audit Logging

Because shared hotspot traffic exits through the Host PC's authenticated network connections, Wi-Fi Switcheroo includes built-in security auditing and site blocking under **5. Security, audit log & device tracking**:

### 1. Enable Access Audit Log (Strictly Disk-Capped)
1. Turn **Enable access audit log** **ON**.
2. Choose a **Max log disk space** cap (`2 MB`, `5 MB`, `10 MB`, or `20 MB` — default **`5 MB`**).
   - Wi-Fi Switcheroo rotates automatically with a single `.1` backup (`proxy-audit.jsonl` + `proxy-audit.jsonl.1`), so total disk usage **never exceeds the chosen cap**.
   - At ~180–220 bytes per JSON line, a **5 MB** cap stores ~20,000+ connections cleanly without filling your SSD.
   - Only connection metadata is logged (never cookies, credentials, or request/response bodies).

### 2. Connected Device Fingerprinting
Every audit entry tags the connecting client with a deterministic fingerprint:
- **`device`**: Stable `dev-xxxxxxxxxxxx` fingerprint derived from the client's **hardware MAC address** (survives DHCP IP changes; falls back to IP on loopback).
- **`ip`**: Client IPv4 address (e.g. `192.168.137.42`).
- **`mac`**: Client hardware MAC address resolved via Windows ARP cache.
- **`name`**: Best-effort LAN hostname (mDNS / NetBIOS / ICS DHCP), resolved asynchronously so connections never stall.
- **`ua`**: Sanitized `User-Agent` header (truncated to 80 chars) when present on HTTP/CONNECT requests.

Recently active devices (with request counts and any blocked attempts) also appear live under **RECENT CONNECTED DEVICES (FINGERPRINTS)** in Settings.

### 3. Block Restricted Sites
Enter restricted domains, wildcards, or IP/CIDR ranges in **Block restricted sites** (or `blocked_hosts` in `[proxy]` TOML):

```toml
[proxy]
audit_log = true
audit_max_mb = 5
blocked_hosts = ["*.restricted.example", "bad-site.example", "203.0.113.0/24"]
```

Any matching HTTP/HTTPS/SOCKS5/UDP request is immediately rejected (`HTTP 403 Forbidden` / SOCKS5 ruleset deny) and recorded with `"action":"block"` in the audit log.

### 4. Inspecting the Audit Log (`%APPDATA%\wifi-switcheroo\proxy-audit.jsonl`)

Each line is compact JSON:

```json
{"ts":"2026-12-30T02:15:10Z","action":"allow","proto":"CONNECT","host":"api.dev.example.com","port":443,"net":"Office-Dev (Wi-Fi 2)","device":"dev-8a4c1b2e90f1","ip":"192.168.137.42","mac":"aa:bb:cc:dd:ee:ff","name":"laptop-client"}
{"ts":"2026-12-30T02:16:04Z","action":"block","proto":"CONNECT","host":"portal.restricted.example","port":443,"device":"dev-8a4c1b2e90f1","ip":"192.168.137.42","mac":"aa:bb:cc:dd:ee:ff","reason":"blocked by *.restricted.example"}
```

**Quick PowerShell audit commands:**

```powershell
$log = "$env:APPDATA\wifi-switcheroo\proxy-audit.jsonl"

# View the latest 30 connections as a table
Get-Content $log -Tail 30 | ConvertFrom-Json | Format-Table ts, action, device, ip, mac, host, port, net -AutoSize

# Show only blocked or refused attempts
Get-Content $log | ConvertFrom-Json | Where-Object { $_.action -in @('block','refuse') } | Format-Table ts, action, device, ip, mac, host, reason -AutoSize

# Group unique destinations visited per connected device
Get-Content $log | ConvertFrom-Json | Group-Object device, mac | ForEach-Object {
  [PSCustomObject]@{ Device = $_.Name; Requests = $_.Count; Hosts = (($_.Group.host | Sort-Object -Unique) -join ', ') }
} | Format-Table -Wrap
```

---

## Part 4 — Updating the Host PC Without Disrupting Hotspot Users

When upgrading `wifi-switcheroo.exe` on a live Hotspot Host PC:
1. **Leave Mobile Hotspot and all Wi-Fi adapters untouched** — Windows keeps the hotspot (`192.168.137.1`) and both Wi-Fi connections up throughout the upgrade.
2. **Pre-stage the new binary first** (verify SHA-256 while the old proxy is still serving):
   - Rename the running `wifi-switcheroo.exe` to `wifi-switcheroo.exe.old` (Windows allows renaming a running executable).
   - Copy the verified new `wifi-switcheroo.exe` into `%LOCALAPPDATA%\Programs\WifiSwitcheroo\wifi-switcheroo.exe`.
3. **Sub-second swap:** Stop the old process and immediately launch the new `wifi-switcheroo.exe`, then delete `wifi-switcheroo.exe.old`.
   - Total proxy port handover takes under 1 second, while Mobile Hotspot and client Wi-Fi associations remain uninterrupted.

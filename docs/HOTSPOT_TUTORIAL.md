# Dual-Wi-Fi Hotspot & Audit Guide

How to share two Wi-Fi networks from one Windows laptop over Mobile Hotspot, connect your other devices without editing config files, and keep an eye on what goes through your hotspot.

## How Traffic Flows

```
[Phone / Laptop]
   └─ Connects to Windows Mobile Hotspot (192.168.137.0/24)
        └─ Uses Host Proxy (192.168.137.1:8899)
             ├─ Blocked host?  ──► 403 Forbidden (logged as "block")
             ├─ Dev route?     ──► Wi-Fi 2 (e.g. Office-Dev)
             └─ Everything else ─► Wi-Fi 1 (e.g. Office-Main)
```

All routing rules live on the Host PC. Connecting devices only point at `192.168.137.1:8899`.

---

## 1. Host PC Setup

### Pick your adapters and routes
1. Plug in your USB Wi-Fi adapter and open **Wi-Fi Switcheroo → Multi-Wi-Fi Proxy**.
2. Turn **Routing proxy** on.
3. Under **Wi-Fi adapters**, connect `Wi-Fi` to your main internet SSID (e.g. `Office-Main`) and `Wi-Fi 2` to your internal/dev SSID (e.g. `Office-Dev`).
4. Set **Default network** to `Office-Main`.
5. Under **Routes**, click **+ Add route** and list the domains or IP ranges that should go over `Office-Dev` (for example `*.dev.example.com, 10.20.0.0/16`).
6. *(Optional)* Add a **Dedicated network port** (e.g. `:8900` → `Office-Dev`) for tools like Bruno or Postman, or **Port forwards** (e.g. `db.dev.example.com:5432`) for database clients that ignore HTTP proxies.
7. Try any URL or IP in **Test a destination** to confirm where it routes.

### Turn on Mobile Hotspot sharing
1. Under **4. Connect this PC & other devices**, turn **Share with other devices** on. This binds to `0.0.0.0:8899` and restricts access to `192.168.137.0/24`.
2. Click **Open Mobile hotspot settings**, turn **Mobile hotspot** on, and turn **Power saving** off if you don't want Windows shutting the hotspot down while idle.
3. If Windows Firewall shows **Missing**, click **Allow in Windows Firewall** and approve the UAC prompt. The rule is scoped to `wifi-switcheroo.exe` and `127.0.0.1, 192.168.137.0/24`.
4. *(Optional)* Save your setup under **Location profiles** so you can switch back to it later in one click.

*About Transparent Hotspot Routing (L3 + Split-DNS):* **Apply L3 routing (UAC)** writes volatile `ActiveStore` static routes, enables IPv4 forwarding on secondary adapters, and adds tagged NRPT Split-DNS rules from your config, and **Rollback / Remove (UAC)** undoes it. On some Windows dual-Wi-Fi setups, turning forwarding on for `Wi-Fi 2` can break proxy sockets bound to `Wi-Fi 2`. If your dev routes time out through `:8899` with L3 routing active, roll it back and use the proxy + port forwards instead.

---

## 2. Connecting Other Devices

### Windows laptop (easiest: Hotspot Client tab)
1. Install and run **Wi-Fi Switcheroo** on the other Windows laptop.
2. Join the Host PC's hotspot Wi-Fi.
3. Open the **Hotspot Client** tab, turn it on, and click **Pair "<hotspot name>"**. It defaults to `192.168.137.1:8899` in Manual mode, which works for browsers, desktop apps, and Store apps.
4. *(Optional)* Turn **Also manage CLI environment variables** on. New Windows terminals and WSL2 shells automatically get `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, and `WSLENV`. For terminals that were already open, use **Current terminal quick-copy**.
5. Disconnecting from the hotspot, quitting the app, or rebooting puts Windows back on Direct internet.

*(Note: database clients ignore HTTP proxies. Either point the DB client at one of the Host PC's **Port forwards** like `192.168.137.1:15432`, or set the DB client's SOCKS5 proxy to `192.168.137.1:8899`.)*

### iOS (iPhone / iPad)
1. Join the hotspot Wi-Fi.
2. Open **Settings → Wi-Fi → (i)** next to the hotspot → **Configure Proxy → Manual**.
3. Enter Server `192.168.137.1`, Port `8899`, then tap **Save**. *(Or scan the QR code in the Host's Settings to open `http://192.168.137.1:8899` and copy the address.)*

### Android
1. Join the hotspot Wi-Fi.
2. Open **Settings → Network & internet → Internet** → gear icon next to the hotspot → **Edit → Advanced → Proxy → Manual**.
3. Enter Hostname `192.168.137.1`, Port `8899`, then tap **Save**.

### macOS
1. Join the hotspot Wi-Fi.
2. Open **System Settings → Wi-Fi → Details… → Proxies**.
3. Enable **Web Proxy (HTTP)** and **Secure Web Proxy (HTTPS)** with Server `192.168.137.1` and Port `8899`, then click **OK**.
4. For CLI tools, export `HTTP_PROXY=http://192.168.137.1:8899` and `HTTPS_PROXY=http://192.168.137.1:8899`.

---

## 3. Security, Audit Log & Device Tracking

If others share your hotspot over your authenticated Wi-Fi, you can log destinations and block restricted sites under **5. Security, audit log & device tracking**:

- **Audit log (`proxy-audit.jsonl`):** turn **Enable access audit log** on and pick a disk cap (`2`, `5`, `10`, or `20 MB`). It rotates with one `.1` backup so disk usage stays within the cap. Click **Live log** to watch the latest connections update every 2 seconds right inside Settings (filter by All, Remote only, or Blocked/Failed, or click Pause; uses zero CPU when closed). Only connection metadata is recorded (never cookies, credentials, or request bodies).
- **Device fingerprints (`proxy-audit-devices.jsonl`):** each connection is tagged with a stable `dev-xxxxxxxxxxxx` ID (derived from the client's MAC address via ARP), IP, MAC, async LAN hostname, and sanitized `User-Agent`. Recent devices show up live in Settings along with request counts and blocked attempts.
- **Clearing history:** **Clear log** deletes `proxy-audit.jsonl` and `.1` while keeping the tracked device list. Click **Clear devices** if you want to clear the device list too.
- **Block restricted sites:** enter domains, wildcards, or CIDRs (for example `*.restricted.example, 203.0.113.0/24`). Matching requests get `HTTP 403` / SOCKS deny and are logged with `"action":"block"`.

### Inspecting the log in PowerShell

```powershell
$log = "$env:APPDATA\wifi-switcheroo\proxy-audit.jsonl"

# Last 30 connections
Get-Content $log -Tail 30 | ConvertFrom-Json | Format-Table ts, action, device, ip, mac, host, port, net -AutoSize

# Blocked or refused attempts only
Get-Content $log | ConvertFrom-Json | Where-Object { $_.action -in @('block','refuse') } | Format-Table ts, action, device, ip, mac, host, reason -AutoSize

# Unique hosts per device
Get-Content $log | ConvertFrom-Json | Group-Object device, mac | ForEach-Object {
  [PSCustomObject]@{ Device = $_.Name; Requests = $_.Count; Hosts = (($_.Group.host | Sort-Object -Unique) -join ', ') }
} | Format-Table -Wrap
```

---

## 4. Upgrading the Host PC Without Dropping Clients

To update `wifi-switcheroo.exe` while people are on your hotspot:

1. Leave Mobile Hotspot and your Wi-Fi adapters alone.
2. Download the new `wifi-switcheroo.exe` and check its SHA-256 while the old copy is still running.
3. Rename the running `wifi-switcheroo.exe` to `wifi-switcheroo.exe.old` (Windows allows renaming a running `.exe`), copy the new file into `%LOCALAPPDATA%\Programs\WifiSwitcheroo\wifi-switcheroo.exe`, then stop the old process and start the new one right away. Delete `.old` afterward.

# My PCs

Connects the laptop (server) and the desktop on the home network.

## Set up once

1. On the laptop: Settings, Network, My PCs. Turn on "Use this PC as the server".
2. If Windows asks whether Zed may use the network, allow it for private networks.
3. On the desktop: Settings, Network, My PCs. Click Connect.
4. Check that both PCs show the same six digits. Click Allow on the laptop.

After that they connect by themselves, also after a restart or with a new IP address.
The icon at the right of the title bar shows the other PC.

## How it works

- `crates/pc_link` holds the connection, `crates/my_pcs_ui` the page and the icon.
- The desktop asks on UDP port 47815 which laptop is there and connects to TCP port 47815.
- Everything after that goes through TLS 1.3. Each PC has its own key, kept in the Windows
  keychain. After pairing, a PC only talks to the key it knows.
- Only private IPv4 addresses are let in, so it does not work from outside the house.
- PCs with different versions of Zed connect, but send nothing until both are the same.
- A PC with a battery counts as the laptop. Debug builds can set `ZED_PC_KIND` to `laptop` or
  `desktop`.

Other features send data with `PcLink::request` and answer with `PcLink::handle`.

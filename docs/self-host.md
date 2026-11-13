# Self-hosting a Hoard server

`hoard serve --public` is the same binary as the local tool, run on a VPS, home server or container. It serves MCP (`/mcp`), the JSON API and web UI, and `/sync/*` for `hoard push` / `hoard pull`. It speaks plain HTTP: put a TLS reverse proxy (Caddy below) in front.

## 1. Build
```sh
cargo build --release -p hoard-local     # → target/release/hoard
install -m 755 target/release/hoard /usr/local/bin/hoard
```
The server needs `git` on PATH for its own sources and proposal diffs.

## 2. Tokens and config
```sh
sudo useradd --system --create-home --home-dir /var/lib/hoard hoard
sudo -u hoard sh -c 'umask 077; cd /var/lib/hoard
  openssl rand -hex 32 > mcp-token      # agents: /mcp + read-only /api
  openssl rand -hex 32 > admin-token    # you: hoard push/pull, approve/reject'
```
`/var/lib/hoard/config.toml` (`HOARD_HOME=/var/lib/hoard`):
```toml
[serve]
public_host = "hoard.example.com"            # must equal the Host header the proxy forwards
mcp_token_file = "/var/lib/hoard/mcp-token"
admin_token_file = "/var/lib/hoard/admin-token"

[embed]                                      # optional; pushed chunks are embedded here
provider = "local"
```
The server refuses to start without `public_host` and both token files (≥ 32 characters, different from each other). Tokens are never printed.

## 3. Run it (systemd)
`/etc/systemd/system/hoard.service`:
```ini
[Unit]
Description=Hoard server
After=network.target

[Service]
User=hoard
Environment=HOARD_HOME=/var/lib/hoard
ExecStart=/usr/local/bin/hoard serve --public --bind 127.0.0.1:7777
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/hoard

[Install]
WantedBy=multi-user.target
```
```sh
sudo systemctl enable --now hoard
```
Container instead: any image with the binary and `git`; mount a volume at `/var/lib/hoard`, set `HOARD_HOME=/var/lib/hoard`, run `hoard serve --public --bind 0.0.0.0:7777`, and publish the port only to the proxy.

## 4. TLS with Caddy
`/etc/caddy/Caddyfile`:
```
hoard.example.com {
    reverse_proxy 127.0.0.1:7777
}
```
Caddy gets the certificate and forwards the original `Host`, which Hoard checks against `public_host`; browser requests must come from `https://hoard.example.com`.

## 5. Push from your laptop
In the laptop's `~/.hoard/config.toml`:
```toml
[remote]
url = "https://hoard.example.com"
token_file = "~/.hoard/remote-token"     # a copy of the server's admin-token
```
```sh
hoard add ~/notes --kind knowledge --push --writable
hoard push          # only changed files; files deleted here are deleted there
hoard pull          # proposals approved on the server → git here, then push
```
Only `push = true` sources leave the machine, as redacted text plus chunks and symbols; `.env*` and key files never do. The URL must be `https` (plain `http` only for a loopback host).

## 6. Connect agents
```sh
claude mcp add -s user --transport http hoard-remote https://hoard.example.com/mcp \
  --header "Authorization: Bearer $(cat ~/.hoard/mcp-token)"
```
Use the MCP token for agents, never the admin token: with the MCP token an agent can search, read and propose, but not push, sync or approve.

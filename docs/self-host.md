# Self-hosting a Hoard server

`hoard serve --public` is the same binary as the local tool, run on a VPS, home server or container. It serves MCP (`/mcp`), the JSON API and web UI, and `/sync/*` for `hoard push` / `hoard pull`. It speaks plain HTTP: put a TLS reverse proxy (Caddy below) in front.

## 1. Build
```sh
cargo build --release -p hoard-local     # → target/release/hoard
install -m 755 target/release/hoard /usr/local/bin/hoard
```
The server needs `git` on PATH for its own sources and proposal diffs. For a container, `docker build -f deploy/Dockerfile -t hoard .` (from the repo root) builds an image with both; see 3b.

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
                                             # (with the port if not 443: "hoard.example.com:8443")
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
## 3b. Or run it in a container
`deploy/Dockerfile` runs `hoard serve --public --bind 0.0.0.0:7777` as user `hoard` with `HOARD_HOME=/var/lib/hoard` (a volume). Put `config.toml` (paths as above) and the two token files into the volume, then put the server and Caddy on one network and publish only Caddy:
```sh
docker build -f deploy/Dockerfile -t hoard .
docker network create hoard-net
docker volume create hoard-data
tar cf - config.toml mcp-token admin-token | docker run --rm -i -v hoard-data:/var/lib/hoard hoard \
  sh -c 'cd /var/lib/hoard && tar xf - && chmod 600 *-token'
docker run -d --name hoard --restart unless-stopped --network hoard-net -v hoard-data:/var/lib/hoard hoard
docker run -d --name caddy --restart unless-stopped --network hoard-net -p 80:80 -p 443:443 \
  -v "$PWD/Caddyfile:/etc/caddy/Caddyfile:ro" -v caddy-data:/data caddy:2-alpine
```
with `reverse_proxy hoard:7777` in the Caddyfile below. Port 7777 is never published, so plain HTTP is only reachable inside `hoard-net`.

## 4. TLS with Caddy
`/etc/caddy/Caddyfile`:
```
hoard.example.com {
    reverse_proxy 127.0.0.1:7777
}
```
Caddy gets the certificate and forwards the original `Host`, which Hoard checks against `public_host`; browser requests must come from `https://hoard.example.com`. (A request for another name never reaches Hoard: Caddy answers it with an empty 200.)

No public name (home server, LAN, testing)? Use Caddy's own CA with `tls internal` inside the site block, and copy its root to each client as `ca.pem`:
```sh
docker cp caddy:/data/caddy/pki/authorities/local/root.crt ca.pem
```

## 5. Push from your laptop
In the laptop's `~/.hoard/config.toml`:
```toml
[remote]
url = "https://hoard.example.com"
token_file = "~/.hoard/remote-token"     # a copy of the server's admin-token
ca_file = "~/.hoard/ca.pem"              # only with a private CA (`tls internal`): trust just this root
```
`~` is your home directory, not `HOARD_HOME`. Without `ca_file` the client trusts the usual public CAs (built in, not the OS store), so a private CA fails with `invalid peer certificate: UnknownIssuer`.
```sh
hoard add ~/notes --kind knowledge --push --writable
hoard push          # only changed files; files deleted here are deleted there
hoard pull          # proposals approved on the server → local proposals for `hoard review`
hoard review        # approve here → merged into git; next `hoard pull` acks the server
# hoard pull --apply  # merge approved proposals directly (prints each diff first)
```
Only `push = true` sources leave the machine, as redacted text plus chunks and symbols; `.env*` and key files never do. The URL must be `https` (plain `http` only for a loopback host).

## 6. Connect agents
```sh
claude mcp add -s user --transport http hoard-remote https://hoard.example.com/mcp \
  --header "Authorization: Bearer $(cat ~/.hoard/mcp-token)"
```
Use the MCP token for agents, never the admin token: with the MCP token an agent can search, read and propose, but not push, sync or approve.

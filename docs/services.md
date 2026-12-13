# Hydra relay and lookup services

This guide shows how to deploy and audit the self-hosted relay and lookup services. Both follow the [operator policy](operator-policy.md). `scripts/hydra-services` renders the configuration, installs it on an [EC2 test host](ec2-test-host.md) or on any host that you reach with SSH, and checks the host against the policy.

The deployment runs `iroh-relay` 1.7.0 and `iroh-dns-server` 1.5.0. Build them with [cross-build](cross-build.md). The files in `infra/services/` are the templates.

## What the deployment sets

| Item | Setting | Policy rule |
|---|---|---|
| Relay HTTPS | TCP 443 | 6 |
| Relay QUIC address discovery | UDP 7842 | 6 |
| Lookup HTTPS (pkarr) | TCP 8443 | 6 |
| Relay plain HTTP | `127.0.0.1:8080`, loopback only | 6 |
| Lookup DNS | `127.0.0.1:5300`, loopback only | 6 |
| Metrics | Off in both services | 5, 6 |
| Mainline DHT | `[mainline] enabled = false` | 2 |
| Log level | `Environment=RUST_LOG=info` in each unit | 3 |
| Journal retention | A journal namespace `hydra-services` with `MaxRetentionSec=6day`, `MaxFileSec=1day`, `ForwardToSyslog=no`, and a daily rotate and vacuum timer | 4 |
| Relay access | `access.allowlist` of enrolled endpoint keys (or explicit open access) | 6 |
| Firewall | nftables (own table) or ufw (rules with the comment `hydra-services`) allows the public ports only from your CIDRs | 6 |

Clients reach the lookup server through its HTTPS pkarr endpoint. Nothing needs the DNS listener, so it stays on loopback.

The relay lists its own public URL in `relay_urls`. Without it, the relay cannot bind client handshakes to the URL that the client dialed.

## Render a bundle

Run `render` on the Mac. The command writes a new directory. It refuses to write into a directory that has files.

```text
./scripts/hydra-services render --host HOST --out DIR --cert-mode {manual,letsencrypt,certbot}
    [--cert PEM --key PEM] [--allow CIDR ...] [--allow-any] [--contact EMAIL]
    [--relay-allow-endpoint KEY ... | --relay-open-access]
    [--firewall {nftables,ufw}] [--no-quic-addr-discovery] [--staging]
```

- `HOST` is the public IP address or DNS name that clients use.
- If you use `--cert-mode manual`, give `--cert` and `--key`. The key file in the bundle has mode 0600. The certificate must name `HOST`.
- If you use `--cert-mode letsencrypt`, give a DNS name and `--contact`. An IP address is not valid. Each service gets its own certificate with the TLS-ALPN-01 challenge on its own HTTPS port. Let's Encrypt validates on port 443 only, so the lookup server on port 8443 cannot pass this challenge. See the limits section.
- If you use `--cert-mode certbot`, give a DNS name. Do not give `--cert`, `--key`, or `--contact`. See the certbot section.
- `--firewall` selects the backend. The default is `nftables`. Use `ufw` on a host that already runs ufw. See the shared host section.
- `--no-quic-addr-discovery` removes UDP 7842. The relay then does not run QUIC address discovery, and the firewall has no rule for that port.
- `--staging` applies to `--cert-mode certbot` only. It requests a test certificate from the Let's Encrypt staging service.
- Give at least one `--allow` CIDR. Use `--allow-any` only if you accept connections from any address. Policy rule 6 asks you to allow enrolled participants only, where practical. SSH is always open, so the firewall cannot lock you out.
- Give at least one `--relay-allow-endpoint KEY`, or pass `--relay-open-access`. The two options exclude each other. See the relay access section.

The bundle holds the two TOML files, two systemd units, the journal namespace configuration, the journal vacuum timer and service, the rsyslog drop-in, the nftables rules and the `hydra-nftables.service` unit (nftables backend only), the certbot hooks (certbot mode only), and `manifest.json`. The manifest lists each file with its SHA-256 value, the source allowlist, the relay endpoint list, the firewall backend, the QUIC setting, and the render parameters. It holds public keys only. It holds no private key material and no hash of the private key.

## Install

Before you run `install`, make sure of these points.

1. The host exists. Run `./scripts/ec2-test --name NAME up`. If participants must reach the services, set `HYDRA_EC2_SERVICE_PORTS=open` first. See [EC2 test host](ec2-test-host.md).
2. `target/dist/<arch>/` holds the binaries for the host architecture.
3. The Mac SSH agent is loaded.

```text
./scripts/hydra-services install (--name NAME | --ssh USER@HOST) --dist target/dist/arm64 --bundle DIR
    [--region REGION] [--sudo-password-file FILE]
```

Give exactly one of `--name` and `--ssh`. See the shared host section for `--ssh` and `--sudo-password-file`.

The command checks the bundle hashes and the binary hashes against the dist manifest. It copies the files to a staging directory over SSH. Then it runs one root script on the host. The script does these steps in order.

1. It checks the CPU architecture, the staged hashes, and that systemd is version 245 or later. It stops if one fails. With `--firewall ufw`, it also stops unless ufw is active.
2. It installs `openssl` (and `nftables` for the nftables backend) with `apt-get` if they are missing.
3. It creates the `hydra-services` system user with `useradd`.
4. It creates all parent directories. It installs the binaries in `/opt/hydra-services/bin` and the configuration in `/etc/hydra-services`.
5. It installs the units in `/etc/systemd/system` and the namespace configuration in `/etc/systemd/journald@hydra-services.conf`. It does not change the host journald configuration. It removes the host-wide drop-ins that earlier versions of this tool wrote (`hydra-services.conf` and `zz-hydra-services.conf` in `/etc/systemd/journald.conf.d`). It restarts the host journald only if it removed one of them.
6. It enables `hydra-journal-vacuum.timer`.
7. It installs the firewall rules (see the shared host section). With nftables, it checks the rules, then enables and starts `hydra-nftables.service`. It does not change `nftables.service`. It does not write `/etc/nftables.conf`, except to remove the `include` line that an earlier install added.
8. It checks for rsyslog (see below).
9. In certbot mode, it installs certbot and requests the certificate (see the certbot section).
10. It enables and restarts both services, runs the vacuum service once, and deletes the staging directory.

The script runs with `set -euo pipefail`. A failed step stops the script.

In manual mode, the key stays in `/etc/hydra-services/tls/key.pem` (mode 0640, group `hydra-services`). `iroh-dns-server` reads its certificate from `<data_dir>/cert_cache/<host>.crt` and `.key`. The script links these names to the files in `/etc/hydra-services/tls`, so the key exists once.

### rsyslog

The installer checks whether rsyslog is installed. Ubuntu Server Minimal does not install it.

- If rsyslog is not installed, the installer does nothing. `ForwardToSyslog=no` keeps messages out of the syslog socket.
- If rsyslog is installed, the installer adds `/etc/rsyslog.d/00-hydra-services.conf`. The rule `if $programname startswith 'hydra-' then stop` drops the service messages before the default rules write them to `/var/log`. Both units set `SyslogIdentifier` to `hydra-relay` or `hydra-dns`. The installer does not disable rsyslog.

## Audit

```text
./scripts/hydra-services audit (--name NAME | --ssh USER@HOST) [--bundle DIR] [--dist target/dist/arm64]
    [--region REGION] [--sudo-password-file FILE]
```

The audit runs a read-only collection script on the host with `sudo`. It changes nothing. Then it checks the facts on the Mac. It prints a JSON report with one entry for each check: `id`, `rule`, `ok`, and `detail`. The command exits with status 1 if any check fails.

Without `--bundle`, the audit compares the host with the manifest that `install` copied to `/etc/hydra-services/manifest.json`. With `--bundle`, it also fails if that copy differs from your bundle. Without `--dist`, it compares the binaries with the dist manifest that `install` copied to `/opt/hydra-services/manifest.json`. Use `--dist` to compare them with your build.

| Check | Rule | Passes when |
|---|---|---|
| `manifest-installed` | 1 | A bundle manifest is available. |
| `services-active` | 1 | Both units are active and enabled. |
| `binaries-match` | 1 | Both binaries match the dist manifest hashes. |
| `configs-match-bundle` | 1 | Installed configs, units, and rules match the bundle hashes. |
| `mainline-disabled` | 2 | The installed lookup config has `[mainline] enabled = false`. An absent setting fails. |
| `log-level` | 3 | `RUST_LOG` is set, and no value in the units, the process environment, or the manager environment contains `trace` or `debug`. `SSLKEYLOGFILE` is not set. |
| `journald-retention` | 4 | In the namespace configuration, `MaxRetentionSec` is 6 days or less, `MaxFileSec` is 1 day or less, and the oldest entry in the namespace is at most 7 days old. |
| `journal-namespace` | 4 | Both units set `LogNamespace=hydra-services`, and the namespace journald is running. |
| `host-journald-untouched` | 4 | No stale host-wide journald drop-in from this tool exists. |
| `journal-vacuum-timer` | 4 | `hydra-journal-vacuum.timer` is enabled and active. |
| `journald-no-syslog-forward` | 4 | `ForwardToSyslog` in the namespace configuration is not `yes`. |
| `rsyslog-no-disk-logs` | 4 | rsyslog is absent, disabled, or has the drop rule. |
| `no-service-names-in-var-log` | 4 | No file under `/var/log` has a line that the services wrote. The check matches the service log lines only, so other software that mentions the names does not fail it. |
| `dns-loopback-only` | 6 | The DNS config binds to loopback, and the lookup service has TCP and UDP listeners on loopback only for its DNS port. |
| `metrics-loopback-or-off` | 6 | Metrics are off or bound to loopback, and neither service listens on port 9090 or 9117 on a public address. |
| `relay-access` | 6 | The installed relay `access` setting equals the manifest: the same endpoint set, or open access only if the manifest says so. |
| `public-listeners-expected` | 6 | The two services listen publicly on TCP 443, TCP 8443, and (with QUIC) UDP 7842 only. |
| `firewall-active` | 6 | nftables: the `hydra_services` table drops the public ports, and `hydra-nftables.service` is enabled and active. ufw: ufw is active, the default incoming policy is deny, and the `hydra-services` rules exist. |
| `firewall-allowlist-matches-manifest` | 6 | The nftables sets, or the set of ufw rules with the comment `hydra-services`, equal the manifest allowlist. |
| `https-cert` | 6 | Both HTTPS ports serve a certificate that names the host and has not expired. The detail shows a warning when fewer than 14 days remain. |
| `key-permissions` | 6 | The private key file is not readable by other users (manual mode). |
| `acme-renewal` | 6 | Certbot mode only. `certbot.timer` is enabled and active, and the renewal file uses `standalone`, `http-01`, and the three hydra hooks. |
| `acme-port-closed` | 6 | Certbot mode only. No firewall rule with the comment `hydra-acme` exists, and no listener holds TCP 80 for certbot. |
| `https-cert-is-certbot-cert` | 6 | Certbot mode only. The certificate that both HTTPS ports serve has the same fingerprint as the certificate in `/etc/letsencrypt/live/HOST`. |

The audit looks at the sockets of the two services only. It reads the main PID of each unit and compares it with the `pid=` field in the `ss` output. Listeners of PostgreSQL, Samba, and other software on a shared host do not affect the result.

The retention bound is 7 days. The namespace journald keeps entries for 6 days, and a journal file spans at most 1 day because of `MaxFileSec=1day`. The timer forces a rotate and a vacuum each day, so a quiet host cannot keep old entries. 6 days plus 1 day gives at most 7 days. The vacuum service runs `journalctl --namespace=hydra-services --rotate` first and `--vacuum-time=6d` second. These commands touch the namespace only, never the host journal.

The audit does not prove that the allowlist is the right one. It proves that the host matches the manifest.

## Relay access

The relay admits only the endpoints in its allowlist. IP allowlists often do not fit participants on home networks, so the endpoint key is the main control. The firewall allowlist still limits who can reach the port.

Each `--relay-allow-endpoint KEY` is a public key that `hydra keygen` prints. It has 64 lowercase hex characters. Hydra builds the Iroh endpoint key from the same Ed25519 key, so the Hydra key and the Iroh endpoint ID are the same value. The allowlist must include the coordinator endpoint key and every enrolled worker key. A participant that is not in the list cannot use the relay.

`render` writes `access.allowlist = [...]` into the relay config and records the list in `manifest.json`. The format comes from the `iroh-relay` source (`src/main.rs:236-241`, test at `:1018-1038`). Use `--relay-open-access` to write `access = "everyone"` instead. The manifest records that choice, so open access is always a deliberate decision.

The `relay-access` check proves that the installed relay config matches the manifest. It does not prove that the list is the right one. To change the list, render a new bundle and run `install` again. The allowlist limits relay use. It does not limit who can query the lookup server.

## Shared host

Use this section when the host runs other software, for example a home server. The deployment then changes as little of the host as it can.

### SSH target and sudo

`--ssh USER@HOST` replaces `--name`. Give exactly one of them. The command runs plain `ssh` with `BatchMode=yes`, `StrictHostKeyChecking=yes`, and `ConnectTimeout=10`. Add the host key to `known_hosts` before you start. The stage directory is `$HOME/hydra-services-stage`.

If `sudo` on the host needs a password, give `--sudo-password-file FILE`.

- The file holds the password on one line. Its mode must be 0600. The command refuses any other mode.
- The command sends the password to `sudo -S` on standard input only. The password is never in an argument, in the output, in the staged files, or in a file on the host. The command removes the password from any output it shows.
- Delete the file after you use it.

Without this option, the command runs `sudo -n`. If sudo needs a password, the command stops with a clear message.

### Remote shell

The login shell on the host can be zsh. The tool wraps every remote command as `sh -c '...'`, so zsh does not expand globs and POSIX sh runs the command. The install deletes an old stage directory before it creates a new one, so a rerun after a failed run starts clean.

### Journal namespace

Both units set `LogNamespace=hydra-services`. systemd runs a separate journald for this namespace. It has its own retention limits and its own journal files, so the host journald and its limits stay as they are. To read the logs, run:

```text
journalctl --namespace=hydra-services -u hydra-relay
```

The rsyslog drop rule stays as a second layer. The audit checks both.

### nftables and the host ruleset

The stock `/etc/nftables.conf` on Ubuntu starts with `flush ruleset`. If the installer enabled `nftables.service`, each boot and each `systemctl restart nftables` would delete all other rules, for example the chains of Tailscale, libvirt, and Docker. The deployment therefore never owns the host ruleset.

- `hydra-nftables.service` is a `Type=oneshot` unit with `RemainAfterExit=yes`. It runs `/usr/sbin/nft -f /etc/hydra-services/nftables.conf` at start. That file deletes and recreates `table inet hydra_services` only.
- On stop, the unit runs `nft delete table inet hydra_services`. The unit has the same ordering as `nftables.service`: `DefaultDependencies=no`, before `network-pre.target`, and `WantedBy=sysinit.target`.
- The installer does not enable, disable, stop, or restart `nftables.service`. It prints a note if that service is enabled. If a previous install added an `include` line to `/etc/nftables.conf`, the installer removes that line only.
- The installer installs the `nftables` package only if `nft` is missing.

### Hosts without a firewall

The nftables table filters the Hydra ports only (443, 8443, and 7842 if QUIC is on). The input policy stays `accept`. Other services on the host stay as they are, and they rely on the network edge, for example router NAT. This deployment does not add a host firewall for them. If you want one, set it up yourself.

### ufw

With `--firewall ufw`, the installer uses the ufw that the host already runs.

- The installer stops if ufw is not active. It never enables, disables, or resets ufw.
- Each rule has the comment `hydra-services`. On each run, the installer deletes the rules with this comment (highest number first) and adds them again. It does not touch other rules.
- The audit checks that ufw is active, that incoming traffic is denied by default, and that the rules with our comment equal the manifest allowlist.
- Port 80 stays closed, except during certbot issuance and renewal.

### QUIC address discovery

`--no-quic-addr-discovery` turns off the relay QUIC listener on UDP 7842. Use it if you cannot forward that port. Clients then do not get QUIC address discovery from this relay.

## Certbot mode

Use `--cert-mode certbot` on a host that has a DNS name and cannot use the TLS-ALPN-01 challenge. Certbot uses the HTTP-01 challenge on TCP 80. One certificate covers HOST. Both services use it.

Before you run `install`, make sure of these points.

1. HOST has an A record that points to the public address of the host.
2. TCP 80 is forwarded to the host at the router.
3. If the host runs ufw, you do not need to open port 80. The hooks open it for the challenge only.

The `install` command requests the certificate. It does not send a contact email (`--register-unsafely-without-email`). It installs certbot with `apt-get` if it is missing. If a valid certificate for HOST exists, it reuses it.

- The pre hook opens TCP 80 with a rule that has the comment `hydra-acme`. The post hook removes that rule. This also happens for each renewal.
- The deploy hook copies the renewed certificate to the service key paths and restarts both services.
- The packaged `certbot.timer` renews the certificate. The installer enables it.
- `--staging` requests a test certificate. Clients do not trust it. To change between staging and production, run `certbot delete --cert-name HOST` on the host first, then run `install` again.

## What each service stores

Neither service writes an access log, a file log, or a database of client addresses. Both write log lines to the standard streams, and systemd sends them to the journal. The journal is the only place where addresses can appear, and the 7-day limit applies to it. The relay writes source sockets to the journal at the default `info` level when a connection fails or is refused. Host logs that the services do not write, such as SSH login records in `/var/log/wtmp` and `/var/log/btmp`, are outside this deployment.

### iroh-relay

- **Files:** none in manual mode. In Let's Encrypt mode, the ACME cache holds the account key and the certificates in `/var/lib/hydra-relay` (`iroh-relay-1.7.0/src/main.rs:763`, `src/server.rs:847`).
- **Logs:** `tracing_subscriber` writes to standard error (`src/main.rs:686`). At `info`, a successful connection logs nothing identifying. Warnings are still logged at `info`, and they carry the connection's source socket. Examples are a denied allowlist authentication and an errored client connection. An errored connection's warning also carries the first 10 characters of its endpoint ID. The December 12, 2026 live check recorded these warnings in the journal. The 7-day journal limit applies to them. At `debug`, it logs `connection opened from {peer_addr}` (`src/server/http_server.rs:569`). At `trace`, it logs registered endpoint IDs (`src/server/clients.rs:78`). The units set `RUST_LOG=info`, and the audit rejects `debug` and `trace`.
- **In memory:** connection and rate-limit state. Neither is written to disk. The relay has no metrics endpoint here (`enable_metrics = false`).
- **TLS key log:** the source calls `KeyLogFile` only in a test (`src/quic.rs:520`). Do not set `SSLKEYLOGFILE`.

### iroh-dns-server

- **Database:** `/var/lib/hydra-dns/signed-packets-1.db`, a `redb` file (`src/config.rs:226`). It holds the signed pkarr packets by public key and an index by update time (`src/store/signed_packets.rs:20`). A packet holds a timestamp, a signature, and DNS records. With relay-only publication, the records hold a relay URL and no IP address. The store removes packets after 7 days (`zone_store.eviction = "7days"`). The store holds endpoint IDs, which are not linked to an address.
- **Certificate cache:** `/var/lib/hydra-dns/cert_cache` (`src/server.rs:66`). It holds the certificate links, or the ACME account and certificates.
- **Logs:** `tracing_subscriber::fmt::init()` writes to standard output (`src/main.rs:18`). At `info`, each publication logs the first 10 characters of the endpoint ID and no address (`src/http/pkarr.rs:33`). At `debug`, each HTTP request logs its source socket (`src/http.rs:301`), and each DNS request logs its queries (`src/dns.rs:215`).
- **In memory:** the `simple` put limiter keys on the peer IP address. It keeps the keys in memory and clears old ones every 60 seconds (`src/http/rate_limiting.rs`).
- **Mainline:** off. The source starts the DHT client only when `mainline.enabled` is true (`src/config.rs:241`, `src/server.rs:48`).

The services run as the `hydra-services` user. `ProtectSystem=strict` limits writes to the state directories. `ProtectHome` and `PrivateTmp` hide the home directories and `/tmp`. The units grant `CAP_NET_BIND_SERVICE` to the relay only.

## Limits of this deployment

- The audit checks `ss` output and `nft` output on the host. It does not scan from outside. Run an external port scan from an address that is not in the allowlist if you need that proof.
- A systemd unit that sets `RUST_LOG` in an unusual place is still caught, because the audit reads the live process environment.
- Certbot mode is not tested against Let's Encrypt. Use `--staging` first. The `letsencrypt` mode is not tested end to end. It needs a host with a public DNS name. The lookup server listens on port 8443, and Let's Encrypt validates the TLS-ALPN-01 challenge on port 443 only. Expect the lookup server to fail to get a certificate in this mode. Use manual mode with a certificate that you issue elsewhere.
- A manual certificate does not reload. After you renew it, run `install` again, or restart both services. Certbot mode renews and restarts by itself.
- With `HYDRA_EC2_SERVICE_PORTS=open`, the AWS security group allows the three ports from any address. The host firewall is the only allowlist.
- Operators who need a diagnostic window with `trace` or `debug` logs must change the unit by hand, tell participants first, and run `install` again after the window. The audit fails during the window by design.
- The tool was checked on systemd 253. The journal namespace needs systemd 245 or later, and the installer checks this. Namespace rotate and vacuum on systemd 249 (Ubuntu 22.04) are not verified here. Run `audit` after the first install.
- `hydra-nftables.service` is checked with `systemd-analyze verify` on systemd 253 only. Its boot-time ordering is not tested on the NUC.
- The ufw rule parsing is tested against synthetic `ufw status numbered` text. The nftables hook that opens port 80 and the certbot 1.21 renewal file keys are not verified on a live host.
- Certificate renewal restarts both services. Connections drop for a short time.

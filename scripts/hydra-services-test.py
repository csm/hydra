#!/usr/bin/env python3
"""Offline checks for scripts/hydra-services (no AWS, no network, no SSH)."""
import contextlib
import copy
import io
import unittest.mock
import importlib.util
import json
import shlex
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.dont_write_bytecode = True

SCRIPT = Path(__file__).with_name("hydra-services")
spec = importlib.util.spec_from_loader("hydra_services", loader=None)
hs = importlib.util.module_from_spec(spec)
hs.__file__ = str(SCRIPT)
exec(compile(SCRIPT.read_bytes(), str(SCRIPT), "exec"), hs.__dict__)

EC2_TEST = Path(__file__).with_name("ec2-test")
ec2_spec = importlib.util.spec_from_loader("ec2_test_module", loader=None)
ec2 = importlib.util.module_from_spec(ec2_spec)
ec2.__file__ = str(EC2_TEST)
exec(compile(EC2_TEST.read_bytes(), str(EC2_TEST), "exec"), ec2.__dict__)

CERT = b"-----BEGIN CERTIFICATE-----\nMIIBsynthetic\n-----END CERTIFICATE-----\n"
KEY = b"-----BEGIN PRIVATE KEY-----\nMIIBsynthetickeymaterial\n-----END PRIVATE KEY-----\n"
NOW = 1_800_000_000
KEY1 = "7193971d915b59a7ac895a86f59449d2b7084478c2c9a9419ed7e5e28a80dbfe"  # synthetic, shaped like hydra keygen output
KEY2 = "9c465e6ad7daf989f40b9405ed42a1b30341237a02f17c80b74cf0ccfb6b36c0"
RELAY_SHA = "a" * 64
DNS_SHA = "b" * 64
DIST = {
    "arch": "arm64",
    "binaries": {"iroh-relay": {"sha256": RELAY_SHA}, "iroh-dns-server": {"sha256": DNS_SHA}},
    "crates": {"iroh-relay": "1.7.0", "iroh-dns-server": "1.5.0"},
}


def render(host="203.0.113.10", mode="manual", contact=None, allow=("198.51.100.0/24",), allow_any=False,
           relay_allow=(KEY1, KEY2), relay_open=False, firewall="nftables", quic=True, staging=False):
    cert, key = (CERT, KEY) if mode == "manual" else (None, None)
    allow = hs.parse_allow(list(allow))
    files = hs.render_files(host, mode, contact, allow, allow_any, cert, key, relay_allow, relay_open, firewall, quic, staging)
    manifest = hs.build_manifest(host, mode, allow, allow_any, files, relay_allow, relay_open, firewall, quic, staging)
    return files, manifest


def text(files, name):
    return files[name][0].decode()


# ---------------------------------------------------------------------------
# Synthetic facts for a compliant host, built from a rendered bundle.

NFT_JSON = {"nftables": [
    {"table": {"family": "inet", "name": "hydra_services"}},
    {"set": {"family": "inet", "table": "hydra_services", "name": "allow4", "type": "ipv4_addr",
             "flags": ["interval"], "elem": [{"prefix": {"addr": "198.51.100.0", "len": 24}}]}},
    {"chain": {"family": "inet", "table": "hydra_services", "name": "input", "hook": "input"}},
    {"rule": {"chain": "input", "expr": [
        {"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "saddr"}}, "right": "@allow4"}},
        {"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": {"set": [443, 8443]}}},
        {"accept": None}]}},
    {"rule": {"chain": "input", "expr": [
        {"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": {"set": [443, 8443]}}},
        {"drop": None}]}},
    {"rule": {"chain": "input", "expr": [
        {"match": {"op": "==", "left": {"payload": {"protocol": "udp", "field": "dport"}}, "right": 7842}},
        {"drop": None}]}},
]}

SS = "\n".join([
    'tcp LISTEN 0 1024 [::]:443 [::]:* users:(("iroh-relay",pid=10,fd=5))',
    'udp UNCONN 0 0 [::]:7842 [::]:* users:(("iroh-relay",pid=10,fd=6))',
    'tcp LISTEN 0 1024 127.0.0.1:8080 0.0.0.0:* users:(("iroh-relay",pid=10,fd=7))',
    'tcp LISTEN 0 1024 [::]:8443 [::]:* users:(("iroh-dns-server",pid=11,fd=5))',
    'tcp LISTEN 0 1024 127.0.0.1:5300 0.0.0.0:* users:(("iroh-dns-server",pid=11,fd=6))',
    'udp UNCONN 0 0 127.0.0.1:5300 0.0.0.0:* users:(("iroh-dns-server",pid=11,fd=7))',
    'tcp LISTEN 0 4096 127.0.0.53%lo:53 0.0.0.0:* users:(("systemd-resolve",pid=1,fd=14))',
    'tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=2,fd=3))',
])


def tls_fact(days, host="203.0.113.10"):
    from datetime import datetime, timedelta, timezone
    end = datetime.fromtimestamp(NOW, timezone.utc) + timedelta(days=days)
    return (f"notAfter={end.strftime('%b %d %H:%M:%S %Y')} GMT\n"
            f"X509v3 Subject Alternative Name:\n    IP Address:{host}\n")


def good(mode="manual"):
    """Return (facts, expected) for a compliant host that was installed from a rendered bundle."""
    files, manifest = render(mode=mode, contact="ops@example.org" if mode == "letsencrypt" else None,
                             host="203.0.113.10" if mode == "manual" else "relay.example.org")
    host = manifest["host"]
    hashes = [f"{RELAY_SHA}  {hs.BIN_DIR}/iroh-relay", f"{DNS_SHA}  {hs.BIN_DIR}/iroh-dns-server"]
    for name, info in manifest["files"].items():
        if name != "manifest.json" and name not in hs.OPTIONAL_REMOTE:
            hashes.append(f"{info['sha256']}  {hs.REMOTE_FILES[name][0]}")
    facts = {
        "now": str(NOW), "uname": "aarch64",
        "unit_text": "[Service]\nEnvironment=RUST_LOG=info\n",
        "manager_env": "LANG=C.UTF-8",
        "relay_config": text(files, "iroh-relay.toml"),
        "dns_config": text(files, "iroh-dns-server.toml"),
        "ss": SS, "nft": json.dumps(NFT_JSON), "nft_unit_enabled": "enabled", "nft_unit_active": "active",
        "journald_ns": "# /etc/systemd/journald@hydra-services.conf\n[Journal]\n#MaxRetentionSec=\n"
                    "# /etc/systemd/journald.conf.d/hydra-services.conf\n[Journal]\nMaxRetentionSec=6day\nMaxFileSec=1day\nForwardToSyslog=no\n",
        "timer_enabled": "enabled", "timer_active": "active",
        "systemd_version": "systemd 255 (255.4-1ubuntu8)", "stale_journald": "",
        "journal_oldest": f"{NOW - 3 * 86400}.123456 host hydra-relay[10]: x",
        "rsyslog_pkg": "dpkg-query: no packages found matching rsyslog", "rsyslog_active": "inactive",
        "rsyslog_enabled": "disabled", "rsyslog_conf": "cat: No such file", "varlog": "",
        "perms": "640 root:hydra-services /etc/hydra-services/tls/key.pem\n644 root:root /etc/hydra-services/tls/cert.pem\n700 hydra-services:hydra-services /var/lib/hydra-dns",
        "hashes": "\n".join(hashes), "dist_manifest": json.dumps(DIST),
        "tls.443": tls_fact(60, host), "tls.8443": tls_fact(60, host),
    }
    for unit in hs.LISTEN_UNITS:
        facts[f"active.{unit}"] = "active"
        facts[f"enabled.{unit}"] = "enabled"
        facts[f"show.{unit}"] = f"Environment=RUST_LOG=info\nMainPID={10 if unit == 'hydra-relay' else 11}"
        facts[f"logns.{unit}"] = "LogNamespace=hydra-services"
        facts[f"procenv.{unit}"] = "RUST_LOG=info"
    if mode == "letsencrypt":
        facts["tls.443"] = tls_fact(60, host).replace("IP Address", "DNS")
        facts["tls.8443"] = facts["tls.443"]
    return facts, {"manifest": manifest, "dist": DIST, "now": NOW}


def verdicts(facts, expected):
    return {item["id"]: item for item in hs.evaluate(facts, expected)}


class RenderTests(unittest.TestCase):
    def test_manual_relay_config_matches_source_schema(self):
        files, _ = render()
        config = hs.parse_toml(text(files, "iroh-relay.toml"))
        self.assertEqual(config["tls"]["cert_mode"], "Manual")  # CertMode has no serde rename
        self.assertEqual(config["tls"]["https_bind_addr"], "[::]:443")
        self.assertEqual(config["tls"]["quic_bind_addr"], "[::]:7842")
        self.assertTrue(config["enable_quic_addr_discovery"])
        self.assertFalse(config["enable_metrics"])
        self.assertEqual(config["relay_urls"], ["https://203.0.113.10/"])
        self.assertEqual(config["http_bind_addr"], "127.0.0.1:8080")
        self.assertEqual(config["tls"]["manual_cert_path"], "/etc/hydra-services/tls/cert.pem")
        self.assertEqual(config["tls"]["manual_key_path"], "/etc/hydra-services/tls/key.pem")
        self.assertNotIn("contact", config["tls"])

    def test_manual_dns_config_matches_source_schema(self):
        files, _ = render()
        config = hs.parse_toml(text(files, "iroh-dns-server.toml"))
        self.assertEqual(config["https"]["port"], 8443)
        self.assertEqual(config["https"]["cert_mode"], "manual")  # snake_case in iroh-dns-server
        self.assertEqual(config["https"]["domains"], ["203.0.113.10"])
        self.assertNotIn("http", config)  # no plain HTTP listener
        self.assertEqual(config["dns"]["bind_addr"], "127.0.0.1")
        self.assertIs(config["mainline"]["enabled"], False)
        self.assertIs(config["metrics"]["disabled"], True)
        self.assertEqual(config["data_dir"], "/var/lib/hydra-dns")
        self.assertIn(".", config["dns"]["origins"])

    def test_letsencrypt_configs(self):
        files, manifest = render(host="Relay.Example.org", mode="letsencrypt", contact="ops@example.org")
        relay = hs.parse_toml(text(files, "iroh-relay.toml"))
        dns = hs.parse_toml(text(files, "iroh-dns-server.toml"))
        self.assertEqual(relay["tls"]["cert_mode"], "LetsEncrypt")
        self.assertEqual(relay["tls"]["contact"], "ops@example.org")
        self.assertTrue(relay["tls"]["prod_tls"])
        self.assertEqual(relay["tls"]["cert_dir"], "/var/lib/hydra-relay")
        self.assertEqual(relay["relay_urls"], ["https://relay.example.org/"])
        self.assertEqual(dns["https"]["cert_mode"], "lets_encrypt")
        self.assertEqual(dns["https"]["letsencrypt_contact"], "ops@example.org")
        self.assertIn("StateDirectory=hydra-relay", text(files, "hydra-relay.service"))
        self.assertNotIn("tls/key.pem", files)
        self.assertEqual(manifest["secret_files"], [])

    def test_manual_mode_has_no_relay_state_directory(self):
        files, _ = render()
        self.assertNotIn("StateDirectory", text(files, "hydra-relay.service"))

    def test_ipv6_host_url(self):
        files, _ = render(host="2001:db8::1")
        self.assertEqual(hs.parse_toml(text(files, "iroh-relay.toml"))["relay_urls"], ["https://[2001:db8::1]/"])

    def test_units_are_hardened(self):
        files, _ = render()
        for name in ("hydra-relay.service", "hydra-dns.service"):
            unit = text(files, name)
            for line in ("Environment=RUST_LOG=info", "NoNewPrivileges=yes", "ProtectSystem=strict", "ProtectHome=yes",
                         "User=hydra-services", "PrivateTmp=yes"):
                self.assertIn(line, unit, name)
            self.assertNotRegex(unit, r"RUST_LOG=\S*(trace|debug)")
        self.assertIn("AmbientCapabilities=CAP_NET_BIND_SERVICE", text(files, "hydra-relay.service"))
        self.assertNotIn("AmbientCapabilities", text(files, "hydra-dns.service"))
        self.assertIn("StateDirectory=hydra-dns", text(files, "hydra-dns.service"))

    def test_journald_and_rsyslog_files(self):
        files, _ = render()
        settings = hs.parse_journald(text(files, "journald-hydra-services.conf"))
        self.assertEqual(settings["MaxRetentionSec"], "6day")
        self.assertEqual(settings["ForwardToSyslog"], "no")
        self.assertEqual(hs.parse_timespan(settings["MaxFileSec"]), 86400)
        self.assertIn("then stop", text(files, "rsyslog-hydra-services.conf"))

    def test_vacuum_timer_and_service(self):
        files, manifest = render()
        timer = text(files, "hydra-journal-vacuum.timer")
        for line in ("OnCalendar=daily", "Persistent=true", "RandomizedDelaySec=5min", "WantedBy=timers.target"):
            self.assertIn(line, timer)
        service = text(files, "hydra-journal-vacuum.service")
        self.assertIn("Type=oneshot", service)
        lines = [line for line in service.splitlines() if line.startswith("ExecStart=")]
        self.assertEqual(lines, ["ExecStart=-/usr/bin/journalctl --namespace=hydra-services --rotate",
                                 "ExecStart=/usr/bin/journalctl --namespace=hydra-services --vacuum-time=6d"])
        self.assertIn("hydra-journal-vacuum.timer", manifest["files"])

    def test_relay_access_allowlist_rendering(self):
        files, manifest = render(relay_allow=(KEY2, KEY1.upper(), KEY1))
        config = hs.parse_toml(text(files, "iroh-relay.toml"))
        self.assertEqual(config["access"], {"allowlist": [KEY1, KEY2]})
        self.assertEqual(manifest["relay_access"], {"mode": "allowlist", "endpoints": [KEY1, KEY2]})

    def test_relay_open_access_rendering(self):
        files, manifest = render(relay_allow=(), relay_open=True)
        self.assertEqual(hs.parse_toml(text(files, "iroh-relay.toml"))["access"], "everyone")
        self.assertEqual(manifest["relay_access"], {"mode": "everyone", "endpoints": []})

    def test_relay_access_rejections(self):
        for allow, open_access in (((), False), ((KEY1,), True), (("abc",), False), (("z" * 64,), False), ((KEY1 + "00",), False)):
            with self.assertRaises(hs.WorkflowError, msg=(allow, open_access)):
                render(relay_allow=allow, relay_open=open_access)

    def test_nftables_allowlist(self):
        files, _ = render(allow=("198.51.100.0/24", "203.0.113.5/32", "2001:db8::/32"))
        rules = text(files, "nftables.conf")
        self.assertIn("elements = { 198.51.100.0/24, 203.0.113.5/32 }", rules)
        self.assertIn("elements = { 2001:db8::/32 }", rules)
        self.assertIn("tcp dport 22 accept", rules)
        self.assertIn("policy accept", rules)  # SSH cannot lock out
        self.assertIn("tcp dport { 443, 8443 } drop", rules)
        self.assertIn("udp dport 7842 drop", rules)

    def test_nftables_ipv4_only_has_no_ipv6_set(self):
        files, _ = render()
        self.assertNotIn("allow6", text(files, "nftables.conf"))

    def test_allow_any_opens_both_families(self):
        files, manifest = render(allow=(), allow_any=True)
        rules = text(files, "nftables.conf")
        self.assertIn("0.0.0.0/0", rules)
        self.assertIn("::/0", rules)
        self.assertTrue(manifest["allow_any"])

    def test_manifest_lists_hashes_without_key_material(self):
        files, manifest = render()
        blob = json.dumps(manifest)
        self.assertNotIn("MIIBsynthetickeymaterial", blob)
        self.assertNotIn("tls/key.pem", manifest["files"])
        self.assertEqual(manifest["secret_files"], ["tls/key.pem"])
        self.assertEqual(manifest["files"]["iroh-relay.toml"]["sha256"], hs.sha256_bytes(files["iroh-relay.toml"][0]))
        self.assertEqual(manifest["crates"], {"iroh-relay": "1.7.0", "iroh-dns-server": "1.5.0"})

    def test_rejections(self):
        def fails(message, **kwargs):
            with self.assertRaises(hs.WorkflowError, msg=message):
                params = dict(host="203.0.113.10", cert_mode="manual", contact=None, allow=["198.51.100.0/24"],
                              allow_any=False, cert_pem=CERT, key_pem=KEY, relay_allow=[KEY1], relay_open=False)
                params.update(kwargs)
                hs.render_files(params.pop("host"), params.pop("cert_mode"), params.pop("contact"),
                                params.pop("allow"), params.pop("allow_any"), params.pop("cert_pem"), params.pop("key_pem"),
                                params.pop("relay_allow"), params.pop("relay_open"))
        fails("no allowlist", allow=[])
        fails("both", allow_any=True)
        fails("letsencrypt with ip", host="203.0.113.10", cert_mode="letsencrypt", contact="a@b.org", cert_pem=None, key_pem=None)
        fails("letsencrypt without contact", host="relay.example.org", cert_mode="letsencrypt", cert_pem=None, key_pem=None)
        fails("manual without key", key_pem=None)
        fails("not a cert", cert_pem=b"nope")
        fails("not a key", key_pem=b"nope")
        fails("bad host", host="not a host")
        fails("single label", host="localhost")
        fails("contact in manual", contact="a@b.org")
        fails("no relay access choice", relay_allow=())
        fails("both relay choices", relay_open=True)
        with self.assertRaises(hs.WorkflowError):
            hs.parse_allow(["198.51.100.7/24"])  # host bits set
        with self.assertRaises(hs.WorkflowError):
            hs.parse_allow(["nonsense"])

    def test_render_command_writes_bundle_with_key_mode_0600(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "c.pem").write_bytes(CERT)
            (tmp / "k.pem").write_bytes(KEY)
            args = SimpleNamespace(host="203.0.113.10", out=str(tmp / "out"), cert_mode="manual", cert=str(tmp / "c.pem"),
                                   key=str(tmp / "k.pem"), allow=["198.51.100.0/24"], allow_any=False, contact=None,
                                   relay_allow_endpoint=[KEY1], relay_open_access=False,
                                   firewall="nftables", no_quic_addr_discovery=False, staging=False)
            with contextlib.redirect_stdout(io.StringIO()):
                hs.command_render(args)
            self.assertEqual((tmp / "out" / "tls" / "key.pem").stat().st_mode & 0o777, 0o600)
            manifest, contents = hs.load_bundle(tmp / "out")
            self.assertEqual(manifest["host"], "203.0.113.10")
            self.assertEqual(contents["tls/key.pem"], KEY)
            with self.assertRaises(hs.WorkflowError):  # existing non-empty directory
                hs.command_render(args)
            (tmp / "out" / "iroh-relay.toml").write_text("tampered")
            with self.assertRaises(hs.WorkflowError):
                hs.load_bundle(tmp / "out")

    def test_subset_toml_parser_agrees_with_tomllib(self):
        try:
            import tomllib
        except ImportError:
            self.skipTest("tomllib needs Python 3.11")
        for mode in ("manual", "letsencrypt"):
            files, _ = render(host="203.0.113.10" if mode == "manual" else "relay.example.org", mode=mode,
                              contact="ops@example.org" if mode == "letsencrypt" else None)
            for name in ("iroh-relay.toml", "iroh-dns-server.toml"):
                self.assertEqual(hs.parse_toml_subset(text(files, name)), tomllib.loads(text(files, name)), name)


class ScriptTests(unittest.TestCase):
    def bash_check(self, script):
        if not shutil.which("bash"):
            self.skipTest("bash is not available")
        result = subprocess.run(["bash", "-n"], input=script.encode(), capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr.decode())

    def test_install_script_order_and_content(self):
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.bash_check(script)
        self.assertIn('[ "$(uname -m)" = aarch64 ]', script)
        self.assertLess(script.index("sha256sum -c"), script.index("apt-get"))
        self.assertLess(script.index("sha256sum -c"), script.index("install -d -m 0755"))
        self.assertIn(f"{RELAY_SHA}  iroh-relay", script)
        self.assertIn("nft -c -f /etc/hydra-services/nftables.conf", script)
        self.assertLess(script.index("nft -c -f"), script.index("systemctl restart hydra-nftables.service"))
        self.assertLess(script.index("systemctl restart hydra-nftables.service"), script.index("systemctl restart hydra-relay.service"))
        self.assertIn("systemctl restart systemd-journald", script)
        self.assertIn("systemctl enable --now hydra-journal-vacuum.timer", script)
        self.assertIn("systemctl start hydra-journal-vacuum.service", script)
        self.assertLess(script.index("systemctl restart systemd-journald"), script.index("systemctl start hydra-journal-vacuum.service"))
        self.assertIn("hydra-journal-vacuum.timer", script)
        self.assertIn("systemctl enable hydra-nftables.service", script)
        self.assertNotRegex(script, r"systemctl (enable|disable|stop|restart|start)[^\n]* nftables(\.service)?\b")
        self.assertNotIn("flush ruleset", script)
        for line in script.splitlines():
            if "/etc/nftables.conf" in line:
                self.assertIn("sed -i", line)  # only removes our include line
                self.assertNotRegex(line, r">>?\s*/etc/nftables.conf")
        self.assertIn("dpkg-query -W -f='${Status}' rsyslog", script)
        self.assertIn("/etc/rsyslog.d/00-hydra-services.conf", script)
        self.assertIn("ln -sfn /etc/hydra-services/tls/cert.pem /var/lib/hydra-dns/cert_cache/203.0.113.10.crt", script)
        self.assertIn("ln -sfn /etc/hydra-services/tls/key.pem /var/lib/hydra-dns/cert_cache/203.0.113.10.key", script)
        self.assertIn("install -m 0640 -o root -g hydra-services", script)
        self.assertNotIn("MIIBsynthetickeymaterial", script)
        self.assertTrue(script.rstrip().endswith("echo 'hydra-services install complete'"))

    def test_every_install_target_has_its_parent_created_first(self):
        import posixpath
        known = {"/", "/etc", "/etc/systemd", "/opt", "/var", "/var/lib", "/home", "/usr", "/usr/sbin"}
        for mode in ("manual", "letsencrypt"):
            host = "203.0.113.10" if mode == "manual" else "relay.example.org"
            _, manifest = render(host=host, mode=mode, contact="ops@example.org" if mode == "letsencrypt" else None)
            script = hs.install_script(manifest, DIST, "arm64")
            made = set(known)
            for number, raw in enumerate(script.splitlines()):
                tokens = raw.split()
                if not tokens or tokens[0] != "install":
                    continue
                if "-d" in tokens:  # GNU install -d creates every missing ancestor
                    for directory in (t for t in tokens[1:] if t.startswith("/")):
                        while directory not in made:
                            made.add(directory)
                            directory = posixpath.dirname(directory)
                else:
                    target = tokens[-1]
                    self.assertIn(posixpath.dirname(target), made, f"line {number}: {raw}")
            for name, (path, _) in hs.REMOTE_FILES.items():
                if name.startswith("certbot/") or name == "nftables.conf" and False:
                    continue
                if mode == "manual" or not name.startswith("tls/"):
                    self.assertIn(path, script, name)
            self.assertIn("rsyslog.d", script)

    def test_install_script_is_strict_and_creates_user_with_useradd(self):
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertTrue(script.startswith("set -euo pipefail\n"))
        self.assertIn("getent passwd hydra-services", script)
        self.assertIn("useradd --system --user-group --no-create-home", script)
        self.assertNotIn("sysusers", script)
        # Services start only after every install step, so a failure leaves nothing running.
        self.assertGreater(script.index("systemctl restart hydra-relay.service"), script.index("systemctl restart hydra-nftables.service"))
        self.assertGreater(script.index("systemctl enable hydra-relay.service"), script.index("rsyslog: not installed"))

    def test_install_script_letsencrypt_has_no_cert_links(self):
        _, manifest = render(host="relay.example.org", mode="letsencrypt", contact="ops@example.org")
        script = hs.install_script(manifest, DIST, "amd64")
        self.bash_check(script)
        self.assertIn("= x86_64", script)
        self.assertNotIn("cert_cache", script)
        self.assertIn("install -d -m 0700 -o hydra-services -g hydra-services /var/lib/hydra-relay", script)

    def test_install_script_escapes_dns_cert_name_like_the_server(self):
        self.assertEqual(hs.escape_hostname("2001:db8::1"), "2001db81")
        self.assertEqual(hs.escape_hostname("relay.example.org"), "relay.example.org")

    def test_collect_script_is_read_only(self):
        script = hs.collect_script("relay.example.org")
        self.bash_check(script)
        self.assertNotRegex(script, r"\b(rm|mv|cp|install|chmod|chown|tee|apt-get|dpkg -i|nft -f|nft add|nft delete)\b")
        self.assertNotRegex(script, r"systemctl (start|stop|restart|enable|disable|reload|daemon|mask|kill)")
        self.assertNotIn("--vacuum", script)
        self.assertNotIn("sed -i", script)
        stripped = re.sub(r"2>&1|2>/dev/null|</dev/null", "", script)
        self.assertNotIn(">", stripped.replace("2>", ""))  # no output redirect to a file
        self.assertIn("-servername relay.example.org", script)
        self.assertNotIn("-servername", hs.collect_script("203.0.113.10"))

    def test_parse_sections(self):
        output = "\n=== now ===\n123\n\n=== ss ===\nline1\nline2\n\n=== empty ===\n"
        self.assertEqual(hs.parse_sections(output), {"now": "123", "ss": "line1\nline2", "empty": ""})

    def test_stage_tarball(self):
        import tarfile
        files, manifest = render()
        with tempfile.TemporaryDirectory() as tmp:
            for name in hs.BINARIES:
                (Path(tmp) / name).write_bytes(b"\x7fELF" + name.encode())
            contents = {"manifest.json": b"{}", "tls/key.pem": KEY, "iroh-relay.toml": files["iroh-relay.toml"][0]}
            data = hs.stage_tarball(contents, tmp, DIST)
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            names = {member.name: member for member in archive.getmembers()}
        self.assertEqual(names["bundle/tls/key.pem"].mode, 0o600)
        self.assertEqual(names["bin/iroh-relay"].mode, 0o755)
        self.assertIn("dist-manifest.json", names)

    def test_load_dist_checks_hashes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            manifest = copy.deepcopy(DIST)
            for name in hs.BINARIES:
                (tmp / name).write_bytes(name.encode())
                manifest["binaries"][name]["sha256"] = hs.sha256_bytes(name.encode())
            (tmp / "manifest.json").write_text(json.dumps(manifest))
            self.assertEqual(hs.load_dist(tmp)[1], "arm64")
            (tmp / "iroh-relay").write_bytes(b"tampered")
            with self.assertRaises(hs.WorkflowError):
                hs.load_dist(tmp)


class ParserTests(unittest.TestCase):
    def test_timespans(self):
        self.assertEqual(hs.parse_timespan("7day"), 7 * 86400)
        self.assertEqual(hs.parse_timespan("1week"), 604800)
        self.assertEqual(hs.parse_timespan("1d 12h"), 129600)
        self.assertEqual(hs.parse_timespan("3600"), 3600)
        self.assertEqual(hs.parse_timespan("30day"), 30 * 86400)
        with self.assertRaises(ValueError):
            hs.parse_timespan("soon")

    def test_journald_last_assignment_wins(self):
        settings = hs.parse_journald("[Journal]\nMaxRetentionSec=1month\n[Other]\nMaxRetentionSec=1\n[Journal]\nMaxRetentionSec=7day\n")
        self.assertEqual(settings["MaxRetentionSec"], "7day")

    def test_listeners(self):
        listeners = hs.parse_listeners(SS)
        dns = [item for item in listeners if item["process"] == "iroh-dns-server" and item["port"] == 5300]
        self.assertEqual({item["proto"] for item in dns}, {"tcp", "udp"})
        self.assertTrue(all(hs.is_loopback(item["addr"]) for item in dns))
        resolved = next(item for item in listeners if item["process"] == "systemd-resolve")
        self.assertEqual(resolved["addr"], "127.0.0.53")
        self.assertFalse(hs.is_loopback("::"))
        self.assertFalse(hs.is_loopback("*"))
        self.assertTrue(hs.is_loopback("::1"))

    def test_nft_networks_handles_ranges_and_single_addresses(self):
        table = {"nftables": [{"set": {"name": "allow4", "elem": [
            "198.51.100.7", {"range": ["203.0.113.0", "203.0.113.255"]}, {"prefix": {"addr": "10.0.0.0", "len": 8}}]}}]}
        networks = {str(item) for item in hs.nft_networks(table)["allow4"]}
        self.assertEqual(networks, {"198.51.100.7/32", "203.0.113.0/24", "10.0.0.0/8"})

    def test_nft_drops_ignores_conditional_rules(self):
        self.assertEqual(hs.nft_drops(NFT_JSON), {("tcp", 443), ("tcp", 8443), ("udp", 7842)})


class AuditTests(unittest.TestCase):
    def assert_fails(self, facts, expected, check_id, contains=None):
        result = verdicts(facts, expected)
        self.assertFalse(result[check_id]["ok"], result[check_id])
        if contains:
            self.assertIn(contains, result[check_id]["detail"])
        return result

    def test_compliant_host_passes_every_check(self):
        for mode in ("manual", "letsencrypt"):
            facts, expected = good(mode)
            results = hs.evaluate(facts, expected)
            failed = [item for item in results if not item["ok"]]
            self.assertEqual(failed, [], mode)
            self.assertEqual({item["rule"] for item in results} - {1, 2, 3, 4, 6}, set())
            for item in results:
                self.assertEqual(set(item), {"id", "rule", "ok", "detail"})

    def test_trace_and_debug_logging_fail(self):
        for value in ("trace", "debug", "iroh_relay=trace,info", "info,hyper=DEBUG"):
            facts, expected = good()
            facts["show.hydra-relay"] = f"Environment=RUST_LOG={value}\nMainPID=10"
            self.assert_fails(facts, expected, "log-level", value)
        facts, expected = good()
        facts["procenv.hydra-dns"] = "RUST_LOG=trace"  # set outside the unit file
        self.assert_fails(facts, expected, "log-level")
        facts, expected = good()
        facts["unit_text"] = '[Service]\nEnvironment="RUST_LOG=debug"\n'
        self.assert_fails(facts, expected, "log-level")

    def test_missing_rust_log_fails(self):
        facts, expected = good()
        for key in list(facts):
            if key.startswith(("show.", "procenv.")):
                facts[key] = ""
        facts["unit_text"] = ""
        self.assert_fails(facts, expected, "log-level")

    def test_mainline_enabled_fails(self):
        facts, expected = good()
        facts["dns_config"] = facts["dns_config"].replace("enabled = false", "enabled = true")
        self.assert_fails(facts, expected, "mainline-disabled", "true")
        facts["dns_config"] = facts["dns_config"].replace("[mainline]\nenabled = true", "")
        self.assert_fails(facts, expected, "mainline-disabled", "explicitly")

    def test_retention_30_days_fails(self):
        facts, expected = good()
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=30day\nMaxFileSec=1day\n"
        self.assert_fails(facts, expected, "journald-retention", "6 days")

    def test_retention_7_days_fails_now(self):
        facts, expected = good()
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=7day\nMaxFileSec=1day\n"
        self.assert_fails(facts, expected, "journald-retention", "6 days")

    def test_file_span_2_days_fails(self):
        facts, expected = good()
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=6day\nMaxFileSec=2day\n"
        self.assert_fails(facts, expected, "journald-retention", "1 day")

    def test_vacuum_timer_must_be_enabled_and_active(self):
        for key, value in (("timer_enabled", "disabled"), ("timer_active", "inactive"), ("timer_enabled", "missing")):
            facts, expected = good()
            facts[key] = value
            self.assert_fails(facts, expected, "journal-vacuum-timer", value)

    def test_retention_unset_or_monthly_rotation_fails(self):
        facts, expected = good()
        facts["journald_ns"] = "[Journal]\nMaxFileSec=1day\n"
        self.assert_fails(facts, expected, "journald-retention", "not set")
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=7day\n"
        self.assert_fails(facts, expected, "journald-retention", "MaxFileSec")
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=7day\nMaxFileSec=1month\n"
        self.assert_fails(facts, expected, "journald-retention", "1 day")

    def test_old_journal_entries_fail(self):
        facts, expected = good()
        facts["journal_oldest"] = f"{NOW - 20 * 86400}.5 host hydra-relay[10]: x"
        self.assert_fails(facts, expected, "journald-retention", "days old")
        facts["journal_oldest"] = f"{NOW - 7 * 86400 - 3600}.5 host hydra-relay[10]: x"  # 7 days and 1 hour
        self.assert_fails(facts, expected, "journald-retention", "days old")
        facts["journal_oldest"] = f"{NOW - 7 * 86400 + 3600}.5 host hydra-relay[10]: x"
        self.assertTrue(verdicts(facts, expected)["journald-retention"]["ok"])

    def test_packaged_syslog_dropin_overriding_ours_fails(self):
        facts, expected = good()
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=6day\nMaxFileSec=1day\nForwardToSyslog=no\n[Journal]\nForwardToSyslog=yes\n"
        self.assert_fails(facts, expected, "journald-no-syslog-forward", "yes")

    def test_our_dropin_last_passes(self):
        facts, expected = good()
        facts["journald_ns"] = ("[Journal]\nForwardToSyslog=yes\n"
                             "[Journal]\nMaxRetentionSec=6day\nMaxFileSec=1day\nForwardToSyslog=no\n")
        self.assertTrue(verdicts(facts, expected)["journald-no-syslog-forward"]["ok"])

    def test_namespace_config_replaces_host_wide_dropin(self):
        path = hs.REMOTE_FILES["journald-hydra-services.conf"][0]
        self.assertEqual(path, "/etc/systemd/journald@hydra-services.conf")
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertIn("/etc/systemd/journald.conf.d/zz-hydra-services.conf", script)
        self.assertIn("/etc/systemd/journald.conf.d/hydra-services.conf", script)
        # Restart journald only when a stale file was removed.
        self.assertLess(script.index('if [ "$removed" = 1 ]; then'), script.index("systemctl restart systemd-journald"))
        self.assertIn("rmdir --ignore-fail-on-non-empty /etc/systemd/journald.conf.d", script)
        self.assertEqual(script.count("systemctl restart systemd-journald"), 1)

    def test_syslog_forwarding_fails(self):
        facts, expected = good()
        facts["journald_ns"] += "ForwardToSyslog=yes\n"
        self.assert_fails(facts, expected, "journald-no-syslog-forward")

    def test_rsyslog_cases(self):
        facts, expected = good()
        facts.update(rsyslog_pkg="install ok installed", rsyslog_active="active", rsyslog_enabled="enabled")
        self.assert_fails(facts, expected, "rsyslog-no-disk-logs")
        facts["rsyslog_conf"] = "if $programname startswith 'hydra-' then stop\n"
        self.assertTrue(verdicts(facts, expected)["rsyslog-no-disk-logs"]["ok"])
        facts.update(rsyslog_conf="cat: missing", rsyslog_active="inactive", rsyslog_enabled="disabled")
        self.assertTrue(verdicts(facts, expected)["rsyslog-no-disk-logs"]["ok"])

    def test_service_logs_in_var_log_fail(self):
        facts, expected = good()
        facts["varlog"] = "/var/log/syslog"
        self.assert_fails(facts, expected, "no-service-names-in-var-log", "/var/log/syslog")

    def test_dns_bound_to_any_address_fails(self):
        facts, expected = good()
        facts["ss"] = SS.replace("127.0.0.1:5300", "0.0.0.0:5300")
        self.assert_fails(facts, expected, "dns-loopback-only", "not on loopback")
        self.assert_fails(facts, expected, "public-listeners-expected", "5300")
        facts, expected = good()
        facts["dns_config"] = facts["dns_config"].replace('bind_addr = "127.0.0.1"', 'bind_addr = "0.0.0.0"')
        self.assert_fails(facts, expected, "dns-loopback-only", "bind_addr")

    def test_dns_listener_missing_fails(self):
        facts, expected = good()
        facts["ss"] = "\n".join(line for line in SS.splitlines() if "5300" not in line)
        self.assert_fails(facts, expected, "dns-loopback-only", "no running")

    def test_metrics_on_public_address_fails(self):
        facts, expected = good()
        facts["ss"] = SS + '\ntcp LISTEN 0 1024 0.0.0.0:9090 0.0.0.0:* users:(("iroh-relay",pid=10,fd=9))'
        self.assert_fails(facts, expected, "metrics-loopback-or-off", "9090")
        self.assert_fails(facts, expected, "public-listeners-expected")
        facts, expected = good()
        # Metrics default to the http_bind_addr host (main.rs metrics_bind_addr), which is loopback here.
        facts["relay_config"] = facts["relay_config"].replace("enable_metrics = false", "enable_metrics = true")
        self.assertTrue(verdicts(facts, expected)["metrics-loopback-or-off"]["ok"])
        facts["relay_config"] = facts["relay_config"].replace('"127.0.0.1:8080"', '"[::]:80"')
        self.assert_fails(facts, expected, "metrics-loopback-or-off", "relay metrics")
        facts, expected = good()
        facts["relay_config"] = facts["relay_config"].replace(
            "enable_metrics = false", 'enable_metrics = true\nmetrics_bind_addr = "127.0.0.1:9090"')
        self.assertTrue(verdicts(facts, expected)["metrics-loopback-or-off"]["ok"])
        facts, expected = good()
        facts["dns_config"] = facts["dns_config"].replace("disabled = true", "disabled = false\nbind_addr = \"0.0.0.0:9117\"")
        self.assert_fails(facts, expected, "metrics-loopback-or-off", "dns-server metrics")

    def test_relay_access_mismatches_fail(self):
        facts, expected = good()
        facts["relay_config"] = facts["relay_config"].replace(f'"{KEY2}"', f'"{"1" * 64}"')
        self.assert_fails(facts, expected, "relay-access", "differs")
        facts, expected = good()
        facts["relay_config"] = facts["relay_config"].replace(f', "{KEY2}"', "")
        self.assert_fails(facts, expected, "relay-access", "missing 1")
        facts, expected = good()
        facts["relay_config"] = re.sub(r"access\.allowlist = \[.*\]", 'access = "everyone"', facts["relay_config"])
        self.assert_fails(facts, expected, "relay-access", "requires an endpoint allowlist")
        facts, expected = good()
        facts["relay_config"] = re.sub(r"access\.allowlist = \[.*\]\n", "", facts["relay_config"])  # default is everyone
        self.assert_fails(facts, expected, "relay-access", "requires an endpoint allowlist")
        facts, expected = good()
        facts["relay_config"] = facts["relay_config"].replace("[tls]", 'access.shared_token = ["x"]\n\n[tls]')
        self.assert_fails(facts, expected, "relay-access", "unsupported")
        facts, expected = good()
        expected["manifest"] = dict(expected["manifest"], relay_access={"mode": "everyone", "endpoints": []})
        self.assert_fails(facts, expected, "relay-access", "manifest says open")
        facts, expected = good()
        expected["manifest"] = {k: v for k, v in expected["manifest"].items() if k != "relay_access"}
        self.assert_fails(facts, expected, "relay-access", "no relay_access")

    def test_relay_open_access_passes_when_manifest_says_so(self):
        files, manifest = render(relay_allow=(), relay_open=True)
        facts, expected = good()
        facts["relay_config"] = text(files, "iroh-relay.toml")
        expected["manifest"] = manifest
        self.assertTrue(verdicts(facts, expected)["relay-access"]["ok"])

    def test_extra_public_listener_fails(self):
        facts, expected = good()
        facts["ss"] = SS + '\ntcp LISTEN 0 1024 [::]:80 [::]:* users:(("iroh-relay",pid=10,fd=9))'
        self.assert_fails(facts, expected, "public-listeners-expected", "80")

    def test_missing_allowlist_fails(self):
        facts, expected = good()
        facts["nft"] = "Error: No such file or directory\nlist table inet hydra_services"
        self.assert_fails(facts, expected, "firewall-active")
        self.assert_fails(facts, expected, "firewall-allowlist-matches-manifest")

    def test_allowlist_mismatch_fails(self):
        facts, expected = good()
        table = copy.deepcopy(NFT_JSON)
        table["nftables"][1]["set"]["elem"] = [{"prefix": {"addr": "0.0.0.0", "len": 0}}]
        facts["nft"] = json.dumps(table)
        self.assert_fails(facts, expected, "firewall-allowlist-matches-manifest", "extra")

    def test_allowlist_empty_set_fails(self):
        facts, expected = good()
        table = copy.deepcopy(NFT_JSON)
        del table["nftables"][1]["set"]["elem"]
        facts["nft"] = json.dumps(table)
        self.assert_fails(facts, expected, "firewall-allowlist-matches-manifest", "missing")

    def test_allow_any_manifest_matches_open_sets(self):
        facts, expected = good()
        expected["manifest"] = dict(expected["manifest"], allow_any=True, allow=[])
        table = copy.deepcopy(NFT_JSON)
        table["nftables"][1]["set"]["elem"] = [{"prefix": {"addr": "0.0.0.0", "len": 0}}]
        table["nftables"].insert(2, {"set": {"name": "allow6", "elem": [{"prefix": {"addr": "::", "len": 0}}]}})
        facts["nft"] = json.dumps(table)
        self.assertTrue(verdicts(facts, expected)["firewall-allowlist-matches-manifest"]["ok"])

    def test_missing_drop_rule_fails(self):
        facts, expected = good()
        table = copy.deepcopy(NFT_JSON)
        table["nftables"] = [item for item in table["nftables"]
                             if not ("rule" in item and item["rule"]["expr"][-1] == {"drop": None}
                                     and item["rule"]["expr"][0]["match"]["right"] == 7842)]
        facts["nft"] = json.dumps(table)
        self.assert_fails(facts, expected, "firewall-active", "udp/7842")

    def test_firewall_not_persistent_fails(self):
        facts, expected = good()
        facts["nft_unit_enabled"] = "disabled"
        self.assert_fails(facts, expected, "firewall-active", "hydra-nftables.service")

    def test_hydra_nftables_inactive_fails(self):
        facts, expected = good()
        facts["nft_unit_active"] = "inactive"
        self.assert_fails(facts, expected, "firewall-active", "hydra-nftables.service")

    def test_services_inactive_fail(self):
        facts, expected = good()
        facts["active.hydra-dns"] = "failed"
        self.assert_fails(facts, expected, "services-active", "hydra-dns is failed")

    def test_binary_hash_mismatch_fails(self):
        facts, expected = good()
        facts["hashes"] = facts["hashes"].replace(RELAY_SHA, "c" * 64)
        self.assert_fails(facts, expected, "binaries-match", "iroh-relay")
        facts, expected = good()
        expected["dist"] = None  # fall back to the installed dist manifest
        self.assertTrue(verdicts(facts, expected)["binaries-match"]["ok"])
        facts["hashes"] = facts["hashes"].replace(DNS_SHA, "d" * 64)
        self.assert_fails(facts, expected, "binaries-match")

    def test_config_drift_fails(self):
        facts, expected = good()
        path = hs.REMOTE_FILES["iroh-dns-server.toml"][0]
        facts["hashes"] = re.sub(r"[0-9a-f]{64}  " + re.escape(path), "e" * 64 + "  " + path, facts["hashes"])
        self.assert_fails(facts, expected, "configs-match-bundle", "iroh-dns-server.toml")

    def test_certificate_expiry(self):
        facts, expected = good()
        facts["tls.443"] = tls_fact(5)
        result = verdicts(facts, expected)["https-cert"]
        self.assertTrue(result["ok"])
        self.assertIn("warning", result["detail"])
        facts["tls.8443"] = tls_fact(-2)
        self.assert_fails(facts, expected, "https-cert", "expired")
        facts, expected = good()
        facts["tls.8443"] = "connect:errno=111"
        self.assert_fails(facts, expected, "https-cert", "no certificate")

    def test_certificate_must_name_the_host(self):
        facts, expected = good()
        facts["tls.443"] = tls_fact(60, "198.51.100.1")
        self.assert_fails(facts, expected, "https-cert", "do not include")

    def test_key_permissions(self):
        facts, expected = good()
        facts["perms"] = facts["perms"].replace("640 root:hydra-services", "644 root:root")
        self.assert_fails(facts, expected, "key-permissions", "644")

    def test_no_manifest_fails_without_crashing(self):
        facts, expected = good()
        expected["manifest"] = None
        result = verdicts(facts, expected)
        self.assertFalse(result["manifest-installed"]["ok"])
        self.assertFalse(result["configs-match-bundle"]["ok"])

    def test_malformed_facts_fail_instead_of_crashing(self):
        facts, expected = good()
        facts["ss"] = None
        facts["journald_ns"] = "[Journal]\nMaxRetentionSec=banana\n"
        facts["nft"] = "{not json"
        results = verdicts(facts, expected)
        for check_id in ("dns-loopback-only", "journald-retention", "firewall-active"):
            self.assertFalse(results[check_id]["ok"], check_id)
            self.assertIn("Could not evaluate", results[check_id]["detail"])

    def test_report_exit_status_logic(self):
        facts, expected = good()
        self.assertTrue(all(item["ok"] for item in hs.evaluate(facts, expected)))
        facts["active.hydra-relay"] = "inactive"
        self.assertFalse(all(item["ok"] for item in hs.evaluate(facts, expected)))


class Ec2ServicePortTests(unittest.TestCase):
    def host(self, settings):
        host = ec2.TestHost("us-west-2", "t", settings)

        def aws(service, operation, *args, **kwargs):
            return {"Subnets": [{"SubnetId": "subnet-1", "VpcId": "vpc-1", "State": "available"}]}
        host.aws = aws
        return host

    def base(self, **extra):
        settings = {"HYDRA_EC2_KEY_NAME": "k", "HYDRA_EC2_SSH_CIDR": "198.51.100.9/32"}
        settings.update(extra)
        return settings

    def setUp(self):
        import os
        self.saved = os.environ.pop("HYDRA_EC2_SERVICE_PORTS", None)

    def tearDown(self):
        import os
        if self.saved is not None:
            os.environ["HYDRA_EC2_SERVICE_PORTS"] = self.saved

    def test_default_is_closed(self):
        self.assertEqual(self.host(self.base()).launch_parameters()["ServicePorts"], "closed")

    def test_open_and_invalid(self):
        self.assertEqual(self.host(self.base(HYDRA_EC2_SERVICE_PORTS="open")).launch_parameters()["ServicePorts"], "open")
        with self.assertRaises(ec2.WorkflowError):
            self.host(self.base(HYDRA_EC2_SERVICE_PORTS="yes")).launch_parameters()

    def test_template_defaults_to_ssh_only(self):
        template = json.loads((hs.ROOT / "infra" / "ec2" / "test-host.json").read_text())
        self.assertEqual(template["Parameters"]["ServicePorts"]["Default"], "closed")
        self.assertEqual(template["Parameters"]["ServicePorts"]["AllowedValues"], ["closed", "open"])
        ports = {}
        for name, resource in template["Resources"].items():
            properties = resource["Properties"]
            if resource.get("Condition") == "OpenServicePorts":
                self.assertEqual(properties["CidrIp"], "0.0.0.0/0")
                ports[name] = (properties["IpProtocol"], properties["FromPort"], properties["ToPort"])
        self.assertEqual(sorted(ports.values()), [("tcp", 443, 443), ("tcp", 8443, 8443), ("udp", 7842, 7842)])
        group = template["Resources"]["TestHostSecurityGroup"]["Properties"]["SecurityGroupIngress"]
        self.assertEqual([rule["FromPort"] for rule in group], [22])


# ---------------------------------------------------------------------------
# Shared host, ufw, namespace, ssh target, sudo password

SHARED_SS = SS + "\n" + "\n".join([
    'tcp LISTEN 0 244 0.0.0.0:5432 0.0.0.0:* users:(("postgres",pid=900,fd=6))',
    'tcp LISTEN 0 32 0.0.0.0:21 0.0.0.0:* users:(("vsftpd",pid=901,fd=3))',
    'tcp LISTEN 0 50 0.0.0.0:445 0.0.0.0:* users:(("smbd",pid=902,fd=30))',
    'tcp LISTEN 0 4096 *:9000 *:* users:(("minio",pid=903,fd=7))',
    'tcp LISTEN 0 4096 *:9090 *:* users:(("minio",pid=903,fd=8))',
    'tcp LISTEN 0 5 127.0.0.1:631 0.0.0.0:* users:(("cupsd",pid=904,fd=7))',
    'udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:(("avahi-daemon",pid=905,fd=12))',
    'udp UNCONN 0 0 0.0.0.0:5300 0.0.0.0:* users:(("dnsmasq",pid=906,fd=4))',
    'tcp LISTEN 0 128 100.64.0.7:41641 0.0.0.0:* users:(("tailscaled",pid=907,fd=9))',
    'tcp LISTEN 0 1024 0.0.0.0:7777 0.0.0.0:* users:(("iroh-relay",pid=4242,fd=5))',  # same name, not our PID
])

UFW_NUMBERED = """Status: active

     To                         Action      From
     --                         ------      ----
[ 1] 22/tcp                     ALLOW IN    Anywhere
[ 2] 445/tcp                    ALLOW IN    192.168.1.0/24
[ 3] 443/tcp                    ALLOW IN    Anywhere                   # hydra-services
[ 4] 8443/tcp                   ALLOW IN    Anywhere                   # hydra-services
[ 5] 3000/tcp                   ALLOW IN    Anywhere                   # my other app
[ 6] 22/tcp (v6)                ALLOW IN    Anywhere (v6)
[ 7] 443/tcp (v6)               ALLOW IN    Anywhere (v6)              # hydra-services
[ 8] 8443/tcp (v6)              ALLOW IN    Anywhere (v6)              # hydra-services
[ 9] 443/tcp                    ALLOW IN    Anywhere                   # hydra-services-old
"""
UFW_VERBOSE = """Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
New profiles: skip

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW IN    Anywhere
"""


def good_ufw(quic=False, allow_any=True, allow=()):
    files, manifest = render(allow=allow, allow_any=allow_any, firewall="ufw", quic=quic,
                             relay_allow=(KEY1,))
    facts, expected = good()
    facts["relay_config"] = text(files, "iroh-relay.toml")
    facts["hashes"] = "\n".join(
        [f"{RELAY_SHA}  {hs.BIN_DIR}/iroh-relay", f"{DNS_SHA}  {hs.BIN_DIR}/iroh-dns-server"]
        + [f"{info['sha256']}  {hs.REMOTE_FILES[name][0]}" for name, info in manifest["files"].items()
           if name != "manifest.json" and name not in hs.OPTIONAL_REMOTE])
    for key in ("nft", "nft_unit_enabled", "nft_unit_active"):
        facts.pop(key)
    sources = ["Anywhere"] if allow_any else list(allow)
    lines, number = ["Status: active", ""], 0
    for proto, port in hs.public_ports(quic):
        for source in sources:
            number += 1
            lines.append(f"[{number:2}] {port}/{proto}  ALLOW IN  {source}  # hydra-services")
    facts["ufw_numbered"] = "\n".join(lines + ['[ 9] 22/tcp ALLOW IN Anywhere'])
    facts["ufw_verbose"] = UFW_VERBOSE
    ss = [line for line in SHARED_SS.splitlines() if "7842" not in line] if not quic else SHARED_SS.splitlines()
    facts["ss"] = "\n".join(ss)
    return facts, dict(expected, manifest=manifest)


class SharedHostTests(unittest.TestCase):
    def test_other_services_listeners_are_ignored(self):
        facts, expected = good()
        facts["ss"] = SHARED_SS
        results = verdicts(facts, expected)
        for check_id in ("public-listeners-expected", "metrics-loopback-or-off", "dns-loopback-only"):
            self.assertTrue(results[check_id]["ok"], results[check_id])

    def test_our_own_extra_listener_still_fails_on_a_shared_host(self):
        facts, expected = good()
        facts["ss"] = SHARED_SS + '\ntcp LISTEN 0 1 0.0.0.0:9090 0.0.0.0:* users:(("iroh-relay",pid=10,fd=9))'
        for check_id in ("public-listeners-expected", "metrics-loopback-or-off"):
            self.assertFalse(verdicts(facts, expected)[check_id]["ok"])

    def test_stopped_service_has_no_listeners(self):
        facts, expected = good()
        facts["show.hydra-dns"] = "MainPID=0"
        facts["ss"] = SHARED_SS
        self.assertFalse(verdicts(facts, expected)["dns-loopback-only"]["ok"])
        self.assertFalse(verdicts(facts, expected)["public-listeners-expected"]["ok"])


class VarLogTests(unittest.TestCase):
    def test_pattern_ignores_lifecycle_lines_and_matches_service_output(self):
        pattern = re.compile(hs.VARLOG_PATTERN)
        for line in ("Dec 12 systemd[1]: Started hydra-relay.service - Hydra iroh-relay.",
                     "systemd[1]: hydra-dns.service: Deactivated successfully.",
                     "systemd[1]: Stopping hydra-dns.service - Hydra iroh-dns-server (operator policy deployment)..."):
            self.assertIsNone(pattern.search(line), line)
        for line in ("Dec 12 host hydra-relay[123]: INFO serving", "hydra-dns[9]: pkarr upsert",
                     "INFO iroh_relay::server: serving", "iroh_dns_server::http: x"):
            self.assertIsNotNone(pattern.search(line), line)

    def test_collector_grep_finds_only_service_output_files(self):
        if not shutil.which("grep"):
            self.skipTest("grep is not available")
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "syslog").write_text("systemd[1]: Started hydra-relay.service - Hydra iroh-relay.\n")
            (tmp / "leaky").write_text("host hydra-relay[77]: connection from x\n")
            found = subprocess.run(["grep", "-rlIE", hs.VARLOG_PATTERN, str(tmp)], capture_output=True, text=True).stdout
            self.assertEqual([Path(line).name for line in found.split()], ["leaky"])

    def test_audit_fails_when_service_output_is_on_disk(self):
        facts, expected = good()
        facts["varlog"] = "/var/log/syslog"
        self.assertFalse(verdicts(facts, expected)["no-service-names-in-var-log"]["ok"])


class NamespaceTests(unittest.TestCase):
    def test_units_use_the_namespace(self):
        files, _ = render()
        for name in ("hydra-relay.service", "hydra-dns.service"):
            self.assertIn("LogNamespace=hydra-services", text(files, name))
        self.assertNotIn("LogNamespace", text(files, "hydra-journal-vacuum.service"))

    def test_namespace_config_content(self):
        files, _ = render()
        settings = hs.parse_journald(text(files, "journald-hydra-services.conf"))
        self.assertEqual(settings, {"Storage": "persistent", "MaxRetentionSec": "6day", "MaxFileSec": "1day",
                                    "ForwardToSyslog": "no"})

    def test_install_checks_systemd_version_before_changes(self):
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertIn("is too old. LogNamespace needs systemd 245 or later.", script)
        self.assertLess(script.index("LogNamespace needs"), script.index("apt-get"))
        self.assertLess(script.index("LogNamespace needs"), script.index("install -d -m 0755"))

    def test_install_version_snippet_rejects_244_and_accepts_245(self):
        if not shutil.which("bash"):
            self.skipTest("bash is not available")
        _, manifest = render()
        lines = hs.install_script(manifest, DIST, "arm64").splitlines()
        start = next(i for i, line in enumerate(lines) if line.startswith("sysd="))
        snippet = "\n".join(lines[start:start + 2])
        for version, code in ((244, 1), (245, 0), (249, 0), (255, 0)):
            fake = f"systemctl() {{ echo 'systemd {version} (x)'; }}\n"
            result = subprocess.run(["bash", "-c", fake + snippet], capture_output=True, text=True)
            self.assertEqual(result.returncode, code, (version, result.stderr))

    def test_collector_reads_the_namespace(self):
        script = hs.collect_script("203.0.113.10")
        self.assertIn("systemd-analyze cat-config systemd/journald@hydra-services.conf", script)
        self.assertIn("journalctl --namespace=hydra-services -u hydra-relay.service", script)
        self.assertIn("systemctl show hydra-relay.service -p LogNamespace", script)
        self.assertNotIn("systemd/journald.conf ", script)

    def test_audit_namespace_failures(self):
        facts, expected = good()
        facts["logns.hydra-dns"] = "LogNamespace="
        self.assertFalse(verdicts(facts, expected)["journal-namespace"]["ok"])
        facts, expected = good()
        facts["systemd_version"] = "systemd 244 (244.3)"
        result = verdicts(facts, expected)["journal-namespace"]
        self.assertFalse(result["ok"])
        self.assertIn("older than 245", result["detail"])
        facts, expected = good()
        facts["stale_journald"] = "/etc/systemd/journald.conf.d/zz-hydra-services.conf"
        self.assertFalse(verdicts(facts, expected)["host-journald-untouched"]["ok"])

    def test_stale_cleanup_is_part_of_the_script_and_never_touches_other_files(self):
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertNotRegex(script, r"rm -rf? /etc/systemd/journald")
        self.assertNotIn("journald.conf.d/*", script)


class UfwTests(unittest.TestCase):
    def test_render_ufw_has_no_nftables_file(self):
        files, manifest = render(firewall="ufw", allow=(), allow_any=True)
        self.assertNotIn("nftables.conf", files)
        self.assertNotIn("nftables.conf", manifest["files"])
        self.assertEqual(manifest["firewall"], "ufw")
        self.assertEqual(render()[1]["firewall"], "nftables")
        with self.assertRaises(hs.WorkflowError):
            render(firewall="iptables")

    def test_install_script_adds_rules_with_comment(self):
        _, manifest = render(firewall="ufw", allow=("198.51.100.0/24", "2001:db8::/32"), allow_any=False)
        script = hs.install_script(manifest, DIST, "arm64")
        if shutil.which("bash"):
            self.assertEqual(subprocess.run(["bash", "-n"], input=script.encode(), capture_output=True).returncode, 0)
        for port, proto in ((443, "tcp"), (8443, "tcp"), (7842, "udp")):
            for cidr in ("198.51.100.0/24", "2001:db8::/32"):
                self.assertIn(f"ufw allow proto {proto} from {cidr} to any port {port} comment hydra-services", script)

    def test_install_script_allow_any_rules(self):
        _, manifest = render(firewall="ufw", allow=(), allow_any=True, quic=False)
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertIn("ufw allow 443/tcp comment hydra-services", script)
        self.assertIn("ufw allow 8443/tcp comment hydra-services", script)
        self.assertNotIn("7842", script)

    def test_install_never_enables_disables_or_resets_ufw(self):
        _, manifest = render(firewall="ufw")
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertNotRegex(script, r"ufw\s+(--force\s+)?(enable|disable|reset|default|reload)")
        self.assertIn("This installer never enables ufw", script)
        self.assertNotIn("nft -f", script)
        self.assertNotIn("systemctl enable nftables", script)
        self.assertNotIn("nftables openssl", script)  # no nftables package install

    def test_install_refuses_when_ufw_is_inactive(self):
        _, manifest = render(firewall="ufw")
        script = hs.install_script(manifest, DIST, "arm64")
        check = script.index("ufw status | grep -qx 'Status: active'")
        self.assertLess(check, script.index("apt-get"))
        self.assertLess(check, script.index("install -d -m 0755"))

    def test_delete_precedes_add_and_removes_leftover_nft_only_if_table_exists(self):
        _, manifest = render(firewall="ufw")
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertLess(script.index("ufw --force delete"), script.index("ufw allow"))
        self.assertIn("nft list table inet hydra_services >/dev/null 2>&1; then", script)
        self.assertIn("nft delete table inet hydra_services", script)
        self.assertNotIn("nft flush", script)

    def test_delete_selection_is_highest_first_and_ours_only(self):
        if not shutil.which("sed"):
            self.skipTest("sed is not available")
        pipeline = f"sed -n {shlex_quote(hs.UFW_NUMBER_SED)} | sort -rn"
        out = subprocess.run(["sh", "-c", pipeline], input=UFW_NUMBERED, capture_output=True, text=True).stdout
        self.assertEqual(out.split(), ["8", "7", "4", "3"])  # not 1, 2, 5, 6, or the "-old" comment in 9

    def test_nftables_install_removes_our_ufw_rules_only(self):
        _, manifest = render()
        script = hs.install_script(manifest, DIST, "arm64")
        self.assertIn("ufw --force delete", script)
        self.assertNotIn("ufw allow", script)
        self.assertIn("command -v ufw", script)

    def test_parse_ufw_rules_ignores_other_rules(self):
        rules = hs.parse_ufw_rules(UFW_NUMBERED)
        self.assertEqual(rules, {("tcp", 443, "any4"), ("tcp", 8443, "any4"), ("tcp", 443, "any6"), ("tcp", 8443, "any6")})

    def test_audit_passes_for_ufw_allow_any_without_quic(self):
        facts, expected = good_ufw()
        results = hs.evaluate(facts, expected)
        failed = [item for item in results if not item["ok"]]
        self.assertEqual(failed, [])

    def test_audit_passes_for_ufw_with_cidrs_and_quic(self):
        facts, expected = good_ufw(quic=True, allow_any=False, allow=("198.51.100.0/24", "203.0.113.5/32"))
        facts["ufw_numbered"] = facts["ufw_numbered"].replace("203.0.113.5/32", "203.0.113.5")  # ufw drops /32
        failed = [item for item in hs.evaluate(facts, expected) if not item["ok"]]
        self.assertEqual(failed, [])

    def test_audit_ufw_failures(self):
        def check(mutate, check_id, contains=None):
            facts, expected = good_ufw()
            mutate(facts)
            result = verdicts(facts, expected)[check_id]
            self.assertFalse(result["ok"], result)
            if contains:
                self.assertIn(contains, result["detail"])
        check(lambda f: f.update(ufw_verbose=f["ufw_verbose"].replace("Status: active", "Status: inactive")),
              "firewall-active", "not active")
        check(lambda f: f.update(ufw_verbose=f["ufw_verbose"].replace("deny (incoming)", "allow (incoming)")),
              "firewall-active", "allow")
        check(lambda f: f.update(ufw_numbered=f["ufw_numbered"] + "\n[10] 7842/udp ALLOW IN Anywhere # hydra-services"),
              "firewall-allowlist-matches-manifest", "udp/7842")
        check(lambda f: f.update(ufw_numbered=f["ufw_numbered"].replace("8443/tcp", "9999/tcp")),
              "firewall-allowlist-matches-manifest", "missing")
        check(lambda f: f.update(ufw_numbered=f["ufw_numbered"] + "\n[11] 443/tcp ALLOW IN 10.0.0.0/8 # hydra-services"),
              "firewall-allowlist-matches-manifest", "10.0.0.0/8")

    def test_unrelated_ufw_rules_do_not_affect_the_audit(self):
        facts, expected = good_ufw()
        facts["ufw_numbered"] += "\n[12] 5432/tcp ALLOW IN 10.0.0.0/8\n[13] 9000/tcp ALLOW IN Anywhere # minio"
        self.assertTrue(verdicts(facts, expected)["firewall-allowlist-matches-manifest"]["ok"])

    def test_collector_gathers_ufw_facts_for_ufw_manifests(self):
        script = hs.collect_script("203.0.113.10", "ufw")
        self.assertIn("ufw status numbered", script)
        self.assertIn("ufw status verbose", script)
        self.assertNotIn("nft -j list", script)
        self.assertIn("nft -j list", hs.collect_script("203.0.113.10", "nftables"))


def shlex_quote(value):
    import shlex
    return shlex.quote(value)


class QuicTests(unittest.TestCase):
    def test_render_without_quic(self):
        files, manifest = render(quic=False)
        config = hs.parse_toml(text(files, "iroh-relay.toml"))
        self.assertIs(config["enable_quic_addr_discovery"], False)
        self.assertNotIn("quic_bind_addr", config["tls"])
        self.assertNotIn("7842", text(files, "nftables.conf"))
        self.assertIs(manifest["quic_addr_discovery"], False)
        self.assertIsNone(manifest["ports"]["relay_quic_udp"])

    def test_render_with_quic_is_unchanged(self):
        files, manifest = render()
        self.assertIs(hs.parse_toml(text(files, "iroh-relay.toml"))["enable_quic_addr_discovery"], True)
        self.assertIn("udp dport 7842 drop", text(files, "nftables.conf"))
        self.assertIs(manifest["quic_addr_discovery"], True)

    def test_audit_follows_the_manifest(self):
        files, manifest = render(quic=False)
        facts, expected = good()
        facts["relay_config"] = text(files, "iroh-relay.toml")
        expected["manifest"] = manifest
        table = copy.deepcopy(NFT_JSON)
        table["nftables"] = [i for i in table["nftables"] if not ("rule" in i and i["rule"]["expr"][0]["match"]["right"] == 7842)]
        facts["nft"] = json.dumps(table)
        facts["ss"] = "\n".join(line for line in SS.splitlines() if "7842" not in line)
        results = verdicts(facts, expected)
        for check_id in ("public-listeners-expected", "firewall-active", "relay-access"):
            self.assertTrue(results[check_id]["ok"], results[check_id])
        facts["ss"] = SS  # QUIC listening although the manifest turns it off
        self.assertFalse(verdicts(facts, expected)["public-listeners-expected"]["ok"])

    def test_install_script_for_nftables_without_quic_has_no_udp_rule(self):
        _, manifest = render(quic=False)
        self.assertNotIn("7842", hs.install_script(manifest, DIST, "arm64"))


LIVE_FP = "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99"
RENEWAL_CONF = """# renew_before_expiry = 30 days
version = 1.21.0
archive_dir = /etc/letsencrypt/archive/hydra.metastatic.org
cert = /etc/letsencrypt/live/hydra.metastatic.org/cert.pem
[renewalparams]
authenticator = standalone
pref_challs = http-01,
pre_hook = /etc/hydra-services/certbot/pre
post_hook = /etc/hydra-services/certbot/post
renew_hook = /etc/hydra-services/certbot/deploy
http01_port = 80
server = https://acme-v02.api.letsencrypt.org/directory
"""


def good_certbot(firewall="ufw"):
    files, manifest = render(host="hydra.metastatic.org", mode="certbot", firewall=firewall, quic=False,
                             allow=() if firewall == "ufw" else ("198.51.100.0/24",), allow_any=(firewall == "ufw"),
                             relay_allow=(KEY1,))
    if firewall == "ufw":
        facts, expected = good_ufw()
    else:
        facts, expected = good()
        facts["ss"] = "\n".join(line for line in SS.splitlines() if "7842" not in line)
        table = copy.deepcopy(NFT_JSON)
        table["nftables"] = [i for i in table["nftables"] if not ("rule" in i and i["rule"]["expr"][0]["match"]["right"] == 7842)]
        facts["nft"] = json.dumps(table)
    host = "hydra.metastatic.org"
    facts["relay_config"] = text(files, "iroh-relay.toml")
    facts["hashes"] = "\n".join(
        [f"{RELAY_SHA}  {hs.BIN_DIR}/iroh-relay", f"{DNS_SHA}  {hs.BIN_DIR}/iroh-dns-server"]
        + [f"{info['sha256']}  {hs.REMOTE_FILES[name][0]}" for name, info in manifest["files"].items()
           if name != "manifest.json" and name not in hs.OPTIONAL_REMOTE])
    facts["dns_config"] = text(files, "iroh-dns-server.toml")
    for port in (443, 8443):
        facts[f"tls.{port}"] = tls_fact(60, host).replace("IP Address", "DNS") + f"sha256 Fingerprint={LIVE_FP}\n"
    facts.update(certbot_timer_enabled="enabled", certbot_timer_active="active", renewal_conf=RENEWAL_CONF,
                 live_fp=f"sha256 Fingerprint={LIVE_FP}")
    return facts, dict(expected, manifest=manifest)


class CertbotTests(unittest.TestCase):
    def test_render_rejections(self):
        for kwargs in (dict(host="203.0.113.10"), dict(contact="me@example.org"), dict(staging=False, host="localhost")):
            with self.assertRaises(hs.WorkflowError, msg=kwargs):
                render(mode="certbot", **dict({"host": "hydra.metastatic.org"}, **kwargs))
        with self.assertRaises(hs.WorkflowError):  # --cert and --key do not combine with certbot
            hs.render_files("hydra.metastatic.org", "certbot", None, ["198.51.100.0/24"], False, CERT, KEY,
                            [KEY1], False)
        with self.assertRaises(hs.WorkflowError):  # --staging is certbot only
            render(mode="manual", staging=True)

    def test_render_command_rejects_cert_and_key(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = SimpleNamespace(host="hydra.metastatic.org", out=str(Path(tmp) / "o"), cert_mode="certbot", cert="c",
                                   key=None, allow=["198.51.100.0/24"], allow_any=False, contact=None,
                                   relay_allow_endpoint=[KEY1], relay_open_access=False, firewall="nftables",
                                   no_quic_addr_discovery=True, staging=False)
            with self.assertRaises(hs.WorkflowError):
                hs.command_render(args)

    def test_configs_use_the_manual_layout_and_no_certificate_is_bundled(self):
        files, manifest = render(host="hydra.metastatic.org", mode="certbot")
        relay = hs.parse_toml(text(files, "iroh-relay.toml"))
        self.assertEqual(relay["tls"]["cert_mode"], "Manual")
        self.assertEqual(relay["tls"]["manual_cert_path"], "/etc/hydra-services/tls/cert.pem")
        self.assertEqual(hs.parse_toml(text(files, "iroh-dns-server.toml"))["https"]["cert_mode"], "manual")
        self.assertEqual(relay["http_bind_addr"], "127.0.0.1:8080")  # nothing listens on port 80
        self.assertNotIn("tls/cert.pem", files)
        self.assertEqual(manifest["secret_files"], [])
        self.assertEqual(sorted(n for n in manifest["files"] if n.startswith("certbot/")),
                         ["certbot/deploy", "certbot/post", "certbot/pre"])
        self.assertTrue(all(manifest["files"][n]["mode"] == "0755" for n in manifest["files"] if n.startswith("certbot/")))

    def test_hooks_ufw(self):
        files, _ = render(host="hydra.metastatic.org", mode="certbot", firewall="ufw", allow=(), allow_any=True)
        pre, post = text(files, "certbot/pre"), text(files, "certbot/post")
        self.assertIn("ufw allow 80/tcp comment hydra-acme", pre)
        self.assertNotIn("ufw allow", post)
        self.assertIn("ufw --force delete", post)
        self.assertIn("# hydra-acme$", post)
        self.assertNotIn("hydra-services", pre + post)  # never touches the allowlist rules

    def test_hooks_nftables(self):
        files, _ = render(host="hydra.metastatic.org", mode="certbot")
        pre, post = text(files, "certbot/pre"), text(files, "certbot/post")
        self.assertIn("nft insert rule inet hydra_services input tcp dport 80 accept", pre)
        self.assertIn("hydra-acme", pre)
        self.assertIn("nft delete rule inet hydra_services input handle", post)
        self.assertNotIn("ufw", pre + post)

    def test_deploy_hook_is_atomic_and_restarts_both_services(self):
        files, _ = render(host="hydra.metastatic.org", mode="certbot")
        deploy = text(files, "certbot/deploy")
        self.assertIn('"$RENEWED_LINEAGE/fullchain.pem"', deploy)
        self.assertIn('"$RENEWED_LINEAGE/privkey.pem"', deploy)
        self.assertIn('chown root:hydra-services "$tmp_key"; chmod 0640 "$tmp_key"', deploy)
        self.assertIn('chmod 0644 "$tmp_cert"', deploy)
        self.assertIn('mktemp "$tls/.cert.XXXXXX"', deploy)  # temp file in the same directory, so mv is atomic
        self.assertLess(deploy.index('mv -f "$tmp_cert"'), deploy.index("systemctl restart"))
        self.assertIn("systemctl restart hydra-relay.service hydra-dns.service", deploy)

    def test_hooks_pass_bash_n_and_sh_n(self):
        for firewall in ("ufw", "nftables"):
            files, _ = render(host="hydra.metastatic.org", mode="certbot", firewall=firewall, allow=(), allow_any=True)
            for name in hs.CERTBOT_HOOKS:
                for shell in ("bash", "sh"):
                    if shutil.which(shell):
                        result = subprocess.run([shell, "-n"], input=files[name][0], capture_output=True)
                        self.assertEqual(result.returncode, 0, (firewall, name, shell, result.stderr))

    def test_deploy_hook_runs_and_installs_files(self):
        if not shutil.which("sh"):
            self.skipTest("sh is not available")
        files, _ = render(host="hydra.metastatic.org", mode="certbot")
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            lineage = tmp / "live"
            lineage.mkdir()
            (lineage / "fullchain.pem").write_text("CHAIN\n")
            (lineage / "privkey.pem").write_text("KEY\n")
            tls = tmp / "tls"
            script = text(files, "certbot/deploy").replace("/etc/hydra-services/tls", str(tls))
            script = script.replace("install -d -m 0750 -o root -g hydra-services", "mkdir -p")
            script = re.sub(r"^chown .*$", "", script, flags=re.M)
            script = script.replace("systemctl restart hydra-relay.service hydra-dns.service", "echo restarted")
            script = re.sub(r"^(chmod 0644 .*|chmod 0640 .*)$", "", script, flags=re.M)
            script = re.sub(r"chown root:root \"\$tmp_cert\"; chmod 0644 \"\$tmp_cert\"", "", script)
            result = subprocess.run(["sh", "-c", script], env={"RENEWED_LINEAGE": str(lineage), "PATH": __import__("os").environ["PATH"]},
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((tls / "cert.pem").read_text(), "CHAIN\n")
            self.assertEqual((tls / "key.pem").read_text(), "KEY\n")
            self.assertEqual([p.name for p in tls.iterdir() if p.name.startswith(".")], [])  # temp files are gone
            self.assertIn("restarted", result.stdout)

    def test_install_script_for_both_backends(self):
        for firewall in ("ufw", "nftables"):
            _, manifest = render(host="hydra.metastatic.org", mode="certbot", firewall=firewall, allow=("198.51.100.0/24",)
                                 if firewall == "nftables" else (), allow_any=(firewall == "ufw"), quic=False)
            script = hs.install_script(manifest, DIST, "amd64")
            if shutil.which("bash"):
                self.assertEqual(subprocess.run(["bash", "-n"], input=script.encode(), capture_output=True).returncode, 0)
            self.assertIn("command -v certbot >/dev/null || { apt-get update -qq; apt-get install -y -qq --no-install-recommends certbot; }", script)
            self.assertNotIn("snap install", script)
            for name in ("pre", "post", "deploy"):
                self.assertIn(f'"$STAGE/bundle/certbot/{name}" /etc/hydra-services/certbot/{name}', script)
            issue = next(line for line in script.splitlines() if line.strip().startswith("certbot certonly"))
            for part in ("--standalone", "--non-interactive", "--agree-tos", "--register-unsafely-without-email",
                         "--preferred-challenges http", "--http-01-port 80", "-d hydra.metastatic.org",
                         "--pre-hook /etc/hydra-services/certbot/pre", "--post-hook /etc/hydra-services/certbot/post",
                         "--deploy-hook /etc/hydra-services/certbot/deploy"):
                self.assertIn(part, issue)
            self.assertNotIn("--test-cert", issue)
            self.assertNotIn("--email", issue)
            self.assertNotRegex(script, r"certbot (install|run|renew|--nginx|--apache)")
            self.assertIn("systemctl enable --now certbot.timer", script)
            # Hooks and the timer come before the first service start, so the certificate exists at start.
            self.assertLess(script.index("certbot certonly"), script.index("systemctl restart hydra-relay.service"))
            self.assertIn("A valid certificate exists. Skipping issuance.", script)
            self.assertIn('RENEWED_LINEAGE="$live" /etc/hydra-services/certbot/deploy', script)
            self.assertNotIn("cert.pem\" /etc/hydra-services/tls/cert.pem", script)  # no bundled certificate

    def test_staging_flag(self):
        files, manifest = render(host="hydra.metastatic.org", mode="certbot", staging=True)
        self.assertTrue(manifest["staging"])
        script = hs.install_script(manifest, DIST, "amd64")
        self.assertIn("--test-cert", next(l for l in script.splitlines() if l.strip().startswith("certbot certonly")))
        self.assertIn("want_staging=1", script)
        self.assertIn("certbot delete --cert-name hydra.metastatic.org", script)

    def test_ufw_install_with_certbot_never_opens_port_80_permanently(self):
        _, manifest = render(host="hydra.metastatic.org", mode="certbot", firewall="ufw", allow=(), allow_any=True)
        script = hs.install_script(manifest, DIST, "amd64")
        self.assertNotIn("ufw allow 80", script)
        self.assertNotIn("hydra-acme", script)

    def test_audit_passes(self):
        for firewall in ("ufw", "nftables"):
            facts, expected = good_certbot(firewall)
            failed = [item for item in hs.evaluate(facts, expected) if not item["ok"]]
            self.assertEqual(failed, [], firewall)
            ids = {item["id"] for item in hs.evaluate(facts, expected)}
            self.assertTrue({"acme-renewal", "acme-port-closed", "https-cert-is-certbot-cert"} <= ids)

    def test_audit_failures(self):
        def check(mutate, check_id, contains, firewall="ufw"):
            facts, expected = good_certbot(firewall)
            mutate(facts)
            result = verdicts(facts, expected)[check_id]
            self.assertFalse(result["ok"], result)
            self.assertIn(contains, result["detail"])
        check(lambda f: f.update(certbot_timer_active="inactive"), "acme-renewal", "certbot.timer is enabled and inactive")
        check(lambda f: f.update(certbot_timer_enabled="disabled"), "acme-renewal", "disabled")
        check(lambda f: f.update(renewal_conf=f["renewal_conf"].replace("post_hook = /etc/hydra-services/certbot/post\n", "")),
              "acme-renewal", "post_hook")
        check(lambda f: f.update(renewal_conf=f["renewal_conf"].replace("renew_hook = /etc/hydra-services/certbot/deploy", "")),
              "acme-renewal", "renew_hook")
        check(lambda f: f.update(renewal_conf=f["renewal_conf"].replace("pre_hook = /etc/hydra-services/certbot/pre", "pre_hook = /tmp/x")),
              "acme-renewal", "pre_hook")
        check(lambda f: f.update(renewal_conf=f["renewal_conf"].replace("authenticator = standalone", "authenticator = webroot")),
              "acme-renewal", "standalone")
        check(lambda f: f.update(ufw_numbered=f["ufw_numbered"] + "\n[20] 80/tcp ALLOW IN Anywhere # hydra-acme"),
              "acme-port-closed", "hydra-acme")
        check(lambda f: f.update(nft=f["nft"].replace('"drop"', '"drop"') + ' comment hydra-acme'),
              "acme-port-closed", "hydra-acme", firewall="nftables")
        check(lambda f: f.update(ss=f["ss"] + '\ntcp LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:(("nginx",pid=77,fd=6))'),
              "acme-port-closed", "nginx")
        check(lambda f: f.update(live_fp="sha256 Fingerprint=" + "11:" * 31 + "11"), "https-cert-is-certbot-cert", "another certificate")
        check(lambda f: f.update(**{"tls.8443": "notAfter=Jan  1 00:00:00 2099 GMT\n"}), "https-cert-is-certbot-cert", "no certificate")
        check(lambda f: f.update(live_fp="Could not open file"), "https-cert-is-certbot-cert", "cannot read")

    def test_collector_for_certbot_reads_renewal_and_fingerprints(self):
        script = hs.collect_script("hydra.metastatic.org", "ufw", "certbot")
        self.assertIn("cat /etc/letsencrypt/renewal/hydra.metastatic.org.conf", script)
        self.assertIn("openssl x509 -in /etc/letsencrypt/live/hydra.metastatic.org/cert.pem -noout -fingerprint -sha256", script)
        self.assertIn("systemctl is-enabled certbot.timer", script)
        self.assertNotIn("certbot.timer", hs.collect_script("hydra.metastatic.org", "ufw", "manual"))
        if shutil.which("bash"):
            self.assertEqual(subprocess.run(["bash", "-n"], input=script.encode(), capture_output=True).returncode, 0)


PASSWORD = "Tr0ub4dor&3-sudo-pw"


def unwrap(command):
    """Return the command that sh runs, without the sh -c wrapper."""
    return shlex.split(command)[2] if command.startswith("sh -c ") else command


class FakeSsh:
    """Replace subprocess.run. Record every call and answer like a host."""

    def __init__(self, sudo_stderr="", sudo_code=0, manifest="{}"):
        self.calls = []
        self.sudo_stderr, self.sudo_code, self.manifest = sudo_stderr, sudo_code, manifest

    def __call__(self, argv, input=None, capture_output=True, timeout=None, **kwargs):
        self.calls.append((list(argv), input))
        command = shlex.split(argv[-1])[2] if argv[-1].startswith("sh -c ") else argv[-1]
        out, err, code = b"", b"", 0
        if command == 'printf %s "$HOME"':
            out = b"/home/atuonuc"
        elif command.startswith("sudo "):
            out, err, code = b"=== now ===\n1\n", self.sudo_stderr.encode(), self.sudo_code
        elif command.startswith("cat /etc/hydra-services/manifest.json"):
            out = self.manifest.encode()
        return SimpleNamespace(returncode=code, stdout=out, stderr=err)


class SshTargetTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        files, self.manifest = render()
        hs.write_bundle(root / "bundle", files, self.manifest)
        self.dist = root / "dist"
        self.dist.mkdir()
        dist = copy.deepcopy(DIST)
        for name in hs.BINARIES:
            (self.dist / name).write_bytes(name.encode())
            dist["binaries"][name]["sha256"] = hs.sha256_bytes(name.encode())
        (self.dist / "manifest.json").write_text(json.dumps(dist))
        self.bundle = root / "bundle"

    def args(self, **kwargs):
        base = dict(ssh="atuonuc@hydra.example.org", name=None, region="us-west-2", sudo_password=None,
                    bundle=str(self.bundle), dist=str(self.dist))
        base.update(kwargs)
        return SimpleNamespace(**base)

    def run_install(self, fake, **kwargs):
        with unittest.mock.patch.object(hs.subprocess, "run", fake), contextlib.redirect_stdout(io.StringIO()):
            return hs.command_install(self.args(**kwargs))

    def test_parser_requires_exactly_one_target(self):
        parser = hs.build_parser()
        base = ["install", "--bundle", "b", "--dist", "d"]
        with contextlib.redirect_stderr(io.StringIO()):
            for extra in ([], ["--name", "x", "--ssh", "u@h"]):
                with self.assertRaises(SystemExit):
                    parser.parse_args(base + extra)
        self.assertEqual(parser.parse_args(base + ["--ssh", "u@h"]).ssh, "u@h")
        self.assertEqual(parser.parse_args(["audit", "--name", "x"]).name, "x")
        self.assertEqual(parser.parse_args(["audit", "--ssh", "u@h", "--sudo-password-file", "f"]).sudo_password_file, "f")

    def test_ssh_options_and_stage_directory(self):
        fake = FakeSsh()
        self.run_install(fake)
        argv = fake.calls[0][0]
        self.assertEqual(argv[0], "ssh")
        for option in ("BatchMode=yes", "StrictHostKeyChecking=yes"):
            self.assertIn(option, argv)
        self.assertEqual(argv[-2], "atuonuc@hydra.example.org")
        self.assertIn("/home/atuonuc/hydra-services-stage", fake.calls[1][0][-1])
        self.assertNotIn("ubuntu@", " ".join(" ".join(call[0]) for call in fake.calls))

    def test_remote_commands_have_no_unquoted_globs_and_run_under_sh(self):
        def unquoted_globs(text):
            found, quote, i = [], None, 0
            while i < len(text):
                c = text[i]
                if quote:
                    if c == quote:
                        quote = None
                    elif c == "\\" and quote == '"':
                        i += 1
                elif c in "'\"":
                    quote = c
                elif c == "\\":
                    i += 1
                elif c in "*?[":
                    found.append(c)
                i += 1
            return found
        fake = FakeSsh()
        self.run_install(fake, sudo_password=PASSWORD)
        remote = hs.Remote([], "atuonuc@hydra.example.org", "/home/atuonuc/hydra-services-stage", PASSWORD)
        with unittest.mock.patch.object(hs.subprocess, "run", fake):
            remote.run_staged_script("echo\n", "audit")
        self.assertGreaterEqual(len(fake.calls), 5)
        for argv, _ in fake.calls:
            command = argv[-1]
            self.assertTrue(command.startswith("sh -c "), command)
            self.assertEqual(unquoted_globs(command), [], command)
            inner = shlex.split(command)[2]
            self.assertEqual(unquoted_globs(inner), [], inner)
        self.assertEqual(unquoted_globs("ls /x/*.y"), ["*"])  # the scanner itself works
        # A rerun replaces a stage directory that an earlier failed run left behind.
        self.assertTrue(any("rm -rf /home/atuonuc/hydra-services-stage &&" in shlex.split(c[0][-1])[2] for c in fake.calls))

    def test_invalid_ssh_targets(self):
        for bad in ("host", "u@", "u@h;rm -rf", "-oProxyCommand=x@h", "u@h h"):
            with self.assertRaises(hs.WorkflowError, msg=bad):
                hs.Remote.connect(self.args(ssh=bad))

    def test_password_goes_only_to_sudo_stdin(self):
        fake = FakeSsh()
        self.run_install(fake, sudo_password=PASSWORD)
        needle = PASSWORD.encode()
        stdin_hits = 0
        for argv, stdin in fake.calls:
            self.assertFalse(any(needle in part.encode() for part in argv), argv)
            if stdin and needle in stdin:
                stdin_hits += 1
                self.assertEqual(stdin, needle + b"\n")
                self.assertEqual(unwrap(argv[-1]), "sudo -S -p '' bash /home/atuonuc/hydra-services-stage/run.sh")
        self.assertEqual(stdin_hits, 1)
        # The staged tarball holds the root script and no password.
        tarball = next(stdin for argv, stdin in fake.calls if "tar -xpf" in argv[-1])
        self.assertNotIn(needle, tarball)
        self.assertIn(b"run.sh", tarball)

    def test_without_password_file_sudo_is_non_interactive(self):
        fake = FakeSsh()
        self.run_install(fake)
        sudo = next(call for call in fake.calls if unwrap(call[0][-1]).startswith("sudo "))
        self.assertEqual(unwrap(sudo[0][-1]), "sudo -n bash /home/atuonuc/hydra-services-stage/run.sh")
        self.assertIsNone(sudo[1])

    def test_sudo_needing_a_password_fails_clearly(self):
        fake = FakeSsh(sudo_stderr="sudo: a password is required\n", sudo_code=1)
        with self.assertRaises(hs.WorkflowError) as caught:
            self.run_install(fake)
        self.assertIn("--sudo-password-file", str(caught.exception))

    def test_wrong_password_is_reported_without_echo(self):
        fake = FakeSsh(sudo_stderr="Sorry, try again.\nsudo: 1 incorrect password attempt\n", sudo_code=1)
        with self.assertRaises(hs.WorkflowError) as caught:
            self.run_install(fake, sudo_password=PASSWORD)
        self.assertNotIn(PASSWORD, str(caught.exception))

    def test_output_is_scrubbed_of_the_password(self):
        remote = hs.Remote([], "u@h", "/home/u/s", PASSWORD)
        fake = lambda *a, **k: SimpleNamespace(returncode=0, stdout=f"x {PASSWORD} y".encode(), stderr=PASSWORD.encode())
        with unittest.mock.patch.object(hs.subprocess, "run", fake):
            code, out, err = remote.run("true")
        self.assertNotIn(PASSWORD, out + err)

    def test_audit_stages_collector_and_keeps_password_out_of_argv_and_script(self):
        fake = FakeSsh(manifest=json.dumps(self.manifest))
        with unittest.mock.patch.object(hs.subprocess, "run", fake), contextlib.redirect_stdout(io.StringIO()):
            hs.command_audit(self.args(sudo_password=PASSWORD, bundle=None, dist=None))
        needle = PASSWORD.encode()
        for argv, stdin in fake.calls:
            self.assertFalse(any(needle in part.encode() for part in argv))
            if stdin and needle not in stdin:
                self.assertNotIn(needle, stdin)
        sudo = next(call for call in fake.calls if unwrap(call[0][-1]).startswith("sudo "))
        self.assertEqual(sudo[1], needle + b"\n")
        self.assertIn("bash /home/atuonuc/hydra-services-stage-audit/run.sh", sudo[0][-1])
        manifest_call = next(call for call in fake.calls if unwrap(call[0][-1]).startswith("cat /etc/hydra-services/manifest.json"))
        self.assertFalse(manifest_call[0][-1].startswith("sudo"))  # the manifest is world-readable
        self.assertTrue(any("rm -rf" in call[0][-1] for call in fake.calls[-1:]))  # collector removed

    def test_collector_and_installer_never_read_stdin(self):
        self.assertIn("exec </dev/null\n", hs.collect_script("203.0.113.10"))
        _, manifest = render()
        self.assertIn("exec </dev/null\n", hs.install_script(manifest, DIST, "arm64"))
        # The only stdin consumers are heredocs.
        for script in (hs.collect_script("203.0.113.10", "ufw"), hs.collect_script("203.0.113.10")):
            self.assertNotRegex(script, r"\b(read|cat -|cat <<)\b")

    def test_password_file_rules(self):
        path = Path(self.tmp.name) / "pw"
        path.write_text(PASSWORD + "\n")
        os_chmod = __import__("os").chmod
        os_chmod(path, 0o644)
        with self.assertRaises(hs.WorkflowError):
            hs.read_sudo_password(path)
        os_chmod(path, 0o600)
        self.assertEqual(hs.read_sudo_password(path), PASSWORD)
        path.write_text("a\nb\n")
        with self.assertRaises(hs.WorkflowError):
            hs.read_sudo_password(path)
        path.write_text("")
        with self.assertRaises(hs.WorkflowError):
            hs.read_sudo_password(path)
        with self.assertRaises(hs.WorkflowError):
            hs.read_sudo_password(Path(self.tmp.name) / "missing")

    def test_ec2_remote_is_unchanged(self):
        remote = hs.Remote(["-o", "X=y"], "ubuntu@203.0.113.9", hs.STAGE_DIR)
        self.assertEqual(remote.command("true"), ["ssh", "-o", "X=y", "ubuntu@203.0.113.9", "sh -c true"])
        self.assertEqual(hs.STAGE_DIR, "/home/ubuntu/hydra-services-stage")


if __name__ == "__main__":
    unittest.main(verbosity=1)

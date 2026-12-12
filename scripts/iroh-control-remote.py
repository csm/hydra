#!/usr/bin/env python3
"""Run one Iroh control-plane reader in a network namespace and cut its link.

Runs on the EC2 peer. Prints JSON events on stdout. The reader log stays in
the private evidence directory because it carries endpoint IDs.
"""

import json
import os
import pathlib
import re
import signal
import subprocess
import sys
import time


def event(kind, **fields):
    print(json.dumps({'event': kind, 't_ms': round((time.monotonic() - T0) * 1000), **fields}), flush=True)


def run(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, text=True)


cfg = json.loads(sys.argv[1])
ns, host, peer, net = 'hydractl', 'hydractl-h', 'hydractl-p', '10.213.7.'
root = pathlib.Path(cfg['dir'])
root.mkdir(parents=True, exist_ok=True)
T0 = time.monotonic()
reader = None
setup = []
try:
    if pathlib.Path('/proc/sys/net/ipv4/ip_forward').read_text().strip() != '1':
        raise SystemExit('IPv4 forwarding must be enabled before the run')
    uplink = json.loads(run('ip', '-j', 'route', 'get', '1.1.1.1').stdout)[0]['dev']
    run('sudo', 'ip', 'netns', 'add', ns); setup.append(('sudo', 'ip', 'netns', 'del', ns))
    run('sudo', 'mkdir', '-p', '/etc/netns/' + ns); setup.append(('sudo', 'rm', '-rf', '/etc/netns/' + ns))
    run('sudo', 'sh', '-c', 'printf "nameserver 1.1.1.1\\n" > /etc/netns/%s/resolv.conf' % ns)
    run('sudo', 'ip', 'link', 'add', host, 'type', 'veth', 'peer', 'name', peer)
    setup.append(('sudo', 'ip', 'link', 'del', host))
    run('sudo', 'ip', 'link', 'set', peer, 'netns', ns)
    run('sudo', 'ip', 'addr', 'add', net + '1/30', 'dev', host)
    run('sudo', 'ip', 'link', 'set', host, 'up')
    run('sudo', 'ip', '-n', ns, 'link', 'set', 'lo', 'up')
    run('sudo', 'ip', '-n', ns, 'addr', 'add', net + '2/30', 'dev', peer)
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'up')
    run('sudo', 'ip', '-n', ns, 'route', 'add', 'default', 'via', net + '1')
    nat = ('-t', 'nat', '-A', 'POSTROUTING', '-s', net + '2/32', '-o', uplink, '-j', 'MASQUERADE')
    run('sudo', 'iptables', *nat)
    setup.append(('sudo', 'iptables', '-t', 'nat', '-D', 'POSTROUTING', '-s', net + '2/32', '-o', uplink, '-j', 'MASQUERADE'))
    log_path = root / 'reader.log'
    log = open(log_path, 'wb')
    cmd = ['sudo', 'ip', 'netns', 'exec', ns, 'sudo', '-u', os.environ.get('USER', 'ubuntu'),
           'timeout', str(cfg['run_seconds'] + 30), cfg['probe']] + cfg['args']
    event('reader_start')
    reader = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    time.sleep(cfg['cut_after'])
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'down')
    cut = time.monotonic()
    event('link_down')
    probe = subprocess.run(['sudo', 'ip', 'netns', 'exec', ns, 'ping', '-c1', '-W1', '1.1.1.1'], capture_output=True)
    event('outage_check', reachable=probe.returncode == 0)
    while time.monotonic() < cut + cfg['outage']:
        time.sleep(max(0, cut + cfg['outage'] - time.monotonic()))
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'up')
    routes = json.loads(run('sudo', 'ip', '-n', ns, '-j', 'route', 'show', 'default').stdout)
    if not routes:
        run('sudo', 'ip', '-n', ns, 'route', 'replace', 'default', 'via', net + '1')
    event('link_up', outage_s=round(time.monotonic() - cut, 3))
    try:
        reader.wait(timeout=cfg['run_seconds'] + 40)
    except subprocess.TimeoutExpired:
        os.killpg(reader.pid, signal.SIGKILL)
    event('reader_exit', code=reader.returncode)
    log.close()
    # Re-emit the reader log, with long hex IDs removed, for the controller.
    for line in log_path.read_text(errors='replace').splitlines():
        print('READER ' + re.sub(r'\b[0-9a-f]{64}\b', '<id>', line), flush=True)
finally:
    if reader and reader.poll() is None:
        os.killpg(reader.pid, signal.SIGKILL)
    for cmd in reversed(setup):
        r = subprocess.run(cmd, capture_output=True)
        if r.returncode != 0:
            event('cleanup_failed', step=cmd[2] if len(cmd) > 2 else cmd[0])

#!/usr/bin/env python3
"""Remote half of iroh-recovery. Run only on a dedicated Linux test host."""
import json
import os
import pathlib
import re
import urllib.request
import signal
import subprocess
import sys
import time

class TrialFailure(Exception):
    """A safe, operator-facing reason the trial could not pass."""


cfg = json.loads(sys.stdin.readline())
root = pathlib.Path(cfg['directory'])
root.mkdir(mode=0o700, exist_ok=False)
ns = 'hydra-ir-' + str(os.getpid())
host = 'hi' + str(os.getpid())[-8:]
peer = 'pi' + str(os.getpid())[-8:]
network = '10.231.183.'
receiver = None
rule = False
created = False
dns_created = False
veth_created = False
veth_moved = False

def run(*cmd, check=True, **kw):
    return subprocess.run(cmd, check=check, timeout=15, **kw)

def stop():
    global receiver
    if receiver and receiver.poll() is None:
        receiver.send_signal(signal.SIGINT)
        try:
            receiver.wait(timeout=5)
        except subprocess.TimeoutExpired:
            receiver.kill()
            receiver.wait()

def event(kind, **fields):
    print(json.dumps(dict(event=kind, monotonic=time.monotonic(), **fields)), flush=True)

def interrupted(signum, frame):
    raise TrialFailure('remote control interrupted by signal %d' % signum)

for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT, signal.SIGALRM):
    signal.signal(sig, interrupted)

signal.alarm(220)
failed = False
try:
    # Require EC2 instance metadata before any privileged network changes.
    request = urllib.request.Request('http://169.254.169.254/latest/api/token', method='PUT', headers={'X-aws-ec2-metadata-token-ttl-seconds': '60'})
    with urllib.request.urlopen(request, timeout=3) as response:
        token = response.read().decode()
    request = urllib.request.Request('http://169.254.169.254/latest/meta-data/instance-id', headers={'X-aws-ec2-metadata-token': token})
    with urllib.request.urlopen(request, timeout=3) as response:
        instance = response.read().decode()
    if not re.fullmatch(r'i-[0-9a-f]+', instance):
        raise TrialFailure('EC2 instance identity unavailable')
    event('host', instance_id=instance)
    # A unique namespace keeps SSH on the host network. The default route supplies
    # the interface for an explicitly scoped NAT rule.
    route = run('ip', '-j', 'route', 'get', '1.1.1.1', capture_output=True, text=True)
    uplink = json.loads(route.stdout)[0]['dev']
    run('sudo', 'ip', 'netns', 'add', ns); created = True
    run('sudo', 'mkdir', '-p', '/etc/netns/' + ns); dns_created = True
    run('sudo', 'sh', '-c', 'printf \"nameserver 1.1.1.1\\n\" > /etc/netns/' + ns + '/resolv.conf')
    run('sudo', 'ip', 'link', 'add', host, 'type', 'veth', 'peer', 'name', peer)
    veth_created = True
    run('sudo', 'ip', 'link', 'set', peer, 'netns', ns)
    veth_moved = True
    run('sudo', 'ip', 'addr', 'add', network + '1/30', 'dev', host)
    run('sudo', 'ip', 'link', 'set', host, 'up')
    run('sudo', 'ip', '-n', ns, 'link', 'set', 'lo', 'up')
    run('sudo', 'ip', '-n', ns, 'addr', 'add', network + '2/30', 'dev', peer)
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'up')
    run('sudo', 'ip', '-n', ns, 'route', 'add', 'default', 'via', network + '1')
    # Forwarding must already be enabled by the operator; do not change host sysctls.
    if pathlib.Path('/proc/sys/net/ipv4/ip_forward').read_text().strip() != '1':
        raise TrialFailure('IPv4 forwarding must be enabled before the run')
    run('sudo', 'iptables', '-t', 'nat', '-A', 'POSTROUTING', '-s', network + '2/32', '-o', uplink, '-j', 'MASQUERADE'); rule = True
    store = root / 'store'; output = root / 'output.bin'
    def start(index):
        global receiver
        log = open(root / ('receiver-%d.log' % index), 'wb')
        receiver = subprocess.Popen(
            ['sudo', 'ip', 'netns', 'exec', ns, 'sudo', '-u', cfg['user'],
             cfg['probe'], *cfg['network_args'], 'receive', cfg['ticket'], str(output), str(store)],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        log.close()
        event('receiver_started', attempt=index)

    def received():
        return int(run('sudo', 'ip', 'netns', 'exec', ns, 'cat', '/sys/class/net/' + peer + '/statistics/rx_bytes', capture_output=True, text=True).stdout)
    start(1)
    threshold_deadline = time.monotonic() + 50
    while time.monotonic() < threshold_deadline:
        amount = received()
        if receiver.poll() is not None or output.exists():
            raise TrialFailure('receiver ended or published before the cut')
        if amount >= 8 * 1024 * 1024:
            break
        time.sleep(.1)
    else:
        raise TrialFailure('threshold not reached within 50 seconds')
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'down')
    cut = time.monotonic()
    event('link_down', rx_bytes=amount, output_exists=output.exists(), namespace=ns, interface=peer)
    if output.exists():
        raise TrialFailure('output published before or during cut')
    target = cut + 20
    while time.monotonic() < target:
        time.sleep(target - time.monotonic())
    run('sudo', 'ip', '-n', ns, 'link', 'set', peer, 'up')
    restored = time.monotonic()
    event('link_up', outage_seconds=restored-cut)
    if not 20 <= restored - cut <= 20.5:
        raise TrialFailure('outage duration outside 20.0–20.5 second tolerance')
    deadline = restored + 125
    routes = run('sudo', 'ip', '-n', ns, '-j', 'route', 'show', 'default', capture_output=True, text=True)
    if not any(route.get('gateway') == network + '1' and route.get('dev') == peer for route in json.loads(routes.stdout)):
        run('sudo', 'ip', '-n', ns, 'route', 'replace', 'default', 'via', network + '1')
        event('route_restored')
    retried = False
    while time.monotonic() < deadline:
        if receiver.poll() is not None:
            if receiver.returncode == 0:
                break
            if retried:
                break
            retried = True
            event('retry')
            start(2)
        time.sleep(.1)
    else:
        stop()
        raise TrialFailure('125 second recovery deadline exceeded')
    if receiver.returncode != 0 or not output.exists():
        raise TrialFailure('receiver failed')
    successful_log = (root / ('receiver-%d.log' % (2 if retried else 1))).read_text()
    matches = re.findall(r'\bverified_blake3=([0-9a-f]{64})(?:\s|$)', successful_log)
    if matches != [cfg['hash']]:
        raise TrialFailure('receiver did not verify the source BLAKE3')
    if cfg['path_policy'] == 'relay-only':
        evidence = '\n'.join(path.read_text() for path in sorted(root.glob('receiver-*.log')))
        selected = set(re.findall(r'^receiver_selected_path=(\w+)', evidence, re.M))
        lagged = 'path_observation=lagged' in evidence
        event('receiver_paths', selected=sorted(selected), lagged=lagged)
        if 'relay' not in selected or 'direct' in selected or lagged:
            raise TrialFailure('receiver path evidence did not confirm relay-only operation')
    if time.monotonic() > deadline:
        raise TrialFailure('125 second recovery deadline exceeded during hash evidence check')
    event('success', recovery_seconds=time.monotonic()-restored, retried=retried, hash=cfg['hash'])
except Exception as exc:
    fields = {'error_type': type(exc).__name__}
    if isinstance(exc, TrialFailure):
        fields['reason'] = str(exc)
    event('failure', **fields)
    failed = True
finally:
    signal.alarm(0)
    errors = []
    try:
        stop()
    except Exception as exc:
        errors.append('receiver: ' + type(exc).__name__)
    def cleanup(label, *command):
        try:
            run(*command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except Exception as exc:
            errors.append(label + ': ' + type(exc).__name__)
    if veth_moved:
        cleanup('link up', 'sudo', 'ip', '-n', ns, 'link', 'set', peer, 'up')
    if rule:
        cleanup('NAT rule', 'sudo', 'iptables', '-t', 'nat', '-D', 'POSTROUTING', '-s', network + '2/32', '-o', uplink, '-j', 'MASQUERADE')
    if created:
        cleanup('namespace', 'sudo', 'ip', 'netns', 'del', ns)
    if dns_created:
        cleanup('DNS config', 'sudo', 'rm', '-rf', '/etc/netns/' + ns)
    # Deleting the namespace removes the veth pair after the peer was moved.
    if veth_created and not veth_moved:
        cleanup('veth', 'sudo', 'ip', 'link', 'del', host)
    event('cleanup', errors=errors)
    if errors:
        failed = True
sys.exit(1 if failed else 0)

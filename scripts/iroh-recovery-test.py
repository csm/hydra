#!/usr/bin/env python3
"""Mock the controller's SSH lifecycle, including private config and link check."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    shutil.copy(Path(__file__).with_name('iroh-recovery'), root)
    shutil.copy(Path(__file__).with_name('iroh-recovery-remote.py'), root)
    fake = root / 'ec2-test'
    fake.write_text('''#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
if '-u' in args:
    assert 'secret-ticket' not in ' '.join(args)
    config = json.loads(sys.stdin.readline())
    assert config['ticket'] == 'secret-ticket'
    expected = ['--public-network']
    if os.getenv('RELAY_TEST'):
        expected += ['--path-policy', 'relay-only', '--relay-url', 'https://relay.example']
        expected += ['--relay-ca', '/home/ubuntu/relay ca.pem']
    assert config['network_args'] == expected
    assert config['path_policy'] == ('relay-only' if os.getenv('RELAY_TEST') else 'any')
    print(json.dumps({'event':'link_down', 'namespace':'ns1', 'interface':'veth1'}), flush=True)
    print(json.dumps({'event':'link_up', 'outage_seconds':20.01}), flush=True)
    print(json.dumps({'event':'success', 'hash':config['hash']}), flush=True)
    print(json.dumps({'event':'cleanup', 'errors':['namespace'] if os.getenv('FAIL_CLEANUP') else []}), flush=True)
elif 'link' in args:
    assert args[-4:] == ['link', 'show', 'dev', 'veth1']
    print('[{"flags":["BROADCAST"]}]')
else:
    assert 'secret-ticket' not in ' '.join(args)
''')
    fake.chmod(0o755)
    sender = root / 'sender'
    sender.write_text('''#!/usr/bin/env python3
import os, sys, time
expected = ['--public-network']
if os.getenv('RELAY_TEST'):
    expected += ['--path-policy', 'relay-only', '--relay-url', 'https://relay.example']
    expected += ['--relay-ca', os.path.join(os.path.dirname(sys.argv[0]), 'relay ca.pem')]
assert sys.argv[1:-2] == expected + ['send']
print('artifact_bytes=134217728 blake3=' + 'a'*64 + ' import_seconds=0', flush=True)
if os.getenv('RELAY_TEST'):
    print('sender_selected_path=relay path_observation=snapshot', flush=True)
    if os.getenv('DIRECT_PATH'):
        print('sender_selected_path=direct path_observation=event', flush=True)
print('ticket=secret-ticket', flush=True)
time.sleep(60)
''')
    sender.chmod(0o755)
    b3sum = root / 'b3sum'
    b3sum.write_text("#!/bin/sh\nprintf '%064d  fixture\\n' 0 | tr 0 a\n")
    b3sum.chmod(0o755)
    env = dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'])
    run = subprocess.run([str(root / 'iroh-recovery'), '--name', 'test', '--local-probe', str(sender), '--remote-probe', '/home/ubuntu/probe with spaces', '--remote-dir', '/home/ubuntu/evidence with spaces', '--output', str(root / 'evidence'), '--attempts', '1'], env=env, text=True, capture_output=True, timeout=20)
    assert run.returncode == 0, (run.stdout, run.stderr)
    summary = json.loads((root / 'evidence' / 'summary.json').read_text())
    assert summary[0]['success'] and summary[0]['ssh_during_outage']
    assert 'secret-ticket' not in json.dumps(summary)
    failed_env = dict(env, FAIL_CLEANUP='1')
    failed = subprocess.run([str(root / 'iroh-recovery'), '--name', 'test', '--local-probe', str(sender), '--remote-probe', '/home/ubuntu/probe', '--remote-dir', '/home/ubuntu/other', '--output', str(root / 'failed-evidence'), '--attempts', '2'], env=failed_env, text=True, capture_output=True, timeout=20)
    assert failed.returncode != 0 and 'cleanup failed or was not confirmed' in failed.stdout
    assert len(json.loads((root / 'failed-evidence' / 'summary.json').read_text())) == 1
    for direct in (False, True):
        relay_output = root / ('relay-direct' if direct else 'relay')
        relay_env = dict(env, RELAY_TEST='1')
        if direct:
            relay_env['DIRECT_PATH'] = '1'
        relay = subprocess.run(
            [str(root / 'iroh-recovery'), '--name', 'test', '--local-probe', str(sender),
             '--remote-probe', '/home/ubuntu/probe', '--remote-dir', '/home/ubuntu/relay-evidence',
             '--output', str(relay_output), '--attempts', '1', '--path-policy', 'relay-only',
             '--relay-url', 'https://relay.example', '--local-relay-ca', str(root / 'relay ca.pem'),
             '--remote-relay-ca', '/home/ubuntu/relay ca.pem'],
            env=relay_env, text=True, capture_output=True, timeout=20,
        )
        assert relay.returncode == int(direct), (relay.stdout, relay.stderr)
        trial = json.loads((relay_output / 'summary.json').read_text())[0]
        assert trial['success'] == (not direct)
        assert trial['sender_paths'] == (['direct', 'relay'] if direct else ['relay'])
    print('mock lifecycle, relay policy, direct-path rejection and cleanup stop passed')

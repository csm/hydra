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
import time
print('artifact_bytes=134217728 blake3=' + 'a'*64 + ' import_seconds=0', flush=True)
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
    print('mock lifecycle and cleanup stop passed')

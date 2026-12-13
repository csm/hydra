#!/usr/bin/env python3
"""Run a reproducible, local llama-server GSM8K feasibility sample."""
import argparse
import datetime
import hashlib
import json
import os
import platform
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROWS = (0, 113, 271, 479, 683, 907, 1123, 1318)
NUMBER = r'[+-]?(?:[0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?'
FINAL = re.compile(r'^FINAL:[ \t]*(' + NUMBER + r')$')
TRUTH = re.compile(r'####\s*(' + NUMBER + r')\s*$')


def normalize(value):
    unsigned = value.lstrip('+-').replace(',', '')
    integer, _, fraction = unsigned.partition('.')
    integer = integer.lstrip('0') or '0'
    fraction = fraction.rstrip('0')
    sign = '-' if value.startswith('-') and (integer != '0' or fraction) else ''
    return sign + integer + ('.' + fraction if fraction else '')


def extract_answer(text):
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    marked = [line for line in lines if line.startswith('FINAL:')]
    match = FINAL.fullmatch(marked[0]) if len(marked) == 1 and marked[0] == lines[-1] else None
    return normalize(match.group(1)) if match else None


def ground_truth(text):
    match = TRUTH.search(text)
    if not match:
        raise ValueError('GSM8K answer lacks a final #### number')
    return normalize(match.group(1))


def sha256(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def save(path, data):
    directory = os.path.dirname(os.path.abspath(path))
    fd, temporary = tempfile.mkstemp(prefix='.benchmark-', dir=directory)
    try:
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, indent=2, allow_nan=False)
            stream.write('\n')
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def request(port, endpoint, payload=None, timeout=5):
    data = None if payload is None else json.dumps(payload).encode()
    req = urllib.request.Request('http://127.0.0.1:%d%s' % (port, endpoint), data=data,
                                 headers={'Content-Type': 'application/json'})
    # Never consult proxy environment variables for a local subprocess.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(req, timeout=timeout) as response:
        return json.load(response)


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def run_config(args, data, threads, rows):
    port = free_port()
    command = [args.server, '--model', args.model, '--host', '127.0.0.1',
               '--port', str(port), '--parallel', '1', '--threads', str(threads),
               '--threads-batch', str(threads), '--n-gpu-layers', str(args.gpu_layers),
               '--ctx-size', '512', '--batch-size', '128', '--ubatch-size', '128',
               '--cache-ram', '0', '--no-cache-idle-slots', '--no-context-shift',
               '--flash-attn', 'off', '--no-ui']
    config = {'threads': threads, 'threads_batch': threads, 'command': command,
              'results': [], 'health_ready_seconds': None}
    data['configurations'].append(config)
    save(args.output, data)
    with tempfile.TemporaryFile(mode='w+b') as log:
        started = time.monotonic()
        pid = os.fork()
        if pid == 0:
            try:
                os.dup2(log.fileno(), 1)
                os.dup2(log.fileno(), 2)
                env = {key: value for key, value in os.environ.items()
                       if not key.startswith('LLAMA_ARG_')}
                os.execve(args.server, command, env)
            except BaseException:
                os._exit(127)
        status = usage = None
        try:
            deadline = started + args.startup_timeout
            while time.monotonic() < deadline:
                waited, exit_status, exit_usage = os.wait4(pid, os.WNOHANG)
                if waited:
                    status, usage = exit_status, exit_usage
                    raise RuntimeError('server exited before readiness (status %s)' % status)
                try:
                    health = request(port, '/health', timeout=1)
                    if health.get('status') == 'ok':
                        config['health_ready_seconds'] = time.monotonic() - started
                        break
                except (OSError, ValueError, urllib.error.URLError):
                    pass
                time.sleep(0.2)
            else:
                raise TimeoutError('server readiness timed out')
            print('threads=%d ready=%.3fs' % (threads, config['health_ready_seconds']), flush=True)
            save(args.output, data)
            for repeat in range(1, args.repeats + 1):
                for index, row in rows:
                    prompt = ('<|im_start|>system\nSolve the math problem. Show the key '
                              'calculations briefly. On a new line, write FINAL: followed '
                              'by only the number, with no units or punctuation.\n'
                              'Example response:\n3 + 2 = 5\nFINAL: 5<|im_end|>\n'
                              '<|im_start|>user\n' + row['question'] +
                              '<|im_end|>\n<|im_start|>assistant\n')
                    payload = {'prompt': prompt, 'seed': 42, 'temperature': 0, 'top_k': 1,
                               'n_predict': 192, 'cache_prompt': False, 'return_tokens': True,
                               'stop': ['<|im_end|>']}
                    result = {'repeat': repeat, 'row_index': index,
                              'ground_truth': ground_truth(row['answer']), 'request': payload}
                    config['results'].append(result)
                    start = time.monotonic()
                    try:
                        response = request(port, '/completion', payload, args.request_timeout)
                        result['response'] = response
                        result['extracted_answer'] = (extract_answer(response['content'])
                                                      if response['stop_type'] in ('eos', 'word')
                                                      and not response.get('truncated') else None)
                        result['correct'] = (result['extracted_answer'] is not None and
                                             result['extracted_answer'] == result['ground_truth'])
                    finally:
                        result['request_wall_seconds'] = time.monotonic() - start
                        save(args.output, data)
                    print('threads=%d repeat=%d row=%d answer=%s' %
                          (threads, repeat, index, result['extracted_answer']), flush=True)
        finally:
            if usage is None:
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    waited, status, usage = os.wait4(pid, os.WNOHANG)
                    if waited:
                        break
                    time.sleep(0.1)
                else:
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    _, status, usage = os.wait4(pid, 0)
            config['wait_status'] = status
            # Darwin reports bytes; Linux reports KiB.
            config['peak_rss_bytes'] = usage.ru_maxrss if sys.platform == 'darwin' else usage.ru_maxrss * 1024
            log_size = log.seek(0, os.SEEK_END)
            log.seek(0)
            config['server_log_head'] = log.read(32768).decode('utf-8', errors='replace')
            log.seek(max(0, log_size - 16384))
            config['server_log_tail'] = log.read().decode('utf-8', errors='replace')
            save(args.output, data)


def main():
    def terminate(signum, frame):
        raise SystemExit('received signal %d' % signum)

    signal.signal(signal.SIGTERM, terminate)
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'model', 'dataset', 'output'):
        parser.add_argument('--' + name, required=True)
    parser.add_argument('--gpu-layers', type=int, required=True)
    row_group = parser.add_mutually_exclusive_group()
    row_group.add_argument('--smoke', action='store_true', help='run only the first row in each pass')
    row_group.add_argument('--rows', type=int, choices=ROWS, nargs='+', help='run a subset of the fixed sample')
    parser.add_argument('--threads', type=int, choices=(1, 2), nargs='+', default=(1, 2))
    parser.add_argument('--repeats', type=int, choices=(1, 2), default=2)
    parser.add_argument('--startup-timeout', type=float, default=300)
    parser.add_argument('--request-timeout', type=float, default=900)
    args = parser.parse_args()
    args.server = os.path.abspath(args.server)
    if args.startup_timeout <= 0 or args.request_timeout <= 0:
        parser.error('timeouts must be positive')
    selected = ROWS[:1] if args.smoke else tuple(sorted(set(args.rows or ROWS)))
    rows = []
    with open(args.dataset, encoding='utf-8') as stream:
        for index, line in enumerate(stream):
            if index in selected:
                row = json.loads(line)
                ground_truth(row['answer'])
                rows.append((index, row))
    if [index for index, _ in rows] != list(selected):
        raise ValueError('dataset does not contain all selected rows')
    version = subprocess.run([args.server, '--version'], capture_output=True, text=True,
                             timeout=30, check=True)
    data = {'schema_version': 1, 'started_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(),
            'host': {'hostname': platform.node(), 'platform': platform.platform(),
                     'machine': platform.machine(), 'python': platform.python_version()},
            'server_version': {'stdout': version.stdout, 'stderr': version.stderr,
                               'exit_code': version.returncode},
            'inputs': {name: {'path': os.path.abspath(getattr(args, name)),
                              'sha256': sha256(getattr(args, name))}
                       for name in ('server', 'model', 'dataset')},
            'gpu_layers': args.gpu_layers, 'smoke': args.smoke, 'rows': selected, 'configurations': [],
            'status': 'running'}
    save(args.output, data)
    try:
        for threads in sorted(set(args.threads)):
            run_config(args, data, threads, rows)
        data['status'] = 'complete'
    except BaseException as error:
        data['status'] = 'failed'
        data['error'] = '%s: %s' % (type(error).__name__, error)
        raise
    finally:
        data['finished_utc'] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        save(args.output, data)


if __name__ == '__main__':
    main()

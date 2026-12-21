#!/usr/bin/env python3
"""Offline model-bound token budget preflight for a verified Phase 4 export."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

SOURCE = 'bf7b848f2badbdcb138d6fbc1f246a1902337ce4c00cc079e4f35baf8ed10764'
TRAIN_SOURCE = '17f347dc51477c50d4efb83959dbb7c56297aba886e5544ee2aaed3024813465'
# Export source hash, source split, source row count, and exported row count.
SPLITS = {'evaluation': (SOURCE, 'gsm1k-test', 1205, 96),
          'development': (TRAIN_SOURCE, 'gsm8k-train', 7473, 64)}
PREFIX = ('<|im_start|>system\nSolve the math problem. Show the key calculations briefly. '
          'On a new line, write FINAL: followed by only the number, with no units or punctuation.\n'
          'Example response:\n3 + 2 = 5\nFINAL: 5<|im_end|>\n<|im_start|>user\n')
SUFFIX = '<|im_end|>\n<|im_start|>assistant\n'


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError('server redirect refused')


OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


def require(ok, message):
    if not ok:
        raise ValueError(message)


def file_ref(path):
    h = hashlib.sha256()
    size = 0
    with open(path, 'rb') as f:
        while chunk := f.read(1024 * 1024):
            size += len(chunk)
            h.update(chunk)
    return {'sha256': h.hexdigest(), 'size': size}


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, 'duplicate JSON field')
        result[key] = value
    return result


def clean_env():
    return {key: value for key, value in os.environ.items() if not key.startswith('LLAMA_ARG_')}


def runner_version(server):
    result = subprocess.run([str(server), '--version'], stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=30, check=True, env=clean_env())
    require(len(result.stdout) <= 4096, 'runner version response too large')
    version = result.stdout.decode('utf-8').strip()
    require(re.search(r'\bbuild 13171, commit 88405c1\b', version) is not None,
            'runner version does not match llama.cpp b13171 (88405c1)')
    return version


def read_export(path, split='evaluation'):
    source, split_name, source_rows, count = SPLITS[split]
    with Path(path).open('rb') as f:
        raw = f.read(2 * 1024 * 1024 + 1)
    require(len(raw) <= 2 * 1024 * 1024, 'export too large')
    data = json.loads(raw, object_pairs_hook=unique_object)
    require(isinstance(data, dict) and set(data) == {'dataset', 'rows'}, 'unexpected export fields')
    dataset = data['dataset']
    require(isinstance(dataset, dict) and set(dataset) == {'digest', 'size'} and isinstance(dataset['size'], int)
            and not isinstance(dataset['size'], bool) and dataset['size'] > 0
            and isinstance(dataset['digest'], str) and len(dataset['digest']) == 64
            and all(c in '0123456789abcdef' for c in dataset['digest']), 'invalid dataset reference')
    rows = data['rows']
    require(isinstance(rows, list) and len(rows) == count, f'export must contain {count} rows')
    seen = set()
    for row in rows:
        require(isinstance(row, dict) and set(row) == {'source_sha256', 'split', 'row', 'prompt'},
                'unexpected row fields')
        n, prompt = row['row'], row['prompt']
        require(row['source_sha256'] == source and row['split'] == split_name
                and type(n) is int and 0 <= n < source_rows and n not in seen, 'invalid row identity')
        require(isinstance(prompt, str) and len(prompt.encode()) <= 65536
                and prompt.startswith(PREFIX) and prompt.endswith(SUFFIX), 'invalid fixed render')
        question = prompt[len(PREFIX):-len(SUFFIX)]
        require(bool(question) and '<|im_start|>' not in question and '<|im_end|>' not in question,
                'invalid question')
        seen.add(n)
    return data, {'sha256': hashlib.sha256(raw).hexdigest(), 'size': len(raw)}


def request(port, endpoint, payload=None, key=None):
    url = f'http://127.0.0.1:{port}{endpoint}'
    body = None if payload is None else json.dumps(payload, separators=(',', ':')).encode()
    headers = {'Content-Type': 'application/json'}
    if key is not None:
        headers['Authorization'] = f'Bearer {key}'
    req = urllib.request.Request(url, data=body, headers=headers)
    with OPENER.open(req, timeout=15) as response:
        require(response.geturl() == url, 'redirect refused')
        raw = response.read(1024 * 1024 + 1)
    require(len(raw) <= 1024 * 1024, 'server response too large')
    return json.loads(raw)


def tokenize_model(server, model, rows, settings):
    cmd = [str(server), '-m', str(model), '--host', '127.0.0.1', '--port', '0',
           '-t', str(settings['threads']), '-c', str(settings['context_tokens']),
           '--parallel', '1', '--offline', '-ngl', str(settings['gpu_layers']),
           '--fit', 'off', '--no-webui']
    with tempfile.TemporaryFile() as log, tempfile.NamedTemporaryFile() as credential:
        key = secrets.token_hex(32)
        credential.write(key.encode() + b'\n')
        credential.flush()
        proc = subprocess.Popen(cmd + ['--api-key-file', credential.name],
                                stdout=subprocess.DEVNULL, stderr=log,
                                stdin=subprocess.DEVNULL, env=clean_env())
        try:
            deadline = time.monotonic() + 300
            port = None
            while True:
                require(proc.poll() is None, 'server exited before ready')
                if port is None:
                    startup = os.pread(log.fileno(), 1024 * 1024 + 1, 0)
                    require(len(startup) <= 1024 * 1024, 'server startup log too large')
                    listener = re.search(rb'listening on http://127\.0\.0\.1:(\d{1,5})\r?\n', startup)
                    if listener:
                        port = int(listener[1])
                        require(0 < port < 65536, 'invalid server port')
                if port is not None:
                    try:
                        if request(port, '/health').get('status') == 'ok':
                            break
                    except (OSError, ValueError, urllib.error.URLError):
                        pass
                require(time.monotonic() < deadline, 'server startup timed out')
                time.sleep(.25)
            result = []
            for row in rows:
                tokens = request(port, '/tokenize', {'content': row['prompt'], 'add_special': False,
                                                     'parse_special': True}, key=key)['tokens']
                require(isinstance(tokens, list) and all(type(t) is int and t >= 0 for t in tokens),
                        'invalid tokenize response')
                count = len(tokens)
                reason = 'empty_tokenization' if not count else (
                    'prompt_exceeds_limit' if count > settings['prompt_tokens'] else (
                    'context_exceeded' if count + settings['generation_tokens'] > settings['context_tokens'] else None))
                result.append({'token_count': count, 'rejection': reason})
            return result
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def model_paths(a):
    """Return the GGUFs for the report's fixed `parent` and `candidate` slots.

    A development report puts the seed 42 model in `parent` and the seed 43 model in `candidate`.
    """
    if a.split == 'development':
        require(a.seed_42 and a.seed_43 and not a.parent and not a.candidate,
                'development needs --seed-42 and --seed-43 only')
        return a.seed_42, a.seed_43
    require(a.parent and a.candidate and not a.seed_42 and not a.seed_43,
            'evaluation needs --parent and --candidate only')
    return a.parent, a.candidate


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--export', required=True, type=Path)
    p.add_argument('--server', required=True, type=Path)
    p.add_argument('--split', choices=sorted(SPLITS), default='evaluation',
                   help='evaluation: 96 GSM1k rows, --parent and --candidate; '
                        'development: 64 GSM8K train rows, --seed-42 and --seed-43')
    p.add_argument('--parent', type=Path)
    p.add_argument('--candidate', type=Path)
    p.add_argument('--seed-42', type=Path, help='development: GGUF of the seed 42 candidate')
    p.add_argument('--seed-43', type=Path, help='development: GGUF of the seed 43 candidate')
    p.add_argument('--output', required=True, type=Path)
    p.add_argument('--context-tokens', type=int, default=512)
    p.add_argument('--prompt-tokens', type=int, default=320)
    p.add_argument('--generation-tokens', type=int, default=192)
    p.add_argument('--threads', type=int, default=2)
    p.add_argument('--gpu-layers', type=int, default=0)
    a = p.parse_args()
    require(1 <= a.context_tokens <= 32768 and 1 <= a.prompt_tokens <= a.context_tokens
            and 1 <= a.generation_tokens <= a.context_tokens
            and a.prompt_tokens + a.generation_tokens <= a.context_tokens and 1 <= a.threads <= 64
            and 0 <= a.gpu_layers <= 256, 'settings outside bounds')
    first, second = model_paths(a)
    data, export_ref = read_export(a.export, a.split)
    settings = {'context_tokens': a.context_tokens, 'prompt_tokens': a.prompt_tokens,
                'generation_tokens': a.generation_tokens, 'threads': a.threads,
                'gpu_layers': a.gpu_layers, 'temperature': 0, 'top_k': 1, 'seed': 42,
                'stop_word': '<|im_end|>', 'stream': False,
                'add_special': False, 'parse_special': True, 'parallel': 1}
    refs = {k: file_ref(v) for k, v in [('runner', a.server), ('parent', first), ('candidate', second)]}
    require(all(x['size'] > 0 for x in refs.values()), 'empty binary or model')
    version = runner_version(a.server)
    counts = {k: tokenize_model(a.server, path, data['rows'], settings)
              for k, path in [('parent', first), ('candidate', second)]}
    require(refs == {k: file_ref(v) for k, v in [('runner', a.server), ('parent', first), ('candidate', second)]},
            'runner or model changed during preflight')
    report = {'version': 1} | ({'split': 'development'} if a.split == 'development' else {}) | {
              'dataset': data['dataset'], 'verified_export_sha256': export_ref,
              'artifacts': refs, 'runner_version': version, 'settings': settings, 'render': 'hydra-phase2-chatml-v1', 'rows': []}
    for i, row in enumerate(data['rows']):
        report['rows'].append({k: row[k] for k in ('source_sha256', 'split', 'row')} |
                              {k: counts[k][i] for k in ('parent', 'candidate')})
    with a.output.open('x', encoding='utf-8') as f:
        json.dump(report, f, ensure_ascii=False, indent=2)
        f.write('\n')


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, KeyError, TypeError, UnicodeError, subprocess.SubprocessError) as e:
        print(f'preflight: {e}', file=sys.stderr)
        sys.exit(1)

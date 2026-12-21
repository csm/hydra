import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import preflight as p


def export():
    return {'dataset': {'digest': 'a' * 64, 'size': 42}, 'rows': [
        {'source_sha256': p.SOURCE, 'split': 'gsm1k-test', 'row': i,
         'prompt': p.PREFIX + f'Question {i}?' + p.SUFFIX} for i in range(96)]}


def development_export():
    return {'dataset': {'digest': 'b' * 64, 'size': 7}, 'rows': [
        {'source_sha256': p.TRAIN_SOURCE, 'split': 'gsm8k-train', 'row': 7472 - i,
         'prompt': p.PREFIX + f'Train {i}?' + p.SUFFIX} for i in range(64)]}


class PreflightTests(unittest.TestCase):
    def read(self, data, split='evaluation'):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'export.json'
            path.write_text(json.dumps(data))
            return p.read_export(path, split)

    def test_development_export(self):
        data = development_export()
        self.assertEqual(self.read(data, 'development')[0], data)
        with self.assertRaises(ValueError):
            self.read(data)  # evaluation split rejects development rows
        with self.assertRaises(ValueError):
            self.read(export(), 'development')
        for change in (lambda d: d['rows'].pop(),
                       lambda d: d['rows'][0].update(row=7473),
                       lambda d: d['rows'][0].update(row=d['rows'][1]['row']),
                       lambda d: d['rows'][0].update(target='FINAL: 1'),
                       lambda d: d['rows'][0].update(split='gsm1k-test'),
                       lambda d: d['rows'][0].update(source_sha256=p.SOURCE)):
            data = development_export()
            change(data)
            with self.assertRaises(ValueError):
                self.read(data, 'development')

    def test_model_slots(self):
        parse = lambda *args: p.argparse.Namespace(**{
            'split': 'evaluation', 'parent': None, 'candidate': None,
            'seed_42': None, 'seed_43': None} | args[0])
        self.assertEqual(p.model_paths(parse({'parent': 'a', 'candidate': 'b'})), ('a', 'b'))
        self.assertEqual(p.model_paths(parse({'split': 'development', 'seed_42': 'x', 'seed_43': 'y'})),
                         ('x', 'y'))
        for bad in ({'parent': 'a'},
                    {'parent': 'a', 'candidate': 'b', 'seed_42': 'x'},
                    {'split': 'development', 'seed_42': 'x'},
                    {'split': 'development', 'parent': 'a', 'seed_42': 'x', 'seed_43': 'y'}):
            with self.assertRaises(ValueError):
                p.model_paths(parse(bad))

    def test_export_and_tampering(self):
        data = export()
        self.assertEqual(self.read(data)[0], data)
        data['rows'][1]['row'] = 0
        with self.assertRaises(ValueError):
            self.read(data)
        data = export()
        data['rows'][0]['answer'] = '3'
        with self.assertRaises(ValueError):
            self.read(data)
        data = export()
        data['rows'][0]['prompt'] = 'wrong'
        with self.assertRaises(ValueError):
            self.read(data)

    def test_duplicate_fields_and_runner_pin(self):
        with self.assertRaises(ValueError):
            json.loads('{"a":1,"a":2}', object_pairs_hook=p.unique_object)
        class Result:
            stdout = b'version: 1.1.1-dev (build 13171, commit 88405c1)\n'
        with patch.object(p.subprocess, 'run', return_value=Result()):
            self.assertIn('88405c1', p.runner_version('server'))
        Result.stdout = b'version: other build'
        with patch.object(p.subprocess, 'run', return_value=Result()):
            with self.assertRaises(ValueError):
                p.runner_version('server')

    def test_requests_use_exact_render_and_token_flags(self):
        data = export()
        calls = []
        class Proc:
            def poll(self): return None
            def terminate(self): pass
            def wait(self, timeout=None): pass
        def request(port, endpoint, payload=None, key=None):
            self.assertEqual(port, 49152)
            calls.append((endpoint, payload, key))
            return {'status': 'ok'} if endpoint == '/health' else {'tokens': [1, 2, 3]}
        listener = b'listening on http://127.0.0.1:49152\n'
        with patch.object(p.subprocess, 'Popen', return_value=Proc()) as launch, \
                patch.object(p.os, 'pread', return_value=listener), patch.object(p, 'request', request):
            result = p.tokenize_model('server', 'model', data['rows'],
                {'threads': 2, 'context_tokens': 8, 'gpu_layers': 0,
                 'prompt_tokens': 2, 'generation_tokens': 4})
        argv = launch.call_args.args[0]
        self.assertEqual(argv[argv.index('--port') + 1], '0')
        self.assertEqual(result[0], {'token_count': 3, 'rejection': 'prompt_exceeds_limit'})
        self.assertEqual(calls[1][:2], ('/tokenize', {'content': data['rows'][0]['prompt'],
                                                  'add_special': False, 'parse_special': True}))
        self.assertEqual(len(calls[1][2]), 64)
        self.assertTrue(all(entry[2] == calls[1][2] for entry in calls[1:]))
        self.assertEqual(len(calls), 97)


if __name__ == '__main__':
    unittest.main()

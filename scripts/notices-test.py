#!/usr/bin/env python3
"""Offline synthetic tests for the notice generator."""
import importlib.machinery
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

loader = importlib.machinery.SourceFileLoader('notices', str(Path(__file__).with_name('notices')))
spec = importlib.util.spec_from_loader(loader.name, loader)
n = importlib.util.module_from_spec(spec)
loader.exec_module(n)
MIT = 'Permission is hereby granted, free of charge, to any person.\n'
APACHE = 'Apache License\nVersion 2.0, January 2004\n'

class Tests(unittest.TestCase):
    def test_expression_and_coverage(self):
        allowed = ['MIT', 'Apache-2.0', 'ISC']
        self.assertEqual(n.expression_options('(MIT OR Apache-2.0) AND ISC'), [frozenset(('MIT', 'ISC')), frozenset(('Apache-2.0', 'ISC'))])
        n.validate('p', 'MIT/Apache-2.0', [APACHE], allowed)
        for expr in ('MIT AND', 'MIT OR (Apache-2.0', 'MIT WITH', 'MIT !!!', 'MPL-2.0'):
            with self.subTest(expr=expr), self.assertRaises(n.NoticesError):
                n.validate('p', expr, [MIT], allowed)
        with self.assertRaisesRegex(n.NoticesError, 'cover'):
            n.validate('p', 'Apache-2.0 AND ISC', [APACHE], allowed)
        with self.assertRaisesRegex(n.NoticesError, 'no license'):
            n.validate('p', 'MIT', [], allowed)
        with self.assertRaisesRegex(n.NoticesError, 'missing'):
            n.validate('p', None, [MIT], allowed)
    def test_nested_and_notice(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d/'nested').mkdir()
            (d/'nested'/'LICENSE-MIT').write_text(MIT)
            (d/'nested'/'NOTICE').write_text('Full notice\n')
            (d/'license.rs').write_text('source')
            self.assertEqual([x['path'] for x in n.collect(d, None)], ['nested/LICENSE-MIT', 'nested/NOTICE'])
            with self.assertRaises(n.NoticesError):
                n.collect(d, '../LICENSE')
    def test_deterministic_dedup_and_no_local_paths(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            src = d/'source'
            src.mkdir()
            (src/'LICENSE').write_text(MIT)
            meta = {'packages':[{'id':'third','name':'third','version':'1.0.0','manifest_path':str(src/'Cargo.toml'),'license':'MIT','license_file':None,'repository':'https://example.test/repo','source':'registry+https://example.test'}], 'workspace_members':[]}
            def fake(cmd, cwd):
                return json.dumps(meta) if cmd[1]=='metadata' else 'third v1.0.0\n'
            component = {'name':'runtime','version':'1','license':'MIT','source':'system component','texts':[{'path':'LICENSE','text':MIT}]}
            with mock.patch.object(n,'cargo',side_effect=fake):
                a=n.generate(binary='app',manifest_dir=d,triple='target',cargo_args=['--bin','app'],out_dir=d/'out1',runtime_components=[component])
                b=n.generate(binary='app',manifest_dir=d,triple='target',cargo_args=['--bin','app'],out_dir=d/'out2',runtime_components=[component])
            self.assertEqual(a,b)
            text=(d/'out1'/a['notices']['file']).read_text()
            self.assertEqual(text.count(MIT),1)
            self.assertNotIn(temp,text)
            self.assertEqual(a['packages'],[['third','1.0.0']])
    def test_pinned_supplement_and_bad_hash(self):
        with tempfile.TemporaryDirectory() as temp:
            d=Path(temp)
            (d/'pkg').mkdir()
            (d/'supp').write_text(MIT)
            policy={'allowed':['MIT'], 'supplements':[{'name':'p','version':'1','commit':'abc','texts':[{'path':'supp','sha256':n.digest(MIT),'url':'https://example.test/license'}]}]}
            (d/'policy').write_text(json.dumps(policy))
            meta={'packages':[{'id':'p','name':'p','version':'1','manifest_path':str(d/'pkg'/'Cargo.toml'),'license':'MIT','license_file':None,'repository':'https://example.test'}], 'workspace_members':[]}
            def fake(cmd,cwd):
                return json.dumps(meta) if cmd[1]=='metadata' else 'p v1\n'
            with mock.patch.object(n,'POLICY',d/'policy'), mock.patch.object(n,'cargo',side_effect=fake):
                self.assertTrue(n.inventory('p',d,'t',[])[0][0]['texts'][0]['path'].startswith('supplemental/'))
                policy['supplements'][0]['version']='2'
                (d/'policy').write_text(json.dumps(policy))
                with self.assertRaisesRegex(n.NoticesError,'requires review'):
                    n.inventory('p',d,'t',[])
                policy['supplements'][0]['version']='1'
                policy['supplements'][0]['texts'][0]['sha256']='bad'
                (d/'policy').write_text(json.dumps(policy))
                with self.assertRaisesRegex(n.NoticesError,'hash mismatch'):
                    n.inventory('p',d,'t',[])
    def test_legal_names_directories_and_guard(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            names = ['NOTICES.md', 'MIT-LICENSE', 'THIRD-PARTY-NOTICES',
                     'THIRD_PARTY_LICENSES', 'LICENSE3', 'PATENTS', 'COPYRIGHTS']
            for name in names:
                (d / name).write_text('legal')
            (d / 'LICENSES').mkdir()
            for name in ('MIT.txt', 'Apache-2.0.txt'):
                (d / 'LICENSES' / name).write_text('legal')
            (d / 'license.rs').write_text('source')
            (d / '.licenserc.yaml').write_text('config')
            with self.assertRaisesRegex(n.NoticesError, 'crate.*licenserc'):
                n.collect(d, None, 'crate')
            paths = {t['path'] for t in n.collect(d, None, 'crate', {'.licenserc.yaml': 'configuration'})}
            self.assertEqual(paths, set(names) | {'LICENSES/MIT.txt', 'LICENSES/Apache-2.0.txt'})

    def test_marker_distinctions_and_wrapping(self):
        self.assertTrue(n.covered('MIT', ['Permission is hereby\n granted, free of charge']))
        self.assertTrue(n.covered('ISC', ['Permission to use, copy, modify, and distribute this software']))
        self.assertTrue(n.covered('ISC', ['Permission to use, copy, modify, and/or distribute this software']))
        mit0 = 'MIT No Attribution\n' + MIT
        self.assertFalse(n.covered('MIT', [mit0]))
        self.assertFalse(n.covered('MIT-0', [MIT]))
        bsd3 = 'Redistribution and use in source and binary forms; redistributions of source code must retain; Neither the name'
        self.assertFalse(n.covered('BSD-2-Clause', [bsd3]))
        self.assertTrue(n.covered('BSD-3-Clause', [bsd3]))

    def test_mpl_failure_names_package(self):
        with self.assertRaisesRegex(n.NoticesError, 'named-package.*not allowed'):
            n.validate('named-package', 'MPL-2.0', [MIT], ['MIT'])

    def test_license_file_and_crlf(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / 'terms.txt').write_bytes(b'line1\r\nline2\r')
            self.assertEqual(n.collect(d, 'terms.txt')[0]['text'], 'line1\nline2\n')
            with self.assertRaisesRegex(n.NoticesError, 'missing'):
                n.collect(d, 'missing')

    def test_inventory_boundaries_and_failures(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            packages = []
            for version in ('1', '2'):
                path = d / version
                path.mkdir()
                (path / 'LICENSE').write_text(MIT)
                packages.append({'id': version, 'name': 'p', 'version': version,
                                 'manifest_path': str(path / 'Cargo.toml'), 'license': 'MIT',
                                 'repository': 'https://example.test', 'license_file': None})
            meta = {'packages': packages, 'workspace_members': ['1']}
            def fake(cmd, cwd):
                return json.dumps(meta) if cmd[1] == 'metadata' else 'p v1\np v2\n'
            with mock.patch.object(n, 'cargo', side_effect=fake), mock.patch.object(n, 'ROOT', d.resolve()):
                components, first, _ = n.inventory('p', d, 't', [])
                self.assertEqual([c['version'] for c in components], ['2'])
                self.assertEqual(first[0]['version'], '1')
                components, first, _ = n.inventory('p', d / '1', 't', [])
                self.assertEqual(len(components), 2)
                self.assertFalse(first)
                bad = {'name': 'runtime', 'version': '1', 'source': 'system', 'license': 'MPL-2.0', 'texts': [{'path': 'LICENSE', 'text': MIT}]}
                with self.assertRaisesRegex(n.NoticesError, 'runtime'):
                    n.inventory('p', d, 't', [], [bad])
                for label in ('/absolute', '../escape'):
                    bad.update(license='MIT', texts=[{'path': label, 'text': MIT}])
                    with self.assertRaisesRegex(n.NoticesError, 'relative'):
                        n.inventory('p', d, 't', [], [bad])
            with mock.patch.object(n, 'cargo', side_effect=['unrecognised', json.dumps(meta)]):
                with self.assertRaisesRegex(n.NoticesError, 'unrecognised cargo tree'):
                    n.inventory('p', d, 't', [])

    def test_note_authors_notice_and_provenance(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / 'pkg').mkdir()
            (d / 'pkg' / 'NOTICE').write_text('Apache notice')
            (d / 'supp').write_text(MIT)
            policy = {'allowed': ['MIT'], 'supplements': [{'name': 'p', 'version': '1',
                      'commit': 'abc', 'note': 'Canonical text.', 'texts': [{'path': 'supp',
                      'url': 'https://example.test/text', 'sha256': n.digest(MIT)}]}]}
            (d / 'policy').write_text(json.dumps(policy))
            pkg = {'id': 'p', 'name': 'p', 'version': '1', 'manifest_path': str(d / 'pkg' / 'Cargo.toml'),
                   'license': 'MIT', 'repository': 'https://example.test', 'authors': ['A']}
            meta = {'packages': [pkg], 'workspace_members': []}
            def fake(cmd, cwd):
                return json.dumps(meta) if cmd[1] == 'metadata' else 'p v1\n'
            with mock.patch.object(n, 'POLICY', d / 'policy'), mock.patch.object(n, 'cargo', side_effect=fake):
                result = n.generate(binary='app', manifest_dir=d, triple='t', cargo_args=[], out_dir=d / 'out')
                notice = (d / 'out' / result['notices']['file']).read_text()
                self.assertIn('Canonical text.', notice)
                self.assertIn('Authors declared in Cargo.toml: A', notice)
                self.assertIn('NOTICE file: NOTICE', notice)
                record = json.loads((d / 'out' / result['inventory']['file']).read_text())['components'][0]['texts'][1]
                self.assertEqual((record['url'], record['commit']), ('https://example.test/text', 'abc'))
                pkg['authors'] = []
                n.generate(binary='app', manifest_dir=d, triple='t', cargo_args=[], out_dir=d / 'out')
                self.assertIn('Authors declared in Cargo.toml: none declared', (d / 'out' / result['notices']['file']).read_text())

    def test_cli_check_without_out(self):
        import sys
        with mock.patch.object(sys, 'argv', ['notices', 'check', '--binary', 'p', '--manifest-dir', '.', '--target', 't']), mock.patch.object(n, 'inventory') as inventory:
            n.main()
            inventory.assert_called_once()

    def test_feature_args(self):
        self.assertEqual(n.feature_args(['--features','server','--bin','x']),['--features','server'])
        with self.assertRaises(n.NoticesError):
            n.feature_args(['--bin'])

if __name__ == '__main__':

    unittest.main()

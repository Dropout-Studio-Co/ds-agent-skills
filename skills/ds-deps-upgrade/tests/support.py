"""Shared fixtures for the ds-deps-upgrade tests (standard library only)."""
from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest

SKILL_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(SKILL_DIR, rel))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


depup = load('depup', 'scripts/depup.py')


def write(path, content):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'w', encoding='utf-8') as handle:
        handle.write(content if isinstance(content, str) else json.dumps(content, indent=2) + '\n')


def sh(argv, cwd, check=True, env=None):
    full_env = dict(os.environ)
    full_env.update({'GIT_AUTHOR_NAME': 'fixture', 'GIT_AUTHOR_EMAIL': 'fixture@example.invalid',
                     'GIT_COMMITTER_NAME': 'fixture', 'GIT_COMMITTER_EMAIL': 'fixture@example.invalid',
                     'GIT_CONFIG_GLOBAL': os.devnull, 'GIT_CONFIG_NOSYSTEM': '1'})
    if env:
        full_env.update(env)
    proc = subprocess.run(argv, cwd=cwd, capture_output=True, text=True, env=full_env)
    if check and proc.returncode != 0:
        raise AssertionError('%s failed (%s): %s %s' % (argv, proc.returncode, proc.stdout, proc.stderr))
    return proc


def git_init(path):
    os.makedirs(path, exist_ok=True)
    sh(['git', 'init', '-q', '-b', 'main'], path)
    sh(['git', 'add', '-A'], path)
    sh(['git', 'commit', '-q', '-m', 'fixture', '--allow-empty'], path)


class TempCase(unittest.TestCase):
    """Isolated temp dir + isolated state root for every test."""

    def setUp(self):
        self.tmp = os.path.realpath(tempfile.mkdtemp(prefix='depup-test-'))
        self.state = os.path.join(self.tmp, 'state')
        self._env = {k: os.environ.get(k) for k in ('DEPUP_STATE_DIR', 'GIT_CONFIG_GLOBAL',
                                                   'GIT_CONFIG_NOSYSTEM', 'GIT_AUTHOR_NAME',
                                                   'GIT_AUTHOR_EMAIL', 'GIT_COMMITTER_NAME',
                                                   'GIT_COMMITTER_EMAIL')}
        os.environ.update({'DEPUP_STATE_DIR': self.state, 'GIT_CONFIG_GLOBAL': os.devnull,
                           'GIT_CONFIG_NOSYSTEM': '1', 'GIT_AUTHOR_NAME': 'fixture',
                           'GIT_AUTHOR_EMAIL': 'fixture@example.invalid', 'GIT_COMMITTER_NAME': 'fixture',
                           'GIT_COMMITTER_EMAIL': 'fixture@example.invalid'})

    def tearDown(self):
        for key, value in self._env.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        shutil.rmtree(self.tmp, ignore_errors=True)

    def cli(self, *argv):
        """Run depup; return (exit code, parsed JSON).

        DS_IMPL=rust runs this checkout's ``ds-skills`` binary's ``depup``
        subcommand instead of the in-process Python helper, so the same suite
        can exercise either implementation.
        """
        argv = [str(value) for value in argv]
        if os.environ.get('DS_IMPL') == 'rust':
            proc = subprocess.run([ds_binary(), 'depup'] + argv, capture_output=True, text=True)
            text = proc.stdout
            return proc.returncode, (json.loads(text) if text.strip().startswith(('{', '[')) else text)
        import contextlib
        import io
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = depup.main(list(argv))
        text = buffer.getvalue()
        return code, (json.loads(text) if text.strip().startswith(('{', '[')) else text)


REPO = os.path.dirname(os.path.dirname(SKILL_DIR))
CRATE = os.path.join(REPO, 'crates', 'ds-skills')
_BINARY = {}


def _unavailable(message):
    """Report a missing or broken binary: a skip outside CI, a failure inside it.

    CI has to prove this checkout ran, so a binary that cannot be built there is
    an error, never a quietly skipped test.
    """
    if os.environ.get('CI'):
        raise AssertionError(message)
    raise unittest.SkipTest(message)


def ds_binary():
    """This checkout's ds-skills binary, built once unless DS_SKILLS_BIN names one.

    The suite must exercise this checkout, so a missing ``DS_SKILLS_BIN`` builds
    ``crates/ds-skills`` instead of searching PATH for whatever ds-skills happens
    to be installed.
    """
    if 'path' in _BINARY:
        return _BINARY['path']
    given = os.environ.get('DS_SKILLS_BIN')
    if given:
        if not os.path.isfile(given):
            _unavailable('DS_SKILLS_BIN does not exist: %s' % given)
        _BINARY['path'] = given
        return given
    cargo = shutil.which('cargo')
    if not cargo:
        _unavailable('ds-skills failed to build: cargo is missing; install Rust from https://rustup.rs')
    built = subprocess.run([cargo, 'build', '--release', '--locked', '--manifest-path',
                            os.path.join(CRATE, 'Cargo.toml')], capture_output=True, text=True)
    binary = os.path.join(CRATE, 'target', 'release', 'ds-skills')
    if built.returncode != 0 or not os.path.isfile(binary):
        output = (built.stderr or built.stdout).strip()[-800:]
        _unavailable('ds-skills failed to build in %s: %s' % (CRATE, output))
    os.environ['DS_SKILLS_BIN'] = binary  # inherited by any child process
    _BINARY['path'] = binary
    return binary


def skip_in_rust(reason):
    """Skip a test that patches or calls Python internals when DS_IMPL=rust.

    Each skipped test has an equivalent Rust test under
    crates/ds-skills/tests/depup_*.rs (see the evidence mapping).
    """
    def decorate(target):
        if os.environ.get('DS_IMPL') == 'rust':
            return unittest.skipIf(True, reason)(target)
        return target
    return decorate



def js_monorepo(root):
    """npm workspaces monorepo with a mix of dependency kinds."""
    write(os.path.join(root, 'package.json'), {
        'name': 'mono', 'private': True, 'packageManager': 'npm@10.9.0',
        'workspaces': ['packages/*'], 'engines': {'node': '>=20'},
        'devDependencies': {'typescript': '^5.4.0', 'eslint': '^8.57.0', '@typescript-eslint/parser': '^7.0.0'},
        'overrides': {'semver': '7.6.0'},
        'scripts': {'postinstall': 'node scripts/setup.js', 'test': 'node --test'},
    })
    write(os.path.join(root, 'package-lock.json'), {'lockfileVersion': 3, 'packages': {}})
    write(os.path.join(root, 'packages', 'app', 'package.json'), {
        'name': '@mono/app', 'dependencies': {
            'react': '^18.2.0', 'react-dom': '^18.2.0', '@mono/lib': 'workspace:*',
            'local-thing': 'file:../../vendor/local-thing', 'gitdep': 'github:user/repo#v1',
            'next-canary': '15.0.0-canary.1', 'anything': '*', 'aliased': 'npm:lodash@^4.17.0'},
        'peerDependencies': {'react': '>=18'},
    })
    write(os.path.join(root, 'packages', 'lib', 'package.json'), {
        'name': '@mono/lib', 'version': '1.0.0', 'dependencies': {'uuid': '^9.0.0'}})
    write(os.path.join(root, '.nvmrc'), '20\n')
    write(os.path.join(root, '.npmrc'), '//registry.npmjs.org/:_authToken=SECRET-TOKEN-VALUE\n')
    write(os.path.join(root, '.github', 'workflows', 'ci.yml'), 'on: push\n')

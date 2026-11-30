"""Fresh-context review and planning tasks for ds-deps-upgrade (model- and harness-agnostic).

Tests cover prompt/parser strictness, prepare/record/unavailable flows, candidate binding,
reuse, tamper/tree-change detection, high-risk distinct-reviewer dossiers, and absence of
model/harness/CLI coupling. No test calls any model or external CLI.
"""
import hashlib
import json
import os
import re
import unittest

from tests.support import TempCase, depup, git_init, load, sh, skip_in_rust, write

tp = load('task_protocol_under_test', 'scripts/task_protocol.py')

GOOD = (
    'Looked at every hunk.\n%s\n{"verdict": "pass", "summary": "clean", "findings": '
    '[{"severity": "Nit", "file": "a.js", "line": 1, "summary": "naming", "scenario": "none"}]}\n%s\n'
    % (tp.RESULT_BEGIN, tp.RESULT_END)
)
FAIL_REVIEW = (
    'Found a bug.\n%s\n{"verdict": "fail", "summary": "broken import", "findings": '
    '[{"severity": "Important", "file": "src/a.js", "line": 4, "summary": "missing export", '
    '"scenario": "runtime TypeError"}]}\n%s\n'
    % (tp.RESULT_BEGIN, tp.RESULT_END)
)
PLAN = {
    'summary': 'Upgrade a 1 -> 2 in one batch.',
    'decisions': [{'decision': 'single batch', 'rationale': 'no coupled family'}],
    'steps': [{'id': 'batch-1', 'summary': 'npm install a@2', 'checks': ['npm test']}],
    'risks': [],
    'holds': [],
}
PLAN_TEXT = 'Plan follows.\n%s\n%s\n%s\n' % (tp.PLAN_BEGIN, json.dumps(PLAN), tp.PLAN_END)


class TaskProtocolUnitTests(TempCase):

    def test_protocol_module_has_no_model_or_harness_coupling(self):
        import ast
        with open(tp.__file__, encoding='utf-8') as handle:
            source = handle.read()
        tree = ast.parse(source)
        imports = {
            alias.name
            for node in ast.walk(tree)
            if isinstance(node, ast.Import)
            for alias in node.names
        } | {
            node.module
            for node in ast.walk(tree)
            if isinstance(node, ast.ImportFrom) and node.module
        }
        # The shared low-level helpers use stdlib subprocess to run read-only git/gh commands;
        # that is not model or harness coupling, and no model/harness CLI is referenced anywhere.
        self.assertIn('subprocess', imports)
        self.assertIn('json', imports)
        for forbidden in ('claude-opus', 'claude -p', 'opencode', 'deepseek',
                          'ANTHROPIC_API_KEY', 'PREFERRED', 'EFFORTS', 'class Router'):
            self.assertNotIn(forbidden, source, forbidden)
        for removed in ('Router', 'PREFERRED', 'HARNESS_CLI', 'EFFORTS', 'PLAN_EFFORT', 'REVIEW_EFFORT'):
            self.assertFalse(hasattr(tp, removed), removed)

    def test_result_parsing_is_strict(self):
        self.assertIsNone(tp.parse_result('no block')[0])
        placeholder = '%s\n{"verdict": "<pass|fail>", "findings": []}\n%s' % (tp.RESULT_BEGIN, tp.RESULT_END)
        self.assertIsNone(tp.parse_result(placeholder)[0], 'the prompt template never counts as a result')
        lying = '%s\n{"verdict": "pass", "findings": [{"severity": "Important", "summary": "bug"}]}\n%s' % (
            tp.RESULT_BEGIN, tp.RESULT_END)
        parsed, problem = tp.parse_result(lying)
        self.assertIsNone(problem)
        self.assertEqual(parsed['verdict'], 'fail')
        self.assertTrue(parsed['corrections'])

    def test_plan_parser_is_strict(self):
        self.assertIsNone(tp.parse_plan_result('no block')[0])
        prompt_template = tp.build_plan_prompt('plan', 'upgrade', '/repo', 'abc', '/ctx', '')
        self.assertIsNone(tp.parse_plan_result(prompt_template, 'plan')[0],
                          'the unfilled prompt template never counts as a completed plan')
        empty = dict(PLAN, steps=[])
        text = '%s\n%s\n%s' % (tp.PLAN_BEGIN, json.dumps(empty), tp.PLAN_END)
        self.assertIsNone(tp.parse_plan_result(text, 'plan')[0], 'a plan needs steps')
        self.assertIsNotNone(tp.parse_plan_result(text, 'architecture')[0], 'architecture needs decisions only')
        nodecision = '%s\n%s\n%s' % (tp.PLAN_BEGIN, json.dumps(dict(PLAN, decisions=[])), tp.PLAN_END)
        self.assertIsNone(tp.parse_plan_result(nodecision, 'architecture')[0])
        self.assertIsNone(tp.parse_result(PLAN_TEXT)[0], 'a plan never counts as a review result')

    def test_prompts_enforce_official_docs_and_major_migration_guides(self):
        plan_prompt = tp.build_plan_prompt('plan', 'upgrade', '/repo', 'abc', '/ctx', '')
        critical_prompt = tp.build_prompt(
            'critical', 'upgrade', '/repo', 'abc', 'def',
            {'code_diff': 'a', 'code_lines': 1, 'lock_diff': 'b', 'lock_lines': 1, 'stat': 'c'})
        for prompt in (plan_prompt, critical_prompt):
            lower = prompt.lower()
            self.assertIn('latest official documentation', lower)
            self.assertIn('every dependency', lower)
            self.assertIn('official migration guides', lower)
            self.assertIn('every major upgrade', lower)
            self.assertIn('held', lower)

    def test_prompts_enforce_cross_stack_compatibility_and_holds(self):
        plan_prompt = tp.build_plan_prompt('plan', 'upgrade', '/repo', 'abc', '/ctx', '')
        critical_prompt = tp.build_prompt(
            'critical', 'upgrade', '/repo', 'abc', 'def',
            {'code_diff': 'a', 'code_lines': 1, 'lock_diff': 'b', 'lock_lines': 1, 'stat': 'c'})
        for prompt in (plan_prompt, critical_prompt):
            lower = prompt.lower()
            self.assertIn('removed or incompatible internal or programmatic apis', lower)
            self.assertIn('peer or ecosystem mismatches', lower)
            self.assertIn('unfinished downstream framework or tool support', lower)
            self.assertIn('zero compatibility conflicts', lower)
            self.assertIn('hold any conflicting dependency', lower)
            self.assertIn('conflicting dependencies', lower)
            self.assertIn('reason', lower)


class DepupTaskCase(TempCase):

    def upgrade_run(self, name='repo'):
        root = os.path.join(self.tmp, name)
        write(os.path.join(root, 'package.json'), {'name': 'r', 'dependencies': {'a': '^1.0.0'}})
        write(os.path.join(root, 'package-lock.json'), {'lockfileVersion': 3, 'packages': {'a': '1.0.0'}})
        git_init(root)
        _, start = self.cli('run', 'start', '--repo', root, '--mode', 'upgrade')
        _, worktree = self.cli('run', 'worktree', start['run_ref'])
        wt = worktree['worktree']
        write(os.path.join(wt, 'package.json'), {'name': 'r', 'dependencies': {'a': '^2.0.0'}})
        write(os.path.join(wt, 'package-lock.json'), {'lockfileVersion': 3, 'packages': {'a': '2.0.0'}})
        sh(['git', 'add', '-A'], wt)
        sh(['git', 'commit', '-q', '-m', 'deps: a 1 -> 2'], wt)
        return start, wt

    def plan_run(self):
        root = os.path.join(self.tmp, 'repo')
        write(os.path.join(root, 'package.json'), {'name': 'r', 'dependencies': {'a': '^1.0.0'}})
        git_init(root)
        _, start = self.cli('run', 'start', '--repo', root, '--mode', 'plan')
        return start, root

    def handoff(self, text='scope: all-stable\noutdated: a 1.0.0 -> 2.0.0 (major)\ntoken=SECRET-TOKEN-VALUE\n'):
        path = os.path.join(self.tmp, 'handoff.md')
        write(path, text)
        return path

    def write_out(self, path, text):
        write(path, text)
        return path


class ReviewIntegrationTests(DepupTaskCase):

    def test_prepare_record_binds_receipt_and_reuses_completed_review(self):
        start, wt = self.upgrade_run()
        code, prep = self.cli('review', 'prepare', start['run_ref'], '--kind', 'critical', '--required')
        self.assertEqual(code, 0, prep)
        self.assertEqual(prep['status'], 'pending')
        self.assertTrue(os.path.isfile(prep['prompt_path']))
        review_dir = os.path.dirname(prep['entry'])
        with open(os.path.join(review_dir, 'lockfile.diff'), encoding='utf-8') as handle:
            self.assertIn('2.0.0', handle.read(), 'the lockfile diff is reviewed in full')
        with open(os.path.join(review_dir, 'code.diff'), encoding='utf-8') as handle:
            code_diff = handle.read()
        self.assertIn('package.json', code_diff)
        self.assertNotIn('package-lock.json', code_diff)

        out_file = self.write_out(prep['output_path'], GOOD)
        code, entry = self.cli('review', 'record', start['run_ref'], '--review-id', prep['id'],
                               '--output', out_file, '--reviewer', 'fresh-subagent-1')
        self.assertEqual(code, 0, entry)
        self.assertEqual((entry['status'], entry['verdict']), ('completed', 'pass'))
        self.assertNotIn('selected', entry)
        self.assertNotIn('next', entry)
        candidate = depup.git_state(wt)['head']
        self.assertTrue(depup.bound_evidence(start['run_dir'], entry['evidence'],
                                             start['run_ref'].split('/')[1], candidate,
                                             'critical-review', 'full-diff', 'pass'))
        code, again = self.cli('review', 'prepare', start['run_ref'], '--kind', 'critical')
        self.assertEqual(code, 0)
        self.assertTrue(again['reused'])
        self.assertEqual(again['verdict'], 'pass')

    def test_worktree_change_between_prepare_and_record_discards_result(self):
        start, wt = self.upgrade_run()
        _, prep = self.cli('review', 'prepare', start['run_ref'], '--kind', 'critical', '--required')
        write(os.path.join(wt, 'extra.txt'), 'mutated\n')
        out_file = self.write_out(prep['output_path'], GOOD)
        code, entry = self.cli('review', 'record', start['run_ref'], '--review-id', prep['id'],
                               '--output', out_file, '--reviewer', 'fresh-subagent-1')
        self.assertEqual(code, 0)
        self.assertEqual(entry['status'], 'unavailable')
        self.assertTrue(entry['tree_changed'])
        self.assertIn('changed since the review was prepared', entry['reason'])

    def test_invalid_review_output_marks_unavailable(self):
        start, _ = self.upgrade_run()
        _, prep = self.cli('review', 'prepare', start['run_ref'], '--kind', 'critical', '--required')
        out_file = self.write_out(prep['output_path'], 'no valid block here')
        code, entry = self.cli('review', 'record', start['run_ref'], '--review-id', prep['id'],
                               '--output', out_file, '--reviewer', 'fresh-subagent-1')
        self.assertEqual(code, 0)
        self.assertEqual(entry['status'], 'unavailable')
        self.assertIn('output invalid', entry['reason'])

    def test_unavailable_and_pending_required_review_prevent_pass(self):
        start, wt = self.upgrade_run()
        ref, run_dir = start['run_ref'], start['run_dir']
        _, prep = self.cli('review', 'prepare', ref, '--kind', 'security', '--subject', 'db', '--required')
        with open(start['journal'], encoding='utf-8') as handle:
            run_id = json.load(handle)['run_id']
        candidate = depup.git_state(wt)['head']
        write(os.path.join(run_dir, 'logs', 'tests.log'), 'pass\n')
        digest = hashlib.sha256(b'pass\n').hexdigest()
        write(os.path.join(run_dir, 'logs', 'tests.json'), {
            'run_id': run_id, 'candidate_head': candidate, 'kind': 'verification', 'subject': 'npm test',
            'result': 'pass', 'reviewer': 'runner', 'artifact': 'logs/tests.log', 'artifact_sha256': digest})
        for step in ('baseline', 'verify', 'review'):
            self.cli('run', 'step', ref, '--id', step, '--status', 'done')
        payload = {'status': 'PASS', 'verification': [{'check': 'tests', 'command': 'npm test', 'result': 'pass',
                                                       'log': 'logs/tests.log', 'evidence': 'logs/tests.json'}]}
        path = os.path.join(self.tmp, 'in.json')
        write(path, payload)
        # Pending required review on disk blocks PASS even if omitted from input.
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL')
        self.assertTrue(any('required review' in c for c in rep['corrections']), rep['corrections'])
        # Marking unavailable also blocks PASS.
        code, unavail = self.cli('review', 'unavailable', ref, '--review-id', prep['id'],
                                 '--reason', 'harness has no fresh-context mechanism')
        self.assertEqual((code, unavail['status']), (0, 'unavailable'))
        payload['reviews'] = [unavail]
        write(path, payload)
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL')
        with open(rep['summary'], encoding='utf-8') as handle:
            summary = handle.read()
        self.assertIn('## Reviews', summary)
        self.assertIn('harness has no fresh-context mechanism', summary)
        # A forged "completed" entry without a candidate-bound receipt cannot unlock PASS either.
        forged = dict(unavail, status='completed', verdict='pass', evidence='logs/tests.json')
        payload['reviews'] = [forged]
        write(path, payload)
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL')

    @skip_in_rust('calls depup.main directly and asserts SystemExit(2); '
                  'crates/ds-skills/tests/depup_diff.rs (argparse_usage_errors_match) covers it')
    def test_old_router_subcommands_are_gone(self):
        start, _ = self.upgrade_run()
        for argv in (
            ['review', 'run', start['run_ref'], '--kind', 'critical'],
            ['review', 'probe'],
            ['planning', 'run', start['run_ref'], '--context', self.handoff()],
        ):
            with self.subTest(argv):
                with self.assertRaises(SystemExit) as raised:
                    depup.main(argv)
                self.assertEqual(raised.exception.code, 2)

    def test_distinct_independent_and_security_reviews_satisfy_high_risk_dossier(self):
        start, wt = self.upgrade_run()
        ref, run_dir = start['run_ref'], start['run_dir']
        recorded = {}
        specs = (
            ('independent', 'db', 'fresh-independent-1', 'Independent assessment.\n' + GOOD),
            ('security', 'db', 'fresh-security-2', 'Security assessment.\n' + GOOD),
            ('critical', None, 'fresh-critical-3', GOOD),
        )
        for kind, subject, who, body in specs:
            args = ['review', 'prepare', ref, '--kind', kind, '--required']
            if subject:
                args += ['--subject', subject]
            _, prep = self.cli(*args)
            out_file = self.write_out(prep['output_path'], body)
            _, rec = self.cli('review', 'record', ref, '--review-id', prep['id'],
                              '--output', out_file, '--reviewer', who)
            recorded[kind] = rec
        self.assertNotEqual(recorded['independent']['reviewer_id'], recorded['security']['reviewer_id'])
        with open(start['journal'], encoding='utf-8') as handle:
            run_id = json.load(handle)['run_id']
        candidate = depup.git_state(wt)['head']
        write(os.path.join(run_dir, 'logs', 'tests.log'), 'pass\n')
        write(os.path.join(run_dir, 'logs', 'tests.json'), {
            'run_id': run_id, 'candidate_head': candidate, 'kind': 'verification', 'subject': 'npm test',
            'result': 'pass', 'reviewer': 'runner', 'artifact': 'logs/tests.log',
            'artifact_sha256': hashlib.sha256(b'pass\n').hexdigest()})
        for step in ('baseline', 'verify', 'review'):
            self.cli('run', 'step', ref, '--id', step, '--status', 'done')
        payload = {
            'status': 'PASS',
            'reviews': [recorded['independent'], recorded['security'], recorded['critical']],
            'verification': [{'check': 'tests', 'command': 'npm test', 'result': 'pass',
                              'log': 'logs/tests.log', 'evidence': 'logs/tests.json'}],
            'upgrades': [{'name': 'db', 'impact_tier': 'high', 'status': 'done'}],
            'risks': [{
                'name': 'db', 'summary': 'db', 'severity': 'high', 'disposition': 'proceed',
                'analysis': 'mapped', 'recovery': 'revert on owned branch',
                'sources': [{'name': 'guide', 'url': 'https://example.test', 'retrieved': '2026-11-03'}],
                'alternatives': ['stay'], 'controls': ['staged'],
                'reviews': [
                    {'type': 'independent', 'status': 'pass', 'evidence': recorded['independent']['evidence']},
                    {'type': 'security', 'status': 'pass', 'evidence': recorded['security']['evidence']},
                ],
            }],
        }
        path = os.path.join(self.tmp, 'in.json')
        write(path, payload)
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PASS', rep['corrections'])

    def test_duplicate_reviewer_or_body_cannot_satisfy_high_risk_dossier(self):
        for case_name, reviewers, bodies in (
            ('same-reviewer', ('same-agent', 'same-agent'), ('Ind.\n' + GOOD, 'Sec.\n' + GOOD)),
            ('same-body', ('ind-agent', 'sec-agent'), (GOOD, GOOD)),
        ):
            with self.subTest(case_name):
                start, wt = self.upgrade_run('repo-' + case_name)
                ref, run_dir = start['run_ref'], start['run_dir']
                recs = {}
                for (kind, who, body) in (('independent', reviewers[0], bodies[0]),
                                          ('security', reviewers[1], bodies[1])):
                    _, prep = self.cli('review', 'prepare', ref, '--kind', kind, '--subject', 'db', '--required')
                    out_file = self.write_out(prep['output_path'], body)
                    _, recs[kind] = self.cli('review', 'record', ref, '--review-id', prep['id'],
                                             '--output', out_file, '--reviewer', who)
                with open(start['journal'], encoding='utf-8') as handle:
                    run_id = json.load(handle)['run_id']
                candidate = depup.git_state(wt)['head']
                write(os.path.join(run_dir, 'logs', 'tests.log'), 'pass\n')
                write(os.path.join(run_dir, 'logs', 'tests.json'), {
                    'run_id': run_id, 'candidate_head': candidate, 'kind': 'verification', 'subject': 'npm test',
                    'result': 'pass', 'reviewer': 'runner', 'artifact': 'logs/tests.log',
                    'artifact_sha256': hashlib.sha256(b'pass\n').hexdigest()})
                for step in ('baseline', 'verify', 'review'):
                    self.cli('run', 'step', ref, '--id', step, '--status', 'done')
                payload = {
                    'status': 'PASS',
                    'reviews': [recs['independent'], recs['security']],
                    'verification': [{'check': 'tests', 'command': 'npm test', 'result': 'pass',
                                      'log': 'logs/tests.log', 'evidence': 'logs/tests.json'}],
                    'upgrades': [{'name': 'db', 'impact_tier': 'high', 'status': 'done'}],
                    'risks': [{
                        'name': 'db', 'summary': 'db', 'severity': 'high', 'disposition': 'proceed',
                        'analysis': 'mapped', 'recovery': 'revert on owned branch',
                        'sources': [{'name': 'guide', 'url': 'https://example.test', 'retrieved': '2026-11-03'}],
                        'alternatives': ['stay'], 'controls': ['staged'],
                        'reviews': [
                            {'type': 'independent', 'status': 'pass', 'evidence': recs['independent']['evidence']},
                            {'type': 'security', 'status': 'pass', 'evidence': recs['security']['evidence']},
                        ],
                    }],
                }
                path = os.path.join(self.tmp, 'in-%s.json' % case_name)
                write(path, payload)
                _, rep = self.cli('report', ref, '--input', path)
                self.assertEqual(rep['status'], 'PARTIAL', 'duplicate %s must not pass' % case_name)

    def test_rerun_cannot_erase_failed_review_or_leave_stale_receipt(self):
        start, wt = self.upgrade_run()
        ref, run_dir = start['run_ref'], start['run_dir']
        _, prep = self.cli('review', 'prepare', ref, '--kind', 'critical')  # non-required
        out_file = self.write_out(prep['output_path'], FAIL_REVIEW)
        _, failed = self.cli('review', 'record', ref, '--review-id', prep['id'],
                             '--output', out_file, '--reviewer', 'rev-1')
        self.assertEqual(failed['verdict'], 'fail')
        # Rerun and leave pending: failure must still block PASS and stale receipt must be removed.
        _, rerun = self.cli('review', 'prepare', ref, '--kind', 'critical', '--rerun')
        self.assertTrue(rerun.get('prior_failed'))
        self.assertFalse(os.path.exists(os.path.join(os.path.dirname(rerun['entry']), 'receipt.json')))
        with open(start['journal'], encoding='utf-8') as handle:
            run_id = json.load(handle)['run_id']
        candidate = depup.git_state(wt)['head']
        write(os.path.join(run_dir, 'logs', 'tests.log'), 'pass\n')
        write(os.path.join(run_dir, 'logs', 'tests.json'), {
            'run_id': run_id, 'candidate_head': candidate, 'kind': 'verification', 'subject': 'npm test',
            'result': 'pass', 'reviewer': 'runner', 'artifact': 'logs/tests.log',
            'artifact_sha256': hashlib.sha256(b'pass\n').hexdigest()})
        for step in ('baseline', 'verify', 'review'):
            self.cli('run', 'step', ref, '--id', step, '--status', 'done')
        payload = {'status': 'PASS', 'verification': [{'check': 'tests', 'command': 'npm test', 'result': 'pass',
                                                       'log': 'logs/tests.log', 'evidence': 'logs/tests.json'}]}
        path = os.path.join(self.tmp, 'in-rerun.json')
        write(path, payload)
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL', 'rerunning a failed review to pending must not clear failure')

    def test_prompt_file_refused_as_output_and_required_persists_across_commits(self):
        start, wt = self.upgrade_run()
        ref, run_dir = start['run_ref'], start['run_dir']
        _, prep = self.cli('review', 'prepare', ref, '--kind', 'critical', '--required')
        code, refused = self.cli('review', 'record', ref, '--review-id', prep['id'],
                                 '--output', prep['prompt_path'], '--reviewer', 'rev-1')
        self.assertEqual(code, 1)
        self.assertIn('prompt.md', refused['error'])
        # Commit C2 without re-running required critical review: report must still block PASS.
        write(os.path.join(wt, 'extra.txt'), 'c2\n')
        sh(['git', 'add', '-A'], wt)
        sh(['git', 'commit', '-q', '-m', 'second commit'], wt)
        with open(start['journal'], encoding='utf-8') as handle:
            run_id = json.load(handle)['run_id']
        c2 = depup.git_state(wt)['head']
        write(os.path.join(run_dir, 'logs', 'tests.log'), 'pass\n')
        write(os.path.join(run_dir, 'logs', 'tests.json'), {
            'run_id': run_id, 'candidate_head': c2, 'kind': 'verification', 'subject': 'npm test',
            'result': 'pass', 'reviewer': 'runner', 'artifact': 'logs/tests.log',
            'artifact_sha256': hashlib.sha256(b'pass\n').hexdigest()})
        for step in ('baseline', 'verify', 'review'):
            self.cli('run', 'step', ref, '--id', step, '--status', 'done')
        payload = {'status': 'PASS', 'verification': [{'check': 'tests', 'command': 'npm test', 'result': 'pass',
                                                       'log': 'logs/tests.log', 'evidence': 'logs/tests.json'}]}
        path = os.path.join(self.tmp, 'in-c2.json')
        write(path, payload)
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL', 'required review on C1 must not vanish on C2')

    def test_review_prepare_context_change_invalidates_reuse(self):
        start, _ = self.upgrade_run()
        ref = start['run_ref']
        ctx1 = self.handoff('dossier v1: initial analysis\n')
        _, prep = self.cli('review', 'prepare', ref, '--kind', 'security', '--subject', 'db',
                           '--context', ctx1, '--required')
        out_file = self.write_out(prep['output_path'], GOOD)
        _, rec = self.cli('review', 'record', ref, '--review-id', prep['id'],
                          '--output', out_file, '--reviewer', 'sec-1')
        self.assertEqual((rec['status'], rec['verdict']), ('completed', 'pass'))
        _, same = self.cli('review', 'prepare', ref, '--kind', 'security', '--subject', 'db',
                           '--context', ctx1)
        self.assertTrue(same.get('reused'), 'identical context should reuse completed review')
        ctx2 = self.handoff('dossier v2: updated risk controls\n')
        _, changed = self.cli('review', 'prepare', ref, '--kind', 'security', '--subject', 'db',
                              '--context', ctx2)
        self.assertFalse(changed.get('reused'), 'updated context must invalidate stale review reuse')
        self.assertEqual(changed['status'], 'pending')

    def test_report_auto_populates_disk_reviews_even_on_partial(self):
        start, _ = self.upgrade_run()
        ref = start['run_ref']
        _, prep = self.cli('review', 'prepare', ref, '--kind', 'critical', '--required')
        out_file = self.write_out(prep['output_path'], GOOD)
        self.cli('review', 'record', ref, '--review-id', prep['id'],
                 '--output', out_file, '--reviewer', 'fresh-crit-1')
        path = os.path.join(self.tmp, 'partial.json')
        write(path, {'status': 'PARTIAL'})
        _, rep = self.cli('report', ref, '--input', path)
        self.assertEqual(rep['status'], 'PARTIAL')
        with open(rep['report'], encoding='utf-8') as handle:
            report = json.load(handle)
        self.assertEqual([(r['kind'], r['verdict']) for r in report['reviews']], [('critical', 'pass')])
        with open(rep['summary'], encoding='utf-8') as handle:
            summary = handle.read()
        self.assertIn('## Reviews', summary)
        self.assertIn('fresh-crit-1', summary)


class PlanningIntegrationTests(DepupTaskCase):

    def test_planning_prepare_record_redacts_handoff_and_reuses(self):
        start, root = self.plan_run()
        code, prep = self.cli('planning', 'prepare', start['run_ref'], '--context', self.handoff())
        self.assertEqual((code, prep['status']), (0, 'pending'))
        self.assertEqual(prep['target'], root)
        plan_dir = os.path.dirname(prep['entry'])
        with open(os.path.join(plan_dir, 'prompt.md'), encoding='utf-8') as handle:
            prompt = handle.read()
        self.assertIn(os.path.join(plan_dir, 'context.md'), prompt)
        self.assertIn('Do not edit or create files', prompt)
        with open(os.path.join(plan_dir, 'context.md'), encoding='utf-8') as handle:
            context = handle.read()
        self.assertIn('a 1.0.0 -> 2.0.0', context)
        self.assertNotIn('SECRET-TOKEN-VALUE', context, 'handoff is redacted')

        out_file = self.write_out(prep['output_path'], PLAN_TEXT)
        code, entry = self.cli('planning', 'record', start['run_ref'], '--plan-id', prep['id'],
                               '--output', out_file, '--planner', 'fresh-planner-1')
        self.assertEqual((code, entry['status']), (0, 'completed'))
        self.assertEqual(entry['plan']['steps'][0]['id'], 'batch-1')
        self.assertTrue(os.path.isfile(os.path.join(plan_dir, 'receipt.json')))
        self.assertTrue(depup.git_state(root)['clean'])

        _, again = self.cli('planning', 'prepare', start['run_ref'], '--context', self.handoff())
        self.assertTrue(again['reused'])

    def test_checkout_change_during_planning_is_discarded_and_reported(self):
        start, root = self.plan_run()
        _, prep = self.cli('planning', 'prepare', start['run_ref'], '--context', self.handoff())
        write(os.path.join(root, 'stray.txt'), 'x')
        out_file = self.write_out(prep['output_path'], PLAN_TEXT)
        _, entry = self.cli('planning', 'record', start['run_ref'], '--plan-id', prep['id'],
                            '--output', out_file, '--planner', 'fresh-planner-1')
        self.assertEqual(entry['status'], 'unavailable')
        self.assertTrue(entry['tree_changed'])
        self.assertNotIn('plan', entry)
        _, rep = self.cli('report', start['run_ref'])
        with open(rep['report'], encoding='utf-8') as handle:
            report = json.load(handle)
        self.assertFalse(report['rollback']['user_checkout_untouched'])
        self.assertTrue(any('user checkout changed' in c for c in rep['corrections']))

    def test_architecture_task_and_report_summary(self):
        start, wt = self.upgrade_run()
        code, refused = self.cli('planning', 'prepare', start['run_ref'], '--kind', 'architecture',
                                 '--context', self.handoff())
        self.assertEqual(code, 1)
        self.assertIn('--subject', refused['error'])
        _, prep = self.cli('planning', 'prepare', start['run_ref'], '--kind', 'architecture',
                           '--subject', 'db', '--context', self.handoff())
        out_file = self.write_out(prep['output_path'], PLAN_TEXT)
        _, arch = self.cli('planning', 'record', start['run_ref'], '--plan-id', prep['id'],
                           '--output', out_file, '--planner', 'fresh-architect')
        self.assertEqual((arch['status'], arch['target']), ('completed', wt))
        path = os.path.join(self.tmp, 'in.json')
        write(path, {'status': 'PARTIAL', 'planning': []})
        _, rep = self.cli('report', start['run_ref'], '--input', path)
        with open(rep['report'], encoding='utf-8') as handle:
            report = json.load(handle)
        self.assertEqual([p['kind'] for p in report['planning']], ['architecture'])
        with open(rep['summary'], encoding='utf-8') as handle:
            summary = handle.read()
        self.assertIn('## Architecture and planning', summary)
        self.assertIn('architecture db: completed — fresh-architect', summary)

    def test_planning_unavailable_and_dirty_tree_changes_reuse_key(self):
        start, root = self.plan_run()
        _, prep = self.cli('planning', 'prepare', start['run_ref'], '--context', self.handoff())
        code, entry = self.cli('planning', 'unavailable', start['run_ref'], '--plan-id', prep['id'],
                               '--reason', 'no fresh context available')
        self.assertEqual((code, entry['status']), (0, 'unavailable'))
        _, rep = self.cli('report', start['run_ref'])
        with open(rep['summary'], encoding='utf-8') as handle:
            summary = handle.read()
        self.assertIn('plan upgrade: unavailable — no fresh context available', summary)
        write(os.path.join(root, 'package.json'), {'name': 'r', 'dependencies': {'a': '^1.5.0'}})
        _, second = self.cli('planning', 'prepare', start['run_ref'], '--context', self.handoff())
        self.assertNotEqual(prep['id'], second['id'], 'uncommitted work changes the reuse key')


if __name__ == '__main__':
    unittest.main()

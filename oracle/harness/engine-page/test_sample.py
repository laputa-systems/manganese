"""Controls for the small paired browser sample."""
import hashlib
import json
from contextlib import nullcontext
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from sample import Basis, Document, Outcome, Pair, Relation, capture, grade, run, select


class SampleTests(unittest.TestCase):
    def test_first_required_document_includes_observations(self):
        with tempfile.TemporaryDirectory() as directory:
            engine = Path(directory)
            (engine / '.work').mkdir()
            conf = engine / 'conformance'
            conf.mkdir()
            (conf / 'web.tsv').write_text('dom/a\tunit\ttestharness\ncss/b\tunit\treftest\n')

            def write_target(name, rows):
                data = f'{name}-v1\tpin\tbrowser\ttarget\n{rows}'.encode()
                (engine / '.work' / f'{name}.tsv').write_bytes(data)
                digest = hashlib.sha1(f'blob {len(data)}\0'.encode() + data).hexdigest()
                (conf / f'{name}.digest').write_text(digest)

            write_target('wpt', 'dom/a/a.html\tobserve\t0078\n'
                         'dom/a/b.html\tobserve\t0061\n'
                         'dom/a/b.html\tstandard\t00620063\n'
                         'dom/a/c.html\thydrogen\t0065\n')
            write_target('wpt-ref', 'css/b/a.html\tobserve\tmatch\tcss/b/ref.html\n'
                         'css/b/b.html\thydrogen\tmismatch\tcss/b/ref.html\n')
            self.assertEqual(select(engine, 'pin'), {
                'dom/a': Document('dom/a/b.html', {'a': Basis.OBSERVE, 'bc': Basis.STANDARD}),
                'css/b': Pair('css/b/b.html', Relation.MISMATCH, 'css/b/ref.html')})
            with self.assertRaisesRegex(ValueError, 'wrong pin'):
                select(engine, 'other')
            (engine / '.work/wpt.tsv').write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'wrong target digest'):
                select(engine, 'pin')

    def test_exact_names_and_statuses(self):
        doc = Document('p', {'one': Basis.HYDROGEN, 'two': Basis.STANDARD, 'extra': Basis.OBSERVE})
        rows = [['one', 0], ['two', 1], ['extra', 0]]
        complete = grade(doc, {'harness': 0, 'cases': rows})
        self.assertEqual(complete.outcome, Outcome.COMPLETE)
        self.assertEqual(complete.passes, 1)
        self.assertEqual(json.loads(complete.details), {'PASS': 1, 'FAIL': 1})
        self.assertEqual(complete, grade(doc, {'harness': 0, 'cases': rows[::-1]}))
        swapped = [['one', 1], ['two', 0], ['extra', 0]]
        self.assertNotEqual(complete, grade(doc, {'harness': 0, 'cases': swapped}))
        for cases in [rows[:2], rows + [['new', 0]], rows + rows, [*rows[:2], ['other', 0]]]:
            incomplete = grade(doc, {'harness': 0, 'cases': cases})
            self.assertEqual((incomplete.outcome, incomplete.passes), (Outcome.INCOMPLETE, 0))
        self.assertEqual(grade(doc, {'harness': 1, 'cases': rows}).outcome, Outcome.INCOMPLETE)

    def test_mismatch_needs_different_screenshots(self):
        pair = Pair('test', Relation.MISMATCH, 'ref')
        with patch('capture.visit', return_value=nullcontext('page')), patch('journey.screenshot',
                side_effect=['same', 'same', 'first', 'second']):
            self.assertEqual(run(None, '', pair).outcome, Outcome.MISS)
            self.assertEqual(run(None, '', pair).outcome, Outcome.MATCH)

    def test_missing_documents_never_earn_credit(self):
        doc = Document('page', {'one': Basis.HYDROGEN})
        for message, kind in [('unexpected end of file', Outcome.DISCONNECTED), ('timed out', Outcome.TIMEOUT),
                              ('unsupported page feature', Outcome.UNSUPPORTED), ('unknown', Outcome.FAILED)]:
            failure = capture.NavigationError({'errorText': message})
            with patch('sample.script', side_effect=failure):
                self.assertEqual(run(None, '', doc).outcome, kind)
                failure.cleanup_failed = True
                with self.assertRaises(capture.NavigationError):
                    run(None, '', doc)


if __name__ == '__main__':
    unittest.main()

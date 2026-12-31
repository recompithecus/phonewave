"""Offline checks for the internal evidence-to-rows contract."""

from pathlib import Path
import sys
from types import MappingProxyType
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from inventory_projection import project


class InventoryProjection(unittest.TestCase):
    def test_one_shot_order(self):
        names = ('monitor', 'dial', 'keys', 'speaker')
        rows = project(iter(names), {'monitor': 'alpha', 'dial': 'beta', 'keys': 'gamma'},
                       {'dial': 'beta', 'keys': None})
        self.assertEqual([r['function'] for r in rows], list(names))
        self.assertEqual([r['association'] for r in rows],
                         ['unlinked', 'linked', 'unresolved', 'not listed'])

    def test_second_layout(self):
        instances = MappingProxyType({'feed': (4, 2), 'light': (4, 3)})
        targets = {'light': (4, 3), 'feed': (4, 3), 'meter': (5, 6)}
        self.assertEqual(project(('light', 'feed', 'meter'), instances, targets), [
            dict(function='light', instance='observed', association='linked'),
            dict(function='feed', instance='observed', association='unresolved'),
            dict(function='meter', instance='not listed', association='unresolved'),
        ])

    def test_empty_is_not_missing(self):
        self.assertEqual(project(['a'], {}, {}), [
            dict(function='a', instance='not listed', association='not listed')])
        self.assertEqual(project(iter(['a'])), [
            dict(function='a', instance='unknown', association='unknown')])

    def test_invalid_evidence_loses_no_rows(self):
        names = ('a', 'b')
        unknown = [dict(function=n, instance='unknown', association='unknown') for n in names]
        for instances, links in ((None, {}), ({}, None), ([], {}), ({'extra': 1}, {}),
                                 ({}, {'extra': None}), ({'a': 1, 'b': 1}, {})):
            with self.subTest(instances=instances, links=links):
                self.assertEqual(project(iter(names), instances, links), unknown)
        self.assertEqual(project(('a', 'a'), {}, {}), [unknown[0], unknown[0]])

    def test_malformed_identities_do_not_publish_partial_results(self):
        class Broken:
            def __hash__(self):
                raise RuntimeError('invalid token')

        for value in ([], {}, ([],), float('nan'), Broken(), None):
            instances = {'a': 1, 'b': value}
            for left, right in [(instances, {'a': 1}), ({'a': 1}, instances)]:
                if right is instances and value is None:
                    continue  # An explicitly unresolved target is valid.
                with self.subTest(value=value):
                    self.assertEqual(project(['a', 'b'], left, right), [
                        dict(function=n, instance='unknown', association='unknown') for n in 'ab'])


if __name__ == '__main__':
    unittest.main()

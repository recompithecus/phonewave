"""No nft, systemd or network calls: inspect transactions and simulate readback."""
import sys
from pathlib import Path
from unittest import TestCase, main

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from usb_input import boundary, Endpoint, Grant
from input_policy import USB, service, role, LINK


class Input(TestCase):
    def setUp(self):
        self.a = service('ssh', '172.16.42.14', 22)
        self.b = service('fixture', '172.16.42.14', 18083)
        self.slots = {'grant_ssh': [], 'grant_fixture': []}

    def apply(self, commands):
        for line in commands.splitlines():
            verb, kind, family, table, slot, *rule = line.split()
            self.assertEqual((family, table), ('inet', 'usb_local'))
            if (verb, kind) == ('flush', 'chain'):
                self.slots[slot].clear()
            else:
                self.assertEqual((verb, kind), ('add', 'rule'))
                self.slots[slot].append(' '.join(rule))

    def test_default_without_other_table(self):
        self.assertEqual(boundary('fixture1'), '''create table inet usb_local
table inet usb_local {
 chain link_role { }
 chain usb_only {
  jump link_role
  drop
 }
 chain inbound {
  type filter hook input priority -50; policy accept;
  iifname "fixture1" jump usb_only
 }
}
''')
        self.assertNotIn('usb_ssh', USB)
        self.assertNotIn('tcp dport', USB)
        self.assertIn('chain grant_ssh { }', USB)
        self.assertIn('jump grant_ssh\n  drop', USB)
        self.assertEqual(USB.count(' accept\n'), 2)
        self.assertIn('meta nfproto ipv4 udp dport 67 accept', USB)
        self.assertNotIn('grant_',role(*LINK))

    def test_lifecycle_and_separate_owners(self):
        self.apply(self.b.enable())
        self.apply(self.a.enable())
        self.apply(self.a.enable())
        self.assertEqual(self.slots['grant_ssh'], [
            'ip saddr 172.16.42.14 ip daddr 172.16.42.1 tcp dport 22 accept',
            'ip6 saddr fd42::2 ip6 daddr fd42::1 tcp dport 22 accept'])
        self.apply(self.a.revoke())
        self.apply(self.a.revoke())
        self.assertEqual(self.slots['grant_ssh'], [])
        self.assertEqual(tuple(self.slots['grant_fixture']), self.b.rules())
        self.apply(self.b.revoke())
        self.assertFalse(any(self.slots.values()))

    def test_stale_or_broadened_readback_fails(self):
        def listing(lines):
            return '\n'.join(['table inet usb_local {', ' chain grant_ssh {', *lines, ' }', '}'])
        self.assertTrue(self.a.matches(listing([]), False))
        self.assertTrue(self.a.matches(listing(self.a.rules()), True))
        self.assertFalse(self.a.matches(listing(self.a.rules()), False))
        for bad in ([], ['accept'], self.b.rules(), self.a.rules() + ('return',)):
            self.assertFalse(self.a.matches(listing(bad), True))

    def test_invalid_inputs(self):
        for malformed in ('', 'a*', 'dev\n', 'a"; drop', 'x'*16):
            with self.assertRaises(ValueError): boundary(malformed)
        for name in ('', 's;', 'a b', 'A'):
            with self.assertRaises(ValueError): boundary('if1', (name,))
        for address in ('::1', 'fd42::1', '192.0.2.0/24', '224.0.0.1', '0.0.0.0', 'x\naccept'):
            with self.assertRaises(ValueError): service('owner', address, 2200)
        for port in (False, 0, -1, 65536, '22'):
            with self.assertRaises(ValueError): service('owner', '192.0.2.2', port)
        with self.assertRaises(ValueError): Grant('owner', ())
        with self.assertRaises(ValueError): Endpoint('fd42::2','fd42::1','all',2).rule()

    def test_guard_against_unconditional_service_return(self):
        here = Path(__file__).parent
        for name in ('input_policy.py','boundary.nft','guest.py','reverse.py'):
            text = (here/name).read_text()
            self.assertNotIn('tcp dport 22 return', text)
            self.assertNotIn('iifname "usb0" tcp dport 22 accept', text)


if __name__ == '__main__':
    main(verbosity=2)

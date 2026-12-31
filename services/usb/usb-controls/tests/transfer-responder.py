"""Native only: run with the pinned upstream tests on PYTHONPATH."""

import resource
import select
import struct
import time
import unittest

from mtp_host import DATA, FFS_DISABLE, RD_BUFFER, TIMEOUT, FakeUsb, Host, OK, parse_array, parse_string
from transfer_fixture import TransferFixture


class UploadUsb(FakeUsb):
    def drain(self, quiet=0.3):
        # Host.cancel normally discards bulk replies. A cancelled SendObject
        # must not send a completion response, even if GetDeviceStatus is OK.
        if select.select([self.eps[1]], [], [], quiet)[0]:
            raise AssertionError('unexpected bulk response after upload cancellation')


class Connected(TransferFixture):
    def setUp(self):
        super().setUp()
        self.staging = self.parent / "staging"
        self.staging.mkdir(mode=0o700)
        self.invoke()
        usb = self.usb = UploadUsb()
        self.addCleanup(usb.cleanup)
        # Keep upstream's private logs and IPC queue, but use the adapter's
        # unmodified config and put its four socket endpoints in the fixture.
        usb.conf = str(self.config)
        usb.env['UMTP_TEST_DIR'] = str(self.function)
        default_path = usb.path
        usb.path = lambda name: str(self.function / name) if name.startswith('ep') else default_path(name)
        if self._testMethodName == "test_cancel_refused_tail":
            import mtp_host
            from unittest.mock import patch
            with patch.object(mtp_host, "UMTPRD", "./drain-probe"):
                usb.start()
        else:
            usb.start()
        host = self.host = Host(usb)
        self.assertEqual(host.open_session(), OK)
        self.storage, = host.storage_ids()
        self.assertFalse(host.names(self.storage))

    def finish(self, connected=True):
        if connected:
            self.assertEqual(self.host.close_session(), OK)
        self.assertEqual(self.usb.stop(), 0)
        for index in range(4):
            (self.function / f'ep{index}').unlink()
        self.invoke('remove')

    def roundtrip(self, name, payload):
        code, handle = self.host.upload(self.storage, name, payload)
        self.assertEqual(code, OK)
        self.assertEqual(self.host.names(self.storage)[name], handle)
        self.assertEqual((self.export / name).read_bytes(), payload)
        self.assertEqual(self.host.download(handle), (OK, payload))


class RoundTrip(Connected):
    def test_only_export(self):
        payload = b'offline transfer\n'
        self.roundtrip('transfer.txt', payload)
        self.finish()
        self.assertEqual((self.export / 'transfer.txt').read_bytes(), payload)

    def test_unicode(self):
        for name in ('été.txt', '写真.jpg', '📷.bin'):
            with self.subTest(name=name):
                self.roundtrip(name, name.encode('utf-8'))
        self.finish()

    def first_block(self):
        # Match the pinned responder's receive buffer. Withhold the remainder
        # and wait for a real write before sending Cancel on the control pipe.
        path = self.export / 'interrupted.bin'
        payload = bytes(range(256)) * 128
        code, _ = self.host.send_object_info(self.storage, path.name, len(payload))
        self.assertEqual(code, OK)
        self.host.send_command(0x100D)
        header = struct.pack('<IHHI', len(payload) + 12, DATA, 0x100D, self.host.tx)
        prefix = payload[:RD_BUFFER - len(header)]
        self.assertLess(len(prefix), len(payload))
        self.usb.eps[2].sendall(header + prefix)
        deadline = time.monotonic() + TIMEOUT
        while not any(p.stat().st_size >= len(prefix) for p in self.staging.iterdir()):
            if time.monotonic() >= deadline:
                self.fail('no first block before cancellation')
            time.sleep(0.005)
        self.assertFalse(path.exists())
        return path, prefix, payload

    def partial(self, expected):
        item, = self.staging.iterdir()
        self.assertEqual(item.stat().st_mode & 0o777, 0o600)
        self.assertEqual(item.read_bytes(), expected)

    def test_cancel_after_first_block(self):
        path, prefix, payload = self.first_block()
        self.host.cancel()
        self.assertFalse(path.exists())
        self.partial(prefix)
        self.assertFalse(self.host.names(self.storage))
        self.assertNotEqual(self.host.operation(0x100D, data=b'retry')[0], OK)
        self.roundtrip(path.name, payload)
        self.finish()
        self.partial(prefix)
        self.assertEqual(path.read_bytes(), payload)

    def test_disconnect(self):
        path, prefix, _ = self.first_block()
        self.usb.ffs_event(FFS_DISABLE)
        self.usb.drain()
        self.finish(connected=False)
        self.assertFalse(path.exists())
        self.partial(prefix)

    def test_metadata_does_not_replace(self):
        self.roundtrip('saved', b'original')
        self.assertNotEqual(self.host.send_object_info(self.storage, 'saved', 4)[0], OK)
        self.assertEqual((self.export / 'saved').read_bytes(), b'original')
        self.assertNotEqual(self.host.operation(0x100D, data=b'next')[0], OK)
        self.finish()
        self.assertEqual((self.export / 'saved').read_bytes(), b'original')
        self.assertFalse(list(self.staging.iterdir()))

    def test_late_collision(self):
        path, prefix, payload = self.first_block()
        path.write_bytes(b'original')
        self.usb.bulk_out(payload[len(prefix):])
        self.assertNotEqual(self.host.receive()[0], OK)
        self.finish()
        self.assertEqual(path.read_bytes(), b'original')
        self.partial(payload)

    def test_short_read(self):
        self.assertEqual(self.host.send_object_info(self.storage, 'short', 100)[0], OK)
        self.host.send_command(0x100D)
        self.usb.bulk_out(struct.pack('<IHHI', 112, DATA, 0x100D, self.host.tx) + b'only')
        self.assertEqual(self.host.receive()[0], 0x2007)
        self.assertFalse(self.host.names(self.storage))
        self.assertNotEqual(self.host.operation(0x100D, data=b'retry')[0], OK)
        self.roundtrip('short', b'fresh')
        self.finish()
        self.partial(b'only')

    def test_lengths_and_transaction(self):
        self.assertNotEqual(self.host.send_object_info(self.storage, 'unknown', 0xffffffff)[0], OK)
        for size, tx, payload in ((14, 0, b'xx'), (13, 1, b'x'), (13, 0, b'xx')):
            self.assertEqual(self.host.send_object_info(self.storage, 'bad', 1)[0], OK)
            self.host.send_command(0x100D)
            self.usb.bulk_out(struct.pack('<IHHI', size, DATA, 0x100D, self.host.tx + tx) + payload)
            self.assertNotEqual(self.host.receive()[0], OK)
            self.assertFalse((self.export / 'bad').exists())
        self.roundtrip('empty', b'')
        self.roundtrip('aligned', b'x' * (RD_BUFFER - 12))
        self.finish()

    def test_file_limit_not_enospc(self):
        # Applies only to this test child. The native shim ignores SIGXFSZ.
        limit = 16384
        resource.prlimit(self.usb.process.pid, resource.RLIMIT_FSIZE, (limit, limit))
        self.assertEqual(self.host.upload(self.storage, 'too-big', b'x' * (limit + 100))[0], 0x200c)
        self.assertFalse(self.host.names(self.storage))
        self.roundtrip('small', b'ok')
        self.finish()
        self.partial(b'x' * limit)

    def test_unsafe_staging(self):
        self.staging.chmod(0o755)
        self.assertNotEqual(self.host.send_object_info(self.storage, 'bad', 1)[0], OK)
        self.staging.rmdir()
        self.staging.symlink_to(self.export)
        self.assertNotEqual(self.host.send_object_info(self.storage, 'bad', 1)[0], OK)
        self.staging.unlink()
        self.assertNotEqual(self.host.send_object_info(self.storage, 'bad', 1)[0], OK)
        self.assertFalse(list(self.export.iterdir()))
        self.finish()

    def test_no_mutations(self):
        code, _, dataset = self.host.operation(0x1001)
        self.assertEqual(code, OK)
        _, offset = parse_string(dataset, 8)
        operations, _ = parse_array(dataset, offset + 2, 'H')
        self.assertFalse(set(operations) & {0x100B, 0x9804, 0x95C2, 0x95C3, 0x95C4, 0x95C5})
        code, handle = self.host.upload(self.storage, 'saved', b'original')
        self.assertEqual(code, OK)
        self.assertNotEqual(self.host.delete(handle), OK)
        self.assertNotEqual(self.host.rename(handle, 'other'), OK)
        for op in (0x95C4, 0x95C5, 0x95C3):
            self.assertNotEqual(self.host.operation(op, handle, 0, 0)[0], OK)
        self.assertNotEqual(self.host.operation(0x95C2, handle, 0, 0, 1, data=b'x')[0], OK)
        self.assertEqual(self.host.download(handle), (OK, b'original'))
        self.finish()


from transfer_fault_cases import FaultCases


class Faults(FaultCases, Connected):
    pass


unittest.main(verbosity=2)

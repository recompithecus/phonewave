"""Faults synchronized with the native endpoint shim. No physical USB."""
import struct
import time
from mtp_host import DATA, OK, RD_BUFFER, RESPONSE


class FaultCases:
    def wait_for(self, marker):
        deadline = time.monotonic() + 2
        while not (self.function / marker).exists():
            if time.monotonic() >= deadline:
                self.fail(f'missing marker: {marker}')
            time.sleep(0.002)
        (self.function / marker).unlink()

    def test_cancel_before_data(self):
        self.assertEqual(self.host.send_object_info(self.storage, 'early', 3)[0], OK)
        (self.function / 'observe-read').touch()
        self.host.send_command(0x100D)
        self.wait_for('waiting')
        self.host.cancel()
        self.host.send_data(0x100D, b'old')
        self.assertNotEqual(self.host.receive()[0], OK)
        self.assertFalse((self.export / 'early').exists())
        self.roundtrip('early', b'new')
        self.finish()

    def status(self):
        self.usb.control(0xA1, 0x67, 32)
        self.usb.eps[0].settimeout(2)
        return struct.unpack('=HH', self.usb.eps[0].recv(64))[1]

    def test_cancel_inside_disk_write(self):
        self.assertEqual(self.host.send_object_info(self.storage, 'late', 32768)[0], OK)
        self.host.send_command(0x100D)
        (self.function / 'delay-write').touch()
        header = struct.pack('<IHHI', 32780, DATA, 0x100D, self.host.tx)
        prefix = b'x' * (RD_BUFFER - len(header))
        self.usb.eps[2].sendall(header + prefix)
        self.wait_for('writing')
        self.usb.control(0x21, 0x64, 6)
        self.assertEqual(self.status(), 0x2019)
        (self.function / 'observe-read').touch()
        (self.function / 'resume').touch()
        deadline = time.monotonic() + 2
        while self.status() != OK:
            if time.monotonic() >= deadline:
                self.fail('cancel never completed without more bulk data')
            time.sleep(0.005)
        self.usb.drain()
        self.wait_for('waiting')
        self.assertEqual(self.status(), OK)
        self.assertFalse((self.export / 'late').exists())
        self.assertEqual(next(self.staging.iterdir()).read_bytes(), prefix)
        self.usb.eps[1].settimeout(2)
        self.roundtrip('late', b'fresh')
        self.finish()

    def test_endpoint_writes(self):
        payload = b'x' * 500
        code, handle = self.host.upload(self.storage, 'download', payload)
        self.assertEqual(code, OK)
        for op, args in [(0x1009, ()), (0x101B, (0, 500)), (0x95C1, (0, 0, 500))]:
            for fault in ('fail-data', 'short-data', 'fail-zlp'):
                with self.subTest(op=hex(op), fault=fault):
                    (self.function / fault).touch()
                    self.host.send_command(op, handle, *args)
                    # Observe individual writes, not a normal length-checked container.
                    self.usb.eps[1].settimeout(2)
                    for _ in range(4):
                        packet = self.usb.eps[1].recv(4096)
                        if len(packet) >= 12 and struct.unpack_from('<H', packet, 4)[0] == RESPONSE:
                            break
                    else:
                        self.fail('no response')
                    self.assertEqual(struct.unpack_from('<IHHI', packet), (12, RESPONSE, 0x2007, self.host.tx))
                    self.assertEqual(self.host.download(handle), (OK, payload))
        self.finish()

    def test_cancel_refused_tail(self):
        self.host.send_command(0x95C2, 1, 0, 0, RD_BUFFER)
        (self.function / 'observe-read').touch()
        header = struct.pack('<IHHI', RD_BUFFER + 12, DATA, 0x95C2, self.host.tx)
        self.usb.eps[2].sendall(header + bytes(RD_BUFFER - 12))
        self.wait_for('waiting')
        self.usb.control(0x21, 0x64, 6)
        marker = self.function / 'observed'
        deadline = time.monotonic() + 2
        while not marker.exists() and time.monotonic() < deadline:
            time.sleep(0.002)
        self.assertTrue(marker.exists())
        self.usb.eps[2].sendall(bytes(12))
        # Cleanup must wait for the control thread, not reply behind its back.
        import select
        raced = bool(select.select([self.usb.eps[1]], [], [], 0.2)[0])
        marker.unlink()
        deadline = time.monotonic() + 1
        while self.status() != OK:
            if time.monotonic() >= deadline:
                self.fail('BUSY stranded after refused data phase')
            time.sleep(0.005)
        self.assertFalse(raced)
        self.roundtrip('after-drain', b'fresh')
        self.finish()

    def test_cancel_metadata_retry(self):
        (self.function / 'observe-read').touch()
        self.host.send_command(0x100C, self.storage, 0xffffffff)
        self.wait_for('waiting')
        self.host.cancel()
        self.roundtrip('after-cancel', b'fresh')
        self.finish()

    def test_cancel_metadata_late(self):
        from mtp_host import mtp_string
        (self.function / 'observe-read').touch()
        self.host.send_command(0x100C, self.storage, 0xffffffff)
        self.wait_for('waiting')
        self.host.cancel()
        body = struct.pack('<IHHI', self.storage, 0x3000, 0, 3) + bytes(40)
        self.host.send_data(0x100C, body + mtp_string('stale') + bytes(3))
        self.assertNotEqual(self.host.receive(timeout=2)[0], OK)
        self.assertNotEqual(self.host.operation(0x100D, data=b'old')[0], OK)
        self.assertFalse((self.export / 'stale').exists())
        self.roundtrip('stale', b'fresh')
        self.finish()

    def test_aligned_source_error(self):
        payload = b'x' * 500
        code, handle = self.host.upload(self.storage, 'source', payload)
        self.assertEqual(code, OK)
        for op, args in [(0x1009, ()), (0x101B, (0, 500)), (0x95C1, (0, 0, 500))]:
            with self.subTest(op=hex(op)):
                (self.function / 'fail-source').touch()
                result = self.host.operation(op, handle, *args, timeout=2)
                self.assertEqual(result, (0x2007, (), bytes(500)))
                self.assertEqual(self.host.operation(op, handle, *args)[2], payload)
        self.finish()

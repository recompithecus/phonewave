"""Create only synthetic files and an unbound offline gadget."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ADAPTER = Path(__file__).resolve().parents[1] / 'adapters/transfer'


class TransferFixture(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.parent = Path(temporary.name).resolve()
        self.gadget = self.parent / 'gadget'
        self.gadget.mkdir(mode=0o700)
        self.export = self.parent / 'export'
        self.export.mkdir(mode=0o700)
        self.env = dict(os.environ, USB_CONTROLS_OFFLINE='1', USB_CONTROLS_EXPORT=str(self.export))
        self.function = self.gadget / 'functions/ffs.mtp'
        self.link = self.gadget / 'configs/c.1/ffs.mtp'
        self.config = self.function / 'umtprd.conf'
        self.link.parent.mkdir(parents=True)
        self.function.parent.mkdir()
        (self.gadget / '.usb-controls-fixture').touch()
        (self.gadget / 'UDC').touch()

    def invoke(self, action='prepare', capability='mtp', *, refused=False):
        result = subprocess.run([ADAPTER, action, self.gadget, capability], env=self.env,
                                timeout=5, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, not refused, result.stderr)
        return result.stderr

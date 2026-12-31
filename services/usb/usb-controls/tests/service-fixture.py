"""Exercise the uninstalled unit's executable as the unprivileged build user."""
import fcntl
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


def request(path, body, expected, timeout=5):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
        peer.settimeout(timeout)
        peer.connect(str(path))
        peer.sendall(body)
        reply = peer.recv(128)
        if reply != expected:
            raise AssertionError((body, reply))


with tempfile.TemporaryDirectory() as directory:
    runtime = Path(directory).resolve()
    control = runtime / 'control'
    program = Path(__file__).resolve().parents[1] / 'fixture-service'
    service = subprocess.Popen([program], env=dict(os.environ, RUNTIME_DIRECTORY=str(runtime)))
    try:
        for _ in range(100):
            if control.is_socket() or service.poll() is not None:
                break
            time.sleep(0.05)
        if control.stat().st_mode & 0o777 != 0o600:
            raise AssertionError('unexpected socket mode')
        request(control, b'status', b'ok off')
        request(control, b'enable midi', b'invalid')
        request(control, b'enable ptp', b'invalid')
        request(control, b'disable midi', b'invalid')
        request(control, b'enable disk /etc/passwd', b'invalid')
        request(control, b'enable disk', b'ok disk')
        request(control, b'enable mtp', b'ok disk,mtp')
        request(control, b'disable disk', b'ok mtp')
        request(control, b'status', b'ok mtp')
        for name in (b'ssh', b'forward', b'reverse', b'serial', b'camera'):
            request(control, b'enable ' + name, b'invalid')
        # Unlike a guest with a bound responder, fixture MTP is just files.
        request(control, b'enable disk', b'ok disk,mtp')
        request(control, b'enable keyboard', b'ok disk,keyboard,mtp')
        request(control, b'enable trackpad', b'ok disk,keyboard,trackpad,mtp')
        request(control, b'enable gamepad', b'ok disk,keyboard,trackpad,gamepad,mtp')
        request(control, b'disable trackpad', b'ok disk,keyboard,gamepad,mtp')
        request(control, b'disable disk', b'ok keyboard,gamepad,mtp')
        [root] = runtime.glob('*/gadget')
        image = root.parent / 'disk.img'
        image.chmod(0o600)
        request(control, b'enable disk', b'failed')
        request(control, b'status', b'ok keyboard,gamepad,mtp')
        image.chmod(0o400)
        request(control, b'enable disk', b'ok disk,keyboard,gamepad,mtp')
        # A repeated change must not skip validation or drop existing grants.
        image.chmod(0o600)
        request(control, b'enable disk', b'failed')
        image.chmod(0o400)
        request(control, b'status', b'ok disk,keyboard,gamepad,mtp')
        print('PASS fixture: disk and HID removal under MTP, failed change and repeat retained grants')
        # Block the CLI before mutation. An orphan would acquire the lock and
        # remove keyboard after release. A subsequent real change must work.
        lock = os.open(root, os.O_DIRECTORY | os.O_RDONLY)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX)
            request(control, b'disable keyboard', b'failed', timeout=14)
        finally:
            os.close(lock)
        request(control, b'disable gamepad', b'ok disk,keyboard,mtp')
        request(control, b'status', b'ok disk,keyboard,mtp')
        if Path(f'/proc/{service.pid}/task/{service.pid}/children').read_text().strip():
            raise AssertionError('fixture child remained after request')
        print('PASS fixture: blocked CLI timed out without a delayed change or persistent child')
    finally:
        service.terminate()
        if service.wait(timeout=10) or any(runtime.iterdir()):
            raise AssertionError('fixture service shutdown failed')
    print('PASS unprivileged fixture service: permissions, status, changes, shutdown')

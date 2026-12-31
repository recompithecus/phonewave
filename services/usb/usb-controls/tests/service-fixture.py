"""Exercise the uninstalled unit's executable as the unprivileged build user."""
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


def request(path, body, expected):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
        peer.settimeout(5)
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
    finally:
        service.terminate()
        if service.wait(timeout=10) or any(runtime.iterdir()):
            raise AssertionError('fixture service shutdown failed')
    print('PASS unprivileged fixture service: permissions, status, changes, shutdown')

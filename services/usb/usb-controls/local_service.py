"""One unprivileged, local control endpoint. No paths or command lines on the wire."""
import os
import signal
import socket
import stat
import struct

CAPABILITIES = ('disk', 'keyboard', 'trackpad', 'gamepad', 'mtp')


def serve(directory, dispatch, *, capabilities=CAPABILITIES):
    requests = {f'{verb} {name}'.encode(): (verb, name)
                for verb in ('enable', 'disable') for name in capabilities}
    requests[b'status'] = ('status', '')
    uid = os.geteuid()
    info = os.lstat(directory)
    if uid == 0 or info.st_uid != uid or info.st_mode != (stat.S_IFDIR | 0o700):
        raise PermissionError('private unprivileged runtime required')
    path = directory + '/control'
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    os.umask(0o077)
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as listener:
        listener.bind(path)
        os.chmod(path, 0o600)
        try:
            listener.listen(4)
            listener.settimeout(0.25)
            while not stopping:
                try:
                    peer, _ = listener.accept()
                except TimeoutError:
                    continue
                with peer:
                    peer.settimeout(1)
                    try:
                        credentials = peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
                        _, caller, _ = struct.unpack('iII', credentials)
                        request = requests.get(peer.recv(64))
                        if caller != uid:
                            reply = 'denied'
                        elif request is None:
                            reply = 'invalid'
                        else:
                            reply = dispatch(*request)
                        peer.sendall(reply.encode())
                    except (TimeoutError, ConnectionError):
                        continue
        finally:
            os.unlink(path)

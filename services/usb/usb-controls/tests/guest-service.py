"""The only guest IPC bridge. This process cannot write configfs."""
import os
import socket
import sys

from local_service import CAPABILITIES, serve

RUNTIME = '/run/usb-test'


def relay(verb, cap):
    print(verb + (' ' + cap if cap else ''), flush=True)
    return input()


def drop(uid):
    os.setgroups([])
    os.setgid(uid)
    os.setuid(uid)


if sys.argv[1] == 'serve-reverse':
    drop(65534)
    serve(RUNTIME, relay, capabilities=('reverse',))
elif sys.argv[1] == 'serve-ssh':
    drop(65534)
    serve(RUNTIME, relay, capabilities=('ssh',))
elif sys.argv[1] == 'serve-forward':
    drop(65534)
    serve(RUNTIME, relay, capabilities=('forward',))
elif sys.argv[1] == 'serve-dual':
    drop(65534)
    serve(RUNTIME, relay, capabilities=('ssh', 'forward'))
elif sys.argv[1] == 'serve-retained':
    drop(65534)
    caps = ('mtp',) if os.path.isfile('/retained-mtp') else ('midi',)
    if os.path.isfile('/retained-switch'):
        if os.path.isfile('/retained-mtp') or not os.path.isfile('/retained-base'):
            raise SystemExit('conflicting retained modes')
        caps = ('mtp', 'midi')
    serve(RUNTIME, relay, capabilities=caps)
elif sys.argv[1] == 'serve':
    drop(65534)
    serve(RUNTIME, relay, capabilities=CAPABILITIES + ('midi', 'ptp'))
else:
    _, mode, packet, expected = sys.argv
    if mode != 'root':
        drop(65533 if mode == 'other' else 65534)
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as peer:
        peer.settimeout(15)
        try:
            peer.connect(RUNTIME + '/control')
            peer.sendall(packet.encode())
            answer = peer.recv(128).decode()
        except PermissionError:
            answer = 'inaccessible'
    print(f'service uid={os.getuid()} {packet!r} -> {answer}', flush=True)
    if answer != expected:
        raise SystemExit('unexpected service response: ' + repr(expected))

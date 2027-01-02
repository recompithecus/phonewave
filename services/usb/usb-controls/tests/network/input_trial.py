"""Fixed local listeners, only in the isolated network guest."""
import json
from pathlib import Path
import selectors
import socket
import sys
import threading

from input_policy import service
from guest import cmd, lease, links, peer, record

PORT = 18083
CASES = [(version, transport, PORT) for version in (4, 6) for transport in ('tcp', 'udp')]
CASES.append((6, 'udp', 67))
# One phone-side echo fixture, with explicit v6-only sockets. No external NIC.
PROBE = '''import concurrent.futures, json, socket, sys

def probe(case):
    version, transport, port = case
    address = sys.argv[1 if version == 4 else 2]
    token = ('input-proof-' + str(case)).encode()
    kind = socket.SOCK_STREAM if transport == 'tcp' else socket.SOCK_DGRAM
    with socket.socket(socket.AF_INET if version == 4 else socket.AF_INET6, kind) as s:
        s.settimeout(.5)
        try:
            s.connect((address, port))
            s.sendall(token)
            assert s.recv(128) == token
            return 'echo'
        except TimeoutError:
            return 'timeout'
with concurrent.futures.ThreadPoolExecutor(5) as pool:
    print(json.dumps(list(pool.map(probe, json.loads(sys.argv[3])))))
'''


def listeners():
    sel = selectors.DefaultSelector()
    received = []
    for version, transport, port in CASES:
        af = socket.AF_INET6 if version == 6 else socket.AF_INET
        sock = socket.socket(af, socket.SOCK_STREAM if transport == 'tcp' else socket.SOCK_DGRAM)
        if version == 6:
            sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        sock.bind(('::' if version == 6 else '0.0.0.0', port))
        if transport == 'tcp':
            sock.listen()
        sel.register(sock, selectors.EVENT_READ, (version, transport, port))

    def serve():
        while True:
            for event, _ in sel.select():
                sock = event.fileobj
                if event.data[1] == 'tcp':
                    conn, _ = sock.accept()
                    received.append(event.data)
                    with conn:
                        conn.settimeout(1)
                        conn.sendall(conn.recv(128))
                else:
                    payload, addr = sock.recvfrom(128)
                    received.append(event.data)
                    sock.sendto(payload, addr)

    threading.Thread(target=serve, daemon=True).start()
    return received


def check(phase, received, exception=False):
    for name in ('uplink', 'vpn', 'usb0'):
        hosts = [prefix + '1' for prefix in links[name]]
        start = len(received)
        result = json.loads(cmd(*peer(name), sys.executable, '-c', PROBE, *hosts, json.dumps(CASES)).stdout)
        allowed = []
        for case, observed in zip(CASES, result, strict=True):
            version, transport, port = case
            permit = name != 'usb0' or (exception and transport == 'tcp')
            if permit:
                allowed.append(case)
            print('PROBE', json.dumps(dict(phase=phase, link=name, version=version, transport=transport,
                                           port=port, permit=permit, observed=observed)), flush=True)
            record(f'{phase} {name} v{version} {transport}/{port}', observed == ('echo' if permit else 'timeout'))
        record(f'{phase} {name} exact server deliveries', sorted(received[start:]) == sorted(allowed))


def exercise(s, controls, address):
    baseline = cmd('nft', 'list', 'table', 'inet', 'trial').stdout
    original = s.net.link_rules()
    seen = listeners()
    owner = s.launch()
    s.request('status', 'ok off')
    check('closed', seen)
    s.request('enable ssh', 'ok ssh')
    check('ssh', seen)
    controls('SSH grant')
    # Fixture only. Same port for UDP so a protocol-wide exception fails.
    grant = service('fixture', address, PORT)
    cmd('nft', '-f', '-', data=grant.enable('usb0', 12000))
    try:
        check('one-service', seen, True)
        controls('one service')
    finally:
        cmd('nft', '-f', '-', data=grant.revoke())
    s.net.restore_trial()
    record('reverse restore restored exact baseline', s.net.link_rules() == original and
           cmd('nft', 'list', 'table', 'inet', 'trial').stdout == baseline)
    check('revoked', seen)
    record('SSH remained granted', s.gate.state() == 'active')
    s.request('status', 'ok ssh')
    s.request('disable ssh', 'ok off')
    record('DHCP retained', lease('restored') == address)
    cmd('ip', '-n', 'usb0', '-6', 'neigh', 'flush', 'dev', 'end')
    cmd('ip', '-6', 'neigh', 'flush', 'dev', 'usb0')
    check('restored', seen)
    for ns, dev, addr in [([], 'usb0', 'fd42::2'), (['-n','usb0'], 'end', 'fd42::1')]:
        row = cmd('ip', *ns, '-6', 'neigh', 'show', 'to', addr, 'dev', dev).stdout
        print('NEIGH', row.strip())
        record('IPv6 ND '+dev, 'lladdr' in row and 'FAILED' not in row and 'INCOMPLETE' not in row)
    controls('baseline restored')
    owner.terminate()
    record('SSH owner clean', owner.wait(6) == 0 and not s.control.exists())
    print('INPUT-PASS')

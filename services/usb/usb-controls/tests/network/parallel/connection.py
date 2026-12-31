"""Correlate only a synthetic accepted socket with the observed PAM login."""
import json
import os
from pathlib import Path
import re

import network as net

receipts = Path('/run/usb-accepts')
proof = Path('/run/usb-connection')


def proc_id(pid):
    return [pid,Path(f'/proc/{pid}/stat').read_text().rsplit(')',1)[1].split()[19]]


def accepted(sock, child):
    item = [os.environ['INVOCATION_ID'],os.fstat(sock.fileno()).st_ino,proc_id(child.pid)]
    with receipts.open('a') as stream:
        print(json.dumps(item),file=stream)


def identity(row, scope):
    pairs = re.findall(r'pid=(\d+),fd=(\d+)',row)
    if not pairs or not row.startswith('ESTAB'):
        raise RuntimeError('no established connection evidence')
    inodes, pids = set(), set()
    for pid, fd in pairs:
        proc = Path('/proc',pid)
        if (proc/'cgroup').read_text().strip() != '0::'+scope:
            raise RuntimeError('transport and shell scope differ')
        target = os.readlink(proc/'fd'/fd)
        inode = re.fullmatch(r'socket:\[(\d+)\]',target)
        if not inode:
            raise RuntimeError('not a socket')
        inodes.add(int(inode[1]))
        pids.add(int(pid))
    if len(inodes)!=1:
        raise RuntimeError('ambiguous socket')
    return [inodes.pop(),[proc_id(pid) for pid in sorted(pids)],row.split()[3:5]]


def correlate(rows, shell, scope):
    entries = receipts.read_text().splitlines()
    if len(entries)!=1 or len(rows)!=1:
        raise RuntimeError('ambiguous USB connection; remain closed')
    invocation,inode,leader = json.loads(entries[0])
    actual = identity(rows[0],scope)
    if inode != actual[0] or leader not in actual[1] or '%usb0' not in actual[2][0]:
        raise RuntimeError('USB socket not independently identified')
    return [invocation,actual,proc_id(int(shell)),scope]


def capture(rows, shell, scope, invocation):
    exact = correlate(rows,shell,scope)
    if exact[0]!=invocation:
        raise RuntimeError('service lifetime changed')
    proof.write_text(json.dumps(exact))
    print('USB_EVIDENCE',json.dumps(dict(scope=scope,inode=exact[1][0],shell=shell,owners=len(exact[1][1]))))


def verify(rows, shell, scope):
    if correlate(rows,shell,scope) != json.loads(proof.read_text()):
        raise RuntimeError('prior observation changed; leave closed')

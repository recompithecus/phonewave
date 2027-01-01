"""Existing wildcard SSH service: control only the synthetic USB sockets."""
import network as net

port = 22
key = 'allowed'
extra_input = ''


# Include mapped addresses for a dual-stack listening socket. Never select
# unrelated SSH sessions by port alone, nor all traffic on either host.
def sockets(peer, destroy=False):
    pairs = (('-4', '172.16.42.1', str(peer)), ('-6', '[fd42::1]', '[fd42::2]'),
             ('-6', '[::ffff:172.16.42.1]', f'[::ffff:{peer}]'))
    rows = []
    for family, local, remote in pairs:
        options = ['-K'] if destroy else []
        result = net.cmd('ss', family, '-Hnt', *options, 'src', local, 'dst', remote, 'sport', '=', ':22')
        rows.extend(result.stdout.splitlines())
    return list(dict.fromkeys(row for row in rows if row.startswith('ESTAB')))


def stop(peer):
    sockets(peer, destroy=True)


# This guest does not own the generic SSH listener's lifetime.
def start():
    pass


def ready():
    return True


def clean():
    return True

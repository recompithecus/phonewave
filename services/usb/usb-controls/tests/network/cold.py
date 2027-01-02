# NixOS driver only. Observe automatic jobs; never start or retry the bind here.
import json
import re
import shlex

assert profile in ('healthy', 'fault')
fault = profile == 'fault'
phone.start()
phone.wait_for_unit('multi-user.target', timeout=50)
phone.wait_for_unit('systemd-networkd.service', timeout=10)


def get(command):
    return phone.succeed(command).strip()


def sample(name):
    props = get('systemctl show -p ActiveState,InactiveExitTimestampMonotonic,'
                'ActiveEnterTimestampMonotonic,StateChangeTimestampMonotonic,'
                'ExecMainStartTimestampMonotonic,After,Requires,Wants ' + name)
    values = dict(line.split('=', 1) for line in props.splitlines())
    row = dict(profile=profile, unit=name, state=values['ActiveState'],
               start=int(values['InactiveExitTimestampMonotonic']),
               active=int(values['ActiveEnterTimestampMonotonic']),
               change=int(values['StateChangeTimestampMonotonic']),
               execStart=int(values.get('ExecMainStartTimestampMonotonic', '0')))
    print('SAMPLE', json.dumps(row), flush=True)
    return {**values, **row}


kit_hash = get('sha256sum /etc/usb-test/usb_input.py').split()[0]
assert kit_hash == input_hash
print('KIT-SHA256', kit_hash, flush=True)
boundary = sample('usb-boundary.service')
kit = sample('usb-test-kit.service')
sysinit = sample('sysinit.target')
fw = sample('nftables.service')
bind = sample('usb-bind.service')
network = sample('systemd-networkd.service')
assert network['state'] == kit['state'] == boundary['state'] == 'active'
assert 'usb-bind.service' in sysinit['Wants'].split()
assert 'usb-bind.service' not in sysinit['After'].split()
assert 'usb-bind.service' in network['After'].split()
for dep in ('sys-kernel-config.mount', 'nftables.service', 'usb-boundary.service', 'usb-test-kit.service'):
    assert dep in bind['Requires'].split() and dep in bind['After'].split()
assert 0 < boundary['active'] <= sysinit['active'] <= fw['start']
assert ('scratch_fw_fault=1' in get('cat /proc/cmdline').split()) == fault
log = get('cat /run/fw-events')
print('EVENTS', log, flush=True)
assert log.count('CHECK ') == 1 and 'BOUNDARY' in log and 'KIT' in log
rules = next(line[6:] for line in log.splitlines() if line.startswith('CHECK '))
assert 'path=' + rules in get('systemctl show -p ExecStart --value nftables.service').split()
assert 'jump usb_only' in get('nft -n list table inet usb_local')
assert 'tcp dport 22 drop' in get('nft -n list table inet usb_ssh')
if fault:
    assert 'FAULT' in log and 'syntax error' in log and 'PASS ' not in log
    assert fw['state'] == 'failed' and bind['state'] == 'inactive'
    assert bind['execStart'] == 0 and 0 < fw['change'] <= network['execStart']
    get('test ! -e /run/bind-started && test ! -e /sys/kernel/config/usb_gadget/virtual '
        '&& test ! -e /sys/class/udc/dummy_udc.0 && test ! -e /sys/module/dummy_hcd '
        '&& test "$(ls /sys/class/net)" = lo')
    phone.fail('nft list table inet nixos-fw')
else:
    assert 'FAULT' not in log and log.count('PASS ') == 1 and 'PASS ' + rules in log
    assert fw['state'] == bind['state'] == 'active'
    assert 0 < fw['active'] <= bind['execStart'] <= bind['active'] <= network['execStart']
    assert get('test -e /run/bind-started && cat /sys/kernel/config/usb_gadget/virtual/UDC') == 'dummy_udc.0'
    assert get('ls /sys/class/udc') == 'dummy_udc.0'
    assert 'meta nfproto 2 udp dport 67 accept' in get('nft -n list table inet nixos-fw')
    # Binding is synchronous. The dummy host enumerates independently of networkd.
    recognize = '''from usb_link import controller, net, H, G, host_path
controller()
assert (net / 'usb0').resolve(strict=True) == G / 'gadget.0/net/usb0'
[peer] = [p for p in net.iterdir() if p.resolve().is_relative_to(H)]
assert len(list(net.iterdir())) == 3
print(host_path(peer.resolve(strict=True), peer.name, (peer / 'address').read_text().strip()))
'''
    command = 'cd /etc/usb-test && python3 -BS -c ' + shlex.quote(recognize)
    print('HOST', phone.wait_until_succeeds(command, timeout=12), flush=True)

journal = get("journalctl -b --no-pager -o short-monotonic | grep -Ei "
              "'usb-bind|usb-boundary|nftables|ordering cycle|deleted to break|"
              "systemd-networkd.service|dummy_hcd|rndis_host|usb-test-kit' || :")
print(journal, flush=True)
assert not any(x in journal.lower() for x in ('ordering cycle', 'deleted to break'))
if fault:
    assert any('dependency' in line.lower() and 'usb-bind.service' in line for line in journal.splitlines())
else:
    assert re.search(r"register 'rndis_host' at usb-dummy_hcd\.0-", journal)
print('COLD-PASS', profile, flush=True)

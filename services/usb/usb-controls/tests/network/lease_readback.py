"""Strict evidence from the guarded VM's nft listings with fractional times, without writes."""
import re
import time


def boot_ns():
    return time.clock_gettime_ns(time.CLOCK_BOOTTIME)


def milliseconds(text):
    parsed = re.fullmatch(r'(?:(\d+)m)?(?:(\d+)s)?(?:(\d+)ms)?', text, re.ASCII)
    if not parsed or not text:
        raise ValueError('bad time')
    m, s, ms = (int(n or 0) for n in parsed.groups())
    if m > 1 or s >= 60 or ms >= 1000:
        raise ValueError('noncanonical time')
    return m*60000 + s*1000 + ms


def element(row):
    match = re.fullmatch(r'elements = \{ "usb0" timeout ([0-9ms]+) expires ([0-9ms]+) \}', row)
    if not match:
        raise ValueError('malformed element: '+row)
    ttl, left = map(milliseconds, match.groups())
    if not 0 < left <= ttl <= 100000:
        raise ValueError('invalid remaining time: '+row)
    return ttl, left


def membership(text, table, name):
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    header = [f'table inet {table} {{', f'set {name} {{', 'type ifname', 'flags timeout']
    if lines[:4] != header or lines[-2:] != ['}', '}'] or len(lines) not in (6,7):
        raise ValueError('unexpected lease set: '+text)
    return element(lines[4]) if len(lines) == 7 else None


def snapshot(listing, active):
    # Keep all bytes, including element timeout, rules and kernel handles,
    # except the one changing expires value. Reject extra timed elements.
    rows = listing.splitlines(keepends=True)
    seen = []
    for i, row in enumerate(rows):
        if 'expires' in row or 'elements =' in row:
            seen.append(element(row.strip()))
            rows[i] = re.sub(r' expires [0-9ms]+ ', ' expires <remaining> ', row)
    if len(seen) != int(active):
        raise ValueError('unexpected number of active leases')
    return ''.join(rows), seen[0][1] if seen else 0

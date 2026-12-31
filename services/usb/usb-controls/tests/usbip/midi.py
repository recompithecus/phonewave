"""Stat the raw MIDI devices. Read metadata only from sysfs and procfs."""
import os
from pathlib import Path
import re
import stat


sound = Path('/sys/class/sound')


def ready(host):
    return any(p.resolve().is_relative_to(host) and (Path('/dev/snd') / p.name).exists()
               for p in sound.glob('midiC*D*'))


def inspect_port(parent):
    [port] = [p for p in sound.glob('midiC*D*') if p.resolve().is_relative_to(parent)]
    card, device = re.fullmatch(r'midiC(\d+)D(\d+)', port.name).groups()
    card_path = (sound / ('card' + card)).resolve(strict=True)
    assert card_path.is_relative_to(parent) and port.resolve(strict=True).parent == card_path
    node = (Path('/dev/snd') / port.name).lstat()
    assert stat.S_ISCHR(node.st_mode)
    number = f'{os.major(node.st_rdev)}:{os.minor(node.st_rdev)}'
    assert (port / 'dev').read_text().strip() == number
    info = Path(f'/proc/asound/card{card}/midi{device}')
    text = info.read_text()
    print('PORT', card_path, port.name, number, info, repr(text))
    assert sorted(re.findall(r'^(?:Input|Output) \d+', text, re.M)) == ['Input 0', 'Output 0']
    assert re.findall(r'bytes\s*:\s*(\d+)', text, re.I) == ['0', '0']
    assert 'owner' not in text.lower()
    return dict(node=port.name, number=number, parent=str(card_path))


def verify(dev, controller):
    ports = sorted(dev.glob(dev.name + ':*'))
    classes = []
    for interface in ports:
        assert (interface / 'driver').resolve(strict=True).name == 'snd-usb-audio'
        classes.append(tuple(int((interface / key).read_text(), 16)
                             for key in ('bInterfaceClass', 'bInterfaceSubClass')))
    assert classes == [(1, 1), (1, 3)] and (dev / 'bNumInterfaces').read_text().strip() == '2'
    assert len(list(sound.glob('midiC*D*'))) == 2
    host = inspect_port(dev.resolve(strict=True))
    gadget = inspect_port(controller)
    assert host['number'] != gadget['number'] and host['node'] != gadget['node']
    return dict(functions='midi', number=int((dev / 'devnum').read_text()),
                interfaces=classes, driver='snd-usb-audio', host=host, gadget=gadget)


def clients(stage):
    text = Path('/proc/asound/seq/clients').read_text()
    print('SEQ', stage, text, 'ENDSEQ', sep='\n')
    assert 'Connecting To:' not in text and 'Connected From:' not in text
    # Compare live clients, not the peak count retained after detach.
    result = {int(n): block.rstrip() for n, block in re.findall(
        r'^Client\s+(\d+)\s*:\s*(.*?)(?=^Client\s+\d+|\Z)', text, re.M | re.S)}
    assert result and len(result) == int(re.search(r'cur\s+clients\s*:\s*(\d+)', text)[1])
    return result


def added(before, after, raw):
    assert before.items() <= after.items()
    [number] = after.keys() - before.keys()
    block = after[number]
    # Tie the lifecycle delta to the name of the raw port whose card
    # ancestry and device number were checked in inspect_port().
    card, device = re.fullmatch(r'midiC(\d+)D(\d+)', raw['node']).groups()
    name = Path(f'/proc/asound/card{card}/midi{device}').read_text().splitlines()[0]
    assert block.startswith(f'"{name}" [Kernel')
    assert len(re.findall(r'^  Port ', block, re.M)) == 1
    assert re.search(r'Port\s+0 : .*\(RWeX\) \[In/Out\]', block)
    print('IDENTITY', raw, number, repr(block))
    return number

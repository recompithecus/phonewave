"""Check guest evdev capabilities and udev's actual input_id output."""
from pathlib import Path
import re
import sys


def bits(words):
    # Linux sysfs prints most significant unsigned long first (x86-64).
    value = 0
    for word in words.split():
        value = (value << 64) | int(word, 16)
    return {n for n in range(value.bit_length()) if value & (1 << n)}


def check(profile, body):
    caps = {name: bits(words) for name, words in re.findall(r'^BITS (\w+) (.*)$', body, re.M)}
    classes = set(re.findall(r'^ID_INPUT_(\w+)=1$', body, re.M))
    axes, keys = caps['abs'], caps['key']
    if profile == 'keyboard':
        return 'KEYBOARD' in classes and {28, 29, 30} <= keys and not axes
    if profile == 'gamepad':
        # ABS_X/Y/Z/RX/RY/RZ, BTN_GAMEPAD through BTN_START.
        return ('JOYSTICK' in classes and axes == set(range(6)) and
                keys == set(range(0x130, 0x13c)))
    if profile == 'trackpad':
        # BTN_LEFT, BTN_TOOL_FINGER and BTN_TOUCH on the same absolute device.
        return ('TOUCHPAD' in classes and not classes & {'TOUCHSCREEN', 'MOUSE'} and
                axes == {0, 1} and not caps['rel'] and {0x110, 0x145, 0x14a} <= keys)
    return False


log = Path(sys.argv[1]).read_text()
rows = re.findall(r'^INPUT (\w+) (\d+) (.*?)^END-INPUT$', log, re.M | re.S)
expected = [(name, str(index + offset)) for offset in (1, 1, 1, 1, 1, 1, 1, 0, 1, 1)
            for index, name in enumerate(('keyboard', 'trackpad', 'gamepad'))]
if [(name, index) for name, index, _ in rows] != expected:
    sys.exit('missing or unexpected HID interfaces')
for name, index, body in rows:
    if not check(name, body):
        sys.exit(f'unexpected {name} classification or capabilities on interface {index}')
print('PASS: evdev capability checks and input_id observations before, during and after MTP, then without disk and across MIDI removal')

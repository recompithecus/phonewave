"""Pure USB function attributes shared by fixture and guest."""

# One interrupt IN endpoint per function. SET_REPORT uses the control pipe.
# Each application has its own interface, so no report IDs are needed.
KEYBOARD = bytes.fromhex(
    '05 01 09 06 a1 01 '  # Generic Desktop / Keyboard
    '05 07 19 e0 29 e7 15 00 25 01 75 01 95 08 81 02 '  # modifiers
    '75 08 95 01 81 03 '  # reserved byte
    '19 00 29 65 25 65 95 06 81 00 '  # six key codes
    '05 08 19 01 29 05 25 01 75 01 95 05 91 02 '  # keyboard LEDs
    '75 03 95 01 91 03 c0'
)

TRACKPAD = bytes.fromhex(
    '05 0d 09 05 a1 01 '  # Digitizers / Touch Pad
    # Physical Pointer scopes Button 1 to a primary click, not BTN_0.
    '05 01 09 01 a1 00 '
    '05 09 09 01 15 00 25 01 75 01 95 01 81 02 c0 '
    # Finger: bit 1 Tip Switch, bit 2 In Range (set both during contact).
    '05 0d 09 22 a1 02 09 42 09 32 95 02 81 02 '
    '75 05 95 01 81 03 '  # pad to one byte
    '05 01 09 30 09 31 26 ff 0f 75 10 95 02 81 02 c0 c0'  # absolute X/Y
)

GAMEPAD = bytes.fromhex(
    '05 01 09 05 a1 01 '  # Generic Desktop / Game Pad
    '05 09 19 01 29 0c 15 00 25 01 75 01 95 0c 81 02 '  # twelve buttons
    '75 04 95 01 81 03 '  # pad to two bytes
    '05 01 09 30 09 31 09 33 09 34 15 81 25 7f 75 08 95 04 81 02 '  # sticks
    '09 32 09 35 15 00 26 ff 00 95 02 81 02 c0'  # two triggers
)

# subclass, protocol, input report bytes, binary report descriptor
PROFILES = {
    'keyboard': (1, 1, 8, KEYBOARD),
    'trackpad': (0, 0, 5, TRACKPAD),
    'gamepad': (0, 0, 8, GAMEPAD),
}


def hid_attributes(capability):
    subclass, protocol, length, descriptor = PROFILES[capability]
    return {
        'subclass': f'{subclass}\n'.encode(),
        'protocol': f'{protocol}\n'.encode(),
        'report_length': f'{length}\n'.encode(),
        'no_out_endpoint': b'1\n',
        'report_desc': descriptor,
    }


def disk_attributes(image):
    # Configfs must see read-only mode before opening the image.
    return {'ro': b'1\n', 'file': f'{image}\n'.encode()}

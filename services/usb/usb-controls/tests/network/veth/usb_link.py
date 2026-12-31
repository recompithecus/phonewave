"""Default synthetic usb0: deletion is valid, substitution is not."""


def validate(require_veth, link):
    if link.exists():
        require_veth('usb0')

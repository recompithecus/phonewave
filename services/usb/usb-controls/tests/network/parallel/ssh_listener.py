"""The trusted RNDIS regression owns its USB-only listener, never generic SSH."""
import usb_unit as unit

port = unit.port
key = 'usb-client'
extra_input = (f'iifname "usb0" tcp dport 22 drop\n'
               f'            iifname != "usb0" tcp dport {port} drop\n            ')
start = unit.start
ready = unit.ready
clean = unit.clean


def sockets(peer):
    return [row for row in unit.sockets() if row.startswith('ESTAB')]


def stop(peer):
    unit.stop()

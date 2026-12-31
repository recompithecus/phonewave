"""Render uMTP settings for an already validated test export."""


def settings(function, export):
    return f'''loop_on_disconnect 0
storage "{export}" "Transfer" "rw"
umask 077
interface "MTP"
usb_class 0x6
usb_subclass 0x1
usb_protocol 0x1
usb_functionfs_mode 0x1
usb_dev_path "{function}/ep0"
usb_epin_path "{function}/ep1"
usb_epout_path "{function}/ep2"
usb_epint_path "{function}/ep3"
usb_max_packet_size 0x200
'''

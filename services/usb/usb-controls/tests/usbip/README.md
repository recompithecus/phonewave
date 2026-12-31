# USB/IP media recognition

Run `tests/usbip/run --plan` from the USB controls directory to check the
pinned dependencies. Run `tests/usbip/run` to repeat that check and boot a
separate x86-64 guest. Both commands require the cached tools and kernel.
Neither builds packages. This test is not part of the dummy UDC fixture.

The guest has no disk or NIC. Its PID 1 checks the boot marker and virtual
controller. An internal Unix socket pair connects `usbip-vudc` to `vhci-hcd`.
There is no USB/IP daemon, network listener or physical USB passthrough.

The guest enumerates UAC2 twice and UVC twice. It then enumerates both,
removes audio and checks video alone. It repeats with video removed first.
The host checks ALSA playback and capture directions and distinguishes video
capture from metadata using V4L2 capabilities. It reads endpoint addresses
from descriptors. The gadget handles the interface numbers already normalized
by `f_uvc`. Each `ROW` follows detach, unbind and configuration removal.
`TRIAL-DONE` marks a complete run.

These checks do not send audio samples or video frames. They do not test
stream timing, physical hardware or the production service.

Ported from the isolated USB/IP trial at `082530d4f7cbc99aeed3c7275a88800f3845e5b2`.

## Separate MIDI attachment

After the eight media rows, the guest attaches MIDI alone with one port in
and one out. The `MIDI` result requires `snd-usb-audio` on AudioControl and
MIDIStreaming. The guest checks both raw MIDI device numbers and ALSA parents
using stat and sysfs. It checks the port counts, byte counts and owner in
procfs. Detach must leave the original gadget port. Unbind must restore the
baseline. The separate dummy UDC test still requires an unbound host MIDI driver.

The guest also checks ALSA sequencer registration in `/proc/asound/seq/clients`.
Bind adds the gadget client. Attach adds the host client. The test matches each
new kernel client to its raw port by name and lifecycle, not by a fixed ID.
Each has one bidirectional port. Detach removes only the host client. Unbind
restores the initial clients and ports. No snapshot may show a subscription.
The guest opens neither MIDI nor sequencer devices and sends no events.
Registration does not prove event delivery.

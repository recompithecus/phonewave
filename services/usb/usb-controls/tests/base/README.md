# Retained RNDIS and ACM regression

Run `tests/base/run --plan` from `services/usb/usb-controls` to check the
pinned x86_64 Linux cache. `tests/base/run` repeats the check, then boots a
short diskless QEMU guest with one dummy controller and no external NIC.
This is separate from `tests/guest`, which starts with an empty controller.

PID 1 owns the two base functions. The unprivileged socket accepts only
`status`, `enable midi` and `disable midi`. `ok off` means no optional function.
The test checks Linux host driver bindings, descriptors and configfs identities
at each rebind, including rollback after preparation fails before binding and
cleanup after listener loss. It reads MIDI metadata only. It does not configure
IP, run a login service or send MIDI events.

**Each change temporarily disconnects the entire USB device.** RNDIS and ACM
return with a new host device number. Keeping configfs objects does not keep
connections alive. This is not proof of physical recovery or safe replacement
of an existing access path.

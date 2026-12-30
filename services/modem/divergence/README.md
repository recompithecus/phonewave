# divergence

Counts mobile data per SIM and billing cycle, and serves the count on the
system bus as `org.divergence.Usage1`. It counts the link of dmail's data
session, so it runs where dmail runs.

Named after the divergence meter in Steins;Gate. The name is not settled:
[`src/names.rs`](src/names.rs) says how to change it.

Status: slices 1 and 2 of the Data Saver design: counting, and the warning
and the cut-off at the limit. It never notifies: a session notifier reads
its signals and `State`.

## What it counts

The received and sent bytes of the link in dmail's `Data1.Interface` while
`Data1.State` is `connected` (`cell0`, or `rmnet_data0` before dmail named
it so), from `/sys/class/net/<link>/statistics`. Never `rmnet_ipa0`, which
carries every PDN, IMS included: summing it with its children counts the
same bytes twice.

- Every 10 seconds while the session is up, it adds the counters' growth to
  the SIM's day. While the session is down it wakes at local midnight, on
  settings changes and for dmail. It follows
  dmail's PropertiesChanged and its bus name, and never polls dmail.
- The first reading of a link is only a base. A new boot or a new ifindex
  (dmail makes a new link at each reconnect) is a new link: all its bytes
  count. A counter below the last reading started over.
- The bytes between two readings go to the local days they cover, split at
  midnight by time measured on the boot clock, so a step of the wall clock
  does not move them.
- Until NTP has set the clock (`/run/systemd/timesync/synchronized`, or the
  kernel's clock in sync), bytes wait, by boot and uptime, and go to their
  days once it has. They count towards the cycle at once. After 6 hours of
  uptime the clock is taken as it is.
- Bytes that come before the SIM is known wait in the same way.
- A cycle starts at local midnight on its cycle day, 1 to 31; in a shorter
  month, on its last day. Cycles are sums of their days, so a new cycle day
  applies to the cycles already counted too.
- `CorrectUsed` sets this cycle's total to the carrier's figure. Bytes
  counted afterwards add to it; it ends with the cycle.

These rules and their test cases come from
[mu300-traffic](https://github.com/dikeckaan/mu300-linux) (MIT).

### The SIM

dmail has no SIM identity yet. The design asks for `Modem1.SimId`, a hash
of the ICCID; divergence takes it when dmail has it. Until then it keys the
count by the SIM's number (`Modem1.Number`, as `msisdn:<number>`), and by
the slot (`slot:<n>`) for a SIM without a number. A SIM swap to one with the
same number shares its count.

## Warning and limit

Each SIM has a warning and a limit in bytes of `Total` (0: none). The daemon
enforces them from boot, with or without a session.

- At the warning: `WarningReached`, once per cycle.
- At the limit: one cut-off per cycle. It saves the count, calls dmail's
  `Data1.SetEnabled(false)` (dmail keeps the switch across a reboot) and
  emits `LimitReached(used, cut)`: `cut` is true once the session is down,
  false if dmail refused or the session is still up after 10 seconds.
- Near the limit it reads the link every half of the time the bytes left
  would take at the fastest rate seen (at least 1 MiB/s), 1 to 10 seconds.
- Whoever turns mobile data on after the cut-off wins: no limit until the
  cycle ends (`overridden`). `OverrideCycle` ("Turn on anyway") does the
  same and turns data on.
- `AddToLimit` ("Add 1 GB") sets the limit that far above the total and arms
  the cut-off again. A limit raised above the total, or removed, does too.
- Data comes back on by itself only if the limit took it down: at a new
  cycle, or when one of these lifts the limit.

| `State` | When |
|---|---|
| `ok` | Below the warning |
| `warning` | At or past the warning, below the limit |
| `cut` | The limit took mobile data down |
| `reached` | The limit was reached and mobile data is still on |
| `overridden` | Turned on after the limit: no limit until the cycle ends |

## Files

| Path | What |
|---|---|
| `/var/lib/divergence/usage.json` | Every SIM's days (13 cycles), cycle day, correction, warning, limit and where its guard stands, and the link's last reading. Saved every 5 minutes while counting, when the session ends, before a cut-off, after a change of setting and on stop, as a new file renamed over the old one |

The last reading and the days are in one file, so a crash never counts a
byte twice. It loses at most what came since the last save.

## D-Bus

System bus, `org.divergence`, `/org/divergence`. Sizes are bytes, times Unix
seconds. Changes go out as PropertiesChanged.

| Member | Type | What |
|---|---|---|
| `Interface` | `s` | The link counted; empty while no session is up |
| `Sim` | `s` | The SIM counted; empty while not known |
| `CycleStart`, `CycleEnd` | `x` | The open cycle, local midnight to local midnight |
| `CycleDay` | `y` | 1 to 31 |
| `Used` | `(tt)` | Received, sent this cycle, as counted |
| `Total` | `t` | This cycle with the carrier's correction: what a limit counts |
| `DayUsed` | `t` | Today's received and sent bytes, without corrections; 0 until the clock is trusted |
| `HasDayAllowance` | `b` | False without a limit, while overridden or before the clock is trusted |
| `DayAllowance` | `t` | The corrected bytes left at local midnight divided by the cycle days left including today, rounded down. Recalculated for a new limit, cycle day or correction. Check `HasDayAllowance` to distinguish zero from no share. |
| signal `DayPassed(t allowance, t used)` | | Once per SIM and local date when use exceeds the share. Does not turn off data. The date is saved before sending. |
| `SetCycleDay(y)` | | Saved for this SIM |
| `CorrectUsed(t)` | | This cycle's total is the carrier's figure |
| `ListDays()` | `a(xtt)` | The open cycle's days with traffic: start, received, sent |
| `ListCycles(s sim, u limit)` | `a(xxttt)` | Start, end, received, sent, total; newest first. `sim` empty: the SIM in use; `limit` 0: all 13 |
| `WarningBytes`, `LimitBytes` | `t` | The SIM's warning and limit; 0 for none. The limit stays while `overridden` |
| `State` | `s` | See above |
| `SetWarningBytes(t)`, `SetLimitBytes(t)` | | Saved for this SIM |
| `AddToLimit(t)` | | Limit = total + bytes (or old limit + bytes, if higher); armed again |
| `OverrideCycle()` | | No limit until the cycle ends; data back on |
| signal `WarningReached(t used)` | | |
| signal `LimitReached(t used, b cut)` | | `cut`: the session went down |

Root and group `dmail` may call it, as for dmail. The setters also need
polkit's `org.divergence.configure`: the user of the active local session,
never asked for a password. Root needs nothing more.

```sh
busctl get-property org.divergence /org/divergence org.divergence.Usage1 Used
busctl call org.divergence /org/divergence org.divergence.Usage1 ListCycles su "" 0
```

## Build and install

```sh
make
make check
sudo make install
sudo systemctl enable --now divergence
```

`make install` installs the daemon, its unit, the bus policy, the polkit
action, a sysusers file for its user (in group `dmail`) and a tail rule
that starts it where the phone runs dmail. It runs as `divergence`, not
root.

---
name: xuanyuan-recovery
description: Working on Skyward, a Rust recovery, for the Xiaomi 15 Ultra (codename xuanyuan). Use when touching the cellular data call, the charger, the firmware mounts, the kernel modules, the QMI or IPA layers of this recovery, when a phone resets instead of booting, or when a step has to be checked on the phone itself. Carries the facts that took a device to learn, which are not visible in the code.
---

# Skyward on the Xiaomi 15 Ultra (xuanyuan)

A recovery is not Android. Everything below was learned from the phone, often
the hard way, and most of it contradicts what the code or the vendor's Android
suggests. Read this before changing the cellular, charging or firmware code,
and before writing a task for another agent.

## Where the code lives

- `crates/skyward/src/` — the recovery itself: `cellular.rs` (modem, SIM,
  registration, the call), `charging.rs` (USB input current), `ui.rs` (the
  pages), `magisk.rs`, `sukisu.rs`.
- `crates/skyward-net/src/` — `qmi.rs` (QMI over QRTR), `ipa.rs` (the IPA
  filter rules), `rmnet.rs` (the extended netdev ioctl and rtnetlink),
  `wlan.rs`, `dhcp.rs`, `dns.rs`.
- `devices/xuanyuan.toml` — the phone: display, modules to load, WLAN, modem,
  charging, the stock package it is built on.
- The workspace is Unix only. `cargo` on Windows fails on `std::os::unix`,
  `libc::statvfs` and friends; build and lint in WSL.

## The three gates

Every change has to pass all three, in WSL:

```
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo ndk -t arm64-v8a --platform 30 clippy --locked --workspace --all-targets -- -D warnings
```

The third is not optional and is easy to forget: `main.rs` declares
`#[cfg(target_os = "android")] mod cellular;` and the same for `charging`, so
the host build never compiles them. A green host clippy says nothing about
them. `ui.rs` is Android-only for the same reason.

## The recovery is not a place to write to /data

`/data` is not mounted until it is decrypted, and until then `/data` is an
empty directory in the ramdisk. Writing there succeeds and lands in a
directory the real mount later hides — the shadow write. So:

- Use `/tmp`. It is a tmpfs of several gigabytes and always writable; `adb
  push` into it works.
- `/data/local/tmp` is not usable before decryption. Do not build tooling that
  assumes it.
- Anything in `/tmp` is gone when the phone resets, and the phone does reset.
  Write every step to `/dev/kmsg` as well, so the trail survives.

## `su -c` is uid=1000 only when the manager's ADB root is off

`su -c <cmd>` answering uid=1000 (system) is not a property of KernelSU's `su`: it is what the
shell answers when the manager's **ADB root** option is off, which is how one phone here was
used. With that option on, `su -c` comes back as root. `id` is the check either way, and
`su 0 <cmd>` selects root explicitly.

Through `su 0`, `cp` and `chmod` can still fail on `setgroups` while `id` looks right, so read
data by copying it where a plain adb can pull it, or unpack the image on the host.

## Reading the kernel's state files

`/sys/kernel/debug` is **not mounted** in the recovery. Mount it before reading
anything under it, and read in the same shell call, because it is unmounted
again on its own:

```
mount -t debugfs debugfs /sys/kernel/debug
```

The IPA's tables under `/sys/kernel/debug/ipa/` — `hdr`, `ip4_flt`,
`ip4_flt_hw`, `ip4_rt`, `ip6_rt` — are **dump to the kernel log**. `cat` on
them returns zero bytes with a success status, and the contents appear in
`dmesg`. "The file is empty" therefore says nothing about the table. Read
`dmesg` instead. `ip4_rt_hw` is the exception: it fails with `EFAULT` when the
table has no address in hardware yet.

## The firmware mounts, and the trap in them

The recovery's own `init.rc` mounts the phone's firmware and **binds** it:

```
mount none /vendor/firmware_mnt/image /vendor/firmware bind rec
```

`/vendor/firmware` is that bind, not a symlink. So mounting anything over
`/vendor/firmware_mnt/image` also hides `/vendor/firmware`, which is one of the
directories the firmware loader searches. Binding the modem's partition there
therefore hides the IPA's own images and the IPA never comes up, with
`ipa3_mdt_load_ipa_fws: Unable to MDT load FW for sub_sys=ipa_fws` repeating.

The two partitions are different and hold different things:

| partition | block device | holds |
| --- | --- | --- |
| `modemfirmware_a` | `sde8` | `modem.mdt` and `modem.b*`, 53 files |
| `modem_a` | `sde7` | `adsp`, `cdsp`, and **`ipa_fws.mdt`** with its `.b01`–`.b03` |

The modem's images come from the first, through
`/sys/module/firmware_class/parameters/path`. The IPA's come from the second,
through the loader's search list. Mount the first at `/vendor/modem_firmware`,
leave `/vendor/firmware_mnt` as the init made it, and check that
`ipa_fws.mdt` is readable before starting anything.

## The cellular stack

**Bringing the modem up.** Through its remoteproc, not the older subsystem
interface: there is no `/sys/bus/msm_subsys` on this phone. Match the node by
its `name` (`4080000.remoteproc-mss`), because the `remoteprocN` number changes
from boot to boot.

**Before starting it**, write `enabled` to the node's `recovery` attribute.
Android's init does this and the recovery does not, and the difference is
whether a modem that crashes takes the subsystem down or takes the whole phone
down. With `enabled` a crash is a subsystem restart; without it, a kernel panic
and a hard reset.

**The EFS programs must be running first.** `rmt_storage` and `tftp_server`
from `/vendor/bin` feed the modem its EFS. Started after the modem, the modem's
firmware initialisation stalls against a watchdog and the subsystem restarts
every minute or so.

**QMI goes over QRTR.** A reply must be matched on its **type** as well as its
transaction and message id: the NAS serving-system indication shares the
message id with the answer to the same question, and matching on the ids alone
takes an indication for an answer. A reply that carries no result is a
protocol error, not a refusal — and on this phone the NAS answer to
`GetServingSystem` can arrive without a result at all.

**Wait, do not read once.** The SIM reads `initializing` for seconds after the
modem comes up, and the network takes longer still. Both are waited for in
polls, with the whole budget starting again if the modem restarts underneath.

**The IPA.** The mux is bound with the extended netdev ioctl on `rmnet_ipa0`
(`RMNET_IOCTL_EXTENDED`, `0x89fd`, sub-commands 3, 5, 6, 7 and 0x10 — the
`ifreq` name must be `rmnet_ipa0`, and `GET_EPID` always answers 1 so it proves
nothing). The driver builds the QMAP header and the default WAN routing table
itself. It does **not** write the filter rules; Android's `ipacm` does, through
`/dev/ipa`. Without those rules the routing table has no referent and the
downlink is dropped. Write them yourself: `IPA_IOC_GET_RT_TBL` for
`ipa_dflt_wan_rt`, then `IPA_IOC_ADD_FLT_RULE` per address family. A successful
write shows up as the table's `tbl_ref` going from 0 to 2.

The ioctls lie about success: `ipa3_add_flt_rule_usr` sets its result to zero
unconditionally, so the return value is always 0 and the real outcome is in
`rules[0].status` and the returned handle. `GET_RT_TBL` answers `EFAULT` when
the table is not there, rather than `ENOENT`.

**What is still open.** The uplink works. The downlink does not: the rules are
written and referenced and the driver accepts them, but the modem delivers
nothing to the IPA (`wan_rx` stays 0, and `drop_packet_cnt` on the WAN consumer
is 0 too, so nothing arrives to be dropped). `wan_rx` is also a poor judge on
this phone — it stays 0 on a working Android bearer as well. Judge the downlink
by the interface's own receive counters.

## WLAN

The phone's own `modules.load` lists two Peach drivers and its `modules.blocklist` leaves both
in, but a recovery can only load one of them: the chip on this phone enumerates as version
0x2, and the driver built for version 0x1 refuses itself —

```
cnss: Driver built for chip ver 0x1, enumerated ver 0x2, reject unsupported driver
```

— after which WLAN takes the first module's failure as fatal and gives up on the whole stack,
so loading both loses the one that would have worked. Load `qca_cld3_peach_v2` only, with
`rfkill` ahead of it because its `cfg80211` asks for it. `devices/xuanyuan.toml` has it that
way.

A hidden network appears in a scan's results only if that scan named its SSID (`SCAN ssid
<hex>`); a plain scan does not return it, and the comment that once said the results come out
the same either way was wrong. So the scan has to be asked again by name — and the first scan
after the WLAN comes on races the supplicant's own start: it answers `FAIL-BUSY`, the result is
dropped, and nothing asks again until the page is opened. `wlan.rs` keeps a `pending` flag for
this: a `SCAN` that fails busy sets it, and `read_scan` sends the scan again once the name list
has arrived. Without it a phone with a saved hidden network joins only after someone opens the
WLAN page.

## Decryption and the secure element

`/data` stays closed until the element the keys come from is up, and that is a module question,
not a service one. The element here is ST's ST54L: `stm_st54se_gpio` makes `/dev/st54spi_gpio`
and `stm_nfc_i2c` brings up the other half, and the phone's own init loads both. A recovery must
too, and the node has to be handed to the element's service as that service runs:

```
[[owners]]
user = "system"
group = "system"
mode = 0o660
paths = ["/dev/st54spi_gpio"]
```

Without them the failure reads like a key problem: the node is absent, so `secure_element` start
is refused with `error 1`, `weaver` answers `DEAD_OBJECT` (1), the PIN cannot be checked, and
user 0's CE never opens. With them: `omapi: eSE1 is connected (init)`, `weaver` reports 128
slots of 16-byte keys and values, and `/data` comes up (`/dev/block/dm-9 holds f2fs at /data`).
The services were never the problem — keymint (HAL3, level 1), gatekeeper, weaver and boot were
ready throughout.

## Charging

No driver is missing. The kernel's charger driver keeps the power supply
class right; what is missing is userspace raising the USB input current from
the port's floor of 100 mA. Android raises it from its health HAL and the
maker's charging program; a recovery runs neither.

Two traps:

- **A write can succeed and change nothing.** On this phone
  `/sys/class/power_supply/usb/input_current_limit` takes the value, returns 0,
  and still reads 0 afterwards. `battery/input_current_limit` and
  `wireless/input_current_limit` are read only. Check by reading back and
  comparing, never by the return value.
- **The votable is not where you expect, and its nodes are named for the
  board.** Here it is `/sys/kernel/debug/business-votable/` (there is no
  `pmic-votable`, and no `USB_ICL` node at all). It holds `buck_input`,
  `buck_5v_ich`, `buck_5v_in`, `buck_9v_in`, `input_voltage` and
  `single_chg_cur`, each with `force_active`, `force_val` and `status`. Read
  `status`: it names the voters in force and the effective value. Discover the
  root and the node names; never hardcode either.

A vote stays in force after the program exits, so anything that votes needs a
release path that puts every node it touched back. Writing a kernel attribute
needs truncation — an untruncated write leaves the tail of the old value behind
and the read-back fails to parse.

Judge success by the **port's** current and by the capacity, not by the
battery's `current_now`: on this phone that file flips sign between reads
(`+486500` and `-243000` for the same moment). And even a correct vote may not
raise the current: charging from a computer's USB port, the port reports what
it is asked for and supplies about a third of it.

## When the phone resets

It resets, and the trail is not in `/sys/fs/pstore`, which is empty.

- `sda25` (about 300 MB) keeps the kernel log of the last boot.
  `dd if=/dev/block/sda25 bs=1M | strings | grep "skyward: cellular"` recovers
  the steps the recovery wrote before it went down. This is the only way to
  read the output of a run that ended in a reset.
- `dmesg | grep "PMIC PON log"` names the reset: `Reset Trigger: PS_HOLD` with
  `Reset Type: WARM_RESET` is a hard reset.
- `ro.boot.bootreason` is not reliable here; it can read `bootloader` after a
  panic.

## Things that break the phone

- **Never unload a module whose name contains `cnss`, `wlan`, `qca_cld` or
  `peach`.** `qca_cld3_peach_v2` is a holder of `ipam`, so anything that walks
  the holders and unloads them will reach it; the CNSS device is then judged
  crashed and the phone panics.
- Never reload the IPA to re-run its initialisation. It looks safe and it is
  not; the probe has to run before the modem, not after.
- The recovery's binary is installed as `recovery`, and a process started under
  that name runs the recovery itself instead of a command. Starting it with
  arguments grabs the display, fails to set the panel, and blanks the screen.
  Link it to another name first:

  ```
  ln -s /system/bin/recovery /tmp/skyward
  /tmp/skyward cellular --probe
  ```

  The multi-call names `7za`, `avbctl`, `resetprop`, `unzip` and `zstd` are
  intercepted before the command parser, so do not use those either.

## Building and flashing

- Bake the token in at build time or not at all: the update check reads
  `option_env!("SKYWARD_GITHUB_TOKEN")`. Cargo does not notice that variable
  changing, so `touch crates/skyward-net/src/github.rs` first, then count the
  occurrences of the token's prefix in the binary to prove it took. A build
  with no token is anonymous, which is what the release workflow produces and
  what the public artifacts must stay.
- Build for the phone with `cargo ndk -t arm64-v8a --platform 30 build --locked
  --release -p skyward`; the second system's first program needs
  `RUSTFLAGS=-C target-feature=+crt-static`.
- Check a packed image before flashing it: it is exactly 104857600 bytes, it
  lists `system/bin/recovery` with the size just built, the recovery inside it
  hashes the same as the file just built, and a repack lists the same entries.
  `skyward-pack list` prints `mode uid:gid size path`, so match on the fourth
  field.
- Flash **both slots** — `fastboot flash recovery_a <img>` and
  `fastboot flash recovery_b <img>`. This phone has its own recovery
  partition, so no slot has to be selected and `set_active` is not part of
  the routine; both are written so that a slot switch (an OTA, a failed
  boot) still lands in the recovery that was built.
- **After every session on the phone, boot it back to Android.** Do not leave it
  in recovery or in fastboot.
- `fastboot` prints `Fetching super ... unknown command` before every flash.
  That is its own probe failing, not the flash; `Sending` and `Writing` are the
  result.

## Writing a task for another agent

Say the paths and the hashes outright. A capable agent told to verify a build
artifact without being told where it is will search the filesystem, find a
stale copy under `target/`, and spend a dozen turns on it. Say where the build
lands, say the sha256, and say not to search.

Say which files are the source of truth too. `/data/local/tmp` looks like the
obvious place for a scratch script and is not; `target/` on Windows looks like
the build output and is stale.

## WSL, from PowerShell

PowerShell strips quotes, pipes and backslashes out of anything passed to
`wsl.exe`, and the damage is silent: `tr -d "\r\n"` arrives as `tr -d "rn"`
and deletes every `r` in the stream. Write the commands into a `.sh` file and
run `wsl.exe -e bash <path>`; keep the command line free of quotes.

WSL loses DNS on every restart. Before anything that downloads:

```
wsl -u root -- bash -c "printf 'nameserver 8.8.8.8\n' > /etc/resolv.conf"
```

For PowerShell itself: a `.ps1` without a BOM is read as ANSI, so non-ASCII in
it is mangled, and a mangled byte can swallow the newline and comment out the
next line. Keep scripts ASCII. `Get-Content -Raw` attaches path properties to
its result, so a hashtable holding it does not serialise as a string; use
`[System.IO.File]::ReadAllText($p, [System.Text.Encoding]::UTF8)`.

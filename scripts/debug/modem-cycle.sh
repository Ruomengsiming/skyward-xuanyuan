#!/system/bin/sh
# Take the modem down to offline and leave it there, so that the dial that runs
# next starts it from nothing -- the state a phone is in after a fastboot cycle.
#
# Why: Android has a baseband framework (qcrild, dpmd, ipacm) that corrects a
# modem that came back from a crash into a state it did not choose. A recovery
# has none of that, and every run that reached a data call got there after the
# phone had been through fastboot, while every run that started from a crash
# reset answered radio=none. Stopping the subsystem here is the same reset the
# bootloader cycle performs, done where we can do it ourselves.
#
# Nothing is unloaded: `ipam` is held by 26 modules including the Wi-Fi driver,
# so the data path's modules stay as they are. Only the modem is cycled.
NAME=${1:-cycle}
TS=$(date +%Y%m%d-%H%M%S)
BASE=/data/local/tmp/skyward-debug
DIR=$BASE/logs/$TS-$NAME
mkdir -p "$DIR" || exit 9
OUT=$DIR/run.log
: > "$OUT"
say() { echo "$@" >> "$OUT"; }

RPROC=/sys/class/remoteproc/remoteproc2

say "=== modem-cycle start (run $NAME) ==="
say "dir=$DIR"
date >> "$OUT" 2>&1

say "=== the subsystem this is about ==="
say "name=$(cat $RPROC/name 2>&1)"
say "state=$(cat $RPROC/state 2>&1)"
for d in /sys/class/remoteproc/remoteproc*; do
  say "  $d $(cat $d/name 2>&1) state=$(cat $d/state 2>&1)"
done
sync

say "=== rmnet interfaces before ==="
ls /sys/class/net >> "$OUT" 2>&1

say "=== stopping the modem ==="
date >> "$OUT" 2>&1
echo stop > "$RPROC/state" 2>>"$OUT"
i=0
while [ $i -lt 90 ]; do
  s=$(cat "$RPROC/state" 2>/dev/null)
  say "  t=${i}s state=$s"
  [ "$s" = "offline" ] && break
  sleep 1
  i=$((i + 1))
done
FINAL=$(cat "$RPROC/state" 2>&1)
say "state after stop: $FINAL (waited ${i}s)"
sync

say "=== rmnet interfaces after the stop ==="
ls /sys/class/net >> "$OUT" 2>&1
say "=== modules (unchanged; ipam cannot be unloaded while Wi-Fi holds it) ==="
grep -e ipam -e rmnet_core -e gsim /proc/modules >> "$OUT" 2>&1

if [ "$FINAL" = "offline" ]; then
  say "=== modem is offline; the dial that runs next will start it ==="
else
  say "=== modem did NOT reach offline: it is $FINAL ==="
fi
say "=== modem-cycle done ==="
date >> "$OUT" 2>&1
sync
echo "LOGDIR=$DIR"
echo "MODEM_STATE=$FINAL"

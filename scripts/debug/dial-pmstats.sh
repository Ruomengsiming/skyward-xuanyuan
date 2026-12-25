#!/system/bin/sh
# One dial in recovery, watched from the IPA's own client table.
#
# The earlier rounds read ipa/stats, mhip_gsi_stats, hw_stats/drop and
# active_clients, and never ipa/pm_stats. pm_stats is the one that lists the
# registered clients by name, and on this phone's working Android it reads:
#
#     Client[5]: EMB MODEM                        Group:IPA_PM_GROUP_MODEM
#     Client[6]: TETH MODEM                       Group:IPA_PM_GROUP_MODEM
#     Client[7]: rmnet_ipa%d                      Group:IPA_PM_GROUP_APPS
#     Client[8]: IPA_CLIENT_APPS_WAN_COAL_CONS        Pipes: 23
#     Client[9]: IPA_CLIENT_APPS_WAN_LOW_LAT_CONS     Pipes: 32
#     Client[10]:IPA_CLIENT_APPS_WAN_LOW_LAT_DATA_CONS Pipes: 33
#
# Those modem-group clients and the three WAN consumer pipes are what a working
# cellular downlink has in the IPA. Their presence or absence here is the
# question. Everything else in this run is what dial-readback.sh already did.
#
# The readings are taken as a time series, every 2 s, because the driver's probe
# happens inside the dial and the modem is known to assert a minute or two in.
# Logs go under /data, not /tmp, for the same reason as before.
#
# The runner does not hand this script its arguments: every run so far came up
# with the defaults, which is how a run that meant to name a filter client went
# out without one. So the run's own settings are read from a file next to it,
# one `name=value` per line, and anything not set there keeps its default.
NAME=pm
MAXTRY=3
SUB=1
FLTEP=
RTDST=
TS=$(date +%Y%m%d-%H%M%S)
BASE=/data/local/tmp/skyward-debug
if [ -f "$BASE/run.conf" ]; then
  . "$BASE/run.conf"
fi
DIR=$BASE/logs/$TS-$NAME
mkdir -p "$DIR" || exit 9
OUT=$DIR/run.log
: > "$OUT"
say() { echo "$@" >> "$OUT"; }
say "settings read from $BASE/run.conf: NAME=$NAME MAXTRY=$MAXTRY SUB=$SUB FLTEP=${FLTEP:-<none>} RTDST=${RTDST:-<none>} QSAP=${QSAP:-0}"
sync

# The SAR daemon the modem wants its device state from. Android runs it; a
# recovery runs none, and the modem asserts a minute or so into a data call with
# "Smart Transmit License Check Failure". A run can ask for it here and say
# whether it stayed up, which is the only way to tell that assert apart from one
# that happens anyway.
QPID=""
if [ "${QSAP:-0}" = "1" ]; then
  if ps -A 2>/dev/null | grep -q qsap_sensors; then
    say "sar: qsap_sensors was already running"
  else
    /vendor/bin/qsap_sensors > "$DIR/qsap.out" 2>&1 &
    QPID=$!
    sleep 3
    if kill -0 $QPID 2>/dev/null; then
      say "sar: qsap_sensors started, pid=$QPID"
    else
      say "sar: qsap_sensors exited at once"
      QPID=""
    fi
  fi
else
  say "sar: qsap_sensors was not asked for (QSAP=$QSAP)"
fi
sync

DBG=/tmp/dbg
mkdir -p "$DBG"
if ! grep -q " $DBG " /proc/mounts; then
  mount -t debugfs debugfs "$DBG" >/dev/null 2>&1
fi

say "=== dial-pmstats start (run $NAME, max $MAXTRY attempts) ==="
say "dir=$DIR"
say "debugfs mount: [$(grep debugfs /proc/mounts 2>&1)]"
date >> "$OUT" 2>&1
sync

# ---------------------------------------------------------------- baseline
say ""
say "=== baseline, before the dial ==="
say "uptime: $(cut -d' ' -f1 /proc/uptime 2>&1)"
say "ipa debugfs present: $([ -d "$DBG/ipa" ] && echo yes || echo no)"
say "pm_stats present: $([ -e "$DBG/ipa/pm_stats" ] && echo yes || echo no)"
say "--- platform devices and who owns them ---"
for p in 3e00000.qcom,ipa soc:qcom,msm_gsi soc:qcom,rmnet-ipa soc:qcom,qrtr-mhi-cnss; do
  d="/sys/bus/platform/devices/$p"
  if [ -e "$d" ]; then
    say "  $p -> driver=[$(ls -l "$d/driver" 2>&1 | sed -n 's/.*-> //p')]"
  else
    say "  $p -> absent"
  fi
done
say "--- mhi devices ---"
say "  [$(ls /sys/bus/mhi/devices/ 2>&1 | tr '\n' ' ')]"
say "--- ipc_logging entries naming modem / mhi / ipa ---"
say "  [$(ls "$DBG/ipc_logging" 2>&1 | grep -i -e modem -e mhi -e ipa | tr '\n' ' ')]"
say "--- modules naming ipa / mhi / rmnet / qrtr / glink ---"
grep -e "^ipa" -e mhi -e "^rmnet" -e "^qrtr" -e glink /proc/modules >> "$OUT" 2>&1
say "--- remoteproc2 (the modem) ---"
say "  state=[$(cat /sys/class/remoteproc/remoteproc2/state 2>&1)]"
sync

LINK=$BASE/skyward
rm -f "$LINK"
ln -sf /system/bin/recovery "$LINK"
say "=== link: $(ls -l "$LINK" 2>&1) ==="

MARK0=$(dmesg | wc -l)

# ------------------------------------------------------- live dmesg copier
: > "$DIR/dmesg-live.txt"
LIVE=$DIR/dmesg-live.txt
(
  seen=$MARK0
  while true; do
    now=$(dmesg | wc -l)
    if [ "$now" -gt "$seen" ]; then
      dmesg | tail -n +$((seen + 1)) >> "$LIVE" 2>&1
      seen=$now
      sync
    fi
    sleep 2
  done
) &
LIVEPID=$!
say "live dmesg copier pid=$LIVEPID from line $MARK0"

# --------------------------------------------------- live system log copier
# A recovery runs no logd, so this is expected to find nothing and says so
# rather than failing. Where it is there, it is streamed to the run's own folder
# as well as dumped whole at every reading: the kernel log is copied in pieces
# because a reset takes the whole ring buffer, and the same reasoning applies to
# anything else that only lives in memory.
: > "$DIR/logcat-live.txt"
LOGCAT=""
if command -v logcat >/dev/null 2>&1; then
  LOGCAT=logcat
elif [ -x /system/bin/logcat ]; then
  LOGCAT=/system/bin/logcat
fi
if [ -n "$LOGCAT" ]; then
  "$LOGCAT" -v threadtime >> "$DIR/logcat-live.txt" 2>&1 &
  LOGPID=$!
  say "system log copier pid=$LOGPID, streaming to $DIR/logcat-live.txt"
else
  LOGPID=""
  say "no system log on this device: logcat is absent, so only the kernel log is captured"
fi
# The whole kernel buffer, once, at the start: the copier above only keeps what
# arrives from here on, and a run whose beginning matters would otherwise have
# no copy of it.
dmesg > "$DIR/dmesg-full-at-start.txt" 2>&1
say "kernel buffer at start: $(wc -l < "$DIR/dmesg-full-at-start.txt" 2>/dev/null) lines -> dmesg-full-at-start.txt"
sync

# ------------------------------------------------ the IPA client-table watch
# One line every 2 s with the fields that discriminate, plus the whole pm_stats
# block whenever it changes. Written straight to /data and synced each pass.
: > "$DIR/ipa-watch.txt"
WATCH=$DIR/ipa-watch.txt
(
  LASTPM=""
  while true; do
    UP=$(cut -d' ' -f1 /proc/uptime 2>/dev/null)
    if [ -e "$DBG/ipa/pm_stats" ]; then
      NOWPM=$(cat "$DBG/ipa/pm_stats" 2>/dev/null)
      LINE=$(grep -e act_clnt -e con_clnt_bmap -e hw_tx -e tx_compl -e wan_rx -e sw_tx "$DBG/ipa/stats" 2>/dev/null | tr '\n' ' ')
      SK=$(cat /sys/class/net/rmnet_skyward/statistics/rx_packets 2>/dev/null)
      SKT=$(cat /sys/class/net/rmnet_skyward/statistics/tx_packets 2>/dev/null)
      IR=$(cat /sys/class/net/rmnet_ipa0/statistics/rx_packets 2>/dev/null)
      IT=$(cat /sys/class/net/rmnet_ipa0/statistics/tx_packets 2>/dev/null)
      MR=$([ -d "$DBG/ipc_logging/modem" ] && echo yes || echo no)
      echo "[t=$UP] ipa=up modemctx=$MR sky_rx=$SK sky_tx=$SKT ipa0_rx=$IR ipa0_tx=$IT | $LINE" >> "$WATCH"
      if [ "$NOWPM" != "$LASTPM" ]; then
        echo "---- [t=$UP] pm_stats changed ----" >> "$WATCH"
        echo "$NOWPM" >> "$WATCH"
        echo "---- end pm_stats ----" >> "$WATCH"
        LASTPM="$NOWPM"
      fi
    else
      echo "[t=$UP] ipa=absent modemctx=$([ -d "$DBG/ipc_logging/modem" ] && echo yes || echo no) modules_ipa=$(grep -e '^ipa' /proc/modules 2>/dev/null | wc -l)" >> "$WATCH"
    fi
    # The modem's own client registration, straight from the kernel's side: who
    # owns the ipa platform device, and whether the gsi driver is bound.
    echo "[t=$UP] drv ipa=[$(ls -l /sys/bus/platform/devices/3e00000.qcom,ipa/driver 2>/dev/null | sed -n 's/.*-> //p')] gsi=[$(ls -l /sys/bus/platform/devices/soc:qcom,msm_gsi/driver 2>/dev/null | sed -n 's/.*-> //p')] rmnetipa=[$(ls -l /sys/bus/platform/devices/soc:qcom,rmnet-ipa/driver 2>/dev/null | sed -n 's/.*-> //p')]" >> "$WATCH"
    sync
    sleep 2
  done
) &
WATCHPID=$!
say "ipa client-table watcher pid=$WATCHPID -> $WATCH"
sync

snap() {
  tag="$1"
  for f in pm_stats stats mhip_gsi_stats active_clients; do
    out="$DIR/${tag}_$(echo $f | tr '/' '_').txt"
    say "=== ipa/$f ($tag) ==="
    if [ -e "$DBG/ipa/$f" ]; then
      cat "$DBG/ipa/$f" > "$out" 2>&1
      say "bytes=$(wc -c < "$out") file=$out"
      cat "$out" >> "$OUT" 2>&1
    else
      echo "(absent)" > "$out"
      say "(absent)"
    fi
    say "--- end ipa/$f ($tag) ---"
  done
  # hw_stats is a directory here, not a file
  say "=== ipa/hw_stats is a directory; its entries ($tag) ==="
  ls "$DBG/ipa/hw_stats" >> "$OUT" 2>&1
  say "=== who owns the ipa platform devices ($tag) ==="
  for p in 3e00000.qcom,ipa soc:qcom,msm_gsi soc:qcom,rmnet-ipa; do
    d="/sys/bus/platform/devices/$p"
    say "  $p -> driver=[$(ls -l "$d/driver" 2>&1 | sed -n 's/.*-> //p')]"
  done
  say "=== ipc_logging entries naming modem / mhi / ipa ($tag) ==="
  say "  [$(ls "$DBG/ipc_logging" 2>&1 | grep -i -e modem -e mhi -e ipa | tr '\n' ' ')]"
  # The driver's QMI result is not in dmesg: ipa3_check_qmi_response() turns a
  # non-zero result into a silent return 0 unless ipa_rmnet_ssr is set, and the
  # error macros live in ipa_qmi_service.h, so whether they reach dmesg is not
  # knowable from the source. What the driver does write is its ipc_logging
  # context, which is where IPAWANDBG goes. The first handshake step is the only
  # QMI_IPA exchange this device has logged, so its result value is the thing to
  # find: a non-zero one means the modem refused the driver and would never send
  # the two messages that follow.
  IPA_LOG="$DBG/ipc_logging/ipa/log"
  say "=== the ipa driver's own ipc_logging, QMI lines ($tag) ==="
  if [ -e "$IPA_LOG" ]; then
    say "  bytes=$(wc -c < "$IPA_LOG" 2>/dev/null)"
    head -c 1000000 "$IPA_LOG" 2>/dev/null | grep -i -e qmi -e INIT_MODEM -e ipa_a5 -e "svc" -e "result" -e "handshake" 2>/dev/null | head -150 >> "$OUT" 2>&1
  else
    say "  absent"
  fi
  MODEM_LOG="$DBG/ipc_logging/modem/log"
  say "=== the modem's ipc_logging, anything about ipa / 0x31 / a5 ($tag) ==="
  if [ -e "$MODEM_LOG" ]; then
    say "  bytes=$(wc -c < "$MODEM_LOG" 2>/dev/null)"
    head -c 1000000 "$MODEM_LOG" 2>/dev/null | grep -i -e "ipa" -e "0x31" -e " a5" 2>/dev/null | head -150 >> "$OUT" 2>&1
  else
    say "  absent"
  fi
  say "=== modules naming ipa / mhi / rmnet ($tag) ==="
  grep -e "^ipa" -e mhi -e "^rmnet" /proc/modules >> "$OUT" 2>&1
  sync
}

IFACE=rmnet_skyward
export SKYWARD_CELLULAR_HOLD_SECS=${SKYWARD_CELLULAR_HOLD_SECS:-120}
# A routing rule of the run's own is only added when the run names one. The
# kernel builds ipa_dflt_wan_rt itself, with rules that hand the downlink to
# APPS_WAN_CONS and carry the QMAP header those rules were built with; a
# catch-all of our own placed in front of them overrides that and sends the
# downlink back to the modem instead of to the apps.
if [ -n "$RTDST" ]; then
  export SKYWARD_IPA_RT_DST=$RTDST
fi
say "hold: SKYWARD_CELLULAR_HOLD_SECS=$SKYWARD_CELLULAR_HOLD_SECS"
say "route: SKYWARD_IPA_RT_DST=${SKYWARD_IPA_RT_DST:-<not named, the kernel's own rules stand>}"
# The pipe the filter rule belongs on is the one the downlink arrives by, and on
# this phone no client holds the number the code looks for, so every run so far
# has fallen back to the uplink's client and been refused with "ep not
# connected". Naming a client skips that lookup, which is the cheapest way to
# find out whether the pipe it should have used was the one Android uses.
if [ -n "$FLTEP" ]; then
  export SKYWARD_IPA_FLT_EP=$FLTEP
fi
say "filter client: SKYWARD_IPA_FLT_EP=${SKYWARD_IPA_FLT_EP:-<not named, the probe decides>}"
ATTEMPT=1
CONNECTED=no
while [ $ATTEMPT -le $MAXTRY ]; do
  DIAL=$DIR/dial$ATTEMPT.out
  : > "$DIAL"
  say "=== attempt $ATTEMPT: $LINK cellular --dial --subscription $SUB ==="
  date >> "$OUT" 2>&1
  sync
  "$LINK" cellular --dial --subscription $SUB > "$DIAL" 2>&1 &
  DIALPID=$!
  say "attempt $ATTEMPT dial pid=$DIALPID"
  i=0
  while [ $i -lt 600 ]; do
    grep -q '^connected:' "$DIAL" 2>/dev/null && break
    grep -q '^Error:' "$DIAL" 2>/dev/null && break
    kill -0 $DIALPID 2>/dev/null || break
    sleep 0.5
    i=$((i + 1))
  done
  ALIVE=no
  kill -0 $DIALPID 2>/dev/null && ALIVE=yes
  say "attempt $ATTEMPT ended: polls=$i dial_alive=$ALIVE"
  sync
  if grep -q '^connected:' "$DIAL" 2>/dev/null; then
    CONNECTED=yes
    say "=== attempt $ATTEMPT reached connected: ==="
    grep -n '^connected:' "$DIAL" >> "$OUT" 2>&1
    sync
    break
  fi
  say "=== attempt $ATTEMPT did not reach connected: (tail) ==="
  tail -n 4 "$DIAL" >> "$OUT" 2>&1
  kill $DIALPID 2>/dev/null
  sync
  ATTEMPT=$((ATTEMPT + 1))
  [ $ATTEMPT -le $MAXTRY ] && say "=== waiting 15 s before the next attempt ===" && sleep 15
done
say "=== connected=$CONNECTED after $ATTEMPT attempt(s) ==="
DIAL=$DIR/dial$ATTEMPT.out

say "=== dmesg since start (ipa / modem / mhi / qrtr / gsi) ==="
dmesg | tail -n +$((MARK0 + 1)) > "$DIR/dmesg_since_start.txt" 2>&1
grep -n -e 'ipa' -e 'IPA' -e 'mhi' -e 'MHI' -e 'modem' -e 'qrtr' -e 'glink' -e 'gsi' -e 'GSI' "$DIR/dmesg_since_start.txt" >> "$OUT" 2>&1
sync

say "=== bringing the rmnet interfaces up ==="
for n in rmnet_ipa0 "$IFACE"; do
  if [ -e "/sys/class/net/$n" ]; then
    b=$(cat /sys/class/net/$n/flags 2>/dev/null)
    toybox ifconfig "$n" up >> "$OUT" 2>&1
    say "$n: flags $b -> $(cat /sys/class/net/$n/flags 2>/dev/null)"
  else
    say "$n: absent"
  fi
done
sync

say "=== readback at connected (connected=$CONNECTED) ==="
snap s1
RX0=$(cat "/sys/class/net/$IFACE/statistics/rx_packets" 2>/dev/null)
TX0=$(cat "/sys/class/net/$IFACE/statistics/tx_packets" 2>/dev/null)
say "rx_packets before = ${RX0:-unreadable}"
say "tx_packets before = ${TX0:-unreadable}"
sync

say "=== /proc/net/route ==="
cat /proc/net/route >> "$OUT" 2>&1
sync

say "=== bound-interface ping ==="
GROUP=/proc/sys/net/ipv4/ping_group_range
RANGE_WAS=$(cat "$GROUP" 2>/dev/null)
echo "0 2147483647" > "$GROUP" 2>/dev/null
if toybox 2>/dev/null | tr ' ' '\n' | grep -qx ping; then
  say "--- toybox ping -c 4 -W 5 -I $IFACE 223.5.5.5 ---"
  sync
  toybox ping -c 4 -W 5 -I "$IFACE" 223.5.5.5 >> "$OUT" 2>&1
  say "ping rc=$?"
else
  say "(toybox ping absent: ICMP not attempted)"
fi
printf '%s' "$RANGE_WAS" > "$GROUP" 2>/dev/null
sync

RX1=$(cat "/sys/class/net/$IFACE/statistics/rx_packets" 2>/dev/null)
TX1=$(cat "/sys/class/net/$IFACE/statistics/tx_packets" 2>/dev/null)
say "rx_packets after = ${RX1:-unreadable}"
say "tx_packets after = ${TX1:-unreadable}"
if [ -n "$RX0" ] && [ -n "$RX1" ]; then say "rx_packets delta = $((RX1 - RX0))"; fi
if [ -n "$TX0" ] && [ -n "$TX1" ]; then say "tx_packets delta = $((TX1 - TX0))"; fi
sync

say "=== readback after the traffic (dial alive=$(kill -0 $DIALPID 2>/dev/null && echo yes || echo no)) ==="
snap s2
sync

say "=== the modem's counters as the dial read them ==="
grep -n -e 'bearer-stats' -e 'hold: ' "$DIAL" >> "$OUT" 2>&1
sync

say "=== the modem's counters through a client of its own (call still up) ==="
STOUT=$DIR/status.out
: > "$STOUT"
"$LINK" cellular --status > "$STOUT" 2>&1
say "status rc=$? bytes=$(wc -c < "$STOUT")"
cat "$STOUT" >> "$OUT" 2>&1
sync

say "=== the successful attempt's output, full ==="
cat "$DIAL" >> "$OUT" 2>&1
sync

say "=== waiting for the dial to end on its own ==="
i=0
while kill -0 $DIALPID 2>/dev/null && [ $i -lt 400 ]; do
  sleep 1
  i=$((i + 1))
  [ $((i % 10)) -eq 0 ] && sync
done
say "dial alive after waiting ${i}s: $(kill -0 $DIALPID 2>/dev/null && echo yes || echo no)"
sync

say "=== final readback, after the dial let go ==="
snap s3
sync

say "=== whether the modem asserted, and whether the SAR daemon was still up ==="
say "  qsap_sensors alive now: $(ps -A 2>/dev/null | grep qsap_sensors | wc -l) process(es)"
dmesg 2>/dev/null | grep -i -e "Smart Transmit" -e "fatal error received" -e "crash detected" >> "$OUT" 2>&1
say "  (no line above means the modem did not assert in this run)"
sync

kill $DIALPID 2>/dev/null
kill $LIVEPID 2>/dev/null
kill $WATCHPID 2>/dev/null
[ -n "$LOGPID" ] && kill $LOGPID 2>/dev/null
[ -n "$QPID" ] && kill $QPID 2>/dev/null
# The last of the kernel log, taken before the run ends: a reset after this
# would take the ring buffer with it and the copier would stop one pass short.
dmesg > "$DIR/dmesg-full-at-end.txt" 2>&1
# The reset this phone takes after a run comes a minute or two after this
# script ends, and everything above stops sampling before that. So one copier
# is left behind, detached, keeping the last 200 lines of the kernel log on the
# phone: a panic in the quiet after the run is what it is there to catch. It
# gives up after about twenty minutes, since a phone that did not reset leaves
# it nothing more to say.
AFTER="$DIR/kmsg-after-dial.txt"
KEEP='i=0; while [ $i -lt 240 ]; do dmesg 2>/dev/null | tail -n 200 >> '"$AFTER"'; i=$((i+1)); sleep 5; done'
if command -v setsid >/dev/null 2>&1; then
  setsid sh -c "$KEEP" >/dev/null 2>&1 &
else
  nohup sh -c "$KEEP" >/dev/null 2>&1 &
fi
say "post-run kernel log copier started -> $AFTER (last 200 lines, every 5s, up to 20 min)"
say "stopped dial=$DIALPID live=$LIVEPID watch=$WATCHPID log=${LOGPID:-none}"
say "kernel buffer at end: $(wc -l < "$DIR/dmesg-full-at-end.txt" 2>/dev/null) lines -> dmesg-full-at-end.txt"
say "dmesg-live lines=$(wc -l < "$LIVE" 2>/dev/null) ipa-watch lines=$(wc -l < "$WATCH" 2>/dev/null) logcat lines=$(wc -l < "$DIR/logcat-live.txt" 2>/dev/null)"
sync
say "=== dial-pmstats done (connected=$CONNECTED) ==="
date >> "$OUT" 2>&1
sync
echo "LOGDIR=$DIR"
echo "CONNECTED=$CONNECTED"

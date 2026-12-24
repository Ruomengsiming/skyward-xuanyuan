#!/system/bin/sh
# Trim the debug folder. Every run directory keeps its own copy of the whole
# kernel buffer now, so a run costs a megabyte or more; twelve of them plus the
# loose readings of the earlier probes are what this removes.
#
# What is removed is only what already lives on the Windows side:
#   - every run directory except the newest two, whose readings are the ones
#     still being read;
#   - the loose readings of the probes, all pulled to
#     E:\MiMoProject\Xiaomi15Ultra\diag_ipa_recovery_20261224\;
#   - the one-off probe scripts, all kept in E:\MiMoProject\Xiaomi15Ultra\scripts\.
# What stays is the four scripts the work still uses, the symlink they need, and
# the two newest runs.
#
# Every removal is named, so that what went is on the record even where the file
# no longer is.
BASE=/data/local/tmp/skyward-debug
OUT=$BASE/logs/housekeep-clean.txt
mkdir -p "$BASE/logs" || exit 9
: > "$OUT"
say() { echo "$@"; echo "$@" >> "$OUT"; }
say "=== housekeep-clean start ==="
date >> "$OUT" 2>&1
say "before: $(du -sk "$BASE" 2>/dev/null | awk '{print $1}')KB in $BASE"
sync

KEEP_NEWEST=2

say ""
say "=== run directories: keeping the newest $KEEP_NEWEST ==="
# Newest last, by the timestamp the name starts with, which is why the list is
# sorted by name and not by modification time.
ALL=$(ls -d "$BASE"/logs/2026*/ 2>/dev/null | sort)
COUNT=$(echo "$ALL" | grep -v '^$' | wc -l)
KEEP_FROM=$((COUNT - KEEP_NEWEST + 1))
i=0
for d in $ALL; do
  [ -d "$d" ] || continue
  i=$((i + 1))
  name=$(basename "$d")
  if [ "$i" -ge "$KEEP_FROM" ]; then
    say "  keep  $name  ($(du -sk "$d" 2>/dev/null | awk '{print $1}')KB)"
  else
    say "  remove $name  ($(du -sk "$d" 2>/dev/null | awk '{print $1}')KB)"
    rm -r "$d" 2>/dev/null
    sync
  fi
done
sync

say ""
say "=== loose readings, all already pulled to Windows ==="
for f in android-addr-probe.txt android-addr-live.txt android-dmesg-full.txt \
         android-ipa-live.txt android-mhi-sample.txt android-qrtr-lookup.txt \
         android-route-qrtr.txt dmesg-mhi-full.txt mhi-probe.txt mhi-probe2.txt \
         last-invocation.out; do
  if [ -e "$BASE/logs/$f" ]; then
    say "  remove logs/$f ($(du -k "$BASE/logs/$f" 2>/dev/null | awk '{print $1}')KB)"
    rm "$BASE/logs/$f"
  fi
done
for f in "$BASE"/logs/bg-*.out; do
  [ -e "$f" ] || continue
  say "  remove logs/$(basename "$f")"
  rm "$f"
done
for f in "$BASE"/bg-dial-*.out; do
  [ -e "$f" ] || continue
  say "  remove $(basename "$f")"
  rm "$f"
done
sync

say ""
say "=== one-off probe scripts, all kept in E:\\MiMoProject\\Xiaomi15Ultra\\scripts ==="
for f in android-addr-probe.sh android-ipa-live.sh android-mhi-sample.sh \
         android-route-qrtr.sh mhi-probe.sh mhi-probe2.sh qrtr-probe.sh \
         portprobe.sh; do
  if [ -e "$BASE/$f" ]; then
    say "  remove $f"
    rm "$BASE/$f"
  fi
done
sync

say ""
say "=== what is left ==="
for f in "$BASE"/*; do
  [ -e "$f" ] || continue
  say "  $(basename "$f")"
done
say "--- run directories kept ---"
for d in "$BASE"/logs/2026*/; do
  [ -d "$d" ] || continue
  say "  $(basename "$d")  ($(du -sk "$d" 2>/dev/null | awk '{print $1}')KB, $(ls "$d" 2>/dev/null | wc -l) files)"
done
say "--- loose files kept ---"
for f in "$BASE"/logs/*; do
  [ -f "$f" ] || continue
  say "  logs/$(basename "$f")  ($(du -k "$f" 2>/dev/null | awk '{print $1}')KB)"
done

say ""
say "after: $(du -sk "$BASE" 2>/dev/null | awk '{print $1}')KB in $BASE"
df -h /data 2>&1 | head -3 >> "$OUT" 2>&1
say "=== housekeep-clean done ==="
sync
echo "OUT=$OUT"

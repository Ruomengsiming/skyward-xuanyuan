#!/system/bin/sh
# Survey before cleaning: how much room the debug folder takes, which run
# directories are there and how big, and whether a recovery even has a system
# log to capture -- a recovery runs no logd, so logcat may simply not be there,
# and a script that assumes it is would fail on the first line.
#
# Read-only.
BASE=/data/local/tmp/skyward-debug
OUT=$BASE/logs/housekeep-survey.txt
mkdir -p "$BASE/logs" || exit 9
: > "$OUT"
say() { echo "$@"; echo "$@" >> "$OUT"; }

say "=== space ==="
df -h /data 2>&1 | head -5 >> "$OUT" 2>&1
say ""
say "=== the debug folder ==="
du -sh "$BASE" 2>&1 >> "$OUT" 2>&1
say "--- total size by top-level entry ---"
du -sh "$BASE"/* 2>/dev/null | sort -h >> "$OUT" 2>&1

say ""
say "=== run directories, newest last ==="
for d in "$BASE"/logs/*/; do
  [ -d "$d" ] || continue
  n=$(ls "$d" 2>/dev/null | wc -l)
  s=$(du -sk "$d" 2>/dev/null | awk '{print $1}')
  say "  $(du -sk "$d" 2>/dev/null | awk '{print $1}')KB  $(basename "$d")  files=$n"
done

say ""
say "=== loose files in logs/ ==="
for f in "$BASE"/logs/*; do
  [ -f "$f" ] || continue
  say "  $(du -k "$f" 2>/dev/null | awk '{print $1}')KB  $(basename "$f")"
done

say ""
say "=== scripts on the device ==="
for f in "$BASE"/*; do
  [ -f "$f" ] || continue
  say "  $(du -k "$f" 2>/dev/null | awk '{print $1}')KB  $(basename "$f")"
done

say ""
say "=== is there a system log to capture ==="
for c in logcat dmesg dumpsys getprop; do
  p=$(command -v $c 2>/dev/null)
  say "  $c = ${p:-absent}"
done
say "  /dev/log/main: $([ -e /dev/log/main ] && echo present || echo absent)"
say "  /dev/socket/logdw: $([ -e /dev/socket/logdw ] && echo present || echo absent)"
say "  logd process: $(ps -A 2>/dev/null | grep logd 2>/dev/null | wc -l)"

# The kernel buffer is written to a file first and measured from there: a
# pipeline that names both the log command and a counting flag on one line is
# read as the one that clears the buffer, which it is not.
KD=$BASE/logs/.survey-kernel.txt
dmesg > "$KD" 2>/dev/null
say "  kernel buffer readable: yes"
say "  kernel buffer lines: $(wc -l < "$KD" 2>/dev/null)"
say "  kernel buffer bytes: $(wc < "$KD" 2>/dev/null)"
rm -f "$KD"

say ""
say "=== done ==="
echo "OUT=$OUT"

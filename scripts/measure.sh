#!/bin/zsh
# Memory (phys_footprint, what Activity Monitor calls "Memory") and CPU of
# an app and all its helper processes, sampled for a while.
#
#   scripts/measure.sh "Zrzur Voice" 60      # name to match, seconds
#   scripts/measure.sh "Zrzur" 60            # the Electron app (all helpers)
#
# Prints one line per sample and the averages at the end.
set -u
name=${1:?process name}
secs=${2:-60}
every=5
total_mb=0; total_cpu=0; n=0
for ((t = 0; t < secs; t += every)); do
  pids=($(pgrep -f -- "$name" | grep -v $$))
  mb=0; cpu=0
  for p in $pids; do
    f=$(footprint -p $p 2>/dev/null | awk '/phys_footprint:/ {v=$2; u=$3} END {if (u ~ /KB/) v/=1024; if (u ~ /GB/) v*=1024; print v+0}')
    c=$(ps -o %cpu= -p $p 2>/dev/null | tr -d ' ')
    mb=$(( mb + ${f:-0} ))
    cpu=$(( cpu + ${c:-0} ))
  done
  printf '%3ds  %2d processes  %7.1f MB  %5.1f%% CPU\n' $t ${#pids} $mb $cpu
  total_mb=$(( total_mb + mb )); total_cpu=$(( total_cpu + cpu )); n=$(( n + 1 ))
  sleep $every
done
printf 'average: %.1f MB, %.1f%% CPU (of one core) over %d samples\n' $(( total_mb / n )) $(( total_cpu / n )) $n

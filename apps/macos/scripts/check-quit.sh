#!/bin/bash
# After a self test that ended with a real Quit during a run (BUG-frank-koala-TEA9): nothing the
# app started may be left, and the edit made just before quitting must be in the file.
#   check-quit.sh <self test scratch folder>
set -uo pipefail
fail=0
left=$(ps -axo pid,ppid,pgid,state,etime,command | grep -F -e "$1" | grep -v -e grep -e check-quit)
child=$(sed -nE 's/.*"spawned":([0-9]+).*/\1/p' "$1/quit-trace.ndjson" | tail -1)
if [ -z "$child" ]; then echo "  ✘ the run before quitting never started its child process"; fail=1; fi
if [ -n "$child" ] && kill -0 "$child" 2>/dev/null; then left="$left"$'\n'"$(ps -o pid,ppid,pgid,command -p "$child")"; fi
if [ -n "$left" ]; then echo "  ✘ still running after Quit:"; echo "$left"; fail=1; else echo "  ✔ nothing the app started is left after Quit"; fi
if grep -rqs "saved on quit" "$1" --include='*.cutproj'; then echo "  ✔ the last edit was saved on Quit"; else echo "  ✘ the last edit wasn't saved on Quit"; fail=1; fi
events=$(ls -t "$1"/out/*/logs/events.ndjson 2>/dev/null | head -1)
if [ -n "$events" ] && grep -q '"run_finished"' "$events"; then echo "  ✔ the stopped run's log is complete"; else echo "  ✘ the stopped run's log has no end (${events:-none})"; fail=1; fi
exit $fail

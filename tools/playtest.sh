#!/usr/bin/env bash
# The automatic playback test. See superdoc/architecture/playtest.md.
#
#   tools/playtest.sh [SCENARIO...]        simulated: no login, no network, no sound
#   tools/playtest.sh --live --mixed URI --spotify URI [--volume N]
#                                          YOUR real login and player; only a person starts this
#
# CARGO_TARGET_DIR sets the build folder, PLAYTEST_JOBS how many scenarios run at once.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/tmp/spotagui-playtest-target}
jobs=${PLAYTEST_JOBS:-12}
features=spotagui,self-update
# Under the build folder, never the repo or /tmp (RAM).
work=$CARGO_TARGET_DIR/playtest

live= mixed= spotify= volume=0 only=()
while [ $# -gt 0 ]; do
  case $1 in
    --live) live=1 ;;
    --mixed) mixed=$2; shift ;;
    --spotify) spotify=$2; shift ;;
    --volume) volume=$2; shift ;;
    -*) echo "unknown argument $1" >&2; exit 2 ;;
    *) only+=("$1") ;;
  esac
  shift
done

mkdir -p "$work"
echo "building..." >&2
(cd "$root" && cargo test --no-default-features --features "$features" --lib --no-run) 2>"$work/build.log" ||
  { cat "$work/build.log" >&2; exit 1; }
binary=$(sed -n 's/.*Executable unittests src\/lib\.rs (\(.*\))$/\1/p' "$work/build.log" | tail -1)
case $binary in
  /*) ;;
  *) binary=$root/$binary ;;
esac
test=runtime::egui::playtest

table() {
  local columns="SCENARIO|PROFILE|STEP|EXPECTED|HAPPENED|WINDOW ms|SOUND ms|RESULT"
  { echo "$columns"; grep -h '^PT|' "$@" | cut -d'|' -f2-; } | column -t -s'|'
}

if [ -n "$live" ]; then
  run=$work/live
  rm -rf "$run" && mkdir -p "$run"
  # Ctrl+C is the test's: it restores the player, and this shell waits for it.
  trap : INT
  status=0
  SPOTAGUI_PLAYTEST_LIVE=yes-it-is-me SPOTAGUI_PLAYTEST_MIXED=$mixed \
    SPOTAGUI_PLAYTEST_SPOTIFY=$spotify SPOTAGUI_PLAYTEST_VOLUME=$volume \
    SPOTAGUI_PLAYTEST_DIR=$run SPOTATUI_SKIP_UPDATE=1 \
    "$binary" "$test::live::playtest_live" --exact --ignored --nocapture --test-threads=1 |
    tee "$run/log" || status=$?
  echo
  table "$run/log"
  exit "$status"
fi

run=$work/sim
rm -rf "$run" && mkdir -p "$run"

# One process per scenario and answer profile, each with a home of its own.
one() {
  scenario=$1 profile=$2
  dir=$run/$scenario.$profile
  mkdir -p "$dir/runtime"
  chmod 700 "$dir/runtime"
  # No network but loopback where the system allows an own namespace.
  isolate=()
  if unshare -rn true 2>/dev/null; then
    isolate=(unshare -rn sh -c 'ip link set lo up 2>/dev/null; exec "$@"' sh)
  fi
  status=0
  env -i PATH="$PATH" HOME="$dir" SPOTAGUI_PLAYTEST_HOME="$dir" TMPDIR="$dir" \
    XDG_CONFIG_HOME="$dir/config" XDG_STATE_HOME="$dir/state" XDG_CACHE_HOME="$dir/cache" \
    XDG_DATA_HOME="$dir/data" XDG_RUNTIME_DIR="$dir/runtime" \
    SPOTATUI_LAST_SESSION_PATH="$dir/last_session.yml" SPOTATUI_SKIP_UPDATE=1 \
    SPOTAGUI_PLAYTEST_HEADLESS=1 SPOTAGUI_PLAYTEST_SCENARIO="$scenario" \
    SPOTAGUI_PLAYTEST_PROFILE="$profile" ${SPOTAGUI_PLAYTEST_TRACE:+SPOTAGUI_PLAYTEST_TRACE=1} \
    http_proxy=http://127.0.0.1:9 https_proxy=http://127.0.0.1:9 no_proxy=127.0.0.1 \
    "${isolate[@]}" timeout 300 "$binary" "$test::playtest_sim" --exact --ignored --nocapture \
    >"$dir/log" 2>&1 || status=$?
  # A run that broke without reporting a step is a failure of its own.
  if [ "$status" -ne 0 ] && ! grep -q '^PT|.*|FAIL' "$dir/log"; then
    reason=$(grep -m1 -A1 'panicked' "$dir/log" | tr '\n|' '  ' || true)
    echo "PT|$scenario|$profile|(run)|the run finishes|exit $status $reason|-|-|FAIL" >>"$dir/log"
  fi
}
export -f one
export run binary test

home=$run/list
mkdir -p "$home"
pairs=$(HOME=$home XDG_CONFIG_HOME=$home/config "$binary" "$test::playtest_list" \
  --exact --ignored --nocapture 2>/dev/null | sed -n 's/^PTL //p')
if [ ${#only[@]} -gt 0 ]; then
  pairs=$(grep -E "^($(IFS='|'; echo "${only[*]}")) " <<<"$pairs" || true)
fi
[ -n "$pairs" ] || { echo "no such scenario" >&2; exit 2; }

echo "running $(wc -l <<<"$pairs") scenario runs, $jobs at a time..." >&2
start=$SECONDS
# The longest runs first.
{ grep ' veryslow$' <<<"$pairs" || true; grep -v ' veryslow$' <<<"$pairs" || true; } |
  xargs -P "$jobs" -n 2 bash -c 'one "$0" "$1"'

mapfile -t logs < <(while read -r scenario profile; do echo "$run/$scenario.$profile/log"; done <<<"$pairs")
table "${logs[@]}"
total=$(cat "${logs[@]}" | grep -c '^PT|' || true)
failed=$(cat "${logs[@]}" | grep -c '^PT|.*|FAIL\*\?$' || true)
echo
echo "$((total - failed)) of $total steps passed, $failed failed (FAIL* follows an earlier failure), $((SECONDS - start)) s; logs in $run"
[ "$failed" -eq 0 ]

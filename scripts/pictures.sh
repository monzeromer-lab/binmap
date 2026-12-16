#!/bin/bash
# Draw every page and compare it with the picture that was kept.
#
#   scripts/pictures.sh          compare, and fail on a page that looks different
#   scripts/pictures.sh --keep   keep what is drawn now, after looking at it
#
# Drawn by Mesa's software driver on a screen nobody sees, so that the machine's
# own graphics card has no say. What is drawn, and where it differs, is left in
# target/pictures.
set -euo pipefail
cd "$(dirname "$0")/.."

# Two versions of the driver round a colour or an edge differently. A pixel
# this close is the same one, and this many others are still the same page.
CLOSE=8%
PIXELS=150

if [ "${1:-}" != --inside ]; then
  for tool in xvfb-run import compare; do
    command -v "$tool" > /dev/null || { echo "$tool is needed: apt install xvfb imagemagick" >&2; exit 2; }
  done
  driver=$(ls /usr/share/vulkan/icd.d/lvp_icd*.json 2> /dev/null | head -1)
  [ -n "$driver" ] || { echo "Mesa's software driver is needed: apt install mesa-vulkan-drivers" >&2; exit 2; }
  cargo build --quiet -p binmap-gui --example pages
  env -u WAYLAND_DISPLAY VK_DRIVER_FILES="$driver" VK_ICD_FILENAMES="$driver" \
    xvfb-run -a -s "-screen 0 1440x900x24" "$0" --inside "${1:-}"
  exit
fi

keep=${2:-}
kept=crates/binmap-gui/pictures
drawn=target/pictures
pages=${CARGO_TARGET_DIR:-target}/debug/examples/pages
rm -rf "$drawn"
mkdir -p "$drawn"
wrong=0
for page in $("$pages"); do
  "$pages" "$page" 2> "$drawn/$page.log" &
  window=$!
  # Until it has drawn something, and then draws the same again.
  before=
  steady=
  for _ in $(seq 60); do
    sleep 0.5
    import -window root "$drawn/$page.png"
    [ "$(identify -format %k "$drawn/$page.png")" -gt 8 ] || continue
    now=$(identify -format %# "$drawn/$page.png")
    [ "$now" != "$before" ] || { steady=yes; break; }
    before=$now
  done
  kill "$window" 2> /dev/null || true
  wait "$window" 2> /dev/null || true
  if [ -z "$steady" ]; then
    echo "FAIL  $page: it never finished drawing"
    tail -3 "$drawn/$page.log"
    wrong=1
  elif [ "$keep" = --keep ]; then
    convert "$drawn/$page.png" -strip "$kept/$page.png"
    echo "kept  $page"
  elif [ ! -f "$kept/$page.png" ]; then
    echo "FAIL  $page: there is no picture of it. Keep one with --keep"
    wrong=1
  else
    differ=$(compare -metric AE -fuzz "$CLOSE" "$kept/$page.png" "$drawn/$page.png" \
      "$drawn/$page-differs.png" 2>&1) || true
    differ=${differ%% *}
    if [[ "$differ" =~ ^[0-9]+$ ]] && [ "$differ" -le "$PIXELS" ]; then
      echo "ok    $page ($differ pixels)"
      rm -f "$drawn/$page-differs.png"
    else
      echo "FAIL  $page: $differ pixels are not as they were. See $drawn/$page-differs.png"
      wrong=1
    fi
  fi
done
exit "$wrong"

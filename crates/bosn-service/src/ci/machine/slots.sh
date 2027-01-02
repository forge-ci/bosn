# shellcheck shell=sh
# The shared engine's slot table (#544), run inside the engine as
# `sh -ec <this> sh <op> [args]`. Every operation holds one lock, so a
# lease never races a retirement. /run is the engine's private tmpfs: the
# table lives and dies with the engine.
#   lease <max> <holder...>  -> "slot N" | "preparing" | "retiring" | "full"
#   ready                    -> "ok"  (the maker prepared the engine)
#   release <n> <run>        -> "ok" | "stale"
#   survey                   -> "held N <holder>"..., "idle S", flags
#   request                  -> "ok"  (retire once empty)
#   retire                   -> survey, then "begun" when none is held
d=/run/bosn-slots
mkdir -p "$d"
exec 9>"$d/.lock"
flock 9
[ -e "$d/last" ] || touch "$d/last"
op=$1
shift
case "$op" in
lease | lease-native)
  max=$1
  shift
  if [ "$op" = lease-native ] && [ ! -e "$d/native-until" ] && [ ! -L "$d/native-until" ]; then
    echo preparing; exit 0
  fi
  if [ -e "$d/native-until" ] || [ -L "$d/native-until" ]; then
    [ -f "$d/native-until" ] && [ ! -L "$d/native-until" ] || exit 2
    until=$(cat "$d/native-until")
    case "$until" in *[!0-9]* | '') echo 'bad native cutoff' >&2; exit 2 ;; esac
    if [ "$(date +%s)" -ge "$until" ]; then
      touch "$d/requested"
      echo retiring; exit 0
    fi
  fi
  if [ -e "$d/retiring" ]; then echo retiring; exit 0; fi
  if [ ! -e "$d/ready" ]; then echo preparing; exit 0; fi
  i=0
  while [ "$i" -lt "$max" ]; do
    if mkdir "$d/$i" 2>/dev/null; then
      echo "$*" > "$d/$i/holder"
      touch "$d/last"
      echo "slot $i"
      exit 0
    fi
    i=$((i + 1))
  done
  echo full
  ;;
release)
  case "$1" in *[!0-9]* | '') echo "bad slot" >&2; exit 2 ;; esac
  if [ ! -f "$d/$1/holder" ]; then echo stale; exit 0; fi
  read -r run _rest < "$d/$1/holder"
  if [ "$run" != "$2" ]; then echo stale; exit 0; fi
  rm -rf "${d:?}/$1"
  touch "$d/last"
  echo ok
  ;;
request)
  touch "$d/requested"
  echo ok
  ;;
ready)
  touch "$d/ready"
  echo ok
  ;;
ready-native)
  until=$1
  case "$until" in *[!0-9]* | '') echo 'bad native cutoff' >&2; exit 2 ;; esac
  [ "$(date +%s)" -lt "$until" ] || { echo 'native admission expired' >&2; exit 2; }
  if [ -e "$d/native-until" ] || [ -L "$d/native-until" ]; then
    [ -f "$d/native-until" ] && [ ! -L "$d/native-until" ] &&
      [ "$(cat "$d/native-until")" = "$until" ] || exit 2
  else
    printf '%s\n' "$until" >"$d/native-until"
  fi
  touch "$d/ready"
  echo ok
  ;;
survey | retire)
  held=0
  for s in "$d"/[0-9]*; do
    [ -d "$s" ] || continue
    held=$((held + 1))
    echo "held ${s##*/} $(cat "$s/holder" 2>/dev/null)"
  done
  echo "idle $(($(date +%s) - $(stat -c %Y "$d/last")))"
  if [ -e "$d/requested" ]; then echo requested; fi
  if [ "$op" = retire ] && [ "$held" -eq 0 ]; then touch "$d/retiring"; fi
  if [ -e "$d/retiring" ]; then echo retiring; fi
  ;;
*)
  echo "unknown slot operation $op" >&2
  exit 2
  ;;
esac

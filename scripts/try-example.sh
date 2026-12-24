#!/usr/bin/env bash
# Runs a sample app through schemagap in a temporary copy, once for each change in its "changes" folder.
# usage: try-example.sh SCHEMAGAP APP MIGRATIONS_FOLDER CHANGE:EXIT_CODE:BREAKS[:old] ...
set -euo pipefail; bin=$(realpath "$1"); app=$(cd "$2" && pwd); to=$3; shift 3
w=$(mktemp -d); cd "$w"; trap 'cd /; rm -rf "$w"' EXIT; cp -r "$app"/. .; mv changes "$w.changes"; trap 'cd /; rm -rf "$w" "$w.changes"' EXIT
g() { git -c user.name=t -c user.email=t@example.com -c core.autocrlf=false "$@"; }
g init -q; g add .; g commit -qm one; g tag v1.0.0; bash prepare.sh > "$w.prep" 2>&1 || { tail "$w.prep"; exit 1; }; rm "$w.prep"
"$bin" record 2> err.txt || { tail -n 30 err.txt; exit 1; }; grep -E "^Project|^Captured" err.txt; mv baseline.schemagap "$w.changes/"
for c in "$@"; do IFS=: read -r file want breaks mode <<< "$c"; f=$(ls -d "$w.changes/$file"*); cp -r "$f" "$to/"; g add "$to"; g commit -qm "$file"
  code=0; if [ "${mode:-}" = old ]; then "$bin" check --old > out.txt 2> err.txt || code=$?; else "$bin" check --baseline "$w.changes/baseline.schemagap" > out.txt 2> err.txt || code=$?; fi
  n=$(awk '/^BREAKS/{n+=$2} END{print n+0}' out.txt); m=$(grep -c "migration: unknown" out.txt || true)
  echo "## $file ${mode:-}: exit $code (want $want), $n break (want $breaks), $m without a migration"; grep -E "^(BREAKS|LIKELY|WARNING)|migration:|^fix" out.txt | sort -u | cut -c1-170 | sed 's/^/   /' || true
  [ "$code" = "$want" ] && [ "$n" = "$breaks" ] && [ "$m" = 0 ] || { cat out.txt; tail -n 30 err.txt; exit 1; }
  g rm -rq "$to/$(basename "$f")"; g commit -qm "undo"; rm -f out.txt err.txt
done
[ -z "$(git status --porcelain)" ] && [ "$(git worktree list | wc -l)" = 1 ] && echo "working folder unchanged, no copies left"

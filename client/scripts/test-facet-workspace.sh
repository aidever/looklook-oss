#!/usr/bin/env bash
# Run an already-built LookLook test binary against an isolated Facet runtime.
set -euo pipefail
: "${FACET_SERVER:?set FACET_SERVER}" "${FACET_BROWSER:?set FACET_BROWSER}"
testbin=${1:?pass the cargo test --no-run test executable}
testcase=${2:-browser::workspaces::tests::paired_session}
state=$(mktemp -d)
site=$(mktemp -d)
cleanup() {
  if [[ -n ${browser_pid:-} ]]; then kill "$browser_pid" 2>/dev/null || true; wait "$browser_pid" || true; fi
  if [[ -n ${web_pid:-} ]]; then kill "$web_pid" 2>/dev/null || true; wait "$web_pid" || true; fi
  rm -rf -- "$state" "$site"
}
trap cleanup EXIT
cat > "$site/index.html" <<'HTML'
<!doctype html><title>Workspace</title><body style="height:2400px"><button>test</button><canvas width=100 height=100></canvas><input type=file aria-label="File">
<script>let n=0;setInterval(()=>{let c=document.querySelector('canvas').getContext('2d');c.fillStyle=(++n%2)?'red':'blue';c.fillRect(0,0,100,100)},120)</script>
HTML
python3 -u -m http.server 0 --directory "$site" --bind 127.0.0.1 >"$state/web.log" 2>&1 &
web_pid=$!
XDG_RUNTIME_DIR="$state" "$FACET_SERVER" --workspaces --state "$state" --browser "$FACET_BROWSER" \
    --listen 127.0.0.1:0 --public-host 127.0.0.1 about:blank >"$state/server.log" 2>&1 &
browser_pid=$!
for n in {1..100}; do
  if grep -q 'input link up' "$state/server.log"; then break; fi
  sleep .1
done
grep -q 'input link up' "$state/server.log"
port=$(sed -nE '1s/.*port ([0-9]+) .*/\1/p' "$state/web.log")
test -n "$port"
sleep 2
FACET_TEST_LINK_FILE="$state/link.txt" FACET_TEST_ORIGIN="http://127.0.0.1:$port" \
  "$testbin" --ignored --exact "$testcase"

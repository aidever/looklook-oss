#!/bin/sh
# Run on a Docker host after building looklook and looklook-termd.
# Only the disposable container sees the test installation and its data.
set -eu
cd "$(dirname "$0")/.."
bin=${1:-target/debug}
bin=$(cd "$bin" && pwd)
for program in looklook looklook-termd; do test -x "$bin/$program"; done
for uid in 0 1000; do
  docker run --rm -i --network none --tmpfs /run:mode=1777 --user "$uid" \
    -v "$bin/looklook:/pkg/looklook:ro" -v "$bin/looklook-termd:/pkg/looklook-termd:ro" \
    -v "$PWD/packaging:/scripts:ro" debian:13-slim /bin/sh -eu <<'SH'
if [ "$(id -u)" = 0 ]; then
  export HOME=/root
  share=/usr/local/share
  fish=/etc/fish/completions/looklook.fish
else
  export HOME=/tmp/test-user
  share=$HOME/.local/share
  fish=$HOME/.config/fish/completions/looklook.fish
fi
export PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin
mkdir -p "$HOME" /tmp/src/fonts /tmp/src/LICENSES
cd /tmp/src
cp /pkg/looklook /pkg/looklook-termd .
touch looklook-term
cp /scripts/install-linux.sh install.sh
cp /scripts/completions-linux.sh .
printf '# keep me\n' > "$HOME/.bashrc"
cp "$HOME/.bashrc" /tmp/original
cp /scripts/stop-linux.sh stop.sh
cp /scripts/uninstall-linux.sh uninstall.sh
LOOKLOOK_CONTAINER=1 sh install.sh --no-start
cd "$HOME"
ll=$(command -v looklook)
# No external commands, shell initialization or server needed for sh candidates.
test "$(PATH=/empty "$ll" completion sh access la)" = lan
test "$(PATH=/empty "$ll" completion sh logs --fo)" = --follow
test "$(PATH=/empty "$ll" completion sh access lan o)" = "$(printf 'on\noff')"
looklook completion sh st > /tmp/candidates
grep -qx start /tmp/candidates
grep -qx stop /tmp/candidates
grep -qx status /tmp/candidates
bash -o pipefail -c 'looklook completion bash | head -n 1 >/dev/null'
if grep -E 'install-version|ssh-proxy|--initial' "$share/bash-completion/completions/looklook"; then exit 1; fi
test -s "$share/zsh/site-functions/_looklook"
test -s "$fish"
bash -n "$share/bash-completion/completions/looklook"
sh /tmp/src/completions-linux.sh install "$(dirname "$(readlink "$ll")")"
test "$(grep -c '# looklook:bash:completion' "$HOME/.bashrc")" = 1
bash -ic 'complete -p looklook && COMP_WORDS=(looklook st) && COMP_CWORD=1 && _looklook looklook st looklook && [[ "${COMPREPLY[*]}" == "start stop status" ]]'
if command -v zsh >/dev/null; then zsh -ic '[[ "$_comps[looklook]" == _looklook ]]'; fi
if command -v fish >/dev/null; then fish -ic 'complete -C "looklook st"' | grep '^status'; fi
if looklook status; then exit 1; fi
looklook start
looklook start
looklook doctor
looklook access code on >/dev/null
looklook status | grep -F hidden
looklook logs -n 1
looklook restart
looklook --home /tmp/second start
looklook --home /tmp/second stop
if looklook --home /tmp/second status; then exit 1; fi
looklook doctor
if looklook uninstall --purge </dev/null; then exit 1; fi
looklook doctor
looklook stop
looklook stop
looklook uninstall
test -f "$HOME/.local/share/looklook/looklook.db"
test ! -L "$ll"
cmp "$HOME/.bashrc" /tmp/original
test ! -L "$share/bash-completion/completions/looklook"
test ! -L "$fish"
test ! -L "$share/zsh/site-functions/_looklook"

# Reinstall over the retained fixture. Only a matching interactive reply may purge it.
LOOKLOOK_CONTAINER=1 sh /tmp/src/install.sh --no-start
if printf 'no\n' | script -qec 'looklook uninstall --purge' /dev/null; then exit 1; fi
test -f "$HOME/.local/share/looklook/looklook.db"
printf 'DELETE\n' | script -qec 'looklook uninstall --purge' /dev/null
test ! -e "$HOME/.local/share/looklook"

# Record the arguments sent to systemd without touching a host service.
mkdir -p /run/systemd/system /tmp/stubs
if [ "$(id -u)" = 0 ]; then
  unit=/etc/systemd/system
  scope=''
else
  unit=$HOME/.config/systemd/user
  scope='--user '
fi
mkdir -p "$unit"
touch "$unit/looklook.service"
printf '#!/bin/sh\necho "$*" > /tmp/args\n' >/tmp/stubs/systemctl
chmod +x /tmp/stubs/systemctl
cp /tmp/stubs/systemctl /tmp/stubs/journalctl
export PATH=/tmp/stubs:$PATH
/pkg/looklook stop
test "$(cat /tmp/args)" = "${scope}stop looklook.service"
/pkg/looklook logs -f -n 15
test "$(cat /tmp/args)" = "${scope}--no-pager -u looklook.service -n 15 -f"
SH
done

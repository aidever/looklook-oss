#!/bin/sh
# Called by both uninstall paths and by install.sh, including Docker installs.
set -eu
action=$1
prefix=$2
dir=$prefix/completions
case $action in install|remove) ;; *) exit 2 ;; esac
if [ "$(id -u)" = 0 ]; then
  share=/usr/local/share
  fish=/etc/fish/completions/looklook.fish
else
  share=${XDG_DATA_HOME:-$HOME/.local/share}
  fish=${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions/looklook.fish
fi

# Shell frameworks may already have a user-supplied definition. Leave it intact.
completion() {
  shell=$1 dest=$2
  file=$dir/$shell
  if [ "$action" = remove ]; then
    if [ "$(readlink "$dest" 2>/dev/null || true)" = "$file" ]; then rm -f "$dest" || return 1; fi
    return 0
  fi
  mkdir -p "$dir" "${dest%/*}" || return 1
  LOOKLOOK_NO_VERSIONS=1 "$prefix/looklook" completion "$shell" >"$file.new" || return 1
  mv -f "$file.new" "$file" || return 1
  if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
    ln -s "$file" "$dest" || return 1
  elif [ "$(readlink "$dest" 2>/dev/null || true)" != "$file" ]; then
    return 0
  fi
  case $shell in
    bash|zsh) startup "$shell" "$3" || return 1 ;;
  esac
}

# The installer runs in a child process. Load the generated file in new
# interactive shells even without bash-completion or a preconfigured fpath.
startup() {
  shell=$1 rc=$2
  if [ -L "$rc" ]; then rc=$(readlink -f "$rc") || return 1; fi
  if [ "$action" = install ]; then
    if ! command -v "$shell" >/dev/null 2>&1 && [ ! -f "$rc" ]; then return 0; fi
    if [ -f "$rc" ] && grep -qF "# looklook:$shell:completion" "$rc"; then return 0; fi
  elif [ ! -f "$rc" ]; then
    return 0
  fi
  # Quote paths without interpolating user-controlled text as shell syntax.
  case $dir in *'
'*) return 1 ;; esac
  quoted=$(printf '%s' "$dir/$shell" | sed "s/'/'\"'\"'/g") || return 1
  case $shell in
    bash) init='! complete -p looklook >/dev/null 2>&1' ;;
    zsh)
      init='{ (( $+functions[compdef] )) || { autoload -Uz compinit && compinit -i -D; }; } && [[ -z ${_comps[looklook]-} ]]' ;;
  esac
  line=$(printf "if [[ \$- == *i* && -r '%s' ]] && %s; then . '%s'; fi # looklook:%s:completion\n" "$quoted" "$init" "$quoted" "$shell")
  if [ "$action" = remove ]; then
    # Keep any edits made by the user, including edits on the marked line.
    n=$(grep -nFx "$line" "$rc" | head -n 1 | cut -d: -f1)
    if [ -n "$n" ]; then
      sed -i "${n}d" "$rc" || return 1
      if [ -f "$dir/$shell.created" ] && [ ! -s "$rc" ]; then rm -f "$rc" || return 1; fi
    fi
    return 0
  fi
  mkdir -p "${rc%/*}" || return 1
  if [ ! -e "$rc" ]; then touch "$dir/$shell.created" || return 1; fi
  if [ -s "$rc" ] && [ -n "$(tail -c 1 "$rc")" ]; then printf '\n' >>"$rc" || return 1; fi
  printf '%s\n' "$line" >>"$rc" || return 1
}

bashrc=$HOME/.bashrc
zshrc=${ZDOTDIR:-$HOME}/.zshrc
if [ "$action" = remove ]; then
  startup bash "$bashrc"
  startup zsh "$zshrc"
fi
failed=0
completion bash "$share/bash-completion/completions/looklook" "$bashrc" || failed=1
completion zsh "$share/zsh/site-functions/_looklook" "$zshrc" || failed=1
completion fish "$fish" || failed=1
exit "$failed"

#!/bin/bash
# Invoked with positional arguments by install_requirement. Keep all plugin
# metadata out of shell source; this also makes the exact program testable.
plugin_name=$1
agent_name=$2
agent_bin=$3
marketplace=$4
plugin_id=$5
install_verb=$6
completion_file=$7
# The directory of the git the Git binary path setting names, empty when it
# is unset or too old. First on PATH so the agent's marketplace clone uses
# it, not an old system git. A ':' would split it into two PATH entries.
git_dir=${8:-}
# `install` (the default) or `update`. An update refreshes the marketplace
# named `market_name` with `plugin marketplace <refresh_verb>` (skipped when
# either is empty), then runs `plugin <install_verb> <id>`, with `-s scope`
# when one is given.
mode=${9:-install}
refresh_verb=${10:-}
market_name=${11:-}
scope=${12:-}
case $git_dir in *:*) git_dir= ;; esac
if [ -n "$git_dir" ]; then
    PATH="$git_dir:$PATH"
    export PATH
fi

finish() {
    install_status=$?
    trap - EXIT
    printf '\n'
    if [ "$mode" = update ]; then
        if [ "$install_status" -eq 0 ]; then
            printf '%s\n' 'Updated. Start a new agent session to load the new version.'
        else
            printf 'Update failed (exit %s). Review the output above, then retry from Extensions.\n' "$install_status"
        fi
    elif [ "$install_status" -eq 0 ]; then
        printf '%s\n' 'Installed. Return to Extensions to review hooks and set up this workspace.'
        printf '%s\n' 'Start a new agent session to load the installed plugin.'
    else
        printf 'Install failed (exit %s). Review the output above, then retry from Extensions.\n' "$install_status"
    fi
    # Ordinary PTYs disappear on exit. Keep this operation's result visible
    # until acknowledged, including failures that finish before UI attachment.
    if [ -t 0 ]; then
        printf '\nPress Enter to close this terminal.'
    fi
    # The title is presentation only. Probe invalidation uses a private file,
    # because plugin names and CLI output can contain arbitrary OSC sequences.
    if [ "$mode" = update ]; then
        printf '\033]2;Plugin update finished\007'
    else
        printf '\033]2;Plugin installation finished\007'
    fi
    printf '1' > "$completion_file"
    if [ -t 0 ]; then
        IFS= read -r acknowledgement
    fi
    exit "$install_status"
}
trap finish EXIT

explain_claude_git_failure() {
    # Check only after a failed fetch: local or already-cached marketplaces
    # can install successfully without modern Git. Codex has its own fetcher.
    [ "$agent_name" = claude ] || return 0
    if ! command -v git >/dev/null 2>&1; then
        printf '%s\n' 'Claude needs Git to fetch this marketplace, but git is not on PATH.'
        printf '%s\n' 'Set Settings > Git binary path (or add your Git setup command in Settings > Environment), then retry.'
        return 0
    fi
    git_help=$(LC_ALL=C git clone -h 2>&1)
    case "$git_help" in
        *shallow-submodules*) ;;
        *)
            printf 'Claude needs a Git that supports --shallow-submodules.\nFound: %s (%s).\n' "$(git --version 2>&1)" "$(command -v git)"
            printf '%s\n' 'Set Settings > Git binary path to a newer git (or load one in Settings > Environment), then retry.'
            ;;
    esac
}

if [ "$mode" = update ]; then
    printf 'Updating %s for %s with the agent plugin manager.\n\n' "$plugin_name" "$agent_name"
    if [ -n "$refresh_verb" ] && [ -n "$market_name" ]; then
        printf '$ %s plugin marketplace %s %s\n' "$agent_name" "$refresh_verb" "$market_name"
        if ! "$agent_bin" plugin marketplace "$refresh_verb" "$market_name"; then
            explain_claude_git_failure
            printf '%s\n' 'Marketplace refresh failed; updating from the copy already here.'
        fi
    fi
    if [ -n "$scope" ]; then
        printf '\n$ %s plugin %s %s -s %s\n' "$agent_name" "$install_verb" "$plugin_id" "$scope"
        "$agent_bin" plugin "$install_verb" "$plugin_id" -s "$scope"
    else
        printf '\n$ %s plugin %s %s\n' "$agent_name" "$install_verb" "$plugin_id"
        "$agent_bin" plugin "$install_verb" "$plugin_id"
    fi
    exit $?
fi

printf 'Installing %s for %s with the agent plugin manager.\n\n' "$plugin_name" "$agent_name"
printf '$ %s plugin marketplace add %s\n' "$agent_name" "$marketplace"
if ! "$agent_bin" plugin marketplace add "$marketplace"; then
    explain_claude_git_failure
    printf '%s\n' 'Marketplace registration failed; trying the existing local marketplace, if any.'
fi
printf '\n$ %s plugin %s %s\n' "$agent_name" "$install_verb" "$plugin_id"
"$agent_bin" plugin "$install_verb" "$plugin_id"
exit $?

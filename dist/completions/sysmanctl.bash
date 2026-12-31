_sysmanctl() {
    local -A commands=(
        [about]='--json --limit --help'
        [now]='--json --limit --help'
        [processes]='--by --json --limit --help'
        [services]='--failed --all --user --json --limit --help'
        [connections]='--listening --json --limit --help'
        [changes]='--since --json --limit --help'
        [logs]='--similar --json --limit --help'
        [moment]='--json --limit --help'
        [agent]='--yes --for --replace --help'
    )
    local global='--json --limit --help --version'
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD - 1]} command='' word
    COMPREPLY=()
    case $prev in
    --by) mapfile -t COMPREPLY < <(compgen -W 'cpu memory disk started' -- "$cur") && return ;;
    --limit | --since | --for) return ;;
    esac
    for word in "${COMP_WORDS[@]:1:COMP_CWORD-1}"; do
        [[ -n $word && -n ${commands[$word]-} ]] && command=$word && break
    done
    if [[ -n $command ]]; then
        mapfile -t COMPREPLY < <(compgen -W "${commands[$command]}" -- "$cur")
    elif [[ $cur == -* ]]; then
        mapfile -t COMPREPLY < <(compgen -W "$global" -- "$cur")
    else
        mapfile -t COMPREPLY < <(compgen -W "${!commands[*]}" -- "$cur")
    fi
}
complete -F _sysmanctl sysmanctl

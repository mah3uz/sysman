_sysmanctl() {
    local -A commands=(
        [about]='--json --limit --help'
        [now]='--json --limit --help'
        [processes]='--by --json --limit --help'
        [services]='--failed --all --user --json --limit --help'
        [connections]='--listening --json --limit --help'
        [files]='--deleted --json --limit --help'
        [boot]='--compare --json --limit --help'
        [why]='--json --limit --help'
        [changes]='--since --json --limit --help'
        [logs]='--similar --files --json --limit --help'
        [moment]='--json --limit --help'
        [case]='--title --moment --unit --report --what --command --helped --cause --fix --by --json --limit --help'
        [agent]='--for --replace --help'
        [mcp]='--help'
    )
    local global='--json --limit --help --version'
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD - 1]} command='' word
    COMPREPLY=()
    case $prev in
    --by) mapfile -t COMPREPLY < <(compgen -W 'cpu memory disk started' -- "$cur") && return ;;
    --limit | --since | --title | --moment | --unit | --what | --command | --cause | --fix | --for) return ;;
    --helped) mapfile -t COMPREPLY < <(compgen -W 'yes no unknown' -- "$cur") && return ;;
    esac
    for word in "${COMP_WORDS[@]:1:COMP_CWORD-1}"; do
        [[ -n $word && -n ${commands[$word]-} ]] && command=$word && break
    done
    if [[ $command == files && $cur != -* ]]; then
        compopt -o default
    elif [[ -n $command ]]; then
        mapfile -t COMPREPLY < <(compgen -W "${commands[$command]}" -- "$cur")
    elif [[ $cur == -* ]]; then
        mapfile -t COMPREPLY < <(compgen -W "$global" -- "$cur")
    else
        mapfile -t COMPREPLY < <(compgen -W "${!commands[*]}" -- "$cur")
    fi
}
complete -F _sysmanctl sysmanctl

_sysmanctl() {
    command -v sysmanctl >/dev/null 2>&1 || return
    local rest=$COMP_LINE cword=0 i word raw line value prefix='' quote=''
    local -a words=() plain=()
    COMPREPLY=()
    # bash splits at `:` and `=`, which are parts of a word here
    for i in "${!COMP_WORDS[@]}"; do
        word=${COMP_WORDS[i]}
        if ((i)) && [[ $rest != [[:space:]]* && ($word == [:=@]* || ${words[${#words[@]} - 1]} == *[:=@]) ]]; then
            words[${#words[@]} - 1]+=$word
        else
            words+=("$word")
        fi
        ((i == COMP_CWORD)) && cword=$((${#words[@]} - 1))
        rest=${rest#"${rest%%[![:space:]]*}"}
        rest=${rest#"$word"}
    done
    for word in "${words[@]}"; do
        word=${word#[\"\']}
        word=${word%[\"\']}
        # without -r on purpose: it takes off the backslashes that were typed
        # shellcheck disable=SC2162
        IFS= read word <<<"$word"
        plain+=("$word")
    done
    raw=${words[cword]}
    case $raw in
    [\"\']*) quote=${raw:0:1} ;;
    *[:=@]*) prefix=${raw%"${raw##*[:=@]}"} ;;
    esac
    compopt -o nosort 2>/dev/null
    while IFS= read -r line; do
        if [[ $line == $'\t'files ]]; then
            compopt -o default
            return
        fi
        value=${line%%$'\t'*}
        value=${value#"$prefix"}
        case $quote in
        "'") value=${value//\'/\'\\\'\'} ;;
        '"')
            value=${value//\\/\\\\}
            value=${value//\"/\\\"}
            value=${value//\$/\\\$}
            value=${value//\`/\\\`}
            ;;
        *) printf -v value %q "$value" ;;
        esac
        COMPREPLY+=("$value")
    done < <(command sysmanctl complete sysmanctl "$cword" -- "${plain[@]}" 2>/dev/null)
    ((${#COMPREPLY[@]} == 1)) && [[ ${COMPREPLY[0]} == *: ]] && compopt -o nospace
}
complete -F _sysmanctl sysmanctl

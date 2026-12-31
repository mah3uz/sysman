function __sysmanctl_complete
    command -q sysmanctl; or return
    set -l cur (commandline -ct | string unescape)
    set -l words (commandline -opc) "$cur"
    set -l answers (command sysmanctl complete sysmanctl (math (count $words) - 1) -- $words 2>/dev/null)
    if test "$answers[1]" = \tfiles
        __fish_complete_path (commandline -ct)
    else
        string join \n -- $answers
    end
end

complete -c sysmanctl -f -k -a '(__sysmanctl_complete)'

function __sysmanctl_option -a condition option
    switch $option
        case limit since
            complete -c sysmanctl -n $condition -l $option -x
        case '*'
            complete -c sysmanctl -n $condition -l $option
    end
end

function __sysmanctl_command -a name description
    complete -c sysmanctl -n __fish_use_subcommand -a $name -d $description
    for option in $argv[3..]
        __sysmanctl_option "__fish_seen_subcommand_from $name" $option
    end
end

complete -c sysmanctl -f
for option in json limit help version
    __sysmanctl_option __fish_use_subcommand $option
end

__sysmanctl_command about 'what this computer is' json limit help
__sysmanctl_command now 'what needs attention now' json limit help
__sysmanctl_command changes 'what changed, newest first' since json limit help
__sysmanctl_command logs 'search the system log' similar json limit help
__sysmanctl_command moment 'what went on at one time' json limit help

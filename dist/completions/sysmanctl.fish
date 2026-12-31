function __sysmanctl_option -a condition option
    switch $option
        case by
            complete -c sysmanctl -n $condition -l $option -xa 'cpu memory disk started'
        case helped
            complete -c sysmanctl -n $condition -l $option -xa 'yes no unknown'
        case limit since title moment unit what command cause fix for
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
complete -c sysmanctl -n '__fish_seen_subcommand_from files' -F
for option in json limit help version
    __sysmanctl_option __fish_use_subcommand $option
end

__sysmanctl_command about 'what this computer is' json limit help
__sysmanctl_command now 'what needs attention now' json limit help
__sysmanctl_command processes 'what is running and what it uses' by json limit help
__sysmanctl_command services 'services, failed ones first' failed all user json limit help
__sysmanctl_command connections 'who talks to whom, open ports' listening json limit help
__sysmanctl_command files 'who uses a file, what is open' deleted json limit help
__sysmanctl_command boot 'how the last start went' compare json limit help
__sysmanctl_command why 'why it runs, or what is wrong' json limit help
__sysmanctl_command changes 'what changed, newest first' since json limit help
__sysmanctl_command logs 'search the system log' similar files json limit help
__sysmanctl_command moment 'what went on at one time' json limit help
__sysmanctl_command case 'problems and what helped' title moment unit report what command helped cause fix by json limit help
__sysmanctl_command agent 'teach your AI agents this computer' for replace help
__sysmanctl_command mcp 'the same as tools for AI agents' help

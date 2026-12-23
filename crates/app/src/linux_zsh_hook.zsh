__terminal_report_prompt() {
    local __terminal_status=${__TERMINAL_COMMAND_STATUS-$?}
    emulate -L zsh
    if [[ -n ${__TERMINAL_INTEGRATION_DIR-} ]]; then
        if (( ${+__TERMINAL_ZDOTDIR} )); then
            export ZDOTDIR=$__TERMINAL_ZDOTDIR
        else
            unset ZDOTDIR
        fi
        if (( ${+__TERMINAL_ROOT} )); then
            builtin cd -- "$__TERMINAL_ROOT" || :
        fi
        unset __TERMINAL_ROOT __TERMINAL_ZDOTDIR __TERMINAL_INTEGRATION_DIR __TERMINAL_NO_RC
        unfunction __terminal_source_user
    fi
    __terminal_open_file_hint || :
    local LC_ALL=C __terminal_path= __terminal_char __terminal_hex __terminal_i
    for ((__terminal_i=1; __terminal_i<=${#PWD}; __terminal_i++)); do
        __terminal_char=$PWD[__terminal_i]
        case $__terminal_char in
            [a-zA-Z0-9/._~-]) __terminal_path+=$__terminal_char ;;
            *) builtin printf -v __terminal_hex '%%%02X' "'$__terminal_char"; __terminal_path+=$__terminal_hex ;;
        esac
    done
    builtin printf '\033]7;file://%s\007\033]133;A\007' "$__terminal_path"
    return $__terminal_status
}
# Report boundaries and status while preserving the user's prompt hooks.
__terminal_command_finished() {
    local __terminal_status=$?
    emulate -L zsh
    __TERMINAL_COMMAND_STATUS=$__terminal_status
    if [[ ${__TERMINAL_COMMAND_ACTIVE-} == 1 ]]; then
        builtin printf '\033]133;D;%s\007' "$__TERMINAL_COMMAND_STATUS"
        unset __TERMINAL_COMMAND_ACTIVE
    fi
    return "$__TERMINAL_COMMAND_STATUS"
}

__terminal_command_started() {
    emulate -L zsh
    __TERMINAL_COMMAND_ACTIVE=1
    builtin printf '\033]133;C\007'
}

# User startup files may replace the arrays. Keep each user hook and install
# our markers exactly once, including for users who only source .zshenv.
__terminal_install_hooks() {
    emulate -L zsh
    typeset -ga precmd_functions preexec_functions
    precmd_functions=(${precmd_functions:#__terminal_command_finished})
    precmd_functions=(__terminal_command_finished ${precmd_functions:#__terminal_report_prompt} __terminal_report_prompt)
    preexec_functions=(${preexec_functions:#__terminal_command_started} __terminal_command_started)

    # Zsh prints its missing-newline indicator before precmd. End capture
    # before that decoration, keeping precmd as a fallback without PROMPT_SP.
    local __terminal_marker=$'%{\033]133;D;%?\007%}'
    local __terminal_user_mark=${PROMPT_EOL_MARK-'%B%S%#%s%b'}
    if [[ $__terminal_user_mark != "$__terminal_marker"* ]]; then
        PROMPT_EOL_MARK="$__terminal_marker$__terminal_user_mark"
    fi
}
__terminal_install_hooks

typeset +x __TERMINAL_FILE_HINT_DIR

__terminal_open_file_hint() {
    emulate -L zsh
    [[ -n ${__TERMINAL_FILE_HINT_DIR-} ]] || return 0
    local __request="$__TERMINAL_FILE_HINT_DIR/file-hint" __path __line __column __editor_string
    [[ -f $__request ]] || return 0
    {
        IFS= read -r __path &&
        IFS= read -r __line &&
        IFS= read -r __column
    } <"$__request" || return 0
    command rm -f -- "$__request" || return 0
    [[ -f $__path ]] || { print -u2 'File hint: file no longer exists'; return 0; }
    __editor_string=${VISUAL:-${EDITOR:-nvim}}
    local -a __editor
    if [[ -x $__editor_string && $__editor_string == */* ]]; then
        __editor=("$__editor_string")
    else
        __editor=( "${(@Q)${(z)__editor_string}}" )
    fi
    (( ${#__editor} )) || __editor=(nvim)
    case ${__editor[1]:t} in
        nvim|vim)
            if [[ $__line == <-> ]]; then
                [[ $__column == <-> ]] || __column=1
                __editor+=("+call cursor($__line,$__column)")
            fi
            ;;
    esac
    __editor+=("$__path")
    "${__editor[@]}"
}

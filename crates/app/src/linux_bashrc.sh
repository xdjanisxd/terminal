# Session-local wrapper: load user initialization before installing prompt hooks.
if [[ -n ${__TERMINAL_BASHRC+x} ]]; then
    PROMPT_COMMAND=${__TERMINAL_PRIOR_PROMPT_COMMAND-}
    unset __TERMINAL_PRIOR_PROMPT_COMMAND
fi
if [[ $__TERMINAL_NO_RC != 1 ]]; then
    if [[ -n ${__TERMINAL_RCFILE+x} ]]; then
        [[ -r $__TERMINAL_RCFILE ]] && builtin source "$__TERMINAL_RCFILE"
    else
        [[ -r ~/.bashrc ]] && builtin source ~/.bashrc
    fi
fi
unset __TERMINAL_NO_RC __TERMINAL_RCFILE
export -n __TERMINAL_FILE_HINT_DIR

__terminal_open_file_hint() {
    [[ -n ${__TERMINAL_FILE_HINT_DIR-} ]] || return 0
    local __request="$__TERMINAL_FILE_HINT_DIR/file-hint" __path __line __column
    [[ -f $__request ]] || return 0
    {
        IFS= read -r __path &&
        IFS= read -r __line &&
        IFS= read -r __column
    } <"$__request" || return 0
    command rm -f -- "$__request" || return 0
    [[ -f $__path ]] || { printf 'File hint: file no longer exists\n'; return 0; }
    local -a __editor
    local __editor_value=${VISUAL:-${EDITOR:-nvim}}
    if [[ -x $__editor_value && $__editor_value == */* ]]; then
        __editor=("$__editor_value")
    else
        IFS=$' \t' read -r -a __editor <<<"$__editor_value"
    fi
    ((${#__editor[@]})) || __editor=(nvim)
    case ${__editor[0]##*/} in
        nvim|vim)
            if [[ $__line =~ ^[0-9]+$ ]]; then
                [[ $__column =~ ^[0-9]+$ ]] || __column=1
                __editor+=("+call cursor($__line,$__column)")
            fi
            ;;
    esac
    __editor+=("$__path")
    "${__editor[@]}"
}

__terminal_report_prompt() {
    local __terminal_status=${__TERMINAL_COMMAND_STATUS-$?}
    __TERMINAL_PROMPT_READY=1
    # Apply a restored root once, after all user initialization/prompt hooks.
    if [[ -n ${__TERMINAL_ROOT+x} ]]; then
        builtin cd -- "$__TERMINAL_ROOT" || :
        unset __TERMINAL_ROOT
    fi
    __terminal_open_file_hint || :
    local LC_ALL=C __terminal_path= __terminal_char __terminal_hex __terminal_i
    for ((__terminal_i=0; __terminal_i<${#PWD}; __terminal_i++)); do
        __terminal_char=${PWD:__terminal_i:1}
        case $__terminal_char in
            [a-zA-Z0-9/._~-]) __terminal_path+=$__terminal_char ;;
            *) builtin printf -v __terminal_hex '%%%02X' "'$__terminal_char"; __terminal_path+=$__terminal_hex ;;
        esac
    done
    builtin printf '\033]7;file://%s\007\033]133;A\007' "$__terminal_path"
    return "$__terminal_status"
}
# PS0 runs immediately before each interactive command, after Bash reads it.
# Preserve a user's PS0, including prompt escapes it expands when displayed.
PS0="${PS0-}"$'\033]133;C\007'

__terminal_command_finished() {
    __TERMINAL_COMMAND_STATUS=$?
    if [[ ${__TERMINAL_PROMPT_READY-} == 1 ]]; then
        builtin printf '\033]133;D;%s\007' "$__TERMINAL_COMMAND_STATUS"
    fi
    return "$__TERMINAL_COMMAND_STATUS"
}

# Capture command status before any existing PROMPT_COMMAND hook can change it.
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND=(__terminal_command_finished "${PROMPT_COMMAND[@]}" __terminal_report_prompt)
else
    # Newlines safely separate a previous scalar command ending in `;`.
    PROMPT_COMMAND=$'__terminal_command_finished\n'"${PROMPT_COMMAND}"$'\n__terminal_report_prompt'
fi

# --norc keeps both system and user rc disabled; its bootstrap runs as the
# first PROMPT_COMMAND rather than through --rcfile.
if [[ -n ${__TERMINAL_BASHRC+x} ]]; then
    unset __TERMINAL_BASHRC
    builtin eval "$PROMPT_COMMAND"
fi

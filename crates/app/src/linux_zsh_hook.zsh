__terminal_report_prompt() {
    local __terminal_status=$?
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
# No autoload dependency; preserve the user's precmd and precmd_functions.
typeset -ga precmd_functions
precmd_functions+=(__terminal_report_prompt)

typeset +x __TERMINAL_FILE_HINT_DIR

__terminal_open_file_hint() {
    emulate -L zsh
    local __ticket=${1-} __request __path __line __column __editor_string
    [[ $__ticket == <-> && -n ${__TERMINAL_FILE_HINT_DIR-} ]] || return 0
    __request="$__TERMINAL_FILE_HINT_DIR/file-hint-$__ticket"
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

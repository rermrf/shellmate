[[ $- == *i* ]] || return
declare -F __sm_prompt_command >/dev/null && return
# Modern bash has a pre-execution prompt. On older versions, do not replace an
# existing DEBUG trap: keeping the user's debugger takes precedence.
if (( BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 4) )) && [[ -n $(trap -p DEBUG) ]]; then return; fi
__sm_prompt_a='\[\e]133;A\a\]'
__sm_prompt_b='\[\e]133;B\a\]'
__sm_pc=()
if declare -p PROMPT_COMMAND >/dev/null 2>&1; then __sm_pc=("${PROMPT_COMMAND[@]}"); fi
__sm_at_prompt=0
__sm_status() { return "$1"; }
__sm_cwd() {
    local LC_ALL=C c encoded='' i
    for (( i=0; i<${#PWD}; i++ )); do
        c=${PWD:i:1}
        case $c in [a-zA-Z0-9/._~-]) encoded=$encoded$c;; *) printf -v c '%%%02X' "'$c"; encoded=$encoded$c;; esac
    done
    printf '\e]7;file://localhost%s\a' "$encoded"
}
__sm_prompt_command() {
    local __sm_exit=$? __sm_cmd
    __sm_at_prompt=0
    PS1=${PS1#"$__sm_prompt_a"}
    PS1=${PS1%"$__sm_prompt_b"}
    for __sm_cmd in "${__sm_pc[@]}"; do
        __sm_status "$__sm_exit"
        builtin eval -- "$__sm_cmd"
    done
    printf '\e]133;D;%d\a' "$__sm_exit"
    __sm_cwd
    PS1="$__sm_prompt_a$PS1$__sm_prompt_b"
    __sm_at_prompt=1
}
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    PS0=$'\e]133;C\a'${PS0-}
else
    __sm_debug() {
        [[ ${__sm_at_prompt-0} == 1 ]] || return 0
        [[ $BASH_COMMAND == __sm_prompt_command* || ${FUNCNAME[*]} == *'__sm_prompt_command'* ]] && return 0
        __sm_at_prompt=0
        printf '\e]133;C\a'
    }
    trap '__sm_debug' DEBUG
fi
unset PROMPT_COMMAND
PROMPT_COMMAND=__sm_prompt_command

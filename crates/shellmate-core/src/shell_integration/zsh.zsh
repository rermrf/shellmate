[[ -o interactive ]] || return
(( ${+functions[__sm_precmd]} )) && return
typeset -g __sm_prompt_a=$'%{\e]133;A\a%}'
typeset -g __sm_prompt_b=$'%{\e]133;B\a%}'
__sm_cwd() {
    emulate -L zsh
    setopt nomultibyte
    local c encoded='' i
    for (( i=1; i<=${#PWD}; i++ )); do
        c=$PWD[i]
        case $c in [a-zA-Z0-9/._~-]) encoded+=$c;; *) printf -v c '%%%02X' "'$c"; encoded+=$c;; esac
    done
    printf '\e]7;file://localhost%s\a' "$encoded"
}
__sm_precmd() {
    local __sm_status=$?
    # Other prompt hooks run first, so themes may replace PROMPT freely.
    PROMPT=${PROMPT#"$__sm_prompt_a"}
    PROMPT=${PROMPT%"$__sm_prompt_b"}
    printf '\e]133;D;%d\a' "$__sm_status"
    __sm_cwd
    PROMPT="$__sm_prompt_a$PROMPT$__sm_prompt_b"
}
__sm_preexec() { printf '\e]133;C\a'; }
autoload -Uz add-zsh-hook
add-zsh-hook precmd __sm_precmd
add-zsh-hook preexec __sm_preexec

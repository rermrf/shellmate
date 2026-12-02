# The private ZDOTDIR overlay forwards each startup phase to the user's directory.
typeset -g __sm_init_dir=$SHELLMATE_INIT_DIR
typeset -g __sm_zdotdir_set=$SHELLMATE_ORIGINAL_ZDOTDIR_SET
typeset -g __sm_zdotdir=$SHELLMATE_ORIGINAL_ZDOTDIR
unset SHELLMATE_INIT_DIR SHELLMATE_ORIGINAL_ZDOTDIR_SET SHELLMATE_ORIGINAL_ZDOTDIR
__sm_restore_zdotdir() {
    if [[ $__sm_zdotdir_set == x ]]; then export ZDOTDIR=$__sm_zdotdir; else unset ZDOTDIR; fi
}
__sm_save_zdotdir() {
    __sm_zdotdir_set=${ZDOTDIR+x}
    __sm_zdotdir=${ZDOTDIR-}
}
__sm_restore_zdotdir
[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
__sm_save_zdotdir
export ZDOTDIR=$__sm_init_dir

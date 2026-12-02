# A custom rcfile sources the normal startup files exactly once, then installs
# prompt hooks. Login startup is emulated because bash ignores --rcfile with -l.
__sm_init_dir=$SHELLMATE_INIT_DIR
unset SHELLMATE_INIT_DIR
if [[ $SHELLMATE_LOGIN_SHELL == 1 ]]; then
    [[ -r /etc/profile ]] && source /etc/profile
    for __sm_profile in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        if [[ -r $__sm_profile ]]; then source "$__sm_profile"; break; fi
    done
    unset __sm_profile
else
    [[ -r /etc/bash.bashrc ]] && source /etc/bash.bashrc
    [[ -r $HOME/.bashrc ]] && source "$HOME/.bashrc"
fi
unset SHELLMATE_LOGIN_SHELL
source "$__sm_init_dir/bash-integration"
command rm -rf -- "$__sm_init_dir"
unset __sm_init_dir

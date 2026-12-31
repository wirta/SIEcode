# Run by bash when it starts in a SIECode terminal, in place of ~/.bashrc, which it reads first. It
# makes the shell tell where the typed text starts, each command as it starts, and its exit code
# and the folder as it ends, in the sequences that terminals use for this (OSC 133 and 9;9).

[ -f ~/.bashrc ] && . ~/.bashrc

# The end of a command. It comes before the user's own part of the prompt, which gets the same code.
SIECodeEnd() {
    local code=$?
    printf '\033]133;D;%s\007\033]9;9;%s\007' "$code" "$PWD"
    return "$code"
}

# What stands between a prompt and the text typed after it. It takes no room on the screen.
SIECodeMark='\[\033]133;B\007\]'

# Put it last again, as the prompt may have been changed since.
SIECodeStart() {
    local code=$?
    PS1=${PS1//"$SIECodeMark"/}$SIECodeMark
    return "$code"
}

if ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501)); then
    PROMPT_COMMAND=(SIECodeEnd "${PROMPT_COMMAND[@]}" SIECodeStart)
else
    PROMPT_COMMAND="SIECodeEnd${PROMPT_COMMAND:+; $PROMPT_COMMAND}; SIECodeStart"
fi

# A command starts. SIECode has seen its text, so it is not told.
PS0='\033]133;C;\007'$PS0

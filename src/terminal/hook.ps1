# Run by PowerShell when it starts in a SIECode terminal, after the user's own profile. It makes
# the shell tell where the typed text starts, each command as it starts, and its exit code and the
# folder as it ends, in the sequences that terminals use for this (OSC 133 and 9;9). It is given
# on the command line in double quotes, so there are none in it.

# Programs write UTF-8 to a console more often than Windows' old code pages.
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false

$global:SIECodePrompt = $function:prompt
$global:SIECodeRead = $function:PSConsoleHostReadLine

# The end of a command, with its exit code and the folder.
function global:SIECodeEnd($code) {
    '{0}]133;D;{1}{2}{0}]9;9;{3}{2}' -f [char]27, $code, [char]7, $PWD.ProviderPath
}

# What stands between a prompt and the text typed after it.
$global:SIECodeStart = '{0}]133;B{1}' -f [char]27, [char]7

function global:prompt {
    # The code of a program that failed earlier stays in PowerShell, so it counts only when no
    # new error tells of another failure.
    $code = if ($?) {
        0
    } elseif (-not [Object]::ReferenceEquals($Error[0], $global:SIECodeError) -and
        $Error[0].FullyQualifiedErrorId -notlike 'NativeCommandError*') {
        1
    } elseif ($global:LASTEXITCODE) {
        $global:LASTEXITCODE
    } else {
        1
    }
    $end = SIECodeEnd $code
    # The user's own prompt is shown as it is, and sees the failure too.
    if ($code) { Write-Error failed -ErrorAction Ignore }
    $text = -join (& $global:SIECodePrompt)
    $sequences = '\x1b(\[[0-9;?]*[A-Za-z]|\][^\x07\x1b]*(\x07|\x1b\\))'
    $global:SIECodeText = $text -replace $sequences
    $global:SIECodeTold = $true
    if ($global:SIECodeRead) { $text += $global:SIECodeStart }
    $end + $text
}

if ($global:SIECodeRead) {
    function global:PSConsoleHostReadLine {
        # A prompt that was set later and does not call the one above has told nothing.
        if (-not $global:SIECodeTold) {
            $global:SIECodeText = ''
            [Console]::Write((SIECodeEnd 0))
        }
        # Again, as something may have been added to the prompt after it was told above.
        [Console]::Write($global:SIECodeStart)
        $global:SIECodeTold = $false
        $line = & $global:SIECodeRead
        $global:SIECodeError = $Error[0]
        if ($line.Trim()) {
            $bytes = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($line))
            [Console]::Write(('{0}]133;C;{1}{2}' -f [char]27, $bytes, [char]7))
        }
        $line
    }

    # PowerShell remembers where its prompt ended, which is wrong after the width has changed.
    # SIECode sends this key, which no keyboard has, before the next one that the user types.
    Set-PSReadLineKeyHandler -Chord F24 -Description 'Draw the prompt again in SIECode' {
        $wide = [Console]::BufferWidth
        $lines = @($global:SIECodeText -split '\r?\n')
        $above = 0
        for ($line = 0; $line -lt $lines.Count - 1; $line++) {
            $above += [Math]::Max(1, [Math]::Ceiling($lines[$line].Length / $wide))
        }
        # Find the prompt's last line on the screen, from the cursor up. Something may stand
        # before it, such as the name of a Python environment. Not found, it is drawn here.
        $start = $lines[-1].Substring(0, [Math]::Min($lines[-1].Length, $wide)).TrimEnd()
        $top = [Console]::CursorTop
        for ($at = $top; $at -ge 0; $at--) {
            $row = New-Object Management.Automation.Host.Rectangle 0, $at, ($wide - 1), $at
            $shown = -join ($Host.UI.RawUI.GetBufferContents($row) | ForEach-Object Character)
            if ($shown.Contains($start)) {
                $top = [Math]::Max(0, $at - $above)
                break
            }
        }
        # PowerShell counts the new place as if the cursor was where the typed text starts.
        $typed = $null
        $at = 0
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$typed, [ref]$at)
        [Microsoft.PowerShell.PSConsoleReadLine]::SetCursorPosition(0)
        [Console]::SetCursorPosition(0, $top)
        [Console]::Write([char]27 + '[J')
        [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt($null, $top)
        [Microsoft.PowerShell.PSConsoleReadLine]::SetCursorPosition($at)
    }
}

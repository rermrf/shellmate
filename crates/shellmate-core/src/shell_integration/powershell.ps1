# Loaded after user profiles. Keep PSReadLine's history file and existing bindings.
if (Get-Variable __ShellmatePrompt -Scope Global -ErrorAction SilentlyContinue) { return }
$global:__ShellmatePrompt = $function:prompt
function global:prompt {
    $ok = $?
    $nativeExit = Get-Variable LASTEXITCODE -ValueOnly -ErrorAction SilentlyContinue
    $code = if ($ok) { 0 } elseif ($null -ne $nativeExit -and $nativeExit -ne 0) { $nativeExit } else { 1 }
    $esc = [char]27
    $bel = [char]7
    [Console]::Write("${esc}]133;D;$code$bel")
    if ($PWD.Provider.Name -eq 'FileSystem') {
        $uri = [Uri]::new($PWD.ProviderPath + [IO.Path]::DirectorySeparatorChar)
        $cwdUri = $uri.AbsoluteUri
        if ($uri.IsUnc) { $cwdUri = 'file://localhost//' + $uri.Host + $uri.AbsolutePath }
        [Console]::Write("${esc}]7;$cwdUri$bel")
    }
    [Console]::Write("${esc}]133;A$bel")
    $text = & $global:__ShellmatePrompt
    # Return prompt text through PowerShell's Unicode host output. Console.Write converts
    # through the active OEM code page and loses CJK characters on English Windows.
    ([string]::Join('', $text)) + "${esc}]133;B$bel"
}
# Wrap the normal reader instead of replacing Enter/Up/Ctrl+R or the history options.
if (Get-Command PSConsoleHostReadLine -ErrorAction SilentlyContinue) {
    $global:__ShellmateReadLine = $function:PSConsoleHostReadLine
    function global:PSConsoleHostReadLine {
        $line = & $global:__ShellmateReadLine
        [Console]::Write("$([char]27)]133;C$([char]7)")
        $line
    }
}

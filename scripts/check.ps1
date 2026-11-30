#!/usr/bin/env pwsh
$ErrorActionPreference = 'Stop'

$steps = @(
    @('cargo', @('fmt', '--check')),
    @('cargo', @('clippy', '--all-targets', '--locked', '--', '-D', 'warnings')),
    @('cargo', @('test', '--locked', '--', '--skip', 'menu_quit_event_is_delivered_on_the_first_message')),
    @('cargo', @('build', '--release', '--locked'))
)

foreach ($step in $steps) {
    Write-Host "== $($step[0]) $($step[1] -join ' ')"
    & $step[0] @($step[1])
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

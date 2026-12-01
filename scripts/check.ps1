#!/usr/bin/env pwsh
param(
    [switch]$Desktop
)

$ErrorActionPreference = 'Stop'

$steps = @(
    @('cargo', @('fmt', '--check')),
    @('cargo', @('clippy', '--all-targets', '--locked', '--', '-D', 'warnings')),
    @('cargo', @('test', '--locked', '--', '--skip', 'menu_quit_event_is_delivered_on_the_first_message')),
    @('cargo', @('build', '--release', '--locked'))
)

if ($Desktop) {
    $steps += @(
        @('cargo', @('test', '--locked', 'menu_quit_event_is_delivered_on_the_first_message')),
        @('cargo', @('test', '--locked', '--', '--ignored', '--nocapture'))
    )
}

foreach ($step in $steps) {
    Write-Host "== $($step[0]) $($step[1] -join ' ')"
    & $step[0] @($step[1])
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

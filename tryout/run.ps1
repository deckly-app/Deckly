# Starts the test Marketplace and Deckly with a settings folder of its own.
# -Check only starts the server and Deckly's files are looked for.
param([switch]$Check)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$log = Join-Path $root 'server.txt'
if (-not $Check -and (Get-Process deckly -ErrorAction SilentlyContinue)) {
    Write-Host 'Deckly is already running. Quit it from the tray first, then start this again.'
    Read-Host 'Press Enter'
    exit 1
}
$start = @{
    FilePath = Join-Path $root 'app\marketplace_fixtures.exe'
    ArgumentList = 'serve', "`"$root\market`"", '1000000'
    RedirectStandardOutput = $log
    WindowStyle = 'Hidden'
    PassThru = $true
}
$server = Start-Process @start
try {
    $address = $null
    foreach ($i in 1..100) {
        $address = Get-Content $log -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($address -or $server.HasExited) { break }
        Start-Sleep -Milliseconds 100
    }
    if ($address -notmatch '^http://127\.0\.0\.1:\d+$') { throw "The test server did not start: $address" }
    $env:DECKLY_CONFIG_DIR = Join-Path $root 'settings'
    $env:DECKLY_TEST_MARKETPLACE = Join-Path $root 'market'
    $env:DECKLY_TEST_PACKAGES = $address
    $app = Join-Path $root 'app\deckly.exe'
    if ($Check) {
        foreach ($f in $app, "$root\app\deckly-web.exe", "$root\market\root.json", "$root\market\host-later") {
            if (-not (Test-Path $f)) { throw "missing $f" }
        }
        Write-Host "ok $address"
    } else {
        Start-Process $app -Wait
    }
} finally {
    if (-not $server.HasExited) { Stop-Process -Id $server.Id }
}

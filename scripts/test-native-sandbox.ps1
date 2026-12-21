param([switch]$Manual)
$ErrorActionPreference = 'Stop'
if ([Environment]::UserName -ine 'WDAGUtilityAccount' -or $PSScriptRoot -ine 'C:\FsTTYInput' -or
    -not [Environment]::Is64BitProcess) {
    throw 'Only run this verifier inside the supplied x64 Windows Sandbox.'
}

$work = Join-Path $env:LOCALAPPDATA ('FsTTY-Test-' + [guid]::NewGuid())
$report = 'C:\FsTTYReport'
function Write-Stage([string]$Message) {
    Write-Output $Message
    if (-not $Manual) { Add-Content -LiteralPath "$report\stages.log" -Value $Message -Encoding UTF8 }
}
function Assert-Digest([string]$File, [string]$Expected) {
    if ($Expected -notmatch '^[0-9a-f]{64}$' -or (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash -ine $Expected) {
        throw "Digest mismatch for $File"
    }
}
function Invoke-CheckedProcess([string]$Image, [string]$Arguments) {
    $options = @{ FilePath = $Image; WorkingDirectory = $work; WindowStyle = 'Hidden'; PassThru = $true }
    if ($Arguments) { $options.ArgumentList = $Arguments }
    $process = Start-Process @options
    if (-not $process.WaitForExit(90000)) { throw "$Image $Arguments timed out" }
    if ($process.ExitCode -ne 0) { throw "$Image $Arguments exited with $($process.ExitCode)" }
}

function Test-LockedDeployment([string]$Target, [string]$Rollback, [string]$ExpectedCode) {
    $operation = [guid]::NewGuid().ToString()
    Write-Stage "Holding $Target operation=$operation"
    $handle = [IO.File]::Open("$desktop\$Target", 'Open', 'Read', 'Read')
    try {
        $argsText = '--deploy-desktop "{0}" {1} update {2}' -f $desktop, $PID, $operation
        $process = Start-Process -FilePath "$staging\fstty-broker.exe" -WorkingDirectory $staging -ArgumentList $argsText -PassThru -WindowStyle Hidden
        if (-not $process.WaitForExit(120000)) { throw 'Deployment timed out' }
        if ($process.ExitCode -ne 1) { throw "Unexpected exit code $($process.ExitCode)" }
        $log = Get-Item -Path "$env:ProgramData\FsTTY\logs\installer-*-$operation.log" -ErrorAction Stop
        $event = Get-Content -LiteralPath $log.FullName -Encoding UTF8 -Raw
        $outcome = [regex]::Match($event, 'rollback="(\w+)"').Groups[1].Value
        $code = [regex]::Match($event, 'code="(\w+)"').Groups[1].Value
        $remains = @(Get-ChildItem -LiteralPath $desktop, "$desktop\installation" -File -Force |
            Where-Object { $_.Name -match '(^transaction\.json$|^rollback-\d+\.bin$|\.pending$|^\.fstty-install-.*\.tmp$)' })
        $service = (Get-Service FsTTYBroker).Status
        Write-Stage "Rejected $Target code=$code rollback=$outcome service=$service leftovers=$($remains.Count)"
        if ($code -ne $ExpectedCode -or $outcome -ne $Rollback -or $event -notmatch 'result="failure"' -or $event -notmatch 'exit_code=1\b') {
            throw "Unexpected failure phase for $Target"
        }
        if ($remains.Count) { throw "Installation debris after $Target" }
        foreach ($file in $original.Keys) { Assert-Digest "$desktop\$file" $original[$file] }
        $null = & $verify -Mode AssertInstalled -ExpectedDesktopDirectory $desktop
    } finally {
        $handle.Dispose()
    }
}

function Test-Recovery {
    # The guest runs the same protected deployment command as NSIS, without
    # needing to acknowledge installer error dialogs in unattended tests.
    $staging = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) ('FsTTY-install-' + [guid]::NewGuid().ToString('B'))
    $null = New-Item -ItemType Directory -Path $staging
    $original = @{}
    $helper = "fstty-update-helper-$($manifest.version).exe"
    foreach ($file in 'fstty.exe', 'fstty-broker.exe', 'uninstall.exe', $helper, 'installation\active.json') {
        $original[$file] = (Get-FileHash -LiteralPath "$desktop\$file" -Algorithm SHA256).Hash
    }
    foreach ($file in 'fstty.exe', 'fstty-broker.exe', 'uninstall.exe') {
        Copy-Item -LiteralPath "$desktop\$file" -Destination $staging
        Assert-Digest "$staging\$file" $original[$file]
    }
    Test-LockedDeployment 'fstty.exe' 'not_required' 'target_busy'
    Test-LockedDeployment 'uninstall.exe' 'not_required' 'target_busy'
    Test-LockedDeployment 'fstty-broker.exe' 'succeeded' 'target_busy'
    Test-LockedDeployment $helper 'succeeded' 'deploy_failed'
}

function Wait-Desktop([string]$Image) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $instances = @(Get-Process -Name fstty -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $Image })
        if ($instances.Count -eq 1 -and $instances[0].MainWindowHandle -ne 0 -and $instances[0].Responding) {
            return $instances[0].Id
        }
        Start-Sleep -Milliseconds 250
    } while ($timer.Elapsed.TotalSeconds -lt 30)
    throw 'Expected one responsive desktop after update'
}

if (-not $Manual) {
    # Never append to a previous PASS or follow a pre-existing guest log.
    $null = New-Item -ItemType File -Path "$report\stages.log" -ErrorAction Stop
}
try {
    Write-Stage 'Checking guest and copying package'
    $desktop = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FsTTY'
    if ((Test-Path -LiteralPath $desktop) -or (Get-Service -Name FsTTYBroker -ErrorAction SilentlyContinue) -or
        (Test-Path 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FsTTY')) {
        throw 'Expected a fresh guest'
    }
    $manifest = Get-Content -LiteralPath "$PSScriptRoot\package.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($manifest.version -notmatch '^\d+\.\d+\.\d+(-beta\.[1-9]\d*)?$' -or
        $manifest.profile -ne 'debug' -or $manifest.architecture -ne 'x64') { throw 'Unexpected package' }
    $name = "FsTTY_$($manifest.version)_x64-setup.exe"
    $setup = Join-Path $work $name
    $env:TEMP = $env:TMP = (New-Item -ItemType Directory -Path "$work\Temp" -Force).FullName
    [IO.File]::WriteAllText("$env:TEMP\probe.txt", 'ok')
    Copy-Item -LiteralPath "$PSScriptRoot\$name" -Destination $setup
    Assert-Digest $setup $manifest.setup
    if ($Manual) {
        Write-Stage "Open $name inside this sandbox"
        Start-Process -FilePath explorer.exe -ArgumentList ('"' + $work + '"')
        return
    }

    $verify = "$PSScriptRoot\test-windows-installation.ps1"
    Assert-Digest $verify $manifest.verifier
    $generations = @()
    foreach ($mode in @('fresh', 'repair', 'update')) {
        Write-Stage "Starting $mode"
        $arguments = if ($mode -eq 'update') { '/UPDATE' } else { '/S' }
        Invoke-CheckedProcess $setup $arguments
        $result = & $verify -Mode AssertInstalled -ExpectedDesktopDirectory $desktop | ConvertFrom-Json
        if (-not $result.passed -or $result.version -ne $manifest.version) { throw 'Unexpected installation record' }
        foreach ($file in 'fstty.exe', 'fstty-broker.exe') {
            Assert-Digest "$desktop\$file" $manifest.sha256.$file
        }
        $active = Get-Content -LiteralPath "$desktop\installation\active.json" -Raw -Encoding UTF8 | ConvertFrom-Json
        if (-not $active.generation -or $generations -contains $active.generation) { throw 'Deployment did not advance' }
        $generations += $active.generation
        Invoke-CheckedProcess "$desktop\fstty.exe" '--check-webview-runtime'
        Write-Stage "Passed $mode $($result.version) $($result.serviceAccount) $($active.generation)"
        if ($mode -eq 'fresh') { Test-Recovery }
    }
    $image = "$desktop\fstty.exe"
    $primary = Wait-Desktop $image
    Write-Stage "Update launched desktop pid=$primary"
    Invoke-CheckedProcess $image
    if ((Wait-Desktop $image) -ne $primary) { throw 'Secondary launch replaced primary' }
    Write-Stage "Passed single instance pid=$primary"
    Write-Stage 'PASS'
} catch {
    Write-Stage "FAIL line $($_.InvocationInfo.ScriptLineNumber) $($_.Exception.Message)"
    exit 1
}

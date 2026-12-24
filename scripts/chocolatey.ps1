# Makes the Chocolatey package of a released version, installs it and removes it again. With -Push, it
# then goes to community.chocolatey.org, which needs CHOCO_API_KEY. For CI: it changes the installed apps.
param([Parameter(Mandatory)][string]$Version, [switch]$Push)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
function Confirm-That($what, $ok) { if (-not $ok) { throw "Failed: $what" }; Write-Host "OK: $what" }

$setup = "Kap-$Version-windows-x86_64-setup.exe"
$sums = (New-Object Net.WebClient).DownloadString("https://github.com/dalisoft/kap-gpui/releases/download/v$Version/SHA256SUMS")
if ($sums -notmatch "(?m)^([0-9a-f]{64})\s+$([regex]::Escape($setup))\s*$") { throw "v$Version has no checksum for $setup" }
$checksum = $Matches[1]

$work = Join-Path $env:TEMP "kap-chocolatey-$Version"
Copy-Item (Join-Path $PSScriptRoot '..\packaging\chocolatey') $work -Recurse
Get-ChildItem $work -Recurse -File | ForEach-Object {
    $text = [IO.File]::ReadAllText($_.FullName).Replace('__VERSION__', $Version).Replace('__CHECKSUM__', $checksum)
    [IO.File]::WriteAllText($_.FullName, $text)
}
choco pack "$work\kap-gpui.nuspec" --output-directory $work
Confirm-That 'the package is made' ($LASTEXITCODE -eq 0)

$app = "$env:LOCALAPPDATA\Programs\Kap"
choco install kap-gpui --version $Version --source $work --yes --no-progress
Confirm-That 'it installs' ($LASTEXITCODE -eq 0 -and (Test-Path "$app\Kap.exe"))
choco uninstall kap-gpui --yes
Confirm-That 'it uninstalls' ($LASTEXITCODE -eq 0)
# The uninstaller goes on in a copy of itself.
foreach ($i in 1..30) { if (Test-Path $app) { Start-Sleep 1 } }
Confirm-That 'Kap is removed' (-not (Test-Path $app))

if ($Push) {
    if (-not $env:CHOCO_API_KEY) { throw 'CHOCO_API_KEY is missing' }
    # Not with choco's own option for it, as its log could show the key.
    choco apikey add --source https://push.chocolatey.org/ --api-key $env:CHOCO_API_KEY --limit-output | Out-Null
    choco push "$work\kap-gpui.$Version.nupkg" --source https://push.chocolatey.org/
    Confirm-That "version $Version is sent to Chocolatey" ($LASTEXITCODE -eq 0)
}
Remove-Item $work -Recurse
exit 0

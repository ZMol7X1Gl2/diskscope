<#
.SYNOPSIS
  Authenticode-sign a file with the certificate in SIGNING_CERT_PFX_BASE64 /
  SIGNING_CERT_PASSWORD (env vars). Works with the self-signed certificate this
  repo ships today and with a real OV/EV .pfx later - just replace the secrets.
  When the secrets are absent (forks, local builds) signing is skipped.
#>
param(
    [Parameter(Mandatory)] [string] $File,
    [string] $TimestampUrl = "http://timestamp.digicert.com"
)
$ErrorActionPreference = "Stop"

if (-not $env:SIGNING_CERT_PFX_BASE64) {
    Write-Warning "SIGNING_CERT_PFX_BASE64 not set - skipping code signing."
    exit 0
}

$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]($_.Directory.Parent.Name) } -Descending |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $signtool) { throw "signtool.exe not found (install the Windows SDK)" }

$pfx = Join-Path ([IO.Path]::GetTempPath()) ("sign-" + [guid]::NewGuid() + ".pfx")
try {
    $b64 = $env:SIGNING_CERT_PFX_BASE64 -replace '[^A-Za-z0-9+/=]', ''
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($b64))
    & $signtool sign /fd SHA256 /f $pfx /p $env:SIGNING_CERT_PASSWORD `
        /tr $TimestampUrl /td SHA256 /d "DiskScope" $File
    if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE" }
}
finally {
    Remove-Item $pfx -Force -ErrorAction SilentlyContinue
}

$sig = Get-AuthenticodeSignature $File
if (-not $sig.SignerCertificate) { throw "File has no signature after signing" }
Write-Host "Signed by: $($sig.SignerCertificate.Subject)"
Write-Host "Thumbprint: $($sig.SignerCertificate.Thumbprint)"
Write-Host "Status: $($sig.Status) (a self-signed certificate reports UnknownError/NotTrusted; that is expected)"

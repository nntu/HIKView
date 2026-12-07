<#
.SYNOPSIS
    Creates (if needed) a local self-signed Code Signing certificate and signs HikView binaries.

.DESCRIPTION
    Generates a self-signed X.509 Code Signing certificate in Cert:\CurrentUser\My,
    signs the requested .exe files with Authenticode (SHA256), and exports ONLY the public
    .cer certificate + install-cert.ps1 helper for trusting the app on other Windows machines.
    Private keys remain in the Windows user certificate store and are never written to git.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Files,
    [string]$PublicCerOut = "",
    [string]$Subject = "CN=HikView (Nguyen Ngoc Tu)",
    [switch]$Recreate
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Get-OrCreateCodeSignCert {
    param(
        [string]$CertSubject,
        [bool]$ForceNew
    )

    if (-not $ForceNew) {
        $existing = Get-ChildItem -Path "Cert:\CurrentUser\My" -CodeSigningCert -ErrorAction SilentlyContinue |
            Where-Object { $_.Subject -eq $CertSubject -and $_.NotAfter -gt (Get-Date).AddDays(7) } |
            Sort-Object NotAfter -Descending |
            Select-Object -First 1
        if ($null -ne $existing) {
            return $existing
        }
    }

    Write-Host "==> Creating self-signed Code Signing certificate ($CertSubject)" -ForegroundColor Cyan
    return New-SelfSignedCertificate `
        -Type CodeSigningCert `
        -Subject $CertSubject `
        -FriendlyName "HikView Self-Signed Code Signing" `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -KeyExportPolicy NonExportable `
        -HashAlgorithm SHA256 `
        -NotAfter (Get-Date).AddYears(5)
}

$cert = Get-OrCreateCodeSignCert -CertSubject $Subject -ForceNew:$Recreate.IsPresent

foreach ($file in $Files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        Write-Warning "Skipping missing file: $file"
        continue
    }

    Write-Host "==> Signing $file" -ForegroundColor Cyan
    $sig = Set-AuthenticodeSignature -FilePath $file -Certificate $cert -HashAlgorithm SHA256
    if ($sig.Status -eq "Valid") {
        Write-Host "  Signed: Valid ($($cert.Thumbprint))" -ForegroundColor Green
    }
    elseif ($sig.Status -eq "UnknownError" -and $sig.StatusMessage -like "*not trusted*") {
        Write-Host "  Signed (self-signed, untrusted root locally): $($cert.Thumbprint)" -ForegroundColor Yellow
    }
    else {
        throw "Failed to sign $file`: $($sig.Status) - $($sig.StatusMessage)"
    }
}

if (-not [string]::IsNullOrWhiteSpace($PublicCerOut)) {
    $cerDir = Split-Path -Parent $PublicCerOut
    if (-not [string]::IsNullOrWhiteSpace($cerDir) -and -not (Test-Path -LiteralPath $cerDir)) {
        New-Item -ItemType Directory -Path $cerDir -Force | Out-Null
    }
    Export-Certificate -Cert $cert -FilePath $PublicCerOut -Type CERT -Force | Out-Null
    Write-Host "==> Exported public certificate: $PublicCerOut" -ForegroundColor Green

    $cerName = Split-Path -Leaf $PublicCerOut
    $installerPath = Join-Path $cerDir "install-cert.ps1"
    $installerContent = @"
# Run this script on another Windows PC to trust HikView's self-signed certificate.
`$cerPath = Join-Path `$PSScriptRoot "$cerName"
if (-not (Test-Path -LiteralPath `$cerPath)) {
    Write-Error "Certificate not found: `$cerPath"
    exit 1
}
Import-Certificate -FilePath `$cerPath -CertStoreLocation "Cert:\CurrentUser\Root" | Out-Null
Import-Certificate -FilePath `$cerPath -CertStoreLocation "Cert:\CurrentUser\TrustedPublisher" | Out-Null
Write-Host "Trusted HikView certificate for current user. You can now run hikview.exe." -ForegroundColor Green
"@
    Set-Content -LiteralPath $installerPath -Value $installerContent -Encoding utf8
}

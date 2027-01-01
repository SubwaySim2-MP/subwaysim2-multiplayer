# Makes the certificate the releases are signed with, once. It is self-signed: Windows doesn't
# trust it. Its fingerprint, published in the README, shows whether a file is ours.
#
#   powershell -ExecutionPolicy Bypass -File tools\NewSigningCert.ps1 -Name "Your Name"
#
# Keep the .pfx file and its password safe and out of git: whoever has them can sign as you.
param(
    [Parameter(Mandatory)] [string] $Name,
    [string] $Path = "$env:USERPROFILE\sws2-signing.pfx",
    [securestring] $Password
)
$ErrorActionPreference = "Stop"

if (Test-Path $Path) { throw "$Path exists already. A new certificate has a new fingerprint." }
if (-not $Password) { $Password = Read-Host "Password for the .pfx file" -AsSecureString }
if ($Password.Length -eq 0) { throw "The file needs a password." }

$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=$Name" -CertStoreLocation Cert:\CurrentUser\My `
    -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(10)
try {
    Export-PfxCertificate -Cert $cert -FilePath $Path -Password $Password | Out-Null
} finally {
    # the file is the only place the key stays
    Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
}

Write-Host "Written:     $Path"
Write-Host "Fingerprint: $($cert.Thumbprint)   (put it into README.md, 'Checking a download')"
Write-Host ""
Write-Host "Give it to the release workflow (PowerShell, in this folder):"
Write-Host "  [Convert]::ToBase64String([IO.File]::ReadAllBytes('$Path')) | gh secret set SIGNING_PFX"
Write-Host "  gh secret set SIGNING_PASSWORD"

# Signs the release's programs. The certificate comes from the environment: SIGNING_PFX (the
# .pfx file in base64) and SIGNING_PASSWORD. See NewSigningCert.ps1.
param([Parameter(Mandatory)] [string[]] $Files)
$ErrorActionPreference = "Stop"

if (-not $env:SIGNING_PFX -or -not $env:SIGNING_PASSWORD) { throw "SIGNING_PFX or SIGNING_PASSWORD is not set." }
$cert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2(
    [Convert]::FromBase64String($env:SIGNING_PFX), $env:SIGNING_PASSWORD)

foreach ($file in $Files) {
    # the timestamp keeps the signature valid after the certificate ends
    $result = Set-AuthenticodeSignature -FilePath $file -Certificate $cert -HashAlgorithm SHA256 `
        -TimestampServer "http://timestamp.digicert.com"
    # with a self-signed certificate the status is never "Valid", so look at what is in the file
    $signature = Get-AuthenticodeSignature -FilePath $file
    if ($signature.SignerCertificate.Thumbprint -ne $cert.Thumbprint -or -not $signature.TimeStamperCertificate) {
        throw "$file was not signed: $($result.Status) $($result.StatusMessage)"
    }
    Write-Host "Signed $file ($($cert.Thumbprint))"
}

# Code-signing certificate

Release executables are Authenticode-signed by the Release workflow with a
**self-signed** certificate. Its public part is `diskscope-selfsigned.cer`.

| | |
|---|---|
| Subject | `CN=DiskScope Release Signing (self-signed)` |
| Thumbprint (SHA-1) | `C756A126D60AF947673E9CEF34EB62805EF8E00D` |
| Valid until | 2031-12-02 |
| Key | RSA 3072, SHA-256 signatures, RFC 3161 timestamped (DigiCert) |

## Verifying a download

```powershell
(Get-AuthenticodeSignature .\diskscope-v0.1.0-windows-x64.exe).SignerCertificate.Thumbprint
```

The output must equal the thumbprint above. `Status` will read `UnknownError`
because the certificate is self-signed and not chained to a trusted root —
that is expected.

Optionally you can trust the certificate on your own machine (Trusted People /
Trusted Publishers store) so Windows shows the signature as valid. Only do this
if you trust this repository's releases.

## Replacing it with a trusted certificate

Set the repository secrets `SIGNING_CERT_PFX_BASE64` (base64 of the `.pfx`) and
`SIGNING_CERT_PASSWORD`, then update this file and the `.cer`. The private key
of the current certificate exists only in those GitHub secrets.

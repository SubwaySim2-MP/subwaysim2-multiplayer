//! May a downloaded launcher be installed? Yes if it is unchanged since it was signed, and
//! either Windows trusts the signature or it is from the releases' own certificate
//! (tools/Sign.ps1).
//!
//! Our own certificate is self-signed, so Windows never trusts it: it is known by its
//! fingerprint. A certificate bought from an authority passes as it is, so releases can be
//! signed with one without the launchers before having to know it.
//!
//! A Linux program can't carry a signature and Linux trusts no publisher. The Linux launcher
//! comes with `<file>.sig` beside it (tools/sign.sh), and only our certificate counts.

use std::path::Path;

/// The certificate's fingerprint (SHA-1), as Windows and the README show it.
pub const RELEASE_CERT: &str = "92EEFA3842DB55A84BBACCCA6EACA2BBFB13AAE8";

#[cfg(windows)]
pub fn verify(file: &Path) -> Result<(), String> {
    let (status, signer) = read(file);
    judge(status, signer.as_deref())
}

/// `file`, with its signature in `<file>.sig`.
#[cfg(target_os = "linux")]
pub fn verify(file: &Path) -> Result<(), String> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let mut signature = file.as_os_str().to_os_string();
    signature.push(".sig");
    let signer = signer(&read(file)?, &read(Path::new(&signature))?);
    match signer {
        Ok(signer) if signer == RELEASE_CERT => Ok(()),
        Ok(signer) => Err(refused(&signer)),
        Err(e) => Err(refused(e.errors().first().and_then(|e| e.reason()).unwrap_or("-"))),
    }
}

/// The fingerprint of the certificate that signed `content`; an error if `signature` (PKCS#7,
/// DER, apart from the content) doesn't fit it.
#[cfg(target_os = "linux")]
fn signer(content: &[u8], signature: &[u8]) -> Result<String, openssl::error::ErrorStack> {
    use openssl::hash::MessageDigest;
    use openssl::pkcs7::{Pkcs7, Pkcs7Flags};
    use openssl::stack::Stack;
    use openssl::x509::store::X509StoreBuilder;

    let signature = Pkcs7::from_der(signature)?;
    let (none, store) = (Stack::new()?, X509StoreBuilder::new()?.build());
    // NOVERIFY: ours is self-signed; who signed is checked by the fingerprint
    signature.verify(&none, &store, Some(content), None, Pkcs7Flags::NOVERIFY | Pkcs7Flags::BINARY)?;
    let signers = signature.signers(&none, Pkcs7Flags::empty())?;
    // one signer, and that one is who the check above was for
    let (Some(certificate), 1) = (signers.get(0), signers.len()) else { return Ok(String::new()) };
    Ok(certificate.digest(MessageDigest::sha1())?.iter().map(|b| format!("{b:02X}")).collect())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn verify(_file: &Path) -> Result<(), String> {
    Err("releases have a launcher for Windows and Linux only".into())
}

#[cfg(any(windows, target_os = "linux"))]
fn refused(why: &str) -> String {
    let text = crate::lang::tr(
        "the new launcher has no signature to trust, or was changed",
        "der neue Launcher hat keine vertrauenswürdige Signatur oder wurde verändert",
    );
    format!("{text} ({why})")
}

/// `status`: what WinVerifyTrust says. `signer`: the fingerprint of the signing certificate.
#[cfg(windows)]
fn judge(status: i32, signer: Option<&str>) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CERT_E_CHAINING, CERT_E_UNTRUSTEDROOT};

    // "fits the file, but I don't know who that is" is what a self-signed certificate gets
    let unknown = status == CERT_E_UNTRUSTEDROOT || status == CERT_E_CHAINING;
    if status == 0 || (unknown && signer == Some(RELEASE_CERT)) {
        return Ok(());
    }
    Err(refused(&format!("0x{:08X}, {}", status as u32, signer.unwrap_or("-"))))
}

#[cfg(windows)]
fn read(file: &Path) -> (i32, Option<String>) {
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt as _;
    use std::ptr::null_mut;

    use windows_sys::Win32::Security::Cryptography::{CertGetCertificateContextProperty, CERT_SHA1_HASH_PROP_ID};
    use windows_sys::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
        WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the structs are zeroed C structs, filled as WinVerifyTrust wants them; `path` and
    // `info` live until the state is closed, and what the helpers return is only read before that
    unsafe {
        let mut info: WINTRUST_FILE_INFO = zeroed();
        info.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        info.pcwszFilePath = path.as_ptr();
        let mut data: WINTRUST_DATA = zeroed();
        data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous.pFile = &mut info;
        data.dwStateAction = WTD_STATEACTION_VERIFY;

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());

        let mut signer = None;
        let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
        if !provider.is_null() {
            let chain = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
            if !chain.is_null() && (*chain).csCertChain > 0 {
                let mut hash = [0u8; 20];
                let mut length = hash.len() as u32;
                let certificate = (*(*chain).pasCertChain).pCert;
                if CertGetCertificateContextProperty(certificate, CERT_SHA1_HASH_PROP_ID, hash.as_mut_ptr().cast(), &mut length) != 0 {
                    signer = Some(hash.iter().map(|b| format!("{b:02X}")).collect());
                }
            }
        }

        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        (status, signer)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn trusted_or_our_untouched_signature() {
        let untrusted = 0x800B0109_u32 as i32;
        let changed = 0x80096010_u32 as i32;
        assert!(judge(untrusted, Some(RELEASE_CERT)).is_ok());
        assert!(judge(0, Some(RELEASE_CERT)).is_ok());
        assert!(judge(changed, Some(RELEASE_CERT)).is_err());
        let other = Some("5F4B722FE2B461D8DD4A6C4BF26B23E65BF69233");
        assert!(judge(0, other).is_ok(), "one Windows trusts");
        assert!(judge(untrusted, other).is_err() && judge(changed, other).is_err());
        assert!(judge(0x800B0100_u32 as i32, None).is_err(), "not signed");
        // the test program itself is signed by nobody
        assert!(verify(&std::env::current_exe().unwrap()).is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use openssl::asn1::Asn1Time;
    use openssl::hash::MessageDigest;
    use openssl::pkcs7::{Pkcs7, Pkcs7Flags};
    use openssl::pkey::PKey;
    use openssl::rsa::Rsa;
    use openssl::stack::Stack;
    use openssl::x509::{X509Builder, X509NameBuilder};

    use super::*;

    /// A signature of `content` with a new self-signed certificate, and that one's fingerprint.
    fn sign(content: &[u8]) -> (Vec<u8>, String) {
        let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let mut name = X509NameBuilder::new().unwrap();
        name.append_entry_by_text("CN", "test").unwrap();
        let name = name.build();
        let mut cert = X509Builder::new().unwrap();
        cert.set_subject_name(&name).unwrap();
        cert.set_issuer_name(&name).unwrap();
        cert.set_pubkey(&key).unwrap();
        cert.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
        cert.set_not_after(&Asn1Time::days_from_now(1).unwrap()).unwrap();
        cert.sign(&key, MessageDigest::sha256()).unwrap();
        let cert = cert.build();
        let flags = Pkcs7Flags::DETACHED | Pkcs7Flags::BINARY;
        let signature = Pkcs7::sign(&cert, &key, &Stack::new().unwrap(), content, flags).unwrap();
        let print = cert.digest(MessageDigest::sha1()).unwrap().iter().map(|b| format!("{b:02X}")).collect();
        (signature.to_der().unwrap(), print)
    }

    #[test]
    fn only_a_fitting_signature_names_its_signer() {
        let (signature, print) = sign(b"the launcher");
        assert_eq!(signer(b"the launcher", &signature).unwrap(), print);
        assert!(signer(b"the launcher, changed", &signature).is_err());
        assert!(signer(b"the launcher", b"no signature").is_err());
        // fits, but it is not the releases' certificate
        let dir = std::env::temp_dir().join(format!("mp-signature-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("launcher");
        std::fs::write(&file, b"the launcher").unwrap();
        assert!(verify(&file).is_err(), "no .sig beside it");
        std::fs::write(dir.join("launcher.sig"), &signature).unwrap();
        assert!(verify(&file).unwrap_err().contains(&print));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

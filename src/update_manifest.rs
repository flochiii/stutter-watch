//! Shared Minisign trust root and verifier for desktop and Android update clients.
use anyhow::{Context, Result, ensure};
use minisign_verify::{PublicKey, Signature};

/// Production release manifest key. Keep its private counterpart offline.
pub const RELEASE_SIGNING_PUBLIC_KEY: &str =
    "RWSvZ5NQYEO85tMh+CMU8dexpMQCiDxWm9Wcb2dSbNKzxU6GT6ovZ7h3";

pub fn verify(manifest: &[u8], signature: &[u8]) -> Result<()> {
    verify_with_key(manifest, signature, RELEASE_SIGNING_PUBLIC_KEY)
}

pub(crate) fn verify_with_key(
    manifest: &[u8],
    signature: &[u8],
    public_key_b64: &str,
) -> Result<()> {
    ensure!(!manifest.is_empty(), "Release checksum manifest is empty");
    ensure!(!signature.is_empty(), "Release manifest signature is empty");
    let public_key = PublicKey::from_base64(public_key_b64)
        .map_err(|error| anyhow::anyhow!("Invalid embedded release signing key: {error}"))?;
    let signature_text = std::str::from_utf8(signature).context("Invalid signature encoding")?;
    let signature = Signature::decode(signature_text)
        .map_err(|error| anyhow::anyhow!("Invalid release manifest signature format: {error}"))?;
    public_key
        .verify(manifest, &signature, false)
        .map_err(|error| anyhow::anyhow!("Release manifest signature verification failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MANIFEST: &[u8] = b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  stutter-watch-0.7.0-windows-x64-setup.exe\n";
    const SIGNATURE: &[u8] = b"untrusted comment: signature from rsign secret key\nRUQrIOEcucfGVyiPpG2IqxJ+qTxDzw2M7WDEwZGO/pSOAUm459OnPKw2PwDSh0K3B6+FkvrBFIQATvf93UXFipk+UaLePDWa9QA=\ntrusted comment: SHA256SUMS.txt\nUALK+Dnl/6y8jBH0VRxhtz9QsaUVKt19jOpxmGLAwsTZJK16doctmje7ZefQKfJFr7Ib9M+HLWCHn3jU+NihAQ==\n";
    const FIXTURE_PUBLIC_KEY: &str = "RWQrIOEcucfGV7Ho9BpFFuY1bt0DvTo438nUM93u92YQUT+IMprRfiyo";

    #[test]
    fn test_key_fixture_verifies_and_production_key_rejects_it() {
        verify_with_key(MANIFEST, SIGNATURE, FIXTURE_PUBLIC_KEY).unwrap();
        assert!(verify(MANIFEST, SIGNATURE).is_err());
        let mut tampered = MANIFEST.to_vec();
        tampered[0] ^= 1;
        assert!(verify_with_key(&tampered, SIGNATURE, FIXTURE_PUBLIC_KEY).is_err());
        assert!(
            verify_with_key(
                MANIFEST,
                &SIGNATURE[..SIGNATURE.len() / 2],
                FIXTURE_PUBLIC_KEY
            )
            .is_err()
        );
    }
}

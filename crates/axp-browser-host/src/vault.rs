//! Encrypted `redb`-backed credential vault with origin/profile/entry AAD binding.

use std::num::NonZeroU32;
use std::path::Path;

use redb::{Database, ReadableTable, TableDefinition, backends::InMemoryBackend};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::error::HostError;

const VAULT_TABLE: TableDefinition<(&str, &str, &str), &[u8]> =
    TableDefinition::new("credential_vault");
const NONCE_BYTES: usize = 12;

/// Decrypted credential payload returned only to authorized host fill paths.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSecret {
    /// Username or account identifier.
    pub username: String,
    /// Password or secret value.
    pub password: String,
}

impl std::fmt::Debug for VaultSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultSecret")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl Drop for VaultSecret {
    fn drop(&mut self) {
        self.username.zeroize();
        self.password.zeroize();
    }
}

/// Derive a 32-byte vault master key from `passphrase` and `salt` via PBKDF2-HMAC-SHA256.
#[must_use]
pub fn derive_key_pbkdf2(
    passphrase: &[u8],
    salt: &[u8],
    iterations: NonZeroU32,
) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0u8; 32]);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        passphrase,
        out.as_mut(),
    );
    out
}

/// Encrypted credential vault backed by `vault.redb`.
///
/// Encrypts each entry using `CHACHA20_POLY1305` with a fresh 12-byte CSPRNG nonce
/// and length-prefixed AAD binding `(profile_id || origin || entry_id)`.
pub struct CredentialVault {
    db: Database,
    master_key: Zeroizing<[u8; 32]>,
}

impl CredentialVault {
    /// Open or create a persistent `vault.redb` database at `path`.
    pub fn open(path: &Path, master_key: Zeroizing<[u8; 32]>) -> Result<Self, HostError> {
        let db = Database::create(path)
            .map_err(|err| HostError::Storage(format!("open vault db: {err}")))?;
        Self::init(db, master_key)
    }

    /// Create an ephemeral in-memory credential vault for tests.
    pub fn in_memory(master_key: Zeroizing<[u8; 32]>) -> Result<Self, HostError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(|err| HostError::Storage(format!("create in-memory vault db: {err}")))?;
        Self::init(db, master_key)
    }

    fn init(db: Database, master_key: Zeroizing<[u8; 32]>) -> Result<Self, HostError> {
        let write_txn = db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin vault write txn: {err}")))?;
        {
            let _table = write_txn
                .open_table(VAULT_TABLE)
                .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
        }
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit vault init: {err}")))?;
        Ok(Self { db, master_key })
    }

    /// Encrypt and store `(username, password)` under `(profile_id, origin, entry_id)`.
    pub fn put(
        &self,
        profile_id: &str,
        origin: &str,
        entry_id: &str,
        username: &str,
        password: &str,
    ) -> Result<(), HostError> {
        let secret = VaultSecret {
            username: username.to_owned(),
            password: password.to_owned(),
        };
        let plaintext = Zeroizing::new(
            serde_json::to_vec(&secret)
                .map_err(|err| HostError::Storage(format!("serialize vault secret: {err}")))?,
        );
        let blob = self.seal(profile_id, origin, entry_id, &plaintext)?;

        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin vault write txn: {err}")))?;
        {
            let mut table = write_txn
                .open_table(VAULT_TABLE)
                .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
            table
                .insert((profile_id, origin, entry_id), blob.as_slice())
                .map_err(|err| HostError::Storage(format!("write vault entry: {err}")))?;
        }
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit vault write: {err}")))?;
        Ok(())
    }

    /// Decrypt and return a stored credential for host-mediated autofill.
    ///
    /// Fails closed before decrypting when `!is_https` or `expected_epoch != actual_epoch`.
    pub fn get_for_fill(
        &self,
        profile_id: &str,
        origin: &str,
        entry_id: &str,
        is_https: bool,
        expected_epoch: u64,
        actual_epoch: u64,
    ) -> Result<Option<VaultSecret>, HostError> {
        if !is_https || !is_secure_fill_origin(origin) {
            return Err(HostError::SiteIsolationViolation(
                "credential fill rejected on non-HTTPS origin".to_owned(),
            ));
        }
        if expected_epoch != actual_epoch {
            return Err(HostError::InvalidParams(format!(
                "stale document epoch for credential fill: expected {expected_epoch}, got {actual_epoch}"
            )));
        }

        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| HostError::Storage(format!("begin vault read txn: {err}")))?;
        let table = read_txn
            .open_table(VAULT_TABLE)
            .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
        let Some(guard) = table
            .get((profile_id, origin, entry_id))
            .map_err(|err| HostError::Storage(format!("read vault entry: {err}")))?
        else {
            return Ok(None);
        };
        let plaintext = self.open_sealed(profile_id, origin, entry_id, guard.value())?;
        let secret: VaultSecret = serde_json::from_slice(&plaintext)
            .map_err(|err| HostError::Storage(format!("deserialize vault secret: {err}")))?;
        Ok(Some(secret))
    }

    /// List stored entry identifiers for `(profile_id, origin)` without decrypting passwords.
    pub fn list_entry_ids(&self, profile_id: &str, origin: &str) -> Result<Vec<String>, HostError> {
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| HostError::Storage(format!("begin vault read txn: {err}")))?;
        let table = read_txn
            .open_table(VAULT_TABLE)
            .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
        let mut ids = Vec::new();
        for entry in table
            .iter()
            .map_err(|err| HostError::Storage(format!("iterate vault entries: {err}")))?
        {
            let (key, _) =
                entry.map_err(|err| HostError::Storage(format!("read vault entry key: {err}")))?;
            let (p, o, id) = key.value();
            if p == profile_id && o == origin {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }

    /// List `(profile_id, origin, entry_id)` metadata without decrypting any secrets.
    pub fn list_all_entry_meta(
        &self,
        profile_id: Option<&str>,
    ) -> Result<Vec<(String, String, String)>, HostError> {
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| HostError::Storage(format!("begin vault read txn: {err}")))?;
        let table = read_txn
            .open_table(VAULT_TABLE)
            .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
        let mut out = Vec::new();
        for entry in table
            .iter()
            .map_err(|err| HostError::Storage(format!("iterate vault entries: {err}")))?
        {
            let (key, _) =
                entry.map_err(|err| HostError::Storage(format!("read vault entry key: {err}")))?;
            let (p, o, id) = key.value();
            if profile_id.is_none_or(|filter| filter == p) {
                out.push((p.to_owned(), o.to_owned(), id.to_owned()));
            }
        }
        Ok(out)
    }

    /// Delete a single credential entry. Returns `true` if the entry existed.
    pub fn delete(
        &self,
        profile_id: &str,
        origin: &str,
        entry_id: &str,
    ) -> Result<bool, HostError> {
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin vault delete txn: {err}")))?;
        let existed = {
            let mut table = write_txn
                .open_table(VAULT_TABLE)
                .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
            table
                .remove((profile_id, origin, entry_id))
                .map_err(|err| HostError::Storage(format!("delete vault entry: {err}")))?
                .is_some()
        };
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit vault delete: {err}")))?;
        Ok(existed)
    }

    /// Remove all credential entries for `(profile_id, origin)`.
    ///
    /// Returns the number of deleted rows.
    pub fn clear_origin(&self, profile_id: &str, origin: &str) -> Result<usize, HostError> {
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin vault clear txn: {err}")))?;
        let removed = {
            let mut table = write_txn
                .open_table(VAULT_TABLE)
                .map_err(|err| HostError::Storage(format!("open vault table: {err}")))?;
            let mut keys = Vec::new();
            for entry in table
                .iter()
                .map_err(|err| HostError::Storage(format!("iterate vault entries: {err}")))?
            {
                let (key, _) = entry
                    .map_err(|err| HostError::Storage(format!("read vault entry key: {err}")))?;
                let (p, o, id) = key.value();
                if p == profile_id && o == origin {
                    keys.push((p.to_owned(), o.to_owned(), id.to_owned()));
                }
            }
            let count = keys.len();
            for (p, o, id) in &keys {
                table
                    .remove((p.as_str(), o.as_str(), id.as_str()))
                    .map_err(|err| HostError::Storage(format!("remove vault entry: {err}")))?;
            }
            count
        };
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit vault clear: {err}")))?;
        Ok(removed)
    }

    fn seal(
        &self,
        profile_id: &str,
        origin: &str,
        entry_id: &str,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, HostError> {
        let mut nonce_bytes = [0u8; NONCE_BYTES];
        getrandom::fill(&mut nonce_bytes)
            .map_err(|err| HostError::Entropy(format!("vault nonce entropy: {err}")))?;
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, self.master_key.as_ref())
            .map_err(|_| HostError::Storage("invalid vault encryption key".to_owned()))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let aad_bytes = build_aad(profile_id, origin, entry_id);
        let mut in_out = Zeroizing::new(plaintext.to_vec());
        key.seal_in_place_append_tag(nonce, Aad::from(&aad_bytes), &mut *in_out)
            .map_err(|_| HostError::Storage("vault encryption failed".to_owned()))?;

        let mut blob = Vec::with_capacity(NONCE_BYTES + in_out.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&in_out);
        Ok(blob)
    }

    fn open_sealed(
        &self,
        profile_id: &str,
        origin: &str,
        entry_id: &str,
        blob: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, HostError> {
        if blob.len() < NONCE_BYTES + CHACHA20_POLY1305.tag_len() {
            return Err(HostError::Storage("vault ciphertext truncated".to_owned()));
        }
        let (nonce_slice, ciphertext) = blob.split_at(NONCE_BYTES);
        let nonce_bytes: [u8; NONCE_BYTES] = nonce_slice
            .try_into()
            .map_err(|_| HostError::Storage("vault nonce length invalid".to_owned()))?;
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, self.master_key.as_ref())
            .map_err(|_| HostError::Storage("invalid vault decryption key".to_owned()))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let aad_bytes = build_aad(profile_id, origin, entry_id);
        let mut buf = ciphertext.to_vec();
        let plaintext = key
            .open_in_place(nonce, Aad::from(&aad_bytes), &mut buf)
            .map_err(|_| HostError::Storage("vault authentication tag mismatch".to_owned()))?;
        let len = plaintext.len();
        buf.truncate(len);
        Ok(Zeroizing::new(buf))
    }
}

fn is_secure_fill_origin(origin: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin) else {
        return false;
    };
    if parsed.scheme() == "https" {
        return true;
    }
    if parsed.scheme() == "http" {
        return match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            None => false,
        };
    }
    false
}

fn build_aad(profile_id: &str, origin: &str, entry_id: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(12 + profile_id.len() + origin.len() + entry_id.len());
    for part in [profile_id, origin, entry_id] {
        let len = u32::try_from(part.len()).unwrap_or(u32::MAX);
        aad.extend_from_slice(&len.to_le_bytes());
        aad.extend_from_slice(part.as_bytes());
    }
    aad
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn derive_key_pbkdf2_is_deterministic_and_salt_sensitive() {
        let iters = NonZeroU32::new(1000).expect("nonzero");
        let k1 = derive_key_pbkdf2(b"secret", b"salt-1", iters);
        let k2 = derive_key_pbkdf2(b"secret", b"salt-1", iters);
        let k3 = derive_key_pbkdf2(b"secret", b"salt-2", iters);
        assert_eq!(k1.as_ref(), k2.as_ref());
        assert_ne!(k1.as_ref(), k3.as_ref());
    }

    #[test]
    fn vault_round_trips_persists_and_enforces_https_and_epoch() -> Result<(), HostError> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("axp-vault-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("vault.redb");
        let key = Zeroizing::new([0x42u8; 32]);

        {
            let vault = CredentialVault::open(&db_path, key.clone())?;
            vault.put("work", "https://login.test", "e1", "alice", "s3cr3t")?;
            assert_eq!(
                vault.list_entry_ids("work", "https://login.test")?,
                vec!["e1".to_owned()]
            );
        }

        let reopened = CredentialVault::open(&db_path, key)?;
        let secret = reopened
            .get_for_fill("work", "https://login.test", "e1", true, 5, 5)?
            .expect("entry present");
        assert_eq!(secret.username, "alice");
        assert_eq!(secret.password, "s3cr3t");

        assert!(
            reopened
                .get_for_fill("work", "https://login.test", "e1", false, 5, 5)
                .is_err()
        );
        assert!(
            reopened
                .get_for_fill("work", "https://login.test", "e1", true, 5, 6)
                .is_err()
        );
        assert_eq!(reopened.clear_origin("work", "https://login.test")?, 1);
        assert!(
            reopened
                .get_for_fill("work", "https://login.test", "e1", true, 5, 5)?
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn vault_rejects_tampered_ciphertext_and_aad_swap() -> Result<(), HostError> {
        let key = Zeroizing::new([0x11u8; 32]);
        let vault = CredentialVault::in_memory(key)?;
        vault.put("p1", "https://a.test", "e1", "u", "p")?;

        let blob = vault.seal("p1", "https://a.test", "e1", b"hello")?;
        assert!(
            vault
                .open_sealed("p1", "https://a.test", "e1", &blob)
                .is_ok()
        );
        assert!(
            vault
                .open_sealed("p2", "https://a.test", "e1", &blob)
                .is_err()
        );
        assert!(
            vault
                .open_sealed("p1", "https://b.test", "e1", &blob)
                .is_err()
        );
        assert!(
            vault
                .open_sealed("p1", "https://a.test", "e2", &blob)
                .is_err()
        );

        let mut tampered = blob;
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xff;
        }
        assert!(
            vault
                .open_sealed("p1", "https://a.test", "e1", &tampered)
                .is_err()
        );
        Ok(())
    }
}

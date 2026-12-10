//! mylittlechart-vault — zero-trust blob primitives.
//!
//! Seven modules:
//! - `crypto`  — AES-GCM, HKDF, PBKDF2 key derivation, salt management.
//! - `vault`   — sealed-blob encrypt/decrypt helpers + passphrase validation.
//! - `storage` — platform-agnostic byte-blob [`Storage`] trait + global handle.
//! - `store`   — [`SecretStore`], the RAM-only TTL-bounded holder built on
//!   top of the other three.
//! - `dm`      — end-to-end DM primitives: X25519 identity keypairs,
//!   per-conversation key derivation, AES-256-GCM sealed messages.
//! - `group`   — group E2E: a symmetric key per epoch, wrapped per member
//!   via ECDH + HKDF + AES-256-GCM against `dm`'s identity keys.
//! - `channel` — channel post signing: a per-channel Ed25519 identity
//!   derived deterministically from the vault key.
//! - `messenger` — `mlc-messenger`'s own vault-derived secrets: the
//!   per-device AES-256-GCM key sealing its record store, and the
//!   account-wide key backing its server-side Megolm key backup (M9).
//!
//! The last four of them — `dm`, `group`, `channel`, `messenger` — and
//! `account_key` are the server's: they sign for a Matrix identity and seal
//! the messenger's records, and they exist only with the server (`cloud`).
//! Without it this crate is the local vault: the first four modules.
//!
//! This crate is a pure leaf: depends only on `aes-gcm`, `pbkdf2`, `hkdf`,
//! `rand`, `sha2`, `hex`, `serde`, `zeroize`, `web-time`, `subtle`,
//! `curve25519-dalek`, `ed25519-dalek`. No workspace deps.

// The account's key and the messenger's: they exist with the server only.
#[cfg(feature = "cloud")]
pub mod account_key;
#[cfg(feature = "cloud")]
pub mod channel;
pub mod crypto;
#[cfg(feature = "cloud")]
pub mod dm;
#[cfg(feature = "cloud")]
pub mod group;
#[cfg(feature = "cloud")]
pub mod messenger;
pub mod storage;
pub mod store;
pub mod vault;

pub use crypto::{MasterKey, derive_master_key, load_or_create_salt, generate_passphrase};
pub use storage::{Storage, global_storage, set_global_storage, FilesystemStorage};
pub use store::{SecretStore, Sealed, ABSOLUTE_TTL, IDLE_TTL};
pub use vault::{VaultKey, VaultError, derive_key, encrypt_json, decrypt_json,
                load_encrypted, load_encrypted_raw, save_encrypted, validate_passphrase_at};

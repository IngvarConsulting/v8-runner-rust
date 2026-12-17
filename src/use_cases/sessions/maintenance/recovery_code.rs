use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::PathBuf;

use super::{state_error, AppError};
use crate::support::{machine::account, temp};

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Codes {
    pub original: String,
    pub generated: Option<String>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) enum RecoveryCode {
    Encrypted(String),
    Account {
        binding: String,
        checksum: String,
        // Only active records can have dispatched an update without a confirmed restore.
        active: bool,
    },
}

impl RecoveryCode {
    pub(super) fn prepare(
        codes: &Codes,
        token: &str,
        owner_code: Option<&str>,
    ) -> Result<Self, AppError> {
        let data = serde_json::to_string(codes).map_err(|_| unusable())?;
        // v8-ci gives every maintenance operation an independent random UUID. Its
        // Docker commands share the project state, but not the container's home.
        if let Some(owner) = owner_code.filter(|code| {
            code.len() == 32
                && uuid::Uuid::try_parse(code).is_ok_and(|uuid| {
                    uuid.get_version_num() == 4 && uuid.get_variant() == uuid::Variant::RFC4122
                })
        }) {
            let mut nonce = [0; 12];
            getrandom::fill(&mut nonce).map_err(|_| unusable())?;
            let encrypted = cipher(owner)
                .encrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: data.as_bytes(),
                        aad: token.as_bytes(),
                    },
                )
                .map_err(|_| unusable())?;
            return Ok(Self::Encrypted(
                STANDARD.encode([nonce.as_slice(), &encrypted].concat()),
            ));
        }
        let dir = state_dir()?;
        account::ensure_private_dir(&dir).map_err(state_error)?;
        Ok(Self::Account {
            binding: account::account_key(&dir, &["maintenance", token]).map_err(state_error)?,
            checksum: account::account_key(&dir, &["codes", token, &data]).map_err(state_error)?,
            active: false,
        })
    }

    // The intent already points to this directory before the first secret byte is written.
    pub(super) fn store_local(&self, token: &str, codes: &Codes) -> Result<(), AppError> {
        let dir = state_dir()?.join(token);
        temp::create_private_dir(&dir).map_err(state_error)?;
        let mut file = std::fs::File::create_new(dir.join("codes")).map_err(state_error)?;
        serde_json::to_writer(&mut file, codes).map_err(|_| unusable())?;
        file.sync_all().map_err(state_error)
    }

    pub(super) fn load(&self, token: &str, owner_code: Option<&str>) -> Result<Codes, AppError> {
        let data = match self {
            Self::Encrypted(encoded) => {
                let owner = owner_code.ok_or_else(unusable)?;
                let data = STANDARD.decode(encoded).map_err(|_| unusable())?;
                let (nonce, ciphertext) = data.split_first_chunk::<12>().ok_or_else(unusable)?;
                cipher(owner)
                    .decrypt(
                        &Nonce::from(*nonce),
                        Payload {
                            msg: ciphertext,
                            aad: token.as_bytes(),
                        },
                    )
                    .map_err(|_| unusable())?
            }
            Self::Account {
                checksum,
                active: true,
                ..
            } => {
                let dir = state_dir()?;
                let data =
                    std::fs::read_to_string(dir.join(token).join("codes")).map_err(state_error)?;
                if account::existing_account_key(&dir, &["codes", token, &data])
                    .map_err(state_error)?
                    .as_ref()
                    != Some(checksum)
                {
                    return Err(unusable());
                }
                data.into_bytes()
            }
            Self::Account { active: false, .. } => return Err(unusable()),
        };
        serde_json::from_slice(&data).map_err(|_| unusable())
    }

    pub(super) fn remove_local(&self, token: &str) -> Result<(), AppError> {
        let Self::Account {
            binding,
            active: false,
            ..
        } = self
        else {
            return Err(unusable());
        };
        let state = state_dir()?;
        if account::existing_account_key(&state, &["maintenance", token])
            .map_err(state_error)?
            .as_ref()
            != Some(binding)
        {
            return Err(unusable());
        }
        let dir = state.join(token);
        super::remove_intent(&dir.join("codes"))?;
        match std::fs::remove_dir(dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(state_error(error)),
        }
    }
}

fn state_dir() -> Result<PathBuf, AppError> {
    Ok(account::account_state_location()
        .map_err(state_error)?
        .join("maintenance"))
}

fn cipher(owner: &str) -> Aes256Gcm {
    let mut hash = Sha256::new();
    hash.update(b"v8-runner maintenance recovery encryption\0");
    hash.update(owner);
    Aes256Gcm::new(&<[u8; 32]>::from(hash.finalize()).into())
}

fn unusable() -> AppError {
    AppError::Runtime("the maintenance codes could not be recovered".to_owned())
}

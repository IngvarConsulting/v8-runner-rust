use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::PathBuf;

use super::{state_error, AppError};
use crate::support::{fs, machine::account, temp};

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Codes {
    pub original: String,
    pub generated: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(super) enum RecoveryCode {
    Encrypted(String),
    Account,
}

impl RecoveryCode {
    pub(super) fn save(
        codes: &Codes,
        token: &str,
        owner_code: Option<&str>,
    ) -> Result<Self, AppError> {
        let data = serde_json::to_vec(codes).map_err(|_| unusable())?;
        // v8-ci gives every maintenance operation an independent random UUID. Its
        // Docker commands share the project state, but not the container's home.
        if let Some(owner) = owner_code.filter(|code| {
            code.len() == 32
                && uuid::Uuid::try_parse(code).is_ok_and(|uuid| uuid.get_version_num() == 4)
        }) {
            let mut nonce = [0; 12];
            getrandom::fill(&mut nonce).map_err(|_| unusable())?;
            let encrypted = cipher(owner)
                .encrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: &data,
                        aad: token.as_bytes(),
                    },
                )
                .map_err(|_| unusable())?;
            return Ok(Self::Encrypted(
                STANDARD.encode([nonce.as_slice(), &encrypted].concat()),
            ));
        }
        let dir = account_dir(token)?;
        account::ensure_private_dir(dir.parent().expect("account state parent"))
            .map_err(state_error)?;
        // A fresh directory applies the owner's ACL on Windows before any code is written.
        temp::create_private_dir(&dir).map_err(state_error)?;
        if !fs::create_file_once(&dir.join("codes"), |file| io::Write::write_all(file, &data))
            .map_err(state_error)?
        {
            return Err(unusable());
        }
        Ok(Self::Account)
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
            Self::Account => {
                std::fs::read(account_dir(token)?.join("codes")).map_err(state_error)?
            }
        };
        serde_json::from_slice(&data).map_err(|_| unusable())
    }

    pub(super) fn remove(&self, token: &str) -> Result<(), AppError> {
        if matches!(self, Self::Account) {
            let dir = account_dir(token)?;
            super::remove_intent(&dir.join("codes"))?;
            std::fs::remove_dir(dir).map_err(state_error)?;
        }
        Ok(())
    }
}

fn account_dir(token: &str) -> Result<PathBuf, AppError> {
    Ok(account::account_state_location()
        .map_err(state_error)?
        .join(format!("maintenance-{token}")))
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

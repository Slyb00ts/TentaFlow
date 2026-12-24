// =============================================================================
// File: secrets.rs - passwords and keys of the programs, all made here.
//
//       TentaFlow keeps them sealed with its settings and writes the ones a
//       program needs into that program's own directory in memory. Every
//       program has its own secret towards TentaFlow and its own key to the
//       store.
// =============================================================================

use anyhow::{anyhow, Result};
use rcgen::{CertificateParams, DnType, KeyPair};
use serde::{Deserialize, Serialize};

/// A key to the store, for one program and the files of the tables only.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoreKey {
    pub id: String,
    pub secret: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct StoreKeys {
    pub catalog: StoreKey,
    pub queries: StoreKey,
    pub jobs: StoreKey,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Secrets {
    /// Of the catalog's database.
    pub database: String,
    /// Seals what the catalog keeps in its database: its key to the store.
    pub catalog: String,
    /// What Trino shows TentaFlow to get a token for the catalog.
    pub queries: String,
    /// The same for our jobs in Spark.
    pub jobs: String,
    /// Part of the address where Trino asks about rights.
    pub decisions: String,
    /// Between the parts of Trino.
    pub inside_queries: String,
    /// Signs the tokens the programs believe (`issuer.rs`).
    pub signing_key: String,
    /// Of Trino's own address; TentaFlow believes no other certificate.
    pub certificate: String,
    pub certificate_key: String,
    pub store: StoreKeys,
}

fn random() -> Result<String> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| anyhow!("random: {e}"))?;
    Ok(hex::encode(raw))
}

impl Secrets {
    pub fn new(store: StoreKeys) -> Result<Self> {
        let mut params = CertificateParams::new(vec![crate::trino::NAME.to_string()])?;
        params
            .distinguished_name
            .push(DnType::CommonName, crate::trino::NAME);
        // It lives as long as this installation: nothing outside sees it.
        params.not_after = rcgen::date_time_ymd(2100, 1, 1);
        let key = KeyPair::generate()?;
        Ok(Self {
            database: random()?,
            catalog: random()?,
            queries: random()?,
            jobs: random()?,
            decisions: random()?,
            inside_queries: random()?,
            signing_key: KeyPair::generate()?.serialize_pem(),
            certificate: params.self_signed(&key)?.pem(),
            certificate_key: key.serialize_pem(),
            store,
        })
    }
}

impl Secrets {
    /// `text` of a program without anything it should not say.
    pub fn hide(&self, text: &str) -> String {
        let ours = [
            &self.database,
            &self.catalog,
            &self.queries,
            &self.jobs,
            &self.decisions,
            &self.inside_queries,
            &self.store.catalog.secret,
            &self.store.queries.secret,
            &self.store.jobs.secret,
        ];
        let clean = |text: String, secret: &String| text.replace(secret.as_str(), "***");
        ours.into_iter().fold(text.to_string(), clean)
    }
}

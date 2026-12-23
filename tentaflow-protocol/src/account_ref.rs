// File: account_ref.rs - a person named by something they did in the past

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// The account may be gone since: its number stays, a name taken from anywhere else does not.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AccountRef {
    pub id: String,
    /// Absent once the account was removed.
    pub name: Option<String>,
}

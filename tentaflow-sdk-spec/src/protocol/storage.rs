// =============================================================================
// File: protocol/storage.rs - key/value storage host-function ABI payloads
// Purpose: CBOR output of `storage_list`. The other storage calls move a raw
// key and raw value bytes, which need no envelope.
// Example: `StorageListOutput { keys: vec!["cfg/a".into()] }`
// =============================================================================

use minicbor::{Decode, Encode};

/// Output of `storage_list`: the keys under the requested prefix, sorted.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct StorageListOutput {
    #[n(0)]
    pub keys: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same line as `storage_list_output` in
    // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
    const STORAGE_LIST_GOLDEN: &str = "a10082656366672f616e6366672f7a61c5bcc3b3c582c487";

    /// The C# SDK decodes this output by hand.
    #[test]
    fn storage_list_output_matches_the_dotnet_golden() {
        let output = StorageListOutput {
            keys: vec!["cfg/a".into(), "cfg/zażółć".into()],
        };
        let bytes = minicbor::to_vec(&output).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, STORAGE_LIST_GOLDEN);
    }
}

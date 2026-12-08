// =============================================================================
// File: bus/bridge/kafka/murmur2.rs - the key hash of the Kafka Java client
// =============================================================================
// `org.apache.kafka.common.utils.Utils.murmur2` and `toPositive`. A message
// with a key must land on the partition every Kafka client picks for it, so
// this follows the Java code bit for bit (seed 0x9747b28c, little-endian
// 4-byte words, the 32-bit result is signed in Java and unsigned here).
// =============================================================================

const SEED: u32 = 0x9747_b28c;
const M: u32 = 0x5bd1_e995;
const R: u32 = 24;

/// Java's `Utils.murmur2(byte[])`, as the same 32 bits.
pub fn murmur2(data: &[u8]) -> u32 {
    // Java mixes `seed ^ length` with `length` as an `int`.
    let mut h = SEED ^ (data.len() as u32);
    let mut words = data.chunks_exact(4);
    for word in &mut words {
        let mut k = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h = h.wrapping_mul(M);
        h ^= k;
    }
    let tail = words.remainder();
    if !tail.is_empty() {
        if tail.len() == 3 {
            h ^= u32::from(tail[2]) << 16;
        }
        if tail.len() >= 2 {
            h ^= u32::from(tail[1]) << 8;
        }
        h ^= u32::from(tail[0]);
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^= h >> 15;
    h
}

/// Java's `Utils.toPositive(int)`: the sign bit cleared.
pub fn to_positive(hash: u32) -> u32 {
    hash & 0x7fff_ffff
}

/// The partition of a keyed record: `toPositive(murmur2(key)) % partitions`.
/// `None` when the topic has no partitions.
pub fn partition_for_key(key: &[u8], partitions: u32) -> Option<u32> {
    to_positive(murmur2(key)).checked_rem(partitions)
}

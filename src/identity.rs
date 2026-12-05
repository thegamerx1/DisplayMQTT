/// Versioned identity input must stay stable across releases. This is an identifier,
/// not a cryptographic integrity/authentication primitive.
pub fn stable_hash(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn client_id(prefix: &str, instance: &str) -> String {
    let label: String = prefix
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(7)
        .collect();
    format!("{label}{}", stable_hash(&format!("{prefix}/{instance}")))
}

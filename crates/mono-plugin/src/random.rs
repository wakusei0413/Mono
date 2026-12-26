//! Randomness; inside a plugin it comes from the host.

/// Fill `bytes` with random ones, good enough for keys.
pub fn fill(bytes: &mut [u8]) {
    #[cfg(not(target_arch = "wasm32"))]
    getrandom::fill(bytes).expect("the system has randomness");
    #[cfg(target_arch = "wasm32")]
    crate::guest::random(bytes);
}

/// 64 random bits.
pub fn number() -> u64 {
    let mut bytes = [0; 8];
    fill(&mut bytes);
    u64::from_le_bytes(bytes)
}

/// A random number below `end`, which must not be 0.
pub fn below(end: u32) -> u32 {
    let mut bytes = [0; 8];
    fill(&mut bytes);
    // 64 bits make the bias of the remainder negligible.
    (u64::from_le_bytes(bytes) % u64::from(end)) as u32
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbers_stay_below_the_end() {
        let numbers: Vec<u32> = (0..500).map(|_| super::below(10)).collect();
        assert!((0..10).all(|n| numbers.contains(&n)));
        assert!(numbers.iter().all(|n| *n < 10));
    }
}

//! Stale-generation detection (contract §18.27): a message is stale only when
//! both sides carry a real generation and the message's is older than the
//! published one. Zero means "unknown" on either side, never stale; an equal
//! or newer generation is current.

/// Whether a message from `message_gen` must be dropped because a newer
/// generation is published. Both generations must be non-zero and the message
/// generation must be strictly older; equal or newer generations are not
/// stale.
pub fn stale_generation(message_gen: u64, published_gen: u64) -> bool {
    message_gen > 0 && published_gen > 0 && message_gen < published_gen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_strictly_older_nonzero_generation_is_stale() {
        assert!(stale_generation(2, 3));
    }

    #[test]
    fn a_zero_generation_on_either_side_is_never_stale() {
        assert!(!stale_generation(0, 0));
        assert!(!stale_generation(0, 3));
        assert!(!stale_generation(3, 0));
    }

    #[test]
    fn an_equal_or_newer_generation_is_current() {
        assert!(!stale_generation(3, 3));
        assert!(!stale_generation(4, 3));
    }
}

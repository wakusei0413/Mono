use mono_core::db::SavedPosition;
const RESUME_DONE_PERCENT: u64 = 95;
pub const RESUME_WINDOW_MS: u64 = 10 * 60 * 1000;

pub fn resume_is_fresh(updated_at_ms: u64, now_ms: u64) -> bool {
    updated_at_ms != 0
        && now_ms
            .checked_sub(updated_at_ms)
            .is_some_and(|elapsed| elapsed < RESUME_WINDOW_MS)
}

pub fn reached_end(position: SavedPosition) -> bool {
    position.duration_ms > 0
        && (position.position_ms.saturating_mul(100)
            >= position.duration_ms.saturating_mul(RESUME_DONE_PERCENT)
            || position.duration_ms.saturating_sub(position.position_ms) <= 3_000)
}

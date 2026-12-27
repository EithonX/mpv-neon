pub mod acoustics;
pub mod actions;
pub mod cache;
pub mod child_env;
pub mod config;
pub mod governor;
pub mod history;
pub mod manifest;
pub mod moments;
pub mod quality;
pub mod shader_assets;
pub mod skip;
pub mod subs;
pub mod title;

pub fn nonneg_u64(value: f64) -> u64 {
    if value.is_nan() || value <= 0.0 {
        0
    } else if value >= 18_446_744_073_709_551_616.0 {
        u64::MAX
    } else {
        value as u64
    }
}

pub fn nonneg_i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

pub fn nonneg_i64_to_u32(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(if value < 0 { 0 } else { u32::MAX })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonneg_casts_saturate_explicitly() {
        assert_eq!(nonneg_u64(f64::NAN), 0);
        assert_eq!(nonneg_u64(f64::INFINITY), u64::MAX);
        assert_eq!(nonneg_u64(f64::NEG_INFINITY), 0);
        assert_eq!(nonneg_u64(-1.5), 0);
        assert_eq!(nonneg_u64(0.0), 0);
        assert_eq!(nonneg_u64(42.9), 42);
        assert_eq!(nonneg_u64(1e30), u64::MAX);
        assert_eq!(nonneg_i64_to_u64(-1), 0);
        assert_eq!(nonneg_i64_to_u64(7), 7);
        assert_eq!(nonneg_i64_to_u32(-1), 0);
        assert_eq!(nonneg_i64_to_u32(i64::MAX), u32::MAX);
    }
}
pub mod workload;

use serde::{Deserialize, Serialize};

const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamCeilings {
    pub max_forward_mib: u64,
    pub max_back_mib: u64,
    pub disk_threshold_mib: u64,
    pub max_disk_mib: u64,
}

#[derive(Debug, Clone)]
pub struct CacheInput {
    pub enabled: bool,
    pub network_only: bool,
    pub is_network: bool,
    pub is_image: bool,
    pub is_audio_only: bool,
    pub duration_secs: f64,
    pub file_size_bytes: u64,
    pub system_ram_mib: u64,
    pub ram_override_mib: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheDecision {
    pub active: bool,
    pub forward_mib: u64,
    pub back_mib: u64,
    pub cache_secs: u64,
    pub use_disk: bool,
    pub bitrate_mbps: f64,
}

pub fn ram_ceilings(effective_ram_mib: u64) -> RamCeilings {
    if effective_ram_mib <= 8 * 1024 {
        RamCeilings {
            max_forward_mib: 160,
            max_back_mib: 80,
            disk_threshold_mib: 128,
            max_disk_mib: 768,
        }
    } else if effective_ram_mib <= 16 * 1024 {
        RamCeilings {
            max_forward_mib: 320,
            max_back_mib: 160,
            disk_threshold_mib: 256,
            max_disk_mib: 1024,
        }
    } else {
        RamCeilings {
            max_forward_mib: 512,
            max_back_mib: 256,
            disk_threshold_mib: 384,
            max_disk_mib: 1536,
        }
    }
}

pub fn target_seconds_for_mbps(mbps: f64) -> f64 {
    if mbps <= 2.0 {
        180.0
    } else if mbps <= 10.0 {
        150.0
    } else if mbps <= 30.0 {
        120.0
    } else if mbps <= 80.0 {
        90.0
    } else {
        60.0
    }
}

pub fn compute_cache(input: &CacheInput) -> CacheDecision {
    if !input.enabled || input.is_image || (input.network_only && !input.is_network) {
        return CacheDecision {
            active: false,
            forward_mib: 0,
            back_mib: 0,
            cache_secs: 0,
            use_disk: false,
            bitrate_mbps: 0.0,
        };
    }

    if input.is_audio_only {
        return CacheDecision {
            active: true,
            forward_mib: 32,
            back_mib: 16,
            cache_secs: 180,
            use_disk: false,
            bitrate_mbps: 0.0,
        };
    }

    let effective_ram = if input.ram_override_mib > 0 {
        input.ram_override_mib
    } else {
        input.system_ram_mib.max(4096)
    };
    let ceilings = ram_ceilings(effective_ram);

    let bytes_per_sec = input.file_size_bytes as f64 / input.duration_secs;
    if !input.duration_secs.is_finite()
        || input.duration_secs <= 0.0
        || input.file_size_bytes == 0
        || !bytes_per_sec.is_finite()
    {
        return CacheDecision {
            active: true,
            forward_mib: 128.min(ceilings.max_forward_mib),
            back_mib: 32.min(ceilings.max_back_mib),
            cache_secs: 60,
            use_disk: false,
            bitrate_mbps: 0.0,
        };
    }

    let mbps = bytes_per_sec / 125_000.0;
    let mut target_secs = target_seconds_for_mbps(mbps);
    if input.duration_secs < 120.0 {
        target_secs = target_secs.min((input.duration_secs * 0.5).max(10.0));
    }

    // Keep cache strictly RAM-bounded because mpv's cache-on-disk file is append-only
    // and not size-capped by demuxer-max-bytes.
    let ideal_forward_mib = ((bytes_per_sec * target_secs) / MIB as f64).ceil() as u64;
    let use_disk = false;
    let forward_mib = ideal_forward_mib.clamp(32, ceilings.max_forward_mib);
    let back_mib = (forward_mib / 3).clamp(16, ceilings.max_back_mib);

    CacheDecision {
        active: true,
        forward_mib,
        back_mib,
        cache_secs: target_secs.round() as u64,
        use_disk,
        bitrate_mbps: (mbps * 100.0).round() / 100.0,
    }
}

/// Mid-playback re-adjustment only grows cache if observed rate exceeds initial by >20%.
pub fn readjust_upward(
    current: &CacheDecision,
    observed_bytes_per_sec: f64,
    system_ram_mib: u64,
    ram_override_mib: u64,
) -> Option<CacheDecision> {
    if !current.active || !observed_bytes_per_sec.is_finite() || observed_bytes_per_sec <= 0.0 {
        return None;
    }
    let observed_mbps = observed_bytes_per_sec / 125_000.0;
    if !observed_mbps.is_finite() {
        return None;
    }
    if current.bitrate_mbps > 0.0 && observed_mbps <= current.bitrate_mbps * 1.2 {
        return None;
    }

    let effective_ram = if ram_override_mib > 0 {
        ram_override_mib
    } else {
        system_ram_mib.max(4096)
    };
    let ceilings = ram_ceilings(effective_ram);
    let target_secs = target_seconds_for_mbps(observed_mbps);
    let ideal_forward_mib = ((observed_bytes_per_sec * target_secs) / MIB as f64).ceil() as u64;

    let use_disk = false;
    let max_cap = ceilings.max_forward_mib;
    if current.forward_mib > max_cap || current.back_mib > ceilings.max_back_mib {
        return None;
    }
    let new_forward = ideal_forward_mib.clamp(current.forward_mib, max_cap);
    let new_back = (new_forward / 3).clamp(current.back_mib, ceilings.max_back_mib);

    if new_forward <= current.forward_mib
        && new_back <= current.back_mib
        && use_disk == current.use_disk
    {
        return None;
    }

    Some(CacheDecision {
        active: true,
        forward_mib: new_forward,
        back_mib: new_back,
        cache_secs: target_secs.round() as u64,
        use_disk,
        bitrate_mbps: (observed_mbps * 100.0).round() / 100.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_8gb_vs_16gb_vs_32gb_ceilings_and_disk_spillover() {
        let base = CacheInput {
            enabled: true,
            network_only: true,
            is_network: true,
            is_image: false,
            is_audio_only: false,
            duration_secs: 3600.0,
            file_size_bytes: 20 * 1024 * 1024 * 1024,
            system_ram_mib: 8 * 1024,
            ram_override_mib: 0,
        };

        let d8 = compute_cache(&base);
        assert!(d8.active);
        assert!(!d8.use_disk);
        assert!(d8.forward_mib <= 160);
        assert!(d8.back_mib <= 80);

        let d16 = compute_cache(&CacheInput {
            system_ram_mib: 16 * 1024,
            ..base.clone()
        });
        assert!(!d16.use_disk);
        assert!(d16.forward_mib <= 320);
        assert!(d16.back_mib <= 160);

        let d32 = compute_cache(&CacheInput {
            system_ram_mib: 32 * 1024,
            ..base
        });
        assert!(!d32.use_disk);
        assert!(d32.forward_mib <= 512);
        assert!(d32.back_mib <= 256);
    }

    #[test]
    fn readjust_only_grows_upward() {
        let initial = CacheDecision {
            active: true,
            forward_mib: 80,
            back_mib: 26,
            cache_secs: 150,
            use_disk: false,
            bitrate_mbps: 5.0,
        };

        // Lower or <= 1.2x rate must return None.
        assert!(readjust_upward(&initial, 500_000.0, 8192, 0).is_none());
        assert!(readjust_upward(&initial, 700_000.0, 8192, 0).is_none());

        // 25 Mbps (~3.125 MB/s) should grow up to the 8 GB RAM ceiling without disk spillover.
        let grown = readjust_upward(&initial, 3_125_000.0, 8192, 0).expect("must grow");
        assert!(grown.forward_mib > initial.forward_mib);
        assert!(grown.forward_mib <= 160);
        assert!(!grown.use_disk);
    }

    #[test]
    fn nonfinite_duration_defaults_to_unknown_rate() {
        let input = CacheInput {
            enabled: true,
            network_only: true,
            is_network: true,
            is_image: false,
            is_audio_only: false,
            duration_secs: f64::NAN,
            file_size_bytes: 100_000_000,
            system_ram_mib: 8192,
            ram_override_mib: 0,
        };
        let result = compute_cache(&input);
        assert!(result.bitrate_mbps.is_finite());
        assert_eq!(result.forward_mib, 128);
    }
}

use crate::config::AcousticsMode;

/// Returns the mpv `af` filter string for the requested acoustic profile, or None for Reference.
pub fn lavfi_filter(mode: AcousticsMode) -> Option<&'static str> {
    match mode {
        AcousticsMode::Reference => None,
        AcousticsMode::Night => {
            Some("lavfi=[acompressor=threshold=-20dB:ratio=3:attack=20:release=250:makeup=2]")
        }
        AcousticsMode::Headphones => Some("lavfi=[bs2b=profile=cmoy]"),
    }
}

pub fn label(mode: AcousticsMode) -> &'static str {
    match mode {
        AcousticsMode::Reference => "Reference",
        AcousticsMode::Night => "Night Cinema",
        AcousticsMode::Headphones => "Headphone Crossfeed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acoustics_modes_map_to_expected_filters() {
        assert!(lavfi_filter(AcousticsMode::Reference).is_none());
        assert!(
            lavfi_filter(AcousticsMode::Night)
                .expect("night filter")
                .contains("acompressor")
        );
        assert!(
            lavfi_filter(AcousticsMode::Headphones)
                .expect("headphones filter")
                .contains("bs2b")
        );
    }
}

//! Which edition of StagePilot this is.
//!
//! The direct download (Developer ID, in-app updater) is the default. The Mac App Store edition is the same code built with the
//! cargo feature `mas`: it runs inside the App Sandbox, is updated by the App Store, never sends code to another computer and
//! reaches ProPresenter's folder only through a folder the person chose. Nothing here changes what the direct edition does.

/// `true` in the Mac App Store edition (`--features mas`), `false` everywhere else.
pub const IS_MAS: bool = cfg!(feature = "mas");

/// The value of `distribution` in `GET /api/v1/health`: `Some("mas")` in the App Store edition and `None` in the direct edition,
/// which leaves the field out so its answer is byte-for-byte what it was.
pub const fn name() -> Option<&'static str> {
    if IS_MAS {
        Some("mas")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_follows_the_feature() {
        assert_eq!(IS_MAS, cfg!(feature = "mas"));
        assert_eq!(name().is_some(), IS_MAS);
        if IS_MAS {
            assert_eq!(name(), Some("mas"));
        }
    }
}

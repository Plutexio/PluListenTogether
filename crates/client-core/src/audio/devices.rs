//! Deciding when to move the sound to another output device.

use std::time::{Duration, Instant};

/// After a switch, no further decision is made for this long: two devices
/// that appear and disappear alternately must not make the sound ping-pong.
pub const SWITCH_HOLDOFF: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
pub enum DeviceChoice {
    /// Open this device; `None` is the system default.
    Open(Option<String>),
}

/// Whether a decision may be made now, given when the last switch happened.
pub fn should_act(last_switch: Option<Instant>, now: Instant) -> bool {
    last_switch.is_none_or(|t| now.saturating_duration_since(t) >= SWITCH_HOLDOFF)
}

/// Pure. `selected` is the user's choice (`None`: follow the system default),
/// `current` the device in use, `current_is_fallback` that we are on the
/// default only because `selected` was unavailable, `current_lost` that the
/// stream reported the device gone, `available` the devices listed now.
pub fn decide(
    selected: Option<&str>,
    current: &str,
    current_is_fallback: bool,
    current_lost: bool,
    available: &[String],
    default: Option<&str>,
) -> Option<DeviceChoice> {
    match selected {
        None => (current_lost || default.is_some_and(|d| d != current))
            .then_some(DeviceChoice::Open(None)),
        Some(s) => {
            let selected_available = available.iter().any(|a| a == s);
            if !current_is_fallback {
                (current_lost || !selected_available).then_some(DeviceChoice::Open(None))
            } else if selected_available {
                Some(DeviceChoice::Open(Some(s.to_owned())))
            } else {
                // Still away. Only the fallback itself going away or the
                // default moving on (we are on it) calls for action.
                (current_lost || default.is_some_and(|d| d != current))
                    .then_some(DeviceChoice::Open(None))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn v(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn follows_a_changed_default_when_nothing_is_selected() {
        let avail = v(&["Speakers", "Headphones"]);
        assert_eq!(
            decide(None, "Speakers", false, false, &avail, Some("Headphones")),
            Some(DeviceChoice::Open(None))
        );
        assert_eq!(
            decide(None, "Speakers", false, false, &avail, Some("Speakers")),
            None
        );
    }

    #[test]
    fn reopens_default_when_the_current_device_is_lost() {
        let avail = v(&["Speakers"]);
        assert_eq!(
            decide(None, "Speakers", false, true, &avail, Some("Speakers")),
            Some(DeviceChoice::Open(None))
        );
    }

    #[test]
    fn selected_device_lost_falls_back_to_default() {
        let avail = v(&["Speakers"]);
        // Lost while still listed.
        assert_eq!(
            decide(
                Some("Headphones"),
                "Headphones",
                false,
                true,
                &avail,
                Some("Speakers")
            ),
            Some(DeviceChoice::Open(None))
        );
        // Not listed any more.
        assert_eq!(
            decide(
                Some("Headphones"),
                "Headphones",
                false,
                false,
                &avail,
                Some("Speakers")
            ),
            Some(DeviceChoice::Open(None))
        );
    }

    #[test]
    fn selected_device_in_use_and_available_is_left_alone() {
        let avail = v(&["Speakers", "Headphones"]);
        // Even when the system default is another device.
        assert_eq!(
            decide(
                Some("Headphones"),
                "Headphones",
                false,
                false,
                &avail,
                Some("Speakers")
            ),
            None
        );
    }

    #[test]
    fn returns_to_the_selected_device_when_it_is_back() {
        let avail = v(&["Speakers", "Headphones"]);
        assert_eq!(
            decide(
                Some("Headphones"),
                "Speakers",
                true,
                false,
                &avail,
                Some("Speakers")
            ),
            Some(DeviceChoice::Open(Some("Headphones".into())))
        );
    }

    #[test]
    fn stays_on_the_fallback_while_the_selected_device_is_away() {
        let avail = v(&["Speakers"]);
        assert_eq!(
            decide(
                Some("Headphones"),
                "Speakers",
                true,
                false,
                &avail,
                Some("Speakers")
            ),
            None
        );
        // The fallback itself disappears: take the new default.
        assert_eq!(
            decide(
                Some("Headphones"),
                "Speakers",
                true,
                true,
                &avail,
                Some("Speakers")
            ),
            Some(DeviceChoice::Open(None))
        );
    }

    #[test]
    fn no_flapping_within_holdoff() {
        let t0 = Instant::now();
        assert!(should_act(None, t0));
        assert!(!should_act(Some(t0), t0 + Duration::from_secs(4)));
        assert!(should_act(Some(t0), t0 + Duration::from_secs(5)));
    }
}

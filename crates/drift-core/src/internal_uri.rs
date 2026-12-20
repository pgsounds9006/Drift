//! Stable names only. Resolving a name neither opens a window nor reads user data.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalUri {
    Settings,
    Appearance,
    Tabs,
    Shortcuts,
    History,
    About,
}

impl InternalUri {
    pub const ALL: [Self; 6] = [
        Self::Settings,
        Self::Appearance,
        Self::Tabs,
        Self::Shortcuts,
        Self::History,
        Self::About,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "drift://settings",
            Self::Appearance => "drift://settings/appearance",
            Self::Tabs => "drift://settings/tabs",
            Self::Shortcuts => "drift://settings/shortcuts",
            Self::History => "drift://history",
            Self::About => "drift://about",
        }
    }

    /// Reserve the whole scheme, even for unknown or malformed names.
    pub fn has_scheme(text: &str) -> bool {
        text.split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("drift"))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let uri = text.strip_suffix('/').unwrap_or(text);
        Self::ALL
            .into_iter()
            .find(|name| name.as_str().eq_ignore_ascii_case(uri))
    }
}

#[cfg(test)]
mod tests {
    use super::InternalUri;

    #[test]
    fn names_round_trip_and_unknown_drift_addresses_stay_reserved() {
        for name in InternalUri::ALL {
            assert!(InternalUri::has_scheme(name.as_str()));
            assert_eq!(InternalUri::parse(name.as_str()), Some(name));
        }
        for text in [
            "DRIFT:",
            "drift://settings/../about",
            "drift://history?tab=1",
            "drift://about#details",
        ] {
            assert!(InternalUri::has_scheme(text));
            assert_eq!(InternalUri::parse(text), None);
        }
        assert!(!InternalUri::has_scheme(r"C:\work\drift"));
    }
}

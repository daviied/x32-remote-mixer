//! Exclude list: path patterns. `*` matches one path segment, `**` (last) matches the rest.

/// Default list: input routing, channel sources, card/USB configuration, remote headamp
/// gains, and console-local status (screens, selection, solo, show data, preferences).
pub const DEFAULT: &[&str] = &[
    "/ch/*/config/source",
    "/auxin/*/config/source",
    "/headamp/**",
    "/config/routing/**",
    "/config/userrout/**",
    "/outputs/**",
    "/-prefs/**",
    "/-usb/**",
    "/-stat/**",
    "/-show/**",
    "/-action/**",
];

#[derive(Clone, Debug, Default)]
pub struct Exclude {
    pats: Vec<Vec<String>>,
}

impl Exclude {
    pub fn new<S: AsRef<str>>(pats: &[S]) -> Self {
        Self {
            pats: pats
                .iter()
                .map(|p| {
                    p.as_ref()
                        .trim()
                        .trim_start_matches('/')
                        .split('/')
                        .map(str::to_string)
                        .collect()
                })
                .collect(),
        }
    }

    pub fn default_list() -> Self {
        Self::new(DEFAULT)
    }

    pub fn matches(&self, path: &str) -> bool {
        let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        self.pats.iter().any(|p| {
            for (i, ps) in p.iter().enumerate() {
                if ps == "**" {
                    return true;
                }
                match segs.get(i) {
                    Some(s) if ps == "*" || ps == s => {}
                    _ => return false,
                }
            }
            p.len() == segs.len()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let e = Exclude::default_list();
        assert!(e.matches("/ch/07/config/source"));
        assert!(!e.matches("/ch/07/config/name"));
        assert!(e.matches("/headamp/012/gain"));
        assert!(e.matches("/-stat/solosw/01"));
        assert!(!e.matches("/ch/07/mix/fader"));
        let e = Exclude::new(&["/bus/*/mix/fader"]);
        assert!(e.matches("/bus/03/mix/fader"));
        assert!(!e.matches("/bus/03/mix/on"));
    }
}

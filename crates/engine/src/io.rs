//! I/O profiles and the output routing map.

use serde::{Deserialize, Serialize};

use crate::BUSES;

/// Dante I/O size of the site engine. Each profile adds a dedicated stereo solo output pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum IoProfile {
    /// 32 channels + 8 aux in, 16 bus outputs + 2 solo.
    #[default]
    #[serde(rename = "40x16")]
    In40Out16,
    #[serde(rename = "32x8")]
    In32Out8,
    #[serde(rename = "32x2")]
    In32Out2,
}

impl IoProfile {
    pub fn inputs(self) -> usize {
        match self {
            Self::In40Out16 => 40,
            Self::In32Out8 | Self::In32Out2 => 32,
        }
    }

    /// Routable outputs, without the solo pair.
    pub fn bus_outputs(self) -> usize {
        match self {
            Self::In40Out16 => 16,
            Self::In32Out8 => 8,
            Self::In32Out2 => 2,
        }
    }

    /// All Dante outputs: routable outputs + dedicated solo L/R.
    pub fn outputs(self) -> usize {
        self.bus_outputs() + 2
    }

    /// Default routing: main L/R on 1-2, then mono, then buses 1.., solo L/R on the last pair.
    pub fn default_routing(self) -> Vec<Source> {
        let n = self.bus_outputs();
        let mut r = Vec::with_capacity(n + 2);
        r.push(Source::MainL);
        r.push(Source::MainR);
        if n > 2 {
            r.push(Source::Mono);
        }
        let mut bus = 1;
        while r.len() < n && bus as usize <= BUSES {
            r.push(Source::Bus(bus));
            bus += 1;
        }
        r.push(Source::SoloL);
        r.push(Source::SoloR);
        r
    }
}

/// What feeds one Dante output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Off,
    /// Direct input, 1-based.
    Input(u8),
    /// Mix bus, 1-based.
    Bus(u8),
    /// Matrix, 1-based.
    Mtx(u8),
    MainL,
    MainR,
    Mono,
    SoloL,
    SoloR,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_add_solo_pair() {
        assert_eq!(IoProfile::In40Out16.outputs(), 18);
        assert_eq!(IoProfile::In32Out8.outputs(), 10);
        assert_eq!(IoProfile::In32Out2.outputs(), 4);
    }

    #[test]
    fn default_routing_ends_with_solo() {
        for p in [
            IoProfile::In40Out16,
            IoProfile::In32Out8,
            IoProfile::In32Out2,
        ] {
            let r = p.default_routing();
            assert_eq!(r.len(), p.outputs());
            assert_eq!(&r[..2], &[Source::MainL, Source::MainR]);
            assert_eq!(&r[r.len() - 2..], &[Source::SoloL, Source::SoloR]);
        }
        let r = IoProfile::In40Out16.default_routing();
        assert_eq!(r[2], Source::Mono);
        assert_eq!(r[15], Source::Bus(13));
    }

    #[test]
    fn serde_names() {
        #[derive(Serialize, Deserialize)]
        struct T {
            p: IoProfile,
            s: Vec<Source>,
        }
        let t: T =
            toml::from_str("p = \"32x8\"\ns = [\"main_l\", { bus = 3 }, \"solo_r\"]").unwrap();
        assert_eq!(t.p, IoProfile::In32Out8);
        assert_eq!(t.s, vec![Source::MainL, Source::Bus(3), Source::SoloR]);
    }
}

use std::{fmt, num::ParseIntError, str::FromStr};

use jiff::Timestamp;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, Visitor},
};

const EPOCH: u64 = 1_420_070_400_000;
const SHIFT: u32 = 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u64);

impl Id {
    pub const MAX: Self = Self(i64::MAX.unsigned_abs());

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn millis(self) -> u64 {
        (self.0 >> SHIFT) + EPOCH
    }

    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        if millis >= Self::MAX.millis() {
            return Self::MAX;
        }
        Self(millis.saturating_sub(EPOCH) << SHIFT)
    }

    #[must_use]
    pub fn time(self) -> Timestamp {
        i64::try_from(self.millis())
            .ok()
            .and_then(|millis| Timestamp::from_millisecond(millis).ok())
            .unwrap_or(Timestamp::MAX)
    }

    #[must_use]
    pub fn from_time(time: Timestamp) -> Self {
        Self::from_millis(u64::try_from(time.as_millisecond()).unwrap_or(0))
    }

    #[must_use]
    pub const fn previous(self) -> Self {
        Self(self.0.saturating_sub(1))
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Id {
    type Err = ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit;

        impl Visitor<'_> for Visit {
            type Value = Id;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a snowflake")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Id, E> {
                v.parse().map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Id, E> {
                Ok(Id(v))
            }
        }

        deserializer.deserialize_any(Visit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: u64 = 175_928_847_299_117_063;
    const MILLIS: u64 = 1_462_015_105_796;

    #[test]
    fn millis() {
        assert_eq!(Id::new(RAW).millis(), MILLIS);
    }

    #[test]
    fn bounds() {
        let floor = Id::from_millis(MILLIS);
        let ceiling = Id::from_millis(MILLIS + 1);
        assert_eq!(floor.millis(), MILLIS);
        assert!(floor <= Id::new(RAW));
        assert!(Id::new(RAW) < ceiling);
    }

    #[test]
    fn limits() {
        assert_eq!(Id::from_millis(0), Id::new(0));
        assert_eq!(Id::from_millis(u64::MAX), Id::MAX);
        assert_eq!(Id::new(0).previous(), Id::new(0));
        assert_eq!(Id::MAX.previous().get() + 1, Id::MAX.get());
    }

    #[test]
    fn times() {
        let time = Id::new(RAW).time();
        assert_eq!(time.to_string(), "2016-04-30T11:18:25.796Z");
        assert_eq!(Id::from_time(time).millis(), MILLIS);
        assert_eq!(Id::from_time(Timestamp::UNIX_EPOCH), Id::new(0));
        assert_eq!(Id::from_time(Timestamp::MIN), Id::new(0));
        assert_eq!(Id::from_time(Timestamp::MAX), Id::MAX);
    }

    #[test]
    fn text() {
        let id: Id = "175928847299117063".parse().unwrap();
        assert_eq!(id, Id::new(RAW));
        assert_eq!(id.to_string(), "175928847299117063");
        assert!("-1".parse::<Id>().is_err());
    }

    #[test]
    fn json() {
        let id: Id = serde_json::from_str("\"175928847299117063\"").unwrap();
        assert_eq!(id, Id::new(RAW));
        assert_eq!(
            serde_json::from_str::<Id>("175928847299117063").unwrap(),
            id
        );
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            "\"175928847299117063\""
        );
    }
}

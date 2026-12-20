use anyhow::{Result, ensure};
use jiff::{civil::Date, tz::TimeZone};
use pdce_core::Id;
use serde::Deserialize;

#[derive(Default, Deserialize)]
pub(super) struct Dates {
    pub from: Option<String>,
    pub through: Option<String>,
    pub utc: bool,
}

impl Dates {
    pub fn zone(&self) -> TimeZone {
        if self.utc {
            TimeZone::UTC
        } else {
            TimeZone::system()
        }
    }

    pub fn range(&self) -> Result<(Id, Option<Id>)> {
        self.in_zone(&self.zone())
    }

    fn in_zone(&self, zone: &TimeZone) -> Result<(Id, Option<Id>)> {
        let start = self.from.as_deref().map(str::parse::<Date>).transpose()?;
        let end = self
            .through
            .as_deref()
            .map(str::parse::<Date>)
            .transpose()?;
        if let (Some(start), Some(end)) = (start, end) {
            ensure!(
                start <= end,
                "The start date must be on or before the end date."
            );
        }
        let midnight = |day: Date| -> Result<Id> {
            let time = day.to_zoned_datetime(zone.clone())?.timestamp();
            let millis = u64::try_from(time.as_millisecond()).unwrap_or(0);
            Ok(if millis >= Id::MAX.millis() {
                Id::MAX
            } else {
                Id::from_millis(millis)
            })
        };
        let after = start
            .map(midnight)
            .transpose()?
            .map_or(Id::new(0), |id| Id::new(id.get().saturating_sub(1)));
        let before = end.map(|day| midnight(day.tomorrow()?)).transpose()?;
        Ok((after, before))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusive_days() {
        let mut dates = Dates {
            from: Some("2024-03-10".to_owned()),
            through: Some("2024-03-10".to_owned()),
            utc: true,
        };
        let (after, before) = dates.range().unwrap();
        let start = Id::new(after.get() + 1);
        assert_eq!(start.millis(), 1_710_028_800_000);
        assert_eq!(before.unwrap().millis() - start.millis(), 86_400_000);
        let zone = TimeZone::get("America/Chicago").unwrap();
        let (after, before) = dates.in_zone(&zone).unwrap();
        assert_eq!(
            before.unwrap().millis() - Id::new(after.get() + 1).millis(),
            23 * 3_600_000
        );
        dates.from = Some("2024-03-11".to_owned());
        assert!(dates.range().is_err());
        dates.through = None;
        assert!(dates.range().unwrap().1.is_none());
        dates.from = None;
        assert_eq!(dates.range().unwrap(), (Id::new(0), None));
    }
}

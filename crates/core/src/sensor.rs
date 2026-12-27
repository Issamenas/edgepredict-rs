//! Raw DS18B20-style readings and the checks that decide whether to believe them.

/// Seconds since the Unix epoch. `u32` lasts until 2106 and keeps records small.
pub type Timestamp = u32;

/// A temperature in the DS18B20's native unit, 1/16 °C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RawTemp(pub i16);

impl RawTemp {
    /// The value a DS18B20 reports after a reset, before its first conversion.
    pub const POWER_ON_RESET: Self = Self(85 * 16);
    /// Lowest temperature in the sensor's range.
    pub const MIN: Self = Self(-55 * 16);
    /// Highest temperature in the sensor's range.
    pub const MAX: Self = Self(125 * 16);

    /// Rounds to the nearest 1/16 °C. Returns `None` for NaN or values that do not fit.
    pub fn from_celsius(celsius: f64) -> Option<Self> {
        let raw = libm::round(celsius * 16.0);
        (raw >= f64::from(i16::MIN) && raw <= f64::from(i16::MAX)).then_some(Self(raw as i16))
    }

    /// The temperature in °C.
    pub fn celsius(self) -> f64 {
        f64::from(self.0) / 16.0
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for RawTemp {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Multiples of 1/16 are exact in binary, so °C on the wire loses nothing.
        serializer.serialize_f64(self.celsius())
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for RawTemp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let celsius = f64::deserialize(deserializer)?;
        Self::from_celsius(celsius)
            .ok_or_else(|| serde::de::Error::custom("temperature out of range"))
    }
}

/// One reading of every sensor. `None` means that the sensor did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RawSample {
    /// When the sample was taken.
    pub at: Timestamp,
    /// Air inside the fridge. Reacts within minutes.
    pub air: Option<RawTemp>,
    /// Sensor inside a small bottle of water, which follows the food rather than the air.
    pub probe: Option<RawTemp>,
    /// Room next to the fridge.
    pub room: Option<RawTemp>,
    /// Whether mains power is present. The device itself runs on a battery.
    pub mains: bool,
}

/// Why a reading was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum SensorFault {
    /// No answer on the bus.
    Missing,
    /// Exactly 85 °C: the sensor restarted and has not measured anything yet.
    PowerOnReset,
    /// Outside the range that the sensor can measure.
    OutOfRange,
    /// The same value for hours, which a working sensor's noise makes implausible.
    Stuck,
}

/// Validates one channel and bridges short gaps with the last good value.
#[derive(Debug, Clone, Default)]
pub struct Channel {
    last_good: Option<(Timestamp, RawTemp)>,
    unchanged_since: Option<(Timestamp, RawTemp)>,
}

impl Channel {
    /// How long the last good value may stand in for a missing one.
    pub const HOLD_SECONDS: u32 = 5 * 60;
    /// How long an unchanged value is believed.
    pub const STUCK_SECONDS: u32 = 6 * 3600;

    /// Returns the temperature to use now, or why there is none.
    pub fn accept(&mut self, at: Timestamp, raw: Option<RawTemp>) -> Result<f64, SensorFault> {
        match self.check(at, raw) {
            Ok(value) => {
                self.last_good = Some((at, value));
                Ok(value.celsius())
            }
            Err(SensorFault::Stuck) => Err(SensorFault::Stuck),
            Err(fault) => match self.last_good {
                Some((then, value)) if at.saturating_sub(then) <= Self::HOLD_SECONDS => {
                    Ok(value.celsius())
                }
                _ => Err(fault),
            },
        }
    }

    fn check(&mut self, at: Timestamp, raw: Option<RawTemp>) -> Result<RawTemp, SensorFault> {
        let value = raw.ok_or(SensorFault::Missing)?;
        if value == RawTemp::POWER_ON_RESET {
            return Err(SensorFault::PowerOnReset);
        }
        if !(RawTemp::MIN..=RawTemp::MAX).contains(&value) {
            return Err(SensorFault::OutOfRange);
        }
        match self.unchanged_since {
            Some((since, same)) if same == value => {
                if at.saturating_sub(since) > Self::STUCK_SECONDS {
                    return Err(SensorFault::Stuck);
                }
            }
            _ => self.unchanged_since = Some((at, value)),
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(celsius: f64) -> Option<RawTemp> {
        RawTemp::from_celsius(celsius)
    }

    #[test]
    fn reset_value_is_never_reported_as_a_temperature() {
        let mut channel = Channel::default();
        assert_eq!(channel.accept(0, temp(85.0)), Err(SensorFault::PowerOnReset));
        assert_eq!(channel.accept(30, temp(4.0)), Ok(4.0));
        assert_eq!(channel.accept(60, temp(85.0)), Ok(4.0), "bridged by the last good value");
    }

    #[test]
    fn gaps_are_bridged_only_briefly() {
        let mut channel = Channel::default();
        assert_eq!(channel.accept(0, temp(4.0)), Ok(4.0));
        assert_eq!(channel.accept(Channel::HOLD_SECONDS, None), Ok(4.0));
        assert_eq!(channel.accept(Channel::HOLD_SECONDS + 1, None), Err(SensorFault::Missing));
    }

    #[test]
    fn a_frozen_value_is_eventually_a_fault_and_recovers() {
        let mut channel = Channel::default();
        channel.accept(0, temp(4.0)).unwrap();
        let late = Channel::STUCK_SECONDS + 1;
        assert_eq!(channel.accept(late, temp(4.0)), Err(SensorFault::Stuck));
        assert_eq!(channel.accept(late + 30, temp(4.0625)), Ok(4.0625));
    }

    #[test]
    fn conversion_rejects_what_it_cannot_represent() {
        assert_eq!(RawTemp::from_celsius(f64::NAN), None);
        assert_eq!(RawTemp::from_celsius(1e9), None);
        assert_eq!(temp(-0.5).unwrap().0, -8);
    }
}

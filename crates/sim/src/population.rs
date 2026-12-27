use crate::fridge::FridgeSpec;
use crate::rng::Rng;

/// Room and staff around a fridge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shop {
    /// Mean room temperature, °C.
    pub room_mean: f64,
    /// Half of the day–night difference, °C.
    pub room_swing: f64,
    /// Rise of the room temperature in a long outage, when air conditioning stops, °C.
    pub outage_room_rise: f64,
    /// Door openings per hour while the shop is open.
    pub door_rate: f64,
    /// Median duration of an opening, seconds.
    pub door_seconds: f64,
    /// Share of the usual openings that still happen during an outage.
    pub outage_door_share: f64,
    /// Extra air exchange during an outage, W/K. Not zero if the door is left ajar.
    pub outage_leak: f64,
}

/// A family of fridges and shops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Population {
    /// Solid-door fridges in shops at 20–32 °C.
    Standard,
    /// The same fridges in rooms at 34–42 °C.
    Heatwave,
    /// The same fridges, but staff keep opening the door as usual during an outage.
    BusyOutage,
    /// Glass-door display fridges: poor insulation and little thermal mass.
    GlassDoor,
    /// Small under-counter fridges. Never used for training.
    UnderCounter,
    /// Standard fridges whose door is left ajar when the power fails. Never used for training.
    DoorAjar,
}

impl Population {
    /// Families that training and calibration draw from.
    pub const TRAINED: [Self; 4] =
        [Self::Standard, Self::Heatwave, Self::BusyOutage, Self::GlassDoor];
    /// Families that only appear in tests, to show what happens outside the training data.
    pub const UNSEEN: [Self; 2] = [Self::UnderCounter, Self::DoorAjar];

    /// Name for reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "Standard fridge",
            Self::Heatwave => "Heatwave, 34–42 °C room",
            Self::BusyOutage => "Door used as usual during the outage",
            Self::GlassDoor => "Glass-door display fridge",
            Self::UnderCounter => "Under-counter fridge",
            Self::DoorAjar => "Door left ajar during the outage",
        }
    }
}

/// Draws a random fridge and shop.
///
/// The ranges are engineering estimates for upright commercial fridges of 300–600 litres. They
/// were not fitted to measurements.
pub fn sample_setup(population: Population, rng: &mut Rng) -> (FridgeSpec, Shop) {
    let mut spec = FridgeSpec {
        air_capacity: rng.log_range(9e3, 22e3),
        wall_capacity: rng.log_range(15e3, 45e3),
        food_capacity: rng.log_range(40e3, 260e3),
        probe_capacity: rng.log_range(300.0, 800.0),
        insulation: rng.log_range(1.0, 2.6),
        seal: rng.log_range(0.15, 0.6),
        open_door: rng.range(20.0, 50.0),
        air_wall: rng.log_range(8.0, 20.0),
        air_food: rng.log_range(8.0, 24.0),
        air_probe: rng.log_range(0.15, 0.4),
        still_air: rng.range(0.4, 0.8),
        cooling_power: rng.log_range(220.0, 420.0),
        heat_penalty: rng.range(0.008, 0.018),
        setpoint: rng.range(2.5, 4.5),
        half_band: rng.range(1.0, 2.0),
    };
    let mut shop = Shop {
        room_mean: rng.range(20.0, 32.0),
        room_swing: rng.range(1.0, 4.0),
        outage_room_rise: rng.range(0.0, 4.0),
        door_rate: rng.log_range(3.0, 15.0),
        door_seconds: rng.log_range(6.0, 15.0),
        outage_door_share: rng.range(0.0, 0.25),
        outage_leak: 0.0,
    };
    match population {
        Population::Standard => {}
        Population::Heatwave => shop.room_mean = rng.range(34.0, 42.0),
        Population::BusyOutage => shop.outage_door_share = 1.0,
        Population::GlassDoor => {
            spec.insulation *= 2.2;
            spec.food_capacity *= 0.5;
            spec.cooling_power *= 1.8;
        }
        Population::UnderCounter => {
            for value in [
                &mut spec.air_capacity,
                &mut spec.wall_capacity,
                &mut spec.food_capacity,
                &mut spec.air_wall,
                &mut spec.air_food,
                &mut spec.cooling_power,
            ] {
                *value *= 0.35;
            }
            spec.insulation *= 0.5;
            spec.seal *= 0.5;
        }
        Population::DoorAjar => shop.outage_leak = rng.range(1.0, 3.0),
    }
    (spec, shop)
}

/// Physical properties of a fridge. Heat capacities in J/K, conductances in W/K.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FridgeSpec {
    /// Air and light shelves.
    pub air_capacity: f64,
    /// Inner walls.
    pub wall_capacity: f64,
    /// Food and drinks.
    pub food_capacity: f64,
    /// Water bottle around the food probe.
    pub probe_capacity: f64,
    /// Walls to room, through the insulation.
    pub insulation: f64,
    /// Air to room, through the door seal.
    pub seal: f64,
    /// Air to room while the door is open.
    pub open_door: f64,
    /// Air to walls with the fan running.
    pub air_wall: f64,
    /// Air to food with the fan running.
    pub air_food: f64,
    /// Air to probe bottle with the fan running.
    pub air_probe: f64,
    /// Remaining share of the three air conductances when the fan is off.
    pub still_air: f64,
    /// Cooling power at a room temperature of 25 °C, W.
    pub cooling_power: f64,
    /// Relative loss of cooling power per °C of room temperature above 25 °C.
    pub heat_penalty: f64,
    /// Middle of the thermostat band, °C.
    pub setpoint: f64,
    /// Half of the thermostat band, °C.
    pub half_band: f64,
}

/// What acts on the fridge during one time step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    /// Room temperature, °C.
    pub room: f64,
    /// Whether mains power is present.
    pub mains: bool,
    /// Whether the door is open.
    pub door_open: bool,
    /// Remaining share of the cooling power, 0 to 1.
    pub cooling_health: f64,
    /// Extra conductance of a damaged seal, W/K.
    pub seal_damage: f64,
}

/// Four heat stores, a thermostat and a compressor.
#[derive(Debug, Clone)]
pub struct Fridge {
    /// Physical properties.
    pub spec: FridgeSpec,
    /// Air temperature, °C.
    pub air: f64,
    /// Inner wall temperature, °C.
    pub wall: f64,
    /// Food temperature, °C.
    pub food: f64,
    /// Temperature inside the probe bottle, °C.
    pub probe: f64,
    /// Whether the compressor is running.
    pub compressor: bool,
    rest_seconds: f64,
}

impl Fridge {
    /// Compressors must rest before restarting, seconds.
    const MIN_REST: f64 = 180.0;

    /// Creates a fridge in roughly steady operation.
    pub fn new(spec: FridgeSpec) -> Self {
        let t = spec.setpoint;
        Self {
            spec,
            air: t,
            wall: t + 0.5,
            food: t + 0.3,
            probe: t + 0.3,
            compressor: false,
            rest_seconds: 0.0,
        }
    }

    /// Advances by `dt` seconds with explicit Euler. `dt` must stay well below the fastest time
    /// constant, which is about a minute with the door open.
    pub fn step(&mut self, dt: f64, inputs: &Inputs) {
        let spec = &self.spec;
        if self.compressor {
            if !inputs.mains || self.air <= spec.setpoint - spec.half_band {
                self.compressor = false;
                self.rest_seconds = 0.0;
            }
        } else {
            self.rest_seconds += dt;
            self.compressor = inputs.mains
                && self.rest_seconds >= Self::MIN_REST
                && self.air >= spec.setpoint + spec.half_band;
        }

        let cooling = if self.compressor {
            let hot_room = 1.0 - spec.heat_penalty * (inputs.room - 25.0);
            spec.cooling_power * hot_room.clamp(0.2, 1.2) * inputs.cooling_health
        } else {
            0.0
        };
        let fan = if inputs.mains { 1.0 } else { spec.still_air };
        let door = if inputs.door_open { spec.open_door } else { 0.0 };

        let to_wall = spec.air_wall * fan * (self.air - self.wall);
        let to_food = spec.air_food * fan * (self.air - self.food);
        let to_probe = spec.air_probe * fan * (self.air - self.probe);
        let leaks = (spec.seal + inputs.seal_damage + door) * (inputs.room - self.air);
        let through_wall = spec.insulation * (inputs.room - self.wall);

        self.air += dt * (leaks - cooling - to_wall - to_food - to_probe) / spec.air_capacity;
        self.wall += dt * (to_wall + through_wall) / spec.wall_capacity;
        self.food += dt * to_food / spec.food_capacity;
        self.probe += dt * to_probe / spec.probe_capacity;
    }

    /// Replaces the food load, mixing in new goods at `new_temperature` if it grows.
    pub fn restock(&mut self, food_capacity: f64, new_temperature: f64) {
        let added = (food_capacity - self.spec.food_capacity).max(0.0);
        self.food = (self.food * (food_capacity - added) + new_temperature * added) / food_capacity;
        self.spec.food_capacity = food_capacity;
    }
}

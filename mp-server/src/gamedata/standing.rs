//! Units that stand in a siding for a while: left there by a train that gets shorter, or waiting
//! for one that couples them. The traffic only knows this list (world/traffic/standing.rs).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{Composition, Timetable};
use crate::dates;
use crate::json::{arr, as_f64, as_i64, as_str, obj_get};

/// A unit of a day's plan. Times in minutes after midnight, also beyond 1440.
#[derive(Debug, Clone, PartialEq)]
pub struct StandingUnit {
    /// Lua wdays (Sunday = 1) it stands there on
    pub wdays: Vec<i64>,
    pub station: String,
    pub platform: String,
    pub from: f64,
    pub to: f64,
    /// a train leaves it there; else it appears
    pub left_by_train: bool,
    /// a train couples it; else it is gone at `to`
    pub waits_for_train: bool,
    /// what may appear: (composition, weight)
    pub compositions: Vec<(String, f64)>,
}

impl StandingUnit {
    /// The timetable its train has: parked at one stop, not for players.
    pub fn timetable(&self, from: f64, to: f64) -> Timetable {
        let parking = json!({
            "departureTime": to, "isServiceRun": true, "_isParking": true, "hidden": true,
            "stops": [{ "station": { "$station": self.station }, "platform": self.platform, "arrival": from, "departure": to, "openDoors": false }],
        });
        let mut timetable = Timetable::parse(-1, &parking, None);
        timetable.real = vec![0];
        timetable
    }
}

/// The list of the map mod UBahnSimBerlin_Gesamt (USB_U8Units.lua), the only one there is. A map
/// that writes its units in another way needs its own function like this one.
pub(super) fn standing_units(data: &Value, compositions: &HashMap<String, Composition>) -> Vec<StandingUnit> {
    const DAY_MASKS: [i64; 7] = [64, 32, 16, 8, 4, 2, 1]; // DayMask: Sunday ... Saturday
    const COMPOSITIONS: [&str; 2] = ["mods.UBahnSimBerlin_Gesamt.USB_F74E_1x", "mods.UBahnSimBerlin_Gesamt.USB_F76E_1x"]; // UNIT_COMPOSITIONS
    let known: Vec<(String, f64)> = COMPOSITIONS.iter().filter(|c| compositions.contains_key(**c)).map(|c| (c.to_string(), 1.0)).collect();
    let mut out = Vec::new();
    for day in arr(obj_get(data, "map").and_then(|m| obj_get(m, "u8Units"))) {
        let mask = as_i64(obj_get(day, "dayMask")).unwrap_or(0);
        let wdays: Vec<i64> = (1..=7).filter(|wday| mask & DAY_MASKS[*wday as usize - 1] != 0).collect();
        for unit in arr(obj_get(day, "units")) {
            let text = |key: &str| as_str(obj_get(unit, key));
            let (Some(station), Some(platform)) = (text("station"), obj_get(unit, "platform").map(super::timetable::value_text)) else { continue };
            let (Some(from), Some(to)) = (as_f64(obj_get(unit, "from")), as_f64(obj_get(unit, "to"))) else { continue };
            out.push(StandingUnit {
                wdays: wdays.clone(),
                station: station.to_string(),
                platform,
                from,
                to,
                left_by_train: text("origin") == Some("split"),
                waits_for_train: text("ending") == Some("couple"),
                compositions: known.clone(),
            });
        }
    }
    out
}

impl super::GameData {
    /// The units that stand somewhere on this day.
    pub fn standing_units_on(&self, unix_day: i64) -> impl Iterator<Item = &StandingUnit> {
        let wday = dates::lua_wday(unix_day);
        self.standing_units.iter().filter(move |u| u.wdays.contains(&wday))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_units_of_the_map_mod() {
        let units = json!([{ "station": "PB", "platform": 4, "from": 327.5, "to": 336, "origin": "spawn", "ending": "couple" },
            { "station": "HMS", "platform": "5", "from": 1330, "to": 1483.5, "origin": "split", "ending": "despawn" }, { "station": "HMS" }]);
        let data = json!({ "map": { "u8Units": [{ "dayMask": 60, "units": units }, { "dayMask": 65, "units": [] }] } });
        let name = "mods.UBahnSimBerlin_Gesamt.USB_F76E_1x";
        let known = HashMap::from([(name.to_string(), Composition::default())]);
        let list = standing_units(&data, &known);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].wdays.as_slice(), list[0].platform.as_str()), (&[2, 3, 4, 5][..], "4"));
        assert_eq!((list[0].left_by_train, list[0].waits_for_train, list[1].left_by_train, list[1].waits_for_train), (false, true, true, false));
        assert_eq!(list[0].compositions, [(name.to_string(), 1.0)]);
        assert!(standing_units(&json!({}), &known).is_empty());

        let parked = list[1].timetable(1330.0, 1483.5);
        assert!(parked.hidden && parked.is_parking && parked.is_service_run && !parked.real_stop(0).open_doors);
        assert_eq!((parked.real_arrival(0), parked.real_time(0), parked.real_stop(0).platform.as_deref()), (1330.0, 1483.5, Some("5")));
    }
}

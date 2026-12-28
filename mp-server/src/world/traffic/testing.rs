//! Traffic on the real maps, for the tests. These have `cfg_attr(no_map_data, ignore)`: CI has no
//! map files, and shows them as ignored.

use std::sync::Arc;

use super::Traffic;
use crate::gamedata::GameData;
use crate::mapdata::MapData;
use crate::world::clock::WorldClock;

pub(super) fn berlin(minute: f64) -> Option<Traffic> {
    city("Berlin", minute)
}

pub(super) fn city(name: &str, minute: f64) -> Option<Traffic> {
    changed_city(name, minute, |_, _| {})
}

/// The city with something its map does not have.
pub(super) fn changed_city(name: &str, minute: f64, change: impl FnOnce(&mut MapData, &mut GameData)) -> Option<Traffic> {
    assert!(!cfg!(no_map_data), "needs map data: mark the test with cfg_attr(no_map_data, ignore)");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
    let (map, data) = (crate::maps::find_export(name, &dir)?, crate::maps::find_data(name, &dir)?);
    let (mut map, mut data) = (MapData::load(&map).unwrap(), GameData::load(&data).unwrap());
    change(&mut map, &mut data);
    let off_map = data.mark_off_map(&map);
    let clock = WorldClock::new(crate::dates::parse_iso("2026-12-21").unwrap(), minute, 1.0);
    Some(Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off_map))
}

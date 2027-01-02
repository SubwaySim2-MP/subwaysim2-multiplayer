//! The settings of a map's timetables, stations and interlockings that the server knows: it follows
//! them, or they don't matter to where its trains run and what the signals show (what the trains
//! say and display, menus, the player's own duties). A new map or game update may bring others: the
//! server names those when it loads the map, else its trains would differ from the game's
//! and nobody would know why.
//!
//! A setting the game's code reads and the server does not follow is left out here on purpose, so
//! that a map that uses it is reported: stops with `unregisterTrip` or `aiHandover`.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::json::{arr, obj_get};

const TIMETABLE: &[&str] = &[
    "allowSpawning", "id", "departureTime", "lastStopIndex", "trainCompositions", "sharesStopList", "continueToFollowup", "runAIService", "hidden",
    "dayMask", "stops", "isServiceRun", "isPISTimetable", "isRegistered", "line", "sourceTimetable", "followupTimetable", "startsInDepot", "endsInDepot",
    "dlcName", "elaRouteIdOverride", "publicDestination", "publicLine", "uniqueId", "platformInfoOverride", "serviceNo", "datePrefix", "_timeOffset",
    "_densityPriority", "_lengthRegular", "_noShiftInfo", "_isParking", "_dataLayers", "_dataLayerLoadTime", "_dontSplitInClosure",
    // UBahnSimBerlin_Gesamt: which trains may run the trip; its compositions say that already
    "compositionGroup",
];

const STOP: &[&str] = &[
    "station", "platform", "altPlatform", "direction", "via", "arrival", "departure", "openDoors", "stopAtStation", "passBySpeed", "speedLimit",
    "turnAround", "fastTurnAround", "useFastTurnaround", "abortHere", "forceOnSight", "allowOnSight", "shuntingMode", "waitForDeparture",
    "waitForDepartureApproval", "routeSettingMaxETA", "routeSettingWaitTimer", "forceShowPIS", "pisData", "pisImportance", "platformTerminating",
    "platformAltStart", "postTerminationStops", "postTerminationTurnaround", "aiTakeover", "leaveCab", "cargoState", "login", "logout", "radioTrack",
    // UBahnSimBerlin_Gesamt: coupling and splitting (formation.rs)
    "coupleStanding", "couplingMaxLength", "uncoupleFrontUnits", "uncouplingMinLength",
];

const STOP_PIS: &[&str] = &["pisImportance", "customPlatformText", "customDestination", "customDestinationText", "excludeVia"];
const STOP_VIA: &[&str] = &["location", "forward"];

const STATION: &[&str] = &[
    "nameShort", "nameFull", "platforms", "detectorStation", "duplicateStations", "isDuplicate", "isHidden", "parentStation", "spawnPlatforms",
    "exitProbability", "pisData", "dlcName", "lastDetectionRun", "_nextDepartures",
];

const INTERLOCKING: &[&str] = &[
    "routes", "directionBlocks", "detours", "stopSpeedChecks", "aspectUpgrade", "interlockingType", "title", "description", "author", "modName",
    "contentName", "contentType",
];

const ROUTE: &[&str] = &[
    "name", "signal", "from", "via", "target", "aspect", "zs2", "approachDistance", "approachBlocks", "clearUntil", "freeUntil", "requireFree",
    "allowOccupied", "platformReservation", "departureSignalDelay", "excludeDestinations", "speedChecks",
];

const RESERVATION: &[&str] = &["station", "platform", "lookahead"];
const REQUIRE_FREE: &[&str] = &["from", "to"];
const DELAY: &[&str] = &["min", "max"];
const DIRECTION_BLOCK: &[&str] = &["name", "markers"];
const DETOUR: &[&str] = &["name", "signal", "via", "waitTime"];

const SYSTEM: &[&str] =
    &["profiles", "departureSignalDelay", "autoBlock", "title", "description", "author", "modName", "contentName", "contentType"];
const PROFILE: &[&str] = &["approachDistance", "approachBlocks", "routeSettingTime", "releaseTime"];
const AUTO_BLOCK: &[&str] = &["enabled", "overlapLength", "signals"];
const SIMPLE_INTERLOCKING: &[&str] = &["maxBlocksAhead"];

/// Settings that are not in the lists, with how often they are used.
#[derive(Default)]
struct Unknown(BTreeMap<(&'static str, String), usize>);

impl Unknown {
    fn check(&mut self, what: &'static str, known: &[&str], v: Option<&Value>) {
        for (key, value) in v.and_then(|v| v.as_object()).into_iter().flatten() {
            if !value.is_null() && !known.contains(&key.as_str()) {
                *self.0.entry((what, key.clone())).or_default() += 1;
            }
        }
    }

    fn each(&mut self, what: &'static str, known: &[&str], list: Option<&Value>) {
        arr(list).iter().for_each(|v| self.check(what, known, Some(v)));
    }
}

/// "unknown stop setting X, used 12 times" for all of the game data (gamedata.rs) that the server has
/// no rule for.
pub fn unknown_settings(data: &Value) -> Vec<String> {
    let mut found = Unknown::default();
    let values = |key: &str| obj_get(data, key).and_then(|v| v.as_object()).into_iter().flat_map(|m| m.values());
    let mut stops: Vec<&Value> = values("stopLists").flat_map(|list| arr(Some(list))).collect();
    for timetable in values("timetables") {
        found.check("timetable", TIMETABLE, Some(timetable));
        stops.extend(arr(obj_get(timetable, "stops")));
    }
    for stop in stops {
        found.check("stop", STOP, Some(stop));
        found.check("stop display (pisData)", STOP_PIS, obj_get(stop, "pisData"));
        found.each("stop via", STOP_VIA, obj_get(stop, "via"));
    }
    values("stations").for_each(|s| found.check("station", STATION, Some(s)));
    for interlocking in values("interlockings") {
        found.check("interlocking", INTERLOCKING, Some(interlocking));
        found.each("direction block", DIRECTION_BLOCK, obj_get(interlocking, "directionBlocks"));
        found.each("detour", DETOUR, obj_get(interlocking, "detours"));
        for route in arr(obj_get(interlocking, "routes")) {
            found.check("route", ROUTE, Some(route));
            found.check("platform reservation", RESERVATION, obj_get(route, "platformReservation"));
            found.check("departure signal delay", DELAY, obj_get(route, "departureSignalDelay"));
            found.each("required free section", REQUIRE_FREE, obj_get(route, "requireFree"));
        }
    }
    let system = obj_get(data, "interlockingSystem");
    found.check("interlocking system", SYSTEM, system);
    found.each("interlocking profile", PROFILE, system.and_then(|s| obj_get(s, "profiles")));
    found.check("self-block", AUTO_BLOCK, system.and_then(|s| obj_get(s, "autoBlock")));
    found.check("simple interlocking", SIMPLE_INTERLOCKING, obj_get(data, "map").and_then(|m| obj_get(m, "simpleInterlockingConfig")));
    found.0.into_iter().map(|((what, key), n)| format!("unknown {what} setting {key}, used {n} time{}", if n == 1 { "" } else { "s" })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_what_the_server_has_no_rule_for() {
        let stop = |more: &str| json!({ "station": { "$station": "A" }, "departure": 0, more: true });
        let data = json!({
            "stopLists": { "1": [stop("openDoors"), stop("stopsTwice")] },
            "timetables": { "1": { "line": "U1", "stops": { "$stops": 1 } }, "2": { "line": "U1", "stops": [stop("stopsTwice"), stop("aiHandover")] } },
            "stations": { "A": { "nameShort": "A", "platforms": {} } },
            "interlockings": { "Il": { "routes": [{ "signal": "S", "onlyAtNight": true, "requireFree": [{ "from": "a", "to": "b", "except": "c" }] }] } },
        });
        assert_eq!(
            unknown_settings(&data),
            [
                "unknown required free section setting except, used 1 time",
                "unknown route setting onlyAtNight, used 1 time",
                "unknown stop setting aiHandover, used 1 time",
                "unknown stop setting stopsTwice, used 2 times",
            ]
        );
    }

    /// The maps we have use nothing unknown.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn knows_the_settings_of_all_maps() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(path) = crate::maps::find_data(name, &dir) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let data = crate::gamedata::GameData::load(&path).unwrap();
            assert!(data.unknown_settings.is_empty(), "{name}: {:?}", data.unknown_settings);
        }
    }
}

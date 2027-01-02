//! Compositions, repaints, and the car types and numbers of a train.

use std::collections::{HashMap, HashSet};

use rand::rngs::StdRng;
use rand::Rng;

use super::train::Train;
use super::{Traffic, KMH};
use crate::gamedata::{Draw, Timetable};

/// One thing the game would draw by chance for a train; MP_Identity.lua hands it to the
/// game as "key=value".
#[derive(Debug, Clone, PartialEq)]
pub struct CarDraw {
    /// "pick", "unit" or "car:<pool>"
    pub key: String,
    pub value: String,
    /// numbers are unique within it; empty for a car type
    pool: String,
}

#[cfg(test)]
impl CarDraw {
    pub(super) fn new(key: &str, value: &str) -> CarDraw {
        CarDraw { key: key.into(), value: value.into(), pool: String::new() }
    }
}

/// Draws as the game does: a pool vehicle by weight among the types that have free numbers,
/// a number among the free ones (any if there are none). `used`: (pool, number) taken.
fn draw_list(draws: &[Draw], rng: &mut StdRng, used: &mut HashSet<(String, String)>, out: &mut Vec<CarDraw>) {
    for draw in draws {
        match draw {
            Draw::Pick(options) => {
                let has_free = |draws: &[Draw]| match draws.first() {
                    Some(Draw::Unit { pool, min, max, step, .. }) => {
                        let pool = format!("unit:{pool}");
                        (*min..=*max).step_by(*step as usize).any(|n| !used.contains(&(pool.clone(), n.to_string())))
                    }
                    _ => true,
                };
                let mut free: Vec<_> = options.iter().filter(|o| o.1 > 0.0 && has_free(&o.2)).collect();
                if free.is_empty() {
                    free = options.iter().filter(|o| o.1 > 0.0).collect();
                }
                let mut left = rng.gen::<f64>() * free.iter().map(|o| o.1).sum::<f64>();
                let mut chosen = free.last().copied();
                for option in free {
                    if left < option.1 {
                        chosen = Some(option);
                        break;
                    }
                    left -= option.1;
                }
                let Some((name, _, draws)) = chosen else { continue };
                out.push(CarDraw { key: "pick".into(), value: name.clone(), pool: String::new() });
                draw_list(draws, rng, used, out);
            }
            Draw::Unit { pool, min, max, step, draws } => {
                let numbers: Vec<String> = (*min..=*max).step_by(*step as usize).map(|n| n.to_string()).collect();
                draw_number("unit".into(), format!("unit:{pool}"), &numbers, rng, used, out);
                draw_list(draws, rng, used, out);
            }
            Draw::Car { pool, numbers } => {
                let key = format!("car:{pool}");
                draw_number(key.clone(), key, numbers, rng, used, out);
            }
        }
    }
}

/// Are there free numbers for all these cars (ControlCenter.hasFreeVehicleNumbers)? A pool vehicle
/// needs one type that has some left besides the numbers the other cars take.
fn has_free_numbers(draws: &[Draw], used: &HashSet<(String, String)>) -> bool {
    type Range<'a> = (&'a str, i64, i64, i64);
    fn unit(draw: &Draw) -> Option<Range<'_>> {
        match draw {
            Draw::Unit { pool, min, max, step, .. } => Some((pool, *min, *max, *step)),
            _ => None,
        }
    }
    let free = |&(pool, min, max, step): &Range| {
        let pool = format!("unit:{pool}");
        (min..=max).step_by(step as usize).filter(|n| !used.contains(&(pool.clone(), n.to_string()))).count()
    };
    let mut needed: HashMap<Range, usize> = HashMap::new();
    for range in draws.iter().filter_map(unit) {
        *needed.entry(range).or_default() += 1;
    }
    if needed.iter().any(|(range, n)| free(range) < *n) {
        return false;
    }
    draws.iter().all(|draw| {
        let Draw::Pick(options) = draw else { return true };
        options.iter().filter(|o| o.1 > 0.0).any(|o| match o.2.first().and_then(unit) {
            None => true,
            Some(range) => {
                let n = needed.entry(range).or_default();
                let fits = free(&range) > *n;
                *n += fits as usize;
                fits
            }
        })
    })
}

fn draw_number(
    key: String,
    pool: String,
    numbers: &[String],
    rng: &mut StdRng,
    used: &mut HashSet<(String, String)>,
    out: &mut Vec<CarDraw>,
) {
    let mut free: Vec<&String> = numbers.iter().filter(|n| !used.contains(&(pool.clone(), n.to_string()))).collect();
    if free.is_empty() {
        free = numbers.iter().collect();
    }
    if free.is_empty() {
        return;
    }
    let value = free[rng.gen_range(0..free.len())].clone();
    used.insert((pool.clone(), value.clone()));
    out.push(CarDraw { key, value, pool });
}

impl Traffic {
    /// (length, top speed in m/s, s its doors take to close) of a composition.
    pub(super) fn composition_data(&self, composition: &str, base: &str) -> (f64, f64, f64) {
        let known = &self.data.compositions;
        // a repaint missing from the game data: the base's size
        let comp = known.get(composition).filter(|c| c.length.is_some()).or_else(|| known.get(base)).cloned().unwrap_or_default();
        (
            comp.length.filter(|l| *l != 0.0).unwrap_or(100.0),
            comp.vmax.filter(|v| *v != 0.0).unwrap_or(60.0) * KMH,
            if comp.door_time > 0.0 { comp.door_time } else { crate::gamedata::door_time(std::iter::once("")) },
        )
    }

    /// Is a train of this composition possible now, with numbers no other train has?
    pub(super) fn has_numbers_for(&self, composition: &str, base: &str) -> bool {
        self.has_numbers_besides(composition, base, &self.used_numbers())
    }

    /// The same, with these numbers taken: (pool, number).
    pub(super) fn has_numbers_besides(&self, composition: &str, base: &str, used: &HashSet<(String, String)>) -> bool {
        let Some(all) = &self.data.composition_draws else { return true };
        let known = if self.data.compositions.contains_key(composition) { composition } else { base };
        let Some(draws) = all.get(known) else { return true };
        has_free_numbers(draws, used)
    }

    /// (pool, number) of all cars on the map, also of the units that wait for a player to couple them.
    pub(super) fn used_numbers(&self) -> HashSet<(String, String)> {
        self.trains.values().flat_map(Self::numbers_of).collect()
    }

    pub(super) fn numbers_of(train: &Train) -> impl Iterator<Item = (String, String)> + '_ {
        let waiting = train.planned.iter().filter_map(|p| p.unit.as_ref()).flat_map(|u| &u.cars);
        train.cars.iter().chain(waiting).map(|c| (c.pool.clone(), c.value.clone()))
    }

    /// No numbers are left for the composition drawn for a train: one of its trip's others, as the
    /// game (ControlCenter._drawTrainCompositionWithFreeNumbers). False: none has any.
    pub(super) fn pick_with_numbers(&mut self, train: &mut Train) -> bool {
        let Some(mut trip) = train.trip().map(|t| (**t).clone()) else { return false };
        trip.compositions.retain(|(name, weight)| *weight > 0.0 && self.has_numbers_for(name, name));
        if trip.compositions.is_empty() {
            return false;
        }
        let base = self.pick_composition(&trip);
        let repaint = self.pick_repaint(&base);
        train.composition = if self.has_numbers_for(&repaint, &base) { repaint } else { base.clone() };
        train.base_composition = base;
        (train.length, train.vmax, train.door_time) = self.composition_data(&train.composition, &train.base_composition);
        true
    }

    pub(super) fn pick_composition(&mut self, trip: &Timetable) -> String {
        let mut items: Vec<(String, f64)> = trip.compositions.iter().filter(|(_, v)| *v > 0.0).cloned().collect();
        if items.is_empty() {
            items = trip.compositions.clone();
            if items.is_empty() {
                items = vec![(String::new(), 1.0)];
            }
        }
        let total: f64 = items.iter().map(|(_, v)| v.max(0.0)).sum();
        let total = if total == 0.0 { 1.0 } else { total };
        let mut r = self.rng.gen::<f64>() * total;
        for (k, v) in &items {
            r -= v.max(0.0);
            if r <= 0.0 {
                return k.clone();
            }
        }
        items.last().unwrap().0.clone()
    }

    /// One of the composition's repaints by weight, or the composition itself when the
    /// config has none for it (no random draw then: the traffic stays as without repaints).
    pub fn pick_repaint(&mut self, base: &str) -> String {
        let Some(items) = self.repaints.get(base).filter(|v| !v.is_empty()) else {
            return base.to_string();
        };
        let total: f64 = items.iter().map(|(_, w)| *w).sum();
        let mut r = self.rng.gen::<f64>() * total;
        for (name, w) in items {
            r -= *w;
            if r <= 0.0 {
                return name.clone();
            }
        }
        items.last().map(|(n, _)| n.clone()).unwrap_or_else(|| base.to_string())
    }

    /// Draw a train's car types and numbers (none: the game data has no draws for it).
    pub(super) fn draw_cars(&mut self, composition: &str, base: &str) -> Vec<CarDraw> {
        let used = self.used_numbers();
        self.draw_cars_besides(composition, base, used)
    }

    /// The same, with these numbers taken.
    pub(super) fn draw_cars_besides(&mut self, composition: &str, base: &str, mut used: HashSet<(String, String)>) -> Vec<CarDraw> {
        let data = self.data.clone();
        // a repaint missing from the game data has the cars of its base
        let known = if data.compositions.contains_key(composition) { composition } else { base };
        let Some(draws) = data.composition_draws.as_ref().and_then(|d| d.get(known)) else { return vec![] };
        let mut out = Vec::new();
        draw_list(draws, &mut self.car_rng, &mut used, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use rand::SeedableRng;
    use super::super::testing::berlin;
    use crate::gamedata::GameData;

    /// Two trains never have the same number: without free ones another composition of the trip
    /// runs, without any the train waits (ControlCenter._drawTrainCompositionWithFreeNumbers).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_need_free_numbers() {
        let unit = |max: i64| Draw::Unit { pool: "all".into(), min: 501, max, step: 1, draws: vec![] };
        let taken = |numbers: &[i64]| numbers.iter().map(|n| ("unit:all".to_string(), n.to_string())).collect::<HashSet<_>>();
        assert!(has_free_numbers(&[unit(502), unit(502)], &taken(&[])));
        assert!(!has_free_numbers(&[unit(502), unit(502)], &taken(&[501])));
        // a pool vehicle: one of its types has to have some, besides what the others take
        let pool = |weight| Draw::Pick(vec![("a".into(), 1.0, vec![unit(502)]), ("b".into(), weight, vec![])]);
        assert!(has_free_numbers(&[pool(0.0), pool(0.0)], &taken(&[])));
        assert!(!has_free_numbers(&[unit(502), pool(0.0)], &taken(&[502])));
        assert!(has_free_numbers(&[unit(502), pool(1.0)], &taken(&[502])));

        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.ensure_days();
        let i = tr.pending.iter().position(|t| t.chain[0].compositions.iter().filter(|c| c.1 > 0.0).count() > 1 && t.composition == t.base_composition).unwrap();
        let mut train = tr.pending.swap_remove(i);
        let names: Vec<String> = train.chain[0].compositions.iter().filter(|c| c.1 > 0.0).map(|c| c.0.clone()).collect();
        let mut data = GameData::load(std::path::Path::new(&tr.data.source)).unwrap();
        let none = Draw::Unit { pool: "none".into(), min: 1, max: 0, step: 1, draws: vec![] };
        let draws = data.composition_draws.as_mut().unwrap();
        names.iter().filter(|n| **n != names[1]).for_each(|n| drop(draws.insert(n.clone(), vec![none.clone()])));
        tr.data = Arc::new(data);
        train.composition = names[0].clone();
        train.base_composition = names[0].clone();
        assert!(!tr.has_numbers_for(&names[0], &names[0]) && tr.pick_with_numbers(&mut train));
        assert_eq!((&train.composition, train.length), (&names[1], tr.composition_data(&names[1], &names[1]).0));
        let mut data = GameData::load(std::path::Path::new(&tr.data.source)).unwrap();
        names.iter().for_each(|n| drop(data.composition_draws.as_mut().unwrap().insert(n.clone(), vec![none.clone()])));
        tr.data = Arc::new(data);
        assert!(matches!(tr.try_spawn(train), Err(Some(_))));
    }

    #[test]
    fn car_draws() {
        let unit = |min, max| Draw::Unit { pool: "Berlin".into(), min, max, step: 2, draws: vec![] };
        let mix = Draw::Pick(vec![("A".into(), 1.0, vec![unit(482, 485)]), ("B".into(), 1.0, vec![unit(538, 639)]), ("C".into(), 0.0, vec![])]);
        let car = Draw::Car { pool: "HOCHBAHN".into(), numbers: vec!["419".into(), "420".into()] };
        let mut rng = StdRng::seed_from_u64(1);
        let mut used = HashSet::new();
        let mut out = Vec::new();
        draw_list(&[mix.clone(), mix.clone(), car.clone(), car.clone(), car.clone()], &mut rng, &mut used, &mut out);
        let keys: Vec<&str> = out.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, ["pick", "unit", "pick", "unit", "car:HOCHBAHN", "car:HOCHBAHN", "car:HOCHBAHN"]);
        assert_ne!(out[4].value, out[5].value, "free numbers first");
        assert!(["419", "420"].contains(&out[6].value.as_str()), "any number when none is free");

        // 2 + 51 units: all different, and type A only while it has free numbers
        let (mut used, mut out) = (HashSet::new(), Vec::new());
        for _ in 0..53 {
            draw_list(std::slice::from_ref(&mix), &mut rng, &mut used, &mut out);
        }
        let numbers: HashSet<&str> = out.iter().filter(|d| d.key == "unit").map(|d| d.value.as_str()).collect();
        assert_eq!(numbers.len(), 53);
        assert_eq!(out.iter().filter(|d| d.value == "A").count(), 2);
        for pair in out.chunks(2) {
            let number: i64 = pair[1].value.parse().unwrap();
            assert!(number % 2 == 0 && if pair[0].value == "A" { number < 486 } else { number >= 538 });
        }
    }
}
